use super::*;
use crate::telemetry::{Detail, Step};
use anyhow::bail;
use std::{
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions},
    sync::{mpsc, oneshot},
    time::timeout,
};
use uuid::Uuid;
use windows_sys::Win32::{
    System::{
        Pipes::*,
        Threading::{
            GetProcessId, OpenProcess, QueryFullProcessImageNameW,
            PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
    UI::Shell::*,
};
mod tap;

const MAX_WORKER_STATUS_BYTES: usize = 2049;

// Run the native picker on a blocking thread, without holding any room locks.
pub(crate) fn pick_receive_folder() -> Result<Option<String>> {
    use ::windows::Win32::{
        Foundation::ERROR_CANCELLED,
        System::Com::*,
        UI::Shell::{
            FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST,
            FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
        },
    };
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = (|| -> Result<Option<String>> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetOptions(
                dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST,
            )?;
            dialog.SetTitle(::windows::core::w!("选择接收文件夹"))?;
            if let Err(error) = dialog.Show(None) {
                if error.code() == ERROR_CANCELLED.to_hresult() {
                    return Ok(None);
                }
                return Err(error.into());
            }
            let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let value = path.to_string();
            CoTaskMemFree(Some(path.0.cast()));
            Ok(Some(value?))
        })();
        CoUninitialize();
        result
    }
}

pub struct Windows;
impl Platform for Windows {
    fn storage(&self) -> Result<crate::files::FileTransfers> {
        let folder = "BridgeRoom 收到的文件";
        Ok(crate::files::FileTransfers::new(
            dirs::document_dir()
                .context("无法确定文档目录")?
                .join(folder),
            dirs::desktop_dir().map(|dir| dir.join(folder)),
            dirs::download_dir().map(|dir| dir.join(folder)),
            Some(
                dirs::data_local_dir()
                    .context("无法确定设置目录")?
                    .join("BridgeRoom/file-settings.json"),
            ),
        ))
    }
    fn open_folder(&self, path: &Path) -> Result<()> {
        ensure!(path.is_absolute() && path.is_dir(), "文件夹不可用");
        std::process::Command::new(
            tap::system_dir()?
                .parent()
                .context("Windows 文件夹不可用")?
                .join("explorer.exe"),
        )
        .arg(path)
        .spawn()?;
        Ok(())
    }
    fn acquire(&self, local: Ipv6Addr) -> PlatformFuture<'_, Arc<dyn NetworkLease>> {
        Box::pin(async move {
            let mut server = connect_worker().await?;
            server.write_u8(0).await?;
            server.write_all(&local.octets()).await?;
            worker_status(&mut server).await?;
            let (tx, rx) = mpsc::channel(16);
            tokio::spawn(serve(server, rx));
            Ok(Arc::new(Lease { tx, local }) as Arc<dyn NetworkLease>)
        })
    }
}
pub(crate) use tap::needs_recovery;

async fn connect_worker() -> Result<NamedPipeServer> {
    let name = Uuid::new_v4();
    let server = ServerOptions::new()
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .create(pipe_name(name)).context(Step::ConnectWorker.at("创建网卡服务管道失败"))?;
    let child = tokio::task::spawn_blocking(move || launch(name)).await??;
    timeout(Duration::from_secs(12), server.connect())
        .await
        .context(Step::ConnectWorker.at("网卡服务连接超时"))?
        .context(Step::ConnectWorker.at("连接网卡服务失败"))?;
    let mut pid = 0;
    unsafe {
        ensure!(
            GetNamedPipeClientProcessId(server.as_raw_handle(), &mut pid) != 0
                && pid != 0
                && GetProcessId(child.as_raw_handle()) == pid,
            Step::AuthenticateWorker.at("网卡服务身份验证失败")
        );
    }
    Ok(server)
}

pub(crate) async fn maintain(remove: bool) -> Result<()> {
    if remove && !tap::Journal::load()?.has_components() {
        return Ok(());
    }
    let mut pipe = connect_worker().await?;
    pipe.write_u8(if remove { 2 } else { 1 }).await?;
    worker_status(&mut pipe).await
}

async fn worker_status(pipe: &mut NamedPipeServer) -> Result<()> {
    timeout(Duration::from_secs(65), async {
        let len = pipe.read_u16().await.context(Step::WorkerReply.at("网卡服务启动中断"))? as usize;
        ensure!((1..=MAX_WORKER_STATUS_BYTES).contains(&len), "网卡服务响应无效");
        let mut data = vec![0; len];
        pipe.read_exact(&mut data).await.context(Step::WorkerReply.at("网卡服务响应不完整"))?;
        worker_result(&data)?;
        ensure!(data == [0], "网卡服务响应无效");
        Ok(())
    })
    .await
    .context(Step::WorkerReply.at("等待网卡服务处理超时"))?
}

