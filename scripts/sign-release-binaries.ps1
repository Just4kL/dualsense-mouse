#requires -Version 5.1
<#
.SYNOPSIS
  Signs dist\DualSenseMouse.exe and dist\dsm-security.exe with the pinned
  RSA-3072 release key, producing detached .sig files next to them.

.DESCRIPTION
  The application verifies, before every update, its own signature
  (DSM-APP-EXECUTABLE-V1) and that of the security helper
  (DSM-SECURITY-MODULE-V1). Unsigned or modified binaries block updates.
  Run this BEFORE installer\build-msi.ps1 and BEFORE creating the portable zip,
  so the MSI/zip contain the binaries and their .sig files.

  Domains are domain-separated with a trailing NUL:
    DualSenseMouse.exe  -> DSM-APP-EXECUTABLE-V1\0
    dsm-security.exe    -> DSM-SECURITY-MODULE-V1\0
    update-manifest.json-> DSM-UPDATE-MANIFEST-V1\0 (scripts\build-update-manifest.ps1)
#>
param(
    [string]$DistDir = '',
    [string]$SigningKeyPath = ''
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'signing-common.ps1')
$root = Split-Path -Parent $PSScriptRoot
if (-not $DistDir) { $DistDir = Join-Path $root 'dist' }
$SigningKeyPath = Resolve-UpdateSigningKeyPath $SigningKeyPath
$rsa = Import-UpdateSigningKey $SigningKeyPath
try {
    $targets = @(
        @{ Exe = 'DualSenseMouse.exe'; Sig = 'DualSenseMouse.exe.sig'; Domain = 'DSM-APP-EXECUTABLE-V1' },
        @{ Exe = 'dsm-security.exe';   Sig = 'dsm-security.sig';      Domain = 'DSM-SECURITY-MODULE-V1' }
    )
    foreach ($t in $targets) {
        $exe = Join-Path $DistDir $t.Exe
        if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw "Missing release binary: $exe" }
        $data = [System.IO.File]::ReadAllBytes($exe)
        if ($data.Length -eq 0) { throw "Empty release binary: $exe" }
        $sig = Sign-UpdateData $rsa $t.Domain $data
        $sigPath = Join-Path $DistDir $t.Sig
        [System.IO.File]::WriteAllBytes($sigPath, $sig)
        $sigCheck = [System.IO.File]::ReadAllBytes($sigPath)
        if (-not (Test-UpdateSignature $rsa $t.Domain $data $sigCheck)) { throw "Signature verification failed for $exe" }
        Write-Host ("Signed {0} -> {1} ({2} bytes, {3})" -f $t.Exe, $t.Sig, $sig.Length, $t.Domain)
    }
} finally {
    $rsa.Dispose()
}
