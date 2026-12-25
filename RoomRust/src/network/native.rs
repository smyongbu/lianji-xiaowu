//! Wire-compatible BridgeRoom/native/v1 datagrams. The authenticated TLS roster
//! binds public keys to room seats. Endpoint checks are independent of the KDF.
use super::ethernet::MAX_FRAME;
use super::Peer;
use aes_gcm::{
    aead::{AeadInPlace, KeyInit},
    Aes256Gcm, Nonce, Tag,
};
use anyhow::{anyhow, ensure, Result};
use hkdf::Hkdf;
use p256::{ecdh::diffie_hellman, elliptic_curve::sec1::ToEncodedPoint, PublicKey, SecretKey};
use sha2::Sha256;
use std::net::{Ipv6Addr, SocketAddrV6};
use uuid::Uuid;
use zeroize::Zeroizing;

const VERSION: u8 = 0xb1;
const HEADER: usize = 12;
const TAG: usize = 16;
const OVERHEAD: usize = HEADER + TAG;
const LIMIT: u64 = 1 << 30;
pub(super) const MAX_PACKET: usize = MAX_FRAME + OVERHEAD;
// Minimum IPv6 MTU minus IPv6, UDP and authenticated routing overhead.
pub(super) const SAFE_FRAME: usize = 1280 - 40 - 8 - OVERHEAD;
pub(super) const FULL_FRAME: usize = 1320 + 14;

pub(super) fn advertise(addr: SocketAddrV6, key: &SecretKey) -> [u8; 82] {
    let mut bytes = [0; 82];
    bytes[..16].copy_from_slice(&addr.ip().octets());
    bytes[16..18].copy_from_slice(&addr.port().to_le_bytes());
    let point = key.public_key().to_encoded_point(false);
    bytes[18..].copy_from_slice(&point.as_bytes()[1..]);
    bytes
}

pub(super) fn decode(bytes: &[u8; 82], loopback: bool) -> Result<(SocketAddrV6, PublicKey)> {
    let ip = Ipv6Addr::from(<[u8; 16]>::try_from(&bytes[..16])?);
    let port = u16::from_le_bytes([bytes[16], bytes[17]]);
    let valid = if loopback {
        ip.is_loopback() && port > 0
    } else {
        (bytes[0] & 0xe0) == 0x20 && port >= 1024
    };
    ensure!(valid, "直连成员地址无效。");
    let mut point = [4; 65];
    point[1..].copy_from_slice(&bytes[18..]);
    let public = PublicKey::from_sec1_bytes(&point).map_err(|_| anyhow!("直连公钥无效。"))?;
    Ok((SocketAddrV6::new(ip, port, 0, 0), public))
}

fn valid_size(probe: bool, len: usize) -> bool {
    if probe {
        matches!(len, 9 | FULL_FRAME)
    } else {
        (14..=MAX_FRAME).contains(&len)
    }
}

pub(super) struct Channel {
    pub endpoint: SocketAddrV6,
    tx: Aes256Gcm,
    rx: Aes256Gcm,
    seats: [u8; 2],
    counter: u64,
    highest: u64,
    seen: u128,
}

impl Channel {
    pub fn new(
        own: &SecretKey,
        local: &Peer,
        peer: &Peer,
        remote: &PublicKey,
        address: SocketAddrV6,
        room: Uuid,
        subnet: u8,
    ) -> Result<Self> {
        let first = local.seat < peer.seat;
        let ordered = if first { [local, peer] } else { [peer, local] };
        let mut info = Vec::with_capacity(200);
        info.extend_from_slice(b"BridgeRoom/native/v1");
        info.push(subnet);
        for member in ordered {
            info.push(member.seat);
            info.extend_from_slice(&member.mac);
            // Guid.ToByteArray() uses mixed endianness in the original wire format.
            info.extend_from_slice(&member.id.to_bytes_le());
            info.extend_from_slice(&member.endpoint[18..]);
        }
        let shared = diffie_hellman(own.to_nonzero_scalar(), remote.as_affine());
        let hkdf = Hkdf::<Sha256>::new(Some(&room.to_bytes_le()), shared.raw_secret_bytes());
        let mut derived = Zeroizing::new([0u8; 64]);
        hkdf.expand(&info, &mut *derived)
            .map_err(|_| anyhow!("无法生成直连密钥。"))?;
        let (a, b) = derived.split_at(32);
        let (tx, rx) = if first { (a, b) } else { (b, a) };
        Ok(Self {
            endpoint: address,
            tx: Aes256Gcm::new_from_slice(tx).map_err(|_| anyhow!("直连密钥长度无效。"))?,
            rx: Aes256Gcm::new_from_slice(rx).map_err(|_| anyhow!("直连密钥长度无效。"))?,
            seats: [local.seat, peer.seat],
            counter: 0,
            highest: 0,
            seen: 0,
        })
    }

