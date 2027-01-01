//! A room's virtual Ethernet switch, direct IPv6 UDP and TLS fallback.
//! The platform supplies a port. The room supplies authenticated TLS links.
//! Dropping the run future ends probing and forwarding without detached tasks.
mod ethernet;
mod native;
mod paths;

pub use ethernet::station;

use crate::telemetry::Step;
use anyhow::{anyhow, ensure, Context, Result};
use native::{Channel, MAX_PACKET};
use p256::SecretKey;
use parking_lot::Mutex;
use paths::Samples;
use rand::rngs::OsRng;
use socket2::{Domain, Protocol, Socket, Type};
use std::{
    collections::{HashMap, HashSet},
    net::{Ipv6Addr, SocketAddr, SocketAddrV6},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{net::UdpSocket, sync::mpsc, time::MissedTickBehavior};
use uuid::Uuid;

use crate::ROOM_CAPACITY as CAPACITY;
const HOST: u8 = 1;
pub(crate) const DEFAULT_PORT: u16 = 41891;

fn select_port<T>(preferred: u16, bind: impl Fn(u16) -> std::io::Result<T>) -> std::io::Result<T> {
    use std::io::ErrorKind::{AddrInUse, PermissionDenied};
    match bind(preferred) {
        Err(e) if preferred != 0 && matches!(e.kind(), AddrInUse | PermissionDenied) => bind(0),
        result => result,
    }
}

// Reserve the actual port (including any fallback) without entering LISTEN.
// Keep this socket through authorization so another process cannot take its place.
pub(crate) async fn listen_with<F, Fut>(
    ip: Ipv6Addr,
    preferred: u16,
    authorize: F,
) -> Result<tokio::net::TcpListener>
where
    F: FnOnce(u16) -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    let socket = select_port(preferred, |port| {
        let socket = tokio::net::TcpSocket::new_v6()?;
        socket.bind((ip, port).into())?;
        Ok(socket)
    }).context(Step::BindTcp.at("绑定 TCP 端口失败"))?;
    authorize(socket.local_addr()?.port()).await?;
    socket.listen(128).context(Step::ListenTcp.at("启动 TCP 监听失败"))
}

pub(crate) async fn listen(ip: Ipv6Addr, preferred: u16) -> Result<tokio::net::TcpListener> {
    listen_with(ip, preferred, |port| async move {
        if !ip.is_loopback() {
            crate::platform::allow_port(ip, port, false).await?;
        }
        Ok(())
    }).await
}

fn bind_udp_exact(ip: Ipv6Addr, port: u16) -> std::io::Result<std::net::UdpSocket> {
    let socket = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP))?;
    #[cfg(target_os = "android")]
    crate::platform::protect_udp(&socket).map_err(std::io::Error::other)?;
    socket.set_only_v6(true)?;
    socket.set_nonblocking(true)?;
    socket.set_recv_buffer_size(2 * 1024 * 1024)?;
    socket.bind(&SocketAddr::V6(SocketAddrV6::new(ip, port, 0, 0)).into())?;
    Ok(socket.into())
}

pub(crate) async fn bind_udp(ip: Ipv6Addr, preferred: u16) -> Result<std::net::UdpSocket> {
    if ip.is_loopback() {
        return Ok(select_port(preferred, |port| bind_udp_exact(ip, port))?);
    }
    #[cfg(windows)]
    {
        let lease = crate::platform::active()?;
        return bind_authorized_udp(ip, preferred, lease.as_ref()).await;
    }
    #[cfg(not(windows))]
    {
        let socket = select_port(preferred, |port| bind_udp_exact(ip, port))?;
        crate::platform::allow_port(ip, socket.local_addr()?.port(), true).await?;
        Ok(socket)
    }
}

// Unlike TCP, UDP has no separate listen step. Cover every candidate before
// binding and withdraw a failed candidate before trying a different port.
#[cfg(windows)]
async fn bind_authorized_udp(
    ip: Ipv6Addr,
    preferred: u16,
    lease: &dyn crate::platform::NetworkLease,
) -> Result<std::net::UdpSocket> {
    use rand::Rng;
    use std::io::ErrorKind::{AddrInUse, PermissionDenied};
    let mut port = preferred;
    let mut retries = 3;
    loop {
        lease.allow(ip, port, true).await?;
        match bind_udp_exact(ip, port) {
            Ok(socket) => return Ok(socket),
            Err(error) => {
                lease.release_udp(port).await?;
                if retries == 0 || !matches!(error.kind(), AddrInUse | PermissionDenied) {
                    return Err(error).context(Step::BindUdp.at("绑定 UDP 端口失败"));
                }
                retries -= 1;
                port = OsRng.gen_range(49152..=65535);
            }
        }
    }
}

