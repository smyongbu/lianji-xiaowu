# 联机小屋 Windows 开发版

本目录是 Rust + Tauri 2 版本。Windows 需要 WebView2 Runtime 和支持 IPv6 的网络。

## 启动与验证

双击 `启动开发版.cmd` 会用 Cargo 编译当前源码并启动桌面窗口。使用已安装的 Windows Rust 工具链和 C++ 构建工具，或用 `BRIDGEROOM_TOOLROOT` 指定包含 cargo、rustup 和 mingw64 的独立开发目录。若系统找不到 cargo，启动脚本也会从当前用户的 `%LOCALAPPDATA%\BridgeRoom\rust-dev-tools.txt` 读取独立目录。整个项目可以直接在共享目录下编译，编译缓存存放在本机。脚本不会安装工具或变更系统脚本策略。

桌面快捷方式与上一级的「启动新版联机」调用 `Dev.ps1`。脚本会把开发版同步到固定的 `%LOCALAPPDATA%\BridgeRoom\dev-desktop\BridgeRoom.exe`，保留运行文件，避免每次启动都改变 Windows 防火墙识别的程序路径。编译缓存和运行目录分开存放。重复启动会唤醒已有窗口，修改源码后请关闭旧窗口再启动。

在 RoomRust 下用 PowerShell 运行以下命令。

