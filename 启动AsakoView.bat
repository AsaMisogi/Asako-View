@echo off
setlocal
set "ROOT=%~dp0"
set "EXE=%ROOT%target\release\asako-view.exe"
set "DLL=%ROOT%runtime\pdfium.dll"

if not exist "%DLL%" (
    echo [AsakoView] runtime\pdfium.dll not found. Fetching prebuilt pdfium...
    powershell -NoProfile -ExecutionPolicy Bypass -File "%ROOT%scripts\fetch-pdfium.ps1"
    if errorlevel 1 (
        echo [AsakoView] Failed to fetch pdfium.dll. Please check network and retry.
        pause
        exit /b 1
    )
)

if not exist "%EXE%" (
    echo [AsakoView] Release binary not found: %EXE%
    echo [AsakoView] Please run once: cargo build --release -p asakoview-app
    pause
    exit /b 1
)

start "" /D "%ROOT%" "%EXE%" %*
endlocal
