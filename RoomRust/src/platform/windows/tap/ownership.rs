use super::*;
use serde::{Deserialize, Serialize};
use windows_sys::core::w;
use windows_sys::Win32::System::Registry::*;

#[cfg(not(test))]
const KEY: *const u16 = w!(r"SOFTWARE\BridgeRoom\Network");
#[cfg(test)]
const KEY: *const u16 = w!(r"SOFTWARE\BridgeRoom\NetworkTests");
#[cfg(not(test))]
const LOCK: *const u16 = w!(r"Global\BridgeRoom-Network-v1");
#[cfg(test)]
const LOCK: *const u16 = w!(r"Global\BridgeRoom-NetworkTests-v1");
const VALUE: *const u16 = w!("RoomResources");

#[derive(Debug, Serialize, Deserialize)]
struct OwnedAdapter {
    tag: Uuid,
    id: Option<Uuid>,
}
impl OwnedAdapter {
    fn name(&self) -> String {
        format!("BridgeRoom-TAP-{}", self.tag.simple())
    }

    fn find(&self, tools: &TapTools) -> Result<Option<Uuid>> {
        let adapters = run(&tools.utility, &["list"]).context(Step::ListAdapters.at("枚举 TAP 网卡失败"))?;
        match_owned(&adapters, self)
    }
}

