@echo off
setlocal EnableExtensions DisableDelayedExpansion
if "%~1"=="" goto desktop
set "MANIFEST=%~dp0Cargo.toml"
if defined BRIDGEROOM_TOOLROOT goto portable
where cargo.exe >nul 2>&1
if not errorlevel 1 goto installed
if exist "%LOCALAPPDATA%\BridgeRoom\rust-dev-tools.txt" set /p "BRIDGEROOM_TOOLROOT="<"%LOCALAPPDATA%\BridgeRoom\rust-dev-tools.txt"
if not defined BRIDGEROOM_TOOLROOT goto missing
:portable
set "CARGO_HOME=%BRIDGEROOM_TOOLROOT%\cargo"
set "RUSTUP_HOME=%BRIDGEROOM_TOOLROOT%\rustup"
set "CARGO_PROFILE_DEV_DEBUG=0"
set "CARGO_BUILD_JOBS=6"
set "PATH=%CARGO_HOME%\bin;%BRIDGEROOM_TOOLROOT%\mingw64\bin;%PATH%"
if not exist "%CARGO_HOME%\bin\cargo.exe" goto missing
:installed
if not defined CARGO_TARGET_DIR set "CARGO_TARGET_DIR=%LOCALAPPDATA%\BridgeRoom\cargo-target"
if /I "%~1"=="ui" goto ui
if /I "%~1"=="test" goto tests
if /I "%~1"=="lan" goto lan
if /I "%~1"=="preview" goto preview
if /I "%~1"=="build" goto build
goto desktop
:desktop
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0Dev.ps1" -PauseOnError
exit /b %ERRORLEVEL%
:preview
echo http://127.0.0.1:17900/#demo
cargo run --locked --manifest-path "%MANIFEST%" -- --dev --no-browser --local-usage
goto end
:ui
node "%~dp0tests\ui.mjs"
if errorlevel 1 goto end
node "%~dp0tests\voice-worklet.test.mjs"
goto end
:tests
cargo test --locked --manifest-path "%MANIFEST%" --lib
goto end
:lan
rem Require the named LAN scenario, even if the test was removed.
set "LOGDIR=%~dp0..\test-output"
if not exist "%LOGDIR%\" mkdir "%LOGDIR%"
if not exist "%LOGDIR%\" exit /b 1
set "LANLOG=%LOGDIR%\game-lan-%RANDOM%-%RANDOM%.log"
echo Running Rust game LAN tests. Log: "%LANLOG%"
cargo test --locked --manifest-path "%MANIFEST%" --lib >"%LANLOG%" 2>&1
if errorlevel 1 goto lanfailed
findstr /L /C:"::lan_game_discover_join_and_play_over_ipv6_udp_then_tls ... ok" "%LANLOG%" >nul || goto lanfailed
echo PASS GAME_LAN - IPv6 loopback only. Verify real TAPs and the game on two PCs separately.
exit /b 0
:lanfailed
type "%LANLOG%"
echo FAIL GAME_LAN - a required test failed or did not run.
exit /b 1
:build
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0Dev.ps1" -Task Build -BuildDirectory "%CARGO_TARGET_DIR%"
exit /b %ERRORLEVEL%
:missing
echo Install Rust or set BRIDGEROOM_TOOLROOT to the portable Rust tool directory.
exit /b 1
:end
if errorlevel 1 (
  if "%~1"=="" pause
  exit /b 1
)
exit /b 0
