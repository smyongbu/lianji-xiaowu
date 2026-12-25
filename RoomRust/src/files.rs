//! File transfer state lives in the unprivileged controller. The elevated
//! network worker only sees bounded frames and never receives local paths.
mod folder;
mod storage;
#[cfg(test)]
mod tests;
mod transfer;

use anyhow::{bail, ensure, Context, Result};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    fs,
    path::PathBuf,
    sync::{atomic::AtomicBool, Arc},
    time::{Duration, Instant},
};
use storage::{Location, Partial, Prepared, Settings};
use tokio::sync::oneshot;
use transfer::{Job, Phase};
use uuid::Uuid;

pub const BLOCK_SIZE: usize = 512 * 1024;
pub const TAG: u8 = 2;
pub const HEADER: usize = 34;
pub const MAX_FRAME: usize = HEADER + 8 + 32768;

pub(crate) const OFFER: u8 = 0;
pub(crate) const ACCEPT: u8 = 1;
pub(crate) const REJECT: u8 = 2;
pub const DATA: u8 = 3;
pub(crate) const ACK: u8 = 4;
pub(crate) const FINISH: u8 = 5;
pub(crate) const COMPLETE: u8 = 6;
pub(crate) const CANCEL: u8 = 7;
pub(crate) const FAILURE: u8 = 8;
pub(crate) const RESUME_OFFER: u8 = 9;
pub(crate) const RESUME_ACCEPT: u8 = 10;
pub(crate) const PAUSE: u8 = 11;

pub(crate) fn packet(peer: Uuid, op: u8, id: Uuid, content: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(HEADER + content.len());
    frame.push(TAG);
    frame.extend(peer.to_bytes_le());
    frame.push(op);
    frame.extend(id.to_bytes_le());
    frame.extend(content);
    frame
}

pub(crate) fn frame_id(frame: &[u8]) -> Uuid {
    Uuid::from_bytes_le(frame[18..HEADER].try_into().unwrap())
}

pub(crate) fn observed_offer(op: u8, content: &[u8]) -> Option<(String, u64)> {
    let header = if op == RESUME_OFFER { 72 } else { 8 };
    if content.len() <= header || content.len() > header + 660 {
        return None;
    }
    let name = std::str::from_utf8(&content[header..]).ok()?;
    let size = u64::from_be_bytes(content[..8].try_into().ok()?);
    storage::validate(name, size).ok()?;
    Some((name.to_owned(), size))
}

pub fn failure(peer: Uuid, frame: &[u8]) -> Vec<u8> {
    if frame.len() < HEADER {
        return Vec::new();
    }
    packet(peer, FAILURE, frame_id(frame), &[])
}

fn id_field(value: &Value) -> Result<Uuid> {
    let text = value.as_str().context("传输编号无效。")?;
    ensure!(text.len() == 32, "传输编号无效。");
    let id = Uuid::parse_str(text).context("传输编号无效。")?;
    ensure!(!id.is_nil(), "传输编号无效。");
    Ok(id)
}

fn available_peer(peers: &[Value], id: Uuid) -> Option<&Value> {
    let name = id.simple().to_string();
    peers
        .iter()
        .find(|p| p["id"] == name && p["pending"] != true && p["canSendFiles"] == true)
}

#[derive(Clone)]
pub struct FileTransfers(Arc<Mutex<State>>);

struct State {
    folder: PathBuf,
    desktop: Option<PathBuf>,
    downloads: Option<PathBuf>,
    settings_path: Option<PathBuf>,
    settings: Settings,
    jobs: Vec<Job>,
    controls: VecDeque<Vec<u8>>,
    sending: VecDeque<Uuid>,
    closed: bool,
}

impl State {
    fn inbox(&self, options: &Settings) -> Result<PathBuf> {
        match options.location {
            Location::Documents => Ok(self.folder.clone()),
            Location::Desktop => self.desktop.clone().context("桌面文件夹不可用。"),
            Location::Downloads => self.downloads.clone().context("下载文件夹不可用。"),
            Location::Custom => options.custom_path.clone().context("请选择接收文件夹。"),
        }
    }

    fn index(&self, id: Uuid) -> Result<usize> {
        self.jobs
            .iter()
            .position(|j| j.id == id)
            .context("该传输已结束。")
    }

