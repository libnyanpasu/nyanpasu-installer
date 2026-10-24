@echo off
rem Runs inside Windows Sandbox. Arguments: label exe tag repetition [renderer].
rem C:\bench\dist and C:\bench\tools are read-only mappings; C:\bench\out is writable.
set L=%1
set EXE=%2
set TAG=%3
set REP=%4
set R=%5
set OUT=C:\bench\out
set EXTRA=
set SHOTARGS=
if not "%R%"=="" set EXTRA=--candidate-arg %L%=--renderer --candidate-arg %L%=%R%
if not "%R%"=="" set SHOTARGS=-ArgLine "--renderer %R%"
mkdir %OUT%\shots 2>nul
xcopy /e /i /q C:\bench\dist\%L% C:\local\%L% >nul
rem First launch on the clean system, then 5 s with the logo animating.
C:\bench\tools\bench.exe start --candidate %L%=C:\local\%L%\%EXE% %EXTRA% --runs 1 --warmup 0 --settle-ms 2000 --measure-ms 5000 --timeout-ms 60000 --tag %TAG%-first --out %OUT%\render-sandbox.jsonl
powershell -NoProfile -ExecutionPolicy Bypass -File C:\bench\tools\shot.ps1 -Exe C:\local\%L%\%EXE% -Out %OUT%\shots\%TAG%-%L%-%REP%.png -WaitMs 4000 %SHOTARGS%
C:\bench\tools\bench.exe start --candidate %L%=C:\local\%L%\%EXE% %EXTRA% --runs 3 --warmup 0 --settle-ms 1000 --measure-ms 5000 --timeout-ms 60000 --tag %TAG%-warm --out %OUT%\render-sandbox.jsonl
echo done > %OUT%\done-%TAG%-%L%-%REP%.txt
