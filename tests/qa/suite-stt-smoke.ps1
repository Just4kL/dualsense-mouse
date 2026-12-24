param(
    [Parameter(Mandatory = $true)][string]$OutFile,
    [string]$RepoRoot = (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)),
    [string]$Exe = ''
)
. (Join-Path $PSScriptRoot 'common.ps1')
Set-QaSuite 'stt-smoke'
$repo = (Resolve-Path $RepoRoot).Path
if (-not $Exe) { $Exe = Join-Path $repo 'dist\DualSenseMouse.exe' }
$sttDir = Join-Path $repo 'dist\extensions\stt'
$sttExe = Join-Path $sttDir 'stt.exe'
$cargo = Get-Content (Join-Path $repo 'extensions\stt\Cargo.toml') -Raw -Encoding UTF8
$ver = ''
if ($cargo -match '(?m)^version\s*=\s*"([^"]+)"') { $ver = $Matches[1] }
$models = @('stt.tzf', 'silero_vad.onnx', 'tinypar.tpar')
$hasModels = $true
foreach ($m in $models) { if (-not (Test-Path -LiteralPath (Join-Path $sttDir $m))) { $hasModels = $false } }

try {
    Assert-Qa -Name 'stt_extension_dir_present' -Condition (Test-Path -LiteralPath $sttExe) -Detail $sttDir -Severity 'severe' -Category 'stt'
    if (-not $hasModels) {
        Assert-Qa -Name 'stt_models_available' -Condition $false -Detail 'models missing in dist\extensions\stt (run extensions\stt\fetch-models.ps1)' -Severity 'severe' -Category 'stt'
    } else {
        Assert-Qa -Name 'stt_models_available' -Condition $true -Detail ("stt.tzf=" + (Get-Item (Join-Path $sttDir 'stt.tzf')).Length) -Severity 'severe' -Category 'stt'
        $licOk = (Test-Path -LiteralPath (Join-Path $sttDir 'LICENSE')) -and (Test-Path -LiteralPath (Join-Path $sttDir 'THIRD_PARTY_NOTICES.txt')) -and (Test-Path -LiteralPath (Join-Path $sttDir 'README.md'))
        Assert-Qa -Name 'stt_license_notices_present' -Condition $licOk -Detail 'LICENSE / THIRD_PARTY_NOTICES.txt / README.md' -Severity 'moderate' -Category 'stt'
        $zipPath = Join-Path $repo ("dist\stt-" + $ver + ".zip")
        $zipOk = $false; $zipDetail = 'missing'
        if (Test-Path -LiteralPath $zipPath) {
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            $za = [IO.Compression.ZipFile]::OpenRead($zipPath)
            try {
                $names = @($za.Entries | ForEach-Object { $_.FullName })
                $want = @('stt.exe', 'extension.json', 'stt.tzf', 'silero_vad.onnx', 'tinypar.tpar', 'LICENSE', 'THIRD_PARTY_NOTICES.txt')
                $missing = @($want | Where-Object { $names -notcontains $_ })
                $zipOk = ($missing.Count -eq 0) -and ($names.Count -le 32)
                $zipDetail = ("entries=" + $names.Count + " missing=" + ($missing -join ','))
            } finally { $za.Dispose() }
        }
        Assert-Qa -Name 'stt_package_zip_flat_and_complete' -Condition $zipOk -Detail $zipDetail -Severity 'severe' -Category 'stt'
        $manifestPath = Join-Path $repo 'dist\update-manifest.json'
        $manOk = $false; $manDetail = 'no manifest'
        if (Test-Path -LiteralPath $manifestPath) {
            $um = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
            $sm = $um.modules.stt
            if ($sm) {
                $zh = if (Test-Path -LiteralPath $zipPath) { (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant() } else { '' }
                $manOk = ([string]$sm.version -eq $ver) -and ([string]$sm.asset -eq ("stt-" + $ver + ".zip")) -and ([string]$sm.sha256 -eq $zh)
                $manDetail = ("version=" + $sm.version + " asset=" + $sm.asset)
            } else { $manDetail = 'stt module missing from manifest' }
        }
        Assert-Qa -Name 'stt_in_signed_manifest' -Condition $manOk -Detail $manDetail -Severity 'severe' -Category 'stt'
        $manifest = Get-Content (Join-Path $sttDir 'extension.json') -Raw -Encoding UTF8 | ConvertFrom-Json
        Assert-Qa -Name 'stt_manifest_valid' -Condition ([string]$manifest.id -eq 'stt' -and [string]$manifest.version -eq $ver -and [int]$manifest.api -eq 2 -and [string]$manifest.entry -eq 'stt.exe' -and [string]$manifest.min_app -eq '0.2.1') -Detail ("id=" + $manifest.id + " version=" + $manifest.version + " api=" + $manifest.api) -Severity 'severe' -Category 'stt'
        $caps = @($manifest.capabilities)
        Assert-Qa -Name 'stt_manifest_observes_input_readonly' -Condition (($caps -contains 'input.observe') -and ($caps -notcontains 'input.capture') -and ($caps -notcontains 'input.raw')) -Detail ("caps=" + ($caps -join ',')) -Severity 'severe' -Category 'stt'

        $verOut = & $sttExe --version 2>&1 | Out-String
        Assert-Qa -Name 'stt_version_cli' -Condition ($LASTEXITCODE -eq 0 -and $verOut -match 'Voice Input \(STT\)' -and $verOut -match 'extension api 2' -and $verOut -match 'tinyasr') -Detail $verOut.Trim() -Severity 'severe' -Category 'stt'

        $stOut = & $sttExe --selftest 2>&1 | Out-String
        $stOk = ($LASTEXITCODE -eq 0) -and ($stOut -match 'STT SELFTEST PASS') -and ($stOut -match 'langs=[^\r\n]*en[^\r\n]*ru')
        Assert-Qa -Name 'stt_selftest_loads_models' -Condition $stOk -Detail $stOut.Trim() -Severity 'severe' -Category 'stt'

        # 0.5 s of silence as a 16 kHz mono PCM16 WAV: runs the real model/VAD/file
        # pipeline without opening any microphone.
        $wav = Join-Path $env:TEMP ("dsm-stt-silence-" + [Guid]::NewGuid().ToString('N').Substring(0, 8) + '.wav')
        try {
            $ms = New-Object System.IO.MemoryStream
            $bw = New-Object System.IO.BinaryWriter($ms)
            $dataLen = 16000
            $bw.Write([Text.Encoding]::ASCII.GetBytes('RIFF'))
            $bw.Write([int](36 + $dataLen))
            $bw.Write([Text.Encoding]::ASCII.GetBytes('WAVEfmt '))
            $bw.Write([int]16)
            $bw.Write([int16]1)
            $bw.Write([int16]1)
            $bw.Write([int]16000)
            $bw.Write([int]32000)
            $bw.Write([int16]2)
            $bw.Write([int16]16)
            $bw.Write([Text.Encoding]::ASCII.GetBytes('data'))
            $bw.Write([int]$dataLen)
            $bw.Write((New-Object byte[] $dataLen))
            $bw.Flush()
            [IO.File]::WriteAllBytes($wav, $ms.ToArray())
            $bw.Dispose(); $ms.Dispose()
            $feedOut = & $sttExe --feed-wav $wav --lang ru 2>&1 | Out-String
            Assert-Qa -Name 'stt_feed_wav_silence_pipeline' -Condition ($LASTEXITCODE -eq 0) -Detail ("exit=" + $LASTEXITCODE + " out=" + $feedOut.Trim()) -Severity 'severe' -Category 'stt'
        } finally {
            Remove-Item -LiteralPath $wav -ErrorAction SilentlyContinue
        }

        # Microphone probe: OK on the host, or a clean "not found" in a VM with
        # no capture endpoint. Both must exit without crashing.
        $micOut = & $sttExe --mic-test 300 2>&1 | Out-String
        $micCode = $LASTEXITCODE
        $micOk = (($micCode -eq 0) -and ($micOut -match 'MIC OK:')) -or (($micCode -eq 5) -and ($micOut -match 'MIC ERROR'))
        Assert-Qa -Name 'stt_mic_probe_clean' -Condition $micOk -Detail ("exit=" + $micCode + " out=" + $micOut.Trim()) -Severity 'moderate' -Category 'stt'

        # Hosted extension: host discovers it as valid, starts it on toggle,
        # and it stays running without a microphone or input capture.
        $app = Start-QaApp -Exe $Exe -Tag 'stt'
        try {
            $boot = Wait-QaUntil -TimeoutSec 15 -Condition { $b = Invoke-QaApi -App $app -Path '/api/bootstrap'; if ($b.version) { $b } else { $null } }
            Assert-Qa -Name 'stt_host_app_started' -Condition ($null -ne $boot) -Detail ("port=" + $app.Port) -Severity 'severe' -Category 'stt'
            if ($boot) {
                $e = @($boot.extensions | Where-Object { $_.id -eq 'stt' })
                Assert-Qa -Name 'stt_discovered_valid_disabled' -Condition ($e.Count -eq 1 -and $e[0].valid -eq $true -and $e[0].enabled -eq $false -and [string]$e[0].version -eq $ver) -Detail (($e | ConvertTo-Json -Compress)) -Severity 'severe' -Category 'stt'
                [void](Invoke-QaApi -App $app -Method 'POST' -Path '/api/extensions/toggle' -Body @{ id = 'stt'; enabled = $true })
                $run = Wait-QaUntil -TimeoutSec 12 -Condition { $d = Invoke-QaApi -App $app -Path '/api/extensions'; $x = @($d.extensions | Where-Object { $_.id -eq 'stt' }); if ($x.Count -eq 1 -and $x[0].valid -eq $true -and $x[0].running -eq $true -and $x[0].status -eq 'running' -and $null -eq $x[0].error) { $d } else { $null } }
                Assert-Qa -Name 'stt_extension_runs_in_host' -Condition ($null -ne $run) -Detail '' -Severity 'severe' -Category 'stt'
                Start-Sleep -Milliseconds 700
                $live = Invoke-QaApi -App $app -Path '/api/extensions'
                $x = @($live.extensions | Where-Object { $_.id -eq 'stt' })
                Assert-Qa -Name 'stt_alive_idle_without_capture' -Condition ($x.Count -eq 1 -and $x[0].running -eq $true -and $x[0].status -eq 'running' -and -not $app.Proc.HasExited) -Detail ("status=" + $x[0].status) -Severity 'severe' -Category 'stt'
            }
        } finally {
            Stop-QaApp $app.Proc
            Remove-QaTemp $app.DataDir
        }
    }
} catch {
    Assert-Qa -Name 'stt_smoke_exception' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'stt'
}
[void](Save-QaReport -Path $OutFile)
