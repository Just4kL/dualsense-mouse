param(
    [Parameter(Mandatory = $true)][string]$SourceDir,
    [Parameter(Mandatory = $true)][string]$OutZip
)
# Builds a skin ZIP package for local import / Steam Workshop authors.
# Mirrors the host limits (src/skins.rs) before packing; the host still
# validates and sanitises every package on import.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
$src = (Resolve-Path -LiteralPath $SourceDir).Path
$manifestPath = Join-Path $src 'skin.json'
if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) { throw 'source dir has no skin.json' }
$manifestRaw = [IO.File]::ReadAllText($manifestPath, [Text.Encoding]::UTF8)
$manifest = $manifestRaw | ConvertFrom-Json
if ([int]$manifest.schema_version -ne 1) { throw 'unsupported schema_version' }
$id = [string]$manifest.id
if ($id -notmatch '^[a-z0-9][a-z0-9-]{0,31}$' -or $id -eq 'default') { throw 'invalid skin id' }
$allowed = @('.json', '.svg', '.png', '.gif', '.webp')
$files = Get-ChildItem -LiteralPath $src -File -Force
if ($files.Count -gt 48) { throw 'too many files (max 48)' }
$total = 0
foreach ($f in $files) {
    if ($f.Name -notmatch '^[a-z0-9][a-z0-9._-]{0,79}$') { throw ("invalid file name: " + $f.Name) }
    if ($allowed -notcontains $f.Extension.ToLowerInvariant()) { throw ("file type not allowed: " + $f.Name) }
    if ($f.Length -gt 3MB) { throw ("asset too large: " + $f.Name) }
    $total += $f.Length
}
if ($total -gt 12MB) { throw 'package too large (max 12 MB)' }
$outFull = [IO.Path]::GetFullPath($OutZip)
$outDir = Split-Path -Parent $outFull
if ($outDir -and -not (Test-Path -LiteralPath $outDir)) { New-Item -ItemType Directory -Force -Path $outDir | Out-Null }
if (Test-Path -LiteralPath $outFull) { Remove-Item -LiteralPath $outFull -Force }
$zip = [IO.Compression.ZipFile]::Open($outFull, 'Create')
try {
    foreach ($f in $files) {
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $f.FullName, $f.Name, [IO.Compression.CompressionLevel]::Optimal)
    }
} finally { $zip.Dispose() }
$size = (Get-Item -LiteralPath $outFull).Length
if ($size -gt 8MB) { Remove-Item -LiteralPath $outFull -Force; throw 'zip too large (max 8 MB)' }
$hash = (Get-FileHash -LiteralPath $outFull -Algorithm SHA256).Hash.ToLowerInvariant()
Write-Output ("SKIN_PACKAGE id={0} version={1} files={2} bytes={3} sha256={4}" -f $id, $manifest.version, $files.Count, $size, $hash)
Write-Output ("IMPORT: POST /api/skins/import (application/zip); WORKSHOP: docs/STEAM-WORKSHOP.md")
