use crate::{
    files::FileTransfers,
    phone::Probe,
    platform,
    room::{self, Room},
    telemetry::{Attempt, Code, Role, Stage, Step},
};
use anyhow::{bail, ensure, Context, Result};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::{net::Ipv6Addr, sync::Arc, time::Duration};
use tokio::task::JoinHandle;

use crate::network::{self, DEFAULT_PORT};

fn parse_room(raw: &str) -> Result<(Ipv6Addr, u16)> {
    let raw = raw.trim();
    let (ip, port) = if let Some(inner) = raw.strip_prefix('[') {
        let (ip, suffix) = inner.split_once(']').context(Step::ParseAddress.at("房间地址缺少右括号"))?;
        let port = if suffix.is_empty() {
            DEFAULT_PORT
        } else {
            let digits = suffix.strip_prefix(':').context(Step::ParsePort.at("端口前需要冒号"))?;
            ensure!(digits.bytes().all(|b| b.is_ascii_digit()), Step::ParsePort.at("端口只能包含数字"));
            digits.parse::<u16>().context(Step::ParsePort.at("端口范围为 1024 至 65535"))?
        };
        (ip, port)
    } else {
        (raw, DEFAULT_PORT)
    };
    let ip = ip.parse().context(Step::ParseAddress.at("请填写房主的公网 IPv6 地址。"))?;
    ensure!(platform::public(ip), Step::PublicAddress.at("请填写房主的公网 IPv6 地址。"));
    ensure!(port >= 1024, Step::ParsePort.at("端口范围为 1024 至 65535"));
    Ok((ip, port))
}
#[derive(Default)]
struct Session {
    current: Option<(Arc<Room>, FileTransfers)>,
    status: Value,
    task: Option<JoinHandle<()>>,
    generation: u64,
    connected: bool,
    verified: Option<(Ipv6Addr, u16)>,
}
#[derive(Clone, Default)]
pub struct Controller(Arc<Mutex<Session>>, crate::telemetry::Metrics);
fn idle(message: &str) -> Value {
    json!({"phase":"idle","ip":"","message":message,"peers":[],"address":""})
}

impl Session {
    fn clear(&mut self) {
        self.connected = false;
        self.generation = self.generation.wrapping_add(1);
        if let Some(handle) = self.task.take() {
            handle.abort()
        }
        if let Some((room, files)) = self.current.take() {
            room.stop();
            files.close();
        }
        self.status = idle("");
    }
}
impl Controller {
    pub fn metrics(&self) -> &crate::telemetry::Metrics {
        &self.1
    }

    pub fn stop(&self) {
        let mut session = self.0.lock();
        if session.status["phase"] != "maintenance" {
            self.metrics().players(0, false);
            session.clear();
        }
    }

    #[cfg(windows)]
    pub fn recover_network_on_start(&self) {
        match platform::windows::needs_recovery() {
            Ok(true) => {
                if let Err(error) = self.maintain_network(false) {
                    self.0.lock().status = json!({"phase":"error","message":format!("{error:#}"),"peers":[]});
                }
            }
            Ok(false) => {}
            Err(error) => {
                self.0.lock().status =
                    json!({"phase":"error","message":format!("无法检查联机组件：{error:#}"),"peers":[]});
            }
        }
    }

