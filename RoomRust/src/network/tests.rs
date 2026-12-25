use super::*;
use tokio::time::{sleep, timeout};

#[tokio::test]
async fn occupied_ports_are_replaced() -> Result<()> {
    let ip = Ipv6Addr::LOCALHOST;
    let busy_tcp = listen(ip, 0).await?;
    let tcp_port = busy_tcp.local_addr()?.port();
    let replacement = listen(ip, tcp_port).await?;
    assert_ne!(replacement.local_addr()?.port(), tcp_port);
    let busy_udp = bind_udp(ip, 0).await?;
    let udp_port = busy_udp.local_addr()?.port();
    let udp = bind_udp(ip, udp_port).await?;
    assert_ne!(udp.local_addr()?.port(), udp_port);
    let expected = format!("http://{}/", replacement.local_addr()?);
    let probe = crate::phone::Probe::new(replacement);
    let url = probe.challenge()?;
    assert!(url["url"].as_str().unwrap().starts_with(&expected));
    Ok(())
}

#[tokio::test]
async fn firewall_gate_precedes_listen_and_tracks_the_fallback_port() -> Result<()> {
    use std::net::TcpStream;
    let ip = Ipv6Addr::LOCALHOST;
    let occupied = listen(ip, 0).await?;
    let busy = occupied.local_addr()?.port();
    let mut authorized = 0;
    let listener = listen_with(ip, busy, |port| {
        authorized = port;
        async move {
            assert_ne!(port, busy);
            let addr = SocketAddr::from((ip, port));
            assert!(TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_err());
            Ok(())
        }
    }).await?;
    assert_eq!(listener.local_addr()?.port(), authorized);
    let _client = tokio::net::TcpStream::connect((ip, authorized)).await?;
    Ok(())
}

#[tokio::test]
async fn rejected_rule_releases_the_reserved_port() -> Result<()> {
    let ip = Ipv6Addr::LOCALHOST;
    let mut reserved = 0;
    let result = listen_with(ip, 0, |port| {
        reserved = port;
        async { anyhow::bail!("rule rejected") }
    }).await;
    assert_eq!(result.unwrap_err().to_string(), "rule rejected");
    assert_ne!(reserved, 0);
    assert_eq!(listen(ip, reserved).await?.local_addr()?.port(), reserved);
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn udp_authorizes_before_bind_and_withdraws_occupied_ports() -> Result<()> {
    use crate::platform::{NetworkLease, PlatformFuture};
    #[derive(Default)]
    struct Rules(Mutex<Vec<(u16, bool)>>);
    impl NetworkLease for Rules {
        fn open_ethernet(&self, _: u8, _: u8) -> PlatformFuture<'_, Device> {
            unreachable!()
        }
        fn allow(&self, ip: Ipv6Addr, port: u16, udp: bool) -> PlatformFuture<'_, ()> {
            Box::pin(async move {
                assert!(udp);
                let retry = !self.0.lock().is_empty();
                if retry {
                    // The replacement must still be unbound when the rule is requested.
                    drop(bind_udp_exact(ip, port)?);
                }
                self.0.lock().push((port, true));
                Ok(())
            })
        }
        fn release_udp(&self, port: u16) -> PlatformFuture<'_, ()> {
            Box::pin(async move {
                self.0.lock().push((port, false));
                Ok(())
            })
        }
    }
    let ip = Ipv6Addr::LOCALHOST;
    let busy = bind_udp_exact(ip, 0)?;
    let old = busy.local_addr()?.port();
    let rules = Rules::default();
    let replacement = bind_authorized_udp(ip, old, &rules).await?;
    let new = replacement.local_addr()?.port();
    assert_ne!(old, new);
    assert_eq!(*rules.0.lock(), [(old, true), (old, false), (new, true)]);
    Ok(())
}

#[test]
fn only_port_conflicts_trigger_retry() {
    use std::io::ErrorKind;
    for kind in [ErrorKind::PermissionDenied, ErrorKind::AddrInUse, ErrorKind::AddrNotAvailable] {
        let result = select_port(DEFAULT_PORT, |port| {
            if port == 0 { Ok(()) } else { Err(kind.into()) }
        });
        assert_eq!(result.is_ok(), kind != ErrorKind::AddrNotAvailable);
    }
}

struct Node {
    net: Network,
    peer: Peer,
    push: mpsc::Sender<Vec<u8>>,
    delivered: mpsc::Receiver<Vec<u8>>,
}