const ROUTED: u8 = 8;
const DATA: u8 = 0;
const PING: u8 = 1;
const PONG: u8 = 2;
pub type Mac = [u8; 6];

pub struct Device {
    pub mac: Mac,
    pub read: mpsc::Receiver<Vec<u8>>,
    pub write: mpsc::Sender<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub id: Uuid,
    pub seat: u8,
    pub mac: Mac,
    // IPv6, little-endian UDP port, and P-256 uncompressed X/Y; zero means TLS-only.
    pub endpoint: [u8; 82],
}

struct Route {
    peer: Peer,
    samples: Samples,
    channel: Option<Channel>,
}

impl Route {
    fn send_direct(
        &mut self,
        socket: Option<&std::net::UdpSocket>,
        data: &[u8],
        probe: bool,
    ) -> bool {
        let (Some(sender), Some(channel)) = (socket, &mut self.channel) else {
            return false;
        };
        let mut packet = [0; MAX_PACKET];
        let Some(len) = channel.seal(data, probe, &mut packet) else {
            return false;
        };
        sender.send_to(&packet[..len], channel.endpoint).ok() == Some(len)
    }
}

#[derive(Default)]
struct Routing {
    identity: Option<(Uuid, Uuid)>,
    routes: HashMap<u8, Route>,
    retired: HashSet<Uuid>,
    sent: u64,
    received: u64,
    #[cfg(test)]
    game_port: Option<Device>,
    #[cfg(test)]
    udp_frames: u64,
}

struct Transport {
    secret: SecretKey,
    sender: std::net::UdpSocket,
    endpoint: [u8; 82],
}

impl Transport {
    async fn bind(ip: Ipv6Addr) -> Result<(Self, UdpSocket)> {
        let port = if ip.is_loopback() { 0 } else { DEFAULT_PORT };
        let sender = bind_udp(ip, port).await?;
        let SocketAddr::V6(address) = sender.local_addr()? else {
            anyhow::bail!("需要 IPv6 地址。");
        };
        let receiver = UdpSocket::from_std(sender.try_clone()?)?;
        let secret = SecretKey::random(&mut OsRng);
        let endpoint = native::advertise(address, &secret);
        Ok((
            Self {
                secret,
                sender,
                endpoint,
            },
            receiver,
        ))
    }
}

// Preserve the target identity while a TLS frame waits for a link. A reused seat
// must not receive stale traffic from an earlier occupant's queue.
struct Outbound {
    peer_id: Uuid,
    relayed_from: Option<Uuid>,
    packet: Vec<u8>,
}

struct Ports {
    read: mpsc::Receiver<Vec<u8>>,
    udp: Option<UdpSocket>,
    tcp: mpsc::Receiver<Outbound>,
}

struct Inner {
    ip: Ipv6Addr,
    subnet: u8,
    seat: u8,
    mac: Mac,
    write: mpsc::Sender<Vec<u8>>,
    tcp: mpsc::Sender<Outbound>,
    ports: Mutex<Option<Ports>>,
    wire: Option<Transport>,
    state: Mutex<Routing>,
}

#[derive(Clone)]
pub struct Network(Arc<Inner>);

impl Network {
    pub async fn new(ip: Ipv6Addr, subnet: u8, seat: u8, device: Device) -> Result<Self> {
        Self::open(ip, subnet, seat, device).await.map(|(network, _)| network)
    }

