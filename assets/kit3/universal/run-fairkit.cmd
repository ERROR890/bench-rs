@echo off
setlocal
cd /d "%~dp0"
if not exist config.json (
  if exist config.fairkit.example.json (
    copy /y config.fairkit.example.json config.json >nul
    echo Created config.json from config.fairkit.example.json - edit it before running.
  )
)
where python >nul 2>nul
if errorlevel 1 (
  echo Python 3.10+ was not found on PATH. Install it, then run: python -m pip install -r requirements.txt
  pause
  exit /b 1
)
python -c "import sys; sys.exit(0 if sys.version_info >= (3, 10) else 1)"
if errorlevel 1 (
  echo Python 3.10+ is required.
  pause
  exit /b 1
)
python universal_fairkit.py --config config.json %*
set EXITCODE=%ERRORLEVEL%
if not "%EXITCODE%"=="0" pause
exit /b %EXITCODE%
