$ErrorActionPreference = 'Stop'
$passed = $false
try {
    # Refuse real-identity execution outside the driver-created clean Sandbox desktop.
    if ($env:USERNAME -ne 'WDAGUtilityAccount' -or -not (Test-Path 'C:\e2e-input\SANDBOX-ONLY.txt') -or
        -not (Test-Path 'C:\e2e-output') -or (Test-Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Clash Nyanpasu')) {
        throw 'This script runs only in a clean Windows Sandbox as WDAGUtilityAccount'
    }
    . C:\e2e-tools\window.ps1
    New-Item C:\e2e -ItemType Directory -Force | Out-Null
    Copy-Item C:\e2e-input\*.exe C:\e2e
    $elevated = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
    "Sandbox elevated=$elevated; UAC off means runas does not test a consent dialog" | Write-Output
    if (-not $elevated) { throw 'Sandbox expected to be elevated' }
    (Get-ChildItem C:\Windows\System32\vcruntime140*.dll -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Name) | Out-File C:\e2e-output\vc-runtime.txt

    # Exercise the production detector both with inbox keys and with those keys
    # temporarily hidden. This simulates absence, not removal of the inbox runtime.
    & C:\e2e\webview-probe.exe | Out-File -Encoding utf8 C:\e2e-output\webview-present.json
    $views = @(
        'HKLM\Software\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}',
        'HKLM\Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}',
        'HKCU\Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
    )
    $backups = @()
    try {
        for ($i=0; $i -lt $views.Count; $i++) {
            $psPath = $views[$i].Replace('HKLM\', 'Registry::HKEY_LOCAL_MACHINE\').Replace('HKCU\', 'Registry::HKEY_CURRENT_USER\')
            if (Test-Path -LiteralPath $psPath) {
                $backup = "C:\e2e\webview-$i.reg"
                & reg.exe export $views[$i] $backup /y | Out-Null
                if ($LASTEXITCODE -ne 0) { throw 'WebView2 export failed' }
                $backups += $backup
                & reg.exe delete $views[$i] /f | Out-Null
                if ($LASTEXITCODE -ne 0) { throw 'WebView2 detection-key simulation failed' }
            }
        }
        $absent = & C:\e2e\webview-probe.exe | ConvertFrom-Json
        $absent | ConvertTo-Json | Out-File -Encoding utf8 C:\e2e-output\webview-absent.json
        if ($absent.installed) { throw 'Detector still reports present with all three keys hidden' }
    } finally {
        foreach ($backup in $backups) {
            & reg.exe import $backup | Out-Null
            if ($LASTEXITCODE -ne 0) { throw 'WebView2 detection-key restore failed' }
        }
    }
    $present = Get-Content C:\e2e-output\webview-present.json -Raw | ConvertFrom-Json
    if (-not $present.installed) { throw 'Inbox WebView2 was not detected; see webview-present.json' }
    $restored = & C:\e2e\webview-probe.exe | ConvertFrom-Json
    $restored | ConvertTo-Json | Out-File -Encoding utf8 C:\e2e-output\webview-restored.json
    if (-not $restored.installed) { throw 'WebView2 detector did not return to present after restore' }

    $test = Get-Content C:\e2e-input\test-product.json -Raw | ConvertFrom-Json
    $machine = 'C:\Program Files\Nyanpasu E2E Sandbox Only'
    $p = Start-Process C:\e2e\test-machine-setup.exe -Verb RunAs -ArgumentList "/S /AllUsers /D=$machine" -PassThru -Wait
    if ($p.ExitCode -ne 0) { throw "Per-machine install exit $($p.ExitCode)" }
    $machineKey = 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\' + $test.productName
    if (-not (Test-Path -LiteralPath $machineKey)) { throw 'Missing HKLM uninstall key' }
    $record = Get-Content -LiteralPath "$machine\install-manifest.json" -Raw | ConvertFrom-Json
    if ($record.scope -ne 'AllUsers') { throw 'Per-machine record has wrong scope' }
    foreach ($folder in @([Environment]::GetFolderPath('CommonPrograms'), [Environment]::GetFolderPath('CommonDesktopDirectory'))) {
        if (-not (Test-Path -LiteralPath (Join-Path $folder ($test.productName + '.lnk')))) { throw 'Missing all-users shortcut' }
    }
    $p = Start-Process "$machine\uninstall.exe" -ArgumentList '/S /DELETEAPPDATA' -PassThru -Wait
    if ($p.ExitCode -ne 0) { throw 'Per-machine uninstall handoff failed' }
    Wait-Condition { -not (Test-Path -LiteralPath $machineKey) -and -not (Test-Path "$machine\uninstall.exe") } 'per-machine uninstall'
    'PASS per-machine install/uninstall via runas; static CRT on clean Sandbox' | Write-Output

    $setup = 'C:\e2e\SANDBOX-ONLY-real-setup.exe'
    $install = 'C:\e2e\real-identity-fixture'
    $key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Clash Nyanpasu'
    $p = Start-Process $setup -ArgumentList "/CurrentUser /D=$install" -PassThru
    $h = Wait-Window $p
    Shot $h 'welcome'
    Click-Client $h 520 450
    Shot $h 'options'
    Click-Client $h 90 400
    Shot $h 'license'
    Click-Client $h 580 450
    Start-Sleep -Milliseconds 150
    Click-Client $h 580 450
    Shot $h 'progress' 40
    Wait-Condition { (Test-Path "$install\install-manifest.json") -and (Test-Path -LiteralPath $key) -and -not (Get-ChildItem $install -Directory -Filter '.nyanpasu-txn-*') } 'interactive install completion'
    Shot $h 'finished'
    Click-Client $h 580 450
    Wait-Condition { $p.HasExited } 'finish closes installer'

    $p = Start-Process $setup -ArgumentList '/CurrentUser' -PassThru
    $h = Wait-Window $p
    Start-Sleep -Milliseconds 150
    Click-Client $h 580 450
    Shot $h 'maintenance'
    $locking = [WindowProbe]::LockDuringExtraction($install)
    Click-Client $h 580 450
    Wait-Condition { $locking.IsCompleted } 'file lock after StopProcesses'
    if ($locking.IsFaulted) { throw $locking.Exception }
    Wait-Condition { (Get-Content "$env:TEMP\Clash Nyanpasu-installer.log" -Raw) -match 'Failure \{ kind: Installation' } 'failure from locked-file update'
    Shot $h 'failed'
    [WindowProbe]::Locked.Dispose()
    Click-Client $h 580 450
    Wait-Condition { $p.HasExited } 'failed window closes'

    $p = Start-Process $setup -ArgumentList '/P /UPDATE' -PassThru
    $h = Wait-Window $p
    Shot $h 'passive-progress' 20
    $p.WaitForExit()
    if ($p.ExitCode -ne 0) { throw 'Passive update failed after lock release' }

    # Bare uninstaller exits after copying; locate only its child by its exact path.
    $before = @(Get-Process | Select-Object -ExpandProperty Id)
    Start-Process "$install\uninstall.exe" | Out-Null
    $script:uninstaller = $null
    Wait-Condition {
        $script:uninstaller = Get-Process | Where-Object { $_.Id -notin $before -and $_.Path -like "$env:TEMP\nyanpasu-uninstall-*\uninstall.exe" } | Select-Object -First 1
        $null -ne $script:uninstaller
    } 'temporary uninstaller child'
    $h = Wait-Window $uninstaller
    $temporaryExe = $uninstaller.Path
    Shot $h 'uninstall'
    Click-Client $h 580 450
    Wait-Condition { -not (Test-Path -LiteralPath $key) } 'interactive uninstall completion'
    Shot $h 'uninstall-finished'
    Click-Client $h 580 450
    Wait-Condition { $uninstaller.HasExited } 'temporary child exits'
    Wait-Condition { -not (Test-Path -LiteralPath $temporaryExe) } 'temporary self-copy deleted'
    'PASS real-identity first visible frames: welcome/options/license/progress/finished/maintenance/failed/passive/uninstall' | Write-Output
    $passed = $true
} catch {
    $_ | Format-List * -Force | Out-String | Write-Output
} finally {
    if (([System.Management.Automation.PSTypeName]'WindowProbe').Type -and [WindowProbe]::Locked) { [WindowProbe]::Locked.Dispose() }
    Get-ChildItem -LiteralPath $env:TEMP -Filter '*-installer.log' -ErrorAction SilentlyContinue | Copy-Item -Destination C:\e2e-output -ErrorAction Continue
    @{passed=$passed; note='UAC consent unavailable with Sandbox UAC off; WebView2 absence is detection-key simulation'} | ConvertTo-Json | Out-File -Encoding utf8 C:\e2e-output\done.json
}
if (-not $passed) { exit 1 }