    fn add(
        &mut self,
        peer: &Value,
        id: Uuid,
        offer: &[u8],
        incoming: bool,
        resumable: bool,
    ) -> Result<usize> {
        let header = if resumable { 72 } else { 8 };
        ensure!(
            offer.len() > header && offer.len() <= header + 660,
            "文件名无效。"
        );
        ensure!(
            !resumable || peer["canResumeFiles"] == true,
            "对方当前不支持断点续传。"
        );
        let name = std::str::from_utf8(&offer[header..]).context("文件名编码无效。")?;
        let size = u64::from_be_bytes(offer[..8].try_into().unwrap());
        storage::validate(name, size)?;
        ensure!(!id.is_nil() && self.index(id).is_err(), "传输编号已使用。");
        ensure!(
            self.jobs.iter().filter(|j| j.active()).count() < 8 && self.controls.len() < 64,
            "传输任务较多，请稍后再试。"
        );
        let peer_id = id_field(&peer["id"])?;
        let nickname = peer["nickname"].as_str().unwrap_or_default();
        let ip = peer["ip"].as_str().unwrap_or_default();
        let label = if nickname.is_empty() {
            ip.to_owned()
        } else {
            format!("{nickname}（{ip}）")
        };
        let (mut location, mut folder) = if incoming {
            (self.settings.location, self.inbox(&self.settings)?)
        } else {
            (Location::Documents, self.folder.clone())
        };
        let checkpoint = if incoming && resumable {
            let mut path = storage::checkpoint(&folder, offer);
            if !storage::exists(&path) {
                let custom = storage::hint_path(self.settings_path.as_deref(), &path)
                    .and_then(|hint| storage::remembered_folder(&hint));
                for (kind, candidate) in [
                    (Location::Custom, custom.as_ref()),
                    (Location::Documents, Some(&self.folder)),
                    (Location::Desktop, self.desktop.as_ref()),
                    (Location::Downloads, self.downloads.as_ref()),
                ] {
                    let Some(dir) = candidate else { continue };
                    if dir == &folder {
                        continue;
                    }
                    let previous = storage::checkpoint(dir, offer);
                    if storage::exists(&previous) {
                        location = kind;
                        folder = dir.clone();
                        path = previous;
                        break;
                    }
                }
            }
            ensure!(
                !self
                    .jobs
                    .iter()
                    .any(|j| (j.active() || j.preparing.is_some())
                        && j.checkpoint.as_ref() == Some(&path)),
                "该文件已有正在处理的续传请求。"
            );
            Some(path)
        } else {
            None
        };
        if self.jobs.len() >= 24 {
            let retired = self
                .jobs
                .iter()
                .enumerate()
                .filter(|(_, j)| !j.active() && j.preparing.is_none())
                .min_by_key(|(_, j)| j.updated)
                .context("传输任务较多，请稍后再试。")?
                .0;
            self.jobs.remove(retired);
        }
        let job = Job {
            id,
            peer: peer_id,
            label,
            name: name.to_owned(),
            size,
            incoming,
            phase: Phase::Offered,
            updated: Instant::now(),
            completed: 0,
            location,
            folder,
            checkpoint,
            relay_only: self.settings.relay_only,
            expected: resumable.then(|| offer[40..72].try_into().unwrap()),
            preparing: None,
            partial: None,
            block: None,
            hash: None,
            prefix: None,
            message: String::new(),
            unpack_warning: None,
            path: None,
        };
        self.jobs.push(job);
        Ok(self.jobs.len() - 1)
    }

    fn offer(&mut self, cmd: &Value, id: Uuid, peers: &[Value]) -> Result<()> {
        let target = id_field(&cmd["peerId"])?;
        let peer = available_peer(peers, target).context("对方已离开或版本不支持传文件。")?;
        let size = cmd["size"].as_u64().context("文件大小无效。")?;
        let mut offer = Vec::from(size.to_be_bytes());
        let resume = !cmd["resumeKey"].is_null() || !cmd["fingerprint"].is_null();
        if resume {
            for field in ["resumeKey", "fingerprint"] {
                let hex = cmd[field].as_str().context("续传标识无效。")?;
                ensure!(hex.len() == 64, "续传标识无效。");
                offer.extend(hex::decode(hex).context("续传标识无效。")?);
            }
        }
        offer.extend(cmd["fileName"].as_str().context("文件名无效。")?.as_bytes());
        self.add(peer, id, &offer, false, resume)?;
        self.controls.push_back(packet(
            target,
            if resume { RESUME_OFFER } else { OFFER },
            id,
            &offer,
        ));
        Ok(())
    }

