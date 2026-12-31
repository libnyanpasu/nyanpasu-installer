param([ValidateSet('update','tauri1','kill','foreign','interactive')][string]$Scenario='update')
$ErrorActionPreference='Stop'
$passed=$false
$results=[ordered]@{scenario=$Scenario; checks=@(); limitations=@()}
$watcher=$null
function Check([bool]$Value,[string]$Name) { if(-not $Value) { throw "FAIL: $Name" }; $results.checks += $Name; Write-Output "PASS: $Name" }
function Save-Log([string]$Name) { Copy-Item -LiteralPath "$env:TEMP\Clash Nyanpasu-installer.log" -Destination "C:\e2e-output\$Name.log" -ErrorAction SilentlyContinue }
function Verify-SessionLog {
    $lines = @(Get-Content "$env:TEMP\Clash Nyanpasu-installer.log")
    $lastInit = 0
    for ($i = 0; $i -lt $lines.Count; $i++) {
        if ($lines[$i] -eq 'Event(Phase(Init))') { $lastInit = $i }
    }
    $session = @($lines[$lastInit..($lines.Count - 1)])
    $record = Get-Content "$install\install-manifest.json" -Raw | ConvertFrom-Json
    Check (@($session | Where-Object { $_ -match '^Event\(Dependency \{ kind: VcRuntime, state: Checking' }).Count -eq 1) 'session logs VC dependency checking once'
    Check (@($session | Where-Object { $_ -match '^Event\(Dependency \{ kind: VcRuntime, state: (Satisfied|Installed)' }).Count -eq 1) 'session logs detected or installed VC version'
    Check (@($session | Where-Object { $_ -match '^Event\(Progress |state: Downloading \{' }).Count -eq 0) 'disk log contains no per-chunk progress'
    $finals = @($session | Where-Object { $_ -match '^Event\(FileExtracted ' })
    Check ($finals.Count -eq $record.installed_paths.Count) 'one extracted final per installed file'
    foreach ($file in $record.installed_paths) {
        $pattern = '^Event\(FileExtracted \{ file: "' + [regex]::Escape($file) + '", len: [0-9]+ \}\)$'
        Check (@($finals | Where-Object { $_ -match $pattern }).Count -eq 1) "extraction final: $file"
    }
}
function Run-Installer([string]$Exe,[string]$Arguments) {
    $p=Start-Process -FilePath $Exe -ArgumentList $Arguments -PassThru
    if(-not $p.WaitForExit(600000)) { throw "Timeout: $Exe $Arguments" }
    Check ($p.ExitCode -eq 0) "$Arguments exit 0"
}
function Service-Running {
    $service=Get-Service 'moe.elaina.nyanpasu-service' -ErrorAction SilentlyContinue
    if(-not $service) {return $false}
    try { return $service.Status -eq 'Running' } finally { $service.Dispose() }
}
function Verify-Payload {
    $expected=Get-Content C:\e2e-input\expected-files.json -Raw | ConvertFrom-Json
    foreach($entry in $expected.PSObject.Properties) { Check ((Get-FileHash -LiteralPath (Join-Path $install $entry.Name)).Hash -eq $entry.Value) "released rc.2 file hash: $($entry.Name)" }
}
function Has-Value([string]$Key,[string]$Value) {
    $item=Get-Item -LiteralPath $Key -ErrorAction SilentlyContinue
    return ($null -ne $item -and $item.GetValueNames() -contains $Value)
}
function Integrations-Snapshot([string]$Name) {
    $state=@{}
    foreach($key in $runKeys) { $state[$key]=Has-Value $key 'Clash Nyanpasu' }
    foreach($scheme in @('clash','clash-nyanpasu')) {
        foreach($hive in @('HKCU','HKLM')) { $key="${hive}:\Software\Classes\$scheme"; $state[$key]=if(Test-Path $key){ (Get-Item $key).GetValue('') } else {$null} }
    }
    $state | ConvertTo-Json | Out-File -Encoding utf8 "C:\e2e-output\$Name.json"
}
try {
    if($env:USERNAME -ne 'WDAGUtilityAccount' -or -not (Test-Path 'C:\e2e-input\SANDBOX-ONLY.txt') -or -not (Test-Path 'C:\e2e-output') -or (Test-Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Clash Nyanpasu')) { throw 'Production simulation requires a fresh driver-created Windows Sandbox' }
    . C:\e2e-tools\window.ps1
    . C:\e2e-tools\production-state.ps1
    New-Item C:\e2e -ItemType Directory -Force | Out-Null
    Copy-Item C:\e2e-input\production-setup.exe C:\e2e\production-setup.exe
    $install=if($Scenario -in @('update','tauri1')) {"$env:ProgramFiles\Clash Nyanpasu"} else {'C:\e2e\app'}
    $setup='C:\e2e\production-setup.exe'
    $exe="$install\Clash Nyanpasu.exe"
    $uninstallKey=if($Scenario -in @('update','tauri1')) {'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Clash Nyanpasu'} else {'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Clash Nyanpasu'}
    $data="$env:APPDATA\Clash Nyanpasu"
    $runKeys=@('HKCU:\Software\Microsoft\Windows\CurrentVersion\Run','HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run','HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run','HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run32')
    $results.elevated=([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
    $results.uac=(Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System').EnableLUA
    if($results.uac -eq 0) { $results.limitations += 'Sandbox UAC is off: consent/refusal and a genuine medium-integrity Explorer-token relaunch require a UAC-enabled VM. Elevated app writes HKLM autostart; missing HKCU entries are seeded explicitly.' }
    $runtimeKey='HKLM:\SOFTWARE\WOW6432Node\Microsoft\VisualStudio\14.0\VC\Runtimes\x64'
    Check (-not (Test-Path $runtimeKey)) 'clean Sandbox has no registered VC++ runtime'
    $results.runtimeBefore=$null
    if($Scenario -in @('update','tauri1')) {
        # rc.1 needs the runtime too. Establish its baseline using the real redist
        # inside this guest; fresh scenarios independently test installer acquisition.
        $baseline=Start-Process C:\e2e-input\baseline-vc-redist.exe -ArgumentList '/install /quiet /norestart' -PassThru -Wait
        Check ($baseline.ExitCode -in @(0,3010,1638)) 'guest baseline redist succeeds'
        $results.runtimeBaseline=Get-ItemProperty $runtimeKey | Select-Object Installed,Major,Minor,Bld,Rbld
    }
    # Exercise both hidden entry points without relying on Sandbox UAC consent.
    foreach($context in @('elevated','user')) {
        $hive=if($context -eq 'elevated') {'HKLM'} else {'HKCU'}
        $wireHive=if($context -eq 'elevated') {'LocalMachine'} else {'CurrentUser'}
        $testKey="${hive}:\Software\Microsoft\Windows\CurrentVersion\Run"
        if (-not (Test-Path $testKey)) { New-Item $testKey | Out-Null }
        New-ItemProperty $testKey -Name NyanpasuSandboxProbe -Value ('"' + $setup + '" /S') -Force | Out-Null
        $resultFile="C:\e2e\$context-result.json"
        [IO.File]::WriteAllText($resultFile,'')
        $request=@{tasks=@(@{RemoveAutorun=@{hive=$wireHive;executable=$setup;value='NyanpasuSandboxProbe'}});gated=$false;result=$resultFile} | ConvertTo-Json -Depth 8 -Compress
        $hex=[BitConverter]::ToString([Text.Encoding]::UTF8.GetBytes($request)).Replace('-','')
        $p=Start-Process $setup -Verb RunAs -ArgumentList "--nyanpasu-$context-task $hex" -PassThru -Wait
        $result=Get-Content $resultFile -Raw | ConvertFrom-Json
        Check ($p.ExitCode -eq 0 -and $result.exit_code -eq 0 -and $result.outcomes.Count -eq 1 -and -not (Has-Value $testKey NyanpasuSandboxProbe)) "hidden $context task returns structured result"
        Copy-Item $resultFile "C:\e2e-output\$context-task.json"
    }
    Proxy-Snapshot 'proxy-initial' 
    [ProductionState]::Set(1,'')
    if($Scenario -in @('update','tauri1')) {
        Copy-Item C:\e2e-input\old-nsis.exe C:\e2e\old-nsis.exe
        Run-Installer C:\e2e\old-nsis.exe '/S'
        Wait-Condition { Test-Path $exe } 'rc.1 NSIS child finishes installation'
        Check (Test-Path $exe) 'real rc.1 installed'
        Check (-not (Test-Path "$install\install-manifest.json")) 'old NSIS installation has no modern record'
        $oldUninstaller=(Get-FileHash "$install\uninstall.exe").Hash
    } else { Run-Installer $setup "/S /CurrentUser /D=$install"; Verify-Payload }
    if($Scenario -notin @('update','tauri1')) {
        $runtime=Get-ItemProperty $runtimeKey
        Check ($runtime.Installed -eq 1 -and ([Version]("{0}.{1}.{2}.{3}" -f $runtime.Major,$runtime.Minor,$runtime.Bld,$runtime.Rbld)) -ge [Version]'14.51.0.0') 'our installer installs VC++ >= 14.51 on clean Sandbox'
        $runtime | Select-Object Installed,Major,Minor,Bld,Rbld | ConvertTo-Json | Out-File -Encoding utf8 C:\e2e-output\vc-runtime-after.json
        Verify-SessionLog
        Save-Log 'fresh-installer'
        $freshLog=Get-Content "$env:TEMP\Clash Nyanpasu-installer.log" -Raw
        Check ($freshLog -match 'redistributable exit (0|3010|1638)') 'fresh installer executed verified redistributable'
        $core=Start-Process "$install\clash-rs.exe" -ArgumentList '--version' -PassThru -Wait -RedirectStandardOutput C:\e2e-output\vc-core-stdout.txt -RedirectStandardError C:\e2e-output\vc-core-stderr.txt
        Check ($core.ExitCode -eq 0) 'VC-dependent clash-rs launches successfully'
        Run-Installer $setup "/S /UPDATE /D=$install"
        Verify-SessionLog
        Save-Log 'runtime-present-installer'
        Check ((Get-Content "$env:TEMP\Clash Nyanpasu-installer.log" -Raw) -match 'skipped: installed runtime satisfies minimum') 'already present runtime is skipped during update'
    }
    New-Item "$data\config" -ItemType Directory -Force | Out-Null
    Copy-Item C:\e2e-tools\production-settings.yaml "$data\config\application.yaml"
    Copy-Item C:\e2e-tools\production-clash.yaml "$data\config\clash-config.yaml"
    [IO.File]::WriteAllText("$data\config\session-state.yaml",'window_state: {}')
    [IO.File]::WriteAllText("$data\keep-data.txt",'preserve unless delete-data')
    $app=Start-Process $exe -PassThru
    Wait-Condition { $p=[ProductionState]::Read(); ($p.flags -band 2) -ne 0 -and $p.server -match '127\.0\.0\.1:\d+' } 'real application enables proxy'
    Proxy-Snapshot 'proxy-app-running'
    Wait-Condition { (Test-Path 'HKCU:\Software\Classes\clash-nyanpasu\shell\open\command') } 'real app registers URL protocols'
    Wait-Condition { (Has-Value $runKeys[0] 'Clash Nyanpasu') -or (Has-Value $runKeys[2] 'Clash Nyanpasu') } 'real app enables autostart'
    Integrations-Snapshot 'integrations-created-by-app'
    Check $true 'real released app enabled proxy, autostart and protocols'
    foreach($key in $runKeys) {
        New-Item $key -Force | Out-Null
        if($key -match 'StartupApproved') { New-ItemProperty $key -Name 'Clash Nyanpasu' -Value ([byte[]](2,0,0,0,0,0,0,0,0,0,0,0)) -PropertyType Binary -Force | Out-Null }
        else { New-ItemProperty $key -Name 'Clash Nyanpasu' -Value ('"'+$exe+'" ') -PropertyType String -Force | Out-Null }
    }
    if($Scenario -in @('update','tauri1','interactive','kill')) {
        $sid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value
        $serviceArgs="install --user $sid --nyanpasu-data-dir `"$env:LOCALAPPDATA\Clash Nyanpasu\data`" --nyanpasu-config-dir `"$data\config`" --nyanpasu-app-dir `"$install`""
        Run-Installer "$install\nyanpasu-service.exe" $serviceArgs
        Run-Installer "$install\nyanpasu-service.exe" 'start'
        Wait-Condition { Service-Running } 'real service running'
        Check $true 'real service installed and running'
    }
    if($Scenario -in @('update','tauri1')) {
        $watcher=New-Object ProductionState+Watcher 'C:\e2e-output\update-proxy-timeline.tsv'
        # clap's raw argument tail requires --; otherwise the released app rejects the probe.
        $args=if($Scenario -eq 'tauri1') {'/P /R /NS /UPDATE /ARGS -- a b'} else {'/P /UPDATE /R /ARGS -- "a b" "/x"'}
        Run-Installer $setup $args
        Wait-Condition { @((Get-Process -Name 'Clash Nyanpasu' -ErrorAction SilentlyContinue) | Where-Object {$_.Id -ne $app.Id}).Count -gt 0 } 'rc.2 relaunch'
        Wait-Condition { $p=[ProductionState]::Read(); ($p.flags -band 2) -ne 0 } 'relaunch re-enables proxy'
        $watcher.Dispose();$watcher=$null
        $timeline=Get-Content C:\e2e-output\update-proxy-timeline.tsv
        Check (@($timeline | Where-Object {($_ -split "`t")[1] -in @('1','9')}).Count -gt 0) 'proxy restored by app between stop and relaunch (ResetSystemProxy skipped on update)'
        Check $app.HasExited 'old app exited'
        $record=Get-Content "$install\install-manifest.json" -Raw | ConvertFrom-Json
        Check ($record.product_version -eq '2.0.0-rc.2') 'rc.2 record and registry takeover'
        Check ((Get-ItemProperty $uninstallKey).DisplayVersion -eq '2.0.0-rc.2') 'uninstall registration rc.2'
        Check ((Get-FileHash "$install\uninstall.exe").Hash -ne $oldUninstaller) 'NSIS uninstaller replaced'
        Check (Service-Running) 'service retained during update'
        foreach($key in $runKeys) { Check (Has-Value $key 'Clash Nyanpasu') "update retains $key" }
        $relaunched=Get-CimInstance Win32_Process | Where-Object {$_.Name -eq 'Clash Nyanpasu.exe'} | Select-Object ProcessId,ExecutablePath,CommandLine
        $relaunched | ConvertTo-Json | Out-File -Encoding utf8 C:\e2e-output\relaunched-process.json
        $expectedArgs=if($Scenario -eq 'tauri1') {'-- a b'} else {'-- "a b" "/x"'}
        Check (@($relaunched | Where-Object {$_.CommandLine.EndsWith($expectedArgs)}).Count -gt 0) 'updater relaunch arguments preserved'
        Verify-Payload
        Check (Test-Path 'HKCU:\Software\Classes\clash-nyanpasu') 'protocols retained through update'
        Verify-SessionLog
        Save-Log 'update-installer'
        Check ((Get-Content "$env:TEMP\Clash Nyanpasu-installer.log" -Raw) -match 'skipped: installed runtime satisfies minimum') 'update detects and skips baseline runtime'
        Get-ItemProperty $runtimeKey | Select-Object Installed,Major,Minor,Bld,Rbld | ConvertTo-Json | Out-File -Encoding utf8 C:\e2e-output\vc-runtime-after.json
    }
    [IO.File]::WriteAllText("$install\user-unrecorded.txt",'keep this file')
    New-Item 'HKCU:\Software\Classes\clash\shell\open\command' -Force | Out-Null
    Set-Item 'HKCU:\Software\Classes\clash' -Value 'URL:foreign.client'
    Set-Item 'HKCU:\Software\Classes\clash\shell\open\command' -Value '"C:\Foreign\Client.exe" "%1"'
    New-Item 'HKLM:\Software\Classes\clash-nyanpasu\shell\open\command' -Force | Out-Null
    Set-Item 'HKLM:\Software\Classes\clash-nyanpasu' -Value 'URL:moe.elaina.clash.nyanpasu'
    Set-Item 'HKLM:\Software\Classes\clash-nyanpasu\shell\open\command' -Value ('"'+$exe+'" "%1"')
    if($Scenario -in @('kill','foreign')) {
        & taskkill.exe /F /IM 'Clash Nyanpasu.exe' | Out-Null
        Check ($LASTEXITCODE -eq 0) 'forced app kill'
        Proxy-Snapshot 'proxy-after-kill'
        Check (([ProductionState]::Read().flags -band 2) -ne 0) 'killed app leaves persistent proxy'
        if($Scenario -eq 'kill') {
            Move-Item -LiteralPath "$env:ProgramData\nyanpasu-service\data\nyanpasu-service.exe" -Destination "$env:ProgramData\nyanpasu-service\data\nyanpasu-service.held.exe"
            Check (Service-Running) 'service remains running with configured executable missing (SCM fallback)'
        }
        if($Scenario -eq 'foreign') { [ProductionState]::Set(3,'10.0.0.1:3128') }
        New-Item 'C:\custom-user-data' -ItemType Directory -Force | Out-Null
        [IO.File]::WriteAllText('C:\custom-user-data\keep.txt','arbitrary user data must survive')
        New-Item 'HKCU:\Software\Clash Nyanpasu' -Force | Out-Null
        New-ItemProperty 'HKCU:\Software\Clash Nyanpasu' -Name Sibling -Value 'keep' -Force | Out-Null
        New-ItemProperty 'HKCU:\Software\Clash Nyanpasu' -Name AppDir -Value 'C:\custom-user-data' -Force | Out-Null
    }
    $beforeCleanup=[ProductionState]::Read()
    if($Scenario -eq 'interactive') {
        $before=@(Get-Process | Select-Object -ExpandProperty Id)
        Start-Process "$install\uninstall.exe" | Out-Null
        $script:uninstaller=$null
        Wait-Condition { $script:uninstaller=Get-Process | Where-Object {$_.Id -notin $before -and $_.Path -like "$env:TEMP\nyanpasu-uninstall-*\uninstall.exe"} | Select-Object -First 1; $null -ne $script:uninstaller } 'uninstaller self copy'
        $h=Wait-Window $uninstaller
        Shot $h 'uninstall-confirm'
        Click-Client $h 580 450
        Shot $h 'uninstall-progress' 20
        Wait-Condition {-not (Test-Path $uninstallKey)} 'uninstall complete'
        Shot $h 'uninstall-finished'
        Click-Client $h 580 450
    } else {
        $args=if($Scenario -in @('kill','foreign')) {'/S /DELETEAPPDATA'} else {'/S'}
        Run-Installer "$install\uninstall.exe" $args
    }
    Wait-Condition { -not (Test-Path $uninstallKey) -and -not (Test-Path "$install\uninstall.exe") } 'uninstall completes'
    Wait-Condition { -not (Has-Value $runKeys[0] 'Clash Nyanpasu') } 'after-uninstall integrations complete'
    Proxy-Snapshot 'proxy-after-uninstall'
    $proxy=[ProductionState]::Read()
    if($Scenario -eq 'foreign') { Check ($proxy.server -eq '10.0.0.1:3128' -and ($proxy.flags -band 2) -ne 0) 'foreign proxy preserved' }
    elseif($Scenario -eq 'kill') { Check ($proxy.flags -eq $beforeCleanup.flags -and $proxy.server -eq $beforeCleanup.server) 'unowned proxy preserved' }
    else { Check (($proxy.flags -band 6) -eq 0 -and ($proxy.flags -band 1) -ne 0) 'proxy direct after uninstall' }
    foreach($key in $runKeys) { Check (-not (Has-Value $key 'Clash Nyanpasu')) "removed autostart $key" }
    Check ((Get-Item 'HKCU:\Software\Classes\clash').GetValue('') -eq 'URL:foreign.client') 'foreign clash handler survives'
    Check (-not (Test-Path 'HKCU:\Software\Classes\clash-nyanpasu')) 'owned HKCU protocol removed'
    Check (-not (Test-Path 'HKLM:\Software\Classes\clash-nyanpasu')) 'owned HKLM protocol removed'
    & sc.exe query 'moe.elaina.nyanpasu-service' | Out-File C:\e2e-output\service-after.txt
    Check ($LASTEXITCODE -ne 0) 'service absent from SCM'
    Check (-not (Test-Path "$env:ProgramData\nyanpasu-service")) 'service data directory removed'
    Check (@(Get-ChildItem $install -Recurse -File | Where-Object {$_.Name -ne 'user-unrecorded.txt'}).Count -eq 0) 'only unrecorded user file survives'
    if($Scenario -in @('kill','foreign')) {
        Wait-Condition { -not (Test-Path $data) } 'app data removed'
        Check (-not (Has-Value 'HKCU:\Software\Clash Nyanpasu' AppDir)) 'AppDir pointer removed'
        Check ((Get-ItemPropertyValue 'HKCU:\Software\Clash Nyanpasu' Sibling) -eq 'keep') 'AppDir sibling preserved'
        Check (Test-Path 'C:\custom-user-data\keep.txt') 'arbitrary AppDir target preserved'
    } else { Check (Test-Path "$data\keep-data.txt") 'app data preserved' }
    Integrations-Snapshot 'integrations-after-uninstall'
    Save-Log 'uninstall-installer'
    $passed=$true
} catch { $results.error=$_.ToString(); $_ | Format-List * -Force | Out-String | Write-Output }
finally {
    $ErrorActionPreference='Continue'
    if($watcher) {$watcher.Dispose()}
    if(Test-Path "$env:TEMP\Clash Nyanpasu-installer.log") {Save-Log 'final-installer'}
    foreach($root in @("$env:APPDATA\Clash Nyanpasu","$env:LOCALAPPDATA\Clash Nyanpasu")) {
        if(Test-Path $root) { Copy-Item -LiteralPath $root -Destination ('C:\e2e-output\'+[IO.Path]::GetFileName([IO.Path]::GetDirectoryName($root))+'-appdata') -Recurse -Force -ErrorAction Continue }
    }
    Get-ChildItem -Path "$env:TEMP\dd_vcredist*",'C:\Windows\Temp\dd_vcredist*' -File -ErrorAction SilentlyContinue | Copy-Item -Destination C:\e2e-output -Force -ErrorAction SilentlyContinue
    Get-CimInstance Win32_Process | Select-Object Name,ProcessId,ExecutablePath,CommandLine | ConvertTo-Json | Out-File -Encoding utf8 C:\e2e-output\processes-final.json
    Get-ChildItem C:\e2e -Recurse -ErrorAction SilentlyContinue | Select-Object FullName,Length | ConvertTo-Json | Out-File -Encoding utf8 C:\e2e-output\files-final.json
    foreach($hive in @('HKCU','HKLM')) { & reg.exe query "${hive}\Software\Microsoft\Windows\CurrentVersion\Uninstall\Clash Nyanpasu" /s 2>&1 | Out-File "C:\e2e-output\$hive-uninstall.txt" }
    $results.passed=$passed
    $results | ConvertTo-Json -Depth 8 | Out-File -Encoding utf8 C:\e2e-output\done.json
}
if(-not $passed) {exit 1}
