#requires -Version 5.1
<#
.SYNOPSIS
  Signs a paid-feature license token JSON with the dedicated license key
  (RSA-3072 PSS/SHA-256, domain DSM-ENTITLEMENT-TOKEN-V1\0).

.DESCRIPTION
  In production this signing happens on the payment/license server; the
  private key must never be shipped to clients. For local/VM tests the key can
  be passed explicitly. Output is a raw 384-byte detached signature; together
  with the token JSON put it into <data_dir>\licenses\license.json + license.sig
  or call `dsm-security.exe verify-license --data-dir <dir> --out <file>`.

  Token JSON schema (example):
  {
    "schema": 1,
    "license_id": "lic_test_1",
    "subject": "buyer-1",
    "entitlements": ["swipe-keypad"],
    "device_thumbprint": "<64 hex from: dsm-security.exe device-info --out ...>",
    "issued_at": 1797930000,
    "expires_at": 1800000000,
    "nonce": "test"
  }
#>
param(
    [Parameter(Mandatory = $true)][string]$TokenPath,
    [Parameter(Mandatory = $true)][string]$SigPath,
    [string]$SigningKeyPath = '',
    [string]$TokenDir = '',
    [switch]$NoTokenRotation,
    [int]$TokenValidDays = 0,
    [int]$TokenRotationDays = 0
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'signing-common.ps1')
if (-not $SigningKeyPath) {
    if ($env:DSM_LICENSE_SIGNING_KEY) { $SigningKeyPath = $env:DSM_LICENSE_SIGNING_KEY }
    else { $SigningKeyPath = Join-Path $env:LOCALAPPDATA 'DualSenseMouse\release-signing\license-signing-key.xml' }
}
if (-not (Test-Path -LiteralPath $TokenPath -PathType Leaf)) { throw "Token file not found: $TokenPath" }
$data = [System.IO.File]::ReadAllBytes((Resolve-Path -LiteralPath $TokenPath).Path)
$rsa = Import-UpdateSigningKey $SigningKeyPath
try {
    $rotated = $false
    if (-not $NoTokenRotation) {
        $rotated = Sign-ArtifactWithRotatingToken -Path $SigPath -Role 'license' -Domain 'DSM-ENTITLEMENT-TOKEN-V1' -Data $data -RootKeyPath $SigningKeyPath -TokenDir $TokenDir -ValidDays $TokenValidDays -RotationDays $TokenRotationDays
    }
    if ($rotated) {
        $chk = [System.IO.File]::ReadAllBytes($SigPath)
        if (-not (Test-EnvelopeSignatureWithRotation $rsa 'license' 'DSM-ENTITLEMENT-TOKEN-V1' $data $chk)) { throw 'Rotating license signature verification failed' }
    } else {
        $sig = Sign-UpdateData $rsa 'DSM-ENTITLEMENT-TOKEN-V1' $data
        Write-UpdateSignatureFile $SigPath $rsa 'license' $sig
        Write-Host ("Signed license token -> {0} ({1} bytes, key {2})" -f $SigPath, $sig.Length, (Get-SigningKeyId $rsa 'license'))
    }
} finally {
    $rsa.Dispose()
}