fn worker_response(result: Result<Vec<u8>>) -> Vec<u8> {
    result.unwrap_or_else(|error| worker_error_response(&error))
}

fn worker_error_response(error: &anyhow::Error) -> Vec<u8> {
    // The helper and UI run the same binary. Keep the local message separate
    // from the typed header so arbitrary tool output can never become telemetry.
    let io = error.downcast_ref::<std::io::Error>();
    let header = WorkerError {
        os_code: io.and_then(std::io::Error::raw_os_error),
        timed_out: error.is::<tap::Deadline>()
            || io.is_some_and(|err| err.kind() == std::io::ErrorKind::TimedOut),
        detail: Detail::from_error(error),
        message: String::new(),
    };
    let mut response = vec![0xff];
    serde_json::to_writer(&mut response, &header).expect("fixed worker error fields");
    response.push(b'\n');
    let text = format!("{error:#}");
    let end = text.floor_char_boundary(MAX_WORKER_STATUS_BYTES - response.len());
    response.extend_from_slice(&text.as_bytes()[..end]);
    response
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct WorkerError {
    #[serde(skip)]
    message: String,
    pub(crate) os_code: Option<i32>,
    pub(crate) timed_out: bool,
    pub(crate) detail: Option<Detail>,
}

impl std::fmt::Display for WorkerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for WorkerError {}

fn worker_result(packet: &[u8]) -> Result<()> {
    if let [0xff, payload @ ..] = packet {
        let end = payload.iter().position(|&byte| byte == b'\n')
            .context(Step::WorkerReply.at("网卡服务错误响应不完整"))?;
        let mut error: WorkerError = serde_json::from_slice(&payload[..end])
            .context(Step::WorkerReply.at("网卡服务错误响应无效"))?;
        error.message = String::from_utf8_lossy(&payload[end + 1..]).into_owned();
        return Err(error.into());
    }
    Ok(())
}

fn pipe_name(name: Uuid) -> String {
    format!(r"\\.\pipe\BridgeRoom-{}", name.simple())
}
fn launch(name: Uuid) -> Result<OwnedHandle> {
    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain([0]).collect::<Vec<_>>();
    let exe = wide(std::env::current_exe()?.as_os_str());
    let verb = wide("runas".as_ref());
    let args = wide(format!("--adapter {} {}", name.simple(), std::process::id()).as_ref());
    let mut info = SHELLEXECUTEINFOW::default();
    info.cbSize = std::mem::size_of_val(&info) as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    info.lpVerb = verb.as_ptr();
    info.lpFile = exe.as_ptr();
    info.lpParameters = args.as_ptr();
    unsafe {
        if ShellExecuteExW(&mut info) == 0 || info.hProcess.is_null() {
            return Err(std::io::Error::last_os_error())
                .context(Step::StartWorker.at("无法启动网卡服务，请确认管理员授权"));
        }
        Ok(OwnedHandle::from_raw_handle(info.hProcess))
    }
}

#[derive(Clone, Copy)]
#[repr(u8)]
enum Rule {
    AllowTcp = 1,
    AllowUdp = 2,
    ReleaseUdp = 3,
}

enum Request {
    Open(u8, u8, oneshot::Sender<Result<Device>>),
    Firewall(u16, Rule, oneshot::Sender<Result<()>>),
}
struct Lease {
    tx: mpsc::Sender<Request>,
    local: Ipv6Addr,
}
impl NetworkLease for Lease {
    fn open_ethernet(&self, subnet: u8, seat: u8) -> PlatformFuture<'_, Device> {
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            self.tx
                .send(Request::Open(subnet, seat, tx))
                .await
                .map_err(|_| Step::WorkerReply.at("网卡服务已退出"))?;
            rx.await.context(Step::WorkerReply.at("网卡服务响应中断"))?
        })
    }
    fn allow(&self, local: Ipv6Addr, port: u16, udp: bool) -> PlatformFuture<'_, ()> {
        Box::pin(async move {
            ensure!(local == self.local, Step::WorkerAddressChanged.at("本机 IPv6 地址已变化"));
            self.firewall(port, if udp { Rule::AllowUdp } else { Rule::AllowTcp }).await
        })
    }
    fn release_udp(&self, port: u16) -> PlatformFuture<'_, ()> {
        Box::pin(self.firewall(port, Rule::ReleaseUdp))
    }
}
impl Lease {
    async fn firewall(&self, port: u16, rule: Rule) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(Request::Firewall(port, rule, tx)).await
            .map_err(|_| Step::WorkerReply.at("网卡服务已退出"))?;
        rx.await.context(Step::WorkerReply.at("网卡服务响应中断"))?
    }
}

