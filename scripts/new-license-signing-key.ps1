#requires -Version 5.1
<#
.SYNOPSIS
  Creates a dedicated RSA-3072 key for signing paid-feature license tokens
  (kept OUTSIDE the repository; separate from the update-signing key).

.DESCRIPTION
  The public part is compiled into src/license.rs; the private key will live
  on the payment/license server in production. For local/VM tests the token
  issuer script scripts\sign-license-token.ps1 can use this key.

  Default path (override with -KeyPath or DSM_LICENSE_SIGNING_KEY):
    %LOCALAPPDATA%\DualSenseMouse\release-signing\license-signing-key.xml
#>
param(
    [string]$KeyPath = '',
    [switch]$Force
)
$ErrorActionPreference = 'Stop'
if (-not $KeyPath) {
    if ($env:DSM_LICENSE_SIGNING_KEY) { $KeyPath = $env:DSM_LICENSE_SIGNING_KEY }
    else { $KeyPath = Join-Path $env:LOCALAPPDATA 'DualSenseMouse\release-signing\license-signing-key.xml' }
}
if ((Test-Path -LiteralPath $KeyPath) -and -not $Force) {
    throw "License signing key already exists: $KeyPath (use -Force only if you intend to rotate; old app builds will reject the new key)."
}
$dir = Split-Path -Parent $KeyPath
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$sid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
& icacls.exe $dir /inheritance:r /grant:r "*${sid}:(OI)(CI)(F)" | Out-Null

$rsa = [System.Security.Cryptography.RSA]::Create(3072)
try {
    $bytes = (New-Object System.Text.UTF8Encoding($false)).GetBytes($rsa.ToXmlString($true))
    [System.IO.File]::WriteAllBytes($KeyPath, $bytes)
    & icacls.exe $KeyPath /inheritance:r /grant:r "*${sid}:(F)" | Out-Null
    $p = $rsa.ExportParameters($false)
    $modHex = ([BitConverter]::ToString($p.Modulus)).Replace('-', '').ToLowerInvariant()
    $expHex = ([BitConverter]::ToString($p.Exponent)).Replace('-', '').ToLowerInvariant()
    Write-Host "RSA-3072 license signing key created (private, outside the repo): $KeyPath"
    Write-Host "Back it up securely; in production keep it on the payment/license server only."
    Write-Host ""
    Write-Host "Public key constants for src/license.rs:"
    Write-Host "const LICENSE_SIGNING_MODULUS_HEX: &str = `"$modHex`";"
    Write-Host "const LICENSE_SIGNING_EXPONENT_HEX: &str = `"$expHex`";"
} finally {
    $rsa.Dispose()
}
