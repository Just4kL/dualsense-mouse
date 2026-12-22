param(
    [Parameter(Mandatory = $true)][string]$OutFile,
    [string]$RepoRoot = (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)),
    [string]$Version = ''
)
. (Join-Path $PSScriptRoot 'common.ps1')
Set-QaSuite 'artifacts'
$repo = (Resolve-Path $RepoRoot).Path
$dist = Join-Path $repo 'dist'
if (-not $Version) {
    $cargo = Get-Content (Join-Path $repo 'Cargo.toml') -Raw -Encoding UTF8
    if ($cargo -match '(?m)^\s*version\s*=\s*"([^"]+)"') { $Version = $Matches[1] }
}
$msiName = "DualSenseMouse-$Version-x64.msi"
$portableName = "DualSenseMouse-$Version-win64.zip"
$required = @(
    'DualSenseMouse.exe', 'DualSenseMouse.exe.sig', 'dsm-security.exe', 'dsm-security.sig',
    'doom.exe', 'doom1.wad', $msiName, $portableName,
    'update-manifest.json', 'update-manifest.json.sig', 'SHA256SUMS.txt',
    'extensions\swipe-keypad\swipe-keypad.exe', 'extensions\swipe-keypad\extension.json'
)
foreach ($rel in $required) {
    $p = Join-Path $dist $rel
    Assert-Qa -Name ("artifact_exists_" + ($rel -replace '[\\\.]', '_')) -Condition (Test-Path -LiteralPath $p) -Detail $rel -Severity 'severe' -Category 'artifacts'
}

# Manifest matches files on disk and versions are coherent.
$manifestPath = Join-Path $dist 'update-manifest.json'
if (Test-Path -LiteralPath $manifestPath) {
    try {
        $m = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
        $appOk = ($m.modules.app.version -eq $Version) -and (Test-Path -LiteralPath (Join-Path $dist $m.modules.app.asset))
        Assert-Qa -Name 'manifest_app_version_and_asset' -Condition $appOk -Detail ("app=" + $m.modules.app.version) -Severity 'severe' -Category 'artifacts'
        $extManifest = Get-Content -LiteralPath (Join-Path $repo 'extensions\swipe-keypad\extension.json') -Raw -Encoding UTF8 | ConvertFrom-Json
        $extOk = ($m.modules.'swipe-keypad'.version -eq [string]$extManifest.version) -and (Test-Path -LiteralPath (Join-Path $dist $m.modules.'swipe-keypad'.asset))
        Assert-Qa -Name 'manifest_extension_version_and_asset' -Condition $extOk -Detail ("ext=" + $m.modules.'swipe-keypad'.version) -Severity 'severe' -Category 'artifacts'
        foreach ($id in @('app', 'swipe-keypad', 'hid-driver')) {
            $mod = $m.modules.$id
            $asset = Join-Path $dist ([string]$mod.asset)
            if (Test-Path -LiteralPath $asset) {
                $h = (Get-FileHash -LiteralPath $asset -Algorithm SHA256).Hash.ToLowerInvariant()
                $size = (Get-Item -LiteralPath $asset).Length
                Assert-Qa -Name ("manifest_hash_size_" + $id) -Condition (($h -eq ([string]$mod.sha256).ToLowerInvariant()) -and ($size -eq [long]$mod.size)) -Detail ("size=" + $size) -Severity 'severe' -Category 'artifacts'
            } else {
                Assert-Qa -Name ("manifest_hash_size_" + $id) -Condition $false -Detail 'asset missing' -Severity 'severe' -Category 'artifacts'
            }
        }
    } catch {
        Assert-Qa -Name 'manifest_parse' -Condition $false -Detail $_.Exception.Message -Severity 'severe' -Category 'artifacts'
    }
}

# SHA256SUMS covers every line; extensions/ and signatures must verify separately.
$sumsPath = Join-Path $dist 'SHA256SUMS.txt'
if (Test-Path -LiteralPath $sumsPath) {
    $bad = @()
    foreach ($line in (Get-Content -LiteralPath $sumsPath)) {
        if ($line -match '^([0-9a-fA-F]{64})\s+(.+)$') {
            $expected = $Matches[1].ToLowerInvariant(); $name = $Matches[2].Trim()
            $p = Join-Path $dist $name
            if (-not (Test-Path -LiteralPath $p)) { $bad += "$name:missing"; continue }
            $got = (Get-FileHash -LiteralPath $p -Algorithm SHA256).Hash.ToLowerInvariant()
            if ($got -ne $expected) { $bad += "$name:hash" }
        }
    }
    Assert-Qa -Name 'sha256sums_verify' -Condition ($bad.Count -eq 0) -Detail ($bad -join ', ') -Severity 'severe' -Category 'artifacts'
}

# Release binaries carry valid pinned RSA-PSS signatures (ignored release smoke test).
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH" }
$sigOut = & cargo test --manifest-path (Join-Path $repo 'Cargo.toml') release_artifacts_signatures_verify -- --ignored 2>&1 | Out-String
$sigOk = ($LASTEXITCODE -eq 0) -and ($sigOut -cnotmatch '(?m)test result: FAILED')
Assert-Qa -Name 'release_binary_signatures_verify' -Condition $sigOk -Detail ("exit=" + $LASTEXITCODE) -Severity 'severe' -Category 'artifacts'

$msi = Join-Path $dist $msiName
if (Test-Path -LiteralPath $msi) {
    $h = (Get-FileHash -LiteralPath $msi -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Host ("MSI_SHA256 {0}" -f $h)
    Add-QaResult -Name 'msi_sha256_recorded' -Ok $true -Severity 'low' -Detail $h -Category 'artifacts' | Out-Null
}

[void](Save-QaReport -Path $OutFile)
