use std::{
    ffi::c_void,
    ptr::{null, null_mut},
};
use windows_sys::{core::w, Win32::Networking::WinHttp::*};

struct Handle(*mut c_void);
impl Handle {
    fn new(raw: *mut c_void) -> Option<Self> {
        if raw.is_null() {
            None
        } else {
            Some(Self(raw))
        }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            WinHttpCloseHandle(self.0);
        }
    }
}

pub(super) fn post(body: &[u8]) -> Option<u32> {
    let (host, port, flags) = if cfg!(debug_assertions) {
        let port = 18789;
        // An isolated local Worker can choose an unused port for integration tests.
        #[cfg(test)]
        let port = std::env::var("BRIDGEROOM_TEST_USAGE_PORT").ok()
            .and_then(|value| value.parse::<u16>().ok()).unwrap_or(port);
        (w!("127.0.0.1"), port, 0)
    } else {
        (w!("215656.xyz"), 443, WINHTTP_FLAG_SECURE)
    };
    let len = u32::try_from(body.len()).ok()?;
    // Synchronous WinHTTP keeps the buffers alive through ReceiveResponse.
    // Handles are dropped in reverse order and redirects are disabled.
    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("BridgeRoom"),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            null(),
            null(),
            0,
        ))?;
        if WinHttpSetTimeouts(session.0, 2500, 2500, 2500, 2500) == 0 {
            return None;
        }
        // Keep the HTTPS hostname and certificate checks. On dual-stack hosts
        // WinHTTP can fall back quickly to A records when the IPv6 route is broken.
        let enabled = 1u32;
        WinHttpSetOption(
            session.0,
            WINHTTP_OPTION_IPV6_FAST_FALLBACK,
            (&enabled as *const u32).cast(),
            4,
        );
        let connection = Handle::new(WinHttpConnect(session.0, host, port, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            w!("POST"),
            w!("/api/telemetry"),
            null(),
            null(),
            null(),
            flags,
        ))?;
        let policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
        if WinHttpSetOption(
            request.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            (&policy as *const u32).cast(),
            4,
        ) == 0
            || WinHttpSendRequest(
                request.0,
                w!("Content-Type: application/json\r\n"),
                u32::MAX,
                body.as_ptr().cast(),
                len,
                len,
                0,
            ) == 0
            || WinHttpReceiveResponse(request.0, null_mut()) == 0
        {
            return None;
        }
        let mut status = 0u32;
        let mut size = 4;
        let ok = WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&mut status as *mut u32).cast(),
            &mut size,
            null_mut(),
        );
        (ok != 0).then_some(status)
    }
}
