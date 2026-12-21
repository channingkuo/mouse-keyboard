param(
    [Parameter(Mandatory = $true)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version
)
$ErrorActionPreference = 'Stop'
$binary = (Resolve-Path 'target/release/mouse-keyboard.exe').Path
$bytes = [IO.File]::ReadAllBytes($binary)
$peOffset = [BitConverter]::ToInt32($bytes, 0x3c)
if ([BitConverter]::ToUInt32($bytes, $peOffset) -ne 0x4550 -or
    [BitConverter]::ToUInt16($bytes, $peOffset + 4) -ne 0x8664) {
    throw 'Expected an x86_64 Windows PE payload'
}
New-Item -ItemType Directory -Force dist | Out-Null
$output = Join-Path (Resolve-Path dist) "mouse-keyboard-v$Version-windows-x86_64-setup.exe"
$makensis = Join-Path ${env:ProgramFiles(x86)} 'NSIS\makensis.exe'
& $makensis "/DVERSION=$Version" "/DBINARY=$binary" "/DOUTPUT=$output" 'packaging/windows.nsi'
if ($LASTEXITCODE -ne 0 -or !(Test-Path $output)) { throw 'NSIS packaging failed' }

# Run only on an isolated installer CI runner.
if ($env:CI -eq 'true') {
    $testDir = Join-Path $env:RUNNER_TEMP 'mouse-keyboard-install-check'
    $install = Start-Process -FilePath $output -ArgumentList '/S', "/D=$testDir" -Wait -PassThru
    if ($install.ExitCode -ne 0) { throw 'Silent installer smoke test failed' }
    $installed = Join-Path $testDir 'mouse-keyboard.exe'
    if ((Get-FileHash $binary).Hash -ne (Get-FileHash $installed).Hash) {
        throw 'Installer payload does not match the checked executable'
    }
    $registration = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\MouseKeyboard'
    $metadata = Get-ItemProperty -LiteralPath $registration
    if ($metadata.Publisher -ne 'ChanningKuo' -or $metadata.DisplayVersion -ne $Version) {
        throw 'Uninstall registration has incorrect publisher or version'
    }
    foreach ($exe in @($output, $installed)) {
        $versionInfo = (Get-Item -LiteralPath $exe).VersionInfo
        if ($versionInfo.CompanyName -ne $metadata.Publisher) {
            throw "Executable publisher does not match uninstall registration: $exe"
        }
        if ($versionInfo.LegalCopyright -cne 'Copyright (c) 2026 ChanningKuo') {
            throw "Executable has incorrect copyright metadata: $exe"
        }
    }
    # Stage an update through the same NSIS path used by the in-app installer.
    $stageDir = Join-Path $env:RUNNER_TEMP 'mouse-keyboard update stage'
    $stage = Start-Process -FilePath $output -ArgumentList '/S', '/STAGEUPDATE', "/D=$stageDir" -Wait -PassThru
    if ($stage.ExitCode -ne 0 -or
        !(Test-Path (Join-Path $stageDir 'uninstall.exe')) -or
        (Get-FileHash (Join-Path $stageDir 'mouse-keyboard.exe')).Hash -ne (Get-FileHash $binary).Hash -or
        (Get-ItemProperty -LiteralPath $registration).DisplayIcon -ne $installed) {
        throw 'Silent update staging failed or changed the installed registration'
    }
    $uninstall = Start-Process -FilePath (Join-Path $testDir 'uninstall.exe') -ArgumentList '/S' -Wait -PassThru
    if ($uninstall.ExitCode -ne 0 -or (Test-Path $installed) -or (Test-Path $registration)) {
        throw 'Silent uninstaller smoke test failed'
    }
}