    fn incoming_offer(&mut self, peer: &Value, from: Uuid, id: Uuid, resume: bool, content: &[u8]) {
        if self.controls.len() >= 80 {
            return;
        }
        let header = if resume { 72 } else { 8 };
        if content.len() <= header
            || content.len() > header + 660
            || (resume && peer["canResumeFiles"] != true)
        {
            self.controls.push_back(packet(from, FAILURE, id, &[]));
            return;
        }
        let size = u64::from_be_bytes(content[..8].try_into().unwrap());
        if !self.settings.accept_incoming || size > self.settings.max_receive_mb * 1024 * 1024 {
            let reason = if self.settings.accept_incoming { 2 } else { 1 };
            self.controls.push_back(packet(from, REJECT, id, &[reason]));
        } else if self.add(peer, id, content, true, resume).is_err() {
            self.controls.push_back(packet(from, FAILURE, id, &[]));
        }
    }
}

impl FileTransfers {
    pub fn new(
        folder: PathBuf,
        desktop_folder: Option<PathBuf>,
        downloads_folder: Option<PathBuf>,
        settings_path: Option<PathBuf>,
    ) -> Self {
        let settings = Settings::load(settings_path.as_deref());
        Self(Arc::new(Mutex::new(State {
            folder,
            desktop: desktop_folder,
            downloads: downloads_folder,
            settings_path,
            settings,
            jobs: Vec::new(),
            controls: VecDeque::new(),
            sending: VecDeque::new(),
            closed: false,
        })))
    }

    pub fn status(&self) -> Value {
        Value::Array(self.0.lock().jobs.iter().rev().map(Job::status).collect())
    }

    pub fn settings(&self) -> Value {
        json!(self.0.lock().settings)
    }

    pub fn busy(&self) -> bool {
        self.0
            .lock()
            .jobs
            .iter()
            .any(|j| j.active() && j.phase != Phase::Offered)
    }

    pub fn folder_for(&self, command: &Value) -> Result<PathBuf> {
        let state = self.0.lock();
        ensure!(!state.closed, "房间已关闭。");
        let path = match command["action"].as_str() {
            Some("openReceiveFolder") => state.inbox(&state.settings)?,
            Some("showFileFolder") => {
                let job = &state.jobs[state.index(id_field(&command["id"])?)?];
                ensure!(job.incoming && job.phase == Phase::Done, "传输状态已变化。");
                job.folder.clone()
            }
            _ => bail!("未知文件操作。"),
        };
        fs::create_dir_all(&path)?;
        Ok(path)
    }

