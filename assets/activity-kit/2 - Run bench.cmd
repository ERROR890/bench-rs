@echo off
title actiVIty bench kit - Run the bench
rem Frame times need administrator rights: ask Windows for them (you'll see a Yes/No prompt).
fltmc >nul 2>&1
if errorlevel 1 (
  echo Asking Windows for administrator rights, needed to record frame times...
  powershell -NoProfile -Command "try { Start-Process -FilePath '%~f0' -Verb RunAs -ErrorAction Stop; exit 0 } catch { exit 1 }"
  if not errorlevel 1 exit /b
  echo No administrator rights: the bench runs anyway, but without frame times.
  echo.
)
cd /d "%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\run.ps1"
echo.
pause
