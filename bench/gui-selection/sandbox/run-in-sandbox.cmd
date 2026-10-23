@echo off
rem Runs inside Windows Sandbox. Arguments: label exe tag repetition.
rem C:\bench\dist and C:\bench\tools are read-only mappings; C:\bench\out is writable.
set L=%1
set EXE=%2
set TAG=%3
set REP=%4
set OUT=C:\bench\out
mkdir %OUT%\shots 2>nul
rem Copy to the local disk first, as a downloaded installer would be.
xcopy /e /i /q C:\bench\dist\%L% C:\local\%L% >nul
(where vcruntime140.dll & where msvcp140.dll) > %OUT%\vcruntime-%TAG%-%L%-%REP%.txt 2>&1
C:\bench\tools\bench.exe start --candidate %L%=C:\local\%L%\%EXE% --runs 1 --warmup 0 --settle-ms 2000 --timeout-ms 60000 --tag %TAG%-first --out %OUT%\sandbox.jsonl
powershell -NoProfile -ExecutionPolicy Bypass -File C:\bench\tools\shot.ps1 -Exe C:\local\%L%\%EXE% -Out %OUT%\shots\%TAG%-%L%-%REP%.png -ArgLine "--page options" -WaitMs 6000
C:\bench\tools\bench.exe start --candidate %L%=C:\local\%L%\%EXE% --runs 5 --warmup 0 --settle-ms 1000 --timeout-ms 60000 --tag %TAG%-warm --out %OUT%\sandbox.jsonl
rem U2/U5: elevated instance through the runas verb, continuing an all-users install.
C:\bench\tools\bench.exe runas --candidate %L%=C:\local\%L%\%EXE% --arg --elevated-child --arg --page --arg progress --arg --all-users --arg --target --arg "C:\Program Files\Clash Nyanpasu PoC" --tag %TAG%-runas --out %OUT%\sandbox.jsonl
rem Update handoff on a clean system; relaunched_elevated checks the de-elevated relaunch (U3).
C:\bench\tools\bench.exe handoff --candidate %L%=C:\local\%L%\%EXE% --runs 3 --payload C:\bench\tools\update-32.bin --fake-app C:\bench\tools\fake-app.exe --work C:\local\work --tag %TAG%-handoff --out %OUT%\sandbox.jsonl
echo done > %OUT%\done-%TAG%-%L%-%REP%.txt
