@echo off
setlocal
title Build RENDER+ (Rust + Tauri)
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"

echo ============================================================
echo   Building RENDER+ Release Binary
echo ============================================================
pushd "%~dp0rust"
cargo build --release
if errorlevel 1 (
    echo.
    echo [ERROR] Build failed!
    popd
    pause
    exit /b 1
)

if exist "target\release\RenderPlus.exe" (
    copy /Y "target\release\RenderPlus.exe" "RenderPlus.exe" >nul
    echo.
    echo [OK] Build succeeded:
    echo   - "%~dp0rust\target\release\RenderPlus.exe"
    echo   - "%~dp0rust\RenderPlus.exe"
) else (
    echo [ERROR] RenderPlus.exe not found in target\release!
    popd
    pause
    exit /b 1
)
popd
echo.
pause