    pub fn execute(&self, command: &Value, peers: &[Value]) -> Result<()> {
        let mut state = self.0.lock();
        ensure!(!state.closed, "房间已关闭。");
        let action = command["action"].as_str().context("未知文件操作。")?;
        if action == "setFileSettings" {
            let settings = Settings::parse(command["fileSettings"].clone())?;
            let folder = state.inbox(&settings)?;
            if settings.location == Location::Custom
                && (state.settings.location != Location::Custom
                    || settings.custom_path != state.settings.custom_path)
            {
                // A mapped drive can take seconds to respond. Keep active transfers moving.
                drop(state);
                ensure!(folder.is_dir(), "找不到该文件夹，请选择已有的文件夹。");
                tempfile::NamedTempFile::new_in(&folder)
                    .context("无法写入此文件夹，请更换保存位置。")?;
                state = self.0.lock();
                ensure!(!state.closed, "房间已关闭。");
            }
            if let Some(path) = &state.settings_path {
                settings.save(path)?;
            }
            state.settings = settings;
            return Ok(());
        }
        let id = id_field(&command["id"])?;
        if action == "offerFile" {
            return state.offer(command, id, peers);
        }
        let index = state.index(id)?;
        let settings_path = state.settings_path.clone();
        let job = &mut state.jobs[index];
        let reply = match action {
            "acceptFile" if job.incoming && job.phase == Phase::Offered => {
                if job.expected.is_some() {
                    return self.prepare(job, settings_path.as_deref());
                }
                job.partial = Some(Partial::create(&job.folder)?);
                job.phase = Phase::Receiving;
                job.updated = Instant::now();
                job.packet(ACCEPT, &[])
            }
            "rejectFile" if job.incoming && job.phase == Phase::Offered => {
                job.close(Phase::Rejected, "", false);
                job.packet(REJECT, &[])
            }
            "cancelFile" if job.active() && job.phase != Phase::Verifying => {
                job.close(Phase::Cancelled, "", false);
                job.packet(CANCEL, &[])
            }
            "pauseFile" if job.active() && job.expected.is_some() => {
                job.interrupt("已暂停，可重新选择原文件继续。");
                job.packet(PAUSE, &[])
            }
            "resetCheckpoint" if job.phase == Phase::Sending && job.expected.is_some() => {
                job.close(
                    Phase::Failed,
                    "已接收部分校验失败。再次选择续传时将从头开始。",
                    false,
                );
                job.packet(FAILURE, &[1])
            }
            "dismissFile" if !job.active() && job.preparing.is_none() => {
                state.jobs.remove(index);
                return Ok(());
            }
            _ => bail!("传输状态已变化。"),
        };
        state.controls.push_back(reply);
        Ok(())
    }

    fn prepare(&self, job: &mut Job, settings_path: Option<&std::path::Path>) -> Result<()> {
        let id = job.id;
        let path = job.checkpoint.clone().context("续传缓存无效。")?;
        let folder = job.folder.clone();
        let hint =
            storage::hint_path(settings_path, &path).filter(|_| job.location == Location::Custom);
        let size = job.size;
        let expected = job.expected.context("续传标识无效。")?;
        let weak = Arc::downgrade(&self.0);
        let cancel = Arc::new(AtomicBool::new(false));
        let token = cancel.clone();
        // Reading up to four GiB of an existing file must not stall the room's packet loop.
        std::thread::Builder::new()
            .name("resume-prefix".into())
            .spawn(move || {
                let result = (|| {
                    if let Some(hint) = hint {
                        storage::remember_folder(&hint, &folder)?;
                    }
                    Partial::prepare(&path, &folder, size, expected, &token)
                })();
                let Some(shared) = weak.upgrade() else { return };
                let mut state = shared.lock();
                let Ok(index) = state.index(id) else { return };
                let job = &mut state.jobs[index];
                if !job
                    .preparing
                    .as_ref()
                    .is_some_and(|flag| Arc::ptr_eq(flag, &token))
                {
                    return;
                }
                job.preparing = None;
                if job.phase != Phase::Preparing {
                    drop(result);
                    if job.phase == Phase::Cancelled {
                        let _ = fs::remove_file(path);
                    }
                    return;
                }
                let frame = match result {
                    Ok(Prepared::AlreadySaved(saved)) => {
                        job.done(saved);
                        job.packet(COMPLETE, &[])
                    }
                    Ok(Prepared::Receiving(partial)) => {
                        let mut payload = Vec::from(partial.committed.to_be_bytes());
                        payload.extend(partial.digest());
                        job.completed = partial.committed;
                        job.phase = Phase::Receiving;
                        job.updated = Instant::now();
                        job.partial = Some(partial);
                        job.packet(RESUME_ACCEPT, &payload)
                    }
                    Err(error) => {
                        job.close(Phase::Failed, &error.to_string(), false);
                        job.packet(FAILURE, &[])
                    }
                };
                state.controls.push_back(frame);
            })?;
        job.phase = Phase::Preparing;
        job.preparing = Some(cancel);
        job.updated = Instant::now();
        Ok(())
    }

