//! Simulate two games on the TAP side of real IPv6 loopback room connections.
//! No Windows adapter, privileged helper, or public network is used here.
use super::*;
use std::net::Ipv4Addr;

#[derive(Clone, Copy)]
struct Address {
    mac: [u8; 6],
    ip: [u8; 4],
    port: u16,
}

struct Player {
    net: Network,
    tap: Device,
    addr: Address,
}

impl Player {
    fn new(room: &Room, port: u16) -> Self {
        let net = room.state.lock().network.clone().unwrap();
        let tap = net.take_game_port();
        let ip: Ipv4Addr = room.status()["ip"].as_str().unwrap().parse().unwrap();
        let addr = Address {
            mac: tap.mac,
            ip: ip.octets(),
            port,
        };
        Self { net, tap, addr }
    }

    async fn send(&self, peer: &mut Self, frame: Vec<u8>, step: &str) {
        self.tap.write.try_send(frame.clone()).unwrap();
        let received = timeout(3 * SECOND, peer.tap.read.recv())
            .await
            .unwrap_or_else(|_| panic!("{step}: frame did not reach the other TAP"))
            .expect("peer TAP closed");
        assert_eq!(received, frame, "{step}");
    }
}

fn arp(from: Address, to: Address, request: bool) -> Vec<u8> {
    let mut frame = vec![];
    frame.extend(if request { [0xff; 6] } else { to.mac });
    frame.extend(from.mac);
    frame.extend([0x08, 0x06, 0, 1, 8, 0, 6, 4, 0, if request { 1 } else { 2 }]);
    frame.extend(from.mac);
    frame.extend(from.ip);
    frame.extend(if request { [0; 6] } else { to.mac });
    frame.extend(to.ip);
    frame.resize(60, 0);
    frame
}

fn checksum(bytes: &[u8]) -> u16 {
    let mut sum = 0u32;
    for chunk in bytes.chunks(2) {
        sum += u16::from_be_bytes([chunk[0], chunk.get(1).copied().unwrap_or(0)]) as u32;
    }
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

fn udp(from: Address, to: Address, message: &[u8]) -> Vec<u8> {
    let len = u16::try_from(8 + message.len()).unwrap();
    let mut ip = vec![0x45, 0];
    ip.extend((20 + len).to_be_bytes());
    ip.extend([0, 1, 0x40, 0, 64, 17, 0, 0]);
    ip.extend(from.ip);
    ip.extend(to.ip);
    let check = checksum(&ip);
    ip[10..12].copy_from_slice(&check.to_be_bytes());

    // IPv4 pseudo-header, followed by the UDP header and game payload.
    let mut packet = from.ip.to_vec();
    packet.extend(to.ip);
    packet.extend([0, 17]);
    packet.extend(len.to_be_bytes());
    packet.extend(from.port.to_be_bytes());
    packet.extend(to.port.to_be_bytes());
    packet.extend(len.to_be_bytes());
    packet.extend([0, 0]);
    packet.extend(message);
    let check = checksum(&packet);
    let check = if check == 0 { 0xffff } else { check };
    packet[18..20].copy_from_slice(&check.to_be_bytes());

    let mut frame = to.mac.to_vec();
    frame.extend(from.mac);
    frame.extend([8, 0]);
    frame.extend(ip);
    frame.extend(&packet[12..]);
    frame.resize(frame.len().max(60), 0);
    frame
}

async fn play(server: &mut Player, client: &mut Player) {
    let (s, c) = (server.addr, client.addr);
    let mut subnet_broadcast = c.ip;
    subnet_broadcast[3] = 255;
    for ip in [[255; 4], subnet_broadcast] {
        let broadcast = Address {
            mac: [0xff; 6],
            ip,
            port: s.port,
        };
        client
            .send(server, udp(c, broadcast, b"DISCOVER"), "LAN search")
            .await;
    }
    server.send(client, arp(s, c, true), "ARP request").await;
    client.send(server, arp(c, s, false), "ARP reply").await;
    server
        .send(client, udp(s, c, b"ROOM 42"), "unicast server listing")
        .await;
    client.send(server, udp(c, s, b"JOIN 42"), "join").await;
    server
        .send(client, udp(s, c, b"ACCEPT 42"), "join confirmation")
        .await;
    client.send(server, udp(c, s, b"MOVE 8"), "input").await;
    server.send(client, udp(s, c, b"TICK 9"), "state").await;
}

// Run after approval on both mixed-version paths. Discover the managed game
// by broadcasting, then send JOIN and input to the address from its reply.
pub(in crate::room) async fn play_legacy(room: &Room, peer: [u8; 4]) {
    let mut client = Player::new(room, 30201);
    let mut target = Address {
        mac: [255; 6],
        ip: [255; 4],
        port: 27015,
    };
    for (query, expected) in [("FIND", "OFFER"), ("JOIN", "ACCEPT"), ("INPUT", "STATE")] {
        let frame = udp(client.addr, target, query.as_bytes());
        client.tap.write.send(frame).await.unwrap();
        let reply = timeout(3 * SECOND, client.tap.read.recv())
            .await
            .unwrap_or_else(|_| panic!("no managed reply to {query}"))
            .unwrap();
        assert_eq!(reply[..6], client.addr.mac);
        assert_eq!(reply[26..30], peer);
        assert_eq!(reply[30..34], client.addr.ip);
        assert_eq!(reply[34..36], target.port.to_be_bytes());
        assert_eq!(reply[36..38], client.addr.port.to_be_bytes());
        assert_eq!(&reply[42..], expected.as_bytes());
        target.mac = reply[6..12].try_into().unwrap();
        target.ip = reply[26..30].try_into().unwrap();
    }
}

#[tokio::test]
async fn lan_game_discover_join_and_play_over_ipv6_udp_then_tls() {
    let (owner, port) = host().await;
    let (guest, _) = admit(&owner, port, "玩家").await;
    let mut server = Player::new(&owner, 27015);
    let mut client = Player::new(&guest, 30201);
    let [a, b, subnet, seat] = server.addr.ip;
    assert_eq!([a, b, seat], [10, 252, 1]);
    assert!((1..=254).contains(&subnet));
    assert_eq!(client.addr.ip, [10, 252, subnet, 2]);
    for room in [&owner, &guest] {
        wait(room, |s| s["peers"][0]["route"] == "direct").await;
    }
    play(&mut server, &mut client).await;
    for player in [&server, &client] {
        let received = player.net.counters().1;
        assert!(received > 0);
        assert_eq!(player.net.udp_frames(), received, "unexpected TLS fallback");
        player.net.disconnect_udp();
    }
    for room in [&owner, &guest] {
        assert_eq!(room.status()["peers"][0]["route"], "tcp");
    }
    play(&mut server, &mut client).await;
    for player in [&server, &client] {
        assert_eq!(player.net.counters().1, 2 * player.net.udp_frames());
    }
    guest.stop();
    owner.stop();
}
