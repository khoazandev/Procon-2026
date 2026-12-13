@echo off
rem Machine 2 workers. Started by pc2-sync.ps1: pc2-workers.cmd <pc1-ip> <engine-exe> <solver-exe> [token-file]
rem   <pc1-ip>      machine 1's LAN address (the solver worker connects to its --cluster-bind port)
rem   <engine-exe>  engine build with the worker mode, run as a listening worker on port 39370
rem   <solver-exe>  HEXUDON build, run as a cluster worker
rem   [token-file]  optional cluster token path (sets PROCON37_DISTRIBUTED_TOKEN_FILE)
rem The token file must be the same as on machine 1 (PROCON37_DISTRIBUTED_TOKEN_FILE).
rem --worker-offset must match the third field of the peer setting on machine 1 ("ip:39370/16/<offset>").
if "%~1"=="" (echo usage: pc2-workers.cmd ^<pc1-ip^> ^<engine-exe^> ^<solver-exe^> ^[token-file^] & exit /b 1)
cd /d "%~dp0..\.."
if not "%~4"=="" set "PROCON37_DISTRIBUTED_TOKEN_FILE=%~4"
if not defined PROCON37_DISTRIBUTED_TOKEN_FILE set "PROCON37_DISTRIBUTED_TOKEN_FILE=%cd%\.secrets\cluster-token.txt"
start "engine-worker" /high "%~2" --mode worker --threads 16 --listen 0.0.0.0:39370 --worker-offset 15
start "solver-worker" /high "%~3" worker --connect %~1:9737 --threads 16
