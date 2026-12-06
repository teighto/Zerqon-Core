@echo off
cd /d "%~dp0"
zerqon.exe %*
if errorlevel 1 pause
