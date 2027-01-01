#![windows_subsystem = "windows"]
use anyhow::{Context, Result};
use bridge_room::{
    controller::Controller,
    http::{self, WindowAction},
    platform,
};
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tauri::{Manager, Theme, WebviewUrl, WebviewWindowBuilder};

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let check_chrome = args.iter().any(|arg| arg == "--check-window-chrome");
    let error = match run(&args, check_chrome) {
        Ok(0) => return,
        Ok(code) => std::process::exit(code),
        Err(error) => error,
    };
    let message = format!("{error:#}");
    if check_chrome {
        eprintln!("{message}");
        std::process::exit(3);
    }
    eprintln!("{message}");
    if let Some(dir) = dirs::data_local_dir().map(|p| p.join("BridgeRoom")) {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("last-error-rust.txt"), &message);
    }
    #[cfg(windows)]
    if !args.iter().any(|s| matches!(s.as_str(), "--adapter" | "--no-browser")) {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        let msg: Vec<u16> = message.encode_utf16().chain([0]).collect();
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                msg.as_ptr(),
                windows_sys::core::w!("联机小屋"),
                MB_OK | MB_ICONERROR,
            );
        }
    }
    std::process::exit(1);
}
fn open_help_link(url: &tauri::Url) {
    use std::ptr::null;
    use windows_sys::{
        core::w,
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    };

    if !matches!(
        url.as_str(),
        "https://www.bilibili.com/video/BV1MsUyzyEJS/"
            | "https://www.bilibili.com/video/BV1apeGzREHQ/"
            | "https://www.miit.gov.cn/jgsj/txs/wjfb/art/2020/art_ed97eb9802da4f168acb823227663f1b.html"
            | "https://www.cac.gov.cn/2021-06/28/c_1626464503226700.htm"
            | "https://qm.qq.com/q/Q9hFYo4u8S"
    ) {
        return;
    }

    let address: Vec<u16> = url.as_str().encode_utf16().chain([0]).collect();
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            w!("open"),
            address.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize <= 32 {
        eprintln!("无法打开联机帮助链接，Windows 返回 {}", result as isize);
    }
}

// An auto-reset event both elects the GUI owner and queues activation during startup.
// Windows drops the name when the last handle closes, even after a crash.
#[cfg(windows)]
fn claim_window() -> Result<Option<std::os::windows::io::OwnedHandle>> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{GetLastError, ERROR_ALREADY_EXISTS},
        System::Threading::{CreateEventW, SetEvent},
    };
    unsafe {
        let raw = CreateEventW(
            std::ptr::null(),
            0,
            0,
            windows_sys::core::w!("Local\\BridgeRoom-Window-v1"),
        );
        if raw.is_null() {
            return Err(std::io::Error::last_os_error()).context("无法创建窗口信号");
        }
        let existing = GetLastError() == ERROR_ALREADY_EXISTS;
        let event = OwnedHandle::from_raw_handle(raw);
        if existing {
            if SetEvent(raw) == 0 {
                return Err(std::io::Error::last_os_error()).context("无法唤醒已有窗口");
            }
            return Ok(None);
        }
        Ok(Some(event))
    }
}

#[cfg(windows)]
fn listen_for_activation(
    event: std::os::windows::io::OwnedHandle,
    window: tauri::WebviewWindow,
) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{
        Foundation::WAIT_OBJECT_0,
        System::Threading::{WaitForSingleObject, INFINITE},
    };
    std::thread::Builder::new()
        .name("window-activation".into())
        .spawn(move || {
            while unsafe { WaitForSingleObject(event.as_raw_handle(), INFINITE) } == WAIT_OBJECT_0 {
                if window.is_minimized().unwrap_or(false) {
                    let _ = window.unminimize();
                }
                let _ = window.show();
                let _ = window.set_focus();
            }
        })?;
    Ok(())
}

fn handle_window_action(window: &tauri::WebviewWindow, action: WindowAction) -> Result<Value> {
    match action {
        WindowAction::SetTheme { dark, .. } => {
            let _ = window.set_theme(Some(if dark { Theme::Dark } else { Theme::Light }));
        }
        WindowAction::MinimizeWindow => window.minimize()?,
        WindowAction::ToggleWindowMaximized => {
            let maximized = !window.is_maximized()?;
            if maximized {
                window.maximize()?;
            } else {
                window.unmaximize()?;
            }
            return Ok(json!({ "maximized": maximized }));
        }
        WindowAction::WindowMaximized => {
            return Ok(json!({ "maximized": window.is_maximized()? }));
        }
        WindowAction::DragWindow => window.start_dragging()?,
        WindowAction::CloseWindow => window.close()?,
    }
    Ok(json!({}))
}

