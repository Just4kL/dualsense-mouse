# Builds the Swipe-KeyPad extension and copies the distributable into
# dist\extensions\swipe-keypad (next to DualSenseMouse.exe, so the host finds
# it without any configuration).
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File extensions\swipe-keypad\build.ps1
#   ... -SkipTests        skip `cargo test --release`
#   ... -NoCopy           build only
#   ... -RegenerateLexicon -RuList <ru_full.txt> -EnList <en_full.txt>
#                         -RuBigrams <ru_bigrams_50k.txt> -EnBigrams <en_bigrams_50k.txt>
#                         rebuild data\lexicon.bin v2 from FrequencyWords lists and
#                         Leipzig-derived word-bigram counts (see data\SOURCES.md)
param(
    [switch]$SkipTests,
    [switch]$NoCopy,
    [switch]$RegenerateLexicon,
    [string]$RuList,
    [string]$EnList,
    [string]$RuBigrams,
    [string]$EnBigrams,
    [int]$RuWords = 60000,
    [int]$EnWords = 50000
)
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$repo = (Resolve-Path (Join-Path $here '..\..')).Path
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    $env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
}
$manifest = Join-Path $here 'Cargo.toml'
# The updater compares extension.json against Cargo.toml: keep both versions in sync.
$cargoText = Get-Content -LiteralPath $manifest -Raw -Encoding UTF8
if ($cargoText -notmatch '(?m)^\s*version\s*=\s*"([^"]+)"') { throw 'Cannot read version from Cargo.toml' }
$cargoVersion = $Matches[1]
$extManifest = Get-Content -LiteralPath (Join-Path $here 'extension.json') -Raw -Encoding UTF8 | ConvertFrom-Json
if ([string]$extManifest.version -ne $cargoVersion) {
    throw "extension.json version ($($extManifest.version)) != Cargo.toml version ($cargoVersion). Bump both before building."
}
Push-Location $here
try {
    if ($RegenerateLexicon) {
        if (-not $RuList -or -not $EnList -or -not $RuBigrams -or -not $EnBigrams) {
            throw 'Укажите -RuList, -EnList, -RuBigrams и -EnBigrams (FrequencyWords ru_full/en_full + bigram-50k)'
        }
        & cargo run --release --bin gen_lexicon -- $RuList $EnList (Join-Path $here 'data\lexicon.bin') $RuWords $EnWords $RuBigrams $EnBigrams
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
    if (-not $SkipTests) {
        & cargo test --release --manifest-path $manifest
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
    & cargo build --release --manifest-path $manifest
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    $exe = Get-ChildItem (Join-Path $here 'target') -Recurse -Filter 'swipe-keypad.exe' |
        Where-Object { $_.FullName -match '\\release\\swipe-keypad\.exe$' } |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if (-not $exe) { throw 'swipe-keypad.exe не найден в target' }
    if (-not $NoCopy) {
        $dest = Join-Path $repo 'dist\extensions\swipe-keypad'
        New-Item -ItemType Directory -Force -Path $dest | Out-Null
        Copy-Item $exe.FullName (Join-Path $dest 'swipe-keypad.exe') -Force
        Copy-Item (Join-Path $here 'extension.json') (Join-Path $dest 'extension.json') -Force
        Copy-Item (Join-Path $here 'data\model.json') (Join-Path $dest 'model.json') -Force
        Copy-Item (Join-Path $here 'data\lexicon.bin') (Join-Path $dest 'lexicon.bin') -Force
        # Attribution travels with the package (flat names, as listed in
        # extension.json "package" and expected by scripts\build-update-manifest.ps1).
        Copy-Item (Join-Path $here 'data\SOURCES.md') (Join-Path $dest 'SOURCES.md') -Force
        Copy-Item (Join-Path $here 'THIRD_PARTY_NOTICES.md') (Join-Path $dest 'THIRD_PARTY_NOTICES.md') -Force
        foreach ($f in @($extManifest.package)) {
            if (-not (Test-Path -LiteralPath (Join-Path $dest ([string]$f)) -PathType Leaf)) {
                throw "В dist отсутствует файл из extension.json package: $f"
            }
        }
        Write-Host "Swipe-KeyPad установлен в $dest"
        Get-ChildItem $dest | ForEach-Object { '{0,-24} {1,9} байт' -f $_.Name, $_.Length }
    }
} finally {
    Pop-Location
}
