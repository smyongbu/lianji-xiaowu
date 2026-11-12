# 局域网连接 0.2.0

双击「启动局域网连接.cmd」。原生 Windows WPF 界面，源码运行，无需另外安装框架。

## 已接入
- 表单填写、保存配置、下次启动自动读回。
- WG 网卡刷新、对方 WG IPv4、本机虚拟 IPv4/CIDR、TAP 名称、网络编号、端口、引擎路径。
- 地址和参数校验；阻止虚拟网段与 WG 或实体网络重叠；阻止将其他类型网卡当作 TAP 使用。
- 管理员窗口重启；真实引擎 --check；异步启动与监视；断开和窗口关闭时只停止本窗口拥有的进程。
- 控制台输出有界捕获（每路 64 KiB），避免堵塞和无限内存增长。正常与错误日志分开、按操作编号关联、限制体积。
- 不把进程运行中显示为对端连接成功。

## 使用
1. 双方先安装并连接原版 WireGuard，确认能访问彼此的 WG IPv4。
2. 双方安装 TAP-Windows6 驱动，创建并将独立虚拟网卡命名为 WGBridge-TAP。不能用 WG 网卡或实体网卡冒充。当前界面不会静默安装驱动。
3. 各自选自己的 WG 网卡，填写另一台电脑的 WG IPv4。
4. 为独立虚拟网卡填同网段的不同地址，例如甲 10.252.77.1/24，乙 10.252.77.2/24。这个网段不能与双方现有网络重叠。
5. 双方使用同一个网络编号与传输端口（默认 4096、4789）。无需把该端口开放到公网，它在 WG 内传输；系统防火墙仍可能影响通信。
6. 保存配置，点击「以管理员重新打开」并在 Windows 权限提示中确认。
7. 点击检查；实际连接前勾选允许配置指定 TAP 网卡，然后点连接。
8. 两端运行后测试虚拟 IPv4 互通及魔兽房间发现。进程在运行不代表端到端通信已验证。

连接会由原版引擎配置指定 TAP 的 IPv4、MTU 和路由隔离；不桥接实体网卡，不修改原 WG 配置。断开只停止转发，静态地址和 TAP 保留。

## 文件
- state/profile.json：界面配置；state/appsettings.json：生成的引擎配置，更新保留 .bak。
- state/engine.log：引擎日志（启动下一次连接前保留前次日志）。
- logs/normal.log、logs/error.log：界面正常和错误日志。
- 原 VPN 文件夹的 appsettings.json、WGL2Bridge.exe 均未覆盖。

## 版本依据与边界
下载成品来自 trupa/WGL2Bridge 的 Pre-Release（42896b7）。按该提交的 Config/BridgeConfig.cs 与 Program.cs 实现，不使用新版 bridgeSide/多客户端服务端字段。当前实现为两台电脑的对称点对点 TAP 转发，未实现实体局域网共享。
https://github.com/trupa/WGL2Bridge/tree/42896b7
界面和包装层自行实现，未复制上游源码。WPF UI（MIT）只用于控件组织参考，没有引入其依赖。
随附思源黑体 350/400/500 及 OFL 许可证。

## 验证
powershell.exe -NoProfile -ExecutionPolicy Bypass -STA -File app.ps1 -Check
powershell.exe -NoProfile -ExecutionPolicy Bypass -STA -File app.ps1 -SelfTest
powershell.exe -NoProfile -ExecutionPolicy Bypass -STA -File Tests.ps1
已验证：中文与空格 UNC 路径、配置首次保存/更新备份/读回、错误地址/端口/网络与广播地址拦截、WG 和实体网段冲突、缺少网卡保护、UI 保存和连接检查事件、测试进程大量输出/异常退出/停止。
测试进程为隔离夹具，不访问网络。测试输出保存在 test-output，不进入 Git。
真实引擎 --check 需要 Windows 管理员权限；当前未运行该项。当前电脑没有可用 WG/TAP，真实转发、虚拟网卡设置和双方魔兽联机均未验证。不将这些项列为通过。

## 待同步规划
2026-11-12 AI规划服务 127.0.0.1:18473 不可用，尚未同步。
需求：为 WGL2Bridge 提供中文 Windows 配置、保存、检查、连接、断开。
进展：0.2.0 源码完成上述接入与本地隔离验证；后续需准备双方 WG/TAP，管理员下验证真实引擎与端到端游戏。