fn run(args: &[String], check_chrome: bool) -> Result<i32> {
    let headless = args.iter().any(|s| s == "--no-browser");
    anyhow::ensure!(!check_chrome || args.len() == 1, "标题栏检查必须单独运行");
    let check_profile = check_chrome.then(tempfile::tempdir).transpose()?;
    #[cfg(windows)]
    let activation = if headless || check_chrome || args.first().is_some_and(|s| s == "--adapter") {
        None
    } else {
        match claim_window()? {
            Some(event) => Some(event),
            None => return Ok(0),
        }
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    #[cfg(windows)]
    if args.first().is_some_and(|s| s == "--adapter") {
        anyhow::ensure!(args.len() == 3, "网卡启动参数无效");
        rt.block_on(platform::windows::worker(
            args[1].parse()?,
            args[2].parse()?,
        ))?;
        return Ok(0);
    }
    #[cfg(windows)]
    platform::PLATFORM
        .set(Arc::new(platform::windows::Windows))
        .ok()
        .context("系统接口已初始化")?;
    let development = cfg!(debug_assertions) && args.iter().any(|s| s == "--dev");
    let port = if check_chrome {
        0
    } else if development {
        if headless {
            17900
        } else {
            17899
        }
    } else {
        17891
    };
    let listener = rt
        .block_on(async {
            let bind = |port| {
                tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))
            };
            match bind(port).await {
                Err(error) if development && error.kind() == std::io::ErrorKind::AddrInUse => {
                    bind(0).await
                }
                result => result,
            }
        })
        .context("无法启动联机小屋本地服务")?;
    let port = listener.local_addr()?.port();
    let controller = Controller::default();
    if headless {
        if development && args.iter().any(|s| s == "--local-usage") {
            controller.metrics().start();
        }
        rt.block_on(http::serve(listener, controller, |action| match action {
            WindowAction::SetTheme { .. } => Ok(json!({})),
            _ => anyhow::bail!("浏览器预览没有桌面窗口。"),
        }))?;
        return Ok(0);
    }
    if !check_chrome {
        controller.metrics().start();
    }
    let service = controller.clone();
    let startup = controller.clone();
    let handle = rt.handle().clone();
    let check_directory = check_profile.as_ref().map(|dir| dir.path().to_owned());
    let app = tauri::Builder::default()
        .setup(move |app| {
            let app_handle = app.handle().clone();
            let shown = Arc::new(AtomicBool::new(false));
            let first_show = shown.clone();
            handle.spawn(http::serve(listener, service, move |action| {
                let window = app_handle.get_webview_window("main").context("桌面窗口未就绪")?;
                if let WindowAction::SetTheme { ready: true, titlebar_visible, .. } = &action {
                    if !first_show.swap(true, Ordering::Relaxed) {
                        if check_chrome {
                            // Smoke-test the real artifact with its WebView hidden from the desktop.
                            #[cfg(all(windows, target_env = "msvc"))]
                            {
                                use windows_sys::{core::w, Win32::System::LibraryLoader::GetModuleHandleW};

                                if !unsafe { GetModuleHandleW(w!("WebView2Loader.dll")) }.is_null() {
                                    app_handle.exit(4);
                                    return Ok(json!({}));
                                }
                            }
                            let pass = window.is_decorated().is_ok_and(|decorated| !decorated)
                                && *titlebar_visible;
                            app_handle.exit(if pass { 0 } else { 1 });
                            return Ok(json!({}));
                        }
                        let result = handle_window_action(&window, action)?;
                        window.show()?;
                        return Ok(result);
                    }
                }
                handle_window_action(&window, action)
            }));
            let url = tauri::Url::parse(&format!("http://127.0.0.1:{port}/"))?;
            let origin = url.origin();
            let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
                .disable_drag_drop_handler()
                .title(concat!("联机小屋 v", env!("CARGO_PKG_VERSION")))
                .decorations(false)
                .visible(false)
                .inner_size(924., 610.)
                .min_inner_size(350., 400.)
                .on_navigation(move |url| url.origin() == origin)
                .on_new_window(|url, _| {
                    open_help_link(&url);
                    tauri::webview::NewWindowResponse::Deny
                })
                .center();
            if let Some(dir) = check_directory {
                builder = builder.data_directory(dir).focused(false);
            } else if let Some(dir) = dirs::data_local_dir() {
                builder = builder.data_directory(dir.join("BridgeRoom").join(if port == 17891 {
                    "WebView2"
                } else {
                    "RustDev"
                }));
            }
            let window = builder.build()?;
            #[cfg(windows)]
            if let Some(event) = activation {
                listen_for_activation(event, window.clone())?;
            }
            if check_chrome {
                let check_app = app.handle().clone();
                handle.spawn(async move {
                    tokio::time::sleep(Duration::from_secs(20)).await;
                    check_app.exit(2);
                });
                return Ok(());
            }
            // The controller spawns the elevated recovery only if a previous lease was left dirty.
            let startup = startup.clone();
            handle.spawn(async move { startup.recover_network_on_start() });
            // Keep startup errors reachable if the page cannot signal that it is ready.
            handle.spawn(async move {
                tokio::time::sleep(Duration::from_secs(6)).await;
                if !shown.swap(true, Ordering::Relaxed) {
                    let _ = window.show();
                }
            });
            Ok(())
        })
        .build(tauri::generate_context!())?;
    if check_chrome {
        return Ok(app.run_return(|_, _| {}));
    }
    app.run(move |_, event| {
        if matches!(
            event,
            tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit
        ) {
            controller.stop();
            if matches!(event, tauri::RunEvent::Exit) {
                controller.metrics().finish();
            }
        }
    });
    Ok(0)
}
