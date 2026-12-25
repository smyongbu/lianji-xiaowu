use super::*;
use sha2::{Digest, Sha256};
use tempfile::tempdir;
use tokio::time::{sleep, timeout};

#[test]
fn file_offer_accepts_200_gib_at_64_bit_boundary() {
    let limit = 200u64 * 1024 * 1024 * 1024;
    let mut offer = Vec::from(limit.to_be_bytes());
    offer.extend_from_slice(b"folder.tar");
    assert_eq!(
        observed_offer(OFFER, &offer),
        Some(("folder.tar".into(), limit))
    );
    offer[..8].copy_from_slice(&(limit + 1).to_be_bytes());
    assert!(observed_offer(OFFER, &offer).is_none());
    assert_eq!(Settings::default().max_receive_mb * 1024 * 1024, limit);
}

fn peer(id: Uuid) -> Value {
    json!({"id":id.simple().to_string(), "ip":"10.252.31.2", "nickname":"小麦",
        "canSendFiles":true, "canResumeFiles":true, "pending":false})
}

fn offer(id: Uuid, recipient: Uuid, data: &[u8], resume: bool) -> Value {
    let mut command = json!({
        "id":id.simple().to_string(), "action":"offerFile", "peerId":recipient.simple().to_string(),
        "fileName":"测试.bin","size":data.len()
    });
    if resume {
        let mut digest = Sha256::new();
        for block in data.chunks(BLOCK_SIZE) {
            digest.update(Sha256::digest(block));
        }
        command["resumeKey"] = json!("AA".repeat(32));
        command["fingerprint"] = json!(hex::encode_upper(digest.finalize()));
    }
    command
}

