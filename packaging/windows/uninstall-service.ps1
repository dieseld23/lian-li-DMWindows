#Requires -RunAsAdministrator
<#
.SYNOPSIS
    Removes the LianLIDMDaemon service and the Lian Li DM program files.

.DESCRIPTION
    Stops and deletes the service, then removes "%ProgramFiles%\Lian Li DM"
    and the Start menu entry. Settings in "%ProgramData%\lianli" are kept
    unless -RemoveSettings is given.

.PARAMETER RestoreVendorServices
    Sets the L-Connect services back to automatic start.

.PARAMETER RemoveSettings
    Also deletes the daemon's settings and logs.

.PARAMETER ServiceOnly
    Leaves the program files and the Start menu entry for the setup program's
    uninstaller to remove.
#>
param(
    [switch] $RestoreVendorServices,
    [switch] $RemoveSettings,
    [switch] $ServiceOnly
)

$ErrorActionPreference = 'Stop'
# A module path inherited from another PowerShell edition comes first otherwise, and its modules do not load here.
$env:PSModulePath = "$PSHOME\Modules;$env:PSModulePath"

$ServiceName = 'LianLIDMDaemon'
$VendorServices = 'LConnectService', 'LConnectServiceWatcher'
$InstallDir = Join-Path $env:ProgramFiles 'Lian Li DM'
$StateDir = Join-Path $env:ProgramData 'lianli'
$Shortcut = Join-Path $env:ProgramData 'Microsoft\Windows\Start Menu\Programs\Lian Li DM.lnk'

if (Get-Process lianli-gui -ErrorAction SilentlyContinue) {
    throw 'The Lian Li DM app is open. Close it, then run this script again.'
}

$service = Get-Service $ServiceName -ErrorAction SilentlyContinue
if ($service) {
    if ($service.Status -ne 'Stopped') {
        Stop-Service $ServiceName
        $deadline = (Get-Date).AddSeconds(60)
        while ((Get-Service $ServiceName).Status -ne 'Stopped') {
            if ((Get-Date) -gt $deadline) { throw "The $ServiceName service did not stop within 60 seconds." }
            Start-Sleep -Milliseconds 250
        }
    }
    sc.exe delete $ServiceName | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "Could not delete the $ServiceName service." }
    Write-Host "Removed the $ServiceName service."
}

if (-not $ServiceOnly) {
    if (Test-Path $Shortcut) { Remove-Item $Shortcut }
    if (Test-Path $InstallDir) {
        Remove-Item $InstallDir -Recurse
        Write-Host "Removed $InstallDir."
    }
}

if ($RemoveSettings -and (Test-Path $StateDir)) {
    Remove-Item $StateDir -Recurse
    Write-Host "Removed $StateDir."
} elseif (Test-Path $StateDir) {
    Write-Host "Kept settings and logs in $StateDir."
}

if ($RestoreVendorServices) {
    foreach ($vendor in $VendorServices) {
        if (Get-Service $vendor -ErrorAction SilentlyContinue) {
            Set-Service $vendor -StartupType Automatic
            Write-Host "$vendor starts automatically again."
        }
    }
}
