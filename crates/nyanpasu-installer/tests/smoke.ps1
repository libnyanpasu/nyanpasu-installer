param([Parameter(Mandatory)][string]$Descriptor)
$ErrorActionPreference = 'Stop'
$case = Get-Content -LiteralPath $Descriptor -Raw | ConvertFrom-Json
$root = [IO.Path]::GetFullPath($case.root)
$temp = [IO.Path]::GetFullPath([IO.Path]::GetTempPath())
if (-not $root.StartsWith($temp, [StringComparison]::OrdinalIgnoreCase) -or
    -not ([IO.Path]::GetFileName($root)).StartsWith('nyanpasu-card-c-')) { throw 'Not a Card C temporary fixture' }
$config = Get-Content -LiteralPath (Join-Path $root 'tauri.conf.json') -Raw | ConvertFrom-Json
if ($config.productName -ne $case.productName -or $case.productName -notmatch '^Nyanpasu Card C Test [0-9]+$' -or
    $config.identifier -notmatch '^invalid\.nyanpasu\.card-c\.[0-9]+$' -or $config.mainBinaryName -ne 'nyanpasu-card-c-dummy') { throw 'Unexpected product identity' }
$installer = Get-Content -LiteralPath (Join-Path $root 'installer.toml') -Raw
if ($installer -match '\[(service|integrations)\]' -or $installer -notmatch 'nyanpasu-card-c-dummy.exe') { throw 'Unexpected plugin configuration' }
$destination = [IO.Path]::GetFullPath($case.installDir)
$setup = [IO.Path]::GetFullPath($case.setup)
if ($destination -ne (Join-Path $root 'installed') -or -not $setup.StartsWith((Join-Path $root 'out') + '\', [StringComparison]::OrdinalIgnoreCase)) { throw 'Unexpected fixture paths' }
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\' + $case.productName
if (Test-Path -LiteralPath $key) { throw 'Test product already installed' }
$before = @(Get-ChildItem -LiteralPath $temp -Directory -Filter 'nyanpasu-uninstall-*' | ForEach-Object FullName)
$process = Start-Process -FilePath $setup -ArgumentList "/S /CurrentUser /D=$destination" -WindowStyle Hidden -Wait -PassThru
if ($process.ExitCode -ne 0) { throw "Install exited $($process.ExitCode)" }
if (-not (Test-Path -LiteralPath $key)) { throw 'Missing HKCU uninstall registration' }
$record = Get-Content -LiteralPath (Join-Path $destination 'install-manifest.json') -Raw | ConvertFrom-Json
if ($record.scope -ne 'CurrentUser' -or $record.product_name -ne $case.productName) { throw 'Unexpected installed record' }
if (-not (Test-Path -LiteralPath (Join-Path $destination 'nyanpasu-card-c-dummy.exe'))) { throw 'Main file missing' }
$process = Start-Process -FilePath (Join-Path $destination 'uninstall.exe') -ArgumentList '/S' -WindowStyle Hidden -Wait -PassThru
if ($process.ExitCode -ne 0) { throw "Uninstall handoff exited $($process.ExitCode)" }
# The original uninstaller must exit to release its image; wait for its temporary child.
$deadline = [DateTime]::UtcNow.AddSeconds(60)
do {
    $registered = Test-Path -LiteralPath $key
    $copies = @(Get-ChildItem -LiteralPath $temp -Directory -Filter 'nyanpasu-uninstall-*' | Where-Object { $_.FullName -notin $before })
    if (-not $registered -and $copies.Count -eq 0) { break }
    Start-Sleep -Milliseconds 100
} while ([DateTime]::UtcNow -lt $deadline)
if ($registered) { throw 'HKCU uninstall registration remains; inspect the test product installer log' }
if ($copies.Count) { throw 'Temporary uninstaller cleanup did not finish' }
if (Test-Path -LiteralPath (Join-Path $destination 'nyanpasu-card-c-dummy.exe')) { throw 'Main file remains' }
foreach ($folder in @([Environment]::GetFolderPath('DesktopDirectory'), [Environment]::GetFolderPath('Programs'))) {
    if (Test-Path -LiteralPath (Join-Path $folder ($case.productName + '.lnk'))) { throw 'Test shortcut remains after uninstall' }
}
# Core intentionally retains language preferences; remove this test-only preference key.
$preference = 'HKCU:\Software\Nyanpasu Card C Tests\' + $case.productName
if (Test-Path -LiteralPath $preference) { Remove-Item -LiteralPath $preference }
Write-Output "PASS: $($case.productName): CurrentUser install, /S uninstall, HKCU key absent, temporary copy removed."
