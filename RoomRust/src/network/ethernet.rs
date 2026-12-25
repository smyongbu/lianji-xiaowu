//! Only forward traffic owned by an approved room port. A TAP frame excludes the FCS.
use super::{Mac, CAPACITY};

pub(super) const MAX_FRAME: usize = 14 + 1500;
const BROADCAST: Mac = [0xff; 6];

pub fn station(mac: Mac) -> bool {
    mac != [0; 6] && mac[0] & 1 == 0
}

#[derive(Debug, PartialEq)]
pub(super) struct Destination {
    mac: Mac,
    // A unicast IPv4 address must match the selected MAC as well.
    seat: Option<u8>,
}

impl Destination {
    pub(super) fn matches(&self, mac: Mac, seat: u8) -> bool {
        self.mac[0] & 1 != 0
            || (self.mac == mac && self.seat.is_none_or(|expected| seat == expected))
    }
}

fn link_local(ip: &[u8]) -> bool {
    ip[0] == 0xfe && ip[1] & 0xc0 == 0x80
}

pub(super) fn accept(frame: &[u8], subnet: u8, from: u8, source: Mac) -> Option<Destination> {
    if !(14..=MAX_FRAME).contains(&frame.len()) || !station(source) || frame[6..12] != source {
        return None;
    }
    let mac: Mac = frame[..6].try_into().ok()?;
    if mac == [0; 6] || mac == source || mac[..5] == [1, 0x80, 0xc2, 0, 0] && mac[5] <= 15 {
        return None;
    }

    let payload = &frame[14..];
    let kind = u16::from_be_bytes([frame[12], frame[13]]);
    let virtual_ip = |seat| [10, 252, subnet, seat];
    let mut seat = None;
    let valid = match kind {
        0x0800 => {
            if payload.len() < 20 || payload[0] >> 4 != 4 || payload[12..16] != virtual_ip(from) {
                return None;
            }
            let header = ((payload[0] & 15) as usize) * 4;
            let size = u16::from_be_bytes([payload[2], payload[3]]) as usize;
            if header < 20 || size < header || size > payload.len() {
                return None;
            }
            // Only offset zero carries a UDP header. The upper three bits are flags.
            if payload[9] == 17
                && u16::from_be_bytes([payload[6], payload[7]]) & 0x1fff == 0
                && size >= header + 4
                && matches!(
                    u16::from_be_bytes([payload[header + 2], payload[header + 3]]),
                    67 | 68
                )
            {
                return None;
            }
            let dest = &payload[16..20];
            if dest == [255; 4] || dest == virtual_ip(255) {
                mac == BROADCAST
            } else if dest[0] >> 4 == 14 {
                mac == [1, 0, 0x5e, dest[1] & 0x7f, dest[2], dest[3]]
            } else {
                let recipient = dest[3];
                seat = Some(recipient);
                (1..=CAPACITY).contains(&recipient)
                    && recipient != from
                    && dest == virtual_ip(recipient)
                    && station(mac)
            }
        }
        0x0806 => {
            if payload.len() < 28
                || payload[..7] != [0, 1, 8, 0, 6, 4, 0]
                || !matches!(payload[7], 1 | 2)
                || payload[8..14] != source
            {
                return None;
            }
            let target = payload[27];
            let request = payload[7] == 1;
            if !(1..=CAPACITY).contains(&target) || payload[24..28] != virtual_ip(target) {
                return None;
            }
            // Address-conflict detection may use 0.0.0.0 only to probe the sender's own address.
            let probe = request && target == from && payload[14..18] == [0; 4];
            if payload[14..18] != virtual_ip(from) && !probe {
                return None;
            }
            if mac == BROADCAST {
                true
            } else {
                seat = Some(target);
                station(mac) && (request || payload[18..24] == mac)
            }
        }
        0x86dd => {
            if payload.len() < 40 || payload[0] >> 4 != 6 || !link_local(&payload[8..24]) {
                return None;
            }
            let size = u16::from_be_bytes([payload[4], payload[5]]) as usize;
            if size > payload.len() - 40 {
                return None;
            }
            match payload[6] {
                58 if size >= 8 && matches!(payload[40], 128 | 129 | 135 | 136) => {}
                17 if size >= 8
                    && !matches!(u16::from_be_bytes([payload[42], payload[43]]), 546 | 547) => {}
                6 => {}
                _ => return None,
            }
            if payload[24..26] == [0xff, 2] {
                mac[..2] == [0x33; 2] && mac[2..] == payload[36..40]
            } else {
                link_local(&payload[24..40]) && station(mac)
            }
        }
        0x8100 | 0x88a8 | 0x9100 | 0x888e | 0x88cc => false,
        // Preserve raw 802.3, LLC and Ethernet II traffic such as IPX.
        1..=1500 => kind as usize <= payload.len(),
        1536.. => !payload.is_empty(),
        _ => false,
    };
    valid.then_some(Destination { mac, seat })
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Mac = [2, 0, 0, 0, 0, 1];
    const B: Mac = [2, 0, 0, 0, 0, 2];

    fn frame(dest: Mac, kind: u16, body: &[u8]) -> Vec<u8> {
        [&dest[..], &A, &kind.to_be_bytes(), body].concat()
    }

    #[test]
    fn ipv4_accepts_only_matching_room_addresses_and_ports() {
        let mut ip = [0; 28];
        ip[0] = 0x45;
        ip[3] = 28;
        ip[9] = 17;
        ip[12..20].copy_from_slice(&[10, 252, 7, 1, 10, 252, 7, 2]);
        let packet = frame(B, 0x0800, &ip);
        let to = accept(&packet, 7, 1, A).unwrap();
        assert!(to.matches(B, 2));
        assert!(!to.matches(B, 3));
        assert!(accept(&packet, 7, 1, B).is_none());
        assert!(accept(&packet, 7, 2, A).is_none());
        for len in 0..packet.len() {
            assert!(accept(&packet[..len], 7, 1, A).is_none());
        }
        ip[23] = 67;
        assert!(accept(&frame(B, 0x0800, &ip), 7, 1, A).is_none());
        ip[23] = 100;
        ip[16..20].copy_from_slice(&[239, 255, 46, 18]);
        let multicast = frame([1, 0, 0x5e, 127, 46, 18], 0x0800, &ip);
        assert!(accept(&multicast, 7, 1, A).unwrap().matches(B, 2));
        assert!(accept(&frame(BROADCAST, 0x0800, &ip), 7, 1, A).is_none());
        ip[16..20].fill(255);
        assert!(accept(&frame(BROADCAST, 0x0800, &ip), 7, 1, A).is_some());
    }

    #[test]
    fn udp_ports_are_only_in_the_first_ipv4_fragment() {
        let mut ip = [0; 28];
        ip[0] = 0x45;
        ip[3] = 28;
        ip[9] = 17;
        ip[12..20].copy_from_slice(&[10, 252, 7, 1, 10, 252, 7, 2]);
        for value in [67, 68] {
            ip[23] = value;
            ip[6..8].copy_from_slice(&[0x20, 0]); // MF, offset 0: DHCP
            assert!(accept(&frame(B, 0x0800, &ip), 7, 1, A).is_none());
            for offset in [[0x20, 1], [0x01, 0]] {
                ip[6..8].copy_from_slice(&offset);
                assert!(accept(&frame(B, 0x0800, &ip), 7, 1, A).is_some());
            }
        }
    }

    #[test]
    fn arp_and_layer_two_filtering() {
        let mut arp = [0; 28];
        arp[..8].copy_from_slice(&[0, 1, 8, 0, 6, 4, 0, 1]);
        arp[8..14].copy_from_slice(&A);
        arp[24..28].copy_from_slice(&[10, 252, 7, 1]);
        assert!(accept(&frame(BROADCAST, 0x0806, &arp), 7, 1, A).is_some());
        arp[27] = 2;
        assert!(accept(&frame(BROADCAST, 0x0806, &arp), 7, 1, A).is_none());
        arp[14..18].copy_from_slice(&[10, 252, 7, 1]);
        arp[18..24].copy_from_slice(&B);
        arp[7] = 2;
        assert!(accept(&frame(B, 0x0806, &arp), 7, 1, A)
            .unwrap()
            .matches(B, 2));
        arp[23] ^= 1;
        assert!(accept(&frame(B, 0x0806, &arp), 7, 1, A).is_none());
        for kind in [0x8100, 0x88a8, 0x9100, 0x888e, 0x88cc] {
            assert!(accept(&frame(B, kind, &arp), 7, 1, A).is_none());
        }
        assert!(accept(&frame(B, 0x8137, &arp), 7, 1, A).is_some());
        assert!(accept(&frame([1, 0x80, 0xc2, 0, 0, 3], 0x8137, &arp), 7, 1, A).is_none());
    }

    #[test]
    fn ipv6_only_link_local() {
        let mut ip = [0; 48];
        ip[0] = 0x60;
        ip[5] = 8;
        ip[6] = 58;
        ip[8..10].copy_from_slice(&[0xfe, 0x80]);
        ip[24..26].copy_from_slice(&[0xff, 2]);
        ip[39] = 1;
        ip[40] = 128;
        let dest = [0x33, 0x33, 0, 0, 0, 1];
        assert!(accept(&frame(dest, 0x86dd, &ip), 7, 1, A).is_some());
        ip[40] = 134;
        assert!(accept(&frame(dest, 0x86dd, &ip), 7, 1, A).is_none());
        ip[6] = 17;
        ip[8] = 0x20;
        assert!(accept(&frame(dest, 0x86dd, &ip), 7, 1, A).is_none());
    }
}
