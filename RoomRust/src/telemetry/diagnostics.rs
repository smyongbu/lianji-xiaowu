//! Only fixed labels and numeric values cross the telemetry boundary.
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::Path,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    Ipv6,
    Address,
    Profile,
    Service,
    Listen,
    Firewall,
    Udp,
    Probe,
    Storage,
    Room,
    Tcp,
    Handshake,
    Request,
    Approval,
    Adapter,
    Direct,
    Ack,
    Roster,
    Exchange,
    Network,
    Maintenance,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Role {
    Startup,
    Host,
    Join,
    Test,
    Incoming,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Code {
    NoIpv6,
    Timeout,
    Refused,
    Unreachable,
    Closed,
    Denied,
    Busy,
    Rejected,
    Paused,
    Full,
    Invalid,
    Failed,
}

// Stable operation names are shared with the dashboard. Only the fixed operation,
// its call site and a numeric tool status can leave the local error chain.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Step {
    ParseAddress,
    ParsePort,
    PublicAddress,
    OwnAddress,
    StartWorker,
    ConnectWorker,
    WorkerAddressChanged,
    AuthenticateWorker,
    LockWorker,
    LoadJournal,
    RecoverNetwork,
    WorkerReply,
    LocateTools,
    ReadInterfaces,
    SubnetOverlap,
    CheckTapctl,
    CheckInf,
    CheckCatalog,
    CheckDriver,
    HashTapctl,
    HashInf,
    HashCatalog,
    HashDriver,
    ListAdapters,
    AdapterIdentity,
    SaveJournal,
    InstallDriver,
    CreateAdapter,
    ParseAdapterId,
    EnableAdapter,
    OpenAdapter,
    ReadMac,
    SetMedia,
    ResolveInterface,
    ReadInterface,
    ConfigureInterface,
    BindIpv4,
    AssignIpv4,
    PrefixConflict,
    ReadIpv4,
    DuplicateIpv4,
    ReadLink,
    WaitForAddress,
    WaitForDad,
    WaitForLink,
    StartReader,
    AddFirewallRule,
    BindTcp,
    ListenTcp,
    BindUdp,
    TapClosed,
    RelayClosed,
    ValidateMac,
    ConnectHost,
    ClientHandshake,
    ServerHandshake,
    HostConfig,
    AcceptTcp,
    SendProfile,
    ReadProfile,
    ReadApproval,
    UpgradeRequired,
    InvalidAssignment,
    ReadRoster,
    ApplyRoster,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct Detail {
    pub step: Step,
    pub line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<i32>,
}

#[derive(Debug)]
pub(crate) struct FailurePoint {
    detail: Detail,
    message: &'static str,
}

impl Step {
    #[track_caller]
    pub fn at(self, message: &'static str) -> FailurePoint {
        FailurePoint {
            detail: Detail {
                step: self,
                line: std::panic::Location::caller().line(),
                exit: None,
            },
            message,
        }
    }
}

impl std::fmt::Display for FailurePoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message)
    }
}

impl std::error::Error for FailurePoint {}