| 命令 | 作用 |
| --- | --- |
| `.\启动开发版.cmd build` | 只编译 Windows 开发版 |
| `.\启动开发版.cmd test` | 运行 Rust 测试，使用回环网络和临时文件，无需创建虚拟网卡 |
| `.\启动开发版.cmd lan` | 运行 Rust 库测试，并检查 IPv6 回环下的游戏搜房、加入与双向操作 |
| `.\启动开发版.cmd preview` | 启动本机服务，访问 [场景预览](http://127.0.0.1:17900/#demo) |
| `node tests/ui.mjs` | 预览服务运行时，用 Node.js 22+ 和无头 Edge 检查两种主题、弹窗、房间页面和窄窗口 |
| `node tests/voice-worklet.test.mjs` | 对音频处理器输入测试信号，不使用麦克风 |

本地工作副本也可以用 `Dev.ps1 -Task UI` 同时启动预览服务和界面测试。共享目录若要求 PowerShell 签名，直接用上面的 CMD 入口。测试不需要修改系统执行策略。房间互通的自动化测试使用 IPv6 回环地址，替代真实网卡。不能据此认定公网、防火墙、实体麦克风和游戏发现已经通过实机验收。

## Windows 便携版

便携版使用 x64 MSVC 目标并静态链接 WebView2 加载器。用以下入口编译并验收。

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\Dev.ps1 -Task Release
```

脚本以隐藏窗口启动刚编译的 EXE，检查系统标题栏已关闭，且应用标题、主题开关和三个窗口按钮都在同一行。必须看到 `PASS WINDOW_CHROME` 和 `PASS PORTABLE_WEBVIEW_LOADER` 才能继续交付。后者要求启动 WebView2 后进程未加载 `WebView2Loader.dll`，且 EXE 同目录无此文件。在回归检查失败或页面未就绪时，脚本以非零状态退出。

从本次构建目录只取脚本输出的 `BridgeRoom.exe` 和同次生成的 `tap` 文件夹，放入新的便携版目录。EXE 可重命名为 `联机小屋.exe`。MSVC 便携版的加载器已静态链接，EXE 同目录须无 `WebView2Loader.dll`，脚本发现该文件时会停止。构建缓存有残留时，可以用 `-BuildDirectory` 指定干净的缓存目录。运行仍需要系统安装 WebView2 Runtime。昵称、主题和文件接收设置沿用 `%LOCALAPPDATA%\BridgeRoom` 下的数据。

## 游戏联机回归

首要目标是让异地的老游戏通过虚拟 IPv4 局域网自动搜房、加入并双向操作。通过 lan 命令检查局域网联机流程。详见[双机游戏验收](../README.md#双机游戏验收)。

## Windows 实机验收

1. 准备两台有公网 IPv6 的 Windows 电脑，分别启动新版。创建房间时检查系统授权提示，只允许联机小屋的网卡辅助进程提权。房主把地址发给成员，在两个窗口核对六位数字后允许加入。
2. 进入同一个支持局域网的游戏，验证发现、进房和实际操作。互发文字，加入语音后轮流开麦。房主分别关闭全员权限和单个成员权限，确认即时生效。
3. 有第三台设备时，让两名成员直传大文件，传输中退出后重进。改为房主转发并在原任务点击继续传输，重新选择同一个文件。检查续传位置和路径提示，最后分别执行 `Get-FileHash -Algorithm SHA256 -LiteralPath 文件路径` 比较两端哈希。
4. 退出房间后核对房间 IP 和临时防火墙规则已移除，联机小屋专用 TAP 网卡保留并禁用。公网测试用支持 IPv6 的手机移动数据扫码并确认，局域网访问不能通过验证。

## 防火墙验证

在本机连续开房、退房，再退出程序重新开房。Windows 可能仍要求管理员授权来管理网卡和临时规则。防火墙的「允许访问」提示和管理员授权是两种不同的窗口。验证时保持系统防火墙和通知开启。

房间和文件直连先占用实际 TCP 端口，添加限程序、IPv6 地址和端口的入站规则，成功后才开始监听。Windows 上的 UDP 直连先加规则再绑定，遇到端口冲突时撤销原规则再尝试其他端口。公网检测仅检查 UDP 能否绑定，检查完立即释放 UDP 规则。结束房间后可核对原程序路径下的临时规则是否都已撤销，确认没有新增由 Windows 弹窗生成的整程序规则。

## 清理联机组件

第一次联机时创建专用 TAP 网卡。之后每次开房或进房会启用同一块网卡。退房或结束程序时清除本次地址与防火墙规则，并禁用网卡。异常退出后，再次打开程序时会检查未完成的清理，Windows 可能要求管理员授权。

彻底停用时，在首页底栏点击「清理联机组件」。它只移除本程序登记的专用网卡和规则，保留系统 TAP 驱动。旧版曾经残留且没有所有权记录的设备，需要先确认归属再在设备管理器处理。

## 代码分工

- `src/main.rs` 负责 Tauri 窗口。界面、系统字体样式、背景、头像和音频处理来自 `www`，资源编入开发程序。窗口仅允许本机界面来源，`src/http.rs` 在回环地址校验会话令牌和来源，兼容现有的 HTTP 和 WebSocket 接口。
- `src/controller.rs` 协调单房间生命周期，`src/room` 负责 TLS、核对码、房主审批、权限和聊天语音。`src/network` 负责虚拟以太网帧、UDP 直连、路径探测和转发。房间入口为 TCP 41891，游戏直连为 UDP 41891，文件直连另选临时端口。
- `src/files` 和 `src/direct.rs` 处理文件发送、接收、权限、校验、续传和传输路径。`src/phone.rs` 负责公网测试二维码、时限和手机确认。
- `src/platform/windows` 和 `src/platform/windows.rs` 负责驱动校验、网卡配置和临时防火墙规则。普通桌面进程负责界面和保存文件，辅助进程通过限本机的命名管道交换网卡帧和网络请求。`tap` 包含原版驱动、来源及许可文件，请一并保留。
- `--dev` 运行在 17899，使用单独的 RustDev WebView2 配置。未加开发参数时使用 17891 端口和 WebView2 配置目录，请勿同时运行两个占用该端口的实例。启动失败可查看 `%LOCALAPPDATA%\BridgeRoom\last-error-rust.txt`，以文件时间判断是否对应本次启动。

## Android 接口

`src/lib.rs` 提供共享核心，桌面窗口和 Windows 网卡辅助进程各自独立。移动端可为 `src/platform.rs` 的 `Platform` 和 `NetworkLease` 提供实现，在初始化时注册平台服务，复用房间、文件、聊天协议和控制接口。

- 在 Android 上通过 [VpnService](https://developer.android.com/develop/connectivity/vpn) 请求用户授权并维持前台服务。实现 `preferred_ipv6` 选择实际网络，在 `protect_socket` 中调用系统保护接口。房间 TCP、文件直连 TCP 与游戏 UDP 在连接或绑定前已有对应调用位置。
- `open_ethernet` 返回带 MAC 和收发队列的 `network::Device`。Windows TAP 传递以太网帧，Android VPN 提供 IP 包。移动端尚需适配帧封装、地址解析和广播发现，并在设备上验证游戏兼容性。
- `storage` 和 `open_folder` 负责平台文件管理，Android 还需实现用户授权的导入导出、麦克风授权、音频焦点与后台生命周期。移动端外壳可以使用 [Tauri 2 移动插件](https://v2.tauri.app/develop/plugins/) 对接 Kotlin。当前目录没有 Android 应用包。
