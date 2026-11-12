param([switch]$Check,[switch]$Render,[switch]$FailTest,[switch]$SelfTest)
$ErrorActionPreference='Stop'
$root=$PSScriptRoot
$logs=Join-Path $root 'logs'
New-Item -ItemType Directory -Path $logs -Force | Out-Null
$id=[guid]::NewGuid().ToString('N').Substring(0,8)
function Log($message,$errorEvent=$false){$name=if($errorEvent){'error.log'}else{'normal.log'}; $path=Join-Path $logs $name; if((Test-Path $path) -and (Get-Item $path).Length -gt 262144){Move-Item $path ($path+'.1') -Force}; Add-Content -LiteralPath $path -Value "$(Get-Date -Format s) [$id] $message" -Encoding UTF8}
try{
Log '界面启动，检查 WPF 和资源'
if($FailTest){throw '检查模式：可控错误日志测试'}
Add-Type -AssemblyName PresentationFramework,PresentationCore,WindowsBase
[xml]$xaml=Get-Content -LiteralPath (Join-Path $root 'MainWindow.xaml') -Raw -Encoding UTF8
$window=[Windows.Markup.XamlReader]::Load([Xml.XmlNodeReader]::new($xaml))
$fontDir=Join-Path $root 'fonts'
foreach($w in 'Normal','Regular','Medium'){if(!(Test-Path (Join-Path $fontDir "SourceHanSansSC-$w.otf"))){throw "缺少字体 $w"}}
$window.FontFamily=[Windows.Media.FontFamily]::new([uri]($fontDir+'\'),'./#Source Han Sans SC')
$names='Join','Host','RoleHint','Adapter','Peer','WgStatus','TapStatus','PeerStatus','Result','Check'
$c=@{};foreach($n in $names){$c[$n]=$window.FindName($n);if(!$c[$n]){throw "缺少控件 $n"}}
$c.Adapter.Items.Add('请选择 WireGuard 网卡')|Out-Null;$c.Adapter.SelectedIndex=0
$adapters=@(Get-NetAdapter -ErrorAction SilentlyContinue)
foreach($a in $adapters | Where-Object {$_.InterfaceDescription -match 'WireGuard|Wintun'}){$c.Adapter.Items.Add($a.Name)|Out-Null}
$c.Join.Add_Checked({$c.RoleHint.Text='填写朋友电脑的 WG 地址。两台电脑需先连接 WireGuard。'})
$c.Host.Add_Checked({$c.RoleHint.Text='将本地网络提供给朋友；后续需要选择并配置桥接网卡。'})
$c.Check.Add_Click({
 $c.WgStatus.Text=if($c.Adapter.SelectedIndex -gt 0){'已选择网卡；连接状态待验证'}else{'未找到或尚未选择 WG 网卡'}
 $c.TapStatus.Text=if(@($adapters | Where-Object {$_.InterfaceDescription -match 'TAP-Windows'}).Count){'检测到 TAP 驱动；配置待验证'}else{'未检测到 TAP 虚拟网卡'}
 $ip=$null;$valid=[Net.IPAddress]::TryParse($c.Peer.Text.Trim(),[ref]$ip)
 $c.PeerStatus.Text=if($valid){'地址格式有效；尚未测试连通性'}else{'请输入有效的对方 WG 地址'}
 $c.Result.Text='检查完成。此版本仅检查本机条件和地址格式。'
 Log '执行只读配置检查'
})
if($SelfTest){
 $c.Host.IsChecked=$true
 if($c.RoleHint.Text -notmatch '桥接'){throw '角色切换失败'}
 $c.Peer.Text='invalid'
 $c.Check.RaiseEvent([Windows.RoutedEventArgs]::new([Windows.Controls.Button]::ClickEvent))
 if($c.PeerStatus.Text -notmatch '请输入'){throw '错误地址校验失败'}
 $c.Peer.Text='10.8.0.3'
 $c.Check.RaiseEvent([Windows.RoutedEventArgs]::new([Windows.Controls.Button]::ClickEvent))
 if($c.PeerStatus.Text -notmatch '格式有效'){throw '有效地址校验失败'}
 Log '角色切换、无效与有效地址事件检查通过';'SELFTEST_OK';exit 0
}
if($Check){Log '资源和控件检查通过';'CHECK_OK';exit 0}
if($Render){
 $window.Show();$window.UpdateLayout()
 $bitmap=[Windows.Media.Imaging.RenderTargetBitmap]::new([int]$window.ActualWidth,[int]$window.ActualHeight,96,96,[Windows.Media.PixelFormats]::Pbgra32)
 $bitmap.Render($window);$encoder=[Windows.Media.Imaging.PngBitmapEncoder]::new();$encoder.Frames.Add([Windows.Media.Imaging.BitmapFrame]::Create($bitmap))
 $stream=[IO.File]::Create((Join-Path $root '界面截图.png'));try{$encoder.Save($stream)}finally{$stream.Dispose()};$window.Close();Log '界面截图生成';exit 0
}
Log '显示主窗口';$window.ShowDialog()|Out-Null;Log '窗口关闭'
}catch{Log $_.Exception.ToString() $true;if(!$Check -and !$FailTest){Add-Type -AssemblyName PresentationFramework;[Windows.MessageBox]::Show("界面未能启动，请查看 logs\error.log。`n$($_.Exception.Message)",'局域网连接')|Out-Null};exit 1}
