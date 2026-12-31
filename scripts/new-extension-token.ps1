#requires -Version 5.1
<#
.SYNOPSIS
  Mints a host-verified paid-extension license token and signs it with the
  dedicated license key (RSA-3072 PSS/SHA-256, domain DSM-ENTITLEMENT-TOKEN-V1).

.DESCRIPTION
  The token is accepted only by the main application: the extension process
  never receives or validates it. The host checks the pinned license key ring,
  a rotating signature token (DSM-ROT1: delegated key certified by the root
  key, max 400-day lifetime, +/-1 day grace, generation/rotation window),
  device binding, extension id, explicit version-range grant and expiry.
  For paid extensions DSM-ROT1 is mandatory (direct root signatures are
  rejected by the host), expires_at is mandatory and bounded by 400 days.

  Defaults: grant valid 365 days, signing token valid 365 days and rotated
  every 180 days (DSM-ROT1 envelope). The private key stays outside the repo.

  Output (in -OutDir, default dist\tokens which is gitignored):
    <id>.token.json   token claims (exact bytes that were signed)
    <id>.token.sig    DSM-ROT1 rotating-token envelope (required)

  Install in the app: System -> Extensions -> "License token" -> select both
  files, or copy them into <data_dir>\licenses\extensions\<id>.json/.sig.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File scripts\new-extension-token.ps1 `
    -ExtensionId swipe-keypad -MinVersion 0.3.0 -MaxVersion 0.3.99 `
    -Subject "buyer@example.com" -OutDir dist\tokens
#>
param(
    [Parameter(Mandatory = $true)][string]$ExtensionId,
    [string]$MinVersion = '',
    [string]$MaxVersion = '',
    [string]$Plan = 'paid',
    [string]$Subject = 'buyer',
    [string]$LicenseId = '',
    [string]$DeviceThumbprint = '',
    [string]$DeviceInfoPath = '',
    [string]$SecurityExe = '',
    [string]$OutDir = '',
    [int]$ValidDays = 365,
    [int]$RotationDays = 180,
    [string]$SigningKeyPath = '',
    [string]$TokenDir = '',
    [switch]$ForceNewToken
)
$ErrorActionPreference = 'Stop'
$scriptDir = $PSScriptRoot
$root = Split-Path -Parent $scriptDir
. (Join-Path $scriptDir 'signing-common.ps1')

if ($ExtensionId -notmatch '^[a-z0-9][a-z0-9-]{1,31}$') {
    throw "ExtensionId must be 2-32 chars of a-z, 0-9, '-' and start with a letter/digit."
}
$verRe = '^[0-9]+(\.[0-9]+){0,2}(-[0-9A-Za-z.-]+)?$'
foreach ($pair in @(@('MinVersion', $MinVersion), @('MaxVersion', $MaxVersion))) {
    $val = $pair[1]
    if ($val -and ($val -notmatch $verRe)) { throw "$($pair[0]) is not a valid version: $val" }
}
if ($Plan -and ($Plan -notmatch '^[a-z0-9_-]{1,32}$')) { throw "Plan must be 1-32 chars of a-z, 0-9, '_' or '-'." }
if ($Subject.Length -lt 1 -or $Subject.Length -gt 200) { throw 'Subject must be 1-200 characters.' }
if ($ValidDays -lt 1 -or $ValidDays -gt 400) { throw 'ValidDays must be 1..400 (DSM-ROT1 lifetime limit is 400 days).' }
if ($RotationDays -lt 1 -or $RotationDays -gt $ValidDays) { throw 'RotationDays must be 1..ValidDays.' }