async fn frame(files: &FileTransfers) -> Vec<u8> {
    timeout(Duration::from_secs(5), async {
        loop {
            if let Some((frame, _)) = files.next_frame() {
                return frame;
            }
            sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("frame timed out")
}

fn deliver(files: &FileTransfers, from: Uuid, mut packet: Vec<u8>, route: Option<&str>) {
    packet[1..17].copy_from_slice(&from.to_bytes_le());
    files.receive(&packet, &[peer(from)], route);
}

struct Pair {
    a: FileTransfers,
    b: FileTransfers,
    sender: Uuid,
    target: Uuid,
}

impl Pair {
    fn new(root: &std::path::Path) -> Self {
        Self {
            a: FileTransfers::new(root.join("send"), None, None, None),
            b: FileTransfers::new(
                root.join("documents"),
                Some(root.join("desktop")),
                Some(root.join("downloads")),
                Some(root.join("prefs.json")),
            ),
            sender: Uuid::new_v4(),
            target: Uuid::new_v4(),
        }
    }

    async fn start(&self, data: &[u8], resume: bool) -> Uuid {
        self.start_named("测试.bin", data, resume).await
    }

    async fn start_named(&self, name: &str, data: &[u8], resume: bool) -> Uuid {
        let id = Uuid::new_v4();
        let mut command = offer(id, self.target, data, resume);
        command["fileName"] = json!(name);
        self.a.execute(&command, &[peer(self.target)]).unwrap();
        let request = frame(&self.a).await;
        assert_eq!(request[0], 2);
        assert_eq!(&request[1..17], &self.target.to_bytes_le());
        assert_eq!(&request[18..34], &id.to_bytes_le());
        assert_eq!(request[17], if resume { 9 } else { 0 });
        deliver(&self.b, self.sender, request, None);
        self.b
            .execute(
                &json!({"action":"acceptFile","id":id.simple().to_string()}),
                &[],
            )
            .unwrap();
        deliver(&self.a, self.target, frame(&self.b).await, None);
        id
    }

    async fn block(&self, id: Uuid, offset: u64, data: &[u8]) {
        let tx = self.a.clone();
        let block = data.to_vec();
        let sent = tokio::spawn(async move { tx.upload(id, offset, block).await });
        let mut received = 0;
        while received < data.len() {
            let packet = frame(&self.a).await;
            assert_eq!(packet[17], DATA);
            assert!(packet.len() <= MAX_FRAME);
            received += packet.len() - HEADER - 8;
            self.a.mark_sent(&packet, "direct");
            deliver(&self.b, self.sender, packet.clone(), Some("direct"));
            // A lost transport ACK must not cause duplicated output or double application ACKs.
            deliver(&self.b, self.sender, packet.clone(), Some("relay"));
            deliver(&self.b, self.sender, packet, Some("direct"));
        }
        assert_eq!(self.b.status()[0]["path"], "relay");
        assert!(!sent.is_finished());
        let ack = frame(&self.b).await;
        assert_eq!(ack[17], ACK);
        assert!(self.b.next_frame().is_none());
        deliver(&self.a, self.target, ack, None);
        sent.await.unwrap().unwrap();
    }

    async fn finish(&self) {
        let finish = frame(&self.a).await;
        assert_eq!(finish[17], FINISH);
        deliver(&self.b, self.sender, finish.clone(), None);
        deliver(&self.b, self.sender, finish, None);
        let result = frame(&self.b).await;
        assert_eq!(result[17], COMPLETE);
        deliver(&self.a, self.target, result, None);
        assert_eq!(self.a.status()[0]["phase"], "done");
        assert_eq!(self.b.status()[0]["phase"], "done");
    }
}

fn archive_block(tar: &mut Vec<u8>, name: &str, kind: u8, data: &[u8]) {
    let mut header = [0; 512];
    header[..name.len()].copy_from_slice(name.as_bytes());
    header[124..135].copy_from_slice(format!("{:011o}", data.len()).as_bytes());
    header[148..156].fill(b' ');
    header[156] = kind;
    header[257..263].copy_from_slice(b"ustar\0");
    let sum: u32 = header.iter().map(|&byte| u32::from(byte)).sum();
    header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    tar.extend(header);
    tar.extend(data);
    tar.resize(tar.len().next_multiple_of(512), 0);
}

fn sample_archive(marked: bool, filename: &str) -> Vec<u8> {
    let mut tar = Vec::new();
    if marked {
        archive_block(
            &mut tar,
            "BridgeRoomFolder",
            b'g',
            b"23 BridgeRoom.folder=1\n",
        );
    }
    for (path, data) in [
        ("项目/", None),
        ("项目/空目录/", None),
        ("项目/资料/", None),
        (filename, Some(b"hello".as_slice())),
    ] {
        let length = data.map_or(0, <[u8]>::len);
        let path_record = format!(" path={path}\n");
        let pax = format!("{}{path_record}9 size={length}\n", path_record.len() + 2);
        archive_block(&mut tar, "PaxHeader", b'x', pax.as_bytes());
        archive_block(
            &mut tar,
            "entry",
            if data.is_some() { b'0' } else { b'5' },
            data.unwrap_or_default(),
        );
    }
    tar.resize(tar.len() + 1024, 0);
    tar
}

#[tokio::test]
async fn folder_is_restored_without_clobbering_and_a_repeated_offer_uses_receipt() {
    let temp = tempdir().unwrap();
    let pair = Pair::new(temp.path());
    let inbox = temp.path().join("documents");
    fs::create_dir_all(inbox.join("项目")).unwrap();
    fs::write(inbox.join("项目/原文件"), b"keep").unwrap();
    let data = sample_archive(true, "项目/资料/readme.txt");
    let id = pair.start_named("项目.tar", &data, true).await;
    pair.block(id, 0, &data).await;
    pair.finish().await;
    assert_eq!(
        fs::read(inbox.join("项目 (1)/资料/readme.txt")).unwrap(),
        b"hello"
    );
    assert!(inbox.join("项目 (1)/空目录").is_dir());
    assert_eq!(fs::read(inbox.join("项目/原文件")).unwrap(), b"keep");
    assert!(!inbox.join("项目.tar").exists());

    let retry = Pair::new(temp.path());
    retry.start_named("项目.tar", &data, true).await;
    assert_eq!(retry.a.status()[0]["phase"], "done");
    assert!(!inbox.join("项目 (2)").exists());
}

#[tokio::test]
async fn ordinary_tar_stays_a_file_and_unrestorable_archive_is_kept() {
    for (marked, filename) in [(false, "项目/资料/readme.txt"), (true, "项目/资料/../bad")]
    {
        let temp = tempdir().unwrap();
        let pair = Pair::new(temp.path());
        let data = sample_archive(marked, filename);
        let id = pair.start_named("项目.tar", &data, false).await;
        pair.block(id, 0, &data).await;
        pair.finish().await;
        let inbox = temp.path().join("documents");
        assert_eq!(fs::read(inbox.join("项目.tar")).unwrap(), data);
        assert!(!inbox.join("项目").exists());
        assert!(!inbox.join("bad").exists());
        assert_eq!(pair.b.status()[0]["unpackWarning"].is_string(), marked);
    }
}

#[tokio::test]
async fn legacy_transfer_does_not_replace_existing_file() {
    let temp = tempdir().unwrap();
    let pair = Pair::new(temp.path());
    let data = [2; 38_000];
    let id = pair.start(&data, false).await;
    let folder = temp.path().join("documents");
    fs::write(folder.join("测试.bin"), b"existing").unwrap();
    assert!(pair.a.upload(id, 1, data.to_vec()).await.is_err());
    pair.block(id, 0, &data).await;
    pair.finish().await;
    assert_eq!(fs::read(folder.join("测试.bin")).unwrap(), b"existing");
    assert_eq!(fs::read(folder.join("测试 (1).bin")).unwrap(), data);
}

#[tokio::test]
async fn resume_across_sessions_and_folder_changes_reuses_only_committed_bytes() {
    let temp = tempdir().unwrap();
    let first = Pair::new(temp.path());
    let data = vec![0xb6; BLOCK_SIZE + 42_000];
    let id = first.start(&data, true).await;
    first.block(id, 0, &data[..BLOCK_SIZE]).await;
    let tx = first.a.clone();
    let tail = data[BLOCK_SIZE..].to_vec();
    let sending = tokio::spawn(async move { tx.upload(id, BLOCK_SIZE as u64, tail).await });
    deliver(
        &first.b,
        first.sender,
        frame(&first.a).await,
        Some("direct"),
    );
    first.b.check_peers(&[]);
    first.a.close();
    assert!(sending.await.unwrap().is_err());
    assert_eq!(first.b.status()[0]["phase"], "paused");
    assert_eq!(first.b.status()[0]["completed"], BLOCK_SIZE);
    first.b.close();

    let second = Pair::new(temp.path());
    second
        .b
        .execute(
            &json!({"action":"setFileSettings","fileSettings":{
                "saveToDesktop":true,"acceptIncoming":true,"maxReceiveMb":100,"relayOnly":true
            }}),
            &[],
        )
        .unwrap();
    let id = second.start(&data, true).await;
    assert_eq!(second.a.status()[0]["completed"], BLOCK_SIZE);
    let prefix = Sha256::digest(Sha256::digest(&data[..BLOCK_SIZE]));
    assert_eq!(second.a.status()[0]["prefix"], hex::encode_upper(prefix));
    assert_eq!(second.b.status()[0]["saveToDesktop"], false);
    second
        .block(id, BLOCK_SIZE as u64, &data[BLOCK_SIZE..])
        .await;
    second.finish().await;
    assert_eq!(
        fs::read(temp.path().join("documents/测试.bin")).unwrap(),
        data
    );
    // A missing completion ACK should be recoverable without writing another file.
    let third = Pair::new(temp.path());
    third.start(&data, true).await;
    assert_eq!(third.a.status()[0]["phase"], "done");
    assert!(!temp.path().join("documents/测试 (1).bin").exists());
}

fn change_location(
    files: &FileTransfers,
    location: &str,
    path: Option<&std::path::Path>,
) -> Result<()> {
    files.execute(&json!({"action":"setFileSettings","fileSettings":{
        "location":location,"customPath":path,"acceptIncoming":true,"maxReceiveMb":100,"relayOnly":false
    }}), &[])
}

#[tokio::test]
async fn custom_folder_survives_restart_and_resumes_after_switching_to_downloads() {
    let temp = tempdir().unwrap();
    let custom = temp.path().join("接收 文件");
    fs::create_dir(&custom).unwrap();
    let first = Pair::new(temp.path());
    change_location(&first.b, "custom", Some(&custom)).unwrap();
    let data = vec![9; BLOCK_SIZE + 3];
    let id = first.start(&data, true).await;
    first.block(id, 0, &data[..BLOCK_SIZE]).await;
    first.b.close();
    first.a.close();

    let next = Pair::new(temp.path());
    assert_eq!(next.b.settings()["customPath"], json!(custom));
    assert_eq!(
        next.b
            .folder_for(&json!({"action":"openReceiveFolder"}))
            .unwrap(),
        custom
    );
    change_location(&next.b, "downloads", None).unwrap();
    let id = next.start(&data, true).await;
    assert_eq!(next.b.status()[0]["customPath"], json!(custom));
    assert_eq!(next.a.status()[0]["completed"], BLOCK_SIZE);
    next.block(id, BLOCK_SIZE as u64, &data[BLOCK_SIZE..]).await;
    next.finish().await;
    assert_eq!(fs::read(custom.join("测试.bin")).unwrap(), data);
    assert_eq!(
        next.b
            .folder_for(&json!({"action":"showFileFolder","id":id.simple().to_string()}))
            .unwrap(),
        custom
    );

    let fresh = Pair::new(temp.path());
    let id = fresh.start(b"new", false).await;
    assert_eq!(fresh.b.status()[0]["location"], "downloads");
    fresh.block(id, 0, b"new").await;
    fresh.finish().await;
    assert_eq!(
        fs::read(temp.path().join("downloads/测试.bin")).unwrap(),
        b"new"
    );
}

#[test]
fn invalid_paths_do_not_replace_legacy_desktop_preferences() {
    let temp = tempdir().unwrap();
    let prefs = temp.path().join("prefs.json");
    fs::write(
        &prefs,
        r#"{"saveToDesktop":true,"acceptIncoming":true,"relayOnly":false,"maxReceiveMb":500}"#,
    )
    .unwrap();
    let pair = Pair::new(temp.path());
    for invalid in [
        PathBuf::from("relative"),
        temp.path().join("missing"),
        prefs,
    ] {
        assert!(change_location(&pair.b, "custom", Some(&invalid)).is_err());
    }
    assert_eq!(pair.b.settings()["location"], "desktop");
    assert_eq!(Pair::new(temp.path()).b.settings()["location"], "desktop");
}

#[tokio::test]
async fn corrupt_payload_is_never_published() {
    let temp = tempdir().unwrap();
    let pair = Pair::new(temp.path());
    let id = pair.start(b"sample", true).await;
    pair.block(id, 0, b"tamper").await;
    deliver(&pair.b, pair.sender, frame(&pair.a).await, None);
    assert_eq!(pair.b.status()[0]["phase"], "failed");
    assert!(!temp.path().join("documents/测试.bin").exists());
    let answer = frame(&pair.b).await;
    assert_eq!(answer[17], FAILURE);
    assert_eq!(&answer[HEADER..], &[1]);
}

#[tokio::test]
async fn empty_files_use_the_normal_integrity_handshake() {
    for resume in [false, true] {
        let temp = tempdir().unwrap();
        let pair = Pair::new(temp.path());
        pair.start(&[], resume).await;
        pair.finish().await;
        assert!(temp.path().join("documents/测试.bin").is_file());
    }
}

#[test]
fn policies_and_filename_checks_apply_before_writing() {
    let temp = tempdir().unwrap();
    let settings_path = temp.path().join("prefs.json");
    let files = FileTransfers::new(
        temp.path().join("documents"),
        None,
        None,
        Some(settings_path.clone()),
    );
    for invalid in [
        "..",
        "..\\file",
        "../file",
        "C:evil",
        "LPT1.",
        "con.txt",
        "COM¹.txt",
        " lead",
        "a\u{202e}b",
        "aux",
    ] {
        assert!(storage::validate(invalid, 1).is_err(), "{invalid}");
    }
    let sender = Uuid::new_v4();
    let id = Uuid::new_v4();
    let mut offer = Vec::from((101u64 * 1024 * 1024).to_be_bytes());
    offer.extend(b"large.bin");
    let packet = packet(sender, OFFER, id, &offer);
    for (accept, reason) in [(true, 2), (false, 1)] {
        files.execute(&json!({"action":"setFileSettings","fileSettings":{
            "maxReceiveMb":100,"acceptIncoming":accept,"relayOnly":false,"saveToDesktop":false
        }}),&[]).unwrap();
        files.receive(&packet, &[peer(sender)], None);
        let (reject, _) = files.next_frame().unwrap();
        assert_eq!((reject[17], reject[HEADER]), (REJECT, reason));
        assert_eq!(files.status(), json!([]));
    }
    assert!(!temp.path().join("documents").exists());
    let reopened = FileTransfers::new(
        temp.path().join("documents"),
        None,
        None,
        Some(settings_path),
    );
    assert_eq!(reopened.settings()["acceptIncoming"], false);
}

#[tokio::test]
async fn delivery_failure_affects_only_the_target_and_unblocks_upload() {
    let temp = tempdir().unwrap();
    let pair = Pair::new(temp.path());
    let data = vec![0xe4; 40_000];
    let id = pair.start(&data, true).await;
    let sender = pair.a.clone();
    let upload = tokio::spawn(async move { sender.upload(id, 0, data).await });
    let packet = frame(&pair.a).await;
    pair.a.mark_sent(&packet, "direct");
    assert_eq!(pair.a.status()[0]["path"], "direct");
    pair.a.mark_sent(&failure(Uuid::new_v4(), &packet), "");
    assert_eq!(pair.a.status()[0]["phase"], "sending");
    pair.a.mark_sent(&packet, "relay");
    assert_eq!(pair.a.status()[0]["path"], "relay");
    pair.a.mark_sent(&frame(&pair.a).await, "");
    assert!(timeout(Duration::from_secs(2), upload)
        .await
        .unwrap()
        .unwrap()
        .is_err());
    assert_eq!(pair.a.status()[0]["phase"], "paused");
    assert!(pair.a.next_frame().is_none());
}
