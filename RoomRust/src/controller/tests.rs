//! Exercise the production pump and controller commands with three independent
//! IPv6 loopback TLS sessions. Skip only the machine's public network setup.
use super::*;
use crate::files::BLOCK_SIZE;
use sha2::{Digest, Sha256};
use std::{fs, path::Path};
use tokio::{
    net::TcpListener,
    time::{sleep, timeout},
};
use uuid::Uuid;

#[test]
fn room_address_accepts_legacy_and_explicit_port() {
    let ip = "240e::1";
    assert_eq!(parse_room(ip).unwrap().1, DEFAULT_PORT);
    assert_eq!(parse_room("[240e::1]:52631").unwrap().1, 52631);
    for (invalid, step) in [
        ("[240e::1]:0", Step::ParsePort),
        ("[240e::1]:65536", Step::ParsePort),
        ("[240e::1]:80", Step::ParsePort),
        ("[::1]:52631", Step::PublicAddress),
        ("[240e::1", Step::ParseAddress),
    ] {
        let error = parse_room(invalid).unwrap_err();
        let event = Attempt::new(Role::Join, Stage::Address).failure(&error);
        assert_eq!(event.detail.unwrap().step, step);
        assert!(!serde_json::to_string(&event).unwrap().contains(invalid));
    }
}

