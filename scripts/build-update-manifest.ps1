#requires -Version 5.1
<#
.SYNOPSIS
  Builds dist\update-manifest.json and the module zip assets for modular auto-updates.

.DESCRIPTION
  This script does NOT build the app/extension/driver. It packages the already
  built artifacts and writes the manifest that the application's updater reads
  from the "update-manifest.json" asset of a GitHub Release:

    dist\DualSenseMouse-<version>-x64.msi    -> module "app"       (must exist)
    dist\swipe-keypad-<ext version>.zip      -> module "swipe-keypad"
    dist\dsmvmouse-<driver version>.zip      -> module "hid-driver"
    dist\update-manifest.json                -> upload as a release asset
    dist\update-manifest.json.sig            -> mandatory RSA-3072 PSS signature asset

  Before signing the manifest this script verifies that dist\DualSenseMouse.exe,
  dist\dsm-security.exe and their .sig files were signed by scripts\
  sign-release-binaries.ps1 with the same pinned key. Unsigned/modified
  binaries are rejected.

  Versions are read from Cargo.toml, dist\extensions\swipe-keypad\extension.json
  and driver\vmouse\x64\Release\dsmvmouse.inf. Changelog entries come from
  release\update-changelog.json; every current version must have an entry there.

  Typical release sequence:
    cargo build --release
    copy target\x86_64-pc-windows-gnu\release\dualsense-mouse.exe dist\DualSenseMouse.exe
    copy target\x86_64-pc-windows-gnu\release\dsm-security.exe dist\dsm-security.exe
    powershell -File scripts\sign-release-binaries.ps1
    powershell -File extensions\swipe-keypad\build.ps1
    powershell -File installer\build-msi.ps1
    powershell -File scripts\build-update-manifest.ps1
    gh release create v<version> --prerelease dist\update-manifest.json dist\update-manifest.json.sig `
       dist\DualSenseMouse-<version>-x64.msi dist\swipe-keypad-<ext>.zip dist\dsmvmouse-<driver>.zip `
       dist\DualSenseMouse-<version>-win64.zip dist\SHA256SUMS.txt
#>
param(
    [string]$Version = '',
    [string]$DistDir = '',
    [string]$ChangelogPath = '',
    [string]$SigningKeyPath = '',
    [switch]$SkipModuleZips
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $DistDir) { $DistDir = Join-Path $root 'dist' }
if (-not $ChangelogPath) { $ChangelogPath = Join-Path $root 'release\update-changelog.json' }
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
. (Join-Path $PSScriptRoot 'signing-common.ps1')
$SigningKeyPath = Resolve-UpdateSigningKeyPath $SigningKeyPath
$signingRsa = Import-UpdateSigningKey $SigningKeyPath

function Assert-SignedBinary([string]$ExeName, [string]$Domain) {
    $exe = Join-Path $DistDir $ExeName
    $sigName = if ($ExeName -eq 'dsm-security.exe') { 'dsm-security.sig' } else { "$ExeName.sig" }
    $sig = Join-Path $DistDir $sigName
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw "Missing release binary: $exe" }
    if (-not (Test-Path -LiteralPath $sig -PathType Leaf)) { throw "Missing signature: $sig (run scripts\sign-release-binaries.ps1)" }
    $data = [System.IO.File]::ReadAllBytes($exe)
    $sigData = [System.IO.File]::ReadAllBytes($sig)
    if (-not (Test-UpdateSignature $signingRsa $Domain $data $sigData)) {
        throw "$ExeName signature is invalid or stale (run scripts\sign-release-binaries.ps1, then rebuild MSI/portable zip)"
    }
}
try {
    Assert-SignedBinary 'DualSenseMouse.exe' 'DSM-APP-EXECUTABLE-V1'
    Assert-SignedBinary 'dsm-security.exe' 'DSM-SECURITY-MODULE-V1'
} catch {
    $signingRsa.Dispose()
    throw
}

