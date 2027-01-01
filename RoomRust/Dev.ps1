[CmdletBinding()]
param(
    [ValidateSet('Run','Preview','Build','Test','UI','Release')]
    [string]$Task = 'Run',
    [string]$ToolRoot = $env:BRIDGEROOM_TOOLROOT,
    [string]$BuildDirectory,
    [switch]$PauseOnError
)
$ErrorActionPreference = 'Stop'
$machineConfig = Join-Path $env:LOCALAPPDATA 'BridgeRoom\rust-dev-tools.txt'
if (-not $ToolRoot -and -not (Get-Command cargo.exe -ErrorAction SilentlyContinue) -and (Test-Path -LiteralPath $machineConfig)) {
    $ToolRoot = (Get-Content -LiteralPath $machineConfig -Raw -Encoding UTF8).Trim()
}
if ($ToolRoot) {
    $ToolRoot = (Resolve-Path -LiteralPath $ToolRoot).ProviderPath
    $env:CARGO_HOME = Join-Path $ToolRoot 'cargo'
    $env:RUSTUP_HOME = Join-Path $ToolRoot 'rustup'
    $env:PATH = "$ToolRoot\cargo\bin;$ToolRoot\mingw64\bin;$env:PATH"
    $env:CARGO_TARGET_DIR = Join-Path $ToolRoot 'rustbuild'
    $env:CARGO_PROFILE_DEV_DEBUG = '0'
    $env:CARGO_BUILD_JOBS = '6'
}
if (-not (Get-Command cargo.exe -ErrorAction SilentlyContinue)) {
    throw 'Install Rust for Windows or provide -ToolRoot pointing to the portable toolchain.'
}
if ($BuildDirectory) {
    $env:CARGO_TARGET_DIR = $BuildDirectory
}
if (-not $env:CARGO_TARGET_DIR) {
    $env:CARGO_TARGET_DIR = Join-Path $env:LOCALAPPDATA 'BridgeRoom\cargo-target'
}
function Get-SourceFileHash([string]$Path) {
    $algorithm = [System.Security.Cryptography.SHA256]::Create()
    try {
        $stream = [System.IO.File]::OpenRead($Path)
        try {
            return [BitConverter]::ToString($algorithm.ComputeHash($stream)).Replace('-', '')
        } finally {
            $stream.Dispose()
        }
    } finally {
        $algorithm.Dispose()
    }
}

function Get-LocalSourceDirectory {
    $source = $PSScriptRoot
    $files = foreach ($entry in Get-ChildItem -LiteralPath $source -Force) {
        if ($entry.Name -in '.git', 'gen', 'target', 'dev-desktop') {
            continue
        }
        if ($entry.PSIsContainer) {
            Get-ChildItem -LiteralPath $entry.FullName -Recurse -File -Force
        } else {
            $entry
        }
    }
    $inputs = foreach ($file in ($files | Sort-Object FullName)) {
        [pscustomobject]@{
            Path = $file.FullName
            RelativePath = $file.FullName.Substring($source.Length + 1)
            Hash = Get-SourceFileHash $file.FullName
        }
    }
    $manifest = ($inputs | ForEach-Object { "$($_.Hash) $($_.RelativePath)" }) -join [Environment]::NewLine
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $revision = [BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($manifest))).Replace('-', '')
    } finally {
        $sha.Dispose()
    }

    $localRoot = Join-Path $env:LOCALAPPDATA 'BridgeRoom\dev-source'
    $snapshot = Join-Path $localRoot $revision
    if (Test-Path -LiteralPath $snapshot -PathType Container) {
        return $snapshot
    }

    $staging = Join-Path $localRoot ("copy-" + [guid]::NewGuid().ToString('N'))
    [void][System.IO.Directory]::CreateDirectory($staging)
    try {
        foreach ($inputFile in $inputs) {
            $destination = Join-Path $staging $inputFile.RelativePath
            [void][System.IO.Directory]::CreateDirectory([System.IO.Path]::GetDirectoryName($destination))
            Copy-Item -LiteralPath $inputFile.Path -Destination $destination
            if ((Get-SourceFileHash $destination) -ne $inputFile.Hash) {
                throw '同步时共享源码发生变化，请在保存完成后重新启动。'
            }
        }
        try {
            [System.IO.Directory]::Move($staging, $snapshot)
        } catch [System.IO.IOException] {
            if (-not (Test-Path -LiteralPath $snapshot -PathType Container)) {
                throw
            }
        }
    } finally {
        if (Test-Path -LiteralPath $staging -PathType Container) {
            foreach ($file in (Get-ChildItem -LiteralPath $staging -Recurse -File -Force)) {
                [System.IO.File]::Delete($file.FullName)
            }
            foreach ($dir in (Get-ChildItem -LiteralPath $staging -Recurse -Directory | Sort-Object { $_.FullName.Length } -Descending)) {
                [System.IO.Directory]::Delete($dir.FullName)
            }
            [System.IO.Directory]::Delete($staging)
        }
    }
    return $snapshot
}

