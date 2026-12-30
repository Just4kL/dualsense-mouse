#requires -Version 5.1
<#
.SYNOPSIS
  Creates a dedicated RSA-3072 update-signing key (kept OUTSIDE the repository).

.DESCRIPTION
  The public key is compiled into DualSenseMouse.exe (constants in
  src/updater.rs). The private key signs dist\update-manifest.json
  (scripts\build-update-manifest.ps1). Never commit the private key!

  Default key path (override with -KeyPath or DSM_UPDATE_SIGNING_KEY):
    %LOCALAPPDATA%\DualSenseMouse\release-signing\update-signing-key.xml

  If you rotate the key, every already-installed app still trusts the OLD
  public key - ship the new public key in an update signed by the old key
  first, or users will have to reinstall manually.
#>
param(
    [string]$KeyPath = '',
    [switch]$Force
)
$ErrorActionPreference = 'Stop'
if (-not $KeyPath) {
    if ($env:DSM_UPDATE_SIGNING_KEY) { $KeyPath = $env:DSM_UPDATE_SIGNING_KEY }
    else { $KeyPath = Join-Path $env:LOCALAPPDATA 'DualSenseMouse\release-signing\update-signing-key.xml' }
}
if ((Test-Path -LiteralPath $KeyPath) -and -not $Force) {
    throw "Signing key already exists: $KeyPath (use -Force only if you really want to replace it; existing installations will reject the new key)."
}
$dir = Split-Path -Parent $KeyPath
New-Item -ItemType Directory -Force -Path $dir | Out-Null

# Restrict the folder/file to the current user before writing the private key.
$sid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
& icacls.exe $dir /inheritance:r /grant:r "*${sid}:(OI)(CI)(F)" | Out-Null

$rsa = [System.Security.Cryptography.RSA]::Create(3072)
try {
    $xml = $rsa.ToXmlString($true)
    $bytes = (New-Object System.Text.UTF8Encoding($false)).GetBytes($xml)
    [System.IO.File]::WriteAllBytes($KeyPath, $bytes)
    & icacls.exe $KeyPath /inheritance:r /grant:r "*${sid}:(F)" | Out-Null
    $p = $rsa.ExportParameters($false)
    $modHex = ([BitConverter]::ToString($p.Modulus)).Replace('-', '').ToLowerInvariant()
    $expHex = ([BitConverter]::ToString($p.Exponent)).Replace('-', '').ToLowerInvariant()

    Write-Host "RSA-3072 update signing key created (private, outside the repo): $KeyPath"
    Write-Host "Back it up securely: if it is lost, a future release cannot be signed for existing installations."
    Write-Host ""
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try { $h = $sha.ComputeHash($p.Modulus) } finally { $sha.Dispose() }
    $keyId = 'update-' + ([BitConverter]::ToString($h)).Replace('-', '').ToLowerInvariant().Substring(0, 8)
    Write-Host "Key id: $keyId"
    Write-Host "Add a PinnedRsaKey entry to UPDATE_SIGNING_KEYS in src/secure_pin.rs:"
    Write-Host "  PinnedRsaKey { id: `"$keyId`", modulus_hex: `"$modHex`", exponent_hex: `"$expHex`" },"
    Write-Host "Rotation: append the new key to the ring, ship an update signed with an OLD key already in the ring, then switch signing to the new private key."
    Write-Host "Public key constants (legacy aliases):"
    Write-Host "const UPDATE_SIGNING_MODULUS_HEX: &str = `"$modHex`";"
    Write-Host "const UPDATE_SIGNING_EXPONENT_HEX: &str = `"$expHex`";"
} finally {
    $rsa.Dispose()
}