fn match_owned(adapters: &str, owned: &OwnedAdapter) -> Result<Option<Uuid>> {
    let name = owned.name();
    for (id, alias) in adapters.lines().filter_map(|line| line.split_once('\t')) {
        let Ok(id) = Uuid::parse_str(id.trim()) else { continue };
        if owned.id == Some(id) || alias.trim() == name {
            ensure!(
                owned.id.is_none_or(|known| known == id) && alias.trim() == name,
                Step::AdapterIdentity.at("专用虚拟网卡标识或名称已变更，系统未修改该网卡。")
            );
            return Ok(Some(id));
        }
    }
    Ok(None)
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Journal {
    adapter: Option<OwnedAdapter>,
    address: Option<Ipv4Addr>,
    rules: Vec<Uuid>,
    // Only this worker can withdraw its own current UDP candidate. The durable
    // rules list remains the sole source for crash recovery.
    #[serde(skip)]
    udp: Option<(u16, Uuid)>,
    #[serde(default)]
    remove_pending: bool,
}

struct RegistryKey(HKEY);
impl Drop for RegistryKey {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

impl Journal {
    pub(crate) fn load() -> Result<Self> {
        let mut data = [0u8; 4096];
        let mut len = data.len() as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE, KEY, VALUE, RRF_RT_REG_BINARY | RRF_SUBKEY_WOW6464KEY,
                std::ptr::null_mut(), data.as_mut_ptr().cast(), &mut len,
            )
        };
        if status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND {
            return Ok(Self::default());
        }
        win32_status(status, "无法读取联机组件记录")?;
        let journal: Self = serde_json::from_slice(&data[..len as usize])
            .context("联机组件记录损坏")?;
        ensure!(journal.rules.len() <= 4, "联机组件的防火墙记录无效");
        if let Some(ip) = journal.address {
            let [a, b, subnet, seat] = ip.octets();
            ensure!(
                journal.adapter.is_some() && (a, b) == (10, 252)
                    && (1..=254).contains(&subnet) && (1..=crate::ROOM_CAPACITY).contains(&seat),
                "联机组件的房间地址记录无效"
            );
        }
        Ok(journal)
    }

    fn save(&self) -> Result<()> {
        let mut raw = std::ptr::null_mut();
        win32_status(unsafe {
            RegCreateKeyExW(
                HKEY_LOCAL_MACHINE, KEY, 0, std::ptr::null(),
                REG_OPTION_NON_VOLATILE, KEY_SET_VALUE | KEY_QUERY_VALUE | KEY_WOW64_64KEY,
                std::ptr::null(), &mut raw, std::ptr::null_mut(),
            )
        }, Step::SaveJournal.at("无法打开联机组件记录"))?;
        let key = RegistryKey(raw);
        let data = serde_json::to_vec(self)?;
        win32_status(unsafe {
            RegSetValueExW(key.0, VALUE, 0, REG_BINARY, data.as_ptr(), data.len() as u32)
        }, Step::SaveJournal.at("无法保存联机组件记录"))?;
        win32_status(unsafe { RegFlushKey(key.0) }, Step::SaveJournal.at("无法持久化联机组件记录"))
    }

    fn pending(&self) -> bool {
        self.remove_pending || self.address.is_some() || !self.rules.is_empty()
            || self.adapter.as_ref().is_some_and(|device| device.id.is_none())
    }

    pub(crate) fn has_components(&self) -> bool {
        self.remove_pending || self.adapter.is_some() || !self.rules.is_empty()
    }

    pub(super) fn activate(&mut self, tools: &TapTools, address: Ipv4Addr) -> Result<Uuid> {
        if let Some(owned) = &self.adapter {
            if let Some(id) = owned.find(tools)? {
                let name = owned.name();
                // Record the lease before the interface or its addresses can change.
                self.address = Some(address);
                self.save()?;
                set_enabled(id, &name, true).context(Step::EnableAdapter.at("启用已有 TAP 网卡失败"))?;
                return Ok(id);
            }
        }

        let owned = OwnedAdapter { tag: Uuid::new_v4(), id: None };
        let name = owned.name();
        self.adapter = Some(owned);
        self.address = Some(address);
        self.save()?;
        run(
            &system_dir()?.join("pnputil.exe"),
            &["/add-driver", tools.driver.to_str().context("驱动路径无效")?],
        ).context(Step::InstallDriver.at("通过 pnputil 安装 TAP 驱动失败"))?;
        let output = run(&tools.utility, &["create", "--name", &name, "--hwid", r"root\tap0901"])
            .context(Step::CreateAdapter.at("通过 tapctl 创建专用网卡失败"))?;
        let id = Uuid::parse_str(output.trim()).context(Step::ParseAdapterId.at("无法识别新建的专用网卡"))?;
        ensure!(!id.is_nil(), Step::ParseAdapterId.at("专用网卡标识无效"));
        self.adapter.as_mut().context("缺少专用网卡记录")?.id = Some(id);
        self.save()?;
        Ok(id)
    }

    pub(crate) fn add_rule(&mut self, ip: Ipv6Addr, port: u16, udp: bool) -> Result<()> {
        ensure!(!udp || self.udp.is_none(), "已有 UDP 规则");
        ensure!(self.rules.len() < 4, "防火墙规则已达到上限");
        let id = Uuid::new_v4();
        self.rules.push(id);
        self.save()?;
        let program = std::env::current_exe()?;
        run(&system_dir()?.join("netsh.exe"), &[
            "advfirewall", "firewall", "add", "rule",
            &format!("name={}", rule_name(id)), "dir=in", "action=allow",
            &format!("program={}", program.display()), &format!("localip={ip}"),
            &format!("localport={port}"), if udp { "protocol=UDP" } else { "protocol=TCP" },
            "enable=yes",
        ]).context(Step::AddFirewallRule.at("添加防火墙规则失败"))?;
        if udp {
            self.udp = Some((port, id));
        }
        Ok(())
    }

    pub(crate) fn release_udp(&mut self, port: u16) -> Result<()> {
        let (actual, id) = self.udp.context("缺少 UDP 临时规则")?;
        ensure!(port == actual && self.rules.contains(&id), "UDP 规则与当前端口不匹配");
        remove_rule(id)?;
        self.udp = None;
        self.rules.retain(|known| *known != id);
        self.save()
    }

    pub(crate) fn cleanup(&mut self, remove: bool) -> Result<()> {
        let remove = remove || self.remove_pending;
        if !self.pending() && !remove {
            return Ok(());
        }
        if !self.has_components() {
            return Ok(());
        }
        if remove && !self.remove_pending {
            self.remove_pending = true;
            self.save()?;
        }
        self.udp = None;
        let mut errors = Vec::new();
        self.rules.retain(|id| match remove_rule(*id) {
            Ok(()) => false,
            Err(error) => {
                errors.push(error.context("移除防火墙规则失败"));
                true
            }
        });
        if remove || self.address.is_some() || self.adapter.as_ref().is_some_and(|a| a.id.is_none()) {
            if let Err(error) = self.cleanup_adapter(remove) {
                errors.push(error);
            }
        }
        if errors.is_empty() {
            self.remove_pending = false;
        }
        self.save()?;
        // Preserve the first error chain for diagnostics even when several actions failed.
        let mut errors = errors.into_iter();
        if let Some(mut first) = errors.next() {
            for other in errors {
                first = first.context(format!("{other:#}"));
            }
            return Err(first);
        }
        Ok(())
    }

    fn cleanup_adapter(&mut self, remove: bool) -> Result<()> {
        let Some(owned) = &self.adapter else { return Ok(()) };
        let tools = TapTools::verify()?;
        let Some(id) = owned.find(&tools)? else {
            self.adapter = None;
            self.address = None;
            return Ok(());
        };
        let name = owned.name();
        let clear_address = self.address.map_or(Ok(()), |ip| remove_address(id, ip));
        // Attempt to disable it even if clearing the active address failed.
        let disable = set_enabled(id, &name, false);
        if remove {
            run(&tools.utility, &["delete", &id.braced().to_string()])
                .context("无法移除联机小屋专用网卡")?;
            self.adapter = None;
        } else {
            disable?;
            clear_address?;
            self.adapter.as_mut().context("缺少专用网卡记录")?.id = Some(id);
        }
        self.address = None;
        Ok(())
    }
}

