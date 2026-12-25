use super::{file_target, State, HOST};
use crate::files::{frame_id, observed_offer, packet, HEADER};
use crate::files::{
    ACCEPT, ACK, CANCEL, COMPLETE, DATA, FAILURE, FINISH, OFFER, PAUSE, REJECT, RESUME_ACCEPT,
    RESUME_OFFER,
};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    time::{Duration, Instant},
};
use uuid::Uuid;

pub(super) const DIRECT_REPORT: u8 = 9;
type TaskKey = (Uuid, Uuid, Uuid);

struct Task {
    name: String,
    size: u64,
    completed: u64,
    phase: &'static str,
    path: Option<&'static str>,
    updated: Instant,
}

#[derive(Default)]
pub(super) struct FileTasks {
    active: BTreeMap<TaskKey, Task>,
    stopped: HashSet<TaskKey>,
}

impl FileTasks {
    pub(super) fn allows(&self, from: Uuid, to: Uuid, id: Uuid) -> bool {
        !self.stopped.contains(&(from, to, id)) && !self.stopped.contains(&(to, from, id))
    }

    pub(super) fn forget(&mut self, peer: Uuid) {
        self.forget_active(peer);
        self.stopped
            .retain(|&(from, to, _)| from != peer && to != peer);
    }

    pub(super) fn forget_active(&mut self, peer: Uuid) {
        self.active
            .retain(|&(from, to, _), _| from != peer && to != peer);
    }

    pub(super) fn can_forward(&mut self, sender: Uuid, frame: &[u8]) -> bool {
        if !matches!(frame[17], OFFER | RESUME_OFFER) {
            return true;
        }
        self.active.retain(|_, task| Self::live(task));
        // Each client also allows at most eight active file jobs.
        self.active
            .keys()
            .filter(|(from, _, _)| *from == sender)
            .count()
            < 8
    }

    pub(super) fn clear_active(&mut self) {
        self.active.clear();
    }

    fn live(task: &Task) -> bool {
        // Preparing a resumed file can take up to ten minutes.
        task.updated.elapsed() < Duration::from_secs(660)
    }

    pub(super) fn forwarded(&mut self, from: Uuid, to: Uuid, frame: &[u8]) {
        let id = frame_id(frame);
        let op = frame[17];
        let content = &frame[HEADER..];
        let forward = (from, to, id);
        let reverse = (to, from, id);
        if matches!(op, OFFER | RESUME_OFFER) {
            if let Some((name, size)) = observed_offer(op, content) {
                self.active.entry(forward).or_insert_with(|| Task {
                    name,
                    size,
                    completed: 0,
                    phase: "offered",
                    path: None,
                    updated: Instant::now(),
                });
            }
            return;
        }
        if matches!(op, CANCEL | FAILURE | PAUSE | REJECT | COMPLETE) {
            self.active.remove(&forward);
            self.active.remove(&reverse);
            return;
        }
        let key = if matches!(op, DATA | FINISH) {
            forward
        } else {
            reverse
        };
        let Some(task) = self.active.get_mut(&key) else {
            return;
        };
        match op {
            ACCEPT => task.phase = "sending",
            RESUME_ACCEPT if content.len() == 40 => {
                task.completed =
                    u64::from_be_bytes(content[..8].try_into().unwrap()).min(task.size);
                task.phase = "sending";
            }
            DATA => task.path = Some("relay"),
            ACK if content.len() == 8 => {
                let received = u64::from_be_bytes(content.try_into().unwrap()).min(task.size);
                if received > task.completed {
                    // Older clients send ACKs for direct data through the host too.
                    task.path.get_or_insert("direct");
                    task.completed = received;
                }
            }
            FINISH => task.phase = "verifying",
            _ => return,
        }
        task.updated = Instant::now();
    }
}

impl State {
    pub(super) fn file_task_status(&self) -> Vec<Value> {
        if self.seat != HOST || !self.files {
            return Vec::new();
        }
        self.file_tasks.active.iter().filter_map(|(&(sender, receiver, id), task)| {
            let from = self.members.values().find(|m| m.ready && m.files && m.peer.id == sender)?;
            let to = self.members.values().find(|m| m.ready && m.files && m.peer.id == receiver)?;
            FileTasks::live(task).then(|| json!({
                "id": id.simple().to_string(),
                "senderId": sender.simple().to_string(), "receiverId": receiver.simple().to_string(),
                "sender": if from.name.is_empty() { self.ip(from.peer.seat) } else { from.name.clone() },
                "receiver": if to.name.is_empty() { self.ip(to.peer.seat) } else { to.name.clone() },
                "fileName": task.name, "phase": task.phase, "path": task.path,
                "size": task.size, "completed": task.completed,
            }))
        }).collect()
    }

    pub(super) fn report_direct_path(&mut self, seat: u8, frame: &[u8]) {
        if frame.len() == HEADER {
            let sender = self.members[&seat].peer.id;
            if let Some(task) =
                self.file_tasks
                    .active
                    .get_mut(&(sender, file_target(frame), frame_id(frame)))
            {
                task.path = Some("direct");
                task.updated = Instant::now();
            }
        }
    }

    pub(super) fn stop_file_task(&mut self, key: TaskKey) -> Result<()> {
        let (sender, receiver, id) = key;
        self.file_tasks
            .active
            .remove(&key)
            .context("传输已结束。")?;
        self.file_tasks.stopped.insert(key);
        // The room link supplies the peer identity to guests. Keep using
        // the existing cancellation packet so older guests stop as well.
        for (target, other) in [(sender, receiver), (receiver, sender)] {
            if let Some(link) = self.link_to(target) {
                link.reliable(packet(other, CANCEL, id, &[1]));
            }
        }
        Ok(())
    }
}
