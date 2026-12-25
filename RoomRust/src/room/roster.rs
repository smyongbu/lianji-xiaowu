use super::*;
use std::net::SocketAddrV6;

const RESTRICTED: u8 = 6;
const EXCLUSIONS: u8 = 7;

fn append_member(roster: &mut Vec<u8>, peer: &Peer, name: &str) {
    roster.push(peer.seat);
    roster.extend(peer.mac);
    roster.push(name.len() as u8);
    roster.extend_from_slice(name.as_bytes());
    roster.extend(peer.id.to_bytes_le());
    roster.extend(peer.endpoint);
}

impl State {
    pub(super) fn approve(&mut self, seat: u8, remote: Ipv6Addr, ack: &[u8]) -> Result<()> {
        ensure!(
            matches!(ack.len(), 73 | 107) && ack[0] == 1,
            "无效的成员登记。"
        );
        let mac: [u8; 6] = ack[1..7].try_into()?;
        ensure!(
            station(mac) && mac != self.mac && self.members.values().all(|m| m.peer.mac != mac),
            "虚拟网卡地址冲突。"
        );
        let mut endpoint = [0; 82];
        let identity = &ack[ack.len() - 66..];
        if identity.iter().any(|&v| v != 0) {
            // Never trust a guest's claimed IP: use the source of its approved TLS connection.
            endpoint[..16].copy_from_slice(&remote.octets());
            endpoint[16..].copy_from_slice(identity);
        }
        let m = self.members.get_mut(&seat).context("申请已失效。")?;
        m.peer.mac = mac;
        m.peer.endpoint = endpoint;
        m.code.clear();
        m.ready = true;
        if ack.len() == 107 {
            let port = u16::from_be_bytes(ack[7..9].try_into()?);
            if port != 0 {
                m.direct = Some(DirectEndpoint {
                    address: SocketAddrV6::new(remote, port, 0, 0),
                    hash: ack[9..41].try_into()?,
                });
            }
        }
        self.publish_roster()?;
        self.add_voice_peer(seat);
        self.introduce(Some(seat));
        Ok(())
    }

    pub(super) fn introduce(&self, changed: Option<u8>) {
        if !self.files {
            return;
        }
        let peers: Vec<_> = self
            .members
            .values()
            .filter(|m| m.ready && m.files && m.direct.is_some())
            .collect();
        for (idx, a) in peers.iter().enumerate() {
            for b in &peers[..idx] {
                if changed.is_some_and(|n| n != a.peer.seat && n != b.peer.seat) {
                    continue;
                }
                let mut key = [0; 32];
                OsRng.fill_bytes(&mut key);
                for (source, dest) in [(a, b), (b, a)] {
                    let intro = DirectFiles::introduction(
                        source.peer.id,
                        source.direct.as_ref().unwrap(),
                        key,
                    );
                    dest.link.as_ref().unwrap().reliable(intro);
                }
            }
        }
    }

    pub(super) fn publish_roster(&self) -> Result<()> {
        let net = self.network.as_ref().context("网卡已关闭。")?;
        let peers = self.members.values().filter(|m| m.ready);
        net.configure(
            self.id,
            self.id,
            peers.clone().map(|m| m.peer.clone()).collect(),
        )?;
        let mut roster = vec![0];
        let host = Peer {
            id: self.id,
            seat: HOST,
            mac: self.mac,
            endpoint: net.endpoint(),
        };
        append_member(&mut roster, &host, &self.nickname);
        let mut excluded = vec![EXCLUSIONS];
        for m in peers.clone() {
            append_member(&mut roster, &m.peer, &m.name);
            if !m.files {
                excluded.extend(m.peer.id.to_bytes_le());
            }
        }
        for m in peers {
            roster[0] = if self.files && m.files { 0 } else { RESTRICTED };
            let link = m.link.as_ref().unwrap();
            link.reliable(roster.clone());
            link.reliable(excluded.clone());
        }
        Ok(())
    }