fn set_enabled(id: Uuid, name: &str, enabled: bool) -> Result<()> {
    let sys = system_dir()?;
    let mode = if enabled { "admin=enabled" } else { "admin=disabled" };
    let netsh_error = match run(
        &sys.join("netsh.exe"),
        &["interface", "set", "interface", &format!("name={name}"), mode],
    ) {
        Ok(_) => return Ok(()),
        Err(error) => error,
    };
    let ps = sys.join(r"WindowsPowerShell\v1.0\powershell.exe");
    let (state, operation) = if enabled {
        ("Up", "Enable-NetAdapter")
    } else {
        ("Down", "Disable-NetAdapter")
    };
    // Netsh operates on the protocol interface. Use the device management provider,
    // which can still reach a TAP device after its IP address has been removed.
    let command = format!(
        "$ErrorActionPreference='Stop'; \
         [Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); \
         Import-Module (Join-Path $PSHOME 'Modules\\NetAdapter\\NetAdapter.psd1'); \
         $nic=Get-NetAdapter -Name '{name}' -IncludeHidden; \
         if (@($nic).Count -ne 1 -or [guid]$nic.InterfaceGuid -ne [guid]'{id}') \
         {{ throw 'Adapter identity changed' }}; \
         if ([string]$nic.AdminStatus -ne '{state}') \
         {{ {operation} -InputObject $nic -Confirm:$false }}"
    );
    run(&ps, &["-NoProfile", "-NonInteractive", "-Command", &command])
        .with_context(|| {
            let action = if enabled { "启用" } else { "禁用" };
            format!("无法{action}专用网卡，netsh 返回：{netsh_error:#}")
        })?;
    Ok(())
}

