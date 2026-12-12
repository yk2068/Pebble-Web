@echo off
setlocal enabledelayedexpansion
rem Load env from .env so credentials stay out of the repo.
if not exist "%~dp0.env" (
  echo Missing .env next to this script.
  exit /b 1
)
for /f "usebackq tokens=1,* delims==" %%A in ("%~dp0.env") do (
  set "line=%%A"
  if not "!line!"=="" if not "!line:~0,1!"=="#" set "%%A=%%B"
)
"%~dp0target\release\pebble-web.exe"
