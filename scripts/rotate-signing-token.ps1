#requires -Version 5.1
<#
.SYNOPSIS
  Manages the rotating signing token (DSM-ROT1) for the update/license key.

.DESCRIPTION
  The pinned RSA-3072 root key (outside the repository) certifies short-lived
  RSA-3072 signing tokens. Release scripts (build-update-manifest.ps1,
  sign-release-binaries.ps1, sign-license-token.ps1) call the same rotation
  logic automatically: a fresh token is created every RotationDays (14 days
  for updates, 180 for licenses) and stays valid for ValidDays (30 / 365),
  so the previous token remains accepted until its valid_until (overlap like
  adjacent TOTP steps). The app verifies the embedded certificate with the
  pinned root key and enforces the validity window +/- 1 day clock skew.

  Token file (private key included, ACL-restricted): outside the repository in
  %LOCALAPPDATA%\DualSenseMouse\release-signing\tokens\<role>-token.json.
  Use -Status to print the active token, its remaining validity and when the
  next rotation is due.

.EXAMPLE
  powershell -File scripts\rotate-signing-token.ps1 -Status
  powershell -File scripts\rotate-signing-token.ps1 -Role update -ForceNew
#>
param(
    [ValidateSet('update', 'license')][string]$Role = 'update',
    [int]$ValidDays = 0,
    [int]$RotationDays = 0,
    [string]$TokenDir = '',
    [string]$RootKeyPath = '',
    [switch]$ForceNew,
    [switch]$Status
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'signing-common.ps1')

if ($Status) {
    $path = Get-RotationTokenPath $Role $TokenDir
    $tok = Read-RotationTokenFile $path
    if (-not $tok) {
        Write-Host ("No active rotation token for role {0} ({1})" -f $Role, $path)
        exit 1
    }
    $now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    $left = [math]::Round(([long]$tok.valid_until_unix - $now) / 86400.0, 2)
    $age = [math]::Round(($now - [long]$tok.issued_unix) / 86400.0, 2)
    $due = [math]::Round(([long]$tok.rotation_days) - $age, 2)
    Write-Host ("Role: {0}" -f $tok.role)
    Write-Host ("Token id: {0}" -f $tok.token_id)
    Write-Host ("Generation: {0}" -f $tok.generation)
    Write-Host ("Root id: {0}" -f $tok.root_id)
    Write-Host ("Issued: {0} ({1} d ago)" -f $tok.issued_unix, $age)
    Write-Host ("Valid until: {0} ({1} d left)" -f $tok.valid_until_unix, $left)
    Write-Host ("Rotation every {0} d; next rotation in {1} d" -f $tok.rotation_days, $due)
    Write-Host ("File: {0}" -f $path)
    exit 0
}

$tok = Get-ActiveRotationToken -Role $Role -RootKeyPath $RootKeyPath -ValidDays $ValidDays -RotationDays $RotationDays -TokenDir $TokenDir -ForceNew:$ForceNew
if (-not $tok) {
    throw ("Rotation token could not be created: root key not found ({0})" -f (Resolve-RotationRootKeyPath $Role $RootKeyPath))
}
Write-Host ("Active rotation token: {0} (gen {1}, root {2})" -f $tok.token_id, $tok.generation, $tok.root_id)
Write-Host ("Valid: {0} .. {1}; rotation every {2} d; file: {3}" -f $tok.issued_unix, $tok.valid_until_unix, $tok.rotation_days, $tok.token_path)
