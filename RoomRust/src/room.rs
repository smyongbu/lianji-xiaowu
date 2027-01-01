//! Authority and lifetime for one room. Only the TLS connection carries
//! membership changes. UDP and direct-file links are subordinate to that roster.
mod file_tasks;
mod roster;
mod talk;
pub mod tls;

use crate::{
    direct::{DirectEndpoint, DirectFiles},
    files::{failure, DATA, HEADER, MAX_FRAME, TAG},
    network::{station, Device, Network, Peer},
    telemetry::{Attempt, Code, Failure, Metrics, Role, Stage, Step},
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use parking_lot::Mutex;
use rand::{rngs::OsRng, Rng, RngCore};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    net::{Ipv6Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
    time::{interval, timeout},
};
use tokio_rustls::TlsStream;
use uuid::Uuid;

type Shared = Arc<Mutex<State>>;
type Stream = TlsStream<TcpStream>;
const HOST: u8 = 1;
pub(crate) use talk::MAX_TALK_INPUT;
pub(crate) const MAX_AVATAR: u8 = 11;
use crate::ROOM_CAPACITY as CAPACITY;
const LEGACY_CAPACITY: u8 = 16;
const MAX_GUEST_TASKS: usize = CAPACITY as usize + 8;
const JOIN_REJECTED: u8 = 0;
const JOIN_PAUSED: u8 = 2;
const JOIN_FULL: u8 = 3;
const JOIN_UPGRADE_REQUIRED: u8 = 4;
const QUEUE: usize = 512;
const FAILURE: u8 = 8;
const SECOND: Duration = Duration::from_secs(1);

pub struct Room {
    state: Shared,
    stop: watch::Sender<bool>,
}

#[derive(Clone)]
struct Link {
    tx: mpsc::Sender<Vec<u8>>,
    cancel: watch::Sender<bool>,
}

impl Link {
    fn reliable(&self, packet: Vec<u8>) {
        if self.tx.try_send(packet).is_err() {
            self.cancel.send_replace(true);
        }
    }

    fn lossy(&self, packet: Vec<u8>, limit: usize) {
        if self.tx.capacity() > QUEUE - limit {
            let _ = self.tx.try_send(packet);
        }
    }
}

struct Member {
    peer: Peer,
    name: String,
    avatar: u8,
    code: String,
    approval: Option<oneshot::Sender<bool>>,
    ready: bool,
    supports_large_room: bool,
    direct: Option<DirectEndpoint>,
    // Present on a host's guest links and on a guest's single uplink.
    link: Option<Link>,
    text: bool,
    voice: bool,
    files: bool,
}

impl Member {
    fn new(peer: Peer, name: String) -> Self {
        Self {
            peer,
            name,
            avatar: 0,
            code: String::new(),
            approval: None,
            ready: true,
            supports_large_room: true,
            direct: None,
            link: None,
            text: true,
            voice: true,
            files: true,
        }
    }
}

struct State {
    phase: &'static str,
    address: Ipv6Addr,
    port: u16,
    message: String,
    failure: Option<Failure>,
    code: String,
    nickname: String,
    subnet: u8,
    seat: u8,
    id: Uuid,
    mac: [u8; 6],
    members: BTreeMap<u8, Member>,
    accepting: bool,
    files: bool,
    text: bool,
    voice: bool,
    excluded: HashSet<Uuid>,
    network: Option<Network>,
    direct: Option<DirectFiles>,
    inbox: VecDeque<(Vec<u8>, Option<String>)>,
    file_tasks: file_tasks::FileTasks,
    direct_sent: u64,
    direct_received: u64,
    chat: talk::Chat,
}

fn valid_string(s: &str, limit: usize) -> bool {
    s.encode_utf16().count() <= limit && !s.chars().any(|c| c.is_control() ||
        matches!(c, '\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
}

pub fn normalize_nickname(s: &str) -> Result<String> {
    let name = s.trim();
    ensure!(
        valid_string(name, 24),
        "昵称最多 24 个字符，且不能包含换行或控制字符。"
    );
    Ok(name.to_owned())
}

pub async fn start(
    host: bool,
    address: Ipv6Addr,
    port: u16,
    nickname: String,
) -> Result<Arc<Room>> {
    let listener = if host {
        Some(crate::network::listen(address, port).await?)
    } else {
        None
    };
    start_bound(listener, address, port, nickname, 0, Metrics::default())
}

pub(crate) fn start_bound(
    listener: Option<TcpListener>,
    address: Ipv6Addr,
    port: u16,
    nickname: String,
    avatar: u8,
    metrics: Metrics,
) -> Result<Arc<Room>> {
    let host = listener.is_some();
    let port = match &listener {
        Some(socket) => socket.local_addr()?.port(),
        None => port,
    };
    let nickname = normalize_nickname(&nickname)?;
    let state = Arc::new(Mutex::new(State {
        phase: if host { "starting" } else { "joining" },
        address,
        port,
        message: String::new(),
        failure: None,
        code: String::new(),
        nickname,
        subnet: 0,
        seat: 0,
        id: Uuid::new_v4(),
        mac: [0; 6],
        members: BTreeMap::new(),
        accepting: true,
        files: true,
        text: true,
        voice: true,
        excluded: HashSet::new(),
        network: None,
        direct: None,
        inbox: VecDeque::new(),
        file_tasks: Default::default(),
        direct_sent: 0,
        direct_received: 0,
        chat: talk::Chat::default(),
    }));
    let (stop, mut done) = watch::channel(false);
    let room = Arc::new(Room {
        state: state.clone(),
        stop: stop.clone(),
    });
    // The session owns no Room handle. Closing the last view cancels its tasks.
    tokio::spawn(async move {
        let mut attempt = Attempt::new(if host { Role::Host } else { Role::Join }, Stage::Room);
        let run = async {
            if let Some(listener) = listener {
                create(&state, address, listener, &mut attempt, metrics).await
            } else {
                join(&state, address, port, avatar, &mut attempt, metrics).await
            }
        };
        let err = tokio::select! {
            _ = done.changed() => None,
            result = run => Some(result.err().unwrap_or_else(|| anyhow!("连接已关闭。"))),
        };
        // Capture the typed cause before the UI converts it to a localized message.
        let failure = err.as_ref().map(|error| attempt.failure(error));
        let mut s = state.lock();
        s.phase = if err.is_some() { "error" } else { "idle" };
        s.failure = failure;
        s.message = err.map(|error| format!("{error:#}")).unwrap_or_default();
        s.network = None;
        s.direct = None;
        s.inbox.clear();
        s.members.clear();
        s.chat = Default::default();
        stop.send_replace(true);
    });
    Ok(room)
}

impl Drop for Room {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Room {
    pub(crate) fn failure(&self) -> Option<Failure> {
        self.state.lock().failure
    }

    pub fn stop(&self) {
        self.stop.send_replace(true);
    }

    pub fn status(&self) -> Value {
        let s = self.state.lock();
        let peers: Vec<_> = s
            .members
            .iter()
            .map(|(&seat, m)| {
                let (route, latency) = s
                    .network
                    .as_ref()
                    .and_then(|net| net.status(m.peer.id))
                    .map(|(r, l)| (Some(r), l))
                    .unwrap_or_default();
                let can_send = s.can_file(m.peer.id);
                let host_visible = s.seat == HOST && m.ready;
                json!({
                    "id": m.peer.id.simple().to_string(),
                    "ip": if m.ready {s.ip(seat)} else {String::new()},
                    "pending": !m.ready, "code": m.code, "nickname":m.name,
                    "avatar": if m.ready { 0 } else { m.avatar },
                    "textAllowed": host_visible.then_some(m.text),
                    "voiceAllowed": host_visible.then_some(m.voice),
                    "filesAllowed": host_visible.then_some(m.files),
                    "canSendFiles":can_send, "canResumeFiles":can_send,
                    "route":route, "latencyMs":latency,
                })
            })
            .collect();
        let (sent, received) = s
            .network
            .as_ref()
            .map(|net| net.counters())
            .unwrap_or_default();
        json!({
            "phase":s.phase, "address":format!("[{}]:{}", s.address, s.port), "nickname":s.nickname,
            "ip":if s.active(){s.ip(s.seat)}else{String::new()}, "code":s.code, "message":s.message, "peers":peers,
            "sent":sent, "received":received,
            "directSent":s.direct_sent, "directReceived":s.direct_received,
            "memberFileTasks":s.file_task_status(),
            "acceptingRequests":(s.phase == "hosting").then_some(s.accepting),
            "memberFilesAllowed":s.files,"memberTextAllowed":s.text,"memberVoiceAllowed":s.voice,
            "chatImages":s.supports_chat_images(),
        })
    }

    pub fn command(&self, cmd: &Value) -> Result<()> {
        let mut s = self.state.lock();
        ensure!(s.phase == "hosting", "只有房主可以管理房间。");
        let action = cmd["action"].as_str().unwrap_or_default();
        let allow = action.starts_with("allow");
        match action {
            "allow" | "deny" => {
                let id = parse_id(&cmd["id"])?;
                let decision = s
                    .members
                    .values_mut()
                    .find(|m| m.peer.id == id)
                    .and_then(|m| m.approval.take())
                    .context("申请已失效。")?;
                decision.send(allow).map_err(|_| anyhow!("申请已失效。"))?;
            }
            "stopMemberFile" => s.stop_file_task((
                parse_id(&cmd["senderId"])?,
                parse_id(&cmd["receiverId"])?,
                parse_id(&cmd["id"])?,
            ))?,
            "pauseRequests" | "resumeRequests" => s.accepting = action == "resumeRequests",
            "allowMemberFiles" | "blockMemberFiles" => {
                if s.files != allow {
                    s.files = allow;
                    if !allow { s.file_tasks.clear_active(); }
                    s.publish_roster()?;
                    if allow {
                        s.introduce(None);
                    }
                }
            }
            "allowMemberText" | "blockMemberText" | "allowMemberVoice" | "blockMemberVoice" => {
                if action.ends_with("Text") {
                    s.text = allow;
                } else {
                    s.voice = allow;
                }
                for seat in 2..=CAPACITY {
                    s.apply_talk_policy(seat);
                }
            }
            "allowPeerText"
            | "blockPeerText"
            | "allowPeerVoice"
            | "blockPeerVoice"
            | "allowPeerFiles"
            | "blockPeerFiles"
            | "resetPeerPermissions" => {
                let id = parse_id(&cmd["peerId"])?;
                let member = s
                    .members
                    .values_mut()
                    .find(|m| m.ready && m.peer.id == id)
                    .context("该成员已离开房间。")?;
                let seat = member.peer.seat;
                let reset = action == "resetPeerPermissions";
                let had_files = member.files;
                if reset || action.ends_with("Text") {
                    member.text = reset || allow;
                }
                if reset || action.ends_with("Voice") {
                    member.voice = reset || allow;
                }
                if reset || action.ends_with("Files") {
                    member.files = reset || allow;
                }
                let file_changed = had_files != member.files;
                s.apply_talk_policy(seat);
                if file_changed {
                    if had_files { s.file_tasks.forget_active(id); }
                    s.publish_roster()?;
                    if !had_files {
                        s.introduce(Some(seat));
                    }
                }
            }
            _ => bail!("未知房间操作。"),
        }
        Ok(())
    }

    pub fn report_direct_path(&self, frame: &[u8]) {
        let s = self.state.lock();
        if s.seat != HOST {
            if let Some(link) = s.members.get(&HOST).and_then(|m| m.link.as_ref()) {
                let mut report = frame[..HEADER].to_vec();
                report[0] = file_tasks::DIRECT_REPORT;
                link.reliable(report);
            }
        }
    }

    pub fn take_file(&self) -> Option<(Vec<u8>, Option<String>)> {
        self.state.lock().inbox.pop_front()
    }

    pub async fn send_file(&self, mut frame: Vec<u8>, relay_only: bool) -> Result<Option<String>> {
        ensure!(valid_file(&frame), "文件数据包无效。");
        let target = file_target(&frame);
        let data = frame[17] == DATA;
        if !relay_only && data {
            let direct = {
                let s = self.state.lock();
                ensure!(s.can_file(target), "无法发送给该成员。");
                s.direct.clone()
            };
            if let Some(direct) = direct {
                if direct.try_send(target, &frame).await {
                    self.state.lock().direct_sent += (frame.len() - HEADER - 8) as u64;
                    return Ok(Some("direct".into()));
                }
            }
        }
        let s = self.state.lock();
        ensure!(s.can_file(target), "无法发送给该成员。");
        let (link, path) = if s.seat == HOST {
            // A guest interprets this field as the sender, even for ACKs.
            frame[1..17].copy_from_slice(&s.id.to_bytes_le());
            (s.link_to(target), "host")
        } else {
            let host = &s.members[&HOST];
            (
                host.link.as_ref(),
                if host.peer.id == target {
                    "host"
                } else {
                    "relay"
                },
            )
        };
        let tx = &link.context("连接已关闭。")?.tx;
        tx.try_send(frame)
            .map_err(|_| anyhow!("文件传输通道繁忙。"))?;
        Ok(data.then(|| path.to_owned()))
    }
}

fn parse_id(value: &Value) -> Result<Uuid> {
    Ok(Uuid::parse_str(value.as_str().context("缺少成员标识。")?)?)
}

fn valid_file(packet: &[u8]) -> bool {
    (HEADER..=MAX_FRAME).contains(&packet.len())
        && packet[0] == TAG
        && (packet[17] != DATA || packet.len() > HEADER + 8)
}

fn file_target(packet: &[u8]) -> Uuid {
    Uuid::from_bytes_le(packet[1..17].try_into().unwrap())
}

impl State {
    fn active(&self) -> bool {
        matches!(self.phase, "joined" | "hosting")
    }

    fn ip(&self, seat: u8) -> String {
        format!("10.252.{}.{seat}", self.subnet)
    }

    fn link_to(&self, id: Uuid) -> Option<&Link> {
        self.members
            .values()
            .find(|m| m.ready && m.peer.id == id)?
            .link
            .as_ref()
    }

    fn can_file(&self, id: Uuid) -> bool {
        self.active()
            && self.members.values().any(|m| {
                m.ready
                    && m.peer.id == id
                    && (self.seat == HOST
                        || m.peer.seat == HOST
                        || (self.files && !self.excluded.contains(&id)))
            })
    }

    fn enqueue_file(&mut self, frame: Vec<u8>, path: &str) -> bool {
        let host_cancel = self.seat != HOST && path == "relay"
            && frame[17] == crate::files::CANCEL && frame[HEADER..] == [1];
        if (!host_cancel && self.inbox.len() >= 160) || !self.can_file(file_target(&frame)) {
            return false;
        }
        let path = (frame[17] == DATA).then(|| path.to_owned());
        self.inbox.push_back((frame, path));
        true
    }

    fn receive_file(&mut self, source: u8, mut packet: Vec<u8>) {
        if !valid_file(&packet) {
            return;
        }
        let target = file_target(&packet);
        let fail = (packet[17] != FAILURE).then(|| failure(target, &packet));
        let sender = &self.members[&source];
        let accepted = if self.seat == HOST {
            // The room alone can mark a cancellation as a host action.
            if packet[17] == crate::files::CANCEL {
                packet.truncate(HEADER);
            }
            // Stamp the authenticated sender; members can never select their source ID.
            let id = sender.peer.id;
            packet[1..17].copy_from_slice(&id.to_bytes_le());
            if target == self.id {
                self.enqueue_file(packet, "host")
            } else {
                if !self.file_tasks.allows(id, target, crate::files::frame_id(&packet)) {
                    return;
                }
                let forwarded = self.file_tasks.can_forward(id, &packet) && target != id
                    && self.files
                    && sender.files
                    && self.members.values().any(|m| {
                        m.ready
                            && m.files
                            && m.peer.id == target
                            && m.link
                                .as_ref()
                                .is_some_and(|l| l.tx.try_send(packet.clone()).is_ok())
                    });
                if forwarded {
                    self.file_tasks.forwarded(id, target, &packet);
                }
                forwarded
            }
        } else {
            let path = if target == sender.peer.id {
                "host"
            } else {
                "relay"
            };
            self.enqueue_file(packet, path)
        };
        if !accepted {
            if let Some(reply) = fail {
                self.members[&source].link.as_ref().unwrap().reliable(reply);
            }
        }
    }
}

fn make_link() -> (Link, mpsc::Receiver<Vec<u8>>, watch::Receiver<bool>) {
    let (tx, rx) = mpsc::channel(QUEUE);
    let (cancel, closed) = watch::channel(false);
    (Link { tx, cancel }, rx, closed)
}

async fn send(w: &mut (impl AsyncWrite + Unpin), data: &[u8]) -> Result<()> {
    w.write_u16(u16::try_from(data.len())?).await?;
    w.write_all(data).await?;
    w.flush().await?;
    Ok(())
}

async fn receive(r: &mut (impl AsyncRead + Unpin)) -> Result<Vec<u8>> {
    let n = r.read_u16().await? as usize;
    ensure!(n <= MAX_FRAME, "收到超长数据包。");
    let mut data = vec![0; n];
    r.read_exact(&mut data).await?;
    ensure!(
        n <= 1518
            || data[0] == TAG
            || talk::image::valid_wire_frame(&data)
            || (matches!(data[0], 0 | 6) && n <= 1 + CAPACITY as usize * (24 + 72 + 82)),
        "收到超长数据包。"
    );
    Ok(data)
}

async fn exchange(
    shared: &Shared,
    socket: Stream,
    seat: u8,
    mut rx: mpsc::Receiver<Vec<u8>>,
    mut close: watch::Receiver<bool>,
) -> Result<()> {
    let (mut r, mut w) = tokio::io::split(socket);
    let input = async {
        loop {
            let packet = timeout(20 * SECOND, receive(&mut r)).await??;
            if packet.is_empty() {
                continue;
            }
            let mut s = shared.lock();
            // The host may have shut down while a guest task was awaiting I/O.
            ensure!(
                s.active() && s.members.get(&seat).is_some_and(|m| m.ready),
                "连接已关闭。"
            );
            match packet[0] {
                TAG => s.receive_file(seat, packet),
                file_tasks::DIRECT_REPORT if s.seat == HOST => s.report_direct_path(seat, &packet),
                5 => s.receive_talk(seat, &packet),
                0 | 6 if s.seat != HOST => s.update_roster(&packet)?,
                7 if s.seat != HOST => s.update_exclusions(&packet)?,
                3 if s.seat != HOST && packet.len() == 99 => {
                    if s.files && s.can_file(file_target(&packet)) {
                        if let Some(direct) = &s.direct {
                            direct.introduce(&packet);
                        }
                    }
                }
                8 => {
                    let from = (s.seat == HOST).then(|| s.members[&seat].peer.id);
                    if let Some(net) = &s.network {
                        net.receive(&packet, from);
                    }
                }
                _ => {}
            }
        }
    };
    let output = async {
        let mut pulse = interval(3 * SECOND);
        pulse.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let packet = tokio::select! {
                _ = pulse.tick() => vec![],
                Some(p) = rx.recv() => p,
            };
            timeout(20 * SECOND, send(&mut w, &packet)).await??;
        }
    };
    tokio::select! {
        result = input => result,
        result = output => result,
        _ = close.changed() => bail!("已断开连接。"),
    }
}

async fn open_network(
    local: Ipv6Addr,
    subnet: u8,
    seat: u8,
    attempt: &mut Attempt,
    metrics: &Metrics,
) -> Result<(Network, [u8; 6])> {
    #[cfg(test)]
    if local.is_loopback() {
        return Network::loopback(subnet, seat).await;
    }
    let device: Device = crate::platform::open_device(subnet, seat).await?;
    ensure!(station(device.mac), Step::ValidateMac.at("虚拟网卡地址无效。"));
    let mac = device.mac;
    attempt.enter(Stage::Udp);
    let (network, udp_error) = Network::open(local, subnet, seat, device).await?;
    if let Some(error) = udp_error {
        // A TCP-only room is still usable. Report the degraded path separately.
        metrics.record(attempt.failure(&error), None);
    }
    Ok((network, mac))
}

async fn run_network(shared: &Shared, net: Network) -> Result<()> {
    let weak = Arc::downgrade(shared);
    net.run(move |id, packet| {
        let Some(shared) = weak.upgrade() else { return };
        let s = shared.lock();
        let link = if s.seat == HOST {
            s.link_to(id)
        } else {
            s.members.get(&HOST).and_then(|m| m.link.as_ref())
        };
        if let Some(link) = link {
            link.lossy(packet, 256);
        }
    })
    .await
}

async fn create(
    shared: &Shared,
    address: Ipv6Addr,
    listener: TcpListener,
    attempt: &mut Attempt,
    metrics: Metrics,
) -> Result<()> {
    attempt.enter(Stage::Adapter);
    let subnet = OsRng.gen_range(1..=254);
    let (net, mac) = open_network(address, subnet, HOST, attempt, &metrics).await?;
    attempt.enter(Stage::Handshake);
    let (acceptor, cert) = tls::host_config().context(Step::HostConfig.at("准备房主握手失败"))?;
    {
        let mut s = shared.lock();
        s.phase = "hosting";
        s.subnet = subnet;
        s.seat = HOST;
        s.mac = mac;
        s.network = Some(net.clone());
    }
    attempt.enter(Stage::Listen);
    let accept = async {
        let mut guests = JoinSet::new();
        loop {
            let (socket, remote) = listener.accept().await.context(Step::AcceptTcp.at("接收 TCP 连接失败"))?;
            while guests.try_join_next().is_some() {}
            if guests.len() >= MAX_GUEST_TASKS || socket.set_nodelay(true).is_err() {
                continue;
            }
            let SocketAddr::V6(remote) = remote else {
                continue;
            };
            let acceptor = acceptor.clone();
            let cert = cert.clone();
            let shared = shared.clone();
            let metrics = metrics.clone();
            guests.spawn(async move {
                let mut incoming = Attempt::new(Role::Incoming, Stage::Handshake);
                // A guest failure affects only that connection.
                let handshake = async {
                    let (mut link, code) = tls::accept(acceptor, &cert, socket).await
                        .context(Step::ServerHandshake.at("接收联机握手失败"))?;
                    incoming.enter(Stage::Request);
                    let profile = receive(&mut link).await.context(Step::ReadProfile.at("读取入房申请失败"))?;
                    let profile = std::str::from_utf8(&profile).context(Step::ReadProfile.at("申请编码无效"))?;
                    // Older hosts trim this whitespace before validating the nickname.
                    let avatar = profile.rsplit_once('\t').map_or(0, |(_, suffix)| {
                        if suffix.len() <= usize::from(MAX_AVATAR)
                            && suffix.bytes().all(|byte| byte == b' ')
                        {
                            suffix.len() as u8
                        } else {
                            0
                        }
                    });
                    let name = normalize_nickname(profile).context(Step::ReadProfile.at("申请昵称无效"))?;
                    Ok::<_, anyhow::Error>((link, code, name, avatar))
                };
                let result = match timeout(12 * SECOND, handshake).await {
                    Ok(Ok((link, code, name, avatar))) => {
                        handle_guest(&shared, *remote.ip(), link, code, name, avatar, &mut incoming).await
                    }
                    Ok(Err(error)) => Err(error),
                    Err(elapsed) => Err(elapsed.into()),
                };
                if let Err(error) = result {
                    if metrics.enabled() {
                        metrics.record(incoming.failure(&error), None);
                    }
                }
            });
        }
    };
    tokio::select! {
        result = accept => result,
        result = run_network(shared,net) => {
            attempt.retag(Stage::Network);
            result
        },
    }
}

// This guard also removes pending requests on timeout or early disconnect.
struct GuestGuard<'a>(&'a Shared, u8);
impl Drop for GuestGuard<'_> {
    fn drop(&mut self) {
        let mut s = self.0.lock();
        if let Some(m) = s.members.remove(&self.1) {
            if m.ready {
                s.file_tasks.forget(m.peer.id);
                s.forget_peer(self.1, &m.name);
                let _ = s.publish_roster();
            }
        }
    }
}

async fn handle_guest(
    shared: &Shared,
    remote: Ipv6Addr,
    mut stream: Stream,
    code: String,
    name: String,
    avatar: u8,
    attempt: &mut Attempt,
) -> Result<()> {
    attempt.enter(Stage::Approval);
    let (link, rx, close) = make_link();
    let (approval, decision) = oneshot::channel();
    let supports_large_room = tls::supports_large_room(&stream);
    let admission = 'admission: {
        let mut s = shared.lock();
        ensure!(s.phase == "hosting", "房间已关闭。");
        if !s.accepting {
            break 'admission Err(JOIN_PAUSED);
        }
        // Include pending seats so approval order cannot introduce an unsupported roster.
        if !supports_large_room && s.members.range((LEGACY_CAPACITY + 1)..).next().is_some() {
            break 'admission Err(JOIN_UPGRADE_REQUIRED);
        }
        let limit = if supports_large_room && s.members.values().all(|m| m.supports_large_room) {
            CAPACITY
        } else {
            LEGACY_CAPACITY
        };
        let Some(seat) = (2..=limit).find(|n| !s.members.contains_key(n)) else {
            break 'admission Err(JOIN_FULL);
        };
        let peer = Peer {
            id: Uuid::new_v4(),
            seat,
            mac: [0; 6],
            endpoint: [0; 82],
        };
        let mut member = Member::new(peer, name);
        member.avatar = avatar;
        member.code = code;
        member.link = Some(link);
        member.approval = Some(approval);
        member.ready = false;
        member.supports_large_room = supports_large_room;
        s.members.insert(seat, member);
        Ok(seat)
    };
    let seat = match admission {
        Ok(seat) => seat,
        Err(reason) => {
            timeout(12 * SECOND, send(&mut stream, &[reason])).await??;
            if reason == JOIN_FULL {
                attempt.mark(Code::Full);
                bail!("房间已满。");
            }
            return Ok(());
        }
    };
    let _guard = GuestGuard(shared, seat);
    let allow = tokio::select! {
        decision = timeout(90*SECOND,decision) => decision??,
        _ = stream.read_u8() => return Ok(()),
    };
    if !allow {
        return timeout(12 * SECOND, send(&mut stream, &[JOIN_REJECTED])).await?;
    }
    let subnet = shared.lock().subnet;
    attempt.enter(Stage::Ack);
    let ack = timeout(90 * SECOND, async {
        send(&mut stream, &[1, subnet, seat, 4]).await?;
        receive(&mut stream).await
    })
    .await??;
    shared.lock().approve(seat, remote, &ack)?;
    attempt.enter(Stage::Exchange);
    exchange(shared, stream, seat, rx, close).await
}