    pub(crate) async fn open(
        ip: Ipv6Addr, subnet: u8, seat: u8, device: Device,
    ) -> Result<(Self, Option<anyhow::Error>)> {
        ensure!(station(device.mac), "虚拟网卡的 MAC 地址无效。");
        ensure!(
            (1..=254).contains(&subnet) && (1..=CAPACITY).contains(&seat),
            "虚拟地址无效。"
        );
        // UDP is an optional fast path. TCP still works when the local port is busy.
        let (wire, udp, udp_error) = match Transport::bind(ip).await {
            Ok((wire, udp)) => (Some(wire), Some(udp), None),
            Err(error) => (None, None, Some(error)),
        };
        // The host can receive one simultaneous broadcast per seat, with one
        // queued copy per destination, while periodic probes are also in flight.
        let relay_queue = if seat == HOST {
            let seats = usize::from(CAPACITY);
            seats * (seats - 1) + 2 * seats
        } else {
            256
        };
        let (tcp, pending) = mpsc::channel(relay_queue);
        let ports = Ports {
            read: device.read,
            udp,
            tcp: pending,
        };
        let network = Self(Arc::new(Inner {
            ip,
            subnet,
            seat,
            mac: device.mac,
            write: device.write,
            tcp,
            ports: Mutex::new(Some(ports)),
            wire,
            state: Mutex::new(Routing::default()),
        }));
        Ok((network, udp_error))
    }

    pub fn endpoint(&self) -> [u8; 82] {
        self.0.wire.as_ref().map_or([0; 82], |wire| wire.endpoint)
    }

    // Check the entire authenticated roster before publishing it. Repeated
    // rosters preserve counters, replay windows and path quality for each peer.
    pub fn configure(&self, self_id: Uuid, room_id: Uuid, peers: Vec<Peer>) -> Result<()> {
        let inner = &self.0;
        let mut state = inner.state.lock();
        let identity = (self_id, room_id);
        ensure!(
            !self_id.is_nil()
                && !room_id.is_nil()
                && state.identity.is_none_or(|old| old == identity),
            "直连房间标识发生变化。"
        );
        ensure!(
            (inner.seat == HOST) == (self_id == room_id),
            "房主标识无效。"
        );
        let local = Peer {
            id: self_id,
            seat: inner.seat,
            mac: inner.mac,
            endpoint: self.endpoint(),
        };
        let mut ids = HashSet::from([self_id]);
        let mut seats = HashSet::from([local.seat]);
        let mut macs = HashSet::from([local.mac]);
        let mut keys = HashSet::from([&local.endpoint[18..]]);
        let mut addresses = HashSet::from([&local.endpoint[..18]]);
        let mut next = HashMap::new();
        for peer in &peers {
            ensure!(
                (1..=CAPACITY).contains(&peer.seat)
                    && !peer.id.is_nil()
                    && (peer.seat == HOST) == (peer.id == room_id)
                    && station(peer.mac)
                    && ids.insert(peer.id)
                    && seats.insert(peer.seat)
                    && macs.insert(peer.mac)
                    && !state.retired.contains(&peer.id),
                "直连成员资料冲突。"
            );
            let use_udp = peer.endpoint != [0; 82];
            if use_udp {
                ensure!(
                    addresses.insert(&peer.endpoint[..18]) && keys.insert(&peer.endpoint[18..]),
                    "直连成员地址或密钥重复。"
                );
            }
            if let Some(old) = state.routes.values().find(|route| route.peer.id == peer.id) {
                ensure!(&old.peer == peer, "直连成员身份发生变化。");
                continue;
            }
            let mut channel = None;
            if use_udp {
                let (address, key) = native::decode(&peer.endpoint, inner.ip.is_loopback())?;
                if let Some(wire) = &inner.wire {
                    channel = Some(Channel::new(
                        &wire.secret,
                        &local,
                        peer,
                        &key,
                        address,
                        room_id,
                        inner.subnet,
                    )?);
                }
            }
            next.insert(
                peer.seat,
                Route {
                    peer: peer.clone(),
                    samples: Samples::default(),
                    channel,
                },
            );
        }
        ensure!(ids.contains(&room_id), "缺少房主标识。");
        for (seat, route) in std::mem::take(&mut state.routes) {
            if ids.contains(&route.peer.id) {
                next.insert(seat, route);
            } else {
                state.retired.insert(route.peer.id);
            }
        }
        state.routes = next;
        state.identity = Some(identity);
        Ok(())
    }

    pub fn counters(&self) -> (u64, u64) {
        let state = self.0.state.lock();
        (state.sent, state.received)
    }

    pub fn status(&self, id: Uuid) -> Option<(&'static str, Option<u32>)> {
        let state = self.0.state.lock();
        let route = state.routes.values().find(|route| route.peer.id == id)?;
        let host_link = route.peer.seat == HOST || self.0.seat == HOST;
        Some(route.samples.status(Instant::now(), host_link))
    }

