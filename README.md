# 局域网连接界面
双击「启动局域网连接.cmd」。Windows 原生 WPF 界面，无需安装新的运行时。
当前仅 UI：角色切换、展开高级设置、只读网卡检查及地址格式检查。没有启动 WGL2Bridge、修改网卡或写入原配置。
无窗口检查：powershell.exe -NoProfile -ExecutionPolicy Bypass -STA -File app.ps1 -Check
错误日志测试：增加 -FailTest。正常与错误日志位于 logs，按操作编号关联。
设计采用浅灰底、白色表单、蓝色主操作，常用配置集中展示，高级参数折叠。界面原生实现，不复制第三方 UI 源码。
参考：WGL2Bridge 官方 README；WPF UI（https://github.com/lepoco/wpfui，MIT）仅供控件组织参考，不引入依赖。
随附思源黑体 350/400/500 及 OFL 许可证。
规划：本轮连接 AI规划服务失败，尚未同步。待同步需求：为 WGL2Bridge 提供易懂的中文 Windows 界面，当前先确认 UI，后续再接入真实网络功能。
