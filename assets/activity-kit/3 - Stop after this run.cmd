@echo off
title actiVIty bench kit - Stop
type nul > "%~dp0STOP"
echo The bench will stop after the run it is doing now (that can take up to an hour).
echo Don't close the bench window; it ends by itself.
echo To continue later, double-click "2 - Run bench.cmd" and choose C.
echo.
pause
