@echo off
chcp 65001 >nul
title Liquid Glass PC - Lazy Setup
where tailscale >nul 2>nul
if %errorlevel% neq 0 (
    winget install --id Tailscale.Tailscale -e --accept-package-agreements --accept-source-agreements
)
tailscale status >nul 2>nul
if %errorlevel% neq 0 (
    start "" tailscale up
    timeout /t 8 >nul
)
netsh advfirewall firewall show rule name="LiquidGlassPC" >nul 2>nul
if %errorlevel% neq 0 (
    netsh advfirewall firewall add rule name="LiquidGlassPC" dir=in action=allow protocol=TCP localport=8000 >nul
)
if exist "%~dp0liquid-glass-pc-controller.exe" (
    start "" "%~dp0liquid-glass-pc-controller.exe"
)
timeout /t 2 >nul
if exist "%~dp0MAGIC_LINK.txt" type "%~dp0MAGIC_LINK.txt"
pause
