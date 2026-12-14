param([switch]$Check,[switch]$NoBrowser)
$ErrorActionPreference='Stop'
$node=(Get-Command node.exe -ErrorAction Stop).Source
$source=Join-Path $PSScriptRoot 'dev.mjs'
$url='http://127.0.0.1:17895/'
if($Check){
    & $node --check $source
    if($LASTEXITCODE){throw '开发服务语法检查失败。'}
    & $node --check (Join-Path $PSScriptRoot 'www\web.js')
    if($LASTEXITCODE){throw '网页脚本语法检查失败。'}
    return
}
function Test-BridgePage([string]$Uri){
    try{
        $page=Invoke-WebRequest -UseBasicParsing -Uri $Uri -TimeoutSec 2
        return $page.Content.Contains('name="bridge-token"')
    }catch{return $false}
}
if(!(Test-BridgePage 'http://127.0.0.1:17891/')){
    $project=Join-Path $PSScriptRoot 'BridgeRoom.csproj'
    & dotnet build $project -c Debug -p:SelfContained=false -p:PublishSingleFile=false --nologo
    if($LASTEXITCODE){throw '联机服务开发编译失败。'}
    $exe=Join-Path $PSScriptRoot 'bin\Debug\net8.0-windows\win-x64\BridgeRoom.exe'
    Start-Process -FilePath $exe -WindowStyle Hidden -ArgumentList '--no-browser'
    for($i=0;$i -lt 10;$i++){
        if(Test-BridgePage 'http://127.0.0.1:17891/'){break}
        Start-Sleep -Milliseconds 200
    }
    if(!(Test-BridgePage 'http://127.0.0.1:17891/')){throw '本机联机服务未就绪。'}
}
if(!(Test-BridgePage $url)){
    $process=Start-Process -FilePath $node -ArgumentList ('"'+$source+'"') -WindowStyle Hidden -PassThru
    for($i=0;$i -lt 8;$i++){
        if(Test-BridgePage $url){break}
        if($process.HasExited){throw '开发服务启动失败。'}
        Start-Sleep -Milliseconds 200
    }
    if(!(Test-BridgePage $url)){throw '开发服务未就绪。'}
}
if(!$NoBrowser){Start-Process $url}
