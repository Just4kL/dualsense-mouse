#requires -Version 5.1
# Shared helpers for signing release artifacts with the dedicated RSA-3072
# update key (PSS / SHA-256 / salt 32), matching src/secure_pin.rs.
# The private key XML lives OUTSIDE the repository and is never committed.

function Resolve-UpdateSigningKeyPath([string]$Path) {
    if ($Path) { return $Path }
    if ($env:DSM_UPDATE_SIGNING_KEY) { return $env:DSM_UPDATE_SIGNING_KEY }
    return (Join-Path $env:LOCALAPPDATA 'DualSenseMouse\release-signing\update-signing-key.xml')
}

function Import-UpdateSigningKey([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "Update signing key not found: $Path. Run scripts\new-update-signing-key.ps1 first (or pass -SigningKeyPath / set DSM_UPDATE_SIGNING_KEY)."
    }
    [xml]$xml = Get-Content -LiteralPath $Path -Raw -Encoding UTF8
    $rk = $xml.RSAKeyValue
    if (-not $rk -or -not $rk.Modulus -or -not $rk.Exponent -or -not $rk.D) {
        throw "Invalid RSA key XML: $Path (expected <RSAKeyValue> with private parameters)"
    }
    $p = New-Object System.Security.Cryptography.RSAParameters
    foreach ($n in 'Modulus', 'Exponent', 'D', 'P', 'Q', 'DP', 'DQ', 'InverseQ') {
        $p.$n = [Convert]::FromBase64String([string]$rk.$n)
    }
    $rsa = New-Object System.Security.Cryptography.RSACng
    $rsa.ImportParameters($p)
    if ($p.Modulus.Length -ne 384) { $rsa.Dispose(); throw "Expected an RSA-3072 key (modulus 384 bytes), got $($p.Modulus.Length) bytes." }
    return $rsa
}

function Get-UpdateSignPayload([string]$Domain, [byte[]]$Data) {
    $d = [System.Text.Encoding]::UTF8.GetBytes($Domain)
    $out = New-Object byte[] ($d.Length + 1 + $Data.Length)
    [System.Array]::Copy($d, 0, $out, 0, $d.Length)
    $out[$d.Length] = 0
    [System.Array]::Copy($Data, 0, $out, $d.Length + 1, $Data.Length)
    return $out
}

function Sign-UpdateData($Rsa, [string]$Domain, [byte[]]$Data) {
    $payload = Get-UpdateSignPayload $Domain $Data
    $sig = $Rsa.SignData($payload, [System.Security.Cryptography.HashAlgorithmName]::SHA256, [System.Security.Cryptography.RSASignaturePadding]::Pss)
    if (-not $Rsa.VerifyData($payload, $sig, [System.Security.Cryptography.HashAlgorithmName]::SHA256, [System.Security.Cryptography.RSASignaturePadding]::Pss)) {
        throw "Internal error: freshly produced signature failed verification"
    }
    return $sig
}

function Test-UpdateSignature($Rsa, [string]$Domain, [byte[]]$Data, [byte[]]$Signature) {
    $payload = Get-UpdateSignPayload $Domain $Data
    return $Rsa.VerifyData($payload, $Signature, [System.Security.Cryptography.HashAlgorithmName]::SHA256, [System.Security.Cryptography.RSASignaturePadding]::Pss)
}
