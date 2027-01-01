use crate::telemetry::Step;
use anyhow::{ensure, Context, Result};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io,
    net::{Ipv4Addr, Ipv6Addr},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    thread::{self, JoinHandle},
    time::Duration,
};
use tokio::sync::mpsc;
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::*,
    NetworkManagement::IpHelper::*,
    Storage::FileSystem::*,
    System::{SystemInformation::GetSystemDirectoryW, Threading::*, IO::*},
};
use windows_sys::Win32::{
    NetworkManagement::Ndis::{IfOperStatusUp, NET_LUID_LH},
    Networking::WinSock::{IpDadStateDuplicate, IpDadStatePreferred, AF_INET, SOCKADDR_IN},
};

pub fn system_dir() -> Result<PathBuf> {
    let mut path = [0u16; 512];
    let n = unsafe { GetSystemDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    ensure!(n > 0 && n < path.len(), "无法读取系统目录");
    Ok(String::from_utf16(&path[..n])?.into())
}
fn win32_status(code: u32, action: impl std::fmt::Display + Send + Sync + 'static) -> Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32)).context(action)
    }
}

// The final Win32 failure and the exhausted retry budget are independent facts.
#[derive(Debug)]
pub(super) struct Deadline;
impl std::fmt::Display for Deadline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("等待超时")
    }
}

fn deadline(code: u32) -> anyhow::Error {
    anyhow::Error::new(io::Error::from_raw_os_error(code as i32)).context(Deadline)
}