function Assert-PortableLoaderLayout([string]$Binary) {
    $bin = Get-Item -LiteralPath $Binary
    $loader = Join-Path $bin.DirectoryName 'WebView2Loader.dll'
    if (Test-Path -LiteralPath $loader) {
        throw "便携版 EXE 同目录存在 WebView2Loader.dll。请用 -BuildDirectory 指定干净的构建目录：$($bin.DirectoryName)"
    }
}

function Assert-WindowChrome([string]$Binary) {
    $exe = Get-Item -LiteralPath $Binary
    $check = Start-Process -WindowStyle Hidden -FilePath $exe.FullName -WorkingDirectory $exe.DirectoryName -ArgumentList '--check-window-chrome' -PassThru
    try {
        if (-not $check.WaitForExit(45000)) {
            $check.Kill()
            throw '标题栏验收超时。'
        }
        if ($check.ExitCode -ne 0) {
            $reason = switch ($check.ExitCode) {
                1 { '系统边框或网页标题栏不符合要求' }
                2 { '网页未完成加载' }
                4 { 'EXE 运行时加载了 WebView2Loader.dll' }
                default { '验收窗口初始化失败' }
            }
            throw "标题栏验收失败（退出码 $($check.ExitCode)）。$reason。"
        }
        Write-Host 'PASS WINDOW_CHROME'
    } finally { $check.Dispose() }
}

function Invoke-DesktopBuild {
    Write-Host '正在同步共享源码并在本机编译，请等待。'
    $localSource = Get-LocalSourceDirectory
    $logRoot = Join-Path $env:LOCALAPPDATA 'BridgeRoom\dev-build-logs'
    [void][System.IO.Directory]::CreateDirectory($logRoot)
    $log = Join-Path $logRoot ("build-" + [guid]::NewGuid().ToString('N') + ".log")
    $writer = [System.IO.StreamWriter]::new($log)
    Push-Location -LiteralPath $localSource
    try {
        $writer.AutoFlush = $true
        $writer.WriteLine("Source: $localSource")
        $ErrorActionPreference = 'Continue'
        & cargo.exe build --locked --bin BridgeRoom 2>&1 | ForEach-Object {
            $line = $_.ToString()
            $writer.WriteLine($line)
            Write-Host $line
        }
        $code = $LASTEXITCODE
        if ($code -ne 0) {
            throw "源码编译失败（退出码 $code）。完整日志：$log"
        }
        Assert-WindowChrome (Join-Path $env:CARGO_TARGET_DIR 'debug\BridgeRoom.exe')
    } finally {
        Pop-Location
        $writer.Dispose()
    }
}

function Request-ExistingWindow {
    [System.Threading.EventWaitHandle]$signal = $null
    if ([System.Threading.EventWaitHandle]::TryOpenExisting('Local\BridgeRoom-Window-v1', [ref]$signal)) {
        try { return $signal.Set() } finally { $signal.Dispose() }
    }
    return $false
}

function Start-SourceDesktop {
    if (Request-ExistingWindow) { return }
    # Coalesce shortcut clicks while the first build is still running.
    $created = $false
    $gate = [System.Threading.Mutex]::new($false, 'Local\BridgeRoom-DevBuild-v1', [ref]$created)
    try {
        if (-not $created -or (Request-ExistingWindow)) { return }
        Start-DesktopRuntime $gate
    } finally { $gate.Dispose() }
}

function Sync-DesktopFile([string]$Source, [string]$Target) {
    $exists = [IO.File]::Exists($Target)
    if ($exists -and (Get-SourceFileHash $Source) -eq (Get-SourceFileHash $Target)) {
        return
    }
    # Stage next to the destination so an interrupted copy never publishes a partial EXE.
    $staged = $Target + '.new'
    try {
        [IO.File]::Copy($Source, $staged, $true)
        if ($exists) {
            [IO.File]::Replace($staged, $Target, [NullString]::Value)
        } else {
            [IO.File]::Move($staged, $Target)
        }
    } finally {
        [IO.File]::Delete($staged)
    }
}

