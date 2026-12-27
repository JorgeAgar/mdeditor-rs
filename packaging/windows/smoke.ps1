param([Parameter(Mandatory=$true)][string]$Installer)
$ErrorActionPreference = 'Stop'
$InstallDir = Join-Path $env:RUNNER_TEMP 'mdeditor-install-test'
$setup = Start-Process -FilePath $Installer -ArgumentList @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/DIR=`"$InstallDir`"") -Wait -PassThru
if ($setup.ExitCode -ne 0) { throw "Installer failed: $($setup.ExitCode)" }
$exe = Join-Path $InstallDir 'mdeditor.exe'
$pdf = Join-Path $InstallDir 'mdeditor-pdf.exe'
# Redirecting output also exercises the GUI-subsystem executable's CLI support.
$p = Start-Process $exe -ArgumentList '--help' -RedirectStandardOutput "$InstallDir/help.txt" -Wait -PassThru
if ($p.ExitCode -ne 0 -or !(Select-String 'USAGE' "$InstallDir/help.txt" -Quiet)) { throw 'Installed help smoke test failed' }
$p = Start-Process $pdf -ArgumentList '--help' -RedirectStandardOutput "$InstallDir/pdf-help.txt" -Wait -PassThru
if ($p.ExitCode -ne 0 -or !(Select-String 'Usage: mdeditor-pdf' "$InstallDir/pdf-help.txt" -Quiet)) { throw 'Installed PDF helper help smoke test failed' }
$smokeMd = Join-Path $InstallDir 'smoke.md'
$smokePdf = Join-Path $InstallDir 'smoke.pdf'
Set-Content -Path $smokeMd -Value '# Release smoke test' -Encoding UTF8
$p = Start-Process $pdf -WorkingDirectory $InstallDir -ArgumentList @('--protocol', '1', 'smoke.md', '-o', 'smoke.pdf') -Wait -PassThru
if ($p.ExitCode -ne 0 -or !(Test-Path $smokePdf)) { throw 'Installed PDF helper export smoke test failed' }
$header = [System.Text.Encoding]::ASCII.GetString([System.IO.File]::ReadAllBytes($smokePdf)[0..4])
if ($header -ne '%PDF-') { throw "Installed PDF helper produced invalid header: $header" }
# Install over the existing installation to exercise the upgrade path.
$p = Start-Process -FilePath $Installer -ArgumentList @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/DIR=`"$InstallDir`"") -Wait -PassThru
if ($p.ExitCode -ne 0) { throw 'Upgrade smoke test failed' }
Remove-Item "$InstallDir/help.txt", "$InstallDir/pdf-help.txt", $smokeMd, $smokePdf
$p = Start-Process (Join-Path $InstallDir 'unins000.exe') -ArgumentList @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART') -Wait -PassThru
if ($p.ExitCode -ne 0 -or (Test-Path $exe) -or (Test-Path $pdf)) { throw 'Uninstall smoke test failed' }