    fn udp_sender(&self) -> Option<&std::net::UdpSocket> {
        self.0.wire.as_ref().map(|wire| &wire.sender)
    }

    fn send_tcp(&self, peer: &Peer, op: u8, data: &[u8]) {
        let mut packet = Vec::with_capacity(4 + data.len());
        packet.extend_from_slice(&[ROUTED, self.0.seat, peer.seat, op]);
        packet.extend_from_slice(data);
        let _ = self.0.tcp.try_send(Outbound {
            peer_id: peer.id,
            relayed_from: None,
            packet,
        });
    }

    fn relay_target(&self, packet: &Outbound) -> Option<Uuid> {
        let state = self.0.state.lock();
        if let Some(source) = packet.relayed_from {
            if state.routes.get(&packet.packet[1])?.peer.id != source {
                return None;
            }
        }
        let seat = packet.packet[2];
        let current = state.routes.get(&seat)?;
        if current.peer.id != packet.peer_id {
            return None;
        }
        if self.0.seat == HOST {
            Some(current.peer.id)
        } else {
            Some(state.routes.get(&HOST)?.peer.id)
        }
    }

    fn local_frame(&self, frame: &[u8]) {
        let inner = &self.0;
        let Some(to) = ethernet::accept(frame, inner.subnet, inner.seat, inner.mac) else {
            return;
        };
        let mut state = inner.state.lock();
        let now = Instant::now();
        let mut copies = 0;
        for route in state.routes.values_mut() {
            if !to.matches(route.peer.mac, route.peer.seat) {
                continue;
            }
            if !route.samples.direct(now, frame.len())
                || !route.send_direct(self.udp_sender(), frame, false)
            {
                self.send_tcp(&route.peer, DATA, frame);
            }
            copies += 1;
        }
        state.sent += copies;
    }

    fn inject(&self, state: &mut Routing, frame: &[u8]) {
        if self.0.write.try_send(frame.to_owned()).is_ok() {
            state.received += 1;
        }
    }

    // TLS envelope: tag, original source seat, one recipient, operation, body.
    // A broadcast is fanned out once at its origin, never again by the relay.
    pub fn receive(&self, frame: &[u8], sender: Option<Uuid>) {
        let [ROUTED, from, to, op, body @ ..] = frame else {
            return;
        };
        let (from, to, op) = (*from, *to, *op);
        let inner = &self.0;
        if from == to || from == inner.seat || (inner.seat == HOST) != sender.is_some() {
            return;
        }
        let mut state = inner.state.lock();
        let Some(source) = state.routes.get(&from) else {
            return;
        };
        if sender.is_some_and(|id| id != source.peer.id) {
            return;
        }
        let recipient = if to == inner.seat {
            None
        } else {
            if inner.seat != HOST {
                return;
            }
            let Some(route) = state.routes.get(&to) else {
                return;
            };
            Some(&route.peer)
        };
        if op == DATA {
            let Some(target) = ethernet::accept(body, inner.subnet, from, source.peer.mac) else {
                return;
            };
            if !target.matches(recipient.map_or(inner.mac, |peer| peer.mac), to) {
                return;
            }
        } else if !matches!(op, PING | PONG) || body.len() != 8 {
            return;
        }
        if let Some(peer) = recipient {
            let relayed = Outbound {
                peer_id: peer.id,
                relayed_from: sender,
                packet: frame.to_owned(),
            };
            if inner.tcp.try_send(relayed).is_ok() && op == DATA {
                state.sent += 1;
            }
        } else if op == DATA {
            self.inject(&mut state, body);
        } else if op == PING {
            self.send_tcp(&source.peer, PONG, body);
        } else if let Some(route) = state.routes.get_mut(&from) {
            route.samples.tcp.reply(body, Instant::now());
        }
    }

