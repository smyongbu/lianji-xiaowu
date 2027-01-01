//! Optional cumulative session reports. Network I/O never holds the room lock.
use anyhow::{ensure, Context, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

#[cfg(windows)]
mod transport;

fn epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct Report {
    app: String,
    version: String,
    client: Uuid,
    session: Uuid,
    started: u64,
    duration: u64,
    multiplayer: u64,
    successes: u32,
    errors: BTreeMap<String, u32>,
    peak: usize,
    closed: bool,
}

#[derive(Serialize, Deserialize)]
struct Store {
    client: Uuid,
    pending: Vec<Report>,
}

struct Active {
    store: Store,
    report: Report,
    start: Instant,
    connected: Option<Instant>,
    played: Duration,
}

impl Active {
    fn new(store: Store) -> Self {
        let report = Report {
            app: "bridge-room".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            client: store.client,
            session: Uuid::new_v4(),
            started: epoch(),
            duration: 0,
            multiplayer: 0,
            successes: 0,
            errors: BTreeMap::new(),
            peak: 0,
            closed: false,
        };
        Self {
            store,
            report,
            start: Instant::now(),
            connected: None,
            played: Duration::ZERO,
        }
    }

    fn players(&mut self, count: usize) {
        self.report.peak = self.report.peak.max(count);
        if count >= 2 {
            self.connected.get_or_insert_with(Instant::now);
        } else if let Some(since) = self.connected.take() {
            self.played += since.elapsed();
        }
    }

    fn snapshot(&mut self, closed: bool) {
        let now = Instant::now();
        self.report.duration = (now - self.start).as_secs();
        self.report.multiplayer =
            (self.played + self.connected.map(|t| now - t).unwrap_or_default()).as_secs();
        self.report.closed = closed;
        self.store.pending.retain(|s| {
            s.session != self.report.session
                && s.started.saturating_add(s.duration).saturating_add(604800) >= epoch()
        });
        self.store.pending.insert(0, self.report.clone());
        self.store.pending.truncate(32);
    }
}

#[derive(Default)]
struct State {
    path: Option<PathBuf>,
    active: Option<Active>,
    exiting: bool,
}

impl State {
    fn save(&self) -> Result<()> {
        let path = self.path.as_ref().context("缺少统计目录")?;
        let parent = path.parent().context("统计目录无效")?;
        fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(
            &mut file,
            &self.active.as_ref().context("统计已关闭")?.store,
        )?;
        file.persist(path)?;
        Ok(())
    }
}

#[derive(Clone, Default)]
pub struct Metrics(Arc<Mutex<State>>);

impl Metrics {
    pub fn start(&self) {
        let Some(base) = dirs::data_local_dir() else {
            return;
        };
        let name = if cfg!(debug_assertions) {
            "usage-dev.json"
        } else {
            "usage.json"
        };
        self.start_at(base.join("BridgeRoom").join(name));
    }

    fn start_at(&self, path: PathBuf) {
        let mut state = self.0.lock();
        state.path = Some(path.clone());
        if let Ok(bytes) = fs::read(path) {
            if let Ok(store) = serde_json::from_slice(&bytes) {
                state.active = Some(Active::new(store));
            }
        }
        if state.active.is_none() {
            state.active = Some(Active::new(Store {
                client: Uuid::new_v4(),
                pending: Vec::new(),
            }));
            if state.save().is_err() {
                state.active = None;
            }
        }
        drop(state);
        let weak = Arc::downgrade(&self.0);
        std::thread::spawn(move || {
            loop {
                let Some(shared) = weak.upgrade() else { break };
                let metrics = Metrics(shared);
                if metrics.0.lock().exiting {
                    break;
                }
                metrics.checkpoint(false);
                drop(metrics);
                std::thread::sleep(Duration::from_secs(600));
            }
        });
    }

    pub fn available(&self) -> bool {
        self.0.lock().path.is_some()
    }

    pub fn enabled(&self) -> bool {
        self.0.lock().active.is_some()
    }

    pub fn set(&self, enabled: bool) -> Result<()> {
        let mut state = self.0.lock();
        ensure!(!state.exiting, "程序正在退出");
        let path = state.path.as_ref().context("当前环境不支持使用统计")?;
        if !enabled {
            if let Err(e) = fs::remove_file(path) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    return Err(e.into());
                }
            }
            state.active = None;
        } else if state.active.is_none() {
            state.active = Some(Active::new(Store {
                client: Uuid::new_v4(),
                pending: Vec::new(),
            }));
            if let Err(e) = state.save() {
                state.active = None;
                return Err(e);
            }
            drop(state);
            let metrics = self.clone();
            std::thread::spawn(move || metrics.checkpoint(false));
        }
        Ok(())
    }

    pub fn players(&self, count: usize, first: bool) {
        if let Some(active) = &mut self.0.lock().active {
            if first {
                active.report.successes += 1;
            }
            active.players(count);
        }
    }

    pub fn error(&self, code: &'static str) {
        if let Some(active) = &mut self.0.lock().active {
            *active.report.errors.entry(code.into()).or_default() += 1;
        }
    }

    fn checkpoint(&self, closed: bool) {
        let mut state = self.0.lock();
        if state.exiting {
            return;
        }
        state.exiting = closed;
        let Some(active) = &mut state.active else {
            return;
        };
        active.snapshot(closed);
        let queue = active.store.pending.clone();
        let _ = state.save();
        drop(state);
        #[cfg(windows)]
        for report in queue {
            if !self.pending(&report) {
                continue;
            }
            let Ok(body) = serde_json::to_vec(&report) else {
                continue;
            };
            match transport::post(&body) {
                Some(204 | 400 | 413) => {
                    let mut state = self.0.lock();
                    if let Some(active) = &mut state.active {
                        active.store.pending.retain(|s| s != &report);
                        let _ = state.save();
                    }
                }
                _ => break,
            }
        }
    }

    fn pending(&self, report: &Report) -> bool {
        self.0
            .lock()
            .active
            .as_ref()
            .is_some_and(|a| a.store.pending.contains(report))
    }

    pub fn finish(&self) {
        let metrics = self.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            metrics.checkpoint(true);
            let _ = tx.send(());
        });
        let _ = rx.recv_timeout(Duration::from_millis(1200));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoints_replace_progress_and_ignore_solo_time() {
        let mut a = Active::new(Store {
            client: Uuid::new_v4(),
            pending: vec![],
        });
        a.start -= Duration::from_secs(610);
        a.players(1);
        a.snapshot(false);
        assert_eq!(a.report.multiplayer, 0);
        a.players(3);
        a.connected = Some(Instant::now() - Duration::from_secs(42));
        a.players(1);
        a.snapshot(true);
        assert_eq!(a.store.pending.len(), 1);
        assert_eq!(a.report.peak, 3);
        assert_eq!(a.report.multiplayer, 42);
        assert!(a.report.closed);
    }

    #[cfg(all(windows, debug_assertions))]
    #[test]
    #[ignore = "requires local usage Worker on 127.0.0.1:18789"]
    fn local_worker_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.json");
        let metrics = Metrics::default();
        metrics.start_at(path.clone());
        assert!(metrics.enabled() && path.exists());
        metrics.players(3, true);
        metrics.error("join");
        std::thread::sleep(Duration::from_millis(500));
        metrics.checkpoint(false);
        let read = || serde_json::from_slice::<Store>(&fs::read(&path).unwrap()).unwrap();
        let first = read();
        assert!(first.pending.is_empty());
        metrics.finish();
        assert!(read().pending.is_empty());
        let next = Metrics::default();
        next.start_at(path.clone());
        assert!(next.enabled());
        assert_eq!(read().client, first.client);
        next.set(false).unwrap();
        assert!(!path.exists() && !next.enabled());
    }
}
