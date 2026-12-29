#Requires -RunAsAdministrator
<#
.SYNOPSIS
    Installs Lian Li DM and registers its daemon as the LianLIDMDaemon service.

.DESCRIPTION
    Copies the daemon, the app and the FFmpeg files they load into
    "%ProgramFiles%\Lian Li DM", where only administrators can replace them,
    then registers the daemon to run as SYSTEM at startup. Run it again to
    update an existing installation.

.PARAMETER Source
    Folder holding lianli-daemon.exe and lianli-gui.exe, for example
    target\release.

.PARAMETER FfmpegBin
    The "bin" folder of an FFmpeg shared build (DLLs, ffmpeg.exe, ffprobe.exe).

.PARAMETER ImportSettings
    Folder of settings saved by a console daemon (%APPDATA%\lianli). They are
    copied only when the service has no settings yet.

.PARAMETER VendorServicesManual
    Sets the L-Connect services to manual start. The daemon refuses to run
    while they are active, so it cannot start at boot alongside them.

.PARAMETER SelfTest
    After starting the service, stops and starts it once to confirm an
    orderly shutdown.

.PARAMETER Transcript
    File that receives a record of what the script did.

.PARAMETER StopOnly
    Stops the service so its files can be replaced, and does nothing else.
    The setup program runs this before it copies files.

.PARAMETER RegisterOnly
    Registers and starts the service for files the setup program has already
    copied to the install folder. Copies nothing and creates no shortcut.
#>
[CmdletBinding(DefaultParameterSetName = 'Copy')]
param(
    [Parameter(Mandatory, ParameterSetName = 'Copy')] [string] $Source,
    [Parameter(Mandatory, ParameterSetName = 'Copy')] [string] $FfmpegBin,
    [Parameter(Mandatory, ParameterSetName = 'Stop')] [switch] $StopOnly,
    [Parameter(Mandatory, ParameterSetName = 'Register')] [switch] $RegisterOnly,
    [string] $ImportSettings,
    [switch] $VendorServicesManual,
    [switch] $SelfTest,
    [string] $Transcript
)

$ErrorActionPreference = 'Stop'
# A module path inherited from another PowerShell edition comes first otherwise, and its modules do not load here.
$env:PSModulePath = "$PSHOME\Modules;$env:PSModulePath"

$ServiceName = 'LianLIDMDaemon'
$DisplayName = 'Lian Li DM Daemon'
$Description = 'Controls Lian Li fans, pumps, lighting and screens. Windows port of Lian Li Linux.'
$VendorServices = 'LConnectService', 'LConnectServiceWatcher'
$InstallDir = Join-Path $env:ProgramFiles 'Lian Li DM'
$StateDir = Join-Path $env:ProgramData 'lianli'
$Shortcut = Join-Path $env:ProgramData 'Microsoft\Windows\Start Menu\Programs\Lian Li DM.lnk'
$DaemonExe = Join-Path $InstallDir 'lianli-daemon.exe'
$AppExe = Join-Path $InstallDir 'lianli-gui.exe'
$TrustedOwners = 'S-1-5-18', 'S-1-5-32-544'

function Wait-ServiceStatus([string] $Status, [int] $Seconds) {
    $deadline = (Get-Date).AddSeconds($Seconds)
    while ((Get-Service $ServiceName).Status -ne $Status) {
        if ((Get-Date) -gt $deadline) {
            throw "The $ServiceName service did not reach '$Status' within $Seconds seconds."
        }
        Start-Sleep -Milliseconds 250
    }
}

function Show-DaemonLog {
    $log = Join-Path $StateDir 'logs\daemon.log'
    if (Test-Path $log) {
        Write-Host "--- last lines of $log"
        Get-Content $log -Tail 25 | ForEach-Object { Write-Host $_ }
    } else {
        Write-Host "No daemon log at $log yet."
    }
}

