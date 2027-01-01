//! Simulate two games on the TAP side of real IPv6 loopback room connections.
//! No Windows adapter, privileged helper, or public network is used here.
use super::*;
use std::{net::Ipv4Addr, time::Instant};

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

async fn verify_full_room_traffic(players: &mut [Player], direct: bool) {
    const ROUNDS: usize = 192;
    const BROADCAST_EVERY: usize = 12;
    let start = Instant::now();
    let mut cadence = interval(Duration::from_millis(20));
    cadence.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let count = players.len();
    let previous_udp: Vec<_> = players.iter().map(|player| player.net.udp_frames()).collect();
    let broadcasts: Vec<_> = players.iter().map(|player| {
        let target = Address { mac: [255; 6], ip: [255; 4], port: 27015 };
        let frame = udp(player.addr, target, b"SIMULTANEOUS DISCOVERY");
        player.tap.write.try_send(frame.clone()).unwrap();
        frame
    }).collect();
    let mut deliveries = 0;
    for (receiver, player) in players.iter_mut().enumerate() {
        let mut expected: HashSet<_> = broadcasts.iter().enumerate()
            .filter(|(sender, _)| *sender != receiver)
            .map(|(_, frame)| frame.as_slice()).collect();
        while !expected.is_empty() {
            let frame = timeout(3 * SECOND, player.tap.read.recv()).await
                .unwrap_or_else(|_| panic!("seat {} missing {} simultaneous discoveries",
                    player.addr.ip[3], expected.len()))
                .unwrap();
            assert!(expected.remove(frame.as_slice()), "unexpected or duplicate discovery");
            deliveries += 1;
        }
    }
    for round in 0..ROUNDS {
        cadence.tick().await;
        // A ring exercises all senders at once, including guest-to-guest relay via the host.
        let mut expected = Vec::with_capacity(count);
        for (receiver, target) in players.iter().enumerate() {
            let sender = &players[(receiver + count - 1) % count];
            let mut payload = [0x53; 1024];
            payload[..8].copy_from_slice(&(round as u64).to_be_bytes());
            let frame = udp(sender.addr, target.addr, &payload);
            sender.tap.write.try_send(frame.clone()).unwrap();
            expected.push(frame);
        }
        for (player, frame) in players.iter_mut().zip(expected) {
            let received = timeout(3 * SECOND, player.tap.read.recv()).await
                .unwrap_or_else(|_| panic!("unicast round {round}, seat {}", player.addr.ip[3]))
                .unwrap();
            assert_eq!(received, frame);
            deliveries += 1;
        }
        if round % BROADCAST_EVERY == 0 {
            // Alternate host and seats above 16. Assert that every other seat sees one discovery.
            let sender = if round % (2 * BROADCAST_EVERY) == 0 { 0 } else { count - 1 };
            let from = players[sender].addr;
            let mut broadcast_ip = from.ip;
            broadcast_ip[3] = 255;
            let frame = udp(from, Address { mac: [255; 6], ip: broadcast_ip, port: 27015 },
                format!("DISCOVER {round}").as_bytes());
            players[sender].tap.write.try_send(frame.clone()).unwrap();
            for (receiver, player) in players.iter_mut().enumerate() {
                if receiver == sender {
                    continue;
                }
                let received = timeout(3 * SECOND, player.tap.read.recv()).await
                    .unwrap_or_else(|_| panic!("broadcast round {round}, seat {}", player.addr.ip[3]))
                    .unwrap();
                assert_eq!(received, frame);
                deliveries += 1;
            }
        }
    }
    let udp_deliveries: u64 = players.iter().zip(previous_udp)
        .map(|(player, previous)| player.net.udp_frames() - previous)
        .sum();
    assert_eq!(udp_deliveries, if direct { deliveries } else { 0 });
    assert!(players.iter_mut().all(|player| player.tap.read.try_recv().is_err()));
    println!("{}: {deliveries} frames delivered in {:.2?}",
        if direct { "IPv6 UDP" } else { "TCP/TLS relay" }, start.elapsed());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn full_32_player_room_pressure() {
    let (owner, port) = host().await;
    let setup = Instant::now();
    let mut guests = Vec::new();
    for seat in 2..=32 {
        // Near the maximum encoded nickname length on every roster entry.
        let name = format!("{seat:02}{}", "联".repeat(22));
        guests.push(start(false, Ipv6Addr::LOCALHOST, port, name).await.unwrap());
    }
    let requests = wait(&owner, |s| {
        s["peers"].as_array().unwrap().iter().filter(|p| p["pending"] == true).count() == 31
    }).await;
    for pending in requests["peers"].as_array().unwrap() {
        owner.command(&json!({"action":"allow","id":pending["id"]})).unwrap();
    }
    for room in std::iter::once(&owner).chain(&guests) {
        wait(room, |s| {
            matches!(s["phase"].as_str(), Some("hosting" | "joined")) &&
                s["peers"].as_array().is_some_and(|peers|
                    peers.len() == 31 && peers.iter().all(|peer| peer["pending"] == false))
        }).await;
    }
    println!("32 seats ready in {:.2?}", setup.elapsed());

    let overflow = start(false, Ipv6Addr::LOCALHOST, port, "第33人".into()).await.unwrap();
    let refused = wait(&overflow, |s| s["phase"] == "error").await;
    assert_eq!(refused["message"], "房间已满。");
    assert_eq!(overflow.failure().unwrap().code, Code::Full);
    let old_socket = TcpStream::connect((Ipv6Addr::LOCALHOST, port)).await.unwrap();
    let (mut old, _) = tls::connect_with_protocols(old_socket, &[tls::LEGACY_PROTOCOL]).await.unwrap();
    send(&mut old, b"legacy").await.unwrap();
    assert_eq!(receive(&mut old).await.unwrap(), [JOIN_UPGRADE_REQUIRED]);

    for room in std::iter::once(&owner).chain(&guests) {
        wait(room, |s| s["peers"].as_array().unwrap().iter().all(|p| p["route"] == "direct")).await;
    }
    let mut players: Vec<_> = std::iter::once(&owner).chain(&guests)
        .map(|room| Player::new(room, 27015))
        .collect();
    players.sort_by_key(|player| player.addr.ip[3]);
    assert_eq!(players.iter().map(|player| player.addr.ip[3]).collect::<Vec<_>>(), (1..=32).collect::<Vec<_>>());
    verify_full_room_traffic(&mut players, true).await;
    for player in &players {
        player.net.disconnect_udp();
    }
    verify_full_room_traffic(&mut players, false).await;

    // Exercise LAN discovery, join and two-way game state between high seats.
    let (others, tail) = players.split_at_mut(31);
    play(&mut tail[0], &mut others[30]).await;

    // Dropping a member must free the exact seat for a subsequent applicant.
    let leaving = guests.iter().find(|room| room.state.lock().seat == 32).unwrap();
    leaving.stop();
    wait(&owner, |s| s["peers"].as_array().unwrap().len() == 30).await;
    let (replacement, _) = admit(&owner, port, "递补".into()).await;
    assert_eq!(replacement.state.lock().seat, 32);
    owner.stop();
}

#[tokio::test]
async fn new_member_negotiates_the_protocol_with_a_legacy_host() {
    let listener = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let endpoint = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (acceptor, cert) = tls::acceptor(tls::LEGACY_PROTOCOL).unwrap();
        let (socket, _) = listener.accept().await.unwrap();
        let (stream, code) = tls::accept(acceptor, &cert, socket).await.unwrap();
        assert!(!tls::supports_large_room(&stream));
        code
    });
    let socket = TcpStream::connect(endpoint).await.unwrap();
    let (stream, code) = timeout(3 * SECOND, tls::connect(socket)).await.unwrap().unwrap();
    assert!(!tls::supports_large_room(&stream));
    assert_eq!(code, server.await.unwrap());
}