async fn wait(client: &Controller, condition: impl Fn(&Value) -> bool) -> Value {
    timeout(Duration::from_secs(8), async {
        loop {
            let snapshot = client.status();
            if condition(&snapshot) {
                return snapshot;
            }
            assert_ne!(snapshot["phase"], "error", "{snapshot}");
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Timeout waiting for {}", client.status()))
}

async fn session(port: u16, inbox: &Path, nickname: &str, host: Option<&Controller>) -> Controller {
    let room = room::start(host.is_none(), Ipv6Addr::LOCALHOST, port, nickname.into())
        .await
        .unwrap();
    let files = FileTransfers::new(inbox.to_owned(), None, None, None);
    let client = Controller::default();
    {
        let mut session = client.0.lock();
        session.current = Some((room.clone(), files.clone()));
        session.task = Some(tokio::spawn(
            async move { pump(&room, &files, |_| {}).await.unwrap() },
        ));
    }
    if let Some(host) = host {
        let pending = wait(&client, |s| s["phase"] == "waiting").await;
        let roster = wait(host, |s| {
            s["peers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["pending"] == true && p["nickname"] == nickname)
        })
        .await;
        let guest = roster["peers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["pending"] == true)
            .unwrap();
        assert_eq!(guest["code"], pending["code"]);
        host.command(json!({"action":"allow","id":guest["id"]}))
            .unwrap();
        wait(&client, |s| s["phase"] == "joined").await;
    } else {
        wait(&client, |s| s["phase"] == "hosting").await;
    }
    client
}

async fn offer(
    sender: &Controller,
    receiver: &Controller,
    data: &[u8],
    name: &str,
    resume_key: &str,
) -> Uuid {
    let roster = wait(sender, |s| s["peers"].as_array().unwrap().len() == 2).await;
    let peer = roster["peers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["nickname"] == "接收端")
        .unwrap();
    let id = Uuid::new_v4();
    let key = id.simple().to_string();
    let mut digest = Sha256::new();
    for block in data.chunks(BLOCK_SIZE) {
        digest.update(Sha256::digest(block));
    }
    sender.command(json!({
        "action":"offerFile","id":key,"peerId":peer["id"],"fileName":name,
        "size":data.len(),"resumeKey":resume_key.repeat(32),"fingerprint":hex::encode_upper(digest.finalize())
    })).unwrap();
    wait(receiver, |s| {
        s["transfers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|job| job["id"] == key && job["phase"] == "offered")
    })
    .await;
    receiver
        .command(json!({"action":"acceptFile","id":key}))
        .unwrap();
    wait(sender, |s| {
        s["transfers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|job| job["id"] == key && job["phase"] == "sending")
    })
    .await;
    id
}

#[tokio::test]
async fn pump_resumes_a_direct_file_over_relay_after_rejoining() {
    let temp = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let host = session(port, &temp.path().join("host"), "房主", None).await;
    let inbox = temp.path().join("received");
    let outbox = temp.path().join("sent");
    let receiver = session(port, &inbox, "接收端", Some(&host)).await;
    let sender = session(port, &outbox, "发送端", Some(&host)).await;
    let data: Vec<_> = (0..BLOCK_SIZE + 40_003).map(|i| (i % 251) as u8).collect();
    let first = offer(&sender, &receiver, &data, "地图.bin", "42").await;
    timeout(
        Duration::from_secs(10),
        sender
            .active()
            .unwrap()
            .1
            .upload(first, 0, data[..BLOCK_SIZE].to_vec()),
    )
    .await
    .unwrap()
    .unwrap();
    for client in [&sender, &receiver] {
        let state = client.status();
        assert_eq!(state["transfers"][0]["path"], "direct");
        assert_eq!(state["transfers"][0]["completed"], BLOCK_SIZE);
    }
    let visible = wait(&host, |s| {
        s["memberFileTasks"][0]["completed"] == BLOCK_SIZE
    })
    .await;
    let task = &visible["memberFileTasks"][0];
    assert_eq!(task["sender"], "发送端");
    assert_eq!(task["receiver"], "接收端");
    assert_eq!(task["path"], "direct");
    sender.stop();
    wait(&receiver, |s| s["transfers"][0]["phase"] == "paused").await;
    assert!(!inbox.join("地图.bin").exists());

    // Same original file and resume key, new room membership and transfer ID.
    let sender = session(port, &outbox, "发送端", Some(&host)).await;
    sender
        .command(json!({"action":"setFileSettings","fileSettings":{
            "acceptIncoming":true,"relayOnly":true,"maxReceiveMb":4096,"saveToDesktop":false
        }}))
        .unwrap();
    let second = offer(&sender, &receiver, &data, "地图.bin", "42").await;
    let start = sender.status();
    assert_eq!(start["transfers"][0]["completed"], BLOCK_SIZE);
    assert_eq!(
        start["transfers"][0]["prefix"],
        hex::encode_upper(Sha256::digest(Sha256::digest(&data[..BLOCK_SIZE])))
    );
    timeout(
        Duration::from_secs(10),
        sender
            .active()
            .unwrap()
            .1
            .upload(second, BLOCK_SIZE as u64, data[BLOCK_SIZE..].to_vec()),
    )
    .await
    .unwrap()
    .unwrap();
    for client in [&sender, &receiver] {
        let state = wait(client, |s| s["transfers"][0]["phase"] == "done").await;
        assert_eq!(state["transfers"][0]["path"], "relay");
        assert_eq!(state["transfers"][0]["completed"], data.len());
    }
    assert_eq!(fs::read(inbox.join("地图.bin")).unwrap(), data);
    assert_eq!(receiver.status()["directReceived"], BLOCK_SIZE);
    assert_eq!(sender.status()["directSent"], 0);
    assert_eq!(host.status()["transfers"], json!([]));
    wait(&host, |s| s["memberFileTasks"] == json!([])).await;
    sender.stop();
    receiver.stop();
    host.stop();
}

#[tokio::test]
async fn host_can_stop_one_member_file_on_either_path() {
    let temp = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let host = session(port, &temp.path().join("host"), "房主", None).await;
    let inbox = temp.path().join("received");
    let receiver = session(port, &inbox, "接收端", Some(&host)).await;
    let sender = session(port, &temp.path().join("sent"), "发送端", Some(&host)).await;
    let data = vec![73; BLOCK_SIZE + 1];
    let direct = offer(&sender, &receiver, &data, "直连.bin", "41").await;
    sender
        .command(json!({"action":"setFileSettings","fileSettings":{
            "acceptIncoming":true,"relayOnly":true,"maxReceiveMb":4096,"saveToDesktop":false
        }}))
        .unwrap();
    let relay = offer(&sender, &receiver, &data, "转发.bin", "42").await;
    for (id, expected_path) in [(direct, "direct"), (relay, "relay")] {
        let key = id.simple().to_string();
        sender
            .active()
            .unwrap()
            .1
            .upload(id, 0, data[..BLOCK_SIZE].to_vec())
            .await
            .unwrap();
        let status = wait(&host, |s| {
            s["memberFileTasks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|task| task["id"] == key && task["completed"] == BLOCK_SIZE)
        })
        .await;
        let task = status["memberFileTasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|task| task["id"] == key)
            .unwrap();
        assert_eq!(task["path"], expected_path);
        assert_eq!(sender.status()["memberFileTasks"], json!([]));
        let command = json!({"action":"stopMemberFile","id":key,
            "senderId":task["senderId"],"receiverId":task["receiverId"]});
        assert!(sender.command(command.clone()).is_err());
        host.command(command).unwrap();
        for client in [&sender, &receiver] {
            wait(client, |s| {
                s["transfers"].as_array().unwrap().iter().any(|job| {
                    job["id"] == key
                        && job["phase"] == "cancelled"
                        && job["message"] == "房主已停止传输。"
                })
            })
            .await;
        }
        assert!(sender
            .active()
            .unwrap()
            .1
            .upload(id, BLOCK_SIZE as u64, vec![73])
            .await
            .is_err());
        assert!(!inbox.join(task["fileName"].as_str().unwrap()).exists());
    }
    assert_eq!(host.status()["memberFileTasks"], json!([]));
    sender.stop();
    receiver.stop();
    host.stop();
}
