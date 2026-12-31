#requires -Version 5.1
<#
.SYNOPSIS
  Builds dist\update-manifest.json and the module zip assets for modular auto-updates.

.DESCRIPTION
  This script does NOT build the app/extension/driver. It packages the already
  built artifacts and writes the manifest that the application's updater reads
  from the "update-manifest.json" asset of a GitHub Release:

    dist\DualSenseMouse-<version>-x64.msi    -> module "app"       (must exist)
    dist\extensions\<id>\extension.json      -> module "<id>"      (every extension folder)
    dist\<id>-<ext version>.zip              -> built flat from extension.json "package"
    dist\dsmvmouse-<driver version>.zip      -> module "hid-driver"  (only with -IncludeDriver;
                                                the driver is released separately on branch
                                                extensions/driver and is excluded by default)
    dist\update-manifest.json                -> upload as a release asset
    dist\update-manifest.json.sig            -> mandatory RSA-3072 PSS signature asset

  Before signing the manifest this script verifies that dist\DualSenseMouse.exe,
  dist\dsm-security.exe and their .sig files were signed by scripts\
  sign-release-binaries.ps1 with the same pinned key. Unsigned/modified
  binaries are rejected.

  Extension modules are discovered from dist\extensions\* (no extension id is
  hardcoded): Swipe-KeyPad, STT and future extensions are packaged automatically.
  Versions are read from Cargo.toml, each dist\extensions\<id>\extension.json
  and driver\vmouse\x64\Release\dsmvmouse.inf. Changelog entries come from
  release\update-changelog.json; every current module version must have an
  entry there.

  Typical release sequence:
    cargo build --release
    copy target\x86_64-pc-windows-gnu\release\dualsense-mouse.exe dist\DualSenseMouse.exe
    copy target\x86_64-pc-windows-gnu\release\dsm-security.exe dist\dsm-security.exe
    powershell -File scripts\sign-release-binaries.ps1
    powershell -File extensions\swipe-keypad\build.ps1
    powershell -File extensions\stt\fetch-models.ps1 ; extensions\stt\build.ps1
    powershell -File installer\build-msi.ps1
    powershell -File scripts\build-update-manifest.ps1
    gh release create v<version> --prerelease dist\update-manifest.json dist\update-manifest.json.sig `
       dist\DualSenseMouse-<version>-x64.msi dist\swipe-keypad-<ext>.zip dist\stt-<ext>.zip `
       dist\dsmvmouse-<driver>.zip dist\DualSenseMouse-<version>-win64.zip dist\SHA256SUMS.txt