    // One block per transfer can be in flight. Report success to the browser
    // only after the receiver has ACKed the entire block.
    pub async fn upload(&self, id: Uuid, offset: u64, block: Vec<u8>) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        {
            let mut state = self.0.lock();
            let index = state.index(id)?;
            let job = &mut state.jobs[index];
            ensure!(
                job.phase == Phase::Sending
                    && job.block.is_none()
                    && job.completed == offset
                    && !block.is_empty()
                    && block.len() as u64 == (job.size - offset).min(BLOCK_SIZE as u64),
                "文件传输已中断或进度不一致。"
            );
            if let Some(hash) = &mut job.hash {
                use sha2::Digest;
                hash.update(&block);
            }
            job.block = Some(transfer::Block {
                bytes: block,
                cursor: 0,
                ack: tx,
            });
            state.sending.push_back(id);
        }
        rx.await.context("传输已结束。")
    }

    pub fn next_frame(&self) -> Option<(Vec<u8>, bool)> {
        let mut state = self.0.lock();
        if let Some(control) = state.controls.pop_front() {
            return Some((control, false));
        }
        while let Some(id) = state.sending.pop_front() {
            let Ok(index) = state.index(id) else { continue };
            let job = &mut state.jobs[index];
            let Some(block) = job.block.as_mut() else {
                continue;
            };
            let end = (block.cursor + MAX_FRAME - HEADER - 8).min(block.bytes.len());
            let mut payload = Vec::from((job.completed + block.cursor as u64).to_be_bytes());
            payload.extend_from_slice(&block.bytes[block.cursor..end]);
            block.cursor = end;
            let more = end < block.bytes.len();
            let packet = (job.packet(DATA, &payload), job.relay_only);
            if more {
                state.sending.push_back(id);
            }
            return Some(packet);
        }
        None
    }

    pub fn mark_sent(&self, frame: &[u8], path: &str) -> bool {
        if frame.len() < HEADER || frame[0] != TAG {
            return false;
        }
        let mut state = self.0.lock();
        if let Ok(index) = state.index(frame_id(frame)) {
            let job = &mut state.jobs[index];
            // A rejection for a duplicate offer may have the same transfer ID
            // as an active job for another peer. Never interrupt that job.
            if job.peer.to_bytes_le() != frame[1..17] {
                return false;
            }
            if path.is_empty() && job.active() {
                job.interrupt("文件传输中断。");
            } else if job.phase == Phase::Sending && frame[17] == DATA {
                let changed = job.path.as_deref() != Some(path);
                job.path = Some(path.to_owned());
                return changed;
            }
        }
        false
    }

    pub fn receive(&self, frame: &[u8], peers: &[Value], path: Option<&str>) {
        if !(HEADER..=MAX_FRAME).contains(&frame.len()) || frame[0] != TAG {
            return;
        }
        let from = Uuid::from_bytes_le(frame[1..17].try_into().unwrap());
        let id = frame_id(frame);
        let op = frame[17];
        let content = &frame[HEADER..];
        let mut state = self.0.lock();
        if state.closed {
            return;
        }
        if matches!(op, OFFER | RESUME_OFFER) {
            if let Some(peer) = available_peer(peers, from) {
                state.incoming_offer(peer, from, id, op == RESUME_OFFER, content);
            }
            return;
        }
        let Ok(index) = state.index(id) else { return };
        let job = &mut state.jobs[index];
        if job.peer != from || !job.active() {
            return;
        }
        if job.incoming && job.phase == Phase::Verifying && matches!(op, DATA | FINISH) {
            // Late frames are harmless once every byte has been validated.
            return;
        }
        if available_peer(peers, from).is_none() {
            job.interrupt("对方已离开或没有权限。");
            return;
        }
        let result = if op == FINISH && job.phase == Phase::Receiving {
            self.finish(job, content)
        } else {
            job.receive(op, content, path)
        };
        let answer = match result {
            Ok(reply) => reply,
            Err(error) => {
                let reason = error.to_string();
                if error.is::<std::io::Error>() && job.expected.is_some() {
                    job.interrupt(&reason);
                    Some(job.packet(FAILURE, &[]))
                } else {
                    job.close(Phase::Failed, &reason, false);
                    Some(job.packet(FAILURE, &[1]))
                }
            }
        };
        if let Some(frame) = answer {
            state.controls.push_back(frame)
        }
    }

    fn finish(&self, job: &mut Job, content: &[u8]) -> Result<Option<Vec<u8>>> {
        job.verify_finish(content)?;
        let partial = job.partial.as_mut().context("找不到接收文件。")?;
        if job.name.ends_with(".tar") && partial.is_folder_archive(job.size)? {
            self.unpack(job)?;
            return Ok(None);
        }
        let saved = job.partial.take().unwrap().save(&job.folder, &job.name)?;
        job.done(saved);
        Ok(Some(job.packet(COMPLETE, &[])))
    }

    fn unpack(&self, job: &mut Job) -> Result<()> {
        let id = job.id;
        let name = job.name.clone();
        let inbox = job.folder.clone();
        let size = job.size;
        let root = name.strip_suffix(".tar").unwrap().to_owned();
        let mut partial = job.partial.take().context("找不到接收文件。")?;
        let weak = Arc::downgrade(&self.0);
        let cancel = Arc::new(AtomicBool::new(false));
        let token = cancel.clone();
        std::thread::Builder::new()
            .name("restore-folder".into())
            .spawn(move || {
                let staged = partial.stage_folder(&inbox, &root, size, &token);
                let Some(shared) = weak.upgrade() else { return };
                let mut state = shared.lock();
                let Ok(index) = state.index(id) else { return };
                let job = &mut state.jobs[index];
                if !job
                    .preparing
                    .as_ref()
                    .is_some_and(|flag| Arc::ptr_eq(flag, &token))
                {
                    return;
                }
                job.preparing = None;
                if job.phase != Phase::Verifying {
                    return;
                }
                let published = match &staged {
                    Ok(stage) => folder::publish(stage, &inbox, &root),
                    Err(error) => Err(anyhow::anyhow!("{error:#}")),
                };
                let saved = match published {
                    Ok(saved) => {
                        partial.complete_folder(&saved);
                        Ok(saved)
                    }
                    Err(error) => {
                        job.unpack_warning = Some(format!("自动解包失败，已保留 TAR。{error:#}"));
                        partial.save(&inbox, &name)
                    }
                };
                let frame = match saved {
                    Ok(saved) => {
                        job.done(saved);
                        job.packet(COMPLETE, &[])
                    }
                    Err(error) => {
                        job.unpack_warning = None;
                        job.interrupt(&format!("无法保存接收内容。{error:#}"));
                        job.packet(FAILURE, &[])
                    }
                };
                state.controls.push_back(frame);
            })?;
        job.phase = Phase::Verifying;
        job.preparing = Some(cancel);
        job.message = "正在还原文件夹…".into();
        job.updated = Instant::now();
        Ok(())
    }

    pub fn check_peers(&self, peers: &[Value]) {
        let mut state = self.0.lock();
        let State { jobs, controls, .. } = &mut *state;
        for job in jobs.iter_mut().filter(|j| j.active()) {
            // The receiver already verified every byte and can finish after the sender leaves.
            if job.incoming && job.phase == Phase::Verifying && job.preparing.is_some() {
                continue;
            }
            // A resumable offer waits while the receiver reads and hashes its saved prefix.
            let wait = if job.size > 4 * 1024 * 1024 * 1024
                && job.expected.is_some()
                && (job.phase == Phase::Preparing || (!job.incoming && job.phase == Phase::Offered))
            {
                4 * 60 * 60
            } else if job.phase == Phase::Verifying && !job.incoming && job.name.ends_with(".tar") {
                4 * 60 * 60
            } else if job.phase == Phase::Preparing {
                600
            } else {
                120
            };
            if available_peer(peers, job.peer).is_none() {
                let present = peers
                    .iter()
                    .any(|p| p["id"] == job.peer.simple().to_string());
                job.interrupt(if present {
                    "房主已限制你和对方互传文件。"
                } else {
                    "对方已离开房间。"
                });
            } else if job.updated.elapsed() > Duration::from_secs(wait) {
                controls.push_back(job.packet(
                    if job.expected.is_some() {
                        PAUSE
                    } else {
                        CANCEL
                    },
                    &[],
                ));
                job.interrupt("文件传输超时。");
            }
        }
    }

    pub fn close(&self) {
        let mut state = self.0.lock();
        state.closed = true;
        for job in &mut state.jobs {
            if job.active() {
                job.interrupt("房间已关闭。")
            }
        }
        state.jobs.clear();
        state.controls.clear();
        state.sending.clear();
    }
}
