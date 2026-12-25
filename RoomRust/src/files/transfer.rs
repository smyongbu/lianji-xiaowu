use super::{
    packet, Partial, ACCEPT, ACK, BLOCK_SIZE, CANCEL, COMPLETE, DATA, FAILURE, FINISH, PAUSE,
    REJECT, RESUME_ACCEPT,
};
use anyhow::{bail, ensure, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Instant,
};
use tokio::sync::oneshot;
use uuid::Uuid;

#[derive(Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Phase {
    Offered,
    Preparing,
    Sending,
    Receiving,
    Verifying,
    Rejected,
    Cancelled,
    Failed,
    Paused,
    Done,
}

pub(super) struct Block {
    pub bytes: Vec<u8>,
    pub cursor: usize,
    pub ack: oneshot::Sender<()>,
}

pub(super) struct Job {
    pub id: Uuid,
    pub peer: Uuid,
    pub label: String,
    pub name: String,
    pub size: u64,
    pub incoming: bool,
    pub phase: Phase,
    pub completed: u64,
    pub updated: Instant,
    pub message: String,
    pub path: Option<String>,
    pub location: super::storage::Location,
    pub folder: PathBuf,
    pub checkpoint: Option<PathBuf>,
    pub expected: Option<[u8; 32]>,
    pub prefix: Option<String>,
    pub relay_only: bool,
    pub preparing: Option<Arc<AtomicBool>>,
    pub partial: Option<Partial>,
    pub block: Option<Block>,
    pub hash: Option<Sha256>,
}

impl Job {
    pub fn status(&self) -> Value {
        json!({
            "id":self.id.simple().to_string(),
            "peer":self.label,
            "fileName":self.name,
            "size":self.size,
            "incoming":self.incoming,
            "phase":self.phase,
            "completed":self.completed,
            "message":self.message,
            "resumable":self.expected.is_some(),
            "prefix":self.prefix,
            "path":self.path,
            "location":self.location,
            "saveToDesktop":self.location == super::storage::Location::Desktop,
            "customPath":(self.location == super::storage::Location::Custom).then_some(&self.folder),
        })
    }

    pub fn active(&self) -> bool {
        matches!(
            self.phase,
            Phase::Offered
                | Phase::Preparing
                | Phase::Sending
                | Phase::Receiving
                | Phase::Verifying
        )
    }

    pub fn packet(&self, op: u8, content: &[u8]) -> Vec<u8> {
        packet(self.peer, op, self.id, content)
    }

    pub fn close(&mut self, phase: Phase, message: &str, preserve: bool) {
        self.phase = phase;
        self.message = message.to_owned();
        self.updated = Instant::now();
        if let Some(cancel) = &self.preparing {
            cancel.store(true, Ordering::Release)
        }
        self.block = None;
        self.hash = None;
        if let Some(mut partial) = self.partial.take() {
            if !preserve {
                partial.discard();
            } else if self.expected.is_some() {
                self.completed = partial.committed;
            }
        }
    }

    pub fn interrupt(&mut self, message: &str) {
        self.close(
            if self.expected.is_some() {
                Phase::Paused
            } else {
                Phase::Failed
            },
            message,
            true,
        );
    }

    pub fn done(&mut self, saved: PathBuf) {
        self.completed = self.size;
        self.name = saved.file_name().unwrap().to_string_lossy().into_owned();
        self.close(Phase::Done, &saved.to_string_lossy(), false);
    }

    fn finish_if_complete(&mut self) -> Result<Option<Vec<u8>>> {
        if self.completed != self.size {
            return Ok(None);
        }
        self.phase = Phase::Verifying;
        let hash = match self.expected {
            Some(expected) => expected,
            None => self
                .hash
                .take()
                .context("缺少文件校验信息。")?
                .finalize()
                .into(),
        };
        Ok(Some(self.packet(FINISH, &hash)))
    }