#>
param(
    [string]$Version = '',
    [string]$DistDir = '',
    [string]$ChangelogPath = '',
    [string]$SigningKeyPath = '',
    [ValidateSet('direct', 'free', 'shareware', 'steam')]
    [string]$Edition = 'direct',
    [switch]$SkipModuleZips,
    [switch]$IncludeDriver,
    [switch]$RawSignature,
    [string]$TokenDir = '',
    [switch]$NoTokenRotation,
    [int]$TokenValidDays = 0,
    [int]$TokenRotationDays = 0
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
    if (-not (Test-EnvelopeSignatureWithRotation $signingRsa 'update' $Domain $data $sigData)) {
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

if (-not (Test-Path -LiteralPath $DistDir)) { New-Item -ItemType Directory -Force -Path $DistDir | Out-Null }

function New-FlatZip([string[]]$Files, [string]$ZipPath) {
    $zipDir = Split-Path -Parent $ZipPath
    if (-not (Test-Path -LiteralPath $zipDir)) { New-Item -ItemType Directory -Force -Path $zipDir | Out-Null }
    if (Test-Path -LiteralPath $ZipPath) { Remove-Item -LiteralPath $ZipPath -Force }
    $stage = Join-Path $env:TEMP ("dsm-pkg-" + [Guid]::NewGuid().ToString('N').Substring(0, 8))
    New-Item -ItemType Directory -Force -Path $stage | Out-Null
    try {
        foreach ($src in $Files) {
            if (-not (Test-Path -LiteralPath $src -PathType Leaf)) { throw "Missing package file: $src" }
            Copy-Item -LiteralPath $src -Destination (Join-Path $stage (Split-Path -Leaf $src)) -Force
        }
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [IO.Compression.ZipFile]::CreateFromDirectory($stage, $ZipPath, [IO.Compression.CompressionLevel]::Optimal, $false)
    } finally {
        Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
    }
}

# Extension modules are discovered from dist\extensions\*\extension.json: no
# extension id is hardcoded here. Each manifest lists its package files in
# `package` (relative to its dist folder); future extensions work unchanged.
$extRoot = Join-Path $root 'dist\extensions'
$extDirs = @(Get-ChildItem -LiteralPath $extRoot -Directory -ErrorAction SilentlyContinue | Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName 'extension.json') -PathType Leaf } | Sort-Object Name)
if ($extDirs.Count -eq 0) { throw "No extension packages found under $extRoot" }
$exts = @()
foreach ($d in $extDirs) {
    $extManifestPath = Join-Path $d.FullName 'extension.json'
    $extManifest = Read-JsonFile $extManifestPath
    $eid = [string]$extManifest.id
    $ever = [string]$extManifest.version
    if (-not $eid -or -not $ever) { throw "Missing id/version in $extManifestPath" }
    if ($d.Name -ne $eid) { throw "Extension folder '$($d.Name)' does not match manifest id '$eid'" }
    $ename = if ($extManifest.name) { [string]$extManifest.name } else { $eid }
    $emin = if ($extManifest.min_app) { [string]$extManifest.min_app } else { $null }
    $pkg = @($extManifest.package)
    if ($pkg.Count -eq 0) {
        $pkg = @(Get-ChildItem -LiteralPath $d.FullName -File | Where-Object { $_.Extension -ne '.zip' } | ForEach-Object { $_.Name })
    }
    $exts += [pscustomobject]@{
        Id      = $eid
        Name    = $ename
        Version = $ever
        MinApp  = $emin
        Dir     = $d.FullName
        Files   = $pkg
        Zip     = (Join-Path $DistDir "$eid-$ever.zip")
    }
}

# Driver module: off by default. The HID driver is released separately on
# branch `extensions/driver`; pass -IncludeDriver only when building the
# driver release line.
$drvZip = $null
$driverVersion = $null
if ($IncludeDriver) {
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
    $drvZip = Join-Path $DistDir "dsmvmouse-$driverVersion.zip"
}

