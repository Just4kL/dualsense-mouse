# Builds the Swipe-KeyPad extension and copies the distributable into
# dist\extensions\swipe-keypad (next to DualSenseMouse.exe, so the host finds
# it without any configuration).
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File extensions\swipe-keypad\build.ps1
#   ... -SkipTests        skip `cargo test --release`
#   ... -NoCopy           build only
#   ... -RegenerateLexicon -RuList <ru_50k.txt> -EnList <en_50k.txt>
#                         rebuild data\lexicon.bin from FrequencyWords lists
param(
    [switch]$SkipTests,
    [switch]$NoCopy,
    [switch]$RegenerateLexicon,
    [string]$RuList,
    [string]$EnList,
    [int]$RuWords = 30000,
    [int]$EnWords = 24000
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
        if (-not $RuList -or -not $EnList) { throw 'Укажите -RuList и -EnList (FrequencyWords ru_50k.txt / en_50k.txt)' }
        & cargo run --release --bin gen_lexicon -- $RuList $EnList (Join-Path $here 'data\lexicon.bin') $RuWords $EnWords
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
        Write-Host "Swipe-KeyPad установлен в $dest"
        Get-ChildItem $dest | ForEach-Object { '{0,-20} {1,8} байт' -f $_.Name, $_.Length }
    }
} finally {
    Pop-Location
}