fn remove_address(id: Uuid, address: Ipv4Addr) -> Result<()> {
    let guid = windows_sys::core::GUID::from_u128(id.as_u128());
    let mut luid = NET_LUID_LH::default();
    let status = unsafe { ConvertInterfaceGuidToLuid(&guid, &mut luid) };
    if matches!(status, ERROR_FILE_NOT_FOUND | ERROR_NOT_FOUND) {
        return Ok(());
    }
    win32_status(status, "无法获取待清理的虚拟网卡")?;
    // The journal is written before activation. A failed setup or disabled
    // adapter may have no address to delete, which is already a clean state.
    let mut row = address_row(luid, address);
    let status = unsafe { GetUnicastIpAddressEntry(&mut row) };
    if matches!(status, ERROR_FILE_NOT_FOUND | ERROR_NOT_FOUND) {
        return Ok(());
    }
    win32_status(status, "无法核对旧房间 IP")?;
    ensure!(row.OnLinkPrefixLength == 24, "房间地址的子网掩码已更改，未删除");
    let status = unsafe { DeleteUnicastIpAddressEntry(&row) };
    if status == ERROR_INVALID_PARAMETER {
        let mut check = address_row(luid, address);
        if unsafe { GetUnicastIpAddressEntry(&mut check) } == ERROR_NOT_FOUND {
            return Ok(());
        }
    }
    if matches!(status, ERROR_FILE_NOT_FOUND | ERROR_NOT_FOUND) {
        return Ok(());
    }
    win32_status(status, "无法清除旧房间 IP")
}

fn rule_name(id: Uuid) -> String {
    format!("BridgeRoom-{}", id.simple())
}

fn remove_rule(id: Uuid) -> Result<()> {
    use ::windows::{core::BSTR, Win32::{
        NetworkManagement::WindowsFirewall::{INetFwPolicy2, NetFwPolicy2},
        System::Com::*,
    }};
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let result = (|| -> Result<()> {
            let policy: INetFwPolicy2 = CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)?;
            policy.Rules()?.Remove(&BSTR::from(rule_name(id)))?;
            Ok(())
        })();
        CoUninitialize();
        result
    }
}

// The elevated worker is polled on the thread that acquired this mutex.
pub(crate) struct SessionLock(OwnedHandle);
impl SessionLock {
    pub(crate) fn acquire() -> Result<Self> {
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, LOCK) };
        if handle.is_null() {
            return Err(io::Error::last_os_error()).context("无法锁定联机组件");
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        match unsafe { WaitForSingleObject(handle.as_raw_handle(), 8_000) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Self(handle)),
            WAIT_TIMEOUT => Err(io::Error::new(io::ErrorKind::TimedOut,
                "联机组件仍在使用或清理中，请关闭其他联机小屋后重试。").into()),
            _ => Err(io::Error::last_os_error()).context("无法锁定联机组件"),
        }
    }
}
impl Drop for SessionLock {
    fn drop(&mut self) {
        unsafe { ReleaseMutex(self.0.as_raw_handle()); }
    }
}