// TCP, handshake and sending the application share one deadline.
async fn request_join(
    attempt: &mut Attempt,
    connect: impl std::future::Future<Output = Result<TcpStream>>,
    profile: &[u8],
    limit: Duration,
) -> Result<(Stream, String, Ipv6Addr)> {
    attempt.enter(Stage::Tcp);
    let mut waiting_for = Step::ConnectHost;
    timeout(limit, async {
        let client = connect.await.context(Step::ConnectHost.at("无法联系房主。"))?;
        client.set_nodelay(true)?;
        let SocketAddr::V6(local) = client.local_addr()? else {
            bail!("需要 IPv6 地址。")
        };
        attempt.enter(Stage::Handshake);
        waiting_for = Step::ClientHandshake;
        let (mut stream, code) = tls::connect(client).await.context(Step::ClientHandshake.at("联机握手失败。"))?;
        attempt.enter(Stage::Request);
        waiting_for = Step::SendProfile;
        send(&mut stream, profile).await.context(Step::SendProfile.at("发送入房申请失败"))?;
        Ok((stream, code, *local.ip()))
    })
    .await
    .context(waiting_for.at("连接房主超时。"))?
}

async fn wait_approval(
    attempt: &mut Attempt,
    stream: &mut (impl AsyncRead + Unpin),
    limit: Duration,
) -> Result<Vec<u8>> {
    attempt.enter(Stage::Approval);
    timeout(limit, receive(stream)).await
        .context(Step::ReadApproval.at("等待房主确认超时。"))?
        .context(Step::ReadApproval.at("读取房主确认失败。"))
}

