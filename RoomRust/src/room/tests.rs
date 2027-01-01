use super::*;
use tokio::time::sleep;

pub(super) mod lan_game;

async fn wait(room: &Room, predicate: impl Fn(&Value) -> bool) -> Value {
    timeout(10 * SECOND, async {
        loop {
            let status = room.status();
            if predicate(&status) {
                return status;
            }
            assert_ne!(status["phase"], "error", "{status}");
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Timeout waiting for {}", room.status()))
}

async fn host() -> (Arc<Room>, u16) {
    let listener = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    // Keep the requested port occupied until the host publishes its replacement.
    let host = start(true, Ipv6Addr::LOCALHOST, port, "房主".into())
        .await
        .unwrap();
    let hosted = wait(&host, |s| s["phase"] == "hosting").await;
    let endpoint: std::net::SocketAddrV6 = hosted["address"].as_str().unwrap().parse().unwrap();
    assert_eq!(*endpoint.ip(), Ipv6Addr::LOCALHOST);
    assert_ne!(endpoint.port(), port);
    (host, endpoint.port())
}

async fn admit(host: &Room, port: u16, nickname: &str) -> (Arc<Room>, Uuid) {
    let guest = start(false, Ipv6Addr::LOCALHOST, port, nickname.into())
        .await
        .unwrap();
    let waiting = wait(&guest, |s| s["phase"] == "waiting").await;
    let roster = wait(host, |s| {
        s["peers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["pending"] == true && p["nickname"] == nickname)
    })
    .await;
    let candidate = roster["peers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["pending"] == true)
        .unwrap();
    assert_eq!(candidate["code"], waiting["code"]);
    assert_eq!(candidate["code"].as_str().unwrap().len(), 6);
    host.command(&json!({"action":"allow","id":candidate["id"]}))
        .unwrap();
    wait(&guest, |s| s["phase"] == "joined").await;
    (guest, parse_id(&candidate["id"]).unwrap())
}

async fn open_chat(room: Arc<Room>) -> (mpsc::Sender<Vec<u8>>, mpsc::Receiver<Vec<u8>>) {
    let (sender, input) = mpsc::channel(32);
    let (output, mut receiver) = mpsc::channel(32);
    tokio::spawn(async move { room.talk(input, output).await });
    assert_eq!(next(&mut receiver).await[0], 0);
    (sender, receiver)
}

async fn next(rx: &mut mpsc::Receiver<Vec<u8>>) -> Vec<u8> {
    timeout(3 * SECOND, rx.recv()).await.unwrap().unwrap()
}

#[tokio::test]
async fn join_reports_the_stage_that_actually_failed() {
    let mut attempt = Attempt::new(Role::Join, Stage::Room);
    let short = Duration::from_millis(35);
    let error = request_join(&mut attempt, std::future::pending(), b"test", short)
        .await.err().unwrap();
    let tcp = attempt.failure(&error);
    assert_eq!((tcp.stage, tcp.code), (Stage::Tcp, Code::Timeout));
    assert_eq!(tcp.detail.unwrap().step, Step::ConnectHost);
    assert!(tcp.ms >= 30);

    let listener = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let peer = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        socket.write_all(b"invalid handshake").await.unwrap();
    });
    let guest = start(false, Ipv6Addr::LOCALHOST, port, "测试".into()).await.unwrap();
    wait(&guest, |state| state["phase"] == "error").await;
    let handshake = guest.failure().unwrap();
    assert_eq!(handshake.stage, Stage::Handshake);
    assert_ne!(handshake.code, Code::Timeout);
    assert_eq!(handshake.detail.unwrap().step, Step::ClientHandshake);
    peer.await.unwrap();

    let (mut stream, _silent_host) = tokio::io::duplex(1024);
    let error = wait_approval(&mut attempt, &mut stream, short).await.unwrap_err();
    let approval = attempt.failure(&error);
    assert_eq!((approval.stage, approval.code), (Stage::Approval, Code::Timeout));
    assert_eq!(approval.detail.unwrap().step, Step::ReadApproval);
    assert!(approval.ms >= 30);
}

#[tokio::test]
async fn avatar_and_nickname_are_visible_before_approval() {
    let (host, port) = host().await;
    let guest = start_bound(None, Ipv6Addr::LOCALHOST, port, "小麦".into(), 11, Metrics::default()).unwrap();
    let waiting = wait(&guest, |s| s["phase"] == "waiting").await;
    let status = wait(&host, |s| s["peers"][0]["pending"] == true).await;
    let request = &status["peers"][0];
    assert_eq!(request["nickname"], "小麦");
    assert_eq!(request["avatar"], 11);
    assert_eq!(request["code"], waiting["code"]);
    assert_eq!(normalize_nickname("小麦\t   ").unwrap(), "小麦");
}

#[tokio::test]
async fn nickname_policy_and_voice() {
    assert!(normalize_nickname("a\nb").is_err());
    assert!(normalize_nickname(&"😀".repeat(13)).is_err());
    let (host, port) = host().await;
    let (alice, id) = admit(&host, port, "小麦").await;
    let (bob, _) = admit(&host, port, "阿岚").await;
    wait(&alice, |s| s["peers"].as_array().unwrap().len() == 2).await;
    let (a, mut first) = open_chat(alice.clone()).await;
    let (b, mut second) = open_chat(bob.clone()).await;
    a.send(vec![1, b'H', b'i']).await.unwrap();
    let message = next(&mut second).await;
    assert_eq!(message[0], 1);
    assert!(message.ends_with("小麦Hi".as_bytes()));
    assert_eq!(message, next(&mut first).await);
    b.send(vec![2]).await.unwrap();
    assert_eq!(next(&mut first).await[0], 2);
    assert_eq!(next(&mut second).await[0], 2);
    a.send(vec![3]).await.unwrap();
    assert_eq!(next(&mut second).await[0], 3);
    assert_eq!(next(&mut first).await[0], 3);
    a.send(vec![5; 641]).await.unwrap();
    let pcm = next(&mut second).await;
    assert_eq!(&pcm[..2], &[5, 2]);
    assert_eq!(pcm.len(), 642);
    host.command(&json!({"action":"blockPeerVoice","peerId":id.simple().to_string()}))
        .unwrap();
    wait(&alice, |s| s["memberVoiceAllowed"] == false).await;
    assert_eq!(next(&mut second).await[0], 4);
    assert_eq!(next(&mut first).await[0], 4);
    assert_eq!(next(&mut first).await, vec![6, 5]);
    host.command(&json!({"action":"blockMemberText"})).unwrap();
    wait(&bob, |s| s["memberTextAllowed"] == false).await;
    b.send(vec![1, b'x']).await.unwrap();
    assert_eq!(next(&mut second).await, vec![6, 4]);
    assert!(bob.command(&json!({"action":"allowMemberText"})).is_err());
    alice.stop();
    bob.stop();
    wait(&host, |s| s["peers"] == json!([])).await;
    host.stop();
}

#[tokio::test]
async fn chat_image_relay_obeys_text_permissions() {
    let (host, port) = host().await;
    let (alice, _) = admit(&host, port, "小麦").await;
    let (bob, _) = admit(&host, port, "阿岚").await;
    for room in [&alice, &bob] {
        wait(room, |s| s["chatImages"] == true && s["peers"].as_array().unwrap().len() == 2).await;
    }

    let (sender, mut own) = open_chat(alice.clone()).await;
    let (bob_input, mut received) = open_chat(bob.clone()).await;
    let (_host_input, mut hosted) = open_chat(host.clone()).await;
    // Bob's first chat message follows his capability announcement on the same TLS link.
    bob_input.send(vec![1, b'!']).await.unwrap();
    for view in [&mut own, &mut received, &mut hosted] {
        assert_eq!(next(view).await[0], 1);
    }
    // A padded JPEG header exercises framing and reassembly across TLS packets.
    let mut image = vec![10, 0xff, 0xd8, 0xff, 0xe0, 0x50, 0x02];
    image.extend([0u8; 0x5000]);
    image.extend([0xff, 0xc0, 0, 11, 8, 0, 1, 0, 1, 1, 1, 0x11, 0]);
    image.extend([0xff, 0xda, 0, 8, 1, 1, 0, 0, 63, 0, 0, 0xff, 0xd9]);
    sender.send(image.clone()).await.unwrap();
    for view in [&mut own, &mut received, &mut hosted] {
        let delivered = next(view).await;
        assert_eq!(delivered[0], 10);
        assert!(delivered.ends_with(&image[1..]));
    }

    host.command(&json!({"action":"blockMemberText"})).unwrap();
    wait(&alice, |s| s["memberTextAllowed"] == false).await;
    sender.send(image).await.unwrap();
    assert_eq!(next(&mut own).await, [6, 4]);
    assert!(timeout(Duration::from_millis(100), received.recv()).await.is_err());
    host.stop();
}

#[tokio::test]
async fn direct_files_fallback_and_host_controls() {
    let (host, port) = host().await;
    host.command(&json!({"action":"pauseRequests"})).unwrap();
    let rejected = start(false, Ipv6Addr::LOCALHOST, port, "".into())
        .await
        .unwrap();
    let denied = wait(&rejected, |s| s["phase"] == "error").await;
    assert!(denied["message"].as_str().unwrap().contains("暂停"));
    host.command(&json!({"action":"resumeRequests"})).unwrap();
    let (alice, a_id) = admit(&host, port, "甲").await;
    let (bob, b_id) = admit(&host, port, "乙").await;
    wait(&alice, |s| s["peers"].as_array().unwrap().len() == 2).await;
    // Introductions follow the roster on the same ordered TLS links. Receiving
    // a later policy on both links guarantees both peers know the direct key.
    host.command(&json!({"action":"blockMemberText"})).unwrap();
    for guest in [&alice, &bob] {
        wait(guest, |s| s["memberTextAllowed"] == false).await;
    }
    let mut data = vec![TAG];
    data.extend(b_id.to_bytes_le());
    data.push(DATA);
    data.extend(Uuid::new_v4().to_bytes_le());
    data.extend(0_u64.to_le_bytes());
    data.extend([5; 8192]);
    for (relay, path) in [(false, "direct"), (true, "relay"), (false, "relay")] {
        if !relay && path == "relay" {
            // Invalidate only Bob's direct connection. Alice must retry this
            // very frame over the room without a relay-only preference.
            bob.state.lock().direct.as_ref().unwrap().keep_peers(&[]);
        }
        let sent = alice.send_file(data.clone(), relay).await.unwrap();
        assert_eq!(sent.as_deref(), Some(path));
        let (frame, incoming) = timeout(3 * SECOND, async {
            loop {
                if let Some(frame) = bob.take_file() {
                    return frame;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(incoming.as_deref(), Some(path));
        assert_eq!(file_target(&frame), a_id);
        assert_eq!(&frame[17..], &data[17..]);
    }
    assert_eq!(alice.status()["directSent"], 8192);
    assert_eq!(bob.status()["directReceived"], 8192);
    host.command(&json!({"action":"blockPeerFiles","peerId":a_id.simple().to_string()}))
        .unwrap();
    wait(&alice, |s| s["memberFilesAllowed"] == false).await;
    wait(&bob, |s| s["peers"][1]["canSendFiles"] == false).await;
    assert!(alice.send_file(data.clone(), false).await.is_err());
    assert_eq!(alice.status()["peers"][0]["canSendFiles"], true);
    host.command(&json!({"action":"resetPeerPermissions","peerId":a_id.simple().to_string()}))
        .unwrap();
    wait(&alice, |s| s["memberFilesAllowed"] == true).await;
    host.command(&json!({"action":"blockMemberFiles"})).unwrap();
    wait(&bob, |s| s["memberFilesAllowed"] == false).await;
    wait(&alice, |s| s["memberFilesAllowed"] == false).await;
    assert!(alice.send_file(data.clone(), true).await.is_err());
    // Members can still exchange files with the host when P2P is disabled.
    assert_eq!(
        host.send_file(data.clone(), false)
            .await
            .unwrap()
            .as_deref(),
        Some("host")
    );
    let (frame, path) = timeout(3 * SECOND, async {
        loop {
            if let Some(result) = bob.take_file() {
                break result;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(path.as_deref(), Some("host"));
    assert_eq!(file_target(&frame), host.state.lock().id);
    assert_eq!(frame[17..], data[17..]);
    host.stop();
    wait(&alice, |s| s["phase"] == "error").await;
    bob.stop();
}
