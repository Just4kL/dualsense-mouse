param(
    [string]$OutDir = (Join-Path (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)) 'dist\extensions\stt'),
    [string]$CacheDir = (Join-Path $env:TEMP 'opencode\stt-models-cache'),
    [switch]$Force
)

# Fetches the pinned tinyasr model pack used by the optional Voice Input (STT)
# extension, verifies the compressed SHA-256, and decompresses it next to the
# extension executable. Model files are not committed to git; release asset
# stt-<version>.zip bundles them. tinyasr and its models are GPL-3.0-or-later.
$ErrorActionPreference = 'Stop'
$files = @(
    @{ Url = 'https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models/en-ru-uk.tzf.gz'; Gz = 'en-ru-uk.tzf.gz'; Name = 'stt.tzf'; Size = 33400935; Sha = '5215D4E6C90B9C119F1267862D83833BA5B6EA9C28C5DF4EBEFE4265E26F2F53'; UnpackedSize = 38257705; UnpackedSha = '78AB8BFDF294829DCC804EC9403283BB9CE4E69483EA59812C49EA5934B7EE69' },
    @{ Url = 'https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models/silero_vad.onnx.gz'; Gz = 'silero_vad.onnx.gz'; Name = 'silero_vad.onnx'; Size = 1936861; Sha = '4F4FD094F7D05A852D037C5C190C91FD2C0B87047F4F788DA63AD7322E7FBC13'; UnpackedSize = 2204103; UnpackedSha = 'F6F4407B41E05E277E7F5CFD9B9AE957B1DFE763C6076A934734C0B448E09B31' },
    @{ Url = 'https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models/tinypar.tpar.gz'; Gz = 'tinypar.tpar.gz'; Name = 'tinypar.tpar'; Size = 714826; Sha = 'CC84C450DD4E4FD84932E09F1E4154CCED22CE2026A2E949D26CEECA072A4D50'; UnpackedSize = 809036; UnpackedSha = '0A1D94DD4580A67BA3A38946FF66681E2640BF02E411604410A12B6103896AC9' }
)
New-Item -ItemType Directory -Force -Path $OutDir, $CacheDir | Out-Null
foreach ($f in $files) {
    $gz = Join-Path $CacheDir $f.Gz
    $out = Join-Path $OutDir $f.Name
    if ($Force -or -not (Test-Path -LiteralPath $gz) -or ((Get-Item -LiteralPath $gz).Length -ne $f.Size)) {
        Write-Output ("downloading " + $f.Gz)
        & curl.exe -L --fail --retry 2 -o $gz $f.Url
        if ($LASTEXITCODE -ne 0) { throw ("download failed: " + $f.Url) }
    }
    $hash = (Get-FileHash -LiteralPath $gz -Algorithm SHA256).Hash
    if ($hash -ne $f.Sha) { throw ("SHA-256 mismatch for " + $f.Gz + ": " + $hash) }
    if ((Get-Item -LiteralPath $gz).Length -ne $f.Size) { throw ("size mismatch for " + $f.Gz) }
    if ($Force -or -not (Test-Path -LiteralPath $out) -or ((Get-Item -LiteralPath $out).Length -ne $f.UnpackedSize)) {
        Write-Output ("unpacking " + $f.Gz + " -> " + $f.Name)
        $in = [IO.File]::OpenRead($gz)
        try {
            $gzs = New-Object IO.Compression.GZipStream($in, [IO.Compression.CompressionMode]::Decompress)
            $outStream = [IO.File]::Create($out)
            try { $gzs.CopyTo($outStream) } finally { $outStream.Dispose(); $gzs.Dispose() }
        } finally { $in.Dispose() }
    }
    $uhash = (Get-FileHash -LiteralPath $out -Algorithm SHA256).Hash
    if ($uhash -ne $f.UnpackedSha -or (Get-Item -LiteralPath $out).Length -ne $f.UnpackedSize) {
        throw ("unpacked model mismatch for " + $f.Name)
    }
    Write-Output ("OK " + $f.Name + " " + (Get-Item -LiteralPath $out).Length + " bytes")
}
Write-Output ("models ready in " + $OutDir)
