@echo off
setlocal
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
cd /d "%~dp0rust"
echo ===================================================
echo  RENDER+ 3.00 - Rust Test Suite ^& Clippy Check
echo ===================================================
cargo test --all-targets
if errorlevel 1 goto :fail
cargo test --doc
if errorlevel 1 goto :fail
cargo clippy --all-targets -- -D warnings
if errorlevel 1 goto :fail
echo.
echo [PASS] All Rust unit, doc, and clippy checks passed!
pause
exit /b 0
:fail
echo.
echo [FAIL] One or more checks failed.
pause
exit /b 1
