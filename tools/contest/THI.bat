@echo off
rem Bam dup de thi: cho LAN, kiem tra may chu, chinh dong ho, tim may 2, mo script thi (hoi quyen Admin 1 lan).
cd /d "%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0start-contest.ps1"