# Resolve the device thumbprint (64 hex chars) for device binding.
if (-not $DeviceThumbprint) {
    if (-not $DeviceInfoPath) {
        $tmpInfo = Join-Path $env:TEMP ('dsm-device-info-' + [Guid]::NewGuid().ToString('N').Substring(0, 8) + '.json')
        try {
            if (-not $SecurityExe) {
                foreach ($cand in @(
                    (Join-Path $root 'dist\dsm-security.exe'),
                    (Join-Path $root 'target\x86_64-pc-windows-gnu\release\dsm-security.exe'),
                    (Join-Path $root 'target\release\dsm-security.exe')
                )) {
                    if (Test-Path -LiteralPath $cand -PathType Leaf) { $SecurityExe = $cand; break }
                }
            }
            if (-not $SecurityExe -or -not (Test-Path -LiteralPath $SecurityExe -PathType Leaf)) {
                throw 'dsm-security.exe not found; pass -DeviceThumbprint, -DeviceInfoPath or -SecurityExe.'
            }
            & $SecurityExe device-info --out $tmpInfo | Out-Null
            if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $tmpInfo -PathType Leaf)) {
                throw "dsm-security.exe device-info failed (exit $LASTEXITCODE)."
            }
            $DeviceInfoPath = $tmpInfo
        } catch {
            if (Test-Path -LiteralPath $tmpInfo) { Remove-Item -LiteralPath $tmpInfo -Force -ErrorAction SilentlyContinue }
            throw
        }
    }
    try {
        $info = Get-Content -LiteralPath $DeviceInfoPath -Raw -Encoding UTF8 | ConvertFrom-Json
        $DeviceThumbprint = [string]$info.thumbprint
    } finally {
        if ($tmpInfo -and (Test-Path -LiteralPath $tmpInfo)) { Remove-Item -LiteralPath $tmpInfo -Force -ErrorAction SilentlyContinue }
    }
}
$DeviceThumbprint = $DeviceThumbprint.Trim().ToLowerInvariant()
if ($DeviceThumbprint -notmatch '^[0-9a-f]{64}$') { throw 'DeviceThumbprint must be 64 hex characters (dsm-security.exe device-info).' }

$now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
if (-not $LicenseId) {
    $rnd = [Guid]::NewGuid().ToString('N').Substring(0, 8)
    $LicenseId = "lic_ext_${ExtensionId}_$([DateTimeOffset]::UtcNow.ToString('yyyyMMdd'))_$rnd"
}
if ($LicenseId -notmatch '^[A-Za-z0-9_.:-]{1,128}$') { throw 'LicenseId must be 1-128 safe characters.' }
$nonceBytes = New-Object byte[] 16
$rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
try { $rng.GetBytes($nonceBytes) } finally { $rng.Dispose() }
$nonce = ([BitConverter]::ToString($nonceBytes)).Replace('-', '').ToLowerInvariant()

$grant = [ordered]@{ id = $ExtensionId }
if ($MinVersion) { $grant.min_version = $MinVersion }
if ($MaxVersion) { $grant.max_version = $MaxVersion }
if ($Plan) { $grant.plan = $Plan }

$claims = [ordered]@{
    schema = 1
    license_id = $LicenseId
    subject = $Subject
    entitlements = @($ExtensionId)
    device_thumbprint = $DeviceThumbprint
    issued_at = [long]$now
    expires_at = [long]($now + [long]$ValidDays * 86400)
    nonce = $nonce
    extensions = @($grant)
}
if (-not $OutDir) { $OutDir = (Join-Path $root 'dist\tokens') }
if (-not (Test-Path -LiteralPath $OutDir)) { New-Item -ItemType Directory -Force -Path $OutDir | Out-Null }
$tokenPath = Join-Path $OutDir ("$ExtensionId.token.json")
$sigPath = Join-Path $OutDir ("$ExtensionId.token.sig")
$json = ($claims | ConvertTo-Json -Depth 6 -Compress)
# UTF-8 without BOM; the signature covers these exact bytes.
[System.IO.File]::WriteAllText($tokenPath, $json, (New-Object System.Text.UTF8Encoding($false)))

$signArgs = @{
    TokenPath = $tokenPath
    SigPath = $sigPath
    TokenValidDays = $ValidDays
    TokenRotationDays = $RotationDays
    RequireRotation = $true
}
if ($SigningKeyPath) { $signArgs.SigningKeyPath = $SigningKeyPath }
if ($TokenDir) { $signArgs.TokenDir = $TokenDir }
if ($ForceNewToken) { $signArgs.ForceNewToken = $true }
try {
    & (Join-Path $scriptDir 'sign-license-token.ps1') @signArgs
    $sigHead = [System.IO.File]::ReadAllText($sigPath, [System.Text.Encoding]::UTF8)
    if (-not $sigHead.StartsWith('DSM-ROT1')) { throw 'Signature is not a DSM-ROT1 envelope; paid extension tokens require rotation.' }
} catch {
    Remove-Item -LiteralPath $tokenPath, $sigPath -Force -ErrorAction SilentlyContinue
    throw
}

Write-Host ("Extension token written: {0}" -f $tokenPath)
Write-Host ("Signature written:      {0} (DSM-ROT1 rotating token, valid $ValidDays d, rotate every $RotationDays d)" -f $sigPath)
Write-Host ("Grant: {0} v{1}..{2}, plan {3}, expires {4}" -f $ExtensionId, $(if ($MinVersion) { $MinVersion } else { '*' }), $(if ($MaxVersion) { $MaxVersion } else { '*' }), $(if ($Plan) { $Plan } else { '-' }), ($claims.expires_at))