    #[cfg(windows)]
    fn maintain_network(&self, remove: bool) -> Result<()> {
        let mut session = self.0.lock();
        ensure!(session.task.is_none(), "请先结束当前联机或测试。");
        session.clear();
        session.status = json!({
            "phase":"maintenance",
            "message": if remove { "正在移除联机组件，可能需要 Windows 授权。" } else {
                "正在恢复上次退出时未清理完的联机组件，可能需要 Windows 授权。"
            },
            "peers":[]
        });
        let generation = session.generation;
        let controller = self.clone();
        session.task = Some(tokio::spawn(async move {
            let attempt = Attempt::new(Role::System, Stage::Maintenance);
            let result = platform::windows::maintain(remove).await;
            if let Err(error) = &result {
                controller.metrics().record(attempt.failure(error), None);
            }
            let mut session = controller.0.lock();
            if session.generation != generation {
                return;
            }
            session.task = None;
            session.status = match result {
                Ok(()) => idle(if remove { "联机组件已清理。" } else { "上次的联机组件已恢复。" }),
                Err(error) => json!({"phase":"error","message":format!("联机组件清理失败：{error:#}"),"peers":[]}),
            };
        }));
        Ok(())
    }
    pub fn status(&self) -> Value {
        let mut state = {
            let session = self.0.lock();
            if let Some((room, files)) = &session.current {
                let mut state = room.status();
                state["transfers"] = files.status();
                state["fileSettings"] = files.settings();
                state
            } else if session.status.is_null() {
                idle("")
            } else {
                session.status.clone()
            }
        };
        if state["phase"] == "idle" || state["phase"] == "error" {
            state["address"] = json!(platform::preferred()
                .map(|a| a.to_string())
                .unwrap_or_default());
        }
        state["usageAvailable"] = json!(self.metrics().available());
        state["localUsage"] = json!(cfg!(debug_assertions));
        state["usageEnabled"] = json!(self.metrics().enabled());
        state["networkCleanupSupported"] = json!(cfg!(windows));
        state
    }
    pub fn active(&self) -> Result<(Arc<Room>, FileTransfers)> {
        let current = self.0.lock().current.clone().context("请先加入房间。")?;
        ensure!(
            matches!(
                current.0.status()["phase"].as_str(),
                Some("hosting" | "joined")
            ),
            "请先加入房间。"
        );
        Ok(current)
    }
    pub fn command(&self, cmd: Value) -> Result<()> {
        let action = cmd["action"].as_str().context("缺少操作")?;
        match action {
            "stop" | "quit" => self.stop(),
            "setUsage" => {
                let enabled = cmd["enabled"].as_bool().context("统计设置无效")?;
                self.metrics().set(enabled)?;
                if enabled {
                    let session = self.0.lock();
                    if let Some((room, _)) = &session.current {
                        let current = room.status();
                        if matches!(current["phase"].as_str(), Some("hosting" | "joined")) {
                            if let Some(peers) = current["peers"].as_array() {
                                self.metrics().players(player_count(peers), false);
                            }
                        }
                    }
                }
            }
            #[cfg(windows)]
            "cleanupNetwork" => self.maintain_network(true)?,
            "create" | "join" | "testAccess" => {
                let role = match action {
                    "create" => Role::Host,
                    "join" => Role::Join,
                    _ => Role::Test,
                };
                let mut attempt = Attempt::new(role, Stage::Ipv6);
                let Some(own) = platform::preferred() else {
                    let counter = (role != Role::Test).then_some("no_ipv6");
                    self.metrics().record(attempt.event(Code::NoIpv6, None), counter);
                    bail!("没有可用的公网 IPv6。");
                };
                let (address, port) = if action == "join" {
                    attempt.enter(Stage::Address);
                    let remote = parse_room(cmd["address"].as_str().unwrap_or_default())
                        .inspect_err(|error| {
                            attempt.mark(Code::Invalid);
                            self.metrics().record(attempt.failure(error), None);
                        })?;
                    if own == remote.0 {
                        let error = anyhow::Error::new(Step::OwnAddress.at("不能加入自己的 IPv6 地址。"));
                        attempt.mark(Code::Invalid);
                        self.metrics().record(attempt.failure(&error), None);
                        return Err(error);
                    }
                    remote
                } else {
                    self.0.lock().verified.filter(|(ip, _)| *ip == own)
                        .unwrap_or((own, DEFAULT_PORT))
                };
                let avatar = cmd["avatar"].as_u64()
                    .filter(|&index| index <= u64::from(room::MAX_AVATAR))
                    .unwrap_or(0) as u8;
                attempt.enter(Stage::Profile);
                let nickname = room::normalize_nickname(cmd["nickname"].as_str().unwrap_or_default())
                    .inspect_err(|_| self.metrics().record(attempt.event(Code::Invalid, None), None))?;
                let mut session = self.0.lock();
                ensure!(session.task.is_none(), "请先结束当前联机或测试。");
                session.clear();
                session.status =
                    json!({"phase":"starting","address":address,"nickname":nickname,"peers":[]});
                let generation = session.generation;
                let controller = self.clone();
                let action = action.to_owned();
                session.task = Some(tokio::spawn(async move {
                    let result = controller
                        .run(generation, &action, own, address, port, nickname, avatar, &mut attempt)
                        .await;
                    let mut session = controller.0.lock();
                    if session.generation == generation {
                        if action != "testAccess" {
                            controller.metrics().players(0, false);
                        }
                        if let Err(error) = &result {
                            let counter = match (session.connected, role) {
                                (_, Role::Test) => None,
                                (true, _) => Some("disconnect"),
                                (_, Role::Host) => Some("create"),
                                _ => Some("join"),
                            };
                            let failure = session.current.as_ref()
                                .and_then(|(room, _)| room.failure())
                                .unwrap_or_else(|| attempt.failure(error));
                            controller.metrics().record(failure, counter);
                        }
                        let diagnostics = session.status["diagnostics"].take();
                        session.task = None;
                        session.clear();
                        session.status = match result {
                            Ok(()) if action == "testAccess" => {
                                let actual = diagnostics["tcpPort"].as_str()
                                    .and_then(|p| p.parse::<u16>().ok()).unwrap_or(port);
                                session.verified = Some((own, actual));
                                idle(&format!("公网连接测试通过。手机已连到 TCP {actual}。"))
                            }
                            Ok(()) => idle(""),
                            Err(e) => {
                                json!({"phase":"error","message":format!("{e:#}"),"peers":[]})
                            }
                        };
                        if action == "testAccess" {
                            session.status["diagnostics"] = diagnostics;
                        }
                    }
                }));
            }
            "showFileFolder" | "openReceiveFolder" => {
                let (_, files) = self.active()?;
                platform::host()?.open_folder(&files.folder_for(&cmd)?)?;
            }
            "offerFile" | "acceptFile" | "rejectFile" | "cancelFile" | "dismissFile"
            | "pauseFile" | "resetCheckpoint" | "setFileSettings" => {
                let (room, files) = self.active()?;
                files.execute(
                    &cmd,
                    room.status()["peers"].as_array().context("名单不可用")?,
                )?;
            }
            _ => self.active()?.0.command(&cmd)?,
        }
        Ok(())
    }
    async fn run(
        &self,
        generation: u64,
        action: &str,
        local: Ipv6Addr,
        address: Ipv6Addr,
        port: u16,
        nickname: String,
        avatar: u8,
        attempt: &mut Attempt,
    ) -> Result<()> {
        let testing = action == "testAccess";
        let report = |key: &str, value: &str| {
            if testing {
                let mut session = self.0.lock();
                if session.generation == generation {
                    session.status["diagnostics"][key] = json!(value);
                }
            }
        };
        if testing {
            report("ipv6", "已获取");
            report("firewall", "等待系统授权");
        }
        attempt.enter(Stage::Service);
        let lease = platform::acquire(local).await.context("无法启动网卡服务，请检查 Windows 授权")?;
        let listener = if action != "join" {
            attempt.enter(Stage::Listen);
            let current_lease = &lease;
            let listener_attempt = &mut *attempt;
            let listener = network::listen_with(local, port, |actual| async move {
                report("tcpPort", &actual.to_string());
                listener_attempt.enter(Stage::Firewall);
                report("firewall", "正在添加");
                if let Err(error) = current_lease.allow(local, actual, false).await {
                    report("firewall", "添加失败");
                    return Err(error.context("请检查 Windows 防火墙服务及管理员权限"));
                }
                listener_attempt.enter(Stage::Listen);
                report("firewall", "添加成功");
                Ok(())
            })
            .await
            .context("无法开启 TCP 监听，请检查本机地址、端口和防火墙设置")
            .inspect_err(|_| report("tcp", "未监听"))?;
            report("tcp", "监听成功");
            Some(listener)
        } else {
            None
        };
        if testing {
            // This diagnostic only checks local UDP binding; it never receives packets.
            attempt.enter(Stage::Udp);
            match network::bind_udp(local, DEFAULT_PORT).await {
                Ok(socket) => {
                    let udp_port = socket.local_addr()?.port();
                    drop(socket);
                    #[cfg(windows)]
                    lease.release_udp(udp_port).await?;
                    report("udp", "可绑定");
                    report("udpPort", &udp_port.to_string());
                }
                Err(error) => {
                    self.metrics().record(attempt.failure(&error), None);
                    report("udp", "绑定失败");
                }
            }
            attempt.enter(Stage::Probe);
            let probe = Probe::new(listener.context("缺少测试端口")?);
            let challenge = probe.challenge()?;
            {
                let mut session = self.0.lock();
                ensure!(session.generation == generation, "测试已结束");
                session.status["phase"] = json!("checking");
                session.status["verification"] = challenge;
            }
            return probe.wait().await;
        }
        attempt.enter(Stage::Storage);
        let files = platform::host()?.storage()?;
        attempt.enter(Stage::Room);
        let room = room::start_bound(listener, address, port, nickname, avatar, self.metrics().clone())?;
        {
            let mut session = self.0.lock();
            ensure!(session.generation == generation, "房间已结束");
            session.current = Some((room.clone(), files.clone()));
        }
        pump(&room, &files, |count| {
            let mut session = self.0.lock();
            if session.generation == generation {
                self.metrics().players(count, !session.connected);
                session.connected = true;
            }
        }).await
    }
}