fn run(exe: &Path, args: &[&str]) -> Result<String> {
    let mut process = Command::new(exe)
        .creation_flags(0x08000000)
        .current_dir(system_dir()?)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let mut stdout = process.stdout.take().context("无法读取系统工具输出")?;
    let mut stderr = process.stderr.take().context("无法读取系统工具错误输出")?;
    let capture_error = thread::spawn(move || {
        let mut data = vec![];
        let _ = io::Read::read_to_end(&mut stderr, &mut data);
        data
    });
    let capture = thread::spawn(move || {
        let mut data = vec![];
        let _ = io::Read::read_to_end(&mut stdout, &mut data);
        data
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(45);
    loop {
        if let Some(status) = process.try_wait()? {
            if status.code() == Some(3010) {
                return Err(anyhow::Error::msg(status).context("安装驱动后需要重启 Windows"));
            }
            let stdout = capture.join().unwrap_or_default();
            let stderr = capture_error.join().unwrap_or_default();
            if !status.success() {
                let detail: String = String::from_utf8_lossy(if stderr.is_empty() { &stdout } else { &stderr })
                    .trim().chars().take(600).collect();
                return Err(anyhow::Error::msg(status)
                    .context(format!("执行 {} 失败 {detail}", exe.display())));
            }
            return Ok(String::from_utf8_lossy(&stdout).trim().to_owned());
        }
        if std::time::Instant::now() > deadline {
            let _ = process.kill();
            let _ = process.wait();
            return Err(io::Error::new(io::ErrorKind::TimedOut, "系统工具超时").into());
        }
        thread::sleep(Duration::from_millis(30));
    }
}

mod ownership;
pub(crate) use ownership::{needs_recovery, Journal, SessionLock};

struct TapTools {
    utility: PathBuf,
    driver: PathBuf,
    _locked: Vec<File>,
}
impl TapTools {
    fn verify() -> Result<Self> {
        let dir = std::env::current_exe().context(Step::LocateTools.at("无法确定程序文件"))?
            .parent()
            .context(Step::LocateTools.at("无法确定程序目录"))?
            .join("tap");
        Self::verify_in(dir)
    }

    fn verify_in(dir: PathBuf) -> Result<Self> {
        let mut locked = Vec::new();
        for (name, step, mismatch, expected) in [
            (
                "tapctl.exe", Step::CheckTapctl, Step::HashTapctl,
                "EAEEC5E3272CF68AFAA090E31F4B2761A472A48504861DB9BE5A10983D0988F8",
            ),
            (
                "OemVista.inf", Step::CheckInf, Step::HashInf,
                "1327AB3A8C50691F04BEA8E2CA356C5B604092A719E219464F8CC4B42E192DE9",
            ),
            (
                "tap0901.cat", Step::CheckCatalog, Step::HashCatalog,
                "EE062E5EF2743CEAB10C64830E4CEFE52E35CC1ECE85947AC4E61DDD1C0B05F7",
            ),
            (
                "tap0901.sys", Step::CheckDriver, Step::HashDriver,
                "581DCAACE05D5C1AC9512457FF50565ACA5D904D2C209BD3FC369CA4D4A0D2B1",
            ),
        ] {
            let mut file = OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .open(dir.join(name))
                .context(step.at("打开虚拟网卡组件失败"))
                .with_context(|| format!("请检查 tap 目录中的 {name}"))?;
            let mut hash = Sha256::new();
            io::copy(&mut file, &mut hash).context(step.at("读取虚拟网卡组件失败"))?;
            if hex::encode_upper(hash.finalize()) != expected {
                return Err(anyhow::Error::new(mismatch.at("组件校验值不匹配"))
                    .context(format!("虚拟网卡组件 {name} 校验失败")));
            }
            locked.push(file);
        }
        Ok(Self {
            utility: dir.join("tapctl.exe"),
            driver: dir.join("OemVista.inf"),
            _locked: locked,
        })
    }
}

fn open_adapter(journal: &mut Journal, address: Ipv4Addr) -> Result<(File, [u8; 6])> {
    let interfaces = if_addrs::get_if_addrs().context(Step::ReadInterfaces.at("枚举本机网卡失败"))?;
    for iface in interfaces {
        if let if_addrs::IfAddr::V4(v4) = iface.addr {
            let mask = u32::from(v4.netmask) & 0xffffff00;
            ensure!(
                mask == 0 || (u32::from(v4.ip) ^ u32::from(address)) & mask != 0,
                Step::SubnetOverlap.at("房间网段与本机网卡重叠，请重新开房。")
            );
        }
    }
    let tools = TapTools::verify()?;
    let id = journal.activate(&tools, address).context("无法安装或启用专用虚拟网卡")?;
    let mut attempts = 0;
    let file = loop {
        match OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .open(format!(r"\\.\Global\{}.tap", id.braced()))
        {
            Ok(file) => break file,
            Err(e) if attempts < 60 && matches!(e.raw_os_error(), Some(2 | 3 | 31)) => {
                thread::sleep(Duration::from_millis(100));
                attempts += 1;
            }
            Err(error) => return Err(error).context(Step::OpenAdapter.at("无法打开 TAP 虚拟网卡")),
        }
    };
    let mut mac = [0; 6];
    let mut control = Event::new().context(Step::OpenAdapter.at("创建 TAP 控制事件失败"))?;
    ensure!(
        control.transfer(&file, 0x00220004, &mut mac, None)
            .context(Step::ReadMac.at("读取 TAP 网卡地址失败"))? == 6
            && crate::network::station(mac),
        Step::ReadMac.at("TAP 网卡地址无效")
    );
    control.transfer(&file, 0x00220018, &mut 1u32.to_le_bytes(), None)
        .context(Step::SetMedia.at("设置 TAP 连接状态失败"))?;
    let luid = configure_interface(id)?;
    assign_address(luid, address)?;
    wait_for_address(luid, address)?;
    Ok((file, mac))
}

// Opening the device, registering its LUID, and binding IPv4 are three
// separate steps in Windows. Never configure another adapter by its index.
fn configure_interface(id: Uuid) -> Result<NET_LUID_LH> {
    let guid = windows_sys::core::GUID::from_u128(id.as_u128());
    let mut luid = NET_LUID_LH::default();
    for attempt in 0..=60 {
        let code = unsafe { ConvertInterfaceGuidToLuid(&guid, &mut luid) };
        if code == 0 {
            break;
        }
        if attempt == 60 {
            return Err(deadline(code).context(Step::ResolveInterface.at("无法获取网卡标识")));
        }
        thread::sleep(Duration::from_millis(100));
    }
    for attempt in 0..=50 {
        let mut row = MIB_IPINTERFACE_ROW {
            Family: AF_INET,
            InterfaceLuid: luid,
            ..Default::default()
        };
        let code = unsafe { GetIpInterfaceEntry(&mut row) };
        if code == 0 {
            // SetIpInterfaceEntry requires a zero site prefix for IPv4.
            row.SitePrefixLength = 0;
            row.UseAutomaticMetric = false;
            row.Metric = 5;
            row.NlMtu = 1320;
            row.DisableDefaultRoutes = true;
            row.ForwardingEnabled = false;
            row.WeakHostSend = false;
            row.WeakHostReceive = false;
            let status = unsafe { SetIpInterfaceEntry(&mut row) };
            win32_status(status, Step::ConfigureInterface.at("无法设置虚拟网卡参数"))?;
            return Ok(luid);
        }
        if code != ERROR_NOT_FOUND {
            win32_status(code, Step::ReadInterface.at("无法查询网卡参数"))?;
        }
        if attempt < 50 {
            thread::sleep(Duration::from_millis(100));
        }
    }
    Err(deadline(ERROR_NOT_FOUND).context(Step::BindIpv4.at("等待 TAP 绑定 IPv4")))
}

fn address_row(luid: NET_LUID_LH, address: Ipv4Addr) -> MIB_UNICASTIPADDRESS_ROW {
    let mut ipv4 = SOCKADDR_IN {
        sin_family: AF_INET,
        ..Default::default()
    };
    ipv4.sin_addr.S_un.S_addr = u32::from_ne_bytes(address.octets());
    let mut row = MIB_UNICASTIPADDRESS_ROW::default();
    unsafe { InitializeUnicastIpAddressEntry(&mut row) };
    row.InterfaceLuid = luid;
    row.Address.Ipv4 = ipv4;
    row
}

// Create only the transient room address. Replacing the interface's whole
// static configuration via netsh can race a rapid disable/enable cycle.
fn assign_address(luid: NET_LUID_LH, address: Ipv4Addr) -> Result<()> {
    let mut row = address_row(luid, address);
    row.OnLinkPrefixLength = 24;
    for attempt in 0..=20 {
        let code = unsafe { CreateUnicastIpAddressEntry(&row) };
        match code {
            ERROR_SUCCESS => return Ok(()),
            ERROR_OBJECT_ALREADY_EXISTS => {
                let mut existing = address_row(luid, address);
                if unsafe { GetUnicastIpAddressEntry(&mut existing) } == ERROR_SUCCESS {
                    ensure!(existing.OnLinkPrefixLength == 24, Step::PrefixConflict.at("房间地址的子网掩码冲突"));
                    return Ok(());
                }
            }
            ERROR_NOT_FOUND | ERROR_INVALID_PARAMETER => {}
            _ => return win32_status(code, Step::AssignIpv4.at("配置房间 IP 失败")),
        }
        if attempt == 20 {
            return Err(deadline(code).context(Step::AssignIpv4.at("等待网卡接受房间 IP")));
        }
        thread::sleep(Duration::from_millis(100));
    }
    unreachable!()
}

fn wait_for_address(luid: NET_LUID_LH, address: Ipv4Addr) -> Result<()> {
    let mut last = Step::WaitForAddress;
    for _ in 0..100 {
        let mut row = address_row(luid, address);
        let code = unsafe { GetUnicastIpAddressEntry(&mut row) };
        if code == ERROR_NOT_FOUND {
            last = Step::WaitForAddress;
        } else {
            win32_status(code, Step::ReadIpv4.at("无法查询虚拟网卡地址"))?;
            last = Step::WaitForDad;
            ensure!(
                row.DadState != IpDadStateDuplicate,
                Step::DuplicateIpv4.at("房间地址有冲突，请重新建房。")
            );
            if row.DadState == IpDadStatePreferred && row.OnLinkPrefixLength == 24 {
                let mut adapter = MIB_IF_ROW2 {
                    InterfaceLuid: luid,
                    ..Default::default()
                };
                let status = unsafe { GetIfEntry2(&mut adapter) };
                win32_status(status, Step::ReadLink.at("无法查询虚拟网卡状态"))?;
                if adapter.OperStatus == IfOperStatusUp {
                    return Ok(());
                }
                last = Step::WaitForLink;
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
    let error = match last {
        Step::WaitForAddress => deadline(ERROR_NOT_FOUND),
        _ => io::Error::from(io::ErrorKind::TimedOut).into(),
    };
    Err(error.context(last.at("等待虚拟网卡生效超时")))
}

// Each direction owns a reusable manual-reset event. The read may be pending
// indefinitely, so a separate stop event wakes it when the lease ends.
struct Event(OwnedHandle);
impl Event {
    fn new() -> Result<Self> {
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(event) }))
    }
    fn stopped(&self, millis: u32) -> bool {
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), millis) != WAIT_TIMEOUT }
    }
    fn signal(&self) {
        unsafe {
            SetEvent(self.0.as_raw_handle());
        }
    }

    fn transfer(
        &mut self,
        file: &File,
        op: u32,
        buf: &mut [u8],
        stop: Option<&Event>,
    ) -> Result<usize> {
        let handle = file.as_raw_handle();
        let event = self.0.as_raw_handle();
        let mut io = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        let mut done = 0;
        let n = buf.len() as u32;
        let p = buf.as_mut_ptr();
        // No early return after ERROR_IO_PENDING until the kernel has finished
        // accessing both the stack OVERLAPPED and the borrowed frame buffer.
        unsafe {
            if ResetEvent(event) == 0 {
                return Err(io::Error::last_os_error().into());
            }
            let operation = std::ptr::addr_of_mut!(io);
            let ok = match op {
                0 => ReadFile(handle, p, n, std::ptr::null_mut(), operation),
                1 => WriteFile(handle, p, n, std::ptr::null_mut(), operation),
                _ => DeviceIoControl(
                    handle,
                    op,
                    p.cast(),
                    n,
                    p.cast(),
                    n,
                    std::ptr::null_mut(),
                    operation,
                ),
            };
            if ok == 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                    return Err(err.into());
                }
                let state = match stop {
                    Some(stop) => {
                        let events = [event, stop.0.as_raw_handle()];
                        WaitForMultipleObjects(2, events.as_ptr(), 0, INFINITE)
                    }
                    None => WaitForSingleObject(event, 5000),
                };
                if state != WAIT_OBJECT_0 {
                    // Read GetLastError before cancellation changes it. Always drain the I/O.
                    let error = match state {
                        WAIT_FAILED => io::Error::last_os_error(),
                        WAIT_TIMEOUT => io::Error::new(io::ErrorKind::TimedOut, "网卡操作超时"),
                        _ => io::Error::new(io::ErrorKind::Interrupted, "网卡操作已取消"),
                    };
                    CancelIoEx(handle, operation);
                    GetOverlappedResult(handle, operation, &mut done, 1);
                    return Err(error.into());
                }
            }
            if GetOverlappedResult(handle, operation, &mut done, 1) == 0 {
                return Err(io::Error::last_os_error().into());
            }
            Ok(done as usize)
        }
    }
}