async fn write_packet(w: &mut (impl tokio::io::AsyncWrite + Unpin), data: &[u8]) -> Result<()> {
    w.write_u16(data.len().try_into()?).await?;
    w.write_all(data).await?;
    Ok(())
}
async fn packet_loop(mut r: impl tokio::io::AsyncRead + Unpin, tx: mpsc::Sender<Vec<u8>>) {
    // Keep partially read frames alive while other events are processed.
    while let Ok(n @ 1..=4096) = r.read_u16().await {
        let mut data = vec![0; n as usize];
        if r.read_exact(&mut data).await.is_err() || tx.send(data).await.is_err() {
            break;
        }
    }
}
async fn serve(pipe: NamedPipeServer, mut commands: mpsc::Receiver<Request>) -> Result<()> {
    let (r, mut w) = tokio::io::split(pipe);
    let (tx, mut messages) = mpsc::channel(128);
    let _reader = tokio_util::task::AbortOnDropHandle::new(tokio::spawn(packet_loop(r, tx)));
    let (to_net, from_device) = mpsc::channel::<Vec<u8>>(256);
    let (to_device, mut outgoing) = mpsc::channel::<Vec<u8>>(256);
    let mut device = Some((from_device, to_device));
    let mut pending = None;
    loop {
        tokio::select! {
            message=messages.recv()=>{
                let msg=message.context("网卡服务已退出")?;
                if msg.first()==Some(&0xfe) && msg.len()>=15 {
                    let _=to_net.try_send(msg[1..].to_vec());
                    continue;
                }
                let result = worker_result(&msg);
                match pending.take().context("网卡响应异常")?{
                    Request::Open(_,_,reply)=>{
                        let _=reply.send(result.and_then(|_|{
                            let mac=msg.as_slice().try_into().context("无效 MAC")?;
                            let (read,write)=device.take().context("已打开虚拟网卡")?;
                            Ok(Device{mac,read,write})
                        }));
                    }
                    Request::Firewall(_,_,reply)=>{let _=reply.send(result);}
                }
            }
            next=commands.recv(),if pending.is_none()=>{
                let Some(request)=next else{break};
                let packet=match &request{
                    Request::Open(sub,seat,_)=>[0,*sub,*seat],
                    Request::Firewall(port,rule,_)=>[*rule as u8,(port>>8) as u8,*port as u8]
                };
                write_packet(&mut w,&packet).await?;
                pending=Some(request);
            }
            Some(packet)=outgoing.recv()=>{
                if (14..=1518).contains(&packet.len()){write_packet(&mut w,&packet).await?;}
            }
        }
    }
    Ok(())
}

