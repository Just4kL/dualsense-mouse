#requires -Version 5.1
<#
  Builds dist\DualSenseMouse-<version>-x64.msi with WiX Toolset 3.14 (candle/light).

  The WiX binaries are downloaded once into installer\.tools\wix314 (about 40 MB)
  and cached there; nothing is installed into Windows and no admin rights are
  needed. Usage:
      powershell -ExecutionPolicy Bypass -File installer\build-msi.ps1
      powershell -ExecutionPolicy Bypass -File installer\build-msi.ps1 -Version 0.2.0-alpha.1

  The file name and the app version may be a semver prerelease (0.2.0-alpha.1),
  but WiX / Windows Installer only accepts a numeric ProductVersion
  (major.minor.build), so the MSI uses the numeric core (0.2.0) for ARP while
  the file keeps the full version in its name:
      DualSenseMouse-0.2.0-alpha.1-x64.msi
#>
param(
    [string]$Version = '',
    [string]$OutputDir = ''
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$dist = Join-Path $root 'dist'
$assets = Join-Path $PSScriptRoot 'assets'
$wxs = Join-Path $PSScriptRoot 'DualSenseMouse.wxs'
$obj = Join-Path $PSScriptRoot 'obj'
$toolsRoot = Join-Path $PSScriptRoot '.tools'
$wixDir = Join-Path $toolsRoot 'wix314'
$wixZip = Join-Path $toolsRoot 'wix314-binaries.zip'
$wixUrl = 'https://github.com/wixtoolset/wix3/releases/download/wix3141rtm/wix314-binaries.zip'

if (-not $Version) {
    $cargo = Get-Content (Join-Path $root 'Cargo.toml') -Raw
    if ($cargo -match '(?m)^\s*version\s*=\s*"([^"]+)"') { $Version = $Matches[1] }
    else { throw 'Could not read package version from Cargo.toml; pass -Version.' }
}
if (-not $OutputDir) { $OutputDir = $dist }
# WiX ProductVersion must be numeric (major.minor.build <= 255.255.65535):
# strip a semver prerelease/build suffix for the MSI property, keep the full
# version in the file name.
$msiVersion = ($Version.Trim() -split '[-+]')[0]
if ($msiVersion -notmatch '^\d+\.\d+\.\d+$') {
    throw "MSI ProductVersion must be numeric major.minor.build; got '$Version' (core '$msiVersion')."
}
New-Item -ItemType Directory -Force -Path $OutputDir | Out-Null
New-Item -ItemType Directory -Force -Path $obj | Out-Null

# Required payload files (never glob dist\*: it may contain unrelated files).
# RC9.2: single payload list, also verified against the UpgradeDlg text in the
# WXS so the replaced-files list shown on upgrade cannot drift from the
# payload the MSI really installs.
$payloadFiles = @('DualSenseMouse.exe', 'DualSenseMouse.exe.sig', 'dsm-security.exe', 'dsm-security.sig', 'doom.exe', 'doom1.wad')
foreach ($f in $payloadFiles) {
    $p = Join-Path $dist $f
    if (-not (Test-Path $p)) { throw "Missing payload file: $p (build the app/DOOM first)." }
}
$wxsText = Get-Content -LiteralPath $wxs -Raw -Encoding UTF8
if ($wxsText -notmatch '(?s)<Dialog Id="UpgradeDlg".*?</Dialog>') { throw 'UpgradeDlg dialog is missing in DualSenseMouse.wxs.' }
$upgradeDlgText = $Matches[0]
foreach ($f in $payloadFiles) {
    if ($upgradeDlgText.IndexOf($f, [System.StringComparison]::OrdinalIgnoreCase) -lt 0) {
        throw "UpgradeDlg does not list payload file '$f' - update the replaced-files list in DualSenseMouse.wxs."
    }
}
$icon = Join-Path $assets 'dsm.ico'
if (-not (Test-Path $icon)) { throw "Missing installer icon: $icon" }

if (-not (Test-Path (Join-Path $wixDir 'candle.exe'))) {
    New-Item -ItemType Directory -Force -Path $toolsRoot | Out-Null
    if (-not (Test-Path $wixZip)) {
        Write-Host "Downloading WiX Toolset 3.14 binaries..."
        $curl = Join-Path $env:SystemRoot 'System32\curl.exe'
        if (Test-Path $curl) {
            & $curl -L --fail --silent --show-error -o $wixZip $wixUrl
            if ($LASTEXITCODE -ne 0) { throw "curl failed with exit code $LASTEXITCODE" }
        } else {
            $old = $ProgressPreference; $ProgressPreference = 'SilentlyContinue'
            Invoke-WebRequest -UseBasicParsing -Uri $wixUrl -OutFile $wixZip
            $ProgressPreference = $old
        }
    }
    Write-Host "Extracting WiX Toolset..."
    Expand-Archive -Path $wixZip -DestinationPath $wixDir -Force
}
$candle = Join-Path $wixDir 'candle.exe'
$light = Join-Path $wixDir 'light.exe'
if (-not (Test-Path $candle) -or -not (Test-Path $light)) {
    throw "WiX Toolset is incomplete in $wixDir (delete installer\.tools and retry)."
}

$msiName = "DualSenseMouse-$Version-x64.msi"
$msi = Join-Path $OutputDir $msiName
$wixobj = Join-Path $obj 'DualSenseMouse.wixobj'

& $candle -nologo -arch x64 -ext WixUIExtension `
    "-dDistDir=$dist" "-dProductVersion=$msiVersion" "-dFullVersion=$Version" "-dIconFile=$icon" `
    -out $wixobj $wxs
if ($LASTEXITCODE -ne 0) { throw "candle failed with exit code $LASTEXITCODE" }

# Benign per-user / shortcut-reference ICE notices are silenced so real issues stand out.
& $light -nologo -ext WixUIExtension -cultures:ru-ru -sice:ICE61 -sice:ICE69 -sice:ICE91 -out $msi $wixobj
if ($LASTEXITCODE -ne 0) { throw "light failed with exit code $LASTEXITCODE" }

# Keep debug symbols out of the distribution folder.
$wixpdb = [System.IO.Path]::ChangeExtension($msi, '.wixpdb')
if (Test-Path $wixpdb) { Move-Item $wixpdb (Join-Path $obj 'DualSenseMouse.wixpdb') -Force }

$item = Get-Item $msi
Write-Host ("MSI built: {0} ({1:N0} bytes; ProductVersion {2}, file version {3})" -f $item.FullName, $item.Length, $msiVersion, $Version)
