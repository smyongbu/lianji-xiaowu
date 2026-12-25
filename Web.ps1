param([int]$Port=17891,[string]$StateDirectory=(Join-Path $PSScriptRoot 'state'))
$ErrorActionPreference='Stop'
. (Join-Path $PSScriptRoot 'Backend.ps1')
$origin="http://127.0.0.1:$Port"
$token=[guid]::NewGuid().ToString('N')
$fields='Adapter','Peer','Local','Tap','Vni','Port'
$profile=[ordered]@{Adapter='';Peer='';Local='10.252.77.1/24';Tap='WGBridge-TAP';Vni='4096';Port='4789';Exe=(Join-Path (Split-Path (Split-Path $PSScriptRoot)) 'WGL2Bridge.exe')}
$admin=([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
$script:session=$null
$script:status='未连接'
$script:details=''
$file=Join-Path $StateDirectory 'profile.json'
if(Test-Path -LiteralPath $file){
    try{
        $saved=Get-Content -LiteralPath $file -Raw -Encoding UTF8 | ConvertFrom-Json
        foreach($key in $fields+@('Exe')){
            if($saved.PSObject.Properties[$key]){$profile[$key]=[string]$saved.$key}
        }
    }catch{$script:details='保存的配置无法读取。'}
}

function Finish-Session([string]$Reason){
    $current=$script:session
    Stop-EngineProcess $current
    $current.Process.WaitForExit()
    $script:details=($current.Capture.Output + [Environment]::NewLine + $current.Capture.Error).Trim()
    $code=$current.Process.ExitCode
    $script:status=if($Reason){$Reason}elseif($current.DryRun -and $code -eq 0){'本机检查通过'}else{"引擎已退出（$code）"}
    $current.Process.Dispose()
    $script:session=$null
}

function Get-WebStatus{
    if($script:session){
        if($script:session.Process.HasExited){Finish-Session ''}
        elseif($script:session.DryRun -and ([DateTime]::UtcNow-$script:session.Started).TotalSeconds -gt 20){Finish-Session '检查超时'}
        elseif(!$script:session.DryRun){
            $script:status='转发运行中，对端待验证'
            $log=Join-Path $StateDirectory 'engine.log'
            if(Test-Path -LiteralPath $log){$script:details=(Get-Content -LiteralPath $log -Tail 35 -Encoding UTF8) -join [Environment]::NewLine}
        }
    }
    @{status=$script:status;details=$script:details;busy=($null -ne $script:session)}
}

function Invoke-WebAction($Body){
    if($Body.action -eq 'stop'){
        if($script:session){Finish-Session '已断开'}
        return '转发进程已停止。'
    }
    if($Body.action -notin 'save','check','connect'){throw '不支持的操作。'}
    if($script:session){throw '请先停止当前操作。'}
    $next=[ordered]@{Exe=$profile.Exe}
    foreach($key in $fields){$next[$key]=([string]$Body.profile.$key).Trim()}
    Assert-Profile $next
    $dryRun=$Body.action -eq 'check'
    if($Body.action -ne 'save'){
        $issues=@(Get-EnvironmentIssues $next @(Get-NetAdapter) @(Get-NetIPAddress -AddressFamily IPv4))
        if($issues.Count){throw ($issues -join [Environment]::NewLine)}
        if($dryRun -and !$admin){return '本机网卡检查通过。以管理员身份启动网页服务可继续检查引擎。'}
        if(!$admin){throw '请以管理员身份启动网页服务后连接。'}
        if(!$dryRun -and $Body.consent -ne $true){throw '请先允许配置指定的 TAP 网卡。'}
        if(@(Get-Process WGL2Bridge -ErrorAction SilentlyContinue).Count){throw '已有 WGL2Bridge 进程，请先停止。'}
    }
    $config=Save-BridgeProfile $next $StateDirectory
    foreach($key in $fields){$profile[$key]=$next[$key]}
    if($Body.action -eq 'save'){return '配置已保存。'}
    $log=Join-Path $StateDirectory 'engine.log'
    if(!$dryRun -and (Test-Path -LiteralPath $log)){
        Move-Item -LiteralPath $log -Destination (Join-Path $StateDirectory 'engine.previous.log') -Force
    }
    $script:session=Start-EngineProcess $next.Exe $config $StateDirectory -DryRun:$dryRun
    $script:status=if($dryRun){'正在检查'}else{'正在启动'}
    $script:details=''
    return $script:status
}

$assets=@{
    '/'=@('index.html','text/html; charset=utf-8')
    '/style.css'=@('style.css','text/css; charset=utf-8')
    '/web.js'=@('web.js','text/javascript; charset=utf-8')
    '/font.otf'=@('fonts\SourceHanSansSC-Regular.otf','font/otf')
}
$listener=[Net.HttpListener]::new()
$listener.Prefixes.Add("$origin/")
$listener.Start()
try{
    $pending=$listener.GetContextAsync()
    while($listener.IsListening){
        if(!$pending.Wait(700)){
            if($script:session){Get-WebStatus | Out-Null}
            continue
        }
        $context=$pending.Result
        $pending=$listener.GetContextAsync()
        $request=$context.Request
        $response=$context.Response
        $response.Headers['Cache-Control']='no-store'
        $response.Headers['X-Content-Type-Options']='nosniff'
        $response.Headers['Content-Security-Policy']="default-src 'self'; frame-ancestors 'none'; form-action 'none'; base-uri 'none'"
        $response.ContentType='application/json; charset=utf-8'
        $data=$null
        try{
            $path=$request.Url.AbsolutePath
            if($request.HttpMethod -eq 'GET' -and $assets.ContainsKey($path)){
                $asset=$assets[$path]
                $file=Join-Path $PSScriptRoot $asset[0]
                $response.ContentType=$asset[1]
                if($path -eq '/'){$bytes=[Text.Encoding]::UTF8.GetBytes([IO.File]::ReadAllText($file).Replace('__BRIDGE_TOKEN__',$token))}
                else{$bytes=[IO.File]::ReadAllBytes($file)}
            }elseif($path -like '/api/*' -and $request.Headers['X-Bridge-Token'] -cne $token){
                $response.StatusCode=403
                $data=@{error='请重新打开本地预览。'}
            }elseif($request.HttpMethod -eq 'GET' -and $path -eq '/api/status'){
                $data=Get-WebStatus
            }elseif($request.HttpMethod -eq 'GET' -and $path -eq '/api/setup'){
                $adapters=@(Get-NetAdapter | Where-Object InterfaceDescription -Match 'WireGuard|Wintun' | Select-Object -ExpandProperty Name)
                $data=@{profile=$profile;adapters=$adapters;admin=$admin}
            }elseif($request.HttpMethod -eq 'POST' -and $path -eq '/api/action' -and $request.Headers['Origin'] -ceq $origin -and $request.ContentLength64 -gt 0 -and $request.ContentLength64 -le 8192){
                $reader=[IO.StreamReader]::new($request.InputStream,[Text.Encoding]::UTF8)
                try{$body=$reader.ReadToEnd() | ConvertFrom-Json}finally{$reader.Dispose()}
                $data=@{message=(Invoke-WebAction $body)}
            }else{
                $response.StatusCode=404
                $data=@{error='页面不存在。'}
            }
        }catch{
            $response.ContentType='application/json; charset=utf-8'
            $response.StatusCode=400
            $data=@{error=$_.Exception.Message}
        }
        if($null -ne $data){$bytes=[Text.Encoding]::UTF8.GetBytes(($data | ConvertTo-Json -Depth 5 -Compress))}
        try{
            $response.ContentLength64=$bytes.Length
            $response.OutputStream.Write($bytes,0,$bytes.Length)
        }catch [Net.HttpListenerException]{}catch [IO.IOException]{}finally{$response.Close()}
    }
}finally{
    $listener.Close()
    if($script:session){Finish-Session '已断开'}
}