function Sync-DesktopRuntime([string]$Build, [string]$RunDir) {
    $tapDir = Join-Path $RunDir 'tap'
    [void][IO.Directory]::CreateDirectory($tapDir)
    $loader = Join-Path $Build 'WebView2Loader.dll'
    $localLoader = Join-Path $RunDir 'WebView2Loader.dll'
    $files = Get-ChildItem -LiteralPath (Join-Path $Build 'tap') -File
    $binary = Get-Item -LiteralPath (Join-Path $Build 'BridgeRoom.exe')
    $bin = Join-Path $RunDir $binary.Name
    # A previous network helper may still be releasing the EXE or DLL.
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ($true) {
        try {
            foreach ($file in $files) {
                Sync-DesktopFile $file.FullName (Join-Path $tapDir $file.Name)
            }
            if ([IO.File]::Exists($loader)) {
                Sync-DesktopFile $loader $localLoader
            } else {
                [IO.File]::Delete($localLoader)
            }
            Sync-DesktopFile $binary.FullName $bin
            return $bin
        } catch [IO.IOException], [UnauthorizedAccessException] {
            if ($timer.Elapsed.TotalSeconds -ge 10) {
                throw "无法更新开发版运行文件，请检查文件占用或写入权限。$($_.Exception.GetBaseException().Message)"
            }
            Start-Sleep -Milliseconds 250
        }
    }
}

function Start-DesktopRuntime($gate) {
    Invoke-DesktopBuild

    # Windows firewall rules identify the application by its full path. Keep this
    # copy across launches, separate from Cargo's writable build directory.
    $build = Join-Path $env:CARGO_TARGET_DIR 'debug'
    $runDir = Join-Path $PSScriptRoot 'dev-desktop'
    $bin = Sync-DesktopRuntime $build $runDir

    Write-Host '编译完成，正在打开联机小屋。'
    $app = Start-Process -FilePath $bin -WorkingDirectory $runDir -ArgumentList '--dev' -WindowStyle Normal -PassThru
    # The application owns the window signal from here on.
    for ($attempt = 0; $attempt -lt 100 -and -not $app.HasExited; $attempt++) {
        [System.Threading.EventWaitHandle]$ready = $null
        if ([System.Threading.EventWaitHandle]::TryOpenExisting('Local\BridgeRoom-Window-v1', [ref]$ready)) {
            $ready.Dispose()
            break
        }
        Start-Sleep -Milliseconds 50
    }
    $gate.Dispose()
    $app.WaitForExit()
    if ($app.ExitCode -ne 0) {
        throw "开发版退出（退出码 $($app.ExitCode)）。启动详情见 %LOCALAPPDATA%\BridgeRoom\last-error-rust.txt。"
    }
}

Push-Location -LiteralPath $PSScriptRoot
try {
    switch ($Task) {
        'Test' { cargo test --locked --lib }
        'Build' { Invoke-DesktopBuild }
        'Preview' {
            Write-Host 'http://127.0.0.1:17900/#demo'
            cargo run --locked -- --dev --no-browser --local-usage
        }
        'Release' {
            $target = 'x86_64-pc-windows-msvc'
            $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = '-C target-feature=+crt-static'
            cargo build --locked --release --bin BridgeRoom --target $target
            if ($LASTEXITCODE) { throw '便携版编译失败。' }
            $bin = Join-Path $env:CARGO_TARGET_DIR "$target\release\BridgeRoom.exe"
            Assert-PortableLoaderLayout $bin
            Assert-WindowChrome $bin
            Write-Host 'PASS PORTABLE_WEBVIEW_LOADER'
            Write-Host "便携版可执行文件：$bin"
        }
        'UI' {
            cargo build --locked
            if ($LASTEXITCODE) { throw 'Could not compile the development app.' }
            $bin = Join-Path $env:CARGO_TARGET_DIR 'debug\BridgeRoom.exe'
            Assert-WindowChrome $bin
            $server = Start-Process -WindowStyle Hidden -FilePath $bin -ArgumentList '--dev --no-browser' -PassThru
            try {
                Start-Sleep -Seconds 1
                if ($server.HasExited) {throw 'Preview server failed to start. Check port 17900.'}
                node .\tests\ui.mjs
                if ($LASTEXITCODE) {throw 'UI checks failed.'}
                node .\tests\voice-worklet.test.mjs
            } finally { if (-not $server.HasExited) { $server.Kill() } }
        }
        default { Start-SourceDesktop }
    }
    if ($LASTEXITCODE) { throw "Development command failed ($LASTEXITCODE)" }
} catch {
    if ($PauseOnError) {
        Write-Host $_.Exception.Message -ForegroundColor Red
        [void](Read-Host '按 Enter 关闭窗口')
    }
    throw
} finally { Pop-Location }