#[tokio::test]
async fn legacy_member_limits_mixed_room_to_16_until_departure() {
    let (owner, port) = host().await;
    let socket = TcpStream::connect((Ipv6Addr::LOCALHOST, port)).await.unwrap();
    let (mut old, _) = tls::connect_with_protocols(socket, &[tls::LEGACY_PROTOCOL]).await.unwrap();
    send(&mut old, b"legacy").await.unwrap();
    let pending = wait(&owner, |s| s["peers"][0]["pending"] == true).await;
    owner.command(&json!({"action":"allow","id":pending["peers"][0]["id"]})).unwrap();
    let reply = timeout(3 * SECOND, receive(&mut old)).await.unwrap().unwrap();
    assert!(matches!(reply.as_slice(), [1, _, 2, 4]));
    let mut ack = vec![1, 2, 0, 0, 0, 0, 2];
    ack.extend([0; 66]);
    send(&mut old, &ack).await.unwrap();
    let mut guests = Vec::new();
    for seat in 3..=16 {
        guests.push(admit(&owner, port, &format!("玩家{seat}")).await.0);
    }
    let overflow = start(false, Ipv6Addr::LOCALHOST, port, "第17人".into()).await.unwrap();
    assert_eq!(wait(&overflow, |s| s["phase"] == "error").await["message"], "房间已满。");
    drop(old);
    wait(&owner, |s| s["peers"].as_array().unwrap().len() == 14).await;
    let (replacement, _) = admit(&owner, port, "递补".into()).await;
    let (high_seat, _) = admit(&owner, port, "第17人".into()).await;
    assert_eq!(replacement.state.lock().seat, 2);
    assert_eq!(high_seat.state.lock().seat, 17);
    owner.stop();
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