function Read-JsonFile([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { throw "JSON file not found: $Path" }
    return (Get-Content -LiteralPath $Path -Raw -Encoding UTF8 | ConvertFrom-Json)
}
function Write-Utf8NoBom([string]$Path, [string]$Text) {
    [System.IO.File]::WriteAllText($Path, $Text, $utf8NoBom)
}
function Get-Sha256([string]$Path) {
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}
if (-not $Version) {
    $cargo = Get-Content -LiteralPath (Join-Path $root 'Cargo.toml') -Raw -Encoding UTF8
    if ($cargo -match '(?m)^\s*version\s*=\s*"([^"]+)"') { $Version = $Matches[1] }
    else { throw 'Could not read package version from Cargo.toml; pass -Version.' }
}

$extSrcDir = Join-Path $root 'dist\extensions\swipe-keypad'
$extManifestPath = Join-Path $extSrcDir 'extension.json'
$extManifest = Read-JsonFile $extManifestPath
$extVersion = [string]$extManifest.version
if (-not $extVersion) { throw "Missing version in $extManifestPath" }
$extMinApp = if ($extManifest.min_app) { [string]$extManifest.min_app } else { $null }

$driverSrcDir = Join-Path $root 'driver\vmouse\x64\Release'
$infPath = Join-Path $driverSrcDir 'dsmvmouse.inf'
if (-not (Test-Path -LiteralPath $infPath)) { throw "Missing driver INF: $infPath" }
$infText = Get-Content -LiteralPath $infPath -Raw -Encoding UTF8
if ($infText -notmatch 'DriverVer\s*=\s*[^,\r\n]+,\s*([0-9]+(?:\.[0-9]+){1,3})') {
    throw "Could not parse DriverVer from $infPath"
}
$driverFull = $Matches[1]
$driverVersion = $driverFull
$dparts = $driverFull.Split('.')
if ($dparts.Count -eq 4 -and $dparts[3] -eq '0') {
    $driverVersion = ($dparts[0..2] -join '.')
}

$extZip = Join-Path $DistDir "swipe-keypad-$extVersion.zip"
$drvZip = Join-Path $DistDir "dsmvmouse-$driverVersion.zip"
if (-not $SkipModuleZips) {
    if (-not (Test-Path -LiteralPath $DistDir)) { New-Item -ItemType Directory -Force -Path $DistDir | Out-Null }
    if (Test-Path -LiteralPath $extZip) { Remove-Item -LiteralPath $extZip -Force }
    $extFiles = @('swipe-keypad.exe', 'extension.json', 'model.json', 'lexicon.bin') | ForEach-Object { Join-Path $extSrcDir $_ }
    foreach ($p in $extFiles) { if (-not (Test-Path -LiteralPath $p -PathType Leaf)) { throw "Missing extension file: $p" } }
    Compress-Archive -LiteralPath $extFiles -DestinationPath $extZip -CompressionLevel Optimal

    if (Test-Path -LiteralPath $drvZip) { Remove-Item -LiteralPath $drvZip -Force }
    $drvFiles = @('dsmvmouse.inf', 'dsmvmouse.dll', 'dsmvmouse.cat') | ForEach-Object { Join-Path $driverSrcDir $_ }
    foreach ($p in $drvFiles) { if (-not (Test-Path -LiteralPath $p -PathType Leaf)) { throw "Missing driver package file: $p" } }
    Compress-Archive -LiteralPath $drvFiles -DestinationPath $drvZip -CompressionLevel Optimal
}
foreach ($z in @($extZip, $drvZip)) {
    if (-not (Test-Path -LiteralPath $z -PathType Leaf)) { throw "Missing module archive: $z (omit -SkipModuleZips or build it first)" }
}

$appMsi = Join-Path $DistDir "DualSenseMouse-$Version-x64.msi"
if (-not (Test-Path -LiteralPath $appMsi -PathType Leaf)) {
    throw "Missing app MSI: $appMsi. Build it first with installer\build-msi.ps1 (or pass -Version matching the existing MSI)."
}

$changelog = Read-JsonFile $ChangelogPath
if (-not $changelog.modules) { throw "Missing modules in $ChangelogPath" }
function Get-ModuleChangelog([string]$Id, [string]$CurrentVersion) {
    $prop = $changelog.modules.PSObject.Properties[$Id]
    if (-not $prop) { throw "No changelog section '$Id' in $ChangelogPath" }
    $entries = @($prop.Value)
    if ($entries.Count -eq 0) { throw "Changelog for '$Id' is empty" }
    $found = $false
    foreach ($e in $entries) {
        if ([string]$e.version -eq $CurrentVersion) {
            if (-not $e.notes -or @($e.notes).Count -eq 0) { throw "Changelog entry $Id $CurrentVersion has no notes" }
            $found = $true
        }
    }
    if (-not $found) { throw "No changelog entry for $Id version $CurrentVersion in $ChangelogPath (add notes before releasing)" }
    return $entries
}

function New-ModuleEntry([string]$Id, [string]$Ver, [string]$AssetPath, [string]$MinApp) {
    $item = Get-Item -LiteralPath $AssetPath
    $ch = @(Get-ModuleChangelog $Id $Ver)
    $entry = [ordered]@{
        version   = $Ver
        asset     = $item.Name
        sha256    = (Get-Sha256 $AssetPath)
        size      = [int64]$item.Length
        changelog = $ch
    }
    if ($MinApp) { $entry['min_app'] = $MinApp }
    return $entry
}

$modules = [ordered]@{
    'app'          = (New-ModuleEntry 'app' $Version $appMsi $null)
    'swipe-keypad' = (New-ModuleEntry 'swipe-keypad' $extVersion $extZip $extMinApp)
    'hid-driver'   = (New-ModuleEntry 'hid-driver' $driverVersion $drvZip $null)
}
$manifest = [ordered]@{
    schema  = 1
    modules = $modules
}
$json = ($manifest | ConvertTo-Json -Depth 12)
$manifestPath = Join-Path $DistDir 'update-manifest.json'
Write-Utf8NoBom $manifestPath ($json + "`n")
$manifestBytes = [System.IO.File]::ReadAllBytes($manifestPath)
$sig = Sign-UpdateData $signingRsa 'DSM-UPDATE-MANIFEST-V1' $manifestBytes
$sigPath = Join-Path $DistDir 'update-manifest.json.sig'
[System.IO.File]::WriteAllBytes($sigPath, $sig)
if (-not (Test-UpdateSignature $signingRsa 'DSM-UPDATE-MANIFEST-V1' $manifestBytes ([System.IO.File]::ReadAllBytes($sigPath)))) {
    $signingRsa.Dispose()
    throw 'Internal error: manifest signature verification failed'
}
$signingRsa.Dispose()

# Update SHA256SUMS.txt for the release assets that exist (portable zip is optional).
$sums = New-Object System.Collections.Generic.List[string]
$assetNames = @(
    "DualSenseMouse-$Version-win64.zip",
    "DualSenseMouse-$Version-x64.msi",
    "swipe-keypad-$extVersion.zip",
    "dsmvmouse-$driverVersion.zip",
    'update-manifest.json',
    'update-manifest.json.sig'
)
foreach ($n in $assetNames) {
    $p = Join-Path $DistDir $n
    if (Test-Path -LiteralPath $p -PathType Leaf) {
        $sums.Add(((Get-Sha256 $p) + '  ' + $n))
    }
}
Write-Utf8NoBom (Join-Path $DistDir 'SHA256SUMS.txt') (($sums -join "`n") + "`n")

Write-Host "Update manifest built and signed: $manifestPath (+ update-manifest.json.sig)"
Write-Host ("  app          {0}  {1}  {2:N0} bytes" -f $Version, $modules['app'].sha256.Substring(0, 16), $modules['app'].size)
Write-Host ("  swipe-keypad {0}  {1}  {2:N0} bytes" -f $extVersion, $modules['swipe-keypad'].sha256.Substring(0, 16), $modules['swipe-keypad'].size)
Write-Host ("  hid-driver   {0}  {1}  {2:N0} bytes" -f $driverVersion, $modules['hid-driver'].sha256.Substring(0, 16), $modules['hid-driver'].size)
Write-Host "Upload update-manifest.json and all assets listed in it to the GitHub Release for tag v$Version."
