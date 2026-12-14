$ErrorActionPreference='Stop'
$project=Join-Path $PSScriptRoot 'BridgeRoom.csproj'
& dotnet build $project -c Debug -p:SelfContained=false -p:PublishSingleFile=false --nologo
if($LASTEXITCODE){exit $LASTEXITCODE}
$target=Join-Path $env:LOCALAPPDATA 'BridgeRoom\DesktopDev'
$running=Get-Process BridgeRoom -ErrorAction SilentlyContinue | Where-Object Path -EQ (Join-Path $target 'BridgeRoom.exe')
if($running){
    Write-Host '新版联机窗口已启动。'
    return
}
New-Item -ItemType Directory -Path $target -Force | Out-Null
Copy-Item -Path (Join-Path $PSScriptRoot 'bin\Debug\net8.0-windows\win-x64\*') -Destination $target -Recurse -Force
$exe=Join-Path $target 'BridgeRoom.exe'
try{$service=Invoke-WebRequest -UseBasicParsing -Uri 'http://127.0.0.1:17891/' -TimeoutSec 2}catch{$service=$null}
if($service -and !$service.Content.Contains('/medium.otf')){
    & (Join-Path $PSScriptRoot 'Dev.ps1') -NoBrowser
    Start-Process -FilePath $exe -ArgumentList '--desktop-dev'
}else{
    Start-Process -FilePath $exe
}