if ($Transcript) { Start-Transcript -Path $Transcript -Force | Out-Null }
try {
    $copying = $PSCmdlet.ParameterSetName -eq 'Copy'
    if ($copying) {
        foreach ($file in 'lianli-daemon.exe', 'lianli-gui.exe') {
            if (-not (Test-Path (Join-Path $Source $file))) { throw "$file was not found in $Source." }
        }
        if (-not (Test-Path (Join-Path $FfmpegBin 'ffmpeg.exe'))) { throw "ffmpeg.exe was not found in $FfmpegBin." }
    }

    $existing = Get-Service $ServiceName -ErrorAction SilentlyContinue
    if ($existing -and $existing.Status -ne 'Stopped') {
        Write-Host "Stopping the running $ServiceName service to update it."
        Stop-Service $ServiceName
        Wait-ServiceStatus 'Stopped' 60
    }
    # A stopped service can still hold its program file for a moment.
    Wait-Process -Name lianli-daemon -Timeout 20 -ErrorAction SilentlyContinue
    if (Get-Process lianli-daemon -ErrorAction SilentlyContinue) {
        throw 'A lianli-daemon process is still running. Stop it, then try again.'
    }
    if ($StopOnly) {
        Write-Host "$ServiceName is stopped."
        return
    }

    if ($copying) {
        Get-Process lianli-gui -ErrorAction SilentlyContinue | ForEach-Object {
            throw 'The Lian Li DM app is open. Close it, then run this script again.'
        }

        Write-Host "Installing to $InstallDir"
        New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
        Copy-Item (Join-Path $Source 'lianli-daemon.exe'), (Join-Path $Source 'lianli-gui.exe') $InstallDir -Force
        Get-ChildItem $FfmpegBin -File |
            Where-Object { $_.Extension -eq '.dll' -or $_.Name -in 'ffmpeg.exe', 'ffprobe.exe' } |
            Copy-Item -Destination $InstallDir -Force
    } elseif (-not ((Test-Path $DaemonExe) -and (Test-Path $AppExe))) {
        throw "The program files are missing from $InstallDir."
    }

    if (Test-Path $StateDir) {
        $owner = (Get-Acl $StateDir).GetOwner([System.Security.Principal.SecurityIdentifier]).Value
        if ($owner -notin $TrustedOwners) {
            throw "$StateDir exists and was not created by an administrator (owner $owner). Inspect it, delete it, then run this script again."
        }
    } else {
        New-Item -ItemType Directory -Path $StateDir | Out-Null
    }
    # Only SYSTEM and administrators may read or change the daemon's settings.
    icacls.exe $StateDir /setowner '*S-1-5-32-544' /Q | Out-Null
    icacls.exe $StateDir /inheritance:r /grant:r '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' /Q | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "Could not protect $StateDir." }

    if ($ImportSettings -and -not (Test-Path (Join-Path $StateDir 'config.json'))) {
        if (Test-Path (Join-Path $ImportSettings 'config.json')) {
            Write-Host "Copying settings from $ImportSettings"
            Get-ChildItem $ImportSettings -File -Filter '*.json' | Copy-Item -Destination $StateDir
            $profiles = Join-Path $ImportSettings 'profiles'
            if (Test-Path $profiles) { Copy-Item $profiles $StateDir -Recurse }
        } else {
            Write-Host "No settings to copy in $ImportSettings."
        }
    }

    if ($VendorServicesManual) {
        foreach ($vendor in $VendorServices) {
            $service = Get-Service $vendor -ErrorAction SilentlyContinue
            if ($service) {
                Set-Service $vendor -StartupType Manual
                Write-Host "$vendor now starts manually (it was $($service.StartType))."
            }
        }
    }
    $active = Get-Service $VendorServices -ErrorAction SilentlyContinue | Where-Object Status -ne 'Stopped'
    if ($active) {
        Write-Warning "L-Connect is running ($($active.Name -join ', ')). The daemon will not control the devices until it is stopped."
    }

    $command = "`"$DaemonExe`" --system"
    if ($existing) {
        # Windows PowerShell 5.1 mangles the quotes in this path when it is passed to sc.exe.
        $changed = Get-CimInstance Win32_Service -Filter "Name='$ServiceName'" |
            Invoke-CimMethod -MethodName Change -Arguments @{
                PathName = $command; StartMode = 'Automatic'; DisplayName = $DisplayName
            }
        if ($changed.ReturnValue -ne 0) {
            throw "Could not update the $ServiceName service (code $($changed.ReturnValue))."
        }
    } else {
        New-Service -Name $ServiceName -BinaryPathName $command -DisplayName $DisplayName -StartupType Automatic | Out-Null
    }
    sc.exe description $ServiceName $Description | Out-Null
    # Restart after a failure, as the Linux unit does, but give up after three tries a day.
    sc.exe failure $ServiceName reset= 86400 actions= restart/5000/restart/5000/restart/30000 | Out-Null
    sc.exe failureflag $ServiceName 1 | Out-Null

    if ($copying) {
        $shell = New-Object -ComObject WScript.Shell
        $link = $shell.CreateShortcut($Shortcut)
        $link.TargetPath = $AppExe
        $link.WorkingDirectory = $InstallDir
        $link.Description = 'Lian Li DM'
        $link.Save()
    }

    Write-Host "Starting $ServiceName"
    Start-Service $ServiceName
    Wait-ServiceStatus 'Running' 30

    if ($SelfTest) {
        Start-Sleep -Seconds 20
        if ((Get-Service $ServiceName).Status -ne 'Running') {
            Show-DaemonLog
            throw "The $ServiceName service stopped by itself within 20 seconds."
        }
        $stopping = Get-Date
        Stop-Service $ServiceName
        Wait-ServiceStatus 'Stopped' 60
        Write-Host ("Self-test: stopped in {0:N1} s" -f ((Get-Date) - $stopping).TotalSeconds)
        Start-Service $ServiceName
        Wait-ServiceStatus 'Running' 30
        Write-Host 'Self-test: started again'
        Start-Sleep -Seconds 5
    }

    Show-DaemonLog
    Write-Host "Installed. $ServiceName is $((Get-Service $ServiceName).Status)."
} catch {
    Write-Host "FAILED: $_"
    throw
} finally {
    if ($Transcript) { Stop-Transcript | Out-Null }
}