    fn datagram(&self, packet: &mut [u8], address: SocketAddr) {
        let Some(&from) = packet.get(1) else { return };
        let SocketAddr::V6(remote) = address else {
            return;
        };
        let mut state = self.0.state.lock();
        let Some(route) = state.routes.get_mut(&from) else {
            return;
        };
        let Some(channel) = &mut route.channel else {
            return;
        };
        if channel.endpoint.ip() != remote.ip() || channel.endpoint.port() != remote.port() {
            return;
        }
        let Some((probe, body)) = channel.open(packet) else {
            return;
        };
        if probe {
            match body[0] {
                PONG => route.samples.direct_reply(body, Instant::now()),
                PING => {
                    body[0] = PONG;
                    route.send_direct(self.udp_sender(), body, true);
                }
                _ => {}
            }
        } else if let Some(dest) = ethernet::accept(body, self.0.subnet, from, route.peer.mac) {
            if dest.matches(self.0.mac, self.0.seat) {
                self.inject(&mut state, body);
                #[cfg(test)]
                {
                    state.udp_frames += 1;
                }
            }
        }
    }

    fn probe_paths(&self) {
        let mut state = self.0.state.lock();
        let now = Instant::now();
        for route in state.routes.values_mut() {
            self.send_tcp(&route.peer, PING, &route.samples.tcp.request(now));
            if route.channel.is_some() {
                let mut probe = [0; native::FULL_FRAME];
                probe[0] = PING;
                probe[1..9].copy_from_slice(&route.samples.udp.request(now));
                route.send_direct(self.udp_sender(), &probe[..9], true);
                if let Some(nonce) = route.samples.large_request(now) {
                    probe[1..9].copy_from_slice(&nonce);
                    route.send_direct(self.udp_sender(), &probe, true);
                }
            }
        }
    }

    pub async fn run(&self, send: impl Fn(Uuid, Vec<u8>) + Send + Sync + 'static) -> Result<()> {
        let mut ports = self
            .0
            .ports
            .lock()
            .take()
            .ok_or_else(|| anyhow!("联机通道已启动。"))?;
        let mut packet = [0; MAX_PACKET + 1];
        let mut tick = tokio::time::interval(Duration::from_millis(650));
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = tick.tick() => self.probe_paths(),
                read = ports.read.recv() => {
                    let frame = read.context(Step::TapClosed.at("虚拟网卡已关闭。"))?;
                    self.local_frame(&frame);
                },
                event = ports.tcp.recv() => {
                    let event = event.context(Step::RelayClosed.at("联机通道已关闭。"))?;
                    if let Some(id) = self.relay_target(&event) {
                        send(id, event.packet);
                    }
                },
                result = receive_udp(&ports.udp, &mut packet) => {
                    match result {
                        Ok((len,source)) if len <= MAX_PACKET => self.datagram(&mut packet[..len],source),
                        Ok(_) => {}
                        Err(error) if matches!(error.kind(),std::io::ErrorKind::ConnectionReset|std::io::ErrorKind::ConnectionRefused)
                            || error.raw_os_error() == Some(10040) => {}
                        Err(_) => {
                            // TLS and TAP must remain responsive if UDP is lost.
                            ports.udp = None;
                            for route in self.0.state.lock().routes.values_mut() {
                                route.channel = None;
                                route.samples = Samples::default();
                            }
                        }
                    }
                }
            }
        }
    }
}

async fn receive_udp(
    socket: &Option<UdpSocket>,
    packet: &mut [u8],
) -> std::io::Result<(usize, SocketAddr)> {
    match socket {
        Some(udp) => udp.recv_from(packet).await,
        None => std::future::pending().await,
    }
}

// Only the TAP driver is replaced. Each room keeps its own game-side port,
// so concurrently running tests share neither channels nor routing state.
#[cfg(test)]
impl Network {
    pub(crate) async fn loopback(subnet: u8, seat: u8) -> Result<(Self, Mac)> {
        let mac = [2, 1, 1, 1, 1, seat];
        let (tx, read) = mpsc::channel(32);
        let (write, rx) = mpsc::channel(32);
        let net = Self::new(
            Ipv6Addr::LOCALHOST,
            subnet,
            seat,
            Device { mac, read, write },
        ).await?;
        net.0.state.lock().game_port = Some(Device {
            mac,
            read: rx,
            write: tx,
        });
        Ok((net, mac))
    }

    pub(crate) fn take_game_port(&self) -> Device {
        self.0.state.lock().game_port.take().unwrap()
    }

    pub(crate) fn udp_frames(&self) -> u64 {
        self.0.state.lock().udp_frames
    }

    pub(crate) fn disconnect_udp(&self) {
        for route in self.0.state.lock().routes.values_mut() {
            route.channel = None;
            route.samples = Samples::default();
        }
    }
}

#[cfg(test)]
mod tests;