    fn refresh_file_access(&mut self) {
        let allowed: Vec<_> = self
            .members
            .values()
            .filter(|m| m.peer.seat == HOST || (self.files && !self.excluded.contains(&m.peer.id)))
            .map(|m| m.peer.id)
            .collect();
        self.inbox
            .retain(|(packet, _)| allowed.contains(&file_target(packet)));
        if let Some(direct) = &self.direct {
            direct.keep_peers(&allowed);
        }
    }

    pub(super) fn update_exclusions(&mut self, packet: &[u8]) -> Result<()> {
        let body = &packet[1..];
        ensure!(
            body.len() % 16 == 0 && body.len() <= CAPACITY as usize * 16,
            "成员互传权限无效。"
        );
        self.excluded = body
            .chunks_exact(16)
            .map(|bytes| Uuid::from_bytes_le(bytes.try_into().unwrap()))
            .collect();
        self.refresh_file_access();
        Ok(())
    }

    pub(super) fn update_roster(&mut self, packet: &[u8]) -> Result<()> {
        ensure!(
            matches!(packet, [0 | RESTRICTED, HOST, ..]),
            "成员列表无效。"
        );
        let net = self.network.as_ref().context("网卡已关闭。")?;
        let mut seen = HashSet::new();
        let mut ids = HashSet::new();
        let mut macs = HashSet::new();
        let mut next = BTreeMap::new();
        let mut self_id = None;
        let mut rest = &packet[1..];
        while !rest.is_empty() {
            ensure!(rest.len() >= 8, "成员信息不完整。");
            let seat = rest[0];
            let mac: [u8; 6] = rest[1..7].try_into()?;
            let len = rest[7] as usize;
            ensure!(rest.len() >= 8 + len + 16 + 82, "成员直连信息不完整。");
            ensure!(
                (HOST..=CAPACITY).contains(&seat)
                    && seen.insert(seat)
                    && station(mac)
                    && macs.insert(mac),
                "成员网卡地址冲突。"
            );
            let name = normalize_nickname(std::str::from_utf8(&rest[8..8 + len])?)?;
            rest = &rest[8 + len..];
            let id = Uuid::from_bytes_le(rest[..16].try_into()?);
            ensure!(!id.is_nil() && ids.insert(id), "成员标识无效。");
            let endpoint: [u8; 82] = rest[16..98].try_into()?;
            rest = &rest[98..];
            if seat == self.seat {
                ensure!(
                    mac == self.mac && endpoint == net.endpoint(),
                    "本机网卡信息不符。"
                );
                self_id = Some(id);
            } else {
                if seat == HOST && endpoint != [0; 82] {
                    ensure!(
                        endpoint[..16] == self.address.octets(),
                        "直连房主地址不符。"
                    );
                }
                next.insert(
                    seat,
                    Member::new(
                        Peer {
                            seat,
                            mac,
                            id,
                            endpoint,
                        },
                        name,
                    ),
                );
            }
        }
        let self_id = self_id.context("成员列表缺少本机。")?;
        let host_id = next[&HOST].peer.id;
        if self.phase == "joined" {
            ensure!(
                self_id == self.id && host_id == self.members[&HOST].peer.id,
                "房间标识已变化。"
            );
        }
        net.configure(
            self_id,
            host_id,
            next.values().map(|m| m.peer.clone()).collect(),
        )?;
        let old = std::mem::replace(&mut self.members, next);
        for (seat, m) in old {
            if seat == HOST {
                self.members.get_mut(&HOST).unwrap().link = m.link;
            } else if self
                .members
                .get(&seat)
                .is_none_or(|peer| peer.peer.id != m.peer.id)
            {
                self.forget_peer(seat, &m.name);
            }
        }
        self.id = self_id;
        self.files = packet[0] == 0;
        self.excluded.retain(|id| ids.contains(id));
        self.refresh_file_access();
        Ok(())
    }
}
