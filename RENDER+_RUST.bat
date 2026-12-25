@echo off
setlocal
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
set "EXE=%~dp0rust\target\release\RenderPlus.exe"
if not exist "%EXE%" (
    echo [RENDER+] Building release binary...
    pushd "%~dp0rust"
    cargo build --release
    if errorlevel 1 (
        popd
        pause
        exit /b 1
    )
    popd
)
start "" "%EXE%" %*
