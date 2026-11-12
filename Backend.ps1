Set-StrictMode -Version 2
function Write-BridgeLog([string]$Message,[switch]$Failure){
 $name=if($Failure){'error.log'}else{'normal.log'};$path=Join-Path $script:LogDir $name
 if((Test-Path -LiteralPath $path) -and (Get-Item -LiteralPath $path).Length -gt 524288){Move-Item -LiteralPath $path -Destination ($path+'.1') -Force}
 Add-Content -LiteralPath $path -Value "$(Get-Date -Format s) [$script:OperationId] $Message" -Encoding UTF8
}
function Convert-IPv4Number([string]$Address){
 $ip=$null;if(![Net.IPAddress]::TryParse($Address,[ref]$ip) -or $ip.AddressFamily -ne [Net.Sockets.AddressFamily]::InterNetwork){throw '请输入有效的 IPv4 地址。'}
 $b=$ip.GetAddressBytes();return [uint64]$b[0]*16777216+[uint64]$b[1]*65536+[uint64]$b[2]*256+[uint64]$b[3]
}
function Test-Overlap([string]$Address,[int]$Prefix,[string]$OtherAddress,[int]$OtherPrefix){
 $p=[Math]::Min($Prefix,$OtherPrefix);$block=[Math]::Pow(2,32-$p)
 return [Math]::Floor((Convert-IPv4Number $Address)/$block) -eq [Math]::Floor((Convert-IPv4Number $OtherAddress)/$block)
}
function Assert-Profile($Profile){
 if([string]::IsNullOrWhiteSpace($Profile.Adapter)){throw '请选择或填写 WireGuard 网卡名称。'}
 $peer=$null;if(![Net.IPAddress]::TryParse($Profile.Peer,[ref]$peer) -or $peer.AddressFamily -ne [Net.Sockets.AddressFamily]::InterNetwork){throw '对方 WG 地址必须是 IPv4，例如 10.8.0.3。'}
 $num=Convert-IPv4Number $Profile.Peer
 if($num -lt 16777216 -or $num -ge 3758096384 -or $Profile.Peer -match '^127\.'){throw '对方 WG 地址不能是回环、广播或组播地址。'}
 if($Profile.Local -notmatch '^([0-9.]+)/([0-9]{1,2})$'){throw '虚拟 IPv4 请填写地址和前缀，例如 10.252.77.1/24。'}
 $localAddress=$Matches[1];$prefix=[int]$Matches[2];$localNumber=Convert-IPv4Number $localAddress
 if($prefix -lt 8 -or $prefix -gt 30){throw '虚拟 IPv4 前缀范围为 8～30。'}
 if($localNumber -lt 16777216 -or $localNumber -ge 3758096384 -or $localAddress -match '^127\.'){throw '虚拟 IPv4 不能是回环、广播或组播地址。'}
 $block=[Math]::Pow(2,32-$prefix);$hostPart=$localNumber % $block
 if($hostPart -eq 0 -or $hostPart -eq ($block-1)){throw '虚拟 IPv4 不能使用该网段的网络地址或广播地址。'}
 if(Test-Overlap $localAddress $prefix $Profile.Peer 32){throw '虚拟局域网与 WG 地址重叠，请换一个虚拟网段。'}
 if([string]::IsNullOrWhiteSpace($Profile.Tap) -or $Profile.Tap -match '[\r\n"\\/]' -or $Profile.Tap -eq $Profile.Adapter){throw '虚拟网卡名称无效，且不能与 WG 网卡重名。'}
 $n=0;if(![int]::TryParse([string]$Profile.Vni,[ref]$n) -or $n -lt 0 -or $n -gt 16777215){throw '网络编号范围为 0～16777215。'}
 if(![int]::TryParse([string]$Profile.Port,[ref]$n) -or $n -lt 1 -or $n -gt 65535){throw '传输端口范围为 1～65535。'}
 if(!(Test-Path -LiteralPath $Profile.Exe -PathType Leaf) -or [IO.Path]::GetExtension($Profile.Exe) -ne '.exe'){throw '请选择真实存在的 WGL2Bridge.exe。'}
 if($Profile.Exe.Contains('"')){throw '程序路径无效。'}
}
function New-BridgeConfig($Profile,[string]$LogPath){
 Assert-Profile $Profile
 # Only fields supported by release 42896b7. Never emit bridgeSide.
 return [ordered]@{
 tapName=$Profile.Tap;tunnelInterfaceName=$Profile.Adapter;transportMode='Vxlan';peerAddress=$Profile.Peer;peerName=$null
 tunnelLocalAddress=$null;vxlanVni=[int]$Profile.Vni;vxlanDestinationPort=[int]$Profile.Port
 peerSourceValidation=$true;reconnectDelaySeconds=5;tunnelHealthCheckSeconds=5
 stopOnLoopDetected=$true;loopProbeIntervalSeconds=10;statsIntervalSeconds=5;maxBroadcastPps=0;metricsPort=0
 macAgingSeconds=300;enableLoopDetection=$true;assumeVlanTagged=$false
 tapIpAddress=$Profile.Local;renewDhcpOnReconnect=$false;createTapIfMissing=$false
 tapHardwareId='tap0901';consoleLogLevel='Information';fileLogLevel='Debug';logFilePath=$LogPath;logMaxBytes=1048576
 dropEtherTypes=@('0x8808','0x9000');dropUdpPorts=@();allowVlans=$null;netbirdCliPath=$null
 }
}
function Write-JsonAtomic($Value,[string]$Path){
 $json=$Value | ConvertTo-Json -Depth 8
 $temp=$Path+'.'+[guid]::NewGuid().ToString('N')+'.tmp'
 try{[IO.File]::WriteAllText($temp,$json,[Text.UTF8Encoding]::new($false));if(Test-Path -LiteralPath $Path){[IO.File]::Replace($temp,$Path,$Path+'.bak')}else{[IO.File]::Move($temp,$Path)}}finally{if(Test-Path -LiteralPath $temp){Remove-Item -LiteralPath $temp}}
}
function Save-BridgeProfile($Profile,[string]$Directory){
 Assert-Profile $Profile
 New-Item -ItemType Directory -Path $Directory -Force | Out-Null
 Write-JsonAtomic $Profile (Join-Path $Directory 'profile.json')
 $config=New-BridgeConfig $Profile (Join-Path $Directory 'engine.log')
 Write-JsonAtomic $config (Join-Path $Directory 'appsettings.json')
 return (Join-Path $Directory 'appsettings.json')
}
function Get-EnvironmentIssues($Profile,$Adapters,$Addresses){
 $issues=[Collections.Generic.List[string]]::new()
 $wg=@($Adapters | Where-Object {$_.Name -eq $Profile.Adapter})
 if(!$wg.Count){$issues.Add('没有找到所选 WG 网卡；请先安装并连接 WireGuard。')}
 elseif($wg[0].InterfaceDescription -notmatch 'WireGuard|Wintun'){$issues.Add('所选网卡不是可识别的 WireGuard 网卡。')}
 elseif([string]$wg[0].Status -ne 'Up'){$issues.Add('WG 网卡尚未连接。')}
 $tap=@($Adapters | Where-Object {$_.Name -eq $Profile.Tap})
 if(!$tap.Count){$issues.Add('缺少名为 '+$Profile.Tap+' 的 TAP-Windows 虚拟网卡。请先安装驱动并将虚拟网卡改为该名称。')}
 elseif($tap[0].InterfaceDescription -notmatch 'TAP-Windows'){$issues.Add('虚拟网卡名称指向了其他类型的网卡，已阻止启动。')}
 $localParts=$Profile.Local.Split('/');$localAddress=$localParts[0];$prefix=[int]$localParts[1]
 foreach($a in $Addresses){
 if($a.InterfaceAlias -eq $Profile.Tap){continue}
 if($a.IPAddress -eq $Profile.Peer){$issues.Add('对方 WG 地址填写成了本机地址。')}
 if($a.PrefixLength -gt 0 -and $a.IPAddress -notmatch '^(127\.|169\.254\.)' -and (Test-Overlap $localAddress $prefix $a.IPAddress $a.PrefixLength)){$issues.Add('虚拟网段与现有网卡 '+$a.InterfaceAlias+' 重叠，请换一个网段。')}
 }
 if($wg.Count -and !@($Addresses | Where-Object {$_.InterfaceAlias -eq $Profile.Adapter -and $_.IPAddress -notmatch '^169\.254\.'}).Count){$issues.Add('WG 网卡没有可用的 IPv4 地址。')}
 return $issues.ToArray()
}
function Initialize-OutputCapture{
 if('BridgeOutputCapture' -as [type]){return}
 Add-Type -TypeDefinition @"
using System;
using System.Diagnostics;
using System.Text;
public sealed class BridgeOutputCapture {
 private readonly object gate=new object();
 private readonly StringBuilder output=new StringBuilder(), error=new StringBuilder();
 private void Append(StringBuilder buffer,string text){if(text==null)return;lock(gate){buffer.AppendLine(text);if(buffer.Length>65536)buffer.Remove(0,buffer.Length-65536);}}
 public void Attach(Process process){process.OutputDataReceived+=(s,e)=>Append(output,e.Data);process.ErrorDataReceived+=(s,e)=>Append(error,e.Data);}
 public string Output {get{lock(gate){return output.ToString();}}}
 public string Error {get{lock(gate){return error.ToString();}}}
}
"@
}
function Start-EngineProcess([string]$Exe,[string]$Config,[string]$Directory,[switch]$DryRun){
 Initialize-OutputCapture
 $info=[Diagnostics.ProcessStartInfo]::new();$info.FileName=$Exe
 $info.Arguments='"'+$Config+'"';if($DryRun){$info.Arguments+=' --check'}
 $info.WorkingDirectory=$Directory;$info.UseShellExecute=$false;$info.CreateNoWindow=$true
 $info.RedirectStandardOutput=$true;$info.RedirectStandardError=$true
 $proc=[Diagnostics.Process]::new();$proc.StartInfo=$info
 $capture=New-Object BridgeOutputCapture;$capture.Attach($proc)
 if(!$proc.Start()){throw '无法启动 WGL2Bridge。'}
 $proc.BeginOutputReadLine();$proc.BeginErrorReadLine()
 return @{Process=$proc;Capture=$capture;Started=[DateTime]::UtcNow;DryRun=[bool]$DryRun}
}
function Stop-EngineProcess($Session){
 if($null -ne $Session -and !$Session.Process.HasExited){$Session.Process.Kill();if(!$Session.Process.WaitForExit(5000)){throw '进程尚未退出，请查看任务管理器。'}}
}
