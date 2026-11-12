param([switch]$Check,[switch]$Render,[switch]$FailTest,[switch]$SelfTest)
$ErrorActionPreference='Stop'
$root=$PSScriptRoot
$script:LogDir=Join-Path $root 'logs';$script:OperationId=[guid]::NewGuid().ToString('N').Substring(0,8)
New-Item -ItemType Directory -Path $script:LogDir -Force | Out-Null
. (Join-Path $root 'Backend.ps1')
$script:session=$null;$script:stateDir=Join-Path $root 'state'
try{
 Write-BridgeLog '启动界面，检查资源'
 if($FailTest){throw '检查模式：可控错误日志测试'}
 Add-Type -AssemblyName PresentationFramework,PresentationCore,WindowsBase
 $window=[Windows.Markup.XamlReader]::Load([Xml.XmlNodeReader]::new([xml](Get-Content -LiteralPath (Join-Path $root 'MainWindow.xaml') -Raw -Encoding UTF8)))
 $fontDir=Join-Path $root 'fonts';foreach($w in 'Normal','Regular','Medium'){if(!(Test-Path (Join-Path $fontDir "SourceHanSansSC-$w.otf"))){throw "缺少字体 $w"}}
 $window.FontFamily=[Windows.Media.FontFamily]::new([uri]($fontDir+'\'),'./#Source Han Sans SC')
 $c=@{};foreach($n in @('Adapter','Refresh','Peer','Local','Tap','Vni','Port','Exe','Browse','Consent','Status','Summary','Badge','Details','Result','Elevate','Network','Logs','Save','Check','Connect','Stop','Form')){$c[$n]=$window.FindName($n);if(!$c[$n]){throw "缺少控件 $n"}}
 $script:isAdmin=([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
 $c.Elevate.Visibility=if($script:isAdmin){'Collapsed'}else{'Visible'}
 $c.Exe.Text=Join-Path (Split-Path (Split-Path $root)) 'WGL2Bridge.exe'
 function Refresh-Adapters{
  $text=$c.Adapter.Text;$c.Adapter.Items.Clear()
  $script:adapters=@(Get-NetAdapter -ErrorAction Stop)
  $script:addresses=@(Get-NetIPAddress -AddressFamily IPv4 -ErrorAction Stop)
  foreach($a in $script:adapters | Where-Object {$_.InterfaceDescription -match 'WireGuard|Wintun'}){$c.Adapter.Items.Add($a.Name)|Out-Null}
  $c.Adapter.Text=$text
  if(!$text -and $c.Adapter.Items.Count -eq 1){$c.Adapter.SelectedIndex=0}
 }
 function Get-Profile{return [pscustomobject]@{Adapter=$c.Adapter.Text.Trim();Peer=$c.Peer.Text.Trim();Local=$c.Local.Text.Trim();Tap=$c.Tap.Text.Trim();Vni=$c.Vni.Text.Trim();Port=$c.Port.Text.Trim();Exe=$c.Exe.Text.Trim()}}
 function Show-Failure($e){$c.Result.Text=[string]$e;$c.Status.Text='需要处理';$c.Details.Text=[string]$e;Write-BridgeLog ([string]$e) -Failure}
 function Save-Current{
  $p=Get-Profile;$config=Save-BridgeProfile $p $script:stateDir
  $c.Result.Text='配置已保存；尚未修改网卡。';Write-BridgeLog '已保存界面专用配置并生成引擎配置'
  return $config
 }
 function Set-Busy([bool]$Busy){$c.Form.IsEnabled=!$Busy;$c.Save.IsEnabled=!$Busy;$c.Check.IsEnabled=!$Busy;$c.Connect.IsEnabled=!$Busy;$c.Stop.IsEnabled=$Busy;$c.Elevate.IsEnabled=!$Busy}
 function Collect-SessionOutput($s){
  $s.Process.WaitForExit();$out=$s.Capture.Output;$err=$s.Capture.Error
  $all=($out+"`r`n"+$err).Trim();if($all){$c.Details.Text=$all;Write-BridgeLog ('引擎输出：'+$all) -Failure:($s.Process.ExitCode -ne 0)}
  return $all
 }
 function Begin-Session([bool]$DryRun){
  if($script:session){throw '已有检查或连接进程在运行。'}
  $p=Get-Profile;Assert-Profile $p
  Refresh-Adapters
  $issues=@(Get-EnvironmentIssues $p $script:adapters $script:addresses)
  if($issues.Count){throw ($issues -join "`r`n")}
  if(!$script:isAdmin){throw '本机条件检查通过。引擎检查和实际连接都需要管理员权限，请点击管理员重启按钮。'}
  if(!$DryRun -and !$c.Consent.IsChecked){throw '请先勾选允许配置指定 TAP 网卡。'}
  if(!$DryRun -and @(Get-Process WGL2Bridge -ErrorAction SilentlyContinue).Count){throw '检测到其他 WGL2Bridge 进程。请先关闭，避免两个程序同时占用虚拟网卡。'}
  $cfg=Save-Current
  if(!$DryRun -and (Test-Path (Join-Path $script:stateDir 'engine.log'))){Move-Item -LiteralPath (Join-Path $script:stateDir 'engine.log') -Destination (Join-Path $script:stateDir 'engine.previous.log') -Force}
  $script:session=Start-EngineProcess $p.Exe $cfg $script:stateDir -DryRun:$DryRun
  Set-Busy $true;$c.Status.Text=if($DryRun){'正在检查'}else{'正在启动'};$c.Badge.Text=$c.Status.Text
  $c.Details.Text='正在等待引擎反馈…';$c.Summary.Text='进程启动不代表朋友已连接；请关注运行日志和实际游戏。'
  Write-BridgeLog ('启动引擎，检查模式='+$DryRun)
 }
 try{Refresh-Adapters}catch{Show-Failure $_.Exception.Message}
 $profilePath=Join-Path $script:stateDir 'profile.json'
 if(Test-Path -LiteralPath $profilePath){try{$p=Get-Content -LiteralPath $profilePath -Raw -Encoding UTF8|ConvertFrom-Json;foreach($n in 'Adapter','Peer','Local','Tap','Vni','Port','Exe'){$c[$n].Text=[string]$p.$n};Write-BridgeLog '读回已保存配置'}catch{Show-Failure '保存的配置无法读取，请重新填写。'}}
 $c.Refresh.Add_Click({try{Refresh-Adapters;$c.Result.Text='网卡列表已刷新。'}catch{Show-Failure $_.Exception.Message}})
 $c.Save.Add_Click({try{Save-Current|Out-Null}catch{Show-Failure $_.Exception.Message}})
 $c.Check.Add_Click({try{Begin-Session $true}catch{Show-Failure $_.Exception.Message}})
 $c.Connect.Add_Click({try{Begin-Session $false}catch{Show-Failure $_.Exception.Message}})
 $c.Stop.Add_Click({try{if($script:session){Stop-EngineProcess $script:session;Collect-SessionOutput $script:session|Out-Null;$script:session.Process.Dispose();$script:session=$null};Set-Busy $false;$c.Badge.Text='未运行';$c.Status.Text='已断开';$c.Result.Text='转发进程已停止。TAP 网卡及静态地址保留，便于下次连接。';Write-BridgeLog '用户断开转发'}catch{Show-Failure $_.Exception.Message}})
 $c.Browse.Add_Click({$d=[Microsoft.Win32.OpenFileDialog]::new();$d.Filter='WGL2Bridge 程序 (*.exe)|*.exe';if($d.ShowDialog()){$c.Exe.Text=$d.FileName}})
 $c.Logs.Add_Click({Start-Process explorer.exe -ArgumentList ('"'+$script:LogDir+'"')})
 $c.Network.Add_Click({Start-Process control.exe -ArgumentList 'ncpa.cpl'})
 $c.Elevate.Add_Click({try{
  Save-Current|Out-Null
  try{
   [Windows.UI.Notifications.ToastNotificationManager,Windows.UI.Notifications,ContentType=WindowsRuntime]|Out-Null
   $xml=[Windows.Data.Xml.Dom.XmlDocument,Windows.Data.Xml.Dom,ContentType=WindowsRuntime]::new()
   $xml.LoadXml('<toast><visual><binding template="ToastGeneric"><text>Codex 需要你的确认</text><text>请确认管理员权限，以启动 WGL2Bridge 界面。连接前仍会检查网卡。</text></binding></visual></toast>')
   [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('Microsoft.Windows.PowerShell').Show([Windows.UI.Notifications.ToastNotification]::new($xml))
  }catch{}
  $args=@('-NoProfile','-ExecutionPolicy','Bypass','-STA','-WindowStyle','Hidden','-File',('"'+(Join-Path $root 'app.ps1')+'"'))
  Start-Process powershell.exe -ArgumentList $args -Verb RunAs -WindowStyle Hidden -ErrorAction Stop
  $window.Close()
 }catch{Show-Failure ('管理员窗口未启动：'+$_.Exception.Message)}})
 $timer=[Windows.Threading.DispatcherTimer]::new();$timer.Interval=[TimeSpan]::FromSeconds(1)
 $timer.Add_Tick({try{
  $s=$script:session;if(!$s){return}
  if($s.DryRun -and !$s.Process.HasExited -and ([DateTime]::UtcNow-$s.Started).TotalSeconds -gt 20){Stop-EngineProcess $s;throw '引擎检查超过 20 秒，已终止检查进程。'}
  if($s.Process.HasExited){
   $text=Collect-SessionOutput $s;$code=$s.Process.ExitCode;$dry=$s.DryRun;$s.Process.Dispose();$script:session=$null;Set-Busy $false
   if($dry -and $code -eq 0){$c.Status.Text='本机检查通过';$c.Result.Text='引擎检查通过；还未建立游戏连接。';Write-BridgeLog '引擎检查通过'}else{$c.Status.Text='进程已退出';$c.Result.Text="引擎退出，代码 $code。请查看运行信息。";Write-BridgeLog $c.Result.Text -Failure}
   $c.Badge.Text=$c.Status.Text;return
  }
  if(!$s.DryRun){
   $c.Status.Text='转发进程运行中';$c.Badge.Text='运行中（对端未验证）'
   $engine=Join-Path $script:stateDir 'engine.log'
   if(Test-Path -LiteralPath $engine){$tail=Get-Content -LiteralPath $engine -Tail 35 -Encoding UTF8;$c.Details.Text=$tail -join "`r`n";$c.Details.ScrollToEnd()}
   $c.Result.Text='请让朋友启动另一端，再检查虚拟 IPv4 和游戏房间。运行中不等于已联通。'
  }
 }catch{
  if($script:session){try{Stop-EngineProcess $script:session;$script:session.Process.Dispose()}catch{};$script:session=$null};Set-Busy $false;Show-Failure $_.Exception.Message
 }})
 $window.Add_Closing({param($sender,$e)
  if($script:session){$answer=[Windows.MessageBox]::Show('关闭窗口会停止本窗口启动的转发进程，是否继续？','关闭局域网连接','YesNo','Question');if($answer -ne 'Yes'){$e.Cancel=$true;return};Stop-EngineProcess $script:session;$script:session.Process.Dispose();$script:session=$null}
  $timer.Stop()
 })
 if($SelfTest){
  $script:stateDir=Join-Path $root ('test-output\ui-'+[guid]::NewGuid().ToString('N'))
  $c.Adapter.Text='test-wg';$c.Peer.Text='invalid';$c.Save.RaiseEvent([Windows.RoutedEventArgs]::new([Windows.Controls.Button]::ClickEvent));if($c.Result.Text -notmatch 'IPv4'){throw '表单错误提示失败'}
  $c.Peer.Text='10.8.0.3';$c.Local.Text='10.252.77.1/24';$c.Tap.Text='WGBridge-TAP';$c.Vni.Text='4096';$c.Port.Text='4789'
  $c.Save.RaiseEvent([Windows.RoutedEventArgs]::new([Windows.Controls.Button]::ClickEvent))
  if($c.Result.Text -notmatch '已保存'){throw '保存按钮未生成配置'}
  $saved=Get-Content -LiteralPath (Join-Path $script:stateDir 'appsettings.json') -Raw -Encoding UTF8|ConvertFrom-Json
  if($saved.peerAddress -ne '10.8.0.3'){throw '表单与引擎配置不一致'}
  $c.Check.RaiseEvent([Windows.RoutedEventArgs]::new([Windows.Controls.Button]::ClickEvent))
  if($script:session -or $c.Details.Text -notmatch 'WG 网卡'){throw '缺少网卡检查未阻止引擎启动'}
  $c.Connect.RaiseEvent([Windows.RoutedEventArgs]::new([Windows.Controls.Button]::ClickEvent))
  if($script:session){throw '缺少网卡时连接按钮错误启动进程'}
  Write-BridgeLog 'UI 保存、配置生成、无效输入、缺失环境检查和连接阻止测试通过';'SELFTEST_OK';exit 0
 }
 if($Check){Write-BridgeLog '界面资源与控件检查通过';'CHECK_OK';exit 0}
 if($Render){$window.Show();$window.UpdateLayout();$v=$window.Content;$size=$v.RenderSize;$dv=[Windows.Media.DrawingVisual]::new();$dc=$dv.RenderOpen();$rect=[Windows.Rect]::new(0,0,$size.Width,$size.Height);$dc.DrawRectangle($window.Background,$null,$rect);$dc.DrawRectangle([Windows.Media.VisualBrush]::new($v),$null,$rect);$dc.Close();$bitmap=[Windows.Media.Imaging.RenderTargetBitmap]::new([int]$size.Width,[int]$size.Height,96,96,[Windows.Media.PixelFormats]::Pbgra32);$bitmap.Render($dv);$enc=[Windows.Media.Imaging.PngBitmapEncoder]::new();$enc.Frames.Add([Windows.Media.Imaging.BitmapFrame]::Create($bitmap));$stream=[IO.File]::Create((Join-Path $root '界面截图.png'));try{$enc.Save($stream)}finally{$stream.Dispose()};$window.Close();exit 0}
 $timer.Start();Write-BridgeLog '显示主窗口';$window.ShowDialog()|Out-Null;Write-BridgeLog '窗口关闭'
}catch{Write-BridgeLog $_.Exception.ToString() -Failure;if(!$Check -and !$FailTest -and !$SelfTest){Add-Type -AssemblyName PresentationFramework;[Windows.MessageBox]::Show("无法启动界面：$($_.Exception.Message)`n请查看 logs\error.log。",'局域网连接')|Out-Null};exit 1}
