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
                $want = @('stt.exe', 'extension.json', 'stt.tzf', 'silero_vad.onnx', 'tinypar.tpar', 'LICENSE', 'THIRD_PARTY_NOTICES.txt', 'README.md')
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
        Assert-Qa -Name 'stt_manifest_valid' -Condition ([string]$manifest.id -eq 'stt' -and [string]$manifest.version -eq $ver -and [int]$manifest.api -eq 2 -and [string]$manifest.entry -eq 'stt.exe' -and [string]$manifest.min_app -eq '0.2.7') -Detail ("id=" + $manifest.id + " version=" + $manifest.version + " api=" + $manifest.api + " min_app=" + $manifest.min_app) -Severity 'severe' -Category 'stt'
        $caps = @($manifest.capabilities)
        Assert-Qa -Name 'stt_manifest_observes_input_readonly' -Condition (($caps -contains 'input.observe') -and ($caps -notcontains 'input.capture') -and ($caps -notcontains 'input.raw')) -Detail ("caps=" + ($caps -join ',')) -Severity 'severe' -Category 'stt'

        $verOut = & $sttExe --version 2>&1 | Out-String
        Assert-Qa -Name 'stt_version_cli' -Condition ($LASTEXITCODE -eq 0 -and $verOut -match ('Voice Input \(STT\) ' + [regex]::Escape($ver) + ' ') -and $verOut -match 'extension api 2' -and $verOut -match 'tinyasr') -Detail $verOut.Trim() -Severity 'severe' -Category 'stt'

        $stOut = & $sttExe --selftest 2>&1 | Out-String
        $stOk = ($LASTEXITCODE -eq 0) -and ($stOut -match 'STT SELFTEST PASS') -and ($stOut -match ('version=' + [regex]::Escape($ver))) -and ($stOut -match 'langs=[^\r\n]*en[^\r\n]*ru')
        Assert-Qa -Name 'stt_selftest_loads_models' -Condition $stOk -Detail $stOut.Trim() -Severity 'severe' -Category 'stt'

        # STT 0.2.6: hotwords cap 64 -> 128 short phrases with built-in RU/EN
        # command phrases; tinyasr context MAX_PHRASES 32 -> 64.
        $sttCfgSrc = Get-Content (Join-Path $repo 'extensions\stt\src\config.rs') -Raw -Encoding UTF8
        $tinyCtxSrc = Get-Content (Join-Path $repo 'extensions\stt\vendor\tinyasr\src\context.rs') -Raw -Encoding UTF8
        $hotOk = ($sttCfgSrc -match 'out\.len\(\) >= 128') -and ($sttCfgSrc -match 'Built-in command phrases') -and ($tinyCtxSrc -match 'const MAX_PHRASES: usize = 64;')
        Assert-Qa -Name 'stt_0_2_6_hotwords_cap_128_and_tinyasr_phrases_64' -Condition $hotOk -Detail ("hotwords128=" + ($sttCfgSrc -match 'out\.len\(\) >= 128') + " builtin=" + ($sttCfgSrc -match 'Built-in command phrases') + " maxphrases64=" + ($tinyCtxSrc -match 'MAX_PHRASES: usize = 64')) -Severity 'severe' -Category 'stt'
        # STT 0.2.7: recording cap ceiling 300 s (default stays 60 s) for the
        # press-ON / press-OFF recording mode.
        $recCapOk = ($sttCfgSrc -match 'MAX_RECORD_SECS: u32 = 300') -and ($sttCfgSrc -match 'DEFAULT_RECORD_SECS: u32 = 60') -and ($sttCfgSrc -match 'max_record_secs: DEFAULT_RECORD_SECS')
        Assert-Qa -Name 'stt_0_2_7_record_cap_300_default_60' -Condition $recCapOk -Detail ("max300=" + ($sttCfgSrc -match 'MAX_RECORD_SECS: u32 = 300') + " def60=" + ($sttCfgSrc -match 'DEFAULT_RECORD_SECS: u32 = 60')) -Severity 'severe' -Category 'stt'

        # Voice operator CLI (STT 0.2.1): dry-run routing without microphone or side effects.
        $routeDir = Join-Path $env:TEMP ("dsm-stt-route-" + [Guid]::NewGuid().ToString('N').Substring(0, 8))
        New-Item -ItemType Directory -Force -Path (Join-Path $routeDir 'stt') | Out-Null
        $routeCfg = @{
            language = 'en'; voice_mode = 'auto'; dry_run = $false; shell_enabled = $false; volume_step = 10
            app_aliases = @{ tanki = 'tanki.exe' }
            custom_commands = @(
                @{ phrases = @('run cleanup'); type = 'powershell'; target = 'Write-Output test' },
                @{ phrases = @('run hidden'); type = 'cmd'; target = 'echo hi'; confirm = $false }
            )
        } | ConvertTo-Json -Depth 6
        [IO.File]::WriteAllText((Join-Path $routeDir 'stt\config.json'), $routeCfg, (New-Object System.Text.UTF8Encoding($false)))
        try {
            $rVol = (& $sttExe --route-command 'Jarvis, volume up' --data-dir $routeDir 2>&1 | Out-String) | ConvertFrom-Json
            Assert-Qa -Name 'stt_route_command_volume_dry_run' -Condition ($rVol.dry_run -eq $true -and $rVol.outcomes[0].kind -eq 'done' -and [string]$rVol.outcomes[0].subtitle -match 'Volume up 10%') ($rVol | ConvertTo-Json -Compress -Depth 6) -Severity 'severe' -Category 'stt'
            # STT 0.2.4: the wake word is optional by default; commands work without
            # «Jarvis», Russian ASR suffixes are tolerated, relative volume parses.
            $rNoWake = (& $sttExe --route-command 'volume up' --data-dir $routeDir 2>&1 | Out-String) | ConvertFrom-Json
            Assert-Qa -Name 'stt_route_no_wake_word_default' -Condition ($rNoWake.outcomes[0].kind -eq 'done' -and [string]$rNoWake.outcomes[0].subtitle -match 'Volume up 10%') ($rNoWake | ConvertTo-Json -Compress -Depth 6) -Severity 'severe' -Category 'stt'
            $rRuNoWake = (& $sttExe --route-command 'прибавь звук на 20 процентов' --lang ru --data-dir $routeDir 2>&1 | Out-String) | ConvertFrom-Json
            Assert-Qa -Name 'stt_route_russian_volume_delta_without_wake' -Condition ($rRuNoWake.outcomes[0].kind -eq 'done' -and [string]$rRuNoWake.outcomes[0].subtitle -match '20%') ($rRuNoWake | ConvertTo-Json -Compress -Depth 6) -Severity 'severe' -Category 'stt'
            $rRuWake = (& $sttExe --route-command 'Джарвист, прибавь звук' --lang ru --data-dir $routeDir 2>&1 | Out-String) | ConvertFrom-Json
            Assert-Qa -Name 'stt_route_russian_asr_wake_suffix' -Condition ($rRuWake.outcomes[0].kind -eq 'done' -and [string]$rRuWake.outcomes[0].subtitle -match '10%') ($rRuWake | ConvertTo-Json -Compress -Depth 6) -Severity 'severe' -Category 'stt'
            # wake_word_required=true keeps the strict legacy guard.
            $cfgStrict = Get-Content (Join-Path $routeDir 'stt\config.json') -Raw -Encoding UTF8 | ConvertFrom-Json
            $cfgStrict | Add-Member -NotePropertyName wake_word_required -NotePropertyValue $true -Force
            [IO.File]::WriteAllText((Join-Path $routeDir 'stt\config.json'), ($cfgStrict | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
            $rWake = (& $sttExe --route-command 'volume up' --data-dir $routeDir 2>&1 | Out-String) | ConvertFrom-Json
            Assert-Qa -Name 'stt_route_wake_word_guard_when_required' -Condition ($rWake.outcomes[0].kind -eq 'hint' -and [string]$rWake.outcomes[0].subtitle -match 'Jarvis') ($rWake | ConvertTo-Json -Compress -Depth 6) -Severity 'severe' -Category 'stt'
            $cfgStrict.wake_word_required = $false
            [IO.File]::WriteAllText((Join-Path $routeDir 'stt\config.json'), ($cfgStrict | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
            $rDict = (& $sttExe --route-command 'just some dictation text' --data-dir $routeDir 2>&1 | Out-String) | ConvertFrom-Json
            Assert-Qa -Name 'stt_route_auto_dictation' -Condition ($rDict.outcomes[0].kind -eq 'dictation') ($rDict | ConvertTo-Json -Compress -Depth 6) -Severity 'severe' -Category 'stt'
            $rAlias = (& $sttExe --route-command 'Jarvis, launch tanki' --data-dir $routeDir 2>&1 | Out-String) | ConvertFrom-Json
            Assert-Qa -Name 'stt_route_app_alias_dry_run' -Condition ($rAlias.outcomes[0].kind -eq 'done' -and [string]$rAlias.outcomes[0].subtitle -match 'tanki') ($rAlias | ConvertTo-Json -Compress -Depth 6) -Severity 'severe' -Category 'stt'
            $rShellOff = (& $sttExe --route-command 'Jarvis, run cleanup' --data-dir $routeDir 2>&1 | Out-String) | ConvertFrom-Json
            Assert-Qa -Name 'stt_route_shell_disabled_by_default' -Condition ($rShellOff.outcomes[0].kind -eq 'error' -and [string]$rShellOff.outcomes[0].title -match 'disabled') ($rShellOff | ConvertTo-Json -Compress -Depth 6) -Severity 'severe' -Category 'stt'
            $chk0 = (& $sttExe --check-config --data-dir $routeDir 2>&1 | Out-String) | ConvertFrom-Json
            Assert-Qa -Name 'stt_check_config_flags_shell_disabled' -Condition ($chk0.ok -eq $false -and $chk0.shell_enabled -eq $false -and ((@($chk0.errors) -join ' ') -match 'shell_enabled=false')) ($chk0 | ConvertTo-Json -Compress -Depth 6) -Severity 'moderate' -Category 'stt'
            $cfgOn = Get-Content (Join-Path $routeDir 'stt\config.json') -Raw -Encoding UTF8 | ConvertFrom-Json
            $cfgOn.shell_enabled = $true; $cfgOn.dry_run = $true
            [IO.File]::WriteAllText((Join-Path $routeDir 'stt\config.json'), ($cfgOn | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
            $chk1 = (& $sttExe --check-config --data-dir $routeDir 2>&1 | Out-String) | ConvertFrom-Json
            Assert-Qa -Name 'stt_check_config_ok_with_shell_enabled' -Condition ($chk1.ok -eq $true -and $chk1.shell_enabled -eq $true -and $chk1.wake_word_required -eq $false -and [int]$chk1.min_record_ms -eq 1500 -and @($chk1.errors).Count -eq 0 -and [string]$chk1.voice_mode -eq 'auto') ($chk1 | ConvertTo-Json -Compress -Depth 6) -Severity 'moderate' -Category 'stt'
            # STT 0.2.7: toggle recording + 300 s cap accepted; 301 rejected by raw --check-config.
            $cfgTog = Get-Content (Join-Path $routeDir 'stt\config.json') -Raw -Encoding UTF8 | ConvertFrom-Json
            $cfgTog | Add-Member -NotePropertyName toggle -NotePropertyValue $true -Force
            $cfgTog | Add-Member -NotePropertyName max_record_secs -NotePropertyValue 300 -Force
            [IO.File]::WriteAllText((Join-Path $routeDir 'stt\config.json'), ($cfgTog | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
            $chkTog = (& $sttExe --check-config --data-dir $routeDir 2>&1 | Out-String) | ConvertFrom-Json
            Assert-Qa -Name 'stt_0_2_7_check_config_toggle_300_ok' -Condition ($chkTog.ok -eq $true -and $chkTog.toggle -eq $true -and [int]$chkTog.max_record_secs -eq 300 -and @($chkTog.errors).Count -eq 0) ($chkTog | ConvertTo-Json -Compress -Depth 6) -Severity 'severe' -Category 'stt'
            $cfgTog.max_record_secs = 301
            [IO.File]::WriteAllText((Join-Path $routeDir 'stt\config.json'), ($cfgTog | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
            $chkBadCap = (& $sttExe --check-config --data-dir $routeDir 2>&1 | Out-String) | ConvertFrom-Json
            Assert-Qa -Name 'stt_0_2_7_check_config_rejects_cap_301' -Condition ($chkBadCap.ok -eq $false -and ((@($chkBadCap.errors) -join ' ') -match 'max_record_secs')) ($chkBadCap | ConvertTo-Json -Compress -Depth 6) -Severity 'severe' -Category 'stt'
            $cfgTog.max_record_secs = 60; $cfgTog.toggle = $false
            [IO.File]::WriteAllText((Join-Path $routeDir 'stt\config.json'), ($cfgTog | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
            $rShellOn = (& $sttExe --route-command 'Jarvis, run cleanup' --route-confirm --data-dir $routeDir 2>&1 | Out-String) | ConvertFrom-Json
            $promptOk = (@($rShellOn.outcomes)[0].kind -eq 'prompt')
            $doneOk = (@($rShellOn.outcomes)[1].kind -eq 'done' -and [string]@($rShellOn.outcomes)[1].subtitle -match 'PowerShell')
            Assert-Qa -Name 'stt_route_shell_confirm_dry_run' -Condition ($promptOk -and $doneOk -and $rShellOn.dry_run -eq $true) ($rShellOn | ConvertTo-Json -Compress -Depth 6) -Severity 'severe' -Category 'stt'
            # STT 0.2.1: confirm:false cannot bypass shell confirmation.
            $rShellHidden = (& $sttExe --route-command 'Jarvis, run hidden' --route-confirm --data-dir $routeDir 2>&1 | Out-String) | ConvertFrom-Json
            $hiddenOk = (@($rShellHidden.outcomes).Count -eq 2 -and @($rShellHidden.outcomes)[0].kind -eq 'prompt' -and @($rShellHidden.outcomes)[1].kind -eq 'done' -and [string]@($rShellHidden.outcomes)[1].subtitle -match 'cmd')
            Assert-Qa -Name 'stt_route_shell_confirm_not_bypassable' -Condition $hiddenOk ($rShellHidden | ConvertTo-Json -Compress -Depth 6) -Severity 'severe' -Category 'stt'
            $rAlarm = (& $sttExe --route-command 'Jarvis, alarm at 7:30' --data-dir $routeDir 2>&1 | Out-String) | ConvertFrom-Json
            Assert-Qa -Name 'stt_route_alarm_dry_run' -Condition ($rAlarm.outcomes[0].kind -eq 'done' -and [string]$rAlarm.outcomes[0].subtitle -match '07:30') ($rAlarm | ConvertTo-Json -Compress -Depth 6) -Severity 'severe' -Category 'stt'
            # STT 0.2.1 parser fixes: midnight is 00:00, invalid minutes rejected.
            $rNight = (& $sttExe --route-command 'Jarvis, alarm at 12 am' --data-dir $routeDir 2>&1 | Out-String) | ConvertFrom-Json
            Assert-Qa -Name 'stt_route_alarm_midnight_fix' -Condition ($rNight.outcomes[0].kind -eq 'done' -and [string]$rNight.outcomes[0].subtitle -match '00:00') ($rNight | ConvertTo-Json -Compress -Depth 6) -Severity 'severe' -Category 'stt'
            $rBadTime = (& $sttExe --route-command 'Jarvis, alarm at 7 90' --data-dir $routeDir 2>&1 | Out-String) | ConvertFrom-Json
            Assert-Qa -Name 'stt_route_alarm_invalid_minutes_rejected' -Condition ($rBadTime.outcomes[0].kind -eq 'error' -and [string]$rBadTime.outcomes[0].title -match 'Invalid value') ($rBadTime | ConvertTo-Json -Compress -Depth 6) -Severity 'severe' -Category 'stt'
            # STT 0.2.1: close-window confirmation stays bound to a synthetic (never
            # closable) target in dry-run and accepts the auto-confirm reply.
            $rClose = (& $sttExe --route-command 'Jarvis, close window' --route-confirm --data-dir $routeDir 2>&1 | Out-String) | ConvertFrom-Json
            $closeOk = (@($rClose.outcomes).Count -eq 2 -and @($rClose.outcomes)[0].kind -eq 'prompt' -and @($rClose.outcomes)[1].kind -eq 'done' -and [string]@($rClose.outcomes)[1].subtitle -match 'Close the active window')
            Assert-Qa -Name 'stt_route_close_window_target_dry_run' -Condition $closeOk ($rClose | ConvertTo-Json -Compress -Depth 6) -Severity 'severe' -Category 'stt'
            $rBad = (& $sttExe --route-command 'Jarvis, abracadabra' --data-dir $routeDir 2>&1 | Out-String) | ConvertFrom-Json
            Assert-Qa -Name 'stt_route_unknown_command_rejected' -Condition ($rBad.outcomes[0].kind -eq 'error') ($rBad | ConvertTo-Json -Compress -Depth 6) -Severity 'severe' -Category 'stt'
            Assert-Qa -Name 'stt_route_dry_run_creates_no_alarms' -Condition (-not (Test-Path -LiteralPath (Join-Path $routeDir 'stt\alarms.json'))) 'alarms.json must not exist' -Severity 'moderate' -Category 'stt'
            # STT 0.2.3: --check-config validates the RAW file (no silent clamping).
            $rawDir = Join-Path $env:TEMP ('dsm-stt-rawcfg-' + [Guid]::NewGuid().ToString('N').Substring(0, 8))
            New-Item -ItemType Directory -Force -Path (Join-Path $rawDir 'stt') | Out-Null
            try {
                $rawCases = @(
                    @{ n = 'bad_type'; t = '{"custom_commands":[{"phrases":["x"],"type":"python","target":"print(1)"}]}' },
                    @{ n = 'empty_target'; t = '{"custom_commands":[{"phrases":["x"],"type":"cmd","target":""}]}' },
                    @{ n = 'corrupt_json'; t = '{ broken json' }
                )
                foreach ($rcse in $rawCases) {
                    [IO.File]::WriteAllText((Join-Path $rawDir 'stt\config.json'), $rcse.t, (New-Object System.Text.UTF8Encoding($false)))
                    $rawOut = (& $sttExe --check-config --data-dir $rawDir 2>&1 | Out-String)
                    $rawCode = $LASTEXITCODE
                    $rawJson = $null; try { $rawJson = $rawOut | ConvertFrom-Json } catch {}
                    Assert-Qa -Name ('stt_check_config_raw_rejects_' + $rcse.n) -Condition ($rawCode -eq 2 -and $null -ne $rawJson -and $rawJson.ok -eq $false -and @($rawJson.errors).Count -ge 1) ("exit=" + $rawCode + " out=" + $rawOut.Trim()) -Severity 'severe' -Category 'stt'
                }
            } finally { Remove-Item -LiteralPath $rawDir -Recurse -Force -ErrorAction SilentlyContinue }
        } finally { Remove-Item -LiteralPath $routeDir -Recurse -Force -ErrorAction SilentlyContinue }

        # 0.5 s of silence as a 16 kHz mono PCM16 WAV: runs the real model/VAD/file
        # pipeline without opening any microphone.
        $wav = Join-Path $env:TEMP ("dsm-stt-silence-" + [Guid]::NewGuid().ToString('N').Substring(0, 8) + '.wav')
        $wavData = Join-Path $env:TEMP ("dsm-stt-wavdata-" + [Guid]::NewGuid().ToString('N').Substring(0, 8))
        New-Item -ItemType Directory -Force -Path $wavData | Out-Null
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
            $feedOut = & $sttExe --feed-wav $wav --lang ru --data-dir $wavData 2>&1 | Out-String
            Assert-Qa -Name 'stt_feed_wav_silence_pipeline' -Condition ($LASTEXITCODE -eq 0) -Detail ("exit=" + $LASTEXITCODE + " out=" + $feedOut.Trim()) -Severity 'severe' -Category 'stt'
            # STT 0.2.5: voice audio lives only in RAM and is zeroized after ASR;
            # the extension must never write audio files anywhere (data dir included).
            $audioLeft = @(Get-ChildItem -LiteralPath $wavData -Recurse -File -ErrorAction SilentlyContinue | Where-Object { @('.wav', '.pcm', '.raw', '.ogg', '.mp3', '.flac') -contains $_.Extension.ToLowerInvariant() })
            $filesLeft = @(Get-ChildItem -LiteralPath $wavData -Recurse -File -ErrorAction SilentlyContinue | ForEach-Object { $_.Name })
            Assert-Qa -Name 'stt_feed_wav_leaves_no_audio_files' -Condition ($audioLeft.Count -eq 0) -Detail ("audioFiles=" + $audioLeft.Count + " allFiles=" + ($filesLeft -join ',')) -Severity 'severe' -Category 'stt'
        } finally {
            Remove-Item -LiteralPath $wav -ErrorAction SilentlyContinue
            Remove-Item -LiteralPath $wavData -Recurse -Force -ErrorAction SilentlyContinue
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
                $sttCfg0 = Invoke-QaApi -App $app -Path '/api/stt/config'
                Assert-Qa -Name 'stt_api_config_defaults' -Condition ($sttCfg0.ok -eq $true -and [string]$sttCfg0.config.language -eq 'auto' -and [string]$sttCfg0.config.voice_mode -eq 'auto' -and [string]$sttCfg0.config.wake_word -eq 'jarvis' -and $sttCfg0.config.wake_word_required -eq $false -and $sttCfg0.config.dry_run -eq $false -and $sttCfg0.config.shell_enabled -eq $false -and [int]$sttCfg0.config.volume_step -eq 10) -Detail ($sttCfg0.config | ConvertTo-Json -Compress) -Severity 'severe' -Category 'stt'
                $sttPut1 = Invoke-QaApi -App $app -Method 'PUT' -Path '/api/stt/config' -Body @{ language = 'en'; voice_mode = 'commands'; wake_word_required = $true; dry_run = $true; shell_enabled = $true; mute_button = $true; volume_step = 25 }
                Assert-Qa -Name 'stt_api_config_roundtrip' -Condition ($sttPut1.ok -eq $true -and [string]$sttPut1.config.language -eq 'en' -and [string]$sttPut1.config.voice_mode -eq 'commands' -and $sttPut1.config.wake_word_required -eq $true -and $sttPut1.config.dry_run -eq $true -and $sttPut1.config.shell_enabled -eq $true -and [int]$sttPut1.config.volume_step -eq 25) -Detail ($sttPut1.config | ConvertTo-Json -Compress) -Severity 'severe' -Category 'stt'
                [void](Invoke-QaApi -App $app -Method 'POST' -Path '/api/extensions/toggle' -Body @{ id = 'stt'; enabled = $true })
                $run = Wait-QaUntil -TimeoutSec 12 -Condition { $d = Invoke-QaApi -App $app -Path '/api/extensions'; $x = @($d.extensions | Where-Object { $_.id -eq 'stt' }); if ($x.Count -eq 1 -and $x[0].valid -eq $true -and $x[0].running -eq $true -and $x[0].status -eq 'running' -and $null -eq $x[0].error) { $d } else { $null } }
                Assert-Qa -Name 'stt_extension_runs_in_host' -Condition ($null -ne $run) -Detail '' -Severity 'severe' -Category 'stt'
                Start-Sleep -Milliseconds 700
                $live = Invoke-QaApi -App $app -Path '/api/extensions'
                $x = @($live.extensions | Where-Object { $_.id -eq 'stt' })
                Assert-Qa -Name 'stt_alive_idle_without_capture' -Condition ($x.Count -eq 1 -and $x[0].running -eq $true -and $x[0].status -eq 'running' -and -not $app.Proc.HasExited) -Detail ("status=" + $x[0].status) -Severity 'severe' -Category 'stt'
                # Saving settings while STT is running restarts the extension so the new language/mode applies immediately.
                $sttPut2 = Invoke-QaApi -App $app -Method 'PUT' -Path '/api/stt/config' -Body @{ language = 'ru'; voice_mode = 'auto'; wake_word_required = $false; dry_run = $false; shell_enabled = $false; volume_step = 10 }
                Assert-Qa -Name 'stt_api_config_restart_requested' -Condition ($sttPut2.ok -eq $true -and $sttPut2.restarted -eq $true -and [string]$sttPut2.config.language -eq 'ru' -and [string]$sttPut2.config.voice_mode -eq 'auto' -and $sttPut2.config.wake_word_required -eq $false -and $sttPut2.config.shell_enabled -eq $false) -Detail ("restarted=" + $sttPut2.restarted + " cfg=" + ($sttPut2.config | ConvertTo-Json -Compress)) -Severity 'severe' -Category 'stt'
                $run2 = Wait-QaUntil -TimeoutSec 12 -Condition { $d = Invoke-QaApi -App $app -Path '/api/extensions'; $y = @($d.extensions | Where-Object { $_.id -eq 'stt' }); if ($y.Count -eq 1 -and $y[0].running -eq $true -and $y[0].status -eq 'running' -and $null -eq $y[0].error) { $d } else { $null } }
                Assert-Qa -Name 'stt_running_after_config_restart' -Condition ($null -ne $run2 -and -not $app.Proc.HasExited) -Detail '' -Severity 'severe' -Category 'stt'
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