fn player_count(peers: &[Value]) -> usize {
    1 + peers.iter().filter(|p| p["pending"] == false).count()
}

async fn pump(room: &Room, files: &FileTransfers, mut players: impl FnMut(usize)) -> Result<()> {
    let mut last_count = 0;
    loop {
        let status = room.status();
        match status["phase"].as_str() {
            Some("error") => bail!("{}", status["message"].as_str().unwrap_or("连接中断")),
            Some("idle") => return Ok(()),
            Some("joined" | "hosting") => {
                let peers = status["peers"].as_array().context("名单不可用")?;
                let count = player_count(peers);
                if count != last_count {
                    players(count);
                    last_count = count;
                }
                files.check_peers(peers);
                for _ in 0..32 {
                    let Some((frame, path)) = room.take_file() else {
                        break;
                    };
                    files.receive(&frame, peers, path.as_deref());
                }
                for _ in 0..16 {
                    let Some((frame, relay)) = files.next_frame() else {
                        break;
                    };
                    match room.send_file(frame.clone(), relay).await {
                        Ok(Some(path)) => {
                            if files.mark_sent(&frame, &path) && path == "direct" {
                                room.report_direct_path(&frame);
                            }
                        }
                        Err(_) => { files.mark_sent(&frame, ""); }
                        Ok(None) => {}
                    }
                }
            }
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(if files.busy() { 5 } else { 80 })).await;
    }
}

#[cfg(test)]
mod tests;
