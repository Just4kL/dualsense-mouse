param(
    [switch]$SkipTests
)

# Builds the optional Voice Input (STT) extension and copies the executable,
# manifest, license and notices to dist\extensions\stt. Model files are fetched
# separately by fetch-models.ps1 (pinned hashes) and are not stored in git.
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$repo = Split-Path -Parent (Split-Path -Parent $here)
$dist = Join-Path $repo 'dist\extensions\stt'
$cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
Push-Location $here
try {
    $manifest = Get-Content (Join-Path $here 'extension.json') -Raw -Encoding UTF8 | ConvertFrom-Json
    $toml = Get-Content (Join-Path $here 'Cargo.toml') -Raw -Encoding UTF8
    if ($toml -notmatch '(?m)^version\s*=\s*"([^"]+)"') { throw 'Cargo.toml has no version' }
    $cargoVer = $Matches[1]
    if ([string]$manifest.version -ne $cargoVer) { throw ("version mismatch: Cargo.toml " + $cargoVer + " vs extension.json " + $manifest.version) }
    if ([int]$manifest.api -ne 2) { throw 'extension.json api must be 2' }
    if (-not $SkipTests) {
        & $cargo test --release
        if ($LASTEXITCODE -ne 0) { throw 'cargo test failed' }
    }
    & $cargo build --release
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
    New-Item -ItemType Directory -Force -Path $dist | Out-Null
    Copy-Item (Join-Path $here 'target\x86_64-pc-windows-gnu\release\stt.exe') (Join-Path $dist 'stt.exe') -Force
    Copy-Item (Join-Path $here 'extension.json') (Join-Path $dist 'extension.json') -Force
    Copy-Item (Join-Path $here 'LICENSE') (Join-Path $dist 'LICENSE') -Force
    if (Test-Path (Join-Path $here 'THIRD_PARTY_NOTICES.txt')) {
        Copy-Item (Join-Path $here 'THIRD_PARTY_NOTICES.txt') (Join-Path $dist 'THIRD_PARTY_NOTICES.txt') -Force
    }
    if (Test-Path (Join-Path $here 'README.md')) {
        Copy-Item (Join-Path $here 'README.md') (Join-Path $dist 'README.md') -Force
    }
    $models = @('stt.tzf', 'silero_vad.onnx', 'tinypar.tpar')
    $missing = @($models | Where-Object { -not (Test-Path (Join-Path $dist $_)) })
    if ($missing.Count -gt 0) {
        Write-Warning ("models missing in " + $dist + ": " + ($missing -join ', ') + ' — run extensions\stt\fetch-models.ps1 before packaging the zip')
    }
    Write-Output ("Voice Input extension built -> " + $dist)
    Get-ChildItem $dist -File | Where-Object { $_.Extension -in '.exe','.json','.tzf','.onnx','.tpar','.txt' } | Select-Object Name, Length | Format-Table -AutoSize | Out-String | Write-Output
} finally {
    Pop-Location
}
