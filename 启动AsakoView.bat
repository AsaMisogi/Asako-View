@echo off
chcp 65001 >nul
setlocal

set "ROOT=%~dp0"
set "EXE=%ROOT%target\release\asako-app.exe"
set "DLL=%ROOT%runtime\pdfium.dll"

if not exist "%DLL%" (
    echo [AsakoView] 未找到 runtime\pdfium.dll，正在自动拉取预编译轻量版...
    powershell -NoProfile -ExecutionPolicy Bypass -File "%ROOT%scripts\fetch-pdfium.ps1"
    if errorlevel 1 (
        echo [AsakoView] 拉取 pdfium.dll 失败，请检查网络连接后重试。
        pause
        exit /b 1
    )
)

if not exist "%EXE%" (
    echo [AsakoView] 尚未找到 Release 可执行文件：%EXE%
    echo [AsakoView] 请先在项目根目录执行一次：cargo build --release -p asako-app
    pause
    exit /b 1
)

start "" /D "%ROOT%" "%EXE%" %*
endlocal
