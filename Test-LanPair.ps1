# Run on the room owner's Windows PC first, then on one member PC.
# Uses the existing room TAP only. No driver, route or firewall changes.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$adapters = @(Get-NetIPAddress -AddressFamily IPv4 -AddressState Preferred |
    Where-Object { $_.InterfaceAlias -like 'BridgeRoom-*' -and $_.PrefixLength -eq 24 -and
                   $_.IPAddress -match '^10\.252\.\d{1,3}\.([1-9]|1[0-6])$' })
if ($adapters.Count -ne 1) {
    throw '需要且只能有一张已连接的联机小屋虚拟网卡。请先进入同一真实房间，场景预览无法测试。'
}
$nic = $adapters[0]
$ip = [Net.IPAddress]::Parse($nic.IPAddress)
$prefix = $nic.IPAddress.Substring(0, $nic.IPAddress.LastIndexOf('.') + 1)
$owner = $ip.GetAddressBytes()[3] -eq 1
$port = 39178
$broadcast = [Net.IPEndPoint]::new([Net.IPAddress]::Parse($prefix + '255'), $port)
$udp = [Net.Sockets.Socket]::new('InterNetwork', 'Dgram', 'Udp')
$clock = [Diagnostics.Stopwatch]::StartNew()

function Send-GameMessage([Net.IPEndPoint]$To, [string]$Step) {
    $data = [Text.Encoding]::ASCII.GetBytes("BridgeRoom1 $Step $nonce")
    [void]$udp.SendTo($data, $To)
}

function Receive-GameMessage([string]$Step, [Net.IPEndPoint]$From) {
    $end = $clock.ElapsedMilliseconds + 6000
    if ($Step -eq 'FIND') { $end += 54000 }
    $buffer = [byte[]]::new(65535)
    while ($clock.ElapsedMilliseconds -lt $end) {
        if (!$udp.Poll(200000, [Net.Sockets.SelectMode]::SelectRead)) { continue }
        [Net.EndPoint]$source = [Net.IPEndPoint]::new([Net.IPAddress]::Any, 0)
        $flags = [Net.Sockets.SocketFlags]::None
        $info = [Net.Sockets.IPPacketInformation]::new()
        $size = $udp.ReceiveMessageFrom($buffer, 0, $buffer.Length, [ref]$flags, [ref]$source, [ref]$info)
        # The discovery listener needs wildcard bind. Only accept the room TAP and exact destination.
        if ($info.Interface -ne $nic.InterfaceIndex) { continue }
        if ($Step -eq 'FIND') {
            if (!$info.Address.Equals($broadcast.Address)) { continue }
        } elseif (!$info.Address.Equals($ip)) { continue }
        if ($null -ne $From -and !$source.Equals($From)) { continue }
        $addr = $source.Address
        if (!$addr.ToString().StartsWith($prefix) -or $addr.Equals($ip)) { continue }
        $seat = $addr.GetAddressBytes()[3]
        if ($owner -and ($seat -lt 2 -or $seat -gt 16)) { continue }
        if (!$owner -and ($seat -ne 1 -or $source.Port -ne $port)) { continue }
        $data = [Text.Encoding]::ASCII.GetString($buffer, 0, $size)
        if ($data -cnotmatch "^BridgeRoom1 $Step ([0-9a-f]{32})$") { continue }
        if ($Step -ne 'FIND' -and $Matches[1] -cne $nonce) { continue }
        Write-Host "收到 $Step  来自 $addr"
        return @{ Peer = $source; Nonce = $Matches[1] }
    }
    throw "等待 $Step 超时。请检查两端是否在同一房间，并检查虚拟网卡及本测试进程的 UDP 通信。"
}

try {
    $udp.ExclusiveAddressUse = $true
    $udp.SetSocketOption([Net.Sockets.SocketOptionLevel]::IP, [Net.Sockets.SocketOptionName]::PacketInformation, 1)
    if ($owner) {
        $udp.Bind([Net.IPEndPoint]::new([Net.IPAddress]::Any, $port))
        Write-Host "房主 $ip 正在等待搜房，请在 60 秒内让一名成员运行同一脚本。"
        $request = Receive-GameMessage FIND
        $nonce = $request.Nonce
        $peer = $request.Peer
        Send-GameMessage $peer OFFER
        $null = Receive-GameMessage JOIN $peer
        Send-GameMessage $peer ACCEPT
        $null = Receive-GameMessage INPUT $peer
        Send-GameMessage $peer STATE
        $null = Receive-GameMessage DONE $peer
    } else {
        $udp.Bind([Net.IPEndPoint]::new($ip, 0))
        $udp.EnableBroadcast = $true
        $nonce = [guid]::NewGuid().ToString('N')
        Write-Host "成员 $ip 正在向房间子网广播搜房。"
        Send-GameMessage $broadcast FIND
        $peer = (Receive-GameMessage OFFER).Peer
        Send-GameMessage $peer JOIN
        $null = Receive-GameMessage ACCEPT $peer
        Send-GameMessage $peer INPUT
        $null = Receive-GameMessage STATE $peer
        Send-GameMessage $peer DONE
    }
    Write-Host "PASS LAN_PAIR  $ip 与 $($peer.Address) 已通过 IPv4 子网广播、加入确认和双向数据检查。还需在目标游戏内验证。"
} finally {
    $udp.Dispose()
}