    fn receive_data(&mut self, content: &[u8], path: Option<&str>) -> Result<Option<Vec<u8>>> {
        ensure!(content.len() > 8, "文件内容无效。");
        let position = u64::from_be_bytes(content[..8].try_into().unwrap());
        let bytes = &content[8..];
        let length = bytes.len() as u64;
        if position < self.completed && length <= self.completed - position {
            // Direct transport ACKs can be lost. A repeated frame is harmless;
            // do not let a late direct copy override a newer relay indicator.
            if path == Some("relay") {
                self.path = Some("relay".into());
            }
            return Ok(None);
        }
        let room = BLOCK_SIZE as u64 - self.completed % (BLOCK_SIZE as u64);
        ensure!(
            position == self.completed && length <= room.min(self.size - self.completed),
            "文件内容或顺序异常。"
        );
        let total = self.completed + length;
        let commit = total == self.size || length == room;
        self.partial
            .as_mut()
            .context("找不到接收文件。")?
            .write(bytes, total, commit)?;
        self.completed = total;
        if let Some(route) = path {
            self.path = Some(route.to_owned());
        }
        Ok(commit.then(|| self.packet(ACK, &total.to_be_bytes())))
    }

    pub fn receive(
        &mut self,
        op: u8,
        content: &[u8],
        path: Option<&str>,
    ) -> Result<Option<Vec<u8>>> {
        let offered = self.phase == Phase::Offered && !self.incoming;
        let resumable = self.expected.is_some();
        self.updated = Instant::now();
        match op {
            ACCEPT if offered && !resumable => {
                self.hash = Some(Sha256::new());
                self.phase = Phase::Sending;
                return self.finish_if_complete();
            }
            RESUME_ACCEPT if offered && resumable => {
                ensure!(content.len() == 40, "续传位置无效。");
                let offset = u64::from_be_bytes(content[..8].try_into().unwrap());
                ensure!(
                    offset <= self.size
                        && (offset == self.size || offset % (BLOCK_SIZE as u64) == 0),
                    "续传位置无效。"
                );
                self.phase = Phase::Sending;
                self.completed = offset;
                self.prefix = Some(hex::encode_upper(&content[8..]));
                return self.finish_if_complete();
            }
            REJECT if offered => {
                let reason = match content {
                    [1] => "对方已关闭文件接收。",
                    [2] => "文件超过对方的接收上限。",
                    _ => "对方已拒绝。",
                };
                self.close(Phase::Rejected, reason, false);
            }
            CANCEL => self.close(
                Phase::Cancelled,
                if content == [1] {
                    "房主已停止传输。"
                } else {
                    ""
                },
                false,
            ),
            PAUSE if resumable => self.interrupt("对方暂停了传输。"),
            FAILURE if resumable && content != [1] => self.interrupt("文件传输中断。"),
            FAILURE => self.close(Phase::Failed, "对方未能完成传输。", false),
            DATA if self.phase == Phase::Receiving => return self.receive_data(content, path),
            ACK if self.phase == Phase::Sending => {
                let block = self.block.take().context("接收进度异常。")?;
                let total = self.completed + block.bytes.len() as u64;
                ensure!(
                    block.cursor == block.bytes.len() && content == total.to_be_bytes(),
                    "接收进度异常。"
                );
                self.completed = total;
                let _ = block.ack.send(());
                return self.finish_if_complete();
            }
            FINISH if self.phase == Phase::Receiving => {
                let hash = self.partial.as_ref().context("找不到接收文件。")?.digest();
                ensure!(
                    self.completed == self.size
                        && content == hash
                        && self.expected.is_none_or(|expected| expected == hash),
                    "文件校验失败。"
                );
                let saved = self
                    .partial
                    .take()
                    .unwrap()
                    .save(&self.folder, &self.name)?;
                self.done(saved);
                return Ok(Some(self.packet(COMPLETE, &[])));
            }
            COMPLETE
                if !self.incoming && (self.phase == Phase::Verifying || resumable && offered) =>
            {
                self.completed = self.size;
                self.close(Phase::Done, "", false);
            }
            _ => bail!("文件传输状态异常。"),
        }
        Ok(None)
    }
}