pub async fn worker(name: Uuid, parent: u32) -> Result<()> {
    let mut pipe = ClientOptions::new().open(pipe_name(name))?;
    let mut pid = 0;
    unsafe {
        ensure!(
            GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) != 0 && pid == parent,
            "无效管道"
        )
    }
    // A normal UI instance is the only supported owner of this elevated helper.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    ensure!(!handle.is_null(), "无法核对网卡服务调用方");
    let process = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut buffer = vec![0u16; 32768];
    let mut size = buffer.len() as u32;
    ensure!(
        unsafe {
            QueryFullProcessImageNameW(process.as_raw_handle(), 0, buffer.as_mut_ptr(), &mut size)
        } != 0,
        "无法识别网卡服务调用方"
    );
    let path = String::from_utf16(&buffer[..size as usize])?;
    ensure!(
        Path::new(&path).canonicalize()? == std::env::current_exe()?.canonicalize()?,
        "无效的网卡服务调用方"
    );
    let mode = timeout(Duration::from_secs(10), pipe.read_u8()).await??;
    ensure!(mode <= 2, "无效的网卡服务操作");
    let local = if mode == 0 {
        let mut bytes = [0; 16];
        timeout(Duration::from_secs(10), pipe.read_exact(&mut bytes)).await??;
        let local = Ipv6Addr::from(bytes);
        Some(local)
    } else {
        None
    };
    let prepared = (|| {
        if let Some(local) = local {
            ensure!(public(local) && preferred() == Some(local),
                Step::WorkerAddressChanged.at("IPv6 地址已变更"));
        }
        let lock = tap::SessionLock::acquire().context(Step::LockWorker.at("获取网卡服务锁失败"))?;
        let mut journal = tap::Journal::load().context(Step::LoadJournal.at("读取网卡记录失败"))?;
        journal.cleanup(mode == 2).map_err(|error| {
            if Detail::from_error(&error).is_some() {
                error.context("清理上次联机资源失败")
            } else {
                error.context(Step::RecoverNetwork.at("清理上次联机资源失败"))
            }
        })?;
        Ok::<_, anyhow::Error>((lock, journal))
    })();
    let (_lock, mut journal) = match prepared {
        Ok(result) => {
            write_packet(&mut pipe, &[0]).await?;
            result
        }
        Err(error) => {
            write_packet(&mut pipe, &worker_error_response(&error)).await?;
            return Err(error);
        }
    };
    let Some(local) = local else { return Ok(()) };
    let (r, mut w) = tokio::io::split(pipe);
    let (tx, mut commands) = mpsc::channel(128);
    let _read = tokio_util::task::AbortOnDropHandle::new(tokio::spawn(packet_loop(r, tx)));
    let (tx, mut frames) = mpsc::channel(256);
    let mut adapter: Option<tap::Tap> = None;
    let result: Result<()> = async {
        loop {
            tokio::select! {
                cmd = commands.recv() => {
                    let Some(cmd) = cmd else { break };
                    if cmd.len() >= 14 {
                        if let Some(tap) = &adapter { tap.write(cmd)?; }
                        continue;
                    }
                    ensure!(cmd.len() == 3, "无效的网卡指令");
                    let response = match cmd[0] {
                        0 if adapter.is_none() && (1..=crate::ROOM_CAPACITY).contains(&cmd[2]) => {
                            tap::Tap::new(&mut journal, cmd[1], cmd[2], tx.clone()).map(|tap| {
                                let mac = tap.mac.to_vec();
                                adapter = Some(tap);
                                mac
                            })
                        }
                        proto @ (1 | 2) => {
                            let port = u16::from_be_bytes([cmd[1], cmd[2]]);
                            ensure!(port >= 1024, "无效端口");
                            journal.add_rule(local, port, proto == 2).map(|()| vec![0])
                        }
                        3 => {
                            let port = u16::from_be_bytes([cmd[1], cmd[2]]);
                            journal.release_udp(port).map(|()| vec![0])
                        }
                        _ => bail!("无效的网卡指令"),
                    };
                    write_packet(&mut w, &worker_response(response)).await?;
                }
                Some(packet) = frames.recv() => {
                    if packet.is_empty() { bail!("网卡连接中断") }
                    let mut frame = vec![0xfe];
                    frame.extend(packet);
                    write_packet(&mut w, &frame).await?;
                }
            }
        }
        Ok(())
    }.await;
    // Release all TAP I/O before clearing the address and taking the interface down.
    drop(adapter);
    journal.cleanup(false).context("联机组件尚未完成清理，下次启动将重试")?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry::{Attempt, Code, Role, Stage};

    #[tokio::test]
    async fn adapter_failure_reports_worker_windows_error() -> Result<()> {
        let name = pipe_name(Uuid::new_v4());
        let server = ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .create(&name)?;
        let mut worker = ClientOptions::new().open(&name)?;
        server.connect().await?;
        let (requests, commands) = mpsc::channel(1);
        let service = tokio::spawn(serve(server, commands));
        let (reply, result) = oneshot::channel();
        requests.send(Request::Open(42, 1, reply)).await?;

        timeout(Duration::from_secs(3), async {
            assert_eq!(worker.read_u16().await?, 3);
            let mut request = [0; 3];
            worker.read_exact(&mut request).await?;
            assert_eq!(request, [0, 42, 1]);
            let error = Err(std::io::Error::from_raw_os_error(5))
                .context(Step::OpenAdapter.at("无法打开 TAP 虚拟网卡"));
            write_packet(&mut worker, &worker_response(error)).await?;
            let error = result.await?.err().context("应返回网卡服务错误")?;

            assert!(format!("{error:#}").contains("无法打开 TAP 虚拟网卡"));
            let failure = Attempt::new(Role::Host, Stage::Adapter).failure(&error);
            assert_eq!(failure.os, Some(5));
            assert_eq!(failure.code, Code::Denied);
            assert_eq!(failure.detail.unwrap().step, Step::OpenAdapter);
            drop(requests);
            service.await??;
            Ok::<_, anyhow::Error>(())
        })
        .await?
    }
}
