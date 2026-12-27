<#
.SYNOPSIS
    Builds the Lian Li DM setup program.

.DESCRIPTION
    Stages the daemon, the app, the FFmpeg files they load, the license
    notices and the service scripts, draws the wizard artwork from the app
    icon, then compiles lian-li-dm.iss with Inno Setup 6. Build the programs
    first:

        cargo build --release -p lianli-daemon -p lianli-gui

.PARAMETER FfmpegBin
    The "bin" folder of the FFmpeg shared build the programs were built
    against. Its parent folder must hold that build's LICENSE file, which is
    shipped with the installer.

.PARAMETER Source
    Folder holding lianli-daemon.exe and lianli-gui.exe. Defaults to
    target\release.

.PARAMETER OutputDir
    Where the setup program is written. Defaults to target\installer.

.PARAMETER Iscc
    Path to ISCC.exe when Inno Setup is not in one of its usual folders.
#>
param(
    [Parameter(Mandatory)] [string] $FfmpegBin,
    [string] $Source,
    [string] $OutputDir,
    [string] $Iscc
)

$ErrorActionPreference = 'Stop'

$Repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
if (-not $Source) { $Source = Join-Path $Repo 'target\release' }
if (-not $OutputDir) { $OutputDir = Join-Path $Repo 'target\installer' }

if (-not $Iscc) {
    $Iscc = @(
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'),
        (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe')
    ) | Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $Iscc) {
        throw 'Inno Setup 6 was not found. Install it (winget install JRSoftware.InnoSetup) or pass -Iscc.'
    }
}

foreach ($file in 'lianli-daemon.exe', 'lianli-gui.exe') {
    if (-not (Test-Path (Join-Path $Source $file))) { throw "$file was not found in $Source." }
}
if (-not (Test-Path (Join-Path $FfmpegBin 'ffmpeg.exe'))) { throw "ffmpeg.exe was not found in $FfmpegBin." }
$FfmpegRoot = Split-Path (Resolve-Path $FfmpegBin).Path -Parent
$FfmpegLicense = Join-Path $FfmpegRoot 'LICENSE'
if (-not (Test-Path $FfmpegLicense)) {
    throw "No LICENSE file beside $FfmpegBin. The installer must ship the license of the FFmpeg build it carries."
}

$manifest = Get-Content (Join-Path $Repo 'Cargo.toml') -Raw
if ($manifest -notmatch '(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') {
    throw 'Could not read the version from Cargo.toml.'
}
$Version = $Matches[1]
# Windows file version fields take numbers only: the original app's three, then this
# port's own revision, which is the 2 of 1.4.1-Win.2 and 0 for a version without one.
$Base, $Label = $Version -split '-', 2
$Revision = if ($Label -match '\.(\d+)$') { $Matches[1] } else { '0' }
$NumericVersion = "$Base.$Revision"

$Stage = Join-Path $OutputDir 'stage'
if (Test-Path $Stage) { Remove-Item $Stage -Recurse -Force }
$app, $licenses, $scripts, $art = 'app', 'licenses', 'scripts', 'art' | ForEach-Object {
    (New-Item -ItemType Directory -Path (Join-Path $Stage $_) -Force).FullName
}

Copy-Item (Join-Path $Source 'lianli-daemon.exe'), (Join-Path $Source 'lianli-gui.exe') $app
Get-ChildItem $FfmpegBin -File |
    Where-Object { $_.Extension -eq '.dll' -or $_.Name -in 'ffmpeg.exe', 'ffprobe.exe' } |
    Copy-Item -Destination $app

Copy-Item (Join-Path $Repo 'LICENSE') (Join-Path $licenses 'LICENSE.txt')
Copy-Item (Join-Path $PSScriptRoot 'THIRD-PARTY.txt') $licenses
Copy-Item $FfmpegLicense (Join-Path $licenses 'FFmpeg-LICENSE.txt')
$ffmpegReadme = Join-Path $FfmpegRoot 'README.txt'
if (Test-Path $ffmpegReadme) { Copy-Item $ffmpegReadme (Join-Path $licenses 'FFmpeg-README.txt') }
Copy-Item (Join-Path $Repo 'crates\lianli-shared\vendor\pawnio\COPYING') (Join-Path $licenses 'PawnIO-LICENSE.txt')

