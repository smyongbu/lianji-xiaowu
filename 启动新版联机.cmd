@echo off
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0Room\Start-Desktop.ps1"
if errorlevel 1 pause