const MAX_FRAME: usize = 14 + 1500;
pub struct Tap {
    pub mac: [u8; 6],
    stop: Arc<Event>,
    reader: Option<JoinHandle<()>>,
    writer: Mutex<Event>,
    file: Arc<File>,
}
impl Tap {
    pub fn new(
        journal: &mut Journal,
        subnet: u8,
        seat: u8,
        sender: mpsc::Sender<Vec<u8>>,
    ) -> Result<Self> {
        ensure!(
            (1..=254).contains(&subnet) && (1..=crate::ROOM_CAPACITY).contains(&seat),
            "房间地址无效"
        );
        let (file, mac) = open_adapter(journal, Ipv4Addr::new(10, 252, subnet, seat))?;
        let file = Arc::new(file);
        let stop = Arc::new(Event::new().context(Step::StartReader.at("创建网卡停止事件失败"))?);
        let flag = stop.clone();
        let input = file.clone();
        let mut available = Event::new().context(Step::StartReader.at("创建网卡读取事件失败"))?;
        let writer = Mutex::new(Event::new().context(Step::StartReader.at("创建网卡写入事件失败"))?);
        let reader = thread::Builder::new()
            .name("tap-read".into())
            .spawn(move || {
                let mut buf = [0; 2048];
                while !flag.stopped(0) {
                    match available.transfer(&input, 0, &mut buf, Some(&flag)) {
                        Ok(n @ 14..=MAX_FRAME) => {
                            let _ = sender.try_send(buf[..n].to_vec());
                        }
                        Ok(_) => continue,
                        Err(_) => {
                            // Do not lose a device failure when the frame queue is full.
                            // Drop can still interrupt this retry without waiting for a receiver.
                            while !flag.stopped(0) {
                                match sender.try_send(Vec::new()) {
                                    Err(mpsc::error::TrySendError::Full(_))
                                        if !flag.stopped(10) =>
                                    {
                                        continue
                                    }
                                    _ => break,
                                }
                            }
                            break;
                        }
                    }
                }
            }).context(Step::StartReader.at("启动网卡读取线程失败"))?;
        Ok(Self {
            mac,
            stop,
            reader: Some(reader),
            writer,
            file,
        })
    }
    pub fn write(&self, mut frame: Vec<u8>) -> Result<()> {
        ensure!((14..=MAX_FRAME).contains(&frame.len()), "TAP 数据长度无效");
        ensure!(
            self.writer
                .lock()
                .transfer(&self.file, 1, &mut frame, None)?
                == frame.len(),
            "TAP 写入失败"
        );
        Ok(())
    }
}
impl Drop for Tap {
    fn drop(&mut self) {
        self.stop.signal();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_diagnostics_keep_distinct_causes_across_the_worker() -> Result<()> {
        use crate::telemetry::{Attempt, Code, Role, Stage};
        use std::os::windows::process::ExitStatusExt;

        let check = |error: anyhow::Error, step: Step, os, exit, code| -> Result<()> {
            let response = super::super::worker_error_response(&error);
            assert!(response.len() <= super::super::MAX_WORKER_STATUS_BYTES);
            let received = super::super::worker_result(&response).unwrap_err();
            let failure = Attempt::new(Role::Host, Stage::Adapter).failure(&received);
            assert_eq!((failure.code, failure.os), (code, os));
            let detail = failure.detail.unwrap();
            assert_eq!((detail.step, detail.exit), (step, exit));
            assert!(detail.line > 0);
            let event = serde_json::to_string(&failure)?;
            assert!(!event.contains("private") && !event.contains("2001:db8"));
            println!("adapter-fixture {event}");
            Ok(())
        };
        let dir = tempfile::tempdir()?;
        let verify = || TapTools::verify_in(dir.path().to_owned()).err().unwrap();
        check(verify(), Step::CheckTapctl, Some(2), None, Code::Failed)?;
        std::fs::write(dir.path().join("tapctl.exe"), b"invalid")?;
        check(verify(), Step::HashTapctl, None, None, Code::Failed)?;
        let status = std::process::ExitStatus::from_raw(3010);
        let failure = anyhow::Error::msg(status).context("private 2001:db8::1".repeat(200))
            .context(Step::InstallDriver.at("安装驱动失败"));
        check(failure, Step::InstallDriver, None, Some(3010), Code::Failed)?;
        let failure = win32_status(ERROR_ACCESS_DENIED, Step::AssignIpv4.at("配置地址失败")).unwrap_err();
        check(failure, Step::AssignIpv4, Some(5), None, Code::Denied)?;
        let failure = anyhow::Error::new(io::Error::from(io::ErrorKind::TimedOut))
            .context(Step::WaitForLink.at("等待超时"));
        check(failure, Step::WaitForLink, None, None, Code::Timeout)?;
        Ok(())
    }

    #[test]
    fn ipv4_deadline_retains_last_system_code() {
        use crate::telemetry::{Attempt, Code, Role, Stage};
        let error = deadline(ERROR_NOT_FOUND).context(Step::BindIpv4.at("等待 IPv4"));
        let response = super::super::worker_error_response(&error);
        let received = super::super::worker_result(&response).unwrap_err();
        let failure = Attempt::new(Role::Host, Stage::Adapter).failure(&received);
        assert_eq!(failure.code, Code::Timeout);
        assert_eq!(failure.os, Some(ERROR_NOT_FOUND as i32));
        assert_eq!(failure.detail.unwrap().step, Step::BindIpv4);
    }

    #[test]
    fn address_uses_network_order_and_luid() {
        let row = address_row(NET_LUID_LH { Value: 12345 }, Ipv4Addr::new(10, 252, 21, 2));
        unsafe {
            assert_eq!(row.InterfaceLuid.Value, 12345);
            assert_eq!(row.Address.Ipv4.sin_family, AF_INET);
            assert_eq!(
                row.Address.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes(),
                [10, 252, 21, 2]
            );
        }
    }

    #[tokio::test]
    async fn cancel_pending_read_then_reuse_event() -> Result<()> {
        use tokio::{io::AsyncWriteExt, net::windows::named_pipe::ServerOptions};
        let name = format!(r"\\.\pipe\BridgeRoom-test-{}", Uuid::new_v4().simple());
        let mut server = ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .create(&name)?;
        let client = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .open(&name)?;
        server.connect().await?;
        let mut read = Event::new()?;
        let stop = Event::new()?;
        let mut bytes = [0; 3];
        // Empty pipe forces ERROR_IO_PENDING. Signalling before the wait also
        // exercises shutdown racing the submission of the read.
        stop.signal();
        let error = read
            .transfer(&client, 0, &mut bytes, Some(&stop))
            .unwrap_err();
        assert!(error.to_string().contains("已取消"));
        server.write_all(b"tap").await?;
        assert_eq!(read.transfer(&client, 0, &mut bytes, None)?, 3);
        assert_eq!(&bytes, b"tap");
        Ok(())
    }

    #[test]
    fn overlapped_events_are_reusable_without_a_tap_driver() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .open(dir.path().join("test.bin"))?;
        let mut write = Event::new()?;
        let mut read = Event::new()?;
        let stop = Event::new()?;
        for n in [3, 42, 99] {
            let mut packet = [n; 64];
            assert_eq!(write.transfer(&file, 1, &mut packet, None)?, 64);
            let mut buffer = [0; 64];
            assert_eq!(read.transfer(&file, 0, &mut buffer, Some(&stop))?, 64);
            assert_eq!(buffer, packet);
        }
        assert!(!stop.stopped(0));
        stop.signal();
        assert!(stop.stopped(0));
        Ok(())
    }
}
