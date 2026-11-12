$ErrorActionPreference='Stop'
$root=$PSScriptRoot
$script:LogDir=Join-Path $root 'test-output\logs';$script:OperationId='tests'
New-Item -ItemType Directory -Path $script:LogDir -Force | Out-Null
. (Join-Path $root 'Backend.ps1')
function Assert($Condition,$Message){if(!$Condition){throw $Message}}
function Reject($Block,$Message){$rejected=$false;try{& $Block}catch{$rejected=$true};Assert $rejected $Message}
$folder=Join-Path $root ('test-output\中文 路径 '+[guid]::NewGuid().ToString('N').Substring(0,6))
New-Item -ItemType Directory -Path $folder -Force | Out-Null
$exe=Join-Path (Split-Path (Split-Path $root)) 'WGL2Bridge.exe'
$p=[pscustomobject]@{Adapter='test-wg';Peer='10.8.0.3';Local='10.252.77.1/24';Tap='WGBridge-TAP';Vni='4096';Port='4789';Exe=$exe}
Assert-Profile $p
$cfg=Save-BridgeProfile $p $folder
$first=Get-Content -LiteralPath $cfg -Raw -Encoding UTF8|ConvertFrom-Json
Assert ($first.peerName -eq $null) '必须关闭 NetBird 自动发现'
Assert ($first.createTapIfMissing -eq $false) '不能自动创建未知驱动'
Assert ($first.tapIpAddress -eq $p.Local) '静态 IPv4 未写入'
Assert ($first.dropUdpPorts.Count -eq 0) '不应默认屏蔽游戏发现端口'
Assert (!$first.PSObject.Properties['bridgeSide']) '不能输出此版本不支持的 bridgeSide'
$p.Local='10.252.77.2/24';Save-BridgeProfile $p $folder | Out-Null
$round=Get-Content -LiteralPath (Join-Path $folder 'profile.json') -Raw -Encoding UTF8|ConvertFrom-Json
Assert ($round.Local -eq '10.252.77.2/24') '保存读回不一致'
Assert (Test-Path -LiteralPath ($cfg+'.bak')) '更新配置未留备份'
$p.Local='10.8.0.2/24';Reject {Assert-Profile $p} '未拦截 WG 网段重叠'
$p.Local='10.252.77.0/24';Reject {Assert-Profile $p} '未拦截网络地址'
$p.Local='10.252.77.255/24';Reject {Assert-Profile $p} '未拦截广播地址'
$p.Local='10.252.77.2/24';$p.Port='0';Reject {Assert-Profile $p} '未拦截无效端口';$p.Port='4789'
$p.Peer='bad';Reject {Assert-Profile $p} '未拦截无效目标';$p.Peer='10.8.0.3'
$adapters=@([pscustomobject]@{Name='test-wg';InterfaceDescription='WireGuard Tunnel';Status='Up'},[pscustomobject]@{Name='WGBridge-TAP';InterfaceDescription='TAP-Windows Adapter V9';Status='Disconnected'})
$addresses=@([pscustomobject]@{InterfaceAlias='test-wg';IPAddress='10.8.0.2';PrefixLength=24})
Assert (@(Get-EnvironmentIssues $p $adapters $addresses).Count -eq 0) '正常网络条件误报'
$addresses+= [pscustomobject]@{InterfaceAlias='以太网';IPAddress='10.252.77.55';PrefixLength=24}
Assert (@(Get-EnvironmentIssues $p $adapters $addresses).Count -gt 0) '未拦截实体网络冲突'
Assert (@(Get-EnvironmentIssues $p @() @()).Count -gt 0) '未检测缺少网卡'
# Compile a tiny test fixture only, not a production build. It never accesses networking.
$testExe=Join-Path $folder 'LifecycleFixture.exe'
Add-Type -TypeDefinition @"
using System;
using System.IO;
using System.Threading;
public class LifecycleFixture {
 public static int Main(string[] args){string mode=File.ReadAllText(args[0]).Trim();if(mode=="wait"){Thread.Sleep(30000);return 0;}if(mode=="fail"){Console.Error.WriteLine("controlled failure");return 7;}for(int i=0;i<20000;i++) Console.WriteLine("output draining test");return 0;}
}
"@ -OutputAssembly $testExe -OutputType ConsoleApplication
$mode=Join-Path $folder 'mode.txt'
[IO.File]::WriteAllText($mode,'ok');$s=Start-EngineProcess $testExe $mode $folder
Assert ($s.Process.WaitForExit(10000)) '大量输出导致进程阻塞'
$s.Process.WaitForExit();Assert ($s.Process.ExitCode -eq 0 -and $s.Capture.Output.Length -gt 1000 -and $s.Capture.Output.Length -le 65536) '进程输出未完整捕获';$s.Process.Dispose()
[IO.File]::WriteAllText($mode,'fail');$s=Start-EngineProcess $testExe $mode $folder
Assert ($s.Process.WaitForExit(10000)) '错误退出超时'
$s.Process.WaitForExit();Assert ($s.Process.ExitCode -eq 7 -and $s.Capture.Error -match 'controlled failure') '错误输出或退出码丢失';$s.Process.Dispose()
[IO.File]::WriteAllText($mode,'wait');$s=Start-EngineProcess $testExe $mode $folder
Stop-EngineProcess $s;Assert ($s.Process.HasExited) '断开未停止所属进程';$s.Process.Dispose()
# Real downloaded engine: --check opens no TAP device and does not change networking.
$isAdmin=([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if($isAdmin){
 $s=Start-EngineProcess $exe $cfg $folder -DryRun
 Assert ($s.Process.WaitForExit(20000)) '真实引擎检查超时'
 $engineText=$s.Capture.Output+$s.Capture.Error
 Assert ($s.Process.ExitCode -ne 0) '本机缺少 test-wg，不应检查成功'
 Assert ($engineText -notmatch 'Config error:') '引擎拒绝生成的配置字段'
 [IO.File]::WriteAllText((Join-Path $folder 'engine-check.txt'),$engineText,[Text.UTF8Encoding]::new($false));$s.Process.Dispose()
}else{'ENGINE_CHECK_NOT_RUN: original binary requires Windows administrator elevation'}
Write-BridgeLog '配置往返、边界、网段冲突、进程输出/退出/停止测试通过；引擎检查单独报告'
'BACKEND_TESTS_OK'