Copy-Item (Join-Path $PSScriptRoot 'install-service.ps1'), (Join-Path $PSScriptRoot 'uninstall-service.ps1') $scripts

$icons = Join-Path $Repo 'crates\lianli-gui\src-tauri\icons'
Copy-Item (Join-Path $icons 'icon.ico') $art

Add-Type -AssemblyName System.Drawing
$icon = [System.Drawing.Image]::FromFile((Join-Path $icons 'icon.png'))
try {
    function New-Canvas([int] $Width, [int] $Height) {
        $bitmap = New-Object System.Drawing.Bitmap $Width, $Height
        $bitmap.SetResolution(96, 96)
        $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
        $graphics.SmoothingMode = 'AntiAlias'
        $graphics.InterpolationMode = 'HighQualityBicubic'
        $graphics.TextRenderingHint = 'AntiAliasGridFit'
        $bitmap, $graphics
    }

    # Twice the wizard's base sizes (58 and 164x314), so it stays sharp on scaled displays.
    $small, $graphics = New-Canvas 116 116
    $graphics.DrawImage($icon, 0, 0, 116, 116)
    $graphics.Dispose()
    $small.Save((Join-Path $art 'small.png'), [System.Drawing.Imaging.ImageFormat]::Png)
    $small.Dispose()

    $large, $graphics = New-Canvas 328 628
    $area = New-Object System.Drawing.Rectangle 0, 0, 328, 628
    $top = [System.Drawing.Color]::FromArgb(28, 36, 48)
    $bottom = [System.Drawing.Color]::FromArgb(12, 15, 20)
    $gradient = New-Object System.Drawing.Drawing2D.LinearGradientBrush $area, $top, $bottom, 90.0
    $graphics.FillRectangle($gradient, $area)
    $graphics.DrawImage($icon, 84, 150, 160, 160)
    $centered = New-Object System.Drawing.StringFormat
    $centered.Alignment = 'Center'
    $title = New-Object System.Drawing.Font 'Segoe UI Semibold', 34, ([System.Drawing.FontStyle]::Regular), ([System.Drawing.GraphicsUnit]::Pixel)
    $detail = New-Object System.Drawing.Font 'Segoe UI', 18, ([System.Drawing.FontStyle]::Regular), ([System.Drawing.GraphicsUnit]::Pixel)
    $muted = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(150, 165, 185))
    $graphics.DrawString('Lian Li DM', $title, [System.Drawing.Brushes]::White, (New-Object System.Drawing.RectangleF 0, 336, 328, 50), $centered)
    $graphics.DrawString("Version $Version", $detail, $muted, (New-Object System.Drawing.RectangleF 0, 388, 328, 30), $centered)
    $graphics.Dispose()
    $large.Save((Join-Path $art 'large.png'), [System.Drawing.Imaging.ImageFormat]::Png)
    $large.Dispose()
}
finally {
    $icon.Dispose()
}

Write-Host "Building the setup program for version $Version"
& $Iscc "/DAppVersion=$Version" "/DAppNumericVersion=$NumericVersion" "/DStage=$Stage" "/O$OutputDir" /Qp (Join-Path $PSScriptRoot 'lian-li-dm.iss')
if ($LASTEXITCODE -ne 0) { throw "Inno Setup failed with exit code $LASTEXITCODE." }

$setup = Get-Item (Join-Path $OutputDir "LianLiDM-Setup-$Version.exe")
$hash = (Get-FileHash $setup.FullName -Algorithm SHA256).Hash
Write-Host ('{0}  {1:N1} MB' -f $setup.FullName, ($setup.Length / 1MB))
Write-Host "SHA256 $hash"