async fn node(seat: u8) -> Node {
    let mac = [2, 0, 0, 0, 0, seat];
    let (push, read) = mpsc::channel(16);
    let (write, delivered) = mpsc::channel(16);
    let device = Device { mac, read, write };
    let net = Network::new(Ipv6Addr::LOCALHOST, 7, seat, device).await.unwrap();
    let peer = Peer {
        id: Uuid::new_v4(),
        seat,
        mac,
        endpoint: net.endpoint(),
    };
    assert_ne!(peer.endpoint, [0; 82], "loopback UDP unavailable");
    Node {
        net,
        peer,
        push,
        delivered,
    }
}

fn ipx(source: Mac, destination: Mac) -> Vec<u8> {
    [&destination[..], &source, &[0x81, 0x37], &[7; 40]].concat()
}

fn unicast(sender: &Node, to: &Node) -> Vec<u8> {
    ipx(sender.peer.mac, to.peer.mac)
}

async fn expect(node: &mut Node, packet: &[u8]) {
    let actual = timeout(Duration::from_secs(3), node.delivered.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(actual, packet);
}

#[tokio::test]
async fn roster_refresh_preserves_channel_state_and_rejects_reused_keys() {
    let host = node(1).await;
    let member = node(2).await;
    let newcomer = node(3).await;
    let owner = host.peer.id;
    let publish = |list| host.net.configure(owner, owner, list);
    publish(vec![member.peer.clone()]).unwrap();
    let seal = || {
        let mut state = host.net.0.state.lock();
        let channel = state.routes.get_mut(&2).unwrap().channel.as_mut().unwrap();
        let mut packet = [0; MAX_PACKET];
        channel.seal(&[1; 9], true, &mut packet).unwrap();
        u64::from_be_bytes(packet[4..12].try_into().unwrap())
    };
    assert_eq!(seal(), 1);
    publish(vec![member.peer.clone()]).unwrap();
    assert_eq!(seal(), 2);

    let mut invalid = newcomer.peer.clone();
    invalid.endpoint[18..].fill(0xff);
    assert!(publish(vec![invalid]).is_err());
    assert_eq!(seal(), 3); // failed update must be atomic
    let mut changed = member.peer.clone();
    changed.endpoint = newcomer.peer.endpoint;
    assert!(publish(vec![changed]).is_err());
    for range in [0..18, 18..82] {
        let mut duplicate = newcomer.peer.clone();
        duplicate.endpoint[range.clone()].copy_from_slice(&member.peer.endpoint[range]);
        assert!(publish(vec![member.peer.clone(), duplicate]).is_err());
    }
    publish(vec![]).unwrap();
    assert!(publish(vec![member.peer.clone()]).is_err());
    let replacement = node(2).await;
    publish(vec![replacement.peer.clone()]).unwrap();
    assert_eq!(seal(), 1);
}

#[tokio::test]
async fn tls_routing_checks_sender_and_recipient_and_never_refloods() {
    let host = node(1).await;
    let guest = node(2).await;
    let mut target = node(3).await;
    let owner = host.peer.id;
    host.net
        .configure(owner, owner, vec![guest.peer.clone(), target.peer.clone()])
        .unwrap();
    target
        .net
        .configure(
            target.peer.id,
            owner,
            vec![host.peer.clone(), guest.peer.clone()],
        )
        .unwrap();
    let mut ports = host.net.0.ports.lock().take().unwrap();
    let packet = unicast(&guest, &target);
    let frame = [&[ROUTED, 2, 3, DATA][..], &packet].concat();
    host.net.receive(&frame, Some(target.peer.id));
    host.net.receive(&frame, None);
    let mut invalid = frame.clone();
    invalid[2] = 1;
    host.net.receive(&invalid, Some(guest.peer.id));
    assert!(ports.tcp.try_recv().is_err());
    host.net.receive(&frame, Some(guest.peer.id));
    let queued = ports.tcp.try_recv().unwrap();
    assert_eq!(host.net.relay_target(&queued), Some(target.peer.id));
    target.net.receive(&queued.packet, None);
    expect(&mut target, &packet).await;
    assert_eq!(host.net.counters(), (1, 0));
    assert_eq!(target.net.counters(), (0, 1));
    // Neither a new occupant of the sender seat nor a new occupant of the
    // target seat may inherit the first occupant's queued frame.
    let replacement = node(2).await;
    host.net
        .configure(
            owner,
            owner,
            vec![replacement.peer.clone(), target.peer.clone()],
        )
        .unwrap();
    assert_eq!(host.net.relay_target(&queued), None);
    host.net.receive(&frame, Some(replacement.peer.id));
    let queued = ports.tcp.try_recv().unwrap();
    assert_eq!(host.net.relay_target(&queued), Some(target.peer.id));
    host.net
        .configure(owner, owner, vec![replacement.peer.clone(), node(3).await.peer])
        .unwrap();
    assert_eq!(host.net.relay_target(&queued), None);
}

// Simulate a TLS callback with in-memory delivery. UDP traffic is carried by
// real local IPv6 sockets, with a controllable link between the two guests.
#[tokio::test]
async fn loopback_partial_udp_failure_relay_recovery_and_broadcast() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let mut host = node(1).await;
    let guest = node(2).await;
    let mut target = node(3).await;
    let owner = host.peer.id;
    let guest_id = guest.peer.id;
    let target_id = target.peer.id;
    let relay = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let port = relay.local_addr().unwrap().port().to_le_bytes();
    let via_proxy = |peer: &Peer| {
        let mut routed = peer.clone();
        routed.endpoint[16..18].copy_from_slice(&port);
        routed
    };
    let blocked = Arc::new(AtomicBool::new(true));
    let block = blocked.clone();
    let guest_addr = native::decode(&guest.peer.endpoint, true).unwrap().0;
    let target_addr = native::decode(&target.peer.endpoint, true).unwrap().0;
    let proxy = tokio::spawn(async move {
        let mut buf = [0; MAX_PACKET];
        loop {
            let (n, source) = relay.recv_from(&mut buf).await.unwrap();
            if block.load(Ordering::Relaxed) {
                continue;
            }
            let dest = if source == SocketAddr::V6(guest_addr) {
                target_addr
            } else {
                guest_addr
            };
            relay.send_to(&buf[..n], dest).await.unwrap();
        }
    });

    host.net
        .configure(owner, owner, vec![guest.peer.clone(), target.peer.clone()])
        .unwrap();
    guest
        .net
        .configure(
            guest_id,
            owner,
            vec![host.peer.clone(), via_proxy(&target.peer)],
        )
        .unwrap();
    target
        .net
        .configure(
            target_id,
            owner,
            vec![host.peer.clone(), via_proxy(&guest.peer)],
        )
        .unwrap();
    let mut workers = Vec::new();
    for node in [&host, &guest, &target] {
        let network = node.net.clone();
        let sender = node.peer.id;
        let (h, g, t) = (host.net.clone(), guest.net.clone(), target.net.clone());
        workers.push(tokio::spawn(async move {
            network
                .run(move |id, data| {
                    if sender != owner {
                        assert_eq!(id, owner);
                        h.receive(&data, Some(sender));
                    } else if id == guest_id {
                        g.receive(&data, None);
                    } else {
                        assert_eq!(id, target_id);
                        t.receive(&data, None);
                    }
                })
                .await
        }));
    }

    async fn wait_path(source: &Network, destination: Uuid, route: &str) {
        timeout(Duration::from_secs(9), async {
            while !matches!(source.status(destination),Some((path,Some(_))) if path == route) {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    }

    wait_path(&guest.net, owner, "direct").await;
    wait_path(&guest.net, target_id, "relay").await;
    let broadcast = ipx(guest.peer.mac, [0xff; 6]);
    guest.push.send(broadcast.clone()).await.unwrap();
    expect(&mut host, &broadcast).await;
    expect(&mut target, &broadcast).await;
    assert_eq!(host.net.counters(), (1, 1));

    blocked.store(false, Ordering::Relaxed);
    wait_path(&guest.net, target_id, "direct").await;
    let packet = unicast(&guest, &target);
    guest.push.send(packet.clone()).await.unwrap();
    expect(&mut target, &packet).await;
    assert_eq!(host.net.counters(), (1, 1));

    blocked.store(true, Ordering::Relaxed);
    wait_path(&guest.net, target_id, "relay").await;
    guest.push.send(packet.clone()).await.unwrap();
    expect(&mut target, &packet).await;
    assert_eq!(host.net.counters(), (2, 1));

    proxy.abort();
    for worker in workers {
        worker.abort();
        assert!(worker.await.unwrap_err().is_cancelled());
    }
}
