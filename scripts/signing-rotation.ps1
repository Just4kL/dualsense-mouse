#requires -Version 5.1
# Rotating signing tokens (DSM-ROT1, 0.2.11-beta.3).
#
# The pinned RSA-3072 root key stays offline (outside the repository). Release
# scripts delegate signing to a short-lived RSA-3072 token whose public key is
# certified by the root key (RSA-PSS/SHA-256, domain "DSM-ROT1-CERT\0").
# The app verifies the embedded certificate with the pinned root key and checks
# the token validity window (issued_unix..valid_until_unix with +/-1 day grace,
# like a TOTP step). Tokens rotate automatically every RotationDays while the
# previous token stays accepted until its valid_until (overlap window).
#
# The token file lives outside the repository:
#   %LOCALAPPDATA%\DualSenseMouse\release-signing\tokens\<role>-token.json
# Private keys are never written to the repository.

function Get-RotationRoleDefaults([string]$Role) {
    if ($Role -eq 'license') {
        return @{ Prefix = 'license'; KeyName = 'license-signing-key.xml'; ValidDays = 365; RotationDays = 180 }
    }
    return @{ Prefix = 'update'; KeyName = 'update-signing-key.xml'; ValidDays = 30; RotationDays = 14 }
}

function Resolve-RotationRootKeyPath([string]$Role, [string]$Path) {
    if ($Path) { return $Path }
    $d = Get-RotationRoleDefaults $Role
    return (Join-Path $env:LOCALAPPDATA ("DualSenseMouse\release-signing\" + $d.KeyName))
}

function Resolve-RotationTokenDir([string]$TokenDir) {
    if ($TokenDir) { return $TokenDir }
    if ($env:DSM_ROTATION_TOKEN_DIR) { return $env:DSM_ROTATION_TOKEN_DIR }
    return (Join-Path $env:LOCALAPPDATA 'DualSenseMouse\release-signing\tokens')
}

function Get-RotationTokenPath([string]$Role, [string]$TokenDir) {
    return (Join-Path (Resolve-RotationTokenDir $TokenDir) ("$Role-token.json"))
}

function Convert-HexToBytes([string]$Hex) {
    $h = $Hex.Trim()
    if (($h.Length % 2) -ne 0) { throw 'Odd hex length' }
    $out = [byte[]]::new($h.Length / 2)
    for ($i = 0; $i -lt $out.Length; $i++) { $out[$i] = [Convert]::ToByte($h.Substring($i * 2, 2), 16) }
    return $out
}

function ConvertFrom-RsaXml([string]$Xml) {
    [xml]$doc = $Xml
    $rk = $doc.RSAKeyValue
    if (-not $rk -or -not $rk.Modulus -or -not $rk.Exponent -or -not $rk.D) { throw 'Invalid token RSA key XML' }
    $p = New-Object System.Security.Cryptography.RSAParameters
    foreach ($n in 'Modulus', 'Exponent', 'D', 'P', 'Q', 'DP', 'DQ', 'InverseQ') { $p.$n = [Convert]::FromBase64String([string]$rk.$n) }
    $rsa = New-Object System.Security.Cryptography.RSACng
    $rsa.ImportParameters($p)
    if ($p.Modulus.Length -ne 384) { $rsa.Dispose(); throw 'Token key must be RSA-3072 (modulus 384 bytes)' }
    return $rsa
}

function Get-RotationCertText($TokenId, [int]$Generation, [long]$IssuedUnix, [long]$ValidUntilUnix, [string]$ModulusHex, [string]$ExponentHex) {
    return ("token_id=$TokenId`ngeneration=$Generation`nissued_unix=$IssuedUnix`nvalid_until_unix=$ValidUntilUnix`ntoken_modulus_hex=$ModulusHex`ntoken_exponent_hex=$ExponentHex`n")
}

function Read-RotationTokenFile([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { return $null }
    try { return (Get-Content -LiteralPath $Path -Raw -Encoding UTF8 | ConvertFrom-Json) } catch { return $null }
}

function Protect-RotationPath([string]$Path) {
    try {
        $sid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
        & icacls.exe $Path /inheritance:r /grant:r "*${sid}:(F)" | Out-Null
    } catch {}
}

function New-RotationToken {
    param(
        [ValidateSet('update', 'license')][string]$Role = 'update',
        [string]$RootKeyPath = '',
        [int]$ValidDays = 0,
        [int]$RotationDays = 0,
        [string]$TokenDir = '',
        [int]$Generation = 0
    )
    $d = Get-RotationRoleDefaults $Role
    if ($ValidDays -le 0) { $ValidDays = $d.ValidDays }
    if ($RotationDays -le 0) { $RotationDays = $d.RotationDays }
    if ($ValidDays -gt 400) { throw 'ValidDays must be <= 400 (DSM-ROT1 lifetime limit)' }
    if ($RotationDays -gt $ValidDays) { throw 'RotationDays must be <= ValidDays' }
    $rootPath = Resolve-RotationRootKeyPath $Role $RootKeyPath
    $root = Import-UpdateSigningKey $rootPath
    $tokenRsa = $null
    try {
        $now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
        $validUntil = $now + [long]$ValidDays * 86400
        $tokenRsa = [System.Security.Cryptography.RSA]::Create(3072)
        $p = $tokenRsa.ExportParameters($false)
        $modHex = ([BitConverter]::ToString($p.Modulus)).Replace('-', '').ToLowerInvariant()
        $expHex = ([BitConverter]::ToString($p.Exponent)).Replace('-', '').ToLowerInvariant()
        $sha = [System.Security.Cryptography.SHA256]::Create()
        try { $h = $sha.ComputeHash($p.Modulus) } finally { $sha.Dispose() }
        $tokenId = ("{0}-{1}" -f $d.Prefix, ([BitConverter]::ToString($h)).Replace('-', '').ToLowerInvariant().Substring(0, 8))
        $certText = Get-RotationCertText $tokenId $Generation $now $validUntil $modHex $expHex
        $certBytes = (New-Object System.Text.UTF8Encoding($false)).GetBytes($certText)
        $certSig = Sign-UpdateData $root 'DSM-ROT1-CERT' $certBytes
        $rootId = Get-SigningKeyId $root $d.Prefix
        $obj = [ordered]@{
            schema = 1
            role = $Role
            token_id = $tokenId
            generation = $Generation
            issued_unix = [long]$now
            valid_until_unix = [long]$validUntil
            rotation_days = $RotationDays
            root_id = $rootId
            cert_sig = ([BitConverter]::ToString($certSig)).Replace('-', '').ToLowerInvariant()
            token_modulus_hex = $modHex
            token_exponent_hex = $expHex
            key_xml = $tokenRsa.ToXmlString($true)
        }
        $path = Get-RotationTokenPath $Role $TokenDir
        $dir = Split-Path -Parent $path
        if (-not (Test-Path -LiteralPath $dir)) {
            New-Item -ItemType Directory -Force -Path $dir | Out-Null
            try {
                $sid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
                & icacls.exe $dir /inheritance:r /grant:r "*${sid}:(OI)(CI)(F)" | Out-Null
            } catch {}
        }
        $json = ($obj | ConvertTo-Json -Depth 6)
        $tmp = "$path.tmp$PID"
        [System.IO.File]::WriteAllText($tmp, $json, (New-Object System.Text.UTF8Encoding($false)))
        Protect-RotationPath $tmp
        Move-Item -LiteralPath $tmp -Destination $path -Force
        Protect-RotationPath $path
        $result = [pscustomobject]$obj
        $result | Add-Member -NotePropertyName token_path -NotePropertyValue $path -Force
        return $result
    } finally {
        if ($tokenRsa) { $tokenRsa.Dispose() }
        $root.Dispose()
    }
}

function Get-ActiveRotationToken {
    param(
        [ValidateSet('update', 'license')][string]$Role = 'update',
        [string]$RootKeyPath = '',
        [int]$ValidDays = 0,
        [int]$RotationDays = 0,
        [string]$TokenDir = '',
        [switch]$ForceNew
    )
    $d = Get-RotationRoleDefaults $Role
    if ($ValidDays -le 0) { $ValidDays = $d.ValidDays }
    if ($RotationDays -le 0) { $RotationDays = $d.RotationDays }
    $path = Get-RotationTokenPath $Role $TokenDir
    $existing = Read-RotationTokenFile $path
    $now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    if ($existing -and -not $ForceNew) {
        $expiredSoon = ($now -ge ([long]$existing.valid_until_unix - 86400))
        $rotDue = ($now -ge ([long]$existing.issued_unix + [long]$existing.rotation_days * 86400))
        if (-not $expiredSoon -and -not $rotDue) {
            $existing | Add-Member -NotePropertyName token_path -NotePropertyValue $path -Force
            return $existing
        }
    }
    $rootPath = Resolve-RotationRootKeyPath $Role $RootKeyPath
    if (-not (Test-Path -LiteralPath $rootPath -PathType Leaf)) {
        if ($ForceNew) { throw "Root signing key not found for rotation: $rootPath" }
        return $null
    }
    $gen = 1
    if ($existing -and $existing.generation) { $gen = [int]$existing.generation + 1 }
    return New-RotationToken -Role $Role -RootKeyPath $rootPath -ValidDays $ValidDays -RotationDays $RotationDays -TokenDir $TokenDir -Generation $gen
}

function Write-RotationSignatureFile([string]$Path, $Token, [byte[]]$PayloadSig) {
    $hex = ([BitConverter]::ToString($PayloadSig)).Replace('-', '').ToLowerInvariant()
    $lines = @(
        'DSM-ROT1',
        ("token_id=" + $Token.token_id),
        ("generation=" + $Token.generation),
        ("issued_unix=" + $Token.issued_unix),
        ("valid_until_unix=" + $Token.valid_until_unix),
        ("root_id=" + $Token.root_id),
        ("token_modulus_hex=" + $Token.token_modulus_hex),
        ("token_exponent_hex=" + $Token.token_exponent_hex),
        ("cert_sig=" + $Token.cert_sig),
        ("payload_sig=" + $hex)
    )
    [System.IO.File]::WriteAllText($Path, (($lines -join "`n") + "`n"), (New-Object System.Text.UTF8Encoding($false)))
}

# Signs Data with the active rotating token for Role and writes a DSM-ROT1
# envelope to Path. Returns $false when no token/root key is available so the
# caller can fall back to direct root-key DSM-SIG2 signing.
function Sign-ArtifactWithRotatingToken {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][ValidateSet('update', 'license')][string]$Role,
        [Parameter(Mandatory = $true)][string]$Domain,
        [Parameter(Mandatory = $true)][byte[]]$Data,
        [string]$RootKeyPath = '',
        [string]$TokenDir = '',
        [int]$ValidDays = 0,
        [int]$RotationDays = 0,
        [switch]$ForceNewToken
    )
    $token = Get-ActiveRotationToken -Role $Role -RootKeyPath $RootKeyPath -ValidDays $ValidDays -RotationDays $RotationDays -TokenDir $TokenDir -ForceNew:$ForceNewToken
    if (-not $token) { return $false }
    $rsa = ConvertFrom-RsaXml ([string]$token.key_xml)
    try {
        $sig = Sign-UpdateData $rsa $Domain $Data
        if (-not (Test-UpdateSignature $rsa $Domain $Data $sig)) { throw 'Internal error: rotating token signature failed verification' }
        Write-RotationSignatureFile -Path $Path -Token $token -PayloadSig $sig
        $remaining = [math]::Round(([long]$token.valid_until_unix - [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()) / 86400.0, 2)
        Write-Host ("Signed with rotating token {0} (gen {1}, root {2}, {3} d left)" -f $token.token_id, $token.generation, $token.root_id, $remaining)
        return $true
    } finally {
        $rsa.Dispose()
    }
}

# Rotation-aware verification for scripts: accepts a DSM-ROT1 envelope (checked
# against the root key, token certificate and time window +/- 1 day), a
# DSM-SIG2 envelope for the same root key, or a legacy raw signature.
function Test-EnvelopeSignatureWithRotation {
    param(
        [Parameter(Mandatory = $true)]$RootRsa,
        [Parameter(Mandatory = $true)][ValidateSet('update', 'license')][string]$Role,
        [Parameter(Mandatory = $true)][string]$Domain,
        [Parameter(Mandatory = $true)][byte[]]$Data,
        [Parameter(Mandatory = $true)][byte[]]$Signature
    )
    $prefix = if ($Role -eq 'license') { 'license' } else { 'update' }
    $isSig2 = ($Signature.Length -ge 9 -and [System.Text.Encoding]::ASCII.GetString($Signature, 0, 9) -like 'DSM-SIG2 *')
    if (-not $isSig2 -and ($Signature.Length -lt 100 -or $Signature.Length -eq 384)) {
        return (Test-UpdateSignature $RootRsa $Domain $Data $Signature)
    }
    $text = [System.Text.Encoding]::UTF8.GetString($Signature)
    if ($text.StartsWith('DSM-SIG2 key_id=')) {
        $parts = $text -split "`n", 2
        $id = $parts[0].Substring('DSM-SIG2 key_id='.Length).Trim()
        if ($id -ne (Get-SigningKeyId $RootRsa $prefix)) { return $false }
        $raw = Convert-HexToBytes $parts[1].Trim()
        return (Test-UpdateSignature $RootRsa $Domain $Data $raw)
    }
    if ($text.StartsWith('DSM-ROT1')) {
        $f = @{}
        foreach ($line in ($text -split "`r?`n")) {
            if (-not $line -or $line -eq 'DSM-ROT1') { continue }
            $kv = $line -split '=', 2
            if ($kv.Length -eq 2) { $f[$kv[0]] = $kv[1] }
        }
        foreach ($need in 'token_id', 'generation', 'issued_unix', 'valid_until_unix', 'root_id', 'token_modulus_hex', 'token_exponent_hex', 'cert_sig', 'payload_sig') {
            if (-not $f.ContainsKey($need)) { return $false }
        }
        $now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
        $issued = [long]$f['issued_unix']; $until = [long]$f['valid_until_unix']
        if ($now + 86400 -lt $issued -or $now -gt $until + 86400) { return $false }
        if ($f['root_id'] -ne (Get-SigningKeyId $RootRsa $prefix)) { return $false }
        $certText = Get-RotationCertText $f['token_id'] ([int]$f['generation']) $issued $until $f['token_modulus_hex'] $f['token_exponent_hex']
        $certBytes = (New-Object System.Text.UTF8Encoding($false)).GetBytes($certText)
        $certSig = Convert-HexToBytes $f['cert_sig']
        if (-not (Test-UpdateSignature $RootRsa 'DSM-ROT1-CERT' $certBytes $certSig)) { return $false }
        $tokPub = New-Object System.Security.Cryptography.RSACng
        try {
            $rsaP = New-Object System.Security.Cryptography.RSAParameters
            $rsaP.Modulus = Convert-HexToBytes $f['token_modulus_hex']
            $rsaP.Exponent = Convert-HexToBytes $f['token_exponent_hex']
            $tokPub.ImportParameters($rsaP)
            $psig = Convert-HexToBytes $f['payload_sig']
            return (Test-UpdateSignature $tokPub $Domain $Data $psig)
        } finally { $tokPub.Dispose() }
    }
    return (Test-UpdateSignature $RootRsa $Domain $Data $Signature)
}