if (-not $SkipModuleZips) {
    foreach ($e in $exts) {
        $files = @($e.Files | ForEach-Object { Join-Path $e.Dir $_ })
        New-FlatZip $files $e.Zip
    }
    if ($IncludeDriver) {
        $drvFiles = @('dsmvmouse.inf', 'dsmvmouse.dll', 'dsmvmouse.cat') | ForEach-Object { Join-Path $driverSrcDir $_ }
        New-FlatZip $drvFiles $drvZip
    }
}
$moduleZips = @($exts | ForEach-Object { $_.Zip })
if ($IncludeDriver) { $moduleZips += $drvZip }
foreach ($z in $moduleZips) {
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

function New-ModuleEntry([string]$Id, [string]$Ver, [string]$AssetPath, [string]$MinApp, [string]$Title) {
    $item = Get-Item -LiteralPath $AssetPath
    $ch = @(Get-ModuleChangelog $Id $Ver)
    $entry = [ordered]@{
        version   = $Ver
        asset     = $item.Name
        sha256    = (Get-Sha256 $AssetPath)
        size      = [int64]$item.Length
        changelog = $ch
    }
    if ($Title) { $entry['title'] = $Title }
    if ($MinApp) { $entry['min_app'] = $MinApp }
    return $entry
}

$modules = [ordered]@{}
$modules['app'] = (New-ModuleEntry 'app' $Version $appMsi $null $null)
foreach ($e in $exts) {
    $modules[$e.Id] = (New-ModuleEntry $e.Id $e.Version $e.Zip $e.MinApp $e.Name)
}
if ($IncludeDriver) {
    $modules['hid-driver'] = (New-ModuleEntry 'hid-driver' $driverVersion $drvZip $null $null)
}
$manifest = [ordered]@{
    schema  = 1
    edition = $Edition
    modules = $modules
}
$json = ($manifest | ConvertTo-Json -Depth 12)
$manifestPath = Join-Path $DistDir 'update-manifest.json'
Write-Utf8NoBom $manifestPath ($json + "`n")
$manifestBytes = [System.IO.File]::ReadAllBytes($manifestPath)
$sigPath = Join-Path $DistDir 'update-manifest.json.sig'
$rotated = $false
if ($RawSignature) {
    # Legacy raw 384-byte RSA-PSS signature: accepted by both old (<= rc9.7)
    # and current clients; used for public GitHub releases.
    $sig = Sign-UpdateData $signingRsa 'DSM-UPDATE-MANIFEST-V1' $manifestBytes
    [System.IO.File]::WriteAllBytes($sigPath, $sig)
    if (-not (Test-UpdateSignature $signingRsa 'DSM-UPDATE-MANIFEST-V1' $manifestBytes $sig)) {
        $signingRsa.Dispose()
        throw 'Internal error: raw manifest signature verification failed'
    }
    Write-Host ("Update manifest signed with raw 384-byte signature, key id: {0}" -f (Get-SigningKeyId $signingRsa 'update'))
} else {
    if (-not $NoTokenRotation) {
        $rotated = Sign-ArtifactWithRotatingToken -Path $sigPath -Role 'update' -Domain 'DSM-UPDATE-MANIFEST-V1' -Data $manifestBytes -RootKeyPath $SigningKeyPath -TokenDir $TokenDir -ValidDays $TokenValidDays -RotationDays $TokenRotationDays
    }
    if ($rotated) {
        $envSig = [System.IO.File]::ReadAllBytes($sigPath)
        if (-not (Test-EnvelopeSignatureWithRotation $signingRsa 'update' 'DSM-UPDATE-MANIFEST-V1' $manifestBytes $envSig)) {
            $signingRsa.Dispose()
            throw 'Internal error: rotating manifest signature verification failed'
        }
    } else {
        $sig = Sign-UpdateData $signingRsa 'DSM-UPDATE-MANIFEST-V1' $manifestBytes
        Write-UpdateSignatureFile $sigPath $signingRsa 'update' $sig
        if (-not (Test-UpdateSignature $signingRsa 'DSM-UPDATE-MANIFEST-V1' $manifestBytes $sig)) {
            $signingRsa.Dispose()
            throw 'Internal error: manifest signature verification failed'
        }
        Write-Host ("Update manifest signing key id: {0}" -f (Get-SigningKeyId $signingRsa 'update'))
    }
}
$signingRsa.Dispose()

# Update SHA256SUMS.txt for the release assets that exist (portable zip is optional).
$sums = New-Object System.Collections.Generic.List[string]
$assetNames = @("DualSenseMouse-$Version-win64.zip", "DualSenseMouse-$Version-x64.msi")
foreach ($e in $exts) { $assetNames += (Split-Path -Leaf $e.Zip) }
if ($IncludeDriver) { $assetNames += "dsmvmouse-$driverVersion.zip" }
$assetNames += @('update-manifest.json', 'update-manifest.json.sig')
foreach ($n in $assetNames) {
    $p = Join-Path $DistDir $n
    if (Test-Path -LiteralPath $p -PathType Leaf) {
        $sums.Add(((Get-Sha256 $p) + '  ' + $n))
    }
}
Write-Utf8NoBom (Join-Path $DistDir 'SHA256SUMS.txt') (($sums -join "`n") + "`n")

Write-Host "Update manifest built and signed: $manifestPath (+ update-manifest.json.sig)"
foreach ($k in $modules.Keys) {
    $m = $modules[$k]
    Write-Host ("  {0,-14} {1,-10} {2}  {3:N0} bytes" -f $k, $m.version, $m.sha256.Substring(0, 16), $m.size)
}
Write-Host "Upload update-manifest.json and all assets listed in it to the GitHub Release for tag v$Version."