impl Detail {
    pub fn from_error(error: &anyhow::Error) -> Option<Self> {
        let mut detail = error.downcast_ref::<FailurePoint>()?.detail;
        detail.exit = error.downcast_ref::<std::process::ExitStatus>()
            .and_then(std::process::ExitStatus::code);
        Some(detail)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct Failure {
    pub id: Uuid,
    pub at: u64,
    pub role: Role,
    pub stage: Stage,
    pub ms: u64,
    pub code: Code,
    pub os: Option<i32>,
    pub ipv6: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Detail>,
}

// Bounded local troubleshooting logs contain only IDs, fixed codes and timing.
pub(super) fn log_delivery(
    path: &Path,
    report: &super::Report,
    status: Option<u32>,
    elapsed: Duration,
) {
    let write = |suffix: &str, message: String| {
        let file = path.with_extension(suffix);
        if fs::metadata(&file).is_ok_and(|meta| meta.len() >= 256 * 1024) {
            let _ = fs::rename(&file, file.with_extension("log.1"));
        }
        if let Ok(mut out) = fs::OpenOptions::new().create(true).append(true).open(file) {
            let _ = writeln!(
                out,
                "{} version={} session={} {}",
                super::epoch(),
                report.version,
                report.session,
                message
            );
        }
    };
    if let Some(f) = report.failure {
        write(
            "error.log",
            format!(
                "event={} at={} {:?} {:?} {:?} os={:?} ipv6={} ms={} detail={:?}",
                f.id, f.at, f.role, f.stage, f.code, f.os, f.ipv6, f.ms, f.detail
            ),
        );
    }
    let suffix = if status == Some(204) {
        "delivery.log"
    } else {
        "error.log"
    };
    write(
        suffix,
        format!(
            "send event={} status={} ms={} duration={} closed={}",
            report.failure.map_or_else(|| "-".to_string(), |f| f.id.to_string()),
            status.unwrap_or_default(),
            elapsed.as_millis(),
            report.duration,
            report.closed
        ),
    );
}

pub(crate) struct Attempt {
    role: Role,
    stage: Stage,
    since: Instant,
    code: Option<Code>,
}

impl Attempt {
    pub fn new(role: Role, stage: Stage) -> Self {
        Self {
            role,
            stage,
            since: Instant::now(),
            code: None,
        }
    }

    pub fn enter(&mut self, stage: Stage) {
        self.stage = stage;
        self.since = Instant::now();
        self.code = None;
    }

    pub fn retag(&mut self, stage: Stage) {
        self.stage = stage;
    }

    pub fn mark(&mut self, code: Code) {
        self.code = Some(code);
    }

    pub fn failure(&self, error: &anyhow::Error) -> Failure {
        let io = error.downcast_ref::<std::io::Error>();
        #[cfg(windows)]
        let worker = error.downcast_ref::<crate::platform::windows::WorkerError>();
        #[cfg(windows)]
        let worker_io = worker
            .and_then(|error| error.os_code)
            .map(std::io::Error::from_raw_os_error);
        #[cfg(windows)]
        let io = io.or(worker_io.as_ref());
        let code = self.code.unwrap_or_else(|| {
            #[cfg(windows)]
            if worker.is_some_and(|error| error.timed_out) {
                return Code::Timeout;
            }
            if error.is::<tokio::time::error::Elapsed>() {
                return Code::Timeout;
            }
            match io.map(|err| err.kind()) {
                Some(ErrorKind::TimedOut) => Code::Timeout,
                Some(ErrorKind::ConnectionRefused) => Code::Refused,
                Some(ErrorKind::NetworkUnreachable | ErrorKind::HostUnreachable) => {
                    Code::Unreachable
                }
                Some(ErrorKind::PermissionDenied) => Code::Denied,
                Some(ErrorKind::AddrInUse) => Code::Busy,
                Some(
                    ErrorKind::ConnectionReset
                    | ErrorKind::UnexpectedEof
                    | ErrorKind::ConnectionAborted
                    | ErrorKind::BrokenPipe,
                ) => Code::Closed,
                _ => Code::Failed,
            }
        });
        let mut event = self.event(code, io.and_then(|err| err.raw_os_error()));
        event.detail = Detail::from_error(error);
        #[cfg(windows)]
        if let Some(worker) = worker {
            event.detail = worker.detail.or(event.detail);
        }
        event
    }

    pub fn event(&self, code: Code, os: Option<i32>) -> Failure {
        Failure {
            id: Uuid::new_v4(),
            at: super::epoch(),
            role: self.role,
            stage: self.stage,
            ms: self.since.elapsed().as_millis() as u64,
            code,
            os,
            detail: None,
            ipv6: code != Code::NoIpv6 && crate::platform::preferred().is_some(),
        }
    }
}
