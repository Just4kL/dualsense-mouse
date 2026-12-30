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
    [string]$SigningKeyPath = '',
    [string]$TokenDir = '',
    [switch]$NoTokenRotation,
    [int]$TokenValidDays = 0,
    [int]$TokenRotationDays = 0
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
        $sigPath = Join-Path $DistDir $t.Sig
        $rotated = $false
        if (-not $NoTokenRotation) {
            $rotated = Sign-ArtifactWithRotatingToken -Path $sigPath -Role 'update' -Domain $t.Domain -Data $data -RootKeyPath $SigningKeyPath -TokenDir $TokenDir -ValidDays $TokenValidDays -RotationDays $TokenRotationDays
        }
        if ($rotated) {
            $chk = [System.IO.File]::ReadAllBytes($sigPath)
            if (-not (Test-EnvelopeSignatureWithRotation $rsa 'update' $t.Domain $data $chk)) { throw "Rotating signature verification failed for $exe" }
            Write-Host ("Signed {0} -> {1} (rotating token envelope, {2})" -f $t.Exe, $t.Sig, $t.Domain)
        } else {
            $sig = Sign-UpdateData $rsa $t.Domain $data
            Write-UpdateSignatureFile $sigPath $rsa 'update' $sig
            if (-not (Test-UpdateSignature $rsa $t.Domain $data $sig)) { throw "Signature verification failed for $exe" }
            Write-Host ("Signed {0} -> {1} ({2} bytes, {3}, key {4})" -f $t.Exe, $t.Sig, $sig.Length, $t.Domain, (Get-SigningKeyId $rsa 'update'))
        }
    }
} finally {
    $rsa.Dispose()
}