    // Both probes and game traffic consume a nonce, even if a socket write fails.
    pub fn seal(
        &mut self,
        body: &[u8],
        probe: bool,
        packet: &mut [u8; MAX_PACKET],
    ) -> Option<usize> {
        if self.counter >= LIMIT || !valid_size(probe, body.len()) {
            return None;
        }
        self.counter += 1;
        let (header, rest) = packet.split_at_mut(HEADER);
        header[..4].copy_from_slice(&[VERSION, self.seats[0], self.seats[1], u8::from(probe)]);
        header[4..].copy_from_slice(&self.counter.to_be_bytes());
        let (message, tag) = rest.split_at_mut(body.len());
        message.copy_from_slice(body);
        let nonce: [u8; HEADER] = header[..].try_into().ok()?;
        let mac = self
            .tx
            .encrypt_in_place_detached(&Nonce::from(nonce), header, message)
            .ok()?;
        tag[..TAG].copy_from_slice(&mac);
        Some(body.len() + OVERHEAD)
    }

    pub fn open<'a>(&mut self, packet: &'a mut [u8]) -> Option<(bool, &'a mut [u8])> {
        let len = packet.len().checked_sub(OVERHEAD)?;
        let probe = packet[3] == 1;
        if packet[..3] != [VERSION, self.seats[1], self.seats[0]]
            || packet[3] > 1
            || !valid_size(probe, len)
        {
            return None;
        }
        let (header, rest) = packet.split_at_mut(HEADER);
        let n = u64::from_be_bytes(header[4..].try_into().ok()?);
        if !(1..=LIMIT).contains(&n) {
            return None;
        }
        if n <= self.highest {
            let age = self.highest - n;
            if age >= 128 || self.seen & (1u128 << age) != 0 {
                return None;
            }
        }
        let (body, tag) = rest.split_at_mut(len);
        let nonce: [u8; HEADER] = header[..].try_into().ok()?;
        let tag: [u8; TAG] = tag[..].try_into().ok()?;
        self.rx
            .decrypt_in_place_detached(&Nonce::from(nonce), header, body, &Tag::from(tag))
            .ok()?;
        // A forged high sequence number must never advance the replay window.
        if n > self.highest {
            let distance = n - self.highest;
            self.seen = if distance < 128 {
                self.seen << distance
            } else {
                0
            };
            self.highest = n;
        }
        self.seen |= 1u128 << (self.highest - n);
        Some((probe, body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (Channel, Channel) {
        let room = Uuid::parse_str("00112233445566778899aabbccddeeff").unwrap();
        let guest = Uuid::parse_str("aabbccdd443322118877665500001111").unwrap();
        let secret = |s| SecretKey::from_slice(&hex::decode(s).unwrap()).unwrap();
        let a = secret("2BA81677578D58CBC8F074AE79D4238B6C51C672F52E5C327B7F01F39605A77F");
        let b = secret("4E563C73B689CBBDA527E9C6F1F30398E63B6F1534A8EFDDC542C24AF3F48D63");
        let build = |seat, id, key: &SecretKey| {
            let addr = SocketAddrV6::new(Ipv6Addr::LOCALHOST, 40000 + u16::from(seat), 0, 0);
            Peer {
                seat,
                id,
                mac: [2, 0, 0, 0, 0, seat],
                endpoint: advertise(addr, key),
            }
        };
        let alice = build(1, room, &a);
        let bob = build(2, guest, &b);
        let (a_addr, a_pub) = decode(&alice.endpoint, true).unwrap();
        let (b_addr, b_pub) = decode(&bob.endpoint, true).unwrap();
        (
            Channel::new(&a, &alice, &bob, &b_pub, b_addr, room, 47).unwrap(),
            Channel::new(&b, &bob, &alice, &a_pub, a_addr, room, 47).unwrap(),
        )
    }

    #[test]
    fn dotnet_native_v1_reference_vector() {
        // Produced independently with .NET ECDiffieHellman, HKDF and AesGcm.
        let (mut host, mut guest) = pair();
        let mut wire = [0; MAX_PACKET];
        let msg = [1, 1, 2, 3, 4, 5, 6, 7, 8];
        let len = host.seal(&msg, true, &mut wire).unwrap();
        assert_eq!(
            hex::encode_upper(&wire[..len]),
            "B101020100000000000000013A2102E8D594EDAC3D06B1ED35C162BE7D723CAC5D8AE45403"
        );
        assert!(host.open(&mut wire[..len]).is_none());
        let (probe, plain) = guest.open(&mut wire[..len]).unwrap();
        assert!(probe);
        assert_eq!(plain, &msg);
        let len = guest.seal(&[5; MAX_FRAME], false, &mut wire).unwrap();
        assert_eq!(host.open(&mut wire[..len]).unwrap().1, &[5; MAX_FRAME]);
    }

    #[test]
    fn authentication_and_replay_window() {
        let (mut host, mut guest) = pair();
        let mut batch: Vec<_> = (0..129)
            .map(|_| {
                let mut wire = [0; MAX_PACKET];
                let len = host.seal(&[4; 48], false, &mut wire).unwrap();
                wire[..len].to_owned()
            })
            .collect();
        for index in [0, 1, 2, 3, 10, 12, 45, 75] {
            let mut forged = batch[128].clone();
            forged[index] ^= 1;
            assert!(guest.open(&mut forged).is_none());
        }
        assert_eq!(guest.highest, 0);
        let mut duplicate = batch[1].clone();
        for index in [128, 1, 64, 127] {
            assert!(guest.open(&mut batch[index]).is_some());
        }
        assert!(guest.open(&mut duplicate).is_none());
        assert!(guest.open(&mut batch[0]).is_none());
        host.counter = LIMIT;
        assert!(host.seal(&[0; 14], false, &mut [0; MAX_PACKET]).is_none());
    }
}