async fn join(
    shared: &Shared,
    address: Ipv6Addr,
    port: u16,
    avatar: u8,
    attempt: &mut Attempt,
    metrics: Metrics,
) -> Result<()> {
    let mut profile = shared.lock().nickname.clone();
    if (1..=MAX_AVATAR).contains(&avatar) {
        profile.push('\t');
        profile.push_str(&" ".repeat(usize::from(avatar)));
    }
    let connect = crate::platform::connect(std::net::SocketAddrV6::new(address, port, 0, 0));
    let (mut stream, code, local) =
        request_join(attempt, connect, profile.as_bytes(), 12 * SECOND).await?;
    {
        let mut s = shared.lock();
        s.phase = "waiting";
        s.code = code;
    }
    let reply = wait_approval(attempt, &mut stream, 95 * SECOND).await?;
    let (subnet, seat) = match reply.as_slice() {
        [JOIN_REJECTED] => {
            attempt.mark(Code::Rejected);
            bail!("房主已拒绝本次申请。");
        }
        [JOIN_PAUSED] => {
            attempt.mark(Code::Paused);
            bail!("房主已暂停接收新申请，请稍后再试。");
        }
        [JOIN_FULL] => {
            attempt.mark(Code::Full);
            bail!("房间已满。");
        }
        [JOIN_UPGRADE_REQUIRED] => {
            attempt.mark(Code::Invalid);
            bail!(Step::UpgradeRequired.at("该房间需要支持 32 人联机的版本。"));
        }
        &[1, subnet @ 1..=254, seat @ 2..=CAPACITY, 4]
            if seat <= LEGACY_CAPACITY || tls::supports_large_room(&stream) => (subnet, seat),
        _ => {
            attempt.mark(Code::Invalid);
            bail!(Step::InvalidAssignment.at("房主分配的虚拟地址无效，请确认双方的联机版本。"));
        }
    };
    attempt.enter(Stage::Adapter);
    let (net, mac) = open_network(local, subnet, seat, attempt, &metrics).await?;
    attempt.enter(Stage::Direct);
    let weak = Arc::downgrade(shared);
    let direct = DirectFiles::start(local, move |from, frame| {
        let Some(shared) = weak.upgrade() else {
            return false;
        };
        let mut s = shared.lock();
        if !s.files || !valid_file(&frame) || frame[17] != DATA || from != file_target(&frame) {
            return false;
        }
        let bytes = frame.len() - HEADER - 8;
        if !s.enqueue_file(frame, "direct") {
            return false;
        }
        s.direct_received += bytes as u64;
        true
    })
    .await
    .inspect_err(|error| metrics.record(attempt.failure(error), None))
    .ok();
    // If the listener or its rule failed, advertise only the room relay.
    let mut ack = vec![1];
    ack.extend(mac);
    if let Some(d) = &direct {
        ack.extend_from_slice(&d.advertisement()[1..]);
    }
    ack.extend_from_slice(&net.endpoint()[16..]);
    attempt.enter(Stage::Ack);
    send(&mut stream, &ack).await?;
    attempt.enter(Stage::Roster);
    let roster = timeout(10 * SECOND, receive(&mut stream))
        .await
        .context(Step::ReadRoster.at("成员列表超时。"))?
        .context(Step::ReadRoster.at("读取成员列表失败。"))?;
    let (link, rx, close) = make_link();
    {
        let mut s = shared.lock();
        s.seat = seat;
        s.subnet = subnet;
        s.mac = mac;
        s.network = Some(net.clone());
        s.direct = direct;
        s.update_roster(&roster).context(Step::ApplyRoster.at("更新成员列表失败"))?;
        s.members.get_mut(&HOST).context("缺少房主。")?.link = Some(link);
        s.advertise_chat_images(HOST);
        s.code.clear();
        s.phase = "joined";
    }
    attempt.enter(Stage::Exchange);
    tokio::select! {
        result = exchange(shared,stream,HOST,rx,close) => result.context("与房主的连接已关闭。"),
        result = run_network(shared,net) => {
            attempt.retag(Stage::Network);
            result
        },
    }
}

#[cfg(test)]
mod tests;
