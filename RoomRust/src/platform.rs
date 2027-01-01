use crate::network::Device;
use anyhow::{ensure, Context, Result};
use std::{future::Future, pin::Pin};
use std::{
    net::{IpAddr, Ipv6Addr},
    path::Path,
    sync::{Arc, OnceLock},
};

#[cfg(windows)]
pub mod windows;

/// One lease per room or mobile test. Dropping a lease releases OS resources.
/// Android implementations own the foreground VpnService while this lease is held.
pub type PlatformFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;
pub trait NetworkLease: Send + Sync {
    /// Android's VpnService.protect() must run before connecting the transport.
    /// Borrow the socket only for the call. Rust retains ownership.
    #[cfg(target_os = "android")]
    fn protect_socket(&self, socket: std::os::fd::BorrowedFd<'_>) -> Result<()>;
    fn open_ethernet(&self, subnet: u8, seat: u8) -> PlatformFuture<'_, Device>;
    #[cfg(windows)]
    fn release_udp(&self, port: u16) -> PlatformFuture<'_, ()>;
    fn allow(&self, local: Ipv6Addr, port: u16, udp: bool) -> PlatformFuture<'_, ()>;
}
pub trait Platform: Send + Sync {
    /// Mobile implementations can choose a physical network, excluding their own VPN.
    fn preferred_ipv6(&self) -> Option<Ipv6Addr> {
        system_preferred()
    }
    fn acquire(&self, local: Ipv6Addr) -> PlatformFuture<'_, Arc<dyn NetworkLease>>;
    fn open_folder(&self, path: &Path) -> Result<()>;
    fn storage(&self) -> Result<crate::files::FileTransfers>;
}
pub static PLATFORM: OnceLock<Arc<dyn Platform>> = OnceLock::new();
pub fn host() -> Result<&'static dyn Platform> {
    PLATFORM
        .get()
        .map(|p| p.as_ref())
        .context("系统网络服务未初始化")
}

static ACTIVE: parking_lot::Mutex<Option<std::sync::Weak<dyn NetworkLease>>> =
    parking_lot::Mutex::new(None);

pub async fn acquire(local: Ipv6Addr) -> Result<Arc<dyn NetworkLease>> {
    let lease = host()?.acquire(local).await?;
    *ACTIVE.lock() = Some(Arc::downgrade(&lease));
    Ok(lease)
}
pub(crate) fn active() -> Result<Arc<dyn NetworkLease>> {
    ACTIVE
        .lock()
        .as_ref()
        .and_then(|x| x.upgrade())
        .context("房间已结束")
}
pub async fn open_device(subnet: u8, seat: u8) -> Result<Device> {
    ensure!((1..=crate::ROOM_CAPACITY).contains(&seat), "房间地址无效");
    active()?.open_ethernet(subnet, seat).await
}
pub async fn allow_port(local: Ipv6Addr, port: u16, udp: bool) -> Result<()> {
    active()?.allow(local, port, udp).await
}
pub fn public(ip: Ipv6Addr) -> bool {
    let x = ip.segments();
    x[0] & 0xe000 == 0x2000
        && !(x[0] == 0x2001 && matches!(x[1], 0 | 0xdb8))
        && !(x[0] == 0x3fff && x[1] & 0xf000 == 0)
}
pub async fn connect(endpoint: std::net::SocketAddrV6) -> Result<tokio::net::TcpStream> {
    let socket = tokio::net::TcpSocket::new_v6()?;
    #[cfg(target_os = "android")]
    {
        use std::os::fd::AsFd;
        active()?.protect_socket(socket.as_fd())?;
    }
    Ok(socket.connect(endpoint.into()).await?)
}

#[cfg(target_os = "android")]
pub fn protect_udp(socket: &socket2::Socket) -> Result<()> {
    use std::os::fd::AsFd;
    active()?.protect_socket(socket.as_fd())
}

pub fn preferred() -> Option<Ipv6Addr> {
    match PLATFORM.get() {
        Some(host) => host.preferred_ipv6(),
        None => system_preferred(),
    }
}

fn system_preferred() -> Option<Ipv6Addr> {
    // UDP connect asks the routing table for a source address without sending data.
    let route = std::net::UdpSocket::bind("[::]:0").ok().and_then(|socket| {
        socket.connect("[2606:4700:4700::1111]:53").ok()?;
        Some(socket.local_addr().ok()?.ip())
    });
    let mut addresses: Vec<_> = if_addrs::get_if_addrs()
        .ok()?
        .into_iter()
        .filter(|iface| iface.is_oper_up())
        .filter_map(|iface| match iface.ip() {
            IpAddr::V6(ip) if public(ip) => Some(ip),
            _ => None,
        })
        .collect();
    addresses.sort_by_key(|ip| (Some(IpAddr::V6(*ip)) != route, *ip));
    addresses.first().copied()
}
pub fn external(remote: Ipv6Addr) -> bool {
    public(remote)
        && if_addrs::get_if_addrs().is_ok_and(|interfaces| {
            interfaces.iter().all(|i| match &i.addr {
                if_addrs::IfAddr::V6(a) => {
                    let prefix = u128::from(a.netmask).leading_ones();
                    let bits = if prefix == 0 { 64 } else { prefix.min(64) };
                    (u128::from(a.ip) ^ u128::from(remote)) >> (128 - bits) != 0
                }
                _ => true,
            })
        })
}
