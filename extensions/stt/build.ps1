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
        throw ("models missing in " + $dist + ": " + ($missing -join ', ') + ' — run extensions\stt\fetch-models.ps1 first')
    }
    $pkgFiles = @($manifest.package)
    if ($pkgFiles.Count -eq 0) { throw 'extension.json has no package file list' }
    foreach ($f in $pkgFiles) {
        if (-not (Test-Path -LiteralPath (Join-Path $dist $f) -PathType Leaf)) { throw ("package file missing in dist: " + $f) }
    }
    $zip = Join-Path $repo ("dist\stt-" + $cargoVer + ".zip")
    Remove-Item -LiteralPath $zip -Force -ErrorAction SilentlyContinue
    $stage = Join-Path $env:TEMP ("dsm-stt-pkg-" + [Guid]::NewGuid().ToString('N').Substring(0, 8))
    New-Item -ItemType Directory -Force -Path $stage | Out-Null
    try {
        foreach ($f in $pkgFiles) { Copy-Item -LiteralPath (Join-Path $dist $f) -Destination (Join-Path $stage $f) -Force }
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [IO.Compression.ZipFile]::CreateFromDirectory($stage, $zip, [IO.Compression.CompressionLevel]::Optimal, $false)
    } finally {
        Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
    }
    $zipHash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Output ("Voice Input extension built -> " + $dist)
    Write-Output ("package: " + $zip + " (" + (Get-Item -LiteralPath $zip).Length + " bytes, sha256 " + $zipHash + ")")
    Get-ChildItem $dist -File | Where-Object { $_.Extension -in '.exe','.json','.tzf','.onnx','.tpar','.txt' } | Select-Object Name, Length | Format-Table -AutoSize | Out-String | Write-Output
} finally {
    Pop-Location
}