pub(crate) fn needs_recovery() -> Result<bool> {
    if !Journal::load()?.pending() {
        return Ok(false);
    }
    let handle = unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, LOCK) };
    if !handle.is_null() {
        // A live worker still owns this state, or is already cleaning it up.
        drop(unsafe { OwnedHandle::from_raw_handle(handle) });
        return Ok(false);
    }
    match io::Error::last_os_error().raw_os_error() {
        Some(code) if code as u32 == ERROR_FILE_NOT_FOUND => Ok(true),
        Some(code) if code as u32 == ERROR_ACCESS_DENIED => Ok(false),
        _ => Err(io::Error::last_os_error()).context("无法检查联机组件状态"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_recorded_adapter_can_be_recovered() -> Result<()> {
        let mut owned = OwnedAdapter { tag: Uuid::new_v4(), id: None };
        let actual = Uuid::new_v4();
        let other = Uuid::new_v4();
        let list = format!("{other}\tThird-party VPN\n{}\t{}\n", actual.braced(), owned.name());
        assert_eq!(match_owned(&list, &owned)?, Some(actual));
        owned.id = Some(actual);
        assert_eq!(match_owned(&list, &owned)?, Some(actual));
        assert!(match_owned(&format!("{other}\t{}\n", owned.name()), &owned).is_err());
        assert!(match_owned(&format!("{actual}\tRenamed\n"), &owned).is_err());
        assert_eq!(match_owned(&format!("{other}\tOther\n"), &owned)?, None);
        Ok(())
    }
}

#[cfg(test)]
mod real_windows_tests {
    use super::*;
    use std::time::Instant;

    const TEST_IPV6: Ipv6Addr = Ipv6Addr::new(0x2001, 0xdb8, 0x4021, 0, 0, 0, 0, 1);

    fn add_test_rule(journal: &mut Journal, port: u16) -> Result<()> {
        ensure!(
            if_addrs::get_if_addrs()?.into_iter().all(|iface| iface.ip() != TEST_IPV6),
            "防火墙测试地址已在本机使用"
        );
        journal.add_rule(TEST_IPV6, port, false)
    }

    fn get_rule(id: Uuid) -> Result<bool> {
        use ::windows::{core::BSTR, Win32::{
            NetworkManagement::WindowsFirewall::{INetFwPolicy2, NetFwPolicy2},
            System::Com::*,
        }};
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let result = (|| -> Result<bool> {
                let policy: INetFwPolicy2 = CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)?;
                match policy.Rules()?.Item(&BSTR::from(rule_name(id))) {
                    Ok(_) => Ok(true),
                    Err(e) if matches!(e.code().0 as u32, 0x80070002 | 0x80070490) => Ok(false),
                    Err(e) => Err(e.into()),
                }
            })();
            CoUninitialize();
            result
        }
    }

    fn verify_disabled(name: &str) -> Result<()> {
        let ps = system_dir()?.join(r"WindowsPowerShell\v1.0\powershell.exe");
        let query = format!(
            "$ErrorActionPreference='Stop'; (Get-NetAdapter -IncludeHidden -Name '{}').AdminStatus.ToString()",
            name
        );
        let status = run(&ps, &["-NoProfile", "-NonInteractive", "-Command", &query])?;
        ensure!(matches!(status.as_str(), "Down" | "2"), "Windows 未确认专用网卡已禁用（{status}）");
        Ok(())
    }

    #[test]
    #[ignore = "spawned by the elevated interruption test"]
    fn windows_leave_active_until_killed() -> Result<()> {
        let marker = std::env::var_os("BRIDGE_ROOM_TAP_TEST_MARKER")
            .context("只能由管理员中断测试启动")?;
        let subnet: u8 = std::env::var("BRIDGE_ROOM_TAP_TEST_SUBNET")?.parse()?;
        let _lock = SessionLock::acquire()?;
        let mut journal = Journal::load()?;
        let (tx, _rx) = mpsc::channel(8);
        let _tap = super::super::Tap::new(&mut journal, subnet, 4, tx)?;
        add_test_rule(&mut journal, 46204)?;
        std::fs::write(marker, journal.rules.last().context("缺少规则记录")?.to_string())?;
        std::thread::sleep(Duration::from_secs(100));
        anyhow::bail!("中断测试没有按期终止子进程")
    }

    fn simulate_interruption(subnet: u8) -> Result<Uuid> {
        let scratch = tempfile::tempdir()?;
        let marker = scratch.path().join("rule");
        let mut child = Command::new(std::env::current_exe()?)
            .args(["--ignored", "--exact", "platform::windows::tap::ownership::real_windows_tests::windows_leave_active_until_killed", "--nocapture"])
            .env("BRIDGE_ROOM_TAP_TEST_MARKER", &marker)
            .env("BRIDGE_ROOM_TAP_TEST_SUBNET", subnet.to_string())
            .creation_flags(0x08000000)
            .spawn()?;
        let elapsed = Instant::now();
        let result = (|| -> Result<Uuid> {
            loop {
                if let Ok(value) = std::fs::read_to_string(&marker) {
                    if let Ok(id) = Uuid::parse_str(value.trim()) {
                        return Ok(id);
                    }
                }
                ensure!(child.try_wait()?.is_none(), "中断测试子进程提前退出");
                ensure!(elapsed.elapsed() < Duration::from_secs(45), "等待中断测试就绪超时");
                thread::sleep(Duration::from_millis(100));
            }
        })();
        let _ = child.kill();
        child.wait()?;
        result
    }

    #[test]
    #[ignore = "requires administrator rights and uses the isolated NetworkTests journal"]
    fn windows_reuses_disables_recovers_and_removes() -> Result<()> {
        let lock = SessionLock::acquire()?;
        let mut journal = Journal::load()?;
        journal.cleanup(true)?;
        let tools = TapTools::verify()?;
        let sub = (180..=254).find(|n| {
            let prefix = Ipv4Addr::new(10, 252, *n, 0);
            if_addrs::get_if_addrs().is_ok_and(|list| list.into_iter().all(|iface| {
                if let if_addrs::IfAddr::V4(v4) = iface.addr {
                    let mask = u32::from(v4.netmask) & 0xffffff00;
                    mask == 0 || (u32::from(prefix) ^ u32::from(v4.ip)) & mask != 0
                } else { true }
            }))
        }).context("没有可用于测试的独立网段")?;
        let check = (|| -> Result<(Uuid, String)> {
            let mut known = None;
            for i in 1..=3 {
                let (tx, _rx) = mpsc::channel(8);
                let started = Instant::now();
                let tap = super::super::Tap::new(&mut journal, sub, i, tx)?;
                let id = journal.adapter.as_ref().and_then(|owned| owned.id).context("缺少网卡记录")?;
                ensure!(*known.get_or_insert(id) == id, "第二次未复用原网卡");
                eprintln!("cycle {i} ready: {} ms; adapter {id}", started.elapsed().as_millis());
                add_test_rule(&mut journal, 46199 + u16::from(i))?;
                let rule = *journal.rules.last().context("缺少规则记录")?;
                ensure!(get_rule(rule)?, "测试规则未创建");
                drop(tap);
                journal.cleanup(false)?;
                ensure!(!Journal::load()?.pending(), "退房后保留了清理记录");
                ensure!(!get_rule(rule)?, "退房后防火墙规则仍在");
                let owned = journal.adapter.as_ref().context("退房后网卡未保留")?;
                ensure!(owned.find(&tools)? == Some(id), "退房后网卡身份发生变化");
                verify_disabled(&owned.name())?;
                ensure!(if_addrs::get_if_addrs()?.into_iter()
                    .all(|iface| iface.ip() != Ipv4Addr::new(10, 252, sub, i)), "退房后仍保留房间 IP");
            }
            let owned = journal.adapter.as_ref().context("缺少复用网卡记录")?;
            Ok((known.context("没有完成复用测试")?, owned.name()))
        })();
        let (id, name) = match check {
            Ok(result) => result,
            Err(error) => {
                let _ = journal.cleanup(true);
                return Err(error);
            }
        };
        drop(lock);
        let interruption = simulate_interruption(sub);
        let recovery_needed = needs_recovery();
        let _lock = SessionLock::acquire()?;
        let mut journal = Journal::load()?;
        let recovery = (|| -> Result<()> {
            let rule = interruption?;
            ensure!(recovery_needed?, "强制结束工作进程后未发现待清理状态");
            journal.cleanup(false)?;
            ensure!(!Journal::load()?.pending(), "恢复后仍有待清理记录");
            ensure!(!get_rule(rule)?, "恢复后防火墙规则仍在");
            ensure!(journal.adapter.as_ref().and_then(|a| a.id) == Some(id), "恢复改变了网卡身份");
            verify_disabled(&name)?;
            ensure!(if_addrs::get_if_addrs()?.into_iter()
                .all(|iface| iface.ip() != Ipv4Addr::new(10, 252, sub, 4)), "恢复后旧房间 IP 仍在");
            Ok(())
        })();
        let removed = journal.cleanup(true);
        recovery?;
        removed?;
        journal.cleanup(true)?;
        ensure!(!Journal::load()?.has_components(), "卸载后仍有组件记录");
        let list = run(&tools.utility, &["list"])?;
        ensure!(!list.to_lowercase().contains(&id.to_string()), "测试网卡未删除");
        Ok(())
    }
}
