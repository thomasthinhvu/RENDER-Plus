@echo off
setlocal
cd /d "%~dp0"

where python >nul 2>&1
if %errorlevel%==0 (
    python "%~dp0run_app.py" %*
    goto :eof
)

for /d %%D in ("%ProgramFiles%\Nuke*") do (
    if exist "%%D\python.exe" (
        "%%D\python.exe" "%~dp0run_app.py" %*
        goto :eof
    )
)

echo Python not found. Please install Python 3.10+ or Nuke 16+.
pause
