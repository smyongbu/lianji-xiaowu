//! Cumulative session snapshots and individually acknowledged connection failures.
mod diagnostics;
use anyhow::{ensure, Context, Result};
pub(crate) use diagnostics::{Attempt, Code, Detail, Failure, Role, Stage, Step};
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ipv6: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failure: Option<Failure>,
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
    fn new(store: Store, ipv6: bool) -> Self {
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
            ipv6: Some(ipv6),
            failure: None,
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

    fn snapshot(&mut self, closed: bool, failure: Option<Failure>) {
        let now = Instant::now();
        self.report.duration = (now - self.start).as_secs();
        self.report.multiplayer =
            (self.played + self.connected.map(|t| now - t).unwrap_or_default()).as_secs();
        self.report.closed = closed;
        // Progress replaces progress only. Unsent failures survive heartbeats and exits.
        let oldest = epoch().saturating_sub(7 * 86400);
        self.store.pending.retain(|s| {
            (s.failure.is_some() || s.session != self.report.session)
                && s.started.saturating_add(s.duration) >= oldest
        });
        let mut snapshot = self.report.clone();
        snapshot.failure = failure;
        self.store.pending.insert(0, snapshot);
        self.store.pending.truncate(128);
    }
}

#[derive(Default)]
struct State {
    path: Option<PathBuf>,
    active: Option<Active>,
    exiting: bool,
    sender: Option<std::thread::Thread>,
    sending: Arc<Mutex<()>>,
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
        self.start_at(
            base.join("BridgeRoom").join(name),
            crate::platform::preferred().is_some(),
        );
    }

    fn start_at(&self, path: PathBuf, ipv6: bool) {
        let mut state = self.0.lock();
        state.path = Some(path.clone());
        if let Ok(bytes) = fs::read(path) {
            if let Ok(store) = serde_json::from_slice(&bytes) {
                state.active = Some(Active::new(store, ipv6));
            }
        }
        if state.active.is_none() {
            state.active = Some(Active::new(
                Store {
                    client: Uuid::new_v4(),
                    pending: Vec::new(),
                },
                ipv6,
            ));
            if state.save().is_err() {
                state.active = None;
            }
        }
        if let Some(active) = &mut state.active {
            let missing = (active.report.ipv6 == Some(false))
                .then(|| Attempt::new(Role::Startup, Stage::Ipv6).event(Code::NoIpv6, None));
            active.snapshot(false, missing);
        }
        let weak = Arc::downgrade(&self.0);
        let sender = std::thread::spawn(move || {
            let mut heartbeat = Instant::now() + Duration::from_secs(600);
            loop {
                let Some(shared) = weak.upgrade() else { break };
                let metrics = Metrics(shared);
                if metrics.0.lock().exiting {
                    break;
                }
                if Instant::now() >= heartbeat {
                    metrics.checkpoint(false);
                    heartbeat = Instant::now() + Duration::from_secs(600);
                } else {
                    metrics.flush();
                }
                drop(metrics);
                std::thread::park_timeout(heartbeat.saturating_duration_since(Instant::now()));
            }
        });
        state.sender = Some(sender.thread().clone());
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
            state.active = Some(Active::new(
                Store {
                    client: Uuid::new_v4(),
                    pending: Vec::new(),
                },
                crate::platform::preferred().is_some(),
            ));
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

    pub(crate) fn record(&self, failure: Failure, counter: Option<&'static str>) {
        let mut state = self.0.lock();
        if state.exiting {
            return;
        }
        let Some(active) = &mut state.active else {
            return;
        };
        if let Some(counter) = counter {
            *active.report.errors.entry(counter.into()).or_default() += 1;
        }
        active.snapshot(false, Some(failure));
        if let Some(sender) = &state.sender {
            sender.unpark();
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
        active.snapshot(closed, None);
        drop(state);
        self.flush();
    }

    fn flush(&self) {
        // Persist before waiting for an in-flight send, including on shutdown.
        let state = self.0.lock();
        let _ = state.save();
        let sending = state.sending.clone();
        drop(state);
        let _guard = sending.lock();
        #[cfg(windows)]
        self.send_pending(transport::post);
    }

    #[cfg(any(windows, test))]
    fn send_pending(&self, post: impl Fn(&[u8]) -> Option<u32>) {
        let (queue, path) = {
            let state = self.0.lock();
            let (Some(active), Some(path)) = (&state.active, &state.path) else {
                return;
            };
            (active.store.pending.clone(), path.clone())
        };
        for report in queue {
            if !self.pending(&report) {
                continue;
            }
            let Ok(body) = serde_json::to_vec(&report) else {
                continue;
            };
            let started = Instant::now();
            let mut status = post(&body);
            diagnostics::log_delivery(&path, &report, status, started.elapsed());
            // A server still using the old allowlist rejects the new field.
            // Retry the same event ID in the legacy shape before dropping it.
            if matches!(status, Some(400 | 413)) && report.failure.is_some_and(|f| f.detail.is_some()) {
                let mut legacy = report.clone();
                if let Some(failure) = &mut legacy.failure {
                    failure.detail = None;
                }
                let Ok(body) = serde_json::to_vec(&legacy) else { continue };
                let retry = Instant::now();
                status = post(&body);
                diagnostics::log_delivery(&path, &legacy, status, retry.elapsed());
            }
            match status {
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
        let mut a = Active::new(
            Store {
                client: Uuid::new_v4(),
                pending: vec![],
            },
            true,
        );
        a.start -= Duration::from_secs(610);
        a.players(1);
        a.snapshot(false, None);
        assert_eq!(a.report.multiplayer, 0);
        a.players(3);
        a.connected = Some(Instant::now() - Duration::from_secs(42));
        a.players(1);
        a.snapshot(true, None);
        assert_eq!(a.store.pending.len(), 1);
        assert_eq!(a.report.peak, 3);
        assert_eq!(a.report.multiplayer, 42);
        assert!(a.report.closed);
    }

    #[test]
    fn older_server_retries_same_event_without_detail_and_keeps_original_offline() {
        let dir = tempfile::tempdir().unwrap();
        let metrics = Metrics::default();
        {
            let mut state = metrics.0.lock();
            state.path = Some(dir.path().join("usage.json"));
            state.active = Some(Active::new(Store {
                client: Uuid::new_v4(), pending: vec![],
            }, true));
        }
        let error = anyhow::anyhow!("private 2001:db8::1").context(Step::OpenAdapter.at("打开网卡"));
        let event = Attempt::new(Role::Host, Stage::Adapter).failure(&error);
        metrics.record(event, Some("create"));
        for retry_status in [None, Some(204)] {
            let calls = std::cell::Cell::new(0);
            metrics.send_pending(|body| {
                assert!(body.len() <= 1024);
                assert!(!String::from_utf8_lossy(body).contains("private"));
                let report: Report = serde_json::from_slice(body).unwrap();
                let failure = report.failure.unwrap();
                assert_eq!(failure.id, event.id);
                assert_eq!(report.errors["create"], 1);
                calls.set(calls.get() + 1);
                if calls.get() == 1 {
                    assert_eq!(failure.detail.unwrap().step, Step::OpenAdapter);
                    Some(400)
                } else {
                    assert!(failure.detail.is_none());
                    retry_status
                }
            });
            assert_eq!(calls.get(), 2);
        }
        metrics.send_pending(|_| panic!("acknowledged failure was not removed"));
        let log = fs::read_to_string(dir.path().join("usage.error.log")).unwrap();
        assert!(log.contains(&format!("event={}", event.id)) && log.contains("OpenAdapter"));
        assert!(!log.contains("private") && !log.contains("2001:db8"));
    }

    #[test]
    fn offline_failures_survive_exit_and_reopen_without_sensitive_text() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("test.json");
        let client = Uuid::new_v4();
        let metrics = Metrics::default();
        {
            let mut state = metrics.0.lock();
            state.path = Some(path.clone());
            state.active = Some(Active::new(
                Store {
                    client,
                    pending: Vec::new(),
                },
                false,
            ));
        }
        let original = Attempt::new(Role::Join, Stage::Handshake)
            .failure(&anyhow::anyhow!("private data: 2001:db8::1"));
        metrics.record(original, Some("join"));
        metrics.record(
            Attempt::new(Role::Join, Stage::Ipv6).event(Code::NoIpv6, None),
            Some("no_ipv6"),
        );
        metrics.send_pending(|_| None);
        {
            let mut state = metrics.0.lock();
            state.active.as_mut().unwrap().snapshot(true, None);
            state.save().unwrap();
        }
        let saved = fs::read_to_string(&path).unwrap();
        assert!(!saved.contains("private data") && !saved.contains("2001:db8"));
        let store: Store = serde_json::from_str(&saved).unwrap();
        assert_eq!(store.pending.len(), 3);
        assert!(store.pending[0].closed);
        assert_eq!(store.pending[2].failure, Some(original));
        let next = Metrics::default();
        {
            let mut state = next.0.lock();
            state.path = Some(path.clone());
            state.active = Some(Active::new(store, true));
        }
        next.send_pending(|_| Some(204));
        let restored: Store = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(restored.pending.is_empty());
        let errors = fs::read_to_string(path.with_extension("error.log")).unwrap();
        assert!(errors.contains("NoIpv6") && errors.contains("Handshake"));
        assert!(!errors.contains("private data"));
    }

    #[cfg(all(windows, debug_assertions))]
    #[test]
    #[ignore = "requires local usage Worker on loopback (BRIDGEROOM_TEST_USAGE_PORT or 18789)"]
    fn local_worker_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.json");
        let metrics = Metrics::default();
        metrics.start_at(path.clone(), false);
        assert!(metrics.enabled() && path.exists());
        metrics.players(3, true);
        let error = anyhow::Error::new(std::io::Error::from_raw_os_error(5))
            .context(Step::OpenAdapter.at("测试网卡访问失败"));
        let adapter = Attempt::new(Role::Host, Stage::Adapter).failure(&error);
        metrics.record(adapter, Some("create"));
        for (stage, code, ms) in [
            (Stage::Tcp, Code::Timeout, 12000),
            (Stage::Handshake, Code::Failed, 245),
            (Stage::Approval, Code::Timeout, 95000),
        ] {
            let mut event = Attempt::new(Role::Join, stage).event(code, None);
            event.ms = ms;
            metrics.record(event, Some("join"));
        }
        let deadline = Instant::now() + Duration::from_secs(6);
        while !metrics
            .0
            .lock()
            .active
            .as_ref()
            .unwrap()
            .store
            .pending
            .is_empty()
        {
            assert!(
                Instant::now() < deadline,
                "errors were not sent immediately"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
        let read = || serde_json::from_slice::<Store>(&fs::read(&path).unwrap()).unwrap();
        let first = read();
        assert!(first.pending.is_empty());
        let log = fs::read_to_string(path.with_extension("delivery.log")).unwrap();
        assert!(log.matches("status=204").count() >= 5, "{log}");
        let errors = fs::read_to_string(path.with_extension("error.log")).unwrap();
        let id = format!("event={}", adapter.id);
        assert!(log.contains(&id) && errors.contains(&id));
        assert!(errors.contains("OpenAdapter") && errors.contains("os=Some(5)"));
        assert!(!errors.contains("status=400") && !errors.contains("status=413"));
        println!("Adapter {id}");
        println!("IPv4 Worker client {}", &first.client.to_string()[..8]);
        metrics.finish();
        assert!(read().pending.is_empty());
        let next = Metrics::default();
        next.start_at(path.clone(), true);
        assert!(next.enabled());
        assert_eq!(read().client, first.client);
        next.set(false).unwrap();
        assert!(!path.exists() && !next.enabled());
    }
}
