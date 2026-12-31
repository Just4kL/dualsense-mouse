param(
    [Parameter(Mandatory = $true)][string]$OutFile,
    [string]$RepoRoot = (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)),
    [string]$Exe = ''
)
. (Join-Path $PSScriptRoot 'common.ps1')
. (Join-Path $PSScriptRoot 'cdp-eval.ps1')
Set-QaSuite 'web-ui'
$repo = (Resolve-Path $RepoRoot).Path
if (-not $Exe) { $Exe = Join-Path $repo 'dist\DualSenseMouse.exe' }
$version = ''
$cargo = Get-Content (Join-Path $repo 'Cargo.toml') -Raw -Encoding UTF8
if ($cargo -match '(?m)^\s*version\s*=\s*"([^"]+)"') { $version = $Matches[1] }
$extVersion = ''
$extJson = Get-Content (Join-Path $repo 'extensions\swipe-keypad\extension.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$extVersion = [string]$extJson.version
$sttVersion = ''
$sttJson = Get-Content (Join-Path $repo 'extensions\stt\extension.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$sttVersion = [string]$sttJson.version

function New-QaAudioWavBytes {
    param([int]$Rate = 48000, [int]$DurationMs = 250, [double]$Frequency = 440.0, [double]$Amplitude = 0.2, [switch]$Silent)
    $frames = [int][math]::Round($Rate * $DurationMs / 1000.0)
    $dataBytes = $frames * 2
    $ms = New-Object System.IO.MemoryStream
    $bw = New-Object System.IO.BinaryWriter($ms)
    try {
        $ascii = [Text.Encoding]::ASCII
        $bw.Write($ascii.GetBytes('RIFF'))
        $bw.Write([int](36 + $dataBytes))
        $bw.Write($ascii.GetBytes('WAVE'))
        $bw.Write($ascii.GetBytes('fmt '))
        $bw.Write([int]16)
        $bw.Write([int16]1)
        $bw.Write([int16]1)
        $bw.Write([int]$Rate)
        $bw.Write([int]($Rate * 2))
        $bw.Write([int16]2)
        $bw.Write([int16]16)
        $bw.Write($ascii.GetBytes('data'))
        $bw.Write([int]$dataBytes)
        for ($i = 0; $i -lt $frames; $i++) {
            $v = 0.0
            if (-not $Silent) { $v = $Amplitude * [math]::Sin(2.0 * [math]::PI * $Frequency * $i / $Rate) }
            $bw.Write([int16][math]::Round([math]::Max(-1.0, [math]::Min(1.0, $v)) * 32767.0))
        }
        $bw.Flush()
        # Unary comma prevents PowerShell from enumerating the byte[] into boxed bytes.
        return ,$ms.ToArray()
    } finally { $bw.Dispose(); $ms.Dispose() }
}

function New-QaTempoClickWavBytes {
    # Synthetic click track with a known BPM for Tempo Reader API tests.
    param([int]$Rate = 48000, [int]$DurationMs = 6000, [double]$Bpm = 120.0)
    $frames = [int][math]::Round($Rate * $DurationMs / 1000.0)
    $vals = New-Object 'double[]' $frames
    $period = 60.0 / $Bpm
    $t = 0.0
    $clickLen = [int]($Rate * 0.03)
    while ($t -lt ($DurationMs / 1000.0)) {
        $start = [int]($t * $Rate)
        for ($i = 0; $i -lt $clickLen -and ($start + $i) -lt $frames; $i++) {
            $x = $i / [double]$Rate
            $env = [math]::Exp(-$x * 100.0)
            $vals[$start + $i] += [math]::Sin(2.0 * [math]::PI * 140.0 * $x) * $env * 0.8
        }
        $t += $period
    }
    $dataBytes = $frames * 2
    $ms = New-Object System.IO.MemoryStream
    $bw = New-Object System.IO.BinaryWriter($ms)
    try {
        $ascii = [Text.Encoding]::ASCII
        $bw.Write($ascii.GetBytes('RIFF')); $bw.Write([int](36 + $dataBytes)); $bw.Write($ascii.GetBytes('WAVE'))
        $bw.Write($ascii.GetBytes('fmt ')); $bw.Write([int]16); $bw.Write([int16]1); $bw.Write([int16]1)
        $bw.Write([int]$Rate); $bw.Write([int]($Rate * 2)); $bw.Write([int16]2); $bw.Write([int16]16)
        $bw.Write($ascii.GetBytes('data')); $bw.Write([int]$dataBytes)
        for ($i = 0; $i -lt $frames; $i++) {
            $v = [math]::Max(-1.0, [math]::Min(1.0, $vals[$i]))
            $bw.Write([int16][math]::Round($v * 32767.0))
        }
        $bw.Flush()
        return ,$ms.ToArray()
    } finally { $bw.Dispose(); $ms.Dispose() }
}

function New-QaAudioMidiBytes {
    # Original 1-note SMF format 0 (tempo 120 BPM, program 8, C4 for 0.5 s).
    return ,[byte[]]@(
        0x4D,0x54,0x68,0x64, 0x00,0x00,0x00,0x06, 0x00,0x00, 0x00,0x01, 0x01,0xE0,
        0x4D,0x54,0x72,0x6B, 0x00,0x00,0x00,0x17,
        0x00,0xFF,0x51,0x03,0x07,0xA1,0x20,
        0x00,0xC0,0x08,
        0x00,0x90,0x3C,0x5A,
        0x83,0x60,0x80,0x3C,0x00,
        0x00,0xFF,0x2F,0x00
    )
}

function Invoke-QaRawHttp {
    param([int]$Port, [string]$RequestText, [int]$TimeoutMs = 6000)
    $client = New-Object System.Net.Sockets.TcpClient
    try {
        $client.Connect('127.0.0.1', $Port)
        $stream = $client.GetStream()
        $stream.ReadTimeout = $TimeoutMs
        $stream.WriteTimeout = $TimeoutMs
        $bytes = [Text.Encoding]::UTF8.GetBytes($RequestText)
        $stream.Write($bytes, 0, $bytes.Length)
        $stream.Flush()
        $buf = New-Object byte[] 8192
        $ms = New-Object System.IO.MemoryStream
        $deadline = (Get-Date).AddMilliseconds($TimeoutMs)
        while ((Get-Date) -lt $deadline) {
            try { $n = $stream.Read($buf, 0, $buf.Length) } catch { break }
            if ($n -le 0) { break }
            $ms.Write($buf, 0, $n)
            $text = [Text.Encoding]::UTF8.GetString($ms.ToArray())
            if ($text -match '\r\n\r\n') {
                $m = [regex]::Match($text, '(?i)Content-Length:\s*(\d+)')
                if ($m.Success) {
                    $headLen = $text.IndexOf("`r`n`r`n") + 4
                    if (($ms.Length - $headLen) -ge [int]$m.Groups[1].Value) { break }
                } else { break }
            }
        }
        return [Text.Encoding]::UTF8.GetString($ms.ToArray())
    } finally { $client.Close() }
}

$app = Start-QaApp -Exe $Exe -Tag 'webui'
$steamFixtureRoot = Join-Path $app.DataDir 'steam-fixture'
$steamFixtureArt = $null
try {
    # Synthetic local Steam fixture: deterministic wallpaper source with no
    # dependency on Steam being installed on the build host.
    $steamFixtureArt = New-QaSteamFixture -Root $steamFixtureRoot
    Assert-Qa -Name 'steam_qa_fixture_art_size' -Condition ((Test-Path -LiteralPath $steamFixtureArt) -and ((Get-Item -LiteralPath $steamFixtureArt).Length -gt 8192)) -Detail ("bytes=" + $(if (Test-Path -LiteralPath $steamFixtureArt) { (Get-Item -LiteralPath $steamFixtureArt).Length } else { 0 })) -Severity 'moderate' -Category 'ui'
} catch {
    Assert-Qa -Name 'steam_qa_fixture_art_size' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui'
}
try {
    Assert-Qa -Name 'app_started_http_url' -Condition ($app.Port -gt 0 -and $app.Token.Length -eq 64) -Detail ("port=" + $app.Port) -Severity 'severe' -Category 'ui'
    if ($app.Port -gt 0) {
        $boot = $null
        $boot = Wait-QaUntil -TimeoutSec 15 -Condition { $b = Invoke-QaApi -App $app -Path '/api/bootstrap'; if ($b.version) { $b } else { $null } }
        Assert-Qa -Name 'bootstrap_available' -Condition ($null -ne $boot) -Detail '' -Severity 'severe' -Category 'ui'
        if ($boot) {
            Assert-Qa -Name 'bootstrap_version' -Condition ([string]$boot.version -eq $version) -Detail ("version=" + $boot.version) -Severity 'severe' -Category 'ui'
            Assert-Qa -Name 'license_status_defaults' -Condition ($null -ne $boot.license -and $boot.license.gating_enabled -eq $false -and [string]$boot.license.source -eq 'none' -and $boot.license.active -eq $false) -Detail ("source=" + $boot.license.source) -Severity 'severe' -Category 'ui'
            Assert-Qa -Name 'ui_effects_default_auto' -Condition ([string]$boot.config.app.ui_effects -eq 'auto') -Detail ("value=" + $boot.config.app.ui_effects) -Severity 'moderate' -Category 'ui'
            Assert-Qa -Name 'ui_effect_theme_default_auto' -Condition ([string]$boot.config.app.ui_effect_theme -eq 'auto') -Detail ("value=" + $boot.config.app.ui_effect_theme) -Severity 'moderate' -Category 'ui'
            Assert-Qa -Name 'ui_steam_wallpaper_default_off' -Condition ($boot.config.app.ui_steam_wallpaper -eq $false) -Detail ("value=" + $boot.config.app.ui_steam_wallpaper) -Severity 'moderate' -Category 'ui'
            Assert-Qa -Name 'rc97_clock_palette_default_auto' -Condition ([string]$boot.config.app.clock_palette -eq 'auto') -Detail ("value=" + $boot.config.app.clock_palette) -Severity 'moderate' -Category 'ui'
            Assert-Qa -Name 'legacy_gamepad_default_on' -Condition ($boot.config.app.legacy_gamepad -eq $true) -Detail ("value=" + $boot.config.app.legacy_gamepad) -Severity 'severe' -Category 'ui'
            Assert-Qa -Name 'ui_lang_default_ru' -Condition ([string]$boot.config.app.ui_lang -eq 'ru') -Detail ("value=" + $boot.config.app.ui_lang) -Severity 'severe' -Category 'ui'
            Assert-Qa -Name 'ui_variant_default_classic' -Condition ([string]$boot.config.app.ui_variant -eq 'classic') -Detail ("value=" + $boot.config.app.ui_variant) -Severity 'severe' -Category 'ui'
            $mdBoot = $boot.display.mouse_driver
            Assert-Qa -Name 'mouse_driver_gamepad_status_fields' -Condition ($null -ne $mdBoot -and ($mdBoot.PSObject.Properties.Name -contains 'gamepad_supported') -and ($mdBoot.PSObject.Properties.Name -contains 'gamepad_sends') -and ($mdBoot.PSObject.Properties.Name -contains 'gamepad_last')) -Detail ("fields=" + (($mdBoot.PSObject.Properties.Name) -join ',')) -Severity 'severe' -Category 'ui'
            $steamOff = Invoke-QaApi -App $app -Path '/api/steam/recent'
            $steamOffOk = ($steamOff.ok -eq $true) -and ($steamOff.steam.enabled -eq $false) -and ($null -eq $steamOff.steam.wallpaper) -and (@($steamOff.steam.games).Count -eq 0)
            Assert-Qa -Name 'steam_recent_disabled_by_default' -Condition $steamOffOk -Detail ("enabled=" + $steamOff.steam.enabled) -Severity 'moderate' -Category 'ui'
            Assert-Qa -Name 'battery_residual_status_defaults' -Condition ([string]$boot.battery_health.residual_status -eq 'not_measured' -and [int]$boot.battery_health.measurements_count -eq 0 -and $boot.battery_health.PSObject.Properties.Name -contains 'collector_alive') -Detail ("status=" + $boot.battery_health.residual_status) -Severity 'moderate' -Category 'ui'
            Assert-Qa -Name 'extension_swipe_discovered' -Condition (@($boot.extensions | Where-Object { $_.id -eq 'swipe-keypad' -and $_.valid -eq $true -and [string]$_.version -eq $extVersion }).Count -eq 1) -Detail ("ext=" + $extVersion) -Severity 'severe' -Category 'ui'
            Assert-Qa -Name 'updates_pin_optional_by_default' -Condition ($boot.updates.security.pin_required -eq $false) -Detail ("sec=" + $boot.updates.security.pin_required) -Severity 'severe' -Category 'ui'
            Assert-Qa -Name 'auto_update_default_off' -Condition ($boot.config.app.auto_update -eq $false -and $boot.updates.auto_update -eq $false) -Detail ("config=" + $boot.config.app.auto_update + " updates=" + $boot.updates.auto_update) -Severity 'severe' -Category 'ui'
            Assert-Qa -Name 'update_pin_required_default_off' -Condition ($boot.config.app.update_pin_required -eq $false) -Detail ("value=" + $boot.config.app.update_pin_required) -Severity 'severe' -Category 'ui'
            Assert-Qa -Name 'hide_pin_from_capture_default_off' -Condition ($boot.config.app.hide_pin_from_capture -eq $false -and $boot.updates.hide_pin_from_capture -eq $false) -Detail ("config=" + $boot.config.app.hide_pin_from_capture + " updates=" + $boot.updates.hide_pin_from_capture) -Severity 'moderate' -Category 'ui'
            Assert-Qa -Name 'feedback_default_auto' -Condition ([string]$boot.config.app.gamepad_feedback -eq 'auto') -Detail ("value=" + $boot.config.app.gamepad_feedback) -Severity 'moderate' -Category 'ui'
            Assert-Qa -Name 'display_controller_fields' -Condition ([string]$boot.display.controller_name -eq 'DualSense' -and [string]$boot.display.controller_kind -eq 'dualsense') -Detail ("name=" + $boot.display.controller_name + " kind=" + $boot.display.controller_kind) -Severity 'moderate' -Category 'ui'
            Assert-Qa -Name 'bootstrap_reports_status' -Condition ($null -ne $boot.reports -and $boot.reports.PSObject.Properties.Name -contains 'pending') -Detail '' -Severity 'moderate' -Category 'ui'
            $ghDef = $boot.config.app.game_haptics
            Assert-Qa -Name 'energy_saver_default_on' -Condition ($boot.config.app.energy_saver -eq $true) -Detail ("value=" + $boot.config.app.energy_saver) -Severity 'moderate' -Category 'ui'
            Assert-Qa -Name 'game_haptics_default_off' -Condition ($null -ne $ghDef -and $ghDef.enabled -eq $false -and [int]$ghDef.port -eq 5300 -and $ghDef.rumble -eq $true -and $ghDef.triggers -eq $true -and $ghDef.gear_pulse -eq $true) -Detail ("gh=" + ($ghDef | ConvertTo-Json -Compress)) -Severity 'moderate' -Category 'ui'
        }

        # Static assets are served without a token and contain the app shell.
        $page = Invoke-WebRequest -Uri ($app.BaseUrl + '/') -UseBasicParsing -TimeoutSec 15
        $js = Invoke-WebRequest -Uri ($app.BaseUrl + '/app.js') -UseBasicParsing -TimeoutSec 15
        $css = Invoke-WebRequest -Uri ($app.BaseUrl + '/style.css') -UseBasicParsing -TimeoutSec 15
        Assert-Qa -Name 'static_index_served' -Condition ($page.StatusCode -eq 200 -and $page.Content -match 'DualSense Mouse') -Detail ("len=" + $page.Content.Length) -Severity 'severe' -Category 'ui'
        Assert-Qa -Name 'static_app_js_served' -Condition ($js.StatusCode -eq 200 -and $js.Content -match 'feedbackCardBodyHtml') -Detail ("len=" + $js.Content.Length) -Severity 'severe' -Category 'ui'
        Assert-Qa -Name 'static_style_served' -Condition ($css.StatusCode -eq 200 -and $css.Content.Length -gt 1000) -Detail ("len=" + $css.Content.Length) -Severity 'moderate' -Category 'ui'
        Assert-Qa -Name 'simple_gyro_card_js_present' -Condition ($js.Content -match 'simple-gyro-card' -and $js.Content -match 'gyroVerifyHtml') -Detail '' -Severity 'severe' -Category 'ui'
        Assert-Qa -Name 'gyro_safe_default_in_js' -Condition ($js.Content -match "gyro_activation:\s*'l3'") -Detail '' -Severity 'moderate' -Category 'ui'
        Assert-Qa -Name 'rollback_and_controller_ui_js_present' -Condition ($js.Content -match 'upd-rollback' -and $js.Content -match 'controller_name' -and $js.Content -match 'DualShock 4') -Detail '' -Severity 'moderate' -Category 'ui'
        Assert-Qa -Name 'profile_gyro_override_ui_present' -Condition ($js.Content -match 'data-prof-gyro-override' -and $js.Content -match 'data-pg-range' -and $js.Content -match 'profileGyroFromGlobal') -Detail '' -Severity 'moderate' -Category 'ui'

        # 0.2.6 UX pass: tabbed System/Profile editors, energy saver card, Forza game haptics.
        $hasUxJs = ($js.Content -match 'data-sys-tab') -and ($js.Content -match 'layoutSystemTabs') -and ($js.Content -match 'data-pe-tab') -and ($js.Content -match 'systemEnergyCardHtml') -and ($js.Content -match 'data-game-hap-toggle') -and ($js.Content -match 'updateGameHapticsDom') -and ($js.Content -match 'simple-col-main') -and ($js.Content -match 'upd-changelog') -and ($js.Content -match 'upd-foot')
        Assert-Qa -Name 'ux_026_tabs_energy_and_game_haptics_js' -Condition $hasUxJs -Detail '' -Severity 'severe' -Category 'ui'
        $hasUxCss = ($css.Content -match '\.sys-tab') -and ($css.Content -match '\.energy-timeline') -and ($css.Content -match '\.simple-col\b') -and ($css.Content -match '\.rec-fold') -and ($css.Content -match '\.bind-grid') -and ($css.Content -match '\.sys-fold')
        Assert-Qa -Name 'ux_026_layout_css_present' -Condition $hasUxCss -Detail '' -Severity 'moderate' -Category 'ui'
        Assert-Qa -Name 'recommendations_guide_folded' -Condition ($page.Content -match '<details class="rec-fold" id="rec-guide"') -Detail '' -Severity 'moderate' -Category 'ui'

        # 0.2.7 voice operator (STT 0.2.0): Jarvis card, language/mode/permits.
        $hasSttUi = ($js.Content -match 'sttCardHtml') -and ($js.Content -match 'data-stt-lang') -and ($js.Content -match 'data-stt-mode') -and ($js.Content -match 'data-stt-record') -and ($js.Content -match 'data-stt-max') -and ($js.Content -match 'data-stt-toggle') -and ($js.Content -match 'wake_word_required') -and ($js.Content -match '/api/stt/config') -and ($css.Content -match '\.stt-grid') -and ($css.Content -match '\.stt-examples')
        Assert-Qa -Name 'stt_voice_operator_ui_present' -Condition $hasSttUi -Detail '' -Severity 'severe' -Category 'ui'
        # 0.2.8/0.2.9 updater safety toggles: auto-install and PIN are opt-in, capture exclusion opt-in.
        $hasUpdSafetyUi = ($js.Content -match 'auto_update: app\.auto_update === true') -and ($js.Content -match 'pin_required: app\.update_pin_required === true') -and ($js.Content -match 'data-app-toggle="update_pin_required"|data-simple-app-toggle="update_pin_required"') -and ($js.Content -match 'data-app-toggle="hide_pin_from_capture"|data-simple-app-toggle="hide_pin_from_capture"') -and ($js.Content -match "auto_update: false")
        Assert-Qa -Name 'updates_safe_defaults_ui_present' -Condition $hasUpdSafetyUi -Detail '' -Severity 'severe' -Category 'ui'
        # 0.2.9: "Обновить всё", update banner and deep link to the Updates section.
        $hasUpdNewUi = ($js.Content -match 'data-update-install-all') -and ($js.Content -match 'installAllUpdates') -and ($js.Content -match '/api/updates/install-all') -and ($js.Content -match 'openUpdatesSection') -and ($js.Content -match 'focusUpdatesCard') -and ($js.Content -match 'data-banner-action="open-updates"') -and ($js.Content -match "k === 'go'") -and ($js.Content -match 'state\.deepLink')
        Assert-Qa -Name 'updates_install_all_banner_deeplink_ui_present' -Condition $hasUpdNewUi -Detail '' -Severity 'severe' -Category 'ui'
        $sttUi = Invoke-QaApi -App $app -Path '/api/stt/config'
        $sttUiOk = ($sttUi.ok -eq $true) -and ($null -ne $sttUi.config) -and ([string]$sttUi.config.language -eq 'auto') -and ([string]$sttUi.config.voice_mode -eq 'auto') -and ([string]$sttUi.config.wake_word -eq 'jarvis') -and ($sttUi.config.wake_word_required -eq $false) -and ($sttUi.config.shell_enabled -eq $false) -and ($sttUi.config.dry_run -eq $false) -and ($sttUi.config.toggle -eq $false) -and ([int]$sttUi.config.max_record_secs -eq 60)
        Assert-Qa -Name 'stt_config_api_defaults' -Condition $sttUiOk -Detail ("config=" + ($sttUi.config | ConvertTo-Json -Compress)) -Severity 'severe' -Category 'ui'
        # RC9.7: STT 0.2.7 recording toggle (press ON / press OFF) and 1..=300 s cap.
        try {
            $stTog1 = Invoke-QaApi -App $app -Method 'PUT' -Path '/api/stt/config' -Body @{ toggle = $true; max_record_secs = 999 }
            $stTogOk1 = ($stTog1.ok -eq $true) -and ($stTog1.config.toggle -eq $true) -and ([int]$stTog1.config.max_record_secs -eq 300)
            $stTog2 = Invoke-QaApi -App $app -Method 'PUT' -Path '/api/stt/config' -Body @{ toggle = $false; max_record_secs = 0 }
            $stTogOk2 = ($stTog2.ok -eq $true) -and ($stTog2.config.toggle -eq $false) -and ([int]$stTog2.config.max_record_secs -eq 1)
            $stTog3 = Invoke-QaApi -App $app -Method 'PUT' -Path '/api/stt/config' -Body @{ toggle = $false; max_record_secs = 60 }
            $stTogOk3 = ($stTog3.ok -eq $true) -and ($stTog3.config.toggle -eq $false) -and ([int]$stTog3.config.max_record_secs -eq 60)
            Assert-Qa -Name 'rc97_stt_toggle_recording_config_roundtrip' -Condition ($stTogOk1 -and $stTogOk2 -and $stTogOk3) -Detail ("on=" + $stTog1.config.toggle + "/" + $stTog1.config.max_record_secs + " low=" + $stTog2.config.max_record_secs + " reset=" + $stTog3.config.toggle + "/" + $stTog3.config.max_record_secs) -Severity 'severe' -Category 'stt'
        } catch { Assert-Qa -Name 'rc97_stt_toggle_recording_config_roundtrip' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'stt' }
        # RC9.7: digital 7-segment clock (header chip + Home card): config field
        # round-trips through /api/config and old configs default to `auto`.
        try {
            $bClk = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $cfgClk1 = $bClk.config | ConvertTo-Json -Depth 12 | ConvertFrom-Json
            $cfgClk1.app.clock_palette = 'silver'
            $putClk1 = Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $cfgClk1
            $bClk2 = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $clkSilver = ($putClk1.ok -eq $true) -and ([string]$bClk2.config.app.clock_palette -eq 'silver')
            $cfgClk2 = $bClk2.config | ConvertTo-Json -Depth 12 | ConvertFrom-Json
            $cfgClk2.app.clock_palette = 'red'
            $putClk2 = Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $cfgClk2
            $bClk3 = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $clkRed = ($putClk2.ok -eq $true) -and ([string]$bClk3.config.app.clock_palette -eq 'red')
            $cfgClk3 = $bClk3.config | ConvertTo-Json -Depth 12 | ConvertFrom-Json
            $cfgClk3.app.clock_palette = 'auto'
            $putClk3 = Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $cfgClk3
            $bClk4 = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $clkAuto = ($putClk3.ok -eq $true) -and ([string]$bClk4.config.app.clock_palette -eq 'auto')
            Assert-Qa -Name 'rc97_clock_palette_config_roundtrip' -Condition ($clkSilver -and $clkRed -and $clkAuto) -Detail ("silver=" + $clkSilver + " red=" + $clkRed + " auto=" + $clkAuto) -Severity 'severe' -Category 'ui'
        } catch { Assert-Qa -Name 'rc97_clock_palette_config_roundtrip' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }
        # 0.2.11: violet variant + Straight/Lean + per-marker custom colours round-trip;
        # invalid/unsafe colours are cleared server-side.
        try {
            $bClkU = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $cfgClkU = $bClkU.config | ConvertTo-Json -Depth 12 | ConvertFrom-Json
            $cfgClkU.app.clock_palette = 'violet'
            $cfgClkU.app.clock_lean = $false
            $cfgClkU.app.clock_colors = @{ d0 = '#FF00AA'; d1 = 'bad'; d2 = '#00C8FF'; d3 = ''; d4 = '#12345'; d5 = '#abcdef'; separators = '#00c8ff'; day = 'url(javascript:alert(1))'; date = '#102030' }
            $putClkU = Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $cfgClkU
            $bClkU2 = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $cu = $bClkU2.config.app.clock_colors
            $clkUOk = ($putClkU.ok -eq $true) -and ([string]$bClkU2.config.app.clock_palette -eq 'violet') -and ($bClkU2.config.app.clock_lean -eq $false) -and ([string]$cu.d0 -eq '#ff00aa') -and ([string]$cu.d1 -eq '') -and ([string]$cu.d2 -eq '#00c8ff') -and ([string]$cu.d4 -eq '') -and ([string]$cu.d5 -eq '#abcdef') -and ([string]$cu.separators -eq '#00c8ff') -and ([string]$cu.day -eq '') -and ([string]$cu.date -eq '#102030')
            Assert-Qa -Name 'rc98_clock_lean_colors_violet_config_roundtrip' -Condition $clkUOk -Detail ("palette=" + $bClkU2.config.app.clock_palette + " lean=" + $bClkU2.config.app.clock_lean + " d0=" + $cu.d0 + " d1=" + $cu.d1 + " d4=" + $cu.d4 + " day=" + $cu.day + " date=" + $cu.date) -Severity 'severe' -Category 'ui'
            $cfgClkR = $bClkU2.config | ConvertTo-Json -Depth 12 | ConvertFrom-Json
            $cfgClkR.app.clock_palette = 'auto'
            $cfgClkR.app.clock_lean = $true
            $cfgClkR.app.clock_colors = @{ d0 = ''; d1 = ''; d2 = ''; d3 = ''; d4 = ''; d5 = ''; separators = ''; day = ''; date = '' }
            [void](Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $cfgClkR)
            $bClkR = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $clkRestored = ([string]$bClkR.config.app.clock_palette -eq 'auto') -and ($bClkR.config.app.clock_lean -eq $true) -and ([string]$bClkR.config.app.clock_colors.d0 -eq '')
            Assert-Qa -Name 'rc98_clock_config_restored_after_roundtrip' -Condition $clkRestored -Detail ("palette=" + $bClkR.config.app.clock_palette + " lean=" + $bClkR.config.app.clock_lean + " d0='" + $bClkR.config.app.clock_colors.d0 + "'") -Severity 'moderate' -Category 'ui'
        } catch { Assert-Qa -Name 'rc98_clock_lean_colors_violet_config_roundtrip' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }

        $live = Invoke-QaApi -App $app -Path '/api/live'
        Assert-Qa -Name 'live_payload_has_motion_field' -Condition ($live.live.PSObject.Properties.Name -contains 'motion') -Detail '' -Severity 'moderate' -Category 'ui'
        $aim = $live.live.aim
        Assert-Qa -Name 'live_aim_has_direction_fields' -Condition ($null -ne $aim -and $aim.PSObject.Properties.Name -contains 'vx_dps' -and $aim.PSObject.Properties.Name -contains 'vy_dps') -Detail '' -Severity 'moderate' -Category 'ui'
        $energyLive = $live.live.energy
        $energyOk = ($null -ne $energyLive) -and ($energyLive.enabled -eq $true) -and ($energyLive.PSObject.Properties.Name -contains 'level') -and ($energyLive.PSObject.Properties.Name -contains 'idle_secs') -and ([string]$energyLive.state -in @('active', 'eco', 'deep', 'sleep')) -and (@($energyLive.thresholds).Count -eq 3) -and ([int]$energyLive.thresholds[0] -eq 60) -and ([int]$energyLive.thresholds[1] -eq 300) -and ([int]$energyLive.thresholds[2] -eq 1800)
        Assert-Qa -Name 'live_energy_fields_and_thresholds' -Condition $energyOk -Detail ("energy=" + ($energyLive | ConvertTo-Json -Compress)) -Severity 'severe' -Category 'ui'
        $ghLive = $live.live.game_haptics
        $ghLiveOk = ($null -ne $ghLive) -and ($ghLive.PSObject.Properties.Name -contains 'active') -and ($ghLive.PSObject.Properties.Name -contains 'packets') -and ($ghLive.PSObject.Properties.Name -contains 'listening') -and ($ghLive.PSObject.Properties.Name -contains 'gear')
        Assert-Qa -Name 'live_game_haptics_fields' -Condition $ghLiveOk -Detail ("gh=" + ($ghLive | ConvertTo-Json -Compress)) -Severity 'severe' -Category 'ui'

        # 0.2.10-rc1: battery health telemetry + external residual capacity.
        $hasBattUi = ($js.Content -match 'simple-battery-card') -and ($js.Content -match 'sys-battery-card') -and ($js.Content -match '/api/battery/measurement') -and ($js.Content -match 'data-battery-recommendation') -and ($js.Content -match 'Chalmers')
        Assert-Qa -Name 'battery_health_ui_present' -Condition $hasBattUi -Detail '' -Severity 'severe' -Category 'ui'
        $hasLicUi = ($js.Content -match 'data-license-source') -and ($js.Content -match 'sys-license-card') -and ($js.Content -match 'data-battery-export') -and ($js.Content -match '/api/battery/export.csv') -and ($js.Content -match 'data-battery-residual-status')
        Assert-Qa -Name 'license_and_battery_rc2_ui_present' -Condition $hasLicUi -Detail '' -Severity 'severe' -Category 'ui'
        # 0.2.10-rc3: first-run theme, daypart widget, snow layer, SOS find-gamepad, gamepad diagram.
        $hasRc3Ui = ($js.Content -match 'data-ob-theme') -and ($js.Content -match 'dataset\.daypart') -and ($js.Content -match 'fx-over') -and ($js.Content -match 'startFx') -and ($js.Content -match 'data-find-gamepad') -and ($js.Content -match '/api/gamepad/find') -and ($js.Content -match 'mountSimplePad') -and ($js.Content -match 'simple-pad-wrap') -and ($js.Content -match 'data-pad-shape') -and ($js.Content -match 'data-simple-effects') -and ($js.Content -match 'data-app-effects')
        Assert-Qa -Name 'rc3_theme_daypart_fx_gamepad_js_present' -Condition $hasRc3Ui -Detail '' -Severity 'severe' -Category 'ui'
        $hasRc3Css = ($css.Content -match 'fx-under') -and ($css.Content -match 'fx-over') -and ($css.Content -match '\.daypart-chip') -and ($css.Content -match '\.ds-pad') -and ($css.Content -match 'data-slot="0"') -and ($css.Content -match 'data-slot="11"')
        Assert-Qa -Name 'rc3_theme_daypart_fx_gamepad_css_present' -Condition $hasRc3Css -Detail '' -Severity 'severe' -Category 'ui'
        # 0.2.10-rc4: 12 mini-scenes, seasonal effects, local Steam wallpapers,
        # battery history/trend/reminder, WCAG AA token contrast.
        $scenesBlock = [regex]::Match($js.Content, '(?s)const DAYPART_SCENES = \[(.*?)\];').Groups[1].Value
        $sceneCount = ([regex]::Matches($scenesBlock, "\{ key: '")).Count
        $hasRc4Ui = ($sceneCount -eq 12) -and ($js.Content -match 'DAYPART_SCENES') -and ($js.Content -match 'daypart-scene') -and ($js.Content -match 'data-scene=') -and ($js.Content -match 'seasonEffectsKind') -and ($js.Content -match 'makeFxParticle') -and ($js.Content -match 'fx-wallpaper') -and ($js.Content -match '/api/steam/recent') -and ($js.Content -match '/api/battery/history') -and ($js.Content -match 'batteryTrendHtml') -and ($js.Content -match 'data-simple-effect-theme') -and ($js.Content -match 'data-simple-steam-wallpaper')
        Assert-Qa -Name 'rc4_scenes_seasonal_steam_battery_js_present' -Condition $hasRc4Ui -Detail ("scenes=" + $sceneCount) -Severity 'severe' -Category 'ui'
        $hasRc4Css = ($css.Content -match '\.fx-wallpaper') -and ($css.Content -match 'dpTwinkle') -and ($css.Content -match '\.battery-history') -and ($css.Content -match '\.simple-effects-row')
        Assert-Qa -Name 'rc4_scenes_steam_battery_css_present' -Condition $hasRc4Css -Detail '' -Severity 'severe' -Category 'ui'
        function Get-Rc4Luminance([string]$hex) {
            $h = $hex.TrimStart('#')
            $vals = @(0, 2, 4) | ForEach-Object {
                $c = [Convert]::ToInt32($h.Substring($_, 2), 16) / 255.0
                if ($c -le 0.03928) { $c / 12.92 } else { [Math]::Pow(($c + 0.055) / 1.055, 2.4) }
            }
            return 0.2126 * $vals[0] + 0.7152 * $vals[1] + 0.0722 * $vals[2]
        }
        function Get-Rc4Tokens([string]$block) {
            $map = @{}
            foreach ($m in [regex]::Matches($block, '--([\w-]+):\s*(#[0-9A-Fa-f]{6})')) { $map[$m.Groups[1].Value] = $m.Groups[2].Value }
            return $map
        }
        $cssText = [string]$css.Content
        $darkM = [regex]::Match($cssText, '(?s):root\s*\{([^}]*)\}')
        $lightM = [regex]::Match($cssText, '(?s):root\[data-theme="light"\]\s*\{([^}]*)\}')
        $themes = @{ dark = (Get-Rc4Tokens $darkM.Groups[1].Value); light = (Get-Rc4Tokens $lightM.Groups[1].Value) }
        $tokenMin = 99.0; $tokenWorst = ''
        foreach ($themeName in @('dark', 'light')) {
            $tk = $themes[$themeName]
            foreach ($fg in @('text', 'text-2', 'muted', 'faint', 'blue-ink', 'violet-ink', 'green-ink', 'amber-ink', 'red-ink')) {
                foreach ($bg in @('bg', 'bg-soft', 'surface', 'surface-2', 'surface-3')) {
                    if (-not ($tk.ContainsKey($fg) -and $tk.ContainsKey($bg))) { continue }
                    $l1 = Get-Rc4Luminance $tk[$fg]; $l2 = Get-Rc4Luminance $tk[$bg]
                    $ratio = ([Math]::Max($l1, $l2) + 0.05) / ([Math]::Min($l1, $l2) + 0.05)
                    if ($ratio -lt $tokenMin) { $tokenMin = $ratio; $tokenWorst = "$themeName $fg/$bg" }
                }
            }
        }
        $contrastOk = ($tokenMin -ge 4.5) -and $darkM.Success -and $lightM.Success
        Assert-Qa -Name 'rc4_theme_contrast_tokens_aa' -Condition $contrastOk -Detail ("min=" + [Math]::Round($tokenMin, 2) + " (" + $tokenWorst + ")") -Severity 'severe' -Category 'ui'
        # 0.2.10-rc5: global Auto/Sun/Moon switch, renamed inner tabs, reorganized System.
        $hasThemeSeg = ($page.Content -match 'id="hdr-theme-seg"') -and ($page.Content -match 'data-hdr-theme="auto"') -and ($page.Content -match 'data-hdr-theme="light"') -and ($page.Content -match 'data-hdr-theme="dark"') -and ($page.Content -match 'id="theme-live"') -and ($page.Content -match 'id="logs-log-level"')
        $hasRc5Ui = ($js.Content -match 'syncThemeControlsUi') -and ($js.Content -match 'is-resolved') -and ($js.Content -match "id: 'gamepad', label: 'Устройство'") -and ($js.Content -match "id: 'system', label: 'Системные'") -and ($js.Content -match 'renderAboutScreen') -and ($js.Content -match 'sys-relocate-fold') -and ($js.Content -match 'sizeFx\(c\)') -and ($js.Content -notmatch 'data-simple-theme') -and ($js.Content -notmatch 'data-app-theme')
        # 0.2.10-beta-rc6: "Оформление" is its own System tab (effects + Steam
        # wallpaper + selected-cover preview), no longer folded into "Ввод".
        $hasRc6Ui = ($js.Content -match "id: 'look', label: 'Оформление'") -and ($js.Content -match 'sys-look-card') -and ($js.Content -match 'steam-preview') -and ($js.Content -notmatch 'sys-look-fold')
        Assert-Qa -Name 'rc6_look_tab_and_steam_preview_js_present' -Condition $hasRc6Ui -Detail '' -Severity 'severe' -Category 'ui'
        $hasRc6Css = ($css.Content -match '\.steam-preview') -and ($css.Content -match '#sys-look-card') -and ($css.Content -match '\.steam-preview-name')
        Assert-Qa -Name 'rc6_look_tab_and_steam_preview_css_present' -Condition $hasRc6Css -Detail '' -Severity 'moderate' -Category 'ui'
        $hasXboxUi = ($js.Content -match 'Xbox Wireless Controller') -and ($page.Content -match 'Xbox Wireless') -and ($js.Content -notmatch 'DualSense или DualShock 4')
        Assert-Qa -Name 'rc6_xbox_wireless_controller_copy_present' -Condition $hasXboxUi -Detail '' -Severity 'moderate' -Category 'ui'
        # 0.2.10-beta-rc7: simple updates balance, version compare, Xbox simple mode, stale copy removed.
        $hasRc7Updates = ($js.Content -match 'function versionCmp') -and ($js.Content -match 'upd-simple-more') -and ($js.Content -match 'updateModuleRowHtml\(m, i, true\)') -and ($js.Content -match "shortTime\(u\.checked_at\)") -and ($css.Content -match '\.upd-simple-more')
        Assert-Qa -Name 'rc7_simple_updates_and_version_compare_present' -Condition $hasRc7Updates -Detail '' -Severity 'severe' -Category 'ui'
        $hasRc7XboxSimple = ($js.Content -match 'effectiveSimplePadKind') -and ($js.Content -match 'xbox_wireless') -and ($js.Content -match 'simple-conn-title') -and ($js.Content -match 'simple-pad-shape-seg') -and ($js.Content -match 'simple-pad-remember')
        Assert-Qa -Name 'rc7_xbox_simple_diagram_and_gyro_hidden_js' -Condition $hasRc7XboxSimple -Detail '' -Severity 'moderate' -Category 'ui'
        $devJargon = ($js.Content -match 'выключен \(rc2\)') -or ($js.Content -match 'не включён \(rc2\)') -or ($js.Content -match 'В rc2') -or ($js.Content -match 'rc2 skeleton') -or ($js.Content -match 'гейтинг') -or ($js.Content -match 'install\.ps1') -or ($js.Content -match 'driver/ репозитор') -or ($js.Content -match 'localconfig\.vdf') -or ($js.Content -match 'librarycache')
        Assert-Qa -Name 'rc7_no_dev_jargon_in_user_copy' -Condition (-not $devJargon) -Detail ("jargon=" + $devJargon) -Severity 'severe' -Category 'ui'
        $hasRc7Css = ($css.Content -match '--ctl-h:\s*38px') -and ($css.Content -match '\.seg \.seg-btn \{ min-height: 32px; \}') -and ($css.Content -match 'scroll-padding-top:\s*132px') -and ($css.Content -match 'max-width:\s*1080px') -and ($css.Content -match "stroke='%234B5B70'") -and ($css.Content -match '\.log-scroll \{ max-height') -and ($css.Content -match '\.rs-skip')
        Assert-Qa -Name 'rc7_control_heights_scroll_tablet_chevron_css' -Condition $hasRc7Css -Detail '' -Severity 'severe' -Category 'ui'
        $chevL1 = Get-Rc4Luminance '#4B5B70'; $chevL2 = Get-Rc4Luminance ([string]$themes['light']['surface-2'])
        $chevRatio = ([Math]::Max($chevL1, $chevL2) + 0.05) / ([Math]::Min($chevL1, $chevL2) + 0.05)
        Assert-Qa -Name 'rc7_select_chevron_light_contrast_aa' -Condition ($chevRatio -ge 3.0) -Detail ("ratio=" + [Math]::Round($chevRatio, 2) + " bg=" + $themes['light']['surface-2']) -Severity 'moderate' -Category 'ui'
        $earlyResp = Invoke-WebRequest -UseBasicParsing -Uri ($app.BaseUrl + '/theme-early.js') -TimeoutSec 15
        $earlyOk = ($page.Content -match 'src="/theme-early\.js"') -and ($earlyResp.StatusCode -eq 200) -and ($earlyResp.Content -match 'dsm-theme-resolved') -and ($js.Content -match "localStorage\.setItem\('dsm-theme-resolved'")
        Assert-Qa -Name 'rc7_theme_early_asset_prevents_flash' -Condition $earlyOk -Detail ("status=" + $earlyResp.StatusCode + " len=" + $earlyResp.Content.Length) -Severity 'moderate' -Category 'ui'
        $hasRc7A11y = ($js.Content -match 'ArrowRight') -and ($js.Content -match 'setSysTab\(btns\[idx\]\.dataset\.sysTab, true\)') -and ($page.Content -match 'id="save-text" aria-live="polite"') -and ($js.Content -match 'data-stt-shell-confirm') -and ($js.Content -match 'sttShellConfirm')
        Assert-Qa -Name 'rc7_tabs_arrow_keys_save_live_and_shell_confirm' -Condition $hasRc7A11y -Detail '' -Severity 'moderate' -Category 'ui'
        # Swipe-KeyPad 0.3.1 settings API (host card).
        $swCfg0 = Invoke-QaApi -App $app -Path '/api/swipe/config'
        $swCfg0Ok = ($swCfg0.ok -eq $true) -and ([int]$swCfg0.config.opacity -eq 65) -and ([string]$swCfg0.config.language -eq 'auto') -and ($swCfg0.config.auto_cap -eq $true) -and (@($swCfg0.config.quick_replies).Count -eq 0)
        Assert-Qa -Name 'rc7_swipe_config_defaults' -Condition $swCfg0Ok -Detail ("cfg=" + ($swCfg0.config | ConvertTo-Json -Compress)) -Severity 'severe' -Category 'ui'
        $swPut = Invoke-QaApi -App $app -Method 'PUT' -Path '/api/swipe/config' -Body @{ opacity = 0.5; language = 'en-US'; auto_cap = $false; quick_replies = @(' Ок ', 'Ок', 'Да') }
        $swPutOk = ($swPut.ok -eq $true) -and ([int]$swPut.config.opacity -eq 50) -and ([string]$swPut.config.language -eq 'en') -and ($swPut.config.auto_cap -eq $false) -and (@($swPut.config.quick_replies).Count -eq 2) -and ($swPut.config.quick_replies[0] -eq 'Ок')
        Assert-Qa -Name 'rc7_swipe_config_roundtrip' -Condition $swPutOk -Detail ("cfg=" + ($swPut.config | ConvertTo-Json -Compress)) -Severity 'severe' -Category 'ui'
        $swReset = Invoke-QaApi -App $app -Method 'PUT' -Path '/api/swipe/config' -Body @{ reset_adaptation = $true }
        $swCfg2 = Invoke-QaApi -App $app -Path '/api/swipe/config'
        $swResetOk = ($swReset.ok -eq $true) -and ($swReset.reset_adaptation -eq $true) -and ($swCfg2.ok -eq $true) -and ([int]$swCfg2.config.opacity -eq 50)
        Assert-Qa -Name 'rc7_swipe_config_reset_adaptation_one_shot' -Condition $swResetOk -Detail ("reset=" + $swReset.reset_adaptation) -Severity 'moderate' -Category 'ui'
        $hasSwipeUi = ($js.Content -match 'swipeCardHtml') -and ($js.Content -match 'sys-swipe-card') -and ($js.Content -match 'data-swipe-range') -and ($css.Content -match '\.swipe-replies-row')
        Assert-Qa -Name 'rc7_swipe_settings_card_present' -Condition $hasSwipeUi -Detail '' -Severity 'severe' -Category 'ui'
        # 0.2.10-beta-rc8: Credit / About screen, bundled offline docs and DOOM controls.
        $aboutSvg = Invoke-WebRequest -UseBasicParsing -Uri ($app.BaseUrl + '/credit-splash.svg') -TimeoutSec 15
        $hasRc8Splash = ($aboutSvg.StatusCode -eq 200) -and ($aboutSvg.Content -match '<svg') -and ($aboutSvg.Content -match 'Just4Sense') -and ($aboutSvg.Content -notmatch 'All rights reserved|CREDIT|DualSense Mouse v2|Just4KL brand')
        Assert-Qa -Name 'rc8_credit_splash_svg_served' -Condition $hasRc8Splash -Detail ("status=" + $aboutSvg.StatusCode + " len=" + $aboutSvg.Content.Length) -Severity 'severe' -Category 'ui'
        $aboutApi = Invoke-QaApi -App $app -Path '/api/about'
        $aboutSecs = if ($aboutApi.ok -eq $true -and $null -ne $aboutApi.about) { $aboutApi.about.sections } else { $null }
        $aboutSecLenOk = $true
        foreach ($k in @('release_notes', 'third_party', 'eula', 'license_policy', 'license')) {
            $sv = if ($null -ne $aboutSecs) { [string]$aboutSecs.$k } else { '' }
            if ($sv.Length -lt 80) { $aboutSecLenOk = $false }
        }
        $aboutApiOk = ($aboutApi.ok -eq $true) -and ($null -ne $aboutApi.about) -and ([string]$aboutApi.about.version -eq $version) -and ([string]$aboutApi.about.copyright -match '^© 2026 Just4Sense product of Just4KL brand\. All rights reserved\.$') -and ([string]$aboutApi.about.edition -eq 'direct') -and ([string]$aboutApi.about.splash -eq '/credit-splash.svg') -and $aboutSecLenOk -and ($null -ne $aboutApi.about.license)
        Assert-Qa -Name 'rc8_about_api_bundled_docs' -Condition $aboutApiOk -Detail ("version=" + $aboutApi.about.version + " edition=" + $aboutApi.about.edition + " secs=" + $aboutSecLenOk) -Severity 'severe' -Category 'ui'
        $hasRc8AboutUi = ($page.Content -match 'data-nav="about"') -and ($page.Content -match 'id="screen-about"') -and ($js.Content -match 'renderAboutScreen') -and ($js.Content -match 'aboutMdToHtml') -and ($js.Content -match '/api/about') -and ($js.Content -match '© 2026 Just4Sense product of Just4KL brand\. All rights reserved\.') -and ($css.Content -match '\.about-hero') -and ($css.Content -match '\.md-body') -and ($css.Content -match ':not\(\[data-nav="about"\]\)') -and ($js.Content -notmatch 'sys-about-fold')
        $hasRc8DoomUi = ($js.Content -match "cross:\s*'jump'") -and ($js.Content -match "square:\s*'fire'") -and ($js.Content -match "l1:\s*'prev_weapon'") -and ($js.Content -match "r1:\s*'next_weapon'") -and ($js.Content -match "DOOM_LAYOUTS = \[\['classic', 'Стандарт'\]\]") -and ($js.Content -match 'Прыжок \(×\)') -and ($js.Content -match 'Предыдущее оружие')
        Assert-Qa -Name 'rc8_about_ui_and_doom_controls_static' -Condition ($hasRc8AboutUi -and $hasRc8DoomUi) -Detail ("about=" + $hasRc8AboutUi + " doom=" + $hasRc8DoomUi) -Severity 'severe' -Category 'ui'
        # 0.2.10-beta-rc9: Электроника СССР — engine assets, screen, copyright correction.
        $elJs = Invoke-WebRequest -UseBasicParsing -Uri ($app.BaseUrl + '/electronika.js') -TimeoutSec 15
        $elGames = Invoke-WebRequest -UseBasicParsing -Uri ($app.BaseUrl + '/electronika-games.js') -TimeoutSec 15
        $elCss = Invoke-WebRequest -UseBasicParsing -Uri ($app.BaseUrl + '/electronika.css') -TimeoutSec 15
        $hasRc9Assets = ($elJs.StatusCode -eq 200) -and ($elGames.StatusCode -eq 200) -and ($elCss.StatusCode -eq 200) -and ($elJs.Content -match 'parseCartridge') -and ($elJs.Content -match '__test') -and ($elJs.Content -match 'drawSegDigit') -and ($elGames.Content -match "id: 'avtoslalom'") -and ($elGames.Content -match "id: 'nu-pogodi'") -and ($elGames.Content -match "id: 'vesely-povar'") -and ($elGames.Content -match "id: 'tainy-okeana'") -and ($elGames.Content -match 'registerCartridge') -and ($elCss.Content -match '\.el-wrap') -and ($elCss.Content -match '\.el-canvas')
        Assert-Qa -Name 'rc9_electronika_assets_served' -Condition $hasRc9Assets -Detail ("js=" + $elJs.Content.Length + " games=" + $elGames.Content.Length + " css=" + $elCss.Content.Length) -Severity 'severe' -Category 'ui'
        $hasRc9Ui = ($page.Content -match 'data-nav="electronika"') -and ($page.Content -match 'id="screen-electronika"') -and ($page.Content -match 'src="electronika\.js"') -and ($page.Content -match 'src="electronika-games\.js"') -and ($page.Content -match 'href="electronika\.css"') -and ($js.Content -match 'renderElectronikaScreen') -and ($js.Content -match "screen === 'electronika'") -and ($css.Content -match ':not\(\[data-nav="electronika"\]\)') -and ([string]$aboutApi.about.copyright -match 'Just4KL brand') -and ($aboutSvg.Content -notmatch 'Just4KL brand') -and ($aboutSvg.Content -match 'Just4Sense')
        Assert-Qa -Name 'rc9_electronika_screen_and_copyright_static' -Condition $hasRc9Ui -Detail ("nav=" + ($page.Content -match 'data-nav="electronika"') + " copyright=" + ([string]$aboutApi.about.copyright -match 'Just4KL brand')) -Severity 'severe' -Category 'ui'
        # 0.2.10-beta-rc9.5: Электроника — геймпад через общий live-поток приложения
        # (без navigator.getGamepads), захват ввода на время активного экрана,
        # легенда/статус геймпада, центрированный пузырь THE END (__test.overlayRect).
        $elPadStatic = ($elJs.Content -match "ENGINE_VERSION = '1\.1\.0'") -and ($elJs.Content -notmatch 'getGamepads') -and ($elJs.Content -match 'padStateFromLive') -and ($elJs.Content -match 'setPad:\s*setPad') -and ($elJs.Content -match 'el-pad-legend') -and ($elJs.Content -match 'el-pad-status') -and ($elJs.Content -match 'function overlayRect') -and ($elCss.Content -match '\.el-pad-legend') -and ($elCss.Content -match '\.el-pad-chip')
        $appPadStatic = ($js.Content -notmatch 'getGamepads') -and ($js.Content -match 'pushElectronikaPad') -and ($js.Content -match 'Electronika\.setPad') -and ($js.Content -match '/api/electronika/active') -and ($js.Content -match 'syncElectronikaCapture') -and ($js.Content -match 'electronikaShouldCapture')
        Assert-Qa -Name 'rc95_electronika_gamepad_via_live_stream_static' -Condition ($elPadStatic -and $appPadStatic) -Detail ("eng110=" + ($elJs.Content -match "ENGINE_VERSION = '1\.1\.0'") + " jsNoGetGamepads=" + ($elJs.Content -notmatch 'getGamepads') + " appNoGetGamepads=" + ($js.Content -notmatch 'getGamepads') + " setPad=" + ($js.Content -match 'Electronika\.setPad') + " activeApi=" + ($js.Content -match '/api/electronika/active') + " legend=" + ($elJs.Content -match 'el-pad-legend') + " overlayRect=" + ($elJs.Content -match 'function overlayRect')) -Severity 'severe' -Category 'ui'
        $capLive0 = Invoke-QaApi -App $app -Path '/api/live'
        $capDefault = ($capLive0.display.PSObject.Properties.Name -contains 'electronika_capture') -and ($capLive0.display.electronika_capture -eq $false)
        $capOn = Invoke-QaApi -App $app -Method 'POST' -Path '/api/electronika/active' -Body @{ active = $true }
        $capLiveOn = Invoke-QaApi -App $app -Path '/api/live'
        $capBootOn = Invoke-QaApi -App $app -Path '/api/bootstrap'
        $capOff = Invoke-QaApi -App $app -Method 'POST' -Path '/api/electronika/active' -Body @{ active = $false }
        $capLiveOff = Invoke-QaApi -App $app -Path '/api/live'
        $capApiOk = ($capOn.ok -eq $true) -and ($capOn.active -eq $true) -and ([int]$capOn.ttl_ms -eq 5000) -and ($capLiveOn.display.electronika_capture -eq $true) -and ($capBootOn.display.electronika_capture -eq $true) -and ($capOff.ok -eq $true) -and ($capOff.active -eq $false) -and ($capLiveOff.display.electronika_capture -eq $false)
        Assert-Qa -Name 'rc95_electronika_capture_api_ttl_flag' -Condition ($capDefault -and $capApiOk) -Detail ("default=" + $capDefault + " on=" + $capOn.active + "/live=" + $capLiveOn.display.electronika_capture + "/boot=" + $capBootOn.display.electronika_capture + " ttl=" + $capOn.ttl_ms + " off=" + $capOff.active + "/live=" + $capLiveOff.display.electronika_capture) -Severity 'severe' -Category 'ui'
        # 0.2.10-beta-rc9.1: legacy gamepad driver ABI 2 + RU/EN localization assets.
        $i18nJs = Invoke-WebRequest -UseBasicParsing -Uri ($app.BaseUrl + '/i18n.js') -TimeoutSec 15
        $i18nEn = Invoke-WebRequest -UseBasicParsing -Uri ($app.BaseUrl + '/i18n-en.js') -TimeoutSec 15
        $driverC = Get-Content (Join-Path $repo 'driver\vmouse\dsmvmouse.c') -Raw -Encoding UTF8
        $driverH = Get-Content (Join-Path $repo 'driver\dsm_vmouse_ioctl.h') -Raw -Encoding UTF8
        $driverInf = Get-Content (Join-Path $repo 'driver\vmouse\dsmvmouse.inf') -Raw -Encoding UTF8
        $hasRc91Assets = ($i18nJs.StatusCode -eq 200) -and ($i18nEn.StatusCode -eq 200) -and ($i18nJs.Content -match 'MutationObserver') -and ($i18nJs.Content -match 'window\.DSM_I18N') -and ($i18nEn.Content -match 'DSM_I18N_EN') -and ($i18nEn.Content -match 'Виртуальный геймпад') -and ($page.Content -match 'id="hdr-lang-seg"') -and ($page.Content -match 'src="i18n\.js"') -and ($js.Content -match 'applyUiLang') -and ($js.Content -match 'sys-legacy-gamepad') -and ($js.Content -match 'mountSimplePad') -and ($page.Content -match 'class="pad-photo"') -and ($css.Content -match '\.pad-photo') -and ($css.Content -match '\.lang-toggle') -and ($css.Content -match '\.ds-pad \.ds-dpad-hub')
        Assert-Qa -Name 'rc91_i18n_and_legacy_gamepad_ui_assets' -Condition $hasRc91Assets -Detail ("i18n=" + $i18nJs.Content.Length + " en=" + $i18nEn.Content.Length + " lang=" + ($page.Content -match 'hdr-lang-seg') + " toggle=" + ($js.Content -match 'sys-legacy-gamepad')) -Severity 'severe' -Category 'ui'
        # 0.2.10-beta-rc9.3: multi-size application icon (favicon + page link).
        $fav = Invoke-WebRequest -UseBasicParsing -Uri ($app.BaseUrl + '/favicon.ico') -TimeoutSec 15
        $favOk = ($fav.StatusCode -eq 200) -and ([int]$fav.RawContentLength -gt 40000) -and ([int]$fav.RawContentLength -lt 100000) -and ($page.Content -match 'rel="icon"') -and ($page.Content -match 'href="/favicon\.ico"')
        Assert-Qa -Name 'rc93_favicon_served_and_linked' -Condition $favOk -Detail ("status=" + $fav.StatusCode + " bytes=" + $fav.RawContentLength + " link=" + ($page.Content -match 'rel="icon"')) -Severity 'moderate' -Category 'ui'
        # RC9.4: seasonal particles are above the app layers (z-index 40; no z-index:0 override),
        # so flakes are visible across the whole window, including the top bar and left sidebar.
        $fxOverOk = ($css.Content -match '(?s)\.fx-over\s*\{[^}]*z-index:\s*40') -and ($css.Content -notmatch '(?s)\.fx-over\s*\{[^}]*z-index:\s*0\b') -and ($css.Content -match '\.fx-over\s*\{[^}]*pointer-events:\s*none')
        Assert-Qa -Name 'rc94_fx_overlay_visible_across_window' -Condition $fxOverOk -Detail ("z40=" + ($css.Content -match '(?s)\.fx-over\s*\{[^}]*z-index:\s*40') + " z0=" + ($css.Content -match '(?s)\.fx-over\s*\{[^}]*z-index:\s*0\b')) -Severity 'moderate' -Category 'ui'
        $hasRc91Driver = ($driverH -match 'DSM_VMOUSE_ABI_VERSION 3u') -and ($driverH -match 'IOCTL_DSM_VMOUSE_GAMEPAD') -and ($driverH -match 'DSM_HAT_CENTERED') -and ($driverC -match 'DSM_VMOUSE_GAMEPAD_REPORT_ID 2u') -and ($driverC -match 'IOCTL_DSM_VMOUSE_GAMEPAD') -and ($driverC -match 'DsmBuildGamepadReport') -and ($driverC -match 'Game Pad') -and ($driverInf -match '12/25/2026,1\.2\.0\.0')
        Assert-Qa -Name 'rc91_driver_abi2_gamepad_sources' -Condition $hasRc91Driver -Detail ("abi3=" + ($driverH -match 'ABI_VERSION 3u') + " ioctl=" + ($driverC -match 'GAMEPAD') + " inf=" + ($driverInf -match '1\.2\.0\.0')) -Severity 'severe' -Category 'driver'
        # 0.2.10-beta-rc9.6: driver ABI 3 (RumblePad 2 emulation + HID PID FFB readback),
        # cursor stick boost, larger macros with reordering, English/Electronika localization.
        $pidHeaderPath = Join-Path $repo 'driver\vmouse\dsm_pid_descriptor.h'
        $hasPidHeader = Test-Path -LiteralPath $pidHeaderPath
        $pidHeaderText = if ($hasPidHeader) { Get-Content -LiteralPath $pidHeaderPath -Raw -Encoding UTF8 } else { '' }
        $hasRc96Driver = $hasPidHeader -and ($driverH -match 'DSM_VMOUSE_ABI_VERSION 3u') -and ($driverH -match 'IOCTL_DSM_VMOUSE_SET_MODE') -and ($driverH -match 'IOCTL_DSM_VMOUSE_GET_MODE') -and ($driverH -match 'IOCTL_DSM_VMOUSE_GET_FEEDBACK') -and ($driverH -match 'DSM_GAMEPAD_MODE_RUMBLEPAD2') -and ($driverH -match 'DSM_VMOUSE_FEEDBACK') -and ($driverC -match 'dsm_pid_descriptor\.h') -and ($driverC -match 'DsmBuildRumblepadReport') -and ($driverC -match 'DsmEvtVhfWriteReport') -and ($driverC -match 'DsmEvtVhfGetFeature') -and ($driverC -match 'DSM_RUMBLEPAD_PID 0xC218u') -and ($driverC -match 'DsmSwitchMode') -and ($driverC -match 'DSM_PID_STATE') -and ($driverC -match 'DSM_PID_SET_RAMP') -and ($pidHeaderText -match 'g_DsmRumblepadDescriptor') -and ($pidHeaderText -match '0x09, 0x04') -and ($pidHeaderText -match '0x85, 0x11') -and ($pidHeaderText -match '0x85, 0x1A') -and ($pidHeaderText -match '0x09, 0x92') -and ($driverInf -match 'OEMForceFeedback') -and ($driverInf -match 'EEC6993A-B3FD-11D2-A916-00C04FB98638') -and ($driverInf -match '13541C20-8E33-11D0-9AD0-00A0C9A06E35') -and ($driverInf -match 'VID_046D&PID_C218') -and ($driverInf -match '1\.2\.0\.0')
        Assert-Qa -Name 'rc96_driver_abi3_rumblepad2_ffb_sources' -Condition $hasRc96Driver -Detail ("abi3=" + ($driverH -match 'ABI_VERSION 3u') + " setmode=" + ($driverC -match 'IOCTL_DSM_VMOUSE_SET_MODE') + " feedback=" + ($driverC -match 'IOCTL_DSM_VMOUSE_GET_FEEDBACK') + " rumblepad=" + ($driverC -match 'DsmBuildRumblepadReport') + " pid=" + $hasPidHeader + " ffbreg=" + ($driverInf -match 'OEMForceFeedback') + " inf=" + ($driverInf -match '1\.2\.0\.0')) -Severity 'severe' -Category 'driver'
        # RC9.6: Swipe-KeyPad 0.3.2 lexicon has 75 000 RU + 65 000 EN words
        # (2 418 095 bytes) and the shipped extension manifest matches.
        $swipeManifestPath = Join-Path $repo 'dist\extensions\swipe-keypad\extension.json'
        $swipeLexPath = Join-Path $repo 'dist\extensions\swipe-keypad\lexicon.bin'
        $swipeGenPath = Join-Path $repo 'extensions\swipe-keypad\src\bin\gen_lexicon.rs'
        $rc96LexOk = $false
        $rc96LexDetail = 'missing files'
        if ((Test-Path -LiteralPath $swipeManifestPath) -and (Test-Path -LiteralPath $swipeLexPath) -and (Test-Path -LiteralPath $swipeGenPath)) {
            $swipeManifest = Get-Content -LiteralPath $swipeManifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
            $swipeLexLen = (Get-Item -LiteralPath $swipeLexPath).Length
            $swipeGen = Get-Content -LiteralPath $swipeGenPath -Raw -Encoding UTF8
            $rc96LexOk = ([string]$swipeManifest.version -eq '0.3.2') -and ($swipeLexLen -eq 2418095) -and ($swipeGen -match '75_000') -and ($swipeGen -match '65_000')
            $rc96LexDetail = ("version=" + $swipeManifest.version + " lexicon=" + $swipeLexLen + " gen75=" + ($swipeGen -match '75_000') + " gen65=" + ($swipeGen -match '65_000'))
        }
        Assert-Qa -Name 'rc96_swipe_lexicon_75k_ru_65k_en' -Condition $rc96LexOk -Detail $rc96LexDetail -Severity 'severe' -Category 'ui'
        $hasRc96Ui = ($js.Content -match 'sys-legacy-gamepad-emulation') -and ($js.Content -match 'legacy_gamepad_emulation') -and ($js.Content -match 'MAX_MACRO_STEPS = 64') -and ($js.Content -match 'MACRO_HOLD_MAX = 2000') -and ($js.Content -match 'MACRO_PAUSE_MAX = 5000') -and ($js.Content -match 'MACRO_TOTAL_MAX = 30000') -and ($js.Content -match 'macro-up') -and ($js.Content -match 'macro-down') -and ($js.Content -match 'Записать заново') -and ($elJs.Content -match 'function uiEn') -and ($elJs.Content -match 'THE END · GAME OVER') -and ($i18nEn.Content -match 'Logitech RumblePad 2 \(FFB, for legacy games\)') -and ($i18nEn.Content -match 'Gamepad emulation mode') -and ($i18nEn.Content -match 'Macro editor') -and ($i18nJs.Content -match 'up to 3 passes')
        Assert-Qa -Name 'rc96_ui_driver_emulation_macros_cursor_i18n_static' -Condition $hasRc96Ui -Detail ("driverSelect=" + ($js.Content -match 'sys-legacy-gamepad-emulation') + " macro64=" + ($js.Content -match 'MAX_MACRO_STEPS = 64') + " macroMove=" + ($js.Content -match 'macro-up') + " electronikaEn=" + ($elJs.Content -match 'THE END · GAME OVER') + " i18nExtra=" + ($i18nEn.Content -match 'Gamepad emulation mode')) -Severity 'severe' -Category 'ui'
        # RC9.7: STT 0.2.7 recording mode UI + theme accessibility (focus ring, reduced motion, localization).
        $hasRc97SttUi = ($js.Content -match 'data-stt-record') -and ($js.Content -match 'data-stt-max') -and ($js.Content -match "'stt-record'") -and ($js.Content -match "'stt-max'") -and ($js.Content -match 'max_record_secs') -and ($i18nEn.Content -match 'Recording mode') -and ($i18nEn.Content -match 'ON / OFF') -and ($i18nEn.Content -match 'Maximum recording length')
        Assert-Qa -Name 'rc97_stt_recording_mode_ui_static' -Condition $hasRc97SttUi -Detail ("record=" + ($js.Content -match 'data-stt-record') + " max=" + ($js.Content -match 'data-stt-max') + " en=" + ($i18nEn.Content -match 'Recording mode')) -Severity 'severe' -Category 'ui'
        # RC9.7: digital 7-segment clock static UI/CSS/i18n (header chip + Home card, 6 palettes).
        $hasRc97ClockUi = ($page.Content -match 'id="hdr-clock"') -and ($page.Content -match 'dsm-clock--chip') -and ($js.Content -match 'simple-clock-card') -and ($js.Content -match 'simple-clock-palette') -and ($js.Content -match 'data-simple-clock-palette') -and ($js.Content -match 'data-app-select="clock_palette"') -and ($js.Content -match 'CLOCK_SEGMENTS') -and ($js.Content -match 'startClock') -and ($js.Content -match 'updateClock') -and ($js.Content -match 'applyClockPalette') -and ($js.Content -match 'clock_palette') -and ($css.Content -match '\.dsm-clock') -and ($css.Content -match '\.ck-seg') -and ($css.Content -match 'dsm-clock--card') -and ($css.Content -match 'data-clock-palette="silver"') -and ($css.Content -match 'data-clock-palette="green"') -and ($css.Content -match 'data-clock-palette="amber"') -and ($css.Content -match 'data-clock-palette="ice"') -and ($css.Content -match 'data-clock-palette="red"') -and ($css.Content -match 'data-clock-palette="neon"') -and ($css.Content -match 'data-clock-palette="violet"') -and ($css.Content -match 'prefers-reduced-motion') -and ($css.Content -match 'forced-colors') -and ($i18nEn.Content -match 'Clock colour palette') -and ($i18nEn.Content -match 'Retro clock') -and ($i18nEn.Content -match 'Digital clock') -and ($i18nEn.Content -match '"Серебро": "Silver"') -and ($i18nEn.Content -match 'Neon phosphor') -and ($i18nEn.Content -match 'Green \(retro\)')
        Assert-Qa -Name 'rc97_clock_ui_css_i18n_static' -Condition $hasRc97ClockUi -Detail ("hdr=" + ($page.Content -match 'id="hdr-clock"') + " card=" + ($js.Content -match 'simple-clock-card') + " css=" + ($css.Content -match '\.dsm-clock') + " en=" + ($i18nEn.Content -match 'Clock colour palette')) -Severity 'severe' -Category 'ui'
        # 0.2.11: unified phosphor clock (all palettes, no second seconds colour), per-marker
        # custom colours with apply-to-all/reset, Straight | Lean toggle and the extra violet variant.
        $hasClockUnifiedCss = ($css.Content -match 'data-clock-palette="violet"') -and ($css.Content -match 'data-clock-palette="sunset"') -and ($css.Content -match 'data-clock-palette="aurora"') -and ($css.Content -match 'data-clock-lean="straight"') -and ($css.Content -match '--ck-u0') -and ($css.Content -match '--ck-u5') -and ($css.Content -match '--ck-usep') -and ($css.Content -match '--ck-uday') -and ($css.Content -match '--ck-udate') -and ($css.Content -match 'justify-content: center') -and ($css.Content -match '0\.18') -and ($css.Content -notmatch '--ck-second') -and ($css.Content -notmatch 'is-seconds \.ck-seg\.is-on::after')
        $hasClockUnifiedJs = ($js.Content -match 'function clockControlsHtml') -and ($js.Content -match "clockControlsHtml\('simple', app\)") -and ($js.Content -match "clockControlsHtml\('sys', app\)") -and ($js.Content -match 'data-clock-lean') -and ($js.Content -match 'data-clock-color-all') -and ($js.Content -match 'data-clock-apply-all') -and ($js.Content -match 'data-clock-reset-colors') -and ($js.Content -match 'clock_lean') -and ($js.Content -match 'clock_colors') -and ($js.Content -match 'Ультрафиолет') -and ($js.Content -match 'Закат') -and ($js.Content -match 'Аврора') -and ($js.Content -match 'markers:')
        $hasClockUnifiedEn = ($i18nEn.Content -match '"Ультрафиолет": "Ultraviolet"') -and ($i18nEn.Content -match '"Закат": "Sunset"') -and ($i18nEn.Content -match '"Аврора": "Aurora"') -and ($i18nEn.Content -match 'signature palette: pink hours, violet minutes, cyan seconds') -and ($i18nEn.Content -match '"Прямой": "Straight"') -and ($i18nEn.Content -match '"Наклонный": "Lean"') -and ($i18nEn.Content -match '"Применить ко всему": "Apply to all"') -and ($i18nEn.Content -match '"Сбросить цвета": "Reset colours"') -and ($i18nEn.Content -match 'Цвета цифр и надписей')
        Assert-Qa -Name 'rc98_clock_unified_phosphor_custom_colors_lean_static' -Condition ($hasClockUnifiedCss -and $hasClockUnifiedJs -and $hasClockUnifiedEn) -Detail ("css=" + $hasClockUnifiedCss + " js=" + $hasClockUnifiedJs + " en=" + $hasClockUnifiedEn) -Severity 'severe' -Category 'ui'
        $tabRenameOk = ($page.Content -match '<span>Настройки</span>') -and ($page.Content -notmatch '<span>Система</span>') -and ($page.Content -match 'id="screen-system"[^>]*aria-label="Настройки"') -and ($js.Content -match "system: \{ title: 'Настройки'") -and ($js.Content -match "id: 'system', label: 'Системные'") -and ($js.Content -notmatch "id: 'system', label: 'Задачи'") -and ($i18nEn.Content -match '"Настройки": "Settings"') -and ($i18nEn.Content -match '"Системные": "System"')
        Assert-Qa -Name 'rc98_nav_settings_and_system_tab_renamed_static' -Condition $tabRenameOk -Detail ("nav=" + ($page.Content -match '<span>Настройки</span>') + " jsTitle=" + ($js.Content -match "system: \{ title: 'Настройки'") + " tab=" + ($js.Content -match "id: 'system', label: 'Системные'")) -Severity 'severe' -Category 'ui'
        $a11yCssOk = ($css.Content -match ':focus-visible') -and ($css.Content -match 'prefers-reduced-motion') -and ($css.Content -match 'forced-colors')
        $a11yJsOk = ($js.Content -match 'ArrowRight') -and ($js.Content -match 'ArrowLeft') -and ($js.Content -match "key === 'Home'") -and ($js.Content -match "key === 'End'")
        $a11yL10nOk = ($i18nEn.Content -match 'DSM_I18N_EN') -and ($i18nJs.Content -match 'MutationObserver')
        Assert-Qa -Name 'rc97_theme_a11y_focus_motion' -Condition ($a11yCssOk -and $a11yJsOk -and $a11yL10nOk) -Detail ("css=" + $a11yCssOk + " keys=" + $a11yJsOk + " l10n=" + $a11yL10nOk) -Severity 'moderate' -Category 'ui'
        # 0.2.11 Audio Engine: lazy service defaults, static card, auth/Host/Origin/body limits,
        # WAV/MIDI upload, export matrix and clean degradation when no device is present.
        try {
            $audio0 = Invoke-QaApi -App $app -Path '/api/audio/status'
            $a0 = $audio0.audio
            $audio0Ok = ($audio0.ok -eq $true) -and ($a0.schema -eq 'dsm.audio_service.v1') -and ($a0.engine_version -eq '0.2.0-alpha.11') -and ($a0.available -eq $true) -and ($a0.lazy -eq $true) -and ($a0.loaded -eq $false) -and ($a0.playback.state -eq 'idle') -and (@($a0.export.formats).Count -eq 4) -and (@($a0.export.rates).Count -eq 2) -and (@($a0.export.channels).Count -eq 2) -and ([int]$a0.limits.max_source_bytes -eq 33554432) -and ([double]$a0.limits.max_duration_seconds -eq 300)
            Assert-Qa -Name 'audio_status_lazy_defaults' -Condition $audio0Ok -Detail ("schema=" + $a0.schema + " engine=" + $a0.engine_version + " lazy=" + $a0.lazy + " loaded=" + $a0.loaded + " formats=" + (@($a0.export.formats) -join ',') + " rates=" + (@($a0.export.rates) -join ',') + " limits=" + $a0.limits.max_source_bytes + "/" + $a0.limits.max_duration_seconds) -Severity 'severe' -Category 'audio'
            $hasAudioUiStatic = ($page.Content -match 'data-nav="audio"') -and ($page.Content -match 'id="screen-audio"') -and ($js.Content -match 'function renderAudioScreen') -and ($js.Content -match '/api/audio/load') -and ($js.Content -match '/api/audio/render') -and ($js.Content -match '/api/audio/export-midi') -and ($css.Content -match '\.audio-card') -and ($css.Content -match '\.audio-grid') -and ($i18nEn.Content -match 'Built-in dsm-audio') -and ($i18nEn.Content -match 'Refresh status') -and ($i18nEn.Content -match 'Lazy service')
            Assert-Qa -Name 'audio_ui_assets_static' -Condition $hasAudioUiStatic -Detail ("nav=" + ($page.Content -match 'data-nav="audio"') + " screen=" + ($page.Content -match 'id="screen-audio"') + " render=" + ($js.Content -match 'function renderAudioScreen') + " css=" + ($css.Content -match '\.audio-card') + " en=" + ($i18nEn.Content -match 'Built-in dsm-audio')) -Severity 'severe' -Category 'audio'

            $audioHost = '127.0.0.1:' + $app.Port
            $rawNoToken = Invoke-QaRawHttp -Port $app.Port -RequestText ("GET /api/audio/status HTTP/1.1`r`nHost: {0}`r`nConnection: close`r`n`r`n" -f $audioHost)
            $rawBadHost = Invoke-QaRawHttp -Port $app.Port -RequestText ("GET /api/audio/status HTTP/1.1`r`nHost: evil.example`r`nX-DSM-Token: {0}`r`nConnection: close`r`n`r`n" -f $app.Token)
            $rawBadOrigin = Invoke-QaRawHttp -Port $app.Port -RequestText ("GET /api/audio/status HTTP/1.1`r`nHost: {0}`r`nOrigin: http://evil.example`r`nX-DSM-Token: {1}`r`nConnection: close`r`n`r`n" -f $audioHost, $app.Token)
            $rawOversize = Invoke-QaRawHttp -Port $app.Port -RequestText ("POST /api/audio/load HTTP/1.1`r`nHost: {0}`r`nX-DSM-Token: {1}`r`nContent-Length: 33554433`r`nConnection: close`r`n`r`n" -f $audioHost, $app.Token)
            $rawOk = Invoke-QaRawHttp -Port $app.Port -RequestText ("GET /api/audio/status HTTP/1.1`r`nHost: {0}`r`nX-DSM-Token: {1}`r`nConnection: close`r`n`r`n" -f $audioHost, $app.Token)
            $rawSecurityOk = ($rawNoToken -match '^HTTP/1\.1 401') -and ($rawBadHost -match '^HTTP/1\.1 403') -and ($rawBadOrigin -match '^HTTP/1\.1 403') -and ($rawOversize -match '^HTTP/1\.1 413') -and ($rawOk -match '^HTTP/1\.1 200') -and ($rawOk -match '"schema":"dsm\.audio_service\.v1"')
            Assert-Qa -Name 'audio_api_requires_token_host_origin_and_body_limit' -Condition $rawSecurityOk -Detail ("noToken=" + ($rawNoToken -match '^HTTP/1\.1 401') + " badHost=" + ($rawBadHost -match '^HTTP/1\.1 403') + " badOrigin=" + ($rawBadOrigin -match '^HTTP/1\.1 403') + " oversize=" + ($rawOversize -match '^HTTP/1\.1 413') + " ok=" + ($rawOk -match '^HTTP/1\.1 200')) -Severity 'severe' -Category 'audio'

            $wavBytes = New-QaAudioWavBytes -Rate 48000 -DurationMs 1000 -Frequency 440 -Amplitude 0.2
            $midiBytes = New-QaAudioMidiBytes
            $upWavResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/load') -Headers @{ 'X-DSM-Token' = $app.Token; 'X-DSM-Audio-Name' = [Uri]::EscapeDataString('QA тон.wav') } -ContentType 'application/octet-stream' -Body $wavBytes -TimeoutSec 20
            $upWav = ([Text.Encoding]::UTF8.GetString($upWavResp.RawContentStream.ToArray())) | ConvertFrom-Json
            $wavStatus = $upWav.audio
            $wavLoadOk = ($upWav.ok -eq $true) -and ($wavStatus.loaded -eq $true) -and ($wavStatus.lazy -eq $true) -and ($wavStatus.source.kind -eq 'wav') -and ([string]$wavStatus.source.name -eq 'QA тон.wav') -and ([math]::Abs([double]$wavStatus.source.duration_seconds - 1.0) -lt 0.002) -and ([int]$wavStatus.source.sample_rate -eq 48000) -and ([int]$wavStatus.source.channels -eq 1) -and ($wavStatus.playback.state -eq 'idle') -and ($wavStatus.source.PSObject.Properties.Name -contains 'peak')
            Assert-Qa -Name 'audio_upload_wav_remains_lazy' -Condition $wavLoadOk -Detail ("ok=" + $upWav.ok + " kind=" + $wavStatus.source.kind + " name=" + $wavStatus.source.name + " dur=" + $wavStatus.source.duration_seconds + " rate=" + $wavStatus.source.sample_rate + " ch=" + $wavStatus.source.channels + " lazy=" + $wavStatus.lazy) -Severity 'severe' -Category 'audio'

            $badUpResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/load') -Headers @{ 'X-DSM-Token' = $app.Token; 'X-DSM-Audio-Name' = 'bad.bin' } -ContentType 'application/octet-stream' -Body ([Text.Encoding]::ASCII.GetBytes('not audio')) -TimeoutSec 20
            $badUp = ([Text.Encoding]::UTF8.GetString($badUpResp.RawContentStream.ToArray())) | ConvertFrom-Json
            $afterBad = Invoke-QaApi -App $app -Path '/api/audio/status'
            $badUploadOk = ($badUp.ok -eq $false) -and (-not [string]::IsNullOrWhiteSpace([string]$badUp.error)) -and ($afterBad.audio.loaded -eq $true) -and ([string]$afterBad.audio.source.name -eq 'QA тон.wav')
            Assert-Qa -Name 'audio_invalid_upload_rejected_without_losing_source' -Condition $badUploadOk -Detail ("ok=" + $badUp.ok + " error=" + $badUp.error + " kept=" + $afterBad.audio.source.name) -Severity 'severe' -Category 'audio'

            $exportOk = $true; $exportSeen = @()
            foreach ($fmt in @('u8', 'i16', 'i32', 'f32')) {
                foreach ($rate in @(44100, 48000)) {
                    $ch = if ($rate -eq 48000) { 2 } else { 1 }
                    $expReq = (@{ format = $fmt; rate = $rate; channels = $ch } | ConvertTo-Json -Compress)
                    $expResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/export') -Headers $app.Headers -ContentType 'application/json' -Body ([Text.Encoding]::UTF8.GetBytes($expReq)) -TimeoutSec 25
                    $expBytes = $expResp.RawContentStream.ToArray()
                    $magic = [Text.Encoding]::ASCII.GetString($expBytes, 0, 4) + '/' + [Text.Encoding]::ASCII.GetString($expBytes, 8, 4)
                    $fmtTag = [int]$expBytes[20] + ([int]$expBytes[21] * 256)
                    $expectTag = if ($fmt -eq 'f32') { 3 } else { 1 }
                    $ctypeOk = ([string]$expResp.Headers['Content-Type'] -match 'audio/wav') -and ([string]$expResp.Headers['Content-Disposition'] -match 'attachment; filename=".+\.wav"')
                    $oneOk = ($expResp.StatusCode -eq 200) -and ($magic -eq 'RIFF/WAVE') -and ($fmtTag -eq $expectTag) -and ($expBytes.Length -gt 44) -and $ctypeOk
                    if (-not $oneOk) { $exportOk = $false }
                    $exportSeen += ($fmt + '@' + $rate + '/' + $ch + '=' + $expBytes.Length + '/tag' + $fmtTag)
                }
            }
            Assert-Qa -Name 'audio_export_wav_matrix_4formats_2rates_2channels' -Condition $exportOk -Detail ($exportSeen -join ' ') -Severity 'severe' -Category 'audio'

            $render = Invoke-QaApi -App $app -Method POST -Path '/api/audio/render' -Body @{ format = 'f32'; rate = 44100; channels = 1 }
            $renderMeta = $render.export
            $renderOk = ($render.ok -eq $true) -and ($render.audio.loaded -eq $true) -and ($render.audio.lazy -eq $true) -and ($renderMeta.format -eq 'f32') -and ([int]$renderMeta.rate -eq 44100) -and ([int]$renderMeta.channels -eq 1) -and ([int]$renderMeta.bytes -gt 44) -and ([int]$renderMeta.frames -gt 0) -and ($null -ne $renderMeta.true_peak) -and ($null -ne $renderMeta.lufs) -and ([string]$renderMeta.filename -match '\.wav$')
            Assert-Qa -Name 'audio_render_endpoint_returns_metadata_without_stream' -Condition $renderOk -Detail ("format=" + $renderMeta.format + " rate=" + $renderMeta.rate + " ch=" + $renderMeta.channels + " frames=" + $renderMeta.frames + " bytes=" + $renderMeta.bytes + " peak=" + $renderMeta.true_peak + " lufs=" + $renderMeta.lufs + " lazy=" + $render.audio.lazy) -Severity 'severe' -Category 'audio'

            $midiExpWav = Invoke-QaApi -App $app -Method POST -Path '/api/audio/export-midi' -Body @{}
            $midiOnWavOk = ($midiExpWav.ok -eq $false) -and (-not [string]::IsNullOrWhiteSpace([string]$midiExpWav.error))
            Assert-Qa -Name 'audio_export_midi_rejects_wav_source' -Condition $midiOnWavOk -Detail ("ok=" + $midiExpWav.ok + " error=" + $midiExpWav.error) -Severity 'moderate' -Category 'audio'

            $upMidiResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/load') -Headers @{ 'X-DSM-Token' = $app.Token; 'X-DSM-Audio-Name' = [Uri]::EscapeDataString('QA мотив.mid') } -ContentType 'application/octet-stream' -Body $midiBytes -TimeoutSec 20
            $upMidi = ([Text.Encoding]::UTF8.GetString($upMidiResp.RawContentStream.ToArray())) | ConvertFrom-Json
            $midiStatus = $upMidi.audio
            $midiLoadOk = ($upMidi.ok -eq $true) -and ($midiStatus.loaded -eq $true) -and ($midiStatus.lazy -eq $true) -and ($midiStatus.source.kind -eq 'midi') -and ([string]$midiStatus.source.name -eq 'QA мотив.mid') -and ([double]$midiStatus.source.duration_seconds -ge 0.49) -and ([int]$midiStatus.source.voices.limit -eq 24) -and ($null -eq $midiStatus.source.voices.peak_active)
            Assert-Qa -Name 'audio_upload_midi_is_lazy_until_render' -Condition $midiLoadOk -Detail ("ok=" + $upMidi.ok + " kind=" + $midiStatus.source.kind + " name=" + $midiStatus.source.name + " dur=" + $midiStatus.source.duration_seconds + " peakActive=" + $midiStatus.source.voices.peak_active + " lazy=" + $midiStatus.lazy) -Severity 'severe' -Category 'audio'
            $midiRender = Invoke-QaApi -App $app -Method POST -Path '/api/audio/render' -Body @{ format = 'i16'; rate = 48000; channels = 2 }
            $peakActive = [int]$midiRender.audio.source.voices.peak_active
            $midiRenderOk = ($midiRender.ok -eq $true) -and ($midiRender.audio.lazy -eq $true) -and ($midiRender.audio.source.kind -eq 'midi') -and ([int]$midiRender.audio.source.voices.limit -eq 24) -and ($peakActive -ge 1) -and ($peakActive -le 24) -and ([double]$midiRender.audio.source.duration_seconds -gt 0.4) -and ($midiRender.audio.source.PSObject.Properties.Name -contains 'lufs')
            Assert-Qa -Name 'audio_midi_render_uses_bounded_voices_and_stays_lazy' -Condition $midiRenderOk -Detail ("peakActive=" + $peakActive + " limit=" + $midiRender.audio.source.voices.limit + " dur=" + $midiRender.audio.source.duration_seconds + " bytes=" + $midiRender.export.bytes + " lazy=" + $midiRender.audio.lazy) -Severity 'severe' -Category 'audio'
            $midiDlResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/export-midi') -Headers $app.Headers -ContentType 'application/json' -Body ([Text.Encoding]::UTF8.GetBytes('{}')) -TimeoutSec 20
            $midiDlBytes = $midiDlResp.RawContentStream.ToArray()
            $sameMidi = ($midiDlBytes.Length -eq $midiBytes.Length) -and ((($midiDlBytes | ForEach-Object { $_.ToString('x2') }) -join '') -eq (($midiBytes | ForEach-Object { $_.ToString('x2') }) -join ''))
            $midiDlOk = ($midiDlResp.StatusCode -eq 200) -and $sameMidi -and ([string]$midiDlResp.Headers['Content-Type'] -match 'audio/midi') -and ([string]$midiDlResp.Headers['Content-Disposition'] -match 'attachment; filename=".+\.mid"')
            Assert-Qa -Name 'audio_export_midi_download_roundtrip' -Condition $midiDlOk -Detail ("bytes=" + $midiDlBytes.Length + "/" + $midiBytes.Length + " same=" + $sameMidi + " ctype=" + $midiDlResp.Headers['Content-Type'] + " cd=" + $midiDlResp.Headers['Content-Disposition']) -Severity 'severe' -Category 'audio'
            # 0.2.11: FLAC source is decoded by the zero-dependency dsm-audio codec,
            # stays lazy until Play and exports as WAV like WAV/MIDI sources.
            $flacBytes = [Convert]::FromBase64String('ZkxhQwAAACIQABAAAC6YAC6YC7gC8AAAEADj57lCO84XEkUz/FhhriJ1AwAAEgAAAAAAAAAAAAAAAAAAAAAQAAQAACggAAAAcmVmZXJlbmNlIGxpYkZMQUMgMS40LjMgMjAyMzA2MjMAAAAAgQAgAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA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GLE1HBMvXJYaMiqnH3TyrIugeRDsBbDiecGM5job8Is+qRkVDwqHTcyhizNE01aPvlrX5NMMdG1uI8FJHSZEu+sxvnP6o8EPNF+1RCymwv3FAOxIy1ztLgmlblLnGGYSe1bDzKNNoVDLeWcpuX6qbVSNum3km6zI2GaPyAYS5Fab45ll5WuxCjyCCi2pluWLDnej7NsAxg0/B0YGbyu/o3ySIGZ/aX+6LauXM/GVVesk08FgTH7zOkh4JZXjRXIRCWkInv0jXq6DZssHRBaEkP8Lta9jcLY8frpiSzn4tkQzof1V96mPXNyx6Jea8mXpaWSmF8s0Fj85L87TUcz2U9gq6/xWkyOsJBxzBpHLdK25P05lJIjjJSKZxx8yE5OvbMPO4I9MYLfOQaQlsjaYbROaL7IgE7MXOdGkmNTrtCqby8ER4aiZR5Dsbv5DU0YwqtY0KygUoc+0ATbfSM9urkVlSkWoxsOTK/7jm2kRApXcJD/HSKRQElck2kFIAl61CSQ58Qr6k0beG06JcShABKltkuM8oOYlq3sumpVL58v8j89XojvS+ybl53fkAcMil7fcLeNMOuCoLE/nvDMX8352LSGpV/UxhgyIb4RCGJb+iBM8lwv7vklDqUmeCKHnGGPaES7jGA5e8vaBXgIiUiKOfsMptqi3SLLZqwFklXP8RP9FdyslOE12jQ2jXo7NF8kwXcqFpbvoSlfnJE96ZnF1rl65uKUC4/UNfYZ6e6VoTEEEaQD5Z2dKz1wyO88qEtIgt5E1+Mdo3Os0hweqsWcVmJ3CscmCJPmXT/nnkOL0bEOnyU/X+rAAATTAAKXACmoVlfTho+Bm2A+/AKVwF14JMzheACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACAAP//////////D//////////w//////////+wF2gF6QR3EyiDMmdZEmrZpmM3zGNbLIN6E1ikryS4E8ulhojUT/Nui5cmdeeGscfdc86HNEoVQaYrnH7W7jkvwPhbPe2OuaeWi377aboRXqjB/xUcddo5qklEO72OnHlwhUzS0wnrHsdG/ihJHvpBkATIgeWzmpcMcS7ifyTFRbz1AxMpTKEF6rQEwYf8ywmpK7PLfepbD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')
            $upFlacResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/load') -Headers @{ 'X-DSM-Token' = $app.Token; 'X-DSM-Audio-Name' = [Uri]::EscapeDataString('QA тест.flac') } -ContentType 'application/octet-stream' -Body $flacBytes -TimeoutSec 20
            $upFlac = ([Text.Encoding]::UTF8.GetString($upFlacResp.RawContentStream.ToArray())) | ConvertFrom-Json
            $flacStatus = $upFlac.audio
            $flacOk = ($upFlac.ok -eq $true) -and ($flacStatus.loaded -eq $true) -and ($flacStatus.lazy -eq $true) -and ($flacStatus.source.kind -eq 'flac') -and ([string]$flacStatus.source.name -eq 'QA тест.flac') -and ([int]$flacStatus.source.sample_rate -eq 48000) -and ([int]$flacStatus.source.channels -eq 2) -and ([math]::Abs([double]$flacStatus.source.duration_seconds - 0.0853) -lt 0.01) -and ($null -ne $flacStatus.source.peak) -and ($flacStatus.playback.state -eq 'idle')
            Assert-Qa -Name 'audio_upload_flac_decodes_and_stays_lazy' -Condition $flacOk -Detail ("ok=" + $upFlac.ok + " kind=" + $flacStatus.source.kind + " name=" + $flacStatus.source.name + " dur=" + $flacStatus.source.duration_seconds + " rate=" + $flacStatus.source.sample_rate + " ch=" + $flacStatus.source.channels + " lazy=" + $flacStatus.lazy) -Severity 'severe' -Category 'audio'
            $flacRender = Invoke-QaApi -App $app -Method POST -Path '/api/audio/render' -Body @{ format = 'i16'; rate = 48000; channels = 2 }
            $flacRenderOk = ($flacRender.ok -eq $true) -and ($flacRender.audio.lazy -eq $true) -and ($flacRender.audio.loaded -eq $true) -and ($flacRender.audio.source.kind -eq 'flac') -and ([int]$flacRender.export.rate -eq 48000) -and ([int]$flacRender.export.channels -eq 2) -and ([int]$flacRender.export.bytes -gt 44) -and ([string]$flacRender.export.filename -match '\.wav$')
            Assert-Qa -Name 'audio_flac_render_and_wav_export' -Condition $flacRenderOk -Detail ("ok=" + $flacRender.ok + " kind=" + $flacRender.audio.source.kind + " bytes=" + $flacRender.export.bytes + " rate=" + $flacRender.export.rate + " lazy=" + $flacRender.audio.lazy) -Severity 'severe' -Category 'audio'

            # 0.2.11-beta: MP3 decode (host sori-mp3-dec), offline conversion to FLAC/WAV.
            $mp3Bytes = [IO.File]::ReadAllBytes((Join-Path $repo 'tests\fixtures\audio\tone-1s-stereo.mp3'))
            $upMp3Resp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/load') -Headers @{ 'X-DSM-Token' = $app.Token; 'X-DSM-Audio-Name' = [Uri]::EscapeDataString('QA тон.mp3') } -ContentType 'application/octet-stream' -Body $mp3Bytes -TimeoutSec 30
            $upMp3 = ([Text.Encoding]::UTF8.GetString($upMp3Resp.RawContentStream.ToArray())) | ConvertFrom-Json
            $mp3Status = $upMp3.audio
            $mp3Ok = ($upMp3.ok -eq $true) -and ($mp3Status.loaded -eq $true) -and ($mp3Status.lazy -eq $true) -and ($mp3Status.source.kind -eq 'mp3') -and ([string]$mp3Status.source.name -eq 'QA тон.mp3') -and ([int]$mp3Status.source.sample_rate -eq 44100) -and ([int]$mp3Status.source.channels -eq 2) -and ([math]::Abs([double]$mp3Status.source.duration_seconds - 1.0) -lt 0.02) -and ($null -ne $mp3Status.source.peak) -and ($mp3Status.playback.state -eq 'idle')
            Assert-Qa -Name 'audio_upload_mp3_decodes_and_stays_lazy' -Condition $mp3Ok -Detail ("ok=" + $upMp3.ok + " kind=" + $mp3Status.source.kind + " name=" + $mp3Status.source.name + " dur=" + $mp3Status.source.duration_seconds + " rate=" + $mp3Status.source.sample_rate + " ch=" + $mp3Status.source.channels + " lazy=" + $mp3Status.lazy + " err=" + $upMp3.error) -Severity 'severe' -Category 'audio'

            $badFlacBits400 = $false
            try {
                [void](Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/export') -Headers $app.Headers -ContentType 'application/json' -Body ([Text.Encoding]::UTF8.GetBytes('{"container":"flac","bits":12}')) -TimeoutSec 15)
            } catch {
                $respObj = $_.Exception.Response
                if ($null -ne $respObj) { $badFlacBits400 = ([int]$respObj.StatusCode -eq 400) }
            }
            $flacConvResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/export') -Headers $app.Headers -ContentType 'application/json' -Body ([Text.Encoding]::UTF8.GetBytes('{"container":"flac","bits":24,"rate":48000,"channels":2}')) -TimeoutSec 60
            $flacConvBytes = [byte[]]$flacConvResp.Content
            $flacConvMagic = [Text.Encoding]::ASCII.GetString($flacConvBytes[0..3])
            $flacConvCtype = [string]$flacConvResp.Headers['Content-Type']
            $flacConvDisp = [string]$flacConvResp.Headers['Content-Disposition']
            $upConvFlacResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/load') -Headers @{ 'X-DSM-Token' = $app.Token; 'X-DSM-Audio-Name' = 'converted.flac' } -ContentType 'application/octet-stream' -Body $flacConvBytes -TimeoutSec 30
            $upConvFlac = ([Text.Encoding]::UTF8.GetString($upConvFlacResp.RawContentStream.ToArray())) | ConvertFrom-Json
            $convFlacOk = ($upConvFlac.ok -eq $true) -and ($upConvFlac.audio.source.kind -eq 'flac') -and ($upConvFlac.audio.lazy -eq $true) -and ([int]$upConvFlac.audio.source.sample_rate -eq 48000) -and ([int]$upConvFlac.audio.source.channels -eq 2) -and ([math]::Abs([double]$upConvFlac.audio.source.duration_seconds - 1.0) -lt 0.05)
            # MP3 -> WAV conversion (reload the MP3 source first) and FLAC render metadata.
            $rMp3 = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/load') -Headers @{ 'X-DSM-Token' = $app.Token; 'X-DSM-Audio-Name' = 'tone-ui.mp3' } -ContentType 'application/octet-stream' -Body $mp3Bytes -TimeoutSec 30
            $wavConvResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/export') -Headers $app.Headers -ContentType 'application/json' -Body ([Text.Encoding]::UTF8.GetBytes('{"container":"wav","format":"i16","rate":44100,"channels":2}')) -TimeoutSec 60
            $wavConvBytes = [byte[]]$wavConvResp.Content
            $wavConvMagic = [Text.Encoding]::ASCII.GetString($wavConvBytes[0..3])
            $wavConvCtype = [string]$wavConvResp.Headers['Content-Type']
            $mp3RenderFlac = Invoke-QaApi -App $app -Method POST -Path '/api/audio/render' -Body @{ container = 'flac'; bits = 16; rate = 44100; channels = 1 }
            $mp3ConvertOk = ($badFlacBits400 -eq $true) -and ($flacConvMagic -eq 'fLaC') -and ($flacConvCtype -match 'audio/flac') -and ($flacConvDisp -match '\.flac"') -and ($flacConvBytes.Length -gt 5000) -and $convFlacOk -and ($wavConvMagic -eq 'RIFF') -and ($wavConvCtype -match 'audio/wav') -and ($wavConvBytes.Length -gt 1000) -and ($mp3RenderFlac.ok -eq $true) -and ($mp3RenderFlac.audio.lazy -eq $true) -and ($mp3RenderFlac.export.container -eq 'flac') -and ($mp3RenderFlac.export.format -eq 'flac16') -and ([int]$mp3RenderFlac.export.bytes -gt 1000) -and ([string]$mp3RenderFlac.export.filename -match 'flac16\.flac$')
            Assert-Qa -Name 'audio_mp3_offline_convert_to_wav_and_flac' -Condition $mp3ConvertOk -Detail ("flacMagic=" + $flacConvMagic + " flacBytes=" + $flacConvBytes.Length + " convKind=" + $upConvFlac.audio.source.kind + " wavMagic=" + $wavConvMagic + " wavBytes=" + $wavConvBytes.Length + " renderFmt=" + $mp3RenderFlac.export.format + " badBits400=" + $badFlacBits400) -Severity 'severe' -Category 'audio'

            # 0.2.11-beta: Electronika game-audio planner/session API.
            $elPrepDesc = @{ id = 'avtoslalom'; title = 'Автослалом'; tag = 'ИМ-23 · 1985'; tick_ms = 50; controls = @('left', 'right'); sounds = @('start', 'pass', 'crash', 'over') }
            $elPrep = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/prepare' -Body $elPrepDesc
            $elPlan = $elPrep.electronika.plan
            $elPrepOk = ($elPrep.ok -eq $true) -and ($elPrep.electronika.prepared -eq $true) -and ($elPrep.electronika.lazy -eq $true) -and ($elPlan.schema -eq 'dsm.electronika.audio.v1') -and ($elPlan.theme.kind -eq 'song') -and ($elPlan.theme.id -eq 'song-racer') -and ($elPlan.theme.song.schema -eq 'dsm.song.v1') -and ($elPlan.theme.song.style -eq 'racer') -and ($elPlan.theme.song.mode -eq 'aeolian') -and ($elPlan.theme.song.form.Count -ge 6) -and ($elPlan.theme.song.motifs.Count -ge 6) -and ($elPlan.theme.song.tags.Count -ge 3) -and ($elPlan.theme.song.conditioning.model -eq 'dsm.song.style-vector.v1') -and (@($elPlan.instruments).Count -ge 8) -and (@($elPlan.score.tracks).Count -ge 8) -and ([int]$elPlan.score.parts -eq @($elPlan.score.tracks).Count) -and (@($elPlan.effects).Count -eq 4) -and ($elPlan.effects[0].kind -eq 'start') -and ($elPlan.effects[3].kind -eq 'over') -and ($elPlan.speaker.id -eq 'piezo') -and ([int]$elPlan.key.bpm -eq 122) -and ($elPlan.score.bpm -eq $elPlan.key.bpm) -and ([math]::Abs([double]$elPlan.theme.loop_seconds - (22.0 * 4.0 * 60.0 / 122.0)) -lt 0.05) -and (@($elPlan.orchestra.families | ForEach-Object { $_.id }) -contains 'drums') -and (@($elPlan.orchestra.families | ForEach-Object { $_.id }) -contains 'synth') -and ([string]$elPlan.theme.title -match 'рейсер')
            $elStatus = Invoke-QaApi -App $app -Method GET -Path '/api/electronika/audio/status'
            $elEvent = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/event' -Body @{ name = 'start' }
            $elEventOk = ($elEvent.ok -eq $true) -or ([string]$elEvent.error -match 'WASAPI')
            if ($elEvent.ok -eq $true) { $elEventOk = $elEventOk -and ($elEvent.electronika.last_event -eq 'start') -and ([int]$elEvent.electronika.played_events -ge 1) -and ($elEvent.electronika.playback.state -eq 'playing') }
            $elBadEvent = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/event' -Body @{ name = 'nope' }
            $elStop = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/stop' -Body @{}
            $elExpFlacResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/electronika/audio/export') -Headers $app.Headers -ContentType 'application/json' -Body ([Text.Encoding]::UTF8.GetBytes('{"container":"flac","bits":16}')) -TimeoutSec 60
            $elExpFlacBytes = [byte[]]$elExpFlacResp.Content
            $elExpWavResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/electronika/audio/export') -Headers $app.Headers -ContentType 'application/json' -Body ([Text.Encoding]::UTF8.GetBytes('{"container":"wav"}')) -TimeoutSec 60
            $elExpWavBytes = [byte[]]$elExpWavResp.Content
            $elExportOk = ([Text.Encoding]::ASCII.GetString($elExpFlacBytes[0..3]) -eq 'fLaC') -and ([string]$elExpFlacResp.Headers['Content-Type'] -match 'audio/flac') -and ([string]$elExpFlacResp.Headers['Content-Disposition'] -match 'electronika-avtoslalom-preview-flac16\.flac') -and ($elExpFlacBytes.Length -gt 10000) -and ([Text.Encoding]::ASCII.GetString($elExpWavBytes[0..3]) -eq 'RIFF') -and ([string]$elExpWavResp.Headers['Content-Type'] -match 'audio/wav') -and ($elExpWavBytes.Length -gt 10000)
            $elApiOk = $elPrepOk -and ($elStatus.ok -eq $true) -and ($elStatus.electronika.prepared -eq $true) -and $elEventOk -and ($elBadEvent.ok -eq $false) -and ($elStop.ok -eq $true) -and ($elStop.electronika.playback.state -eq 'idle') -and ($elStop.electronika.prepared -eq $true) -and $elExportOk
            Assert-Qa -Name 'electronika_audio_api_prepare_event_export' -Condition $elApiOk -Detail ("prep=" + $elPrepOk + " inst=" + @($elPlan.instruments).Count + " tracks=" + @($elPlan.score.tracks).Count + " fx=" + @($elPlan.effects).Count + " bpm=" + $elPlan.key.bpm + " event=" + $elEventOk + " stopState=" + $elStop.electronika.playback.state + " flac=" + $elExpFlacBytes.Length + " wav=" + $elExpWavBytes.Length + " err=" + $elPrep.error) -Severity 'severe' -Category 'audio'
            # Invalid descriptor and missing token are rejected.
            $elBadDesc = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/prepare' -Body @{ id = 'BAD'; title = 'x' }
            $elUnauth401 = $false
            try { [void](Invoke-WebRequest -UseBasicParsing -Method GET -Uri ($app.BaseUrl + '/api/electronika/audio/status') -TimeoutSec 10) } catch { $r401 = $_.Exception.Response; if ($null -ne $r401) { $elUnauth401 = ([int]$r401.StatusCode -eq 401) } }
            $elGuardOk = ($elBadDesc.ok -eq $false) -and (-not [string]::IsNullOrWhiteSpace([string]$elBadDesc.error)) -and $elUnauth401
            Assert-Qa -Name 'electronika_audio_api_guard' -Condition $elGuardOk -Detail ("badDesc=" + $elBadDesc.ok + " unauth401=" + $elUnauth401) -Severity 'severe' -Category 'security'

            # 0.2.11-beta follow-up: continuous looping music, 128 events/s live mixer,
            # rate limiting, pause/resume, music gain and the six themes (Tokyo Drift
            # rework for Автослалом + five variants from the owner's reference file).
            $liveDesc = @{ id = 'avtoslalom'; title = 'Автослалом'; tag = 'ИМ-23 · 1985'; tick_ms = 50; controls = @('left', 'right'); sounds = @('start', 'pass', 'crash', 'over') }
            $livePrep = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/prepare' -Body $liveDesc -TimeoutSec 30
            $livePlan = $livePrep.electronika.plan
            $livePrepOk = ($livePrep.ok -eq $true) -and ($livePlan.theme.id -eq 'song-racer') -and ($livePlan.theme.kind -eq 'song') -and ([int]$livePlan.theme.bpm -eq 122) -and ([math]::Abs([double]$livePlan.theme.loop_seconds - 43.2787) -lt 0.05) -and ([int]$livePlan.score.bars -eq 22) -and ([int]$livePlan.events.max_per_second -eq 128) -and ($livePlan.music.continuous -eq $true) -and ([math]::Abs([double]$livePlan.music.duck_gain - 0.55) -lt 0.001) -and ($livePlan.theme.continuous -eq $true) -and ([string]$livePlan.theme.title -match 'рейсер') -and ($livePlan.theme.song.style -eq 'racer') -and ($livePlan.theme.song.tags -contains 'synthwave') -and ($livePlan.theme.song.form.Count -ge 6) -and ($livePlan.theme.song.motifs.Count -ge 6)
            [void](Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/volume' -Body @{ volume = 0.05 })
            $burstEvents = @(); for ($bi = 0; $bi -lt 128; $bi++) { $burstEvents += 'pass' }
            $burstResp = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/events' -Body @{ events = $burstEvents } -TimeoutSec 30
            $burstOk = ($burstResp.ok -eq $true) -and ([int]$burstResp.electronika.last_batch.accepted -eq 128) -and ([int]$burstResp.electronika.last_batch.rate_limited -eq 0) -and ([int]$burstResp.electronika.last_batch.queue_full -eq 0) -and ([int]$burstResp.electronika.live.accepted_events -ge 128) -and ([int]$burstResp.electronika.live.max_events_per_second -eq 128) -and ([int]$burstResp.electronika.live.max_voices -ge 24) -and ([string]$burstResp.electronika.playback.state -eq 'playing') -and ([math]::Abs([double]$burstResp.electronika.live.loop_seconds - 43.2787) -lt 0.05) -and ($burstResp.electronika.lazy -eq $false)
            Start-Sleep -Milliseconds 300
            $liveStatus = Invoke-QaApi -App $app -Path '/api/electronika/audio/status'
            $liveStateOk = ($liveStatus.ok -eq $true) -and ([string]$liveStatus.electronika.playback.state -eq 'playing') -and ([int]$liveStatus.electronika.live.played_events -ge 1) -and ([double]$liveStatus.electronika.playback.position_seconds -ge 0.0) -and ([double]$liveStatus.electronika.live.recent_peak -gt 0.0001) -and ([double]$liveStatus.electronika.live.loop_seconds -gt 43.2)
            $extraEv = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/event' -Body @{ name = 'pass' }
            $rateOk = ($extraEv.ok -eq $true) -and ([string]$extraEv.electronika.last_outcome -eq 'rate_limited') -and ([int]$extraEv.electronika.live.rate_limited_events -ge 1)
            $pausedLive = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/pause' -Body @{}
            $resumedLive = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/resume' -Body @{}
            $pauseOk = ($pausedLive.ok -eq $true) -and ([string]$pausedLive.electronika.playback.state -eq 'paused') -and ($resumedLive.ok -eq $true) -and ([string]$resumedLive.electronika.playback.state -eq 'playing')
            $musicResp = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/music' -Body @{ gain = 0.4 }
            $musicOk = ($musicResp.ok -eq $true) -and ([math]::Abs([double]$musicResp.electronika.music_gain - 0.4) -lt 0.001)
            $badMusic = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/music' -Body @{ gain = 1.5 }
            $stopLive = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/stop' -Body @{}
            $stopLiveOk = ($stopLive.ok -eq $true) -and ([string]$stopLive.electronika.playback.state -eq 'idle') -and ($stopLive.electronika.prepared -eq $true)
            $liveMixOk = $livePrepOk -and $burstOk -and $liveStateOk -and $rateOk -and $pauseOk -and $musicOk -and ($badMusic.ok -eq $false) -and $stopLiveOk
            Assert-Qa -Name 'electronika_live_music_and_128_events_per_second' -Condition $liveMixOk -Detail ("prep=" + $livePrepOk + " burst128=" + $burstOk + " status=" + $liveStateOk + " rateLimited=" + $rateOk + " pause=" + $pauseOk + " musicGain=" + $musicOk + " stop=" + $stopLiveOk + " bpm=" + $livePlan.theme.bpm + " loop=" + $livePlan.theme.loop_seconds + " err=" + $livePrep.error) -Severity 'severe' -Category 'audio'

            $themeCases = @(
                @{ id = 'variant-1'; bpm = 128; loop = 15.0 },
                @{ id = 'variant-2'; bpm = 144; loop = 13.3333 },
                @{ id = 'variant-3'; bpm = 120; loop = 16.0 },
                @{ id = 'variant-4'; bpm = 125; loop = 15.36 },
                @{ id = 'variant-5'; bpm = 150; loop = 12.8 }
            )
            $themesOk = $true; $themeDetail = @()
            foreach ($tc in $themeCases) {
                $td = @{ id = 'theme-probe'; title = 'Тема'; tick_ms = 50; controls = @('left', 'right'); sounds = @('start'); theme = $tc.id }
                $tp = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/prepare' -Body $td -TimeoutSec 30
                $tok = ($tp.ok -eq $true) -and ($tp.electronika.plan.theme.id -eq $tc.id) -and ([int]$tp.electronika.plan.theme.bpm -eq [int]$tc.bpm) -and ([math]::Abs([double]$tp.electronika.plan.theme.loop_seconds - [double]$tc.loop) -lt 0.02) -and ([int]$tp.electronika.plan.events.max_per_second -eq 128)
                if (-not $tok) { $themesOk = $false }
                $themeDetail += ($tc.id + "=" + $tok)
            }
            $np = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/prepare' -Body @{ id = 'nu-pogodi'; title = 'Ну, погоди!'; tick_ms = 50; controls = @('left', 'right'); sounds = @('start', 'catch', 'bonus', 'miss', 'over') } -TimeoutSec 30
            $npOk = ($np.ok -eq $true) -and ($np.electronika.plan.theme.id -eq 'song-toon') -and ($np.electronika.plan.theme.kind -eq 'song') -and ([int]$np.electronika.plan.theme.bpm -eq 150) -and ($np.electronika.plan.theme.song.style -eq 'toon') -and ([int]$np.electronika.plan.theme.song.form.Count -ge 6) -and ([int]$np.electronika.plan.effects.Count -eq 5)
            $themesAllOk = $themesOk -and $npOk
            Assert-Qa -Name 'electronika_themes_tokyo_drift_and_five_variants' -Condition $themesAllOk -Detail ((($themeDetail -join ' ') + " nu-pogodi=" + $npOk + " tokyo=" + ($livePlan.theme.id -eq 'tokyo-drift'))) -Severity 'severe' -Category 'audio'

            # Security follow-up: signing keys are pinned as rotation rings (update + license),
            # key-id-tagged signature envelopes are supported, and signing scripts emit them.
            try {
                $spSrc = Get-Content (Join-Path $repo 'src\secure_pin.rs') -Raw -Encoding UTF8
                $licSrc = Get-Content (Join-Path $repo 'src\license.rs') -Raw -Encoding UTF8
                $scSrc = Get-Content (Join-Path $repo 'scripts\signing-common.ps1') -Raw -Encoding UTF8
                $bumSrc = Get-Content (Join-Path $repo 'scripts\build-update-manifest.ps1') -Raw -Encoding UTF8
                $keyRingOk = ($spSrc -match 'UPDATE_SIGNING_KEYS') -and ($spSrc -match 'verify_rsa_pss_signature_ring') -and ($spSrc -match 'SIGNATURE_ENVELOPE_PREFIX') -and ($spSrc -match 'DSM-SIG2 key_id=') -and ($licSrc -match 'LICENSE_SIGNING_KEYS') -and ($licSrc -match 'verify_rsa_pss_signature_ring') -and ($scSrc -match 'Get-SigningKeyId') -and ($scSrc -match 'Write-UpdateSignatureFile') -and ($bumSrc -match "Write-UpdateSignatureFile .* 'update'")
                Assert-Qa -Name 'security_signing_keys_rotation_ring_static' -Condition $keyRingOk -Detail ("updateRing=" + ($spSrc -match 'UPDATE_SIGNING_KEYS') + " licenseRing=" + ($licSrc -match 'LICENSE_SIGNING_KEYS') + " envelope=" + ($spSrc -match 'DSM-SIG2 key_id=') + " scripts=" + ($scSrc -match 'Write-UpdateSignatureFile')) -Severity 'severe' -Category 'security'
            } catch { Assert-Qa -Name 'security_signing_keys_rotation_ring_static' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'security' }

            # 0.2.11-beta.3 (Security): rotating signing tokens (DSM-ROT1): root
            # key certifies a short-lived RSA-3072 token, TOTP-like validity
            # window +/- 1 day, automatic rotation in signing scripts.
            $rotOk = $false; $rotDetail = ''
            try {
                $spR = Get-Content (Join-Path $repo 'src\secure_pin.rs') -Raw -Encoding UTF8
                $licR = Get-Content (Join-Path $repo 'src\license.rs') -Raw -Encoding UTF8
                $srFile = Join-Path $repo 'scripts\signing-rotation.ps1'
                $sr = if (Test-Path -LiteralPath $srFile) { Get-Content $srFile -Raw -Encoding UTF8 } else { '' }
                $rst = Join-Path $repo 'scripts\rotate-signing-token.ps1'
                $rstTxt = if (Test-Path -LiteralPath $rst) { Get-Content $rst -Raw -Encoding UTF8 } else { '' }
                $bumR = Get-Content (Join-Path $repo 'scripts\build-update-manifest.ps1') -Raw -Encoding UTF8
                $srbR = Get-Content (Join-Path $repo 'scripts\sign-release-binaries.ps1') -Raw -Encoding UTF8
                $sltR = Get-Content (Join-Path $repo 'scripts\sign-license-token.ps1') -Raw -Encoding UTF8
                $scR = Get-Content (Join-Path $repo 'scripts\signing-common.ps1') -Raw -Encoding UTF8
                $rotStatic = ($spR -match 'DSM-ROT1') -and ($spR -match 'ROTATION_CERT_DOMAIN') -and ($spR -match 'verify_rotation_envelope') -and ($spR -match 'ROTATION_CLOCK_SKEW_SECONDS') -and ($spR -match 'verify_rsa_pss_signature_ring_at') -and ($spR -match 'VerifiedRotationToken') -and ($licR -match 'verify_rsa_pss_signature_ring_at') -and ($sr -match 'Get-ActiveRotationToken') -and ($sr -match 'New-RotationToken') -and ($sr -match 'Sign-ArtifactWithRotatingToken') -and ($sr -match 'Write-RotationSignatureFile') -and ($sr -match 'Test-EnvelopeSignatureWithRotation') -and ($rstTxt -match 'ForceNew') -and ($scR -match 'signing-rotation\.ps1') -and ($bumR -match 'Sign-ArtifactWithRotatingToken') -and ($srbR -match 'Sign-ArtifactWithRotatingToken') -and ($sltR -match 'Sign-ArtifactWithRotatingToken') -and ($bumR -match 'Test-EnvelopeSignatureWithRotation')
                # PowerShell round-trip with the real root key when present (skipped otherwise).
                $rotRound = $true; $rotRoundDetail = 'skipped'
                $rootKeyPath = Join-Path $env:LOCALAPPDATA 'DualSenseMouse\release-signing\update-signing-key.xml'
                if ((Test-Path -LiteralPath $rootKeyPath -PathType Leaf) -and (Test-Path -LiteralPath $srFile -PathType Leaf)) {
                    $rotTmp = Join-Path $env:TEMP ('dsm-rot-qa-' + [Guid]::NewGuid().ToString('N').Substring(0, 8))
                    try {
                        . (Join-Path $repo 'scripts\signing-common.ps1')
                        $tA = Get-ActiveRotationToken -Role update -RootKeyPath $rootKeyPath -TokenDir $rotTmp
                        $tA2 = Get-ActiveRotationToken -Role update -RootKeyPath $rootKeyPath -TokenDir $rotTmp
                        $tB = Get-ActiveRotationToken -Role update -RootKeyPath $rootKeyPath -TokenDir $rotTmp -ForceNew
                        $pData = [Text.Encoding]::UTF8.GetBytes('{"qa":"rotation-roundtrip"}')
                        $pSig = Join-Path $rotTmp 'payload.sig'
                        $signed = Sign-ArtifactWithRotatingToken -Path $pSig -Role 'update' -Domain 'DSM-UPDATE-MANIFEST-V1' -Data $pData -RootKeyPath $rootKeyPath -TokenDir $rotTmp
                        $envB = [IO.File]::ReadAllBytes($pSig)
                        $rootR = Import-UpdateSigningKey $rootKeyPath
                        try {
                            $vGood = Test-EnvelopeSignatureWithRotation $rootR 'update' 'DSM-UPDATE-MANIFEST-V1' $pData $envB
                            $vBad = Test-EnvelopeSignatureWithRotation $rootR 'update' 'DSM-UPDATE-MANIFEST-V1' ([Text.Encoding]::UTF8.GetBytes('{"qa":"tampered"}')) $envB
                            $vWrongRole = Test-EnvelopeSignatureWithRotation $rootR 'license' 'DSM-UPDATE-MANIFEST-V1' $pData $envB
                        } finally { $rootR.Dispose() }
                        $envTxt = [Text.Encoding]::UTF8.GetString($envB)
                        $rotRound = ($tA.token_id -like 'update-*') -and ([int]$tA.generation -eq 1) -and ($tA2.token_id -eq $tA.token_id) -and ([int]$tB.generation -eq 2) -and ($tB.token_id -ne $tA.token_id) -and ($tB.root_id -eq 'update-5eb46e9a') -and ($envTxt.StartsWith('DSM-ROT1')) -and ($envTxt -match 'payload_sig=') -and ($envTxt -match 'cert_sig=') -and $signed -and $vGood -and (-not $vBad) -and (-not $vWrongRole)
                        $rotRoundDetail = ("id=" + $tA.token_id + " gen=" + $tA.generation + "->" + $tB.generation + " newId=" + ($tB.token_id -ne $tA.token_id) + " signed=" + $signed + " good=" + $vGood + " tampered=" + $vBad + " wrongRole=" + $vWrongRole)
                    } finally { Remove-Item -LiteralPath $rotTmp -Recurse -Force -ErrorAction SilentlyContinue }
                }
                $rotOk = $rotStatic -and $rotRound
                $rotDetail = ("static=" + $rotStatic + " roundtrip=" + $rotRound + " [" + $rotRoundDetail + "]")
            } catch { $rotOk = $false; $rotDetail = "err=" + $_.Exception.Message }
            Assert-Qa -Name 'security_rotation_token_static_and_script_roundtrip' -Condition $rotOk -Detail $rotDetail -Severity 'severe' -Category 'security'

            # 0.2.13-beta.2: paid extensions require a host-verified rotating token;
            # the extension process never accepts/validates tokens itself.
            $extLicList = Invoke-QaApi -App $app -Path '/api/extensions'
            $swLic = @($extLicList.extensions | Where-Object { $_.id -eq 'swipe-keypad' })[0]
            $gateDenied = Invoke-QaApi -App $app -Method POST -Path '/api/extensions/toggle' -Body @{ id = 'swipe-keypad'; enabled = $true }
            $gateOk = ($extLicList.ok -eq $true) -and ($null -ne $swLic) -and ($swLic.premium -eq $true) -and ($swLic.license_required -eq $true) -and ($swLic.licensed -eq $false) -and ([string]$swLic.status -eq 'unlicensed') -and ($gateDenied.ok -eq $false) -and ([string]$gateDenied.error -match 'токен|лиценз')
            Assert-Qa -Name 'extension_premium_unlicensed_gate_api' -Condition $gateOk -Detail ("required=" + $swLic.license_required + " licensed=" + $swLic.licensed + " status=" + $swLic.status + " denied=" + ($gateDenied.ok -eq $false) + " err=" + [string]$gateDenied.error) -Severity 'severe' -Category 'security'

            $forgedToken = '{"schema":1,"license_id":"forged","subject":"qa","entitlements":["swipe-keypad"],"device_thumbprint":"' + ('ab' * 32) + '","issued_at":1,"expires_at":4102444800,"nonce":"x","extensions":[{"id":"swipe-keypad","plan":"paid"}]}'
            $forgedResp = Invoke-QaApi -App $app -Method POST -Path '/api/extensions/license' -Body @{ id = 'swipe-keypad'; token = $forgedToken; signature = ('00' * 384) }
            $swAfterForged = @((Invoke-QaApi -App $app -Path '/api/extensions').extensions | Where-Object { $_.id -eq 'swipe-keypad' })[0]
            $forgedPath = Join-Path $app.DataDir 'licenses\extensions\swipe-keypad.json'
            $forgedRejectedOk = ($forgedResp.ok -eq $false) -and ([string]$forgedResp.error -match 'подпис') -and ($swAfterForged.licensed -eq $false) -and (-not (Test-Path -LiteralPath $forgedPath))
            Assert-Qa -Name 'extension_license_forged_token_rejected' -Condition $forgedRejectedOk -Detail ("ok=" + $forgedResp.ok + " err=" + [string]$forgedResp.error + " stored=" + (Test-Path -LiteralPath $forgedPath)) -Severity 'severe' -Category 'security'

            $extUiStaticOk = $false; $extUiStaticDetail = ''
            try {
                $extJsTxt = [string]$js.Content
                $extWebTxt = Get-Content (Join-Path $repo 'src\web.rs') -Raw -Encoding UTF8
                $extLicTxt = Get-Content (Join-Path $repo 'src\license.rs') -Raw -Encoding UTF8
                $extDocsTxt = Get-Content (Join-Path $repo 'docs\EXTENSIONS.md') -Raw -Encoding UTF8
                $extNewScript = Get-Content (Join-Path $repo 'scripts\new-extension-token.ps1') -Raw -Encoding UTF8
                $extSignScript = Get-Content (Join-Path $repo 'scripts\sign-license-token.ps1') -Raw -Encoding UTF8
                $extFixOk = @('swipe_keypad_rot.token.json','swipe_keypad_rot.token.sig','swipe_keypad_raw.token.json','swipe_keypad_raw.token.sig') | ForEach-Object { Test-Path -LiteralPath (Join-Path $repo ('tests\fixtures\extension_token\' + $_)) } | Where-Object { -not $_ }
                $extUiStaticOk = ($extJsTxt -match 'data-ext-license-install') -and ($extJsTxt -match 'data-ext-token-file') -and ($extJsTxt -match 'data-ext-sig-file') -and ($extJsTxt -match 'ext-license-box') -and ($extJsTxt -match '/api/extensions/license') -and ($extWebTxt -match '"/api/extensions/license"') -and ($extLicTxt -match 'verify_extension_token') -and ($extLicTxt -match 'verify_rsa_pss_signature_ring_at') -and ($extLicTxt -match 'extension_license_epoch') -and ($extDocsTxt -match 'Токен платного расширения') -and ($extNewScript -match 'DSM-ROT1') -and ($extNewScript -match '400') -and ($extSignScript -match 'ForceNewToken') -and (@($extFixOk).Count -eq 0)
                $extUiStaticDetail = ("ui=" + ($extJsTxt -match 'data-ext-license-install') + " route=" + ($extWebTxt -match '"/api/extensions/license"') + " verify=" + ($extLicTxt -match 'verify_extension_token') + " fixturesMissing=" + @($extFixOk).Count)
            } catch { $extUiStaticOk = $false; $extUiStaticDetail = 'err=' + $_.Exception.Message }
            Assert-Qa -Name 'extension_license_ui_scripts_and_fixtures_static' -Condition $extUiStaticOk -Detail $extUiStaticDetail -Severity 'severe' -Category 'security'

            $extRoundOk = $true; $extRoundDetail = 'skipped (no license signing key)'
            $licKeyForQa = Join-Path $env:LOCALAPPDATA 'DualSenseMouse\release-signing\license-signing-key.xml'
            $secExeForQa = Join-Path $repo 'dist\dsm-security.exe'
            if ((Test-Path -LiteralPath $licKeyForQa -PathType Leaf) -and (Test-Path -LiteralPath $secExeForQa -PathType Leaf)) {
                $extTmp = Join-Path $env:TEMP ('dsm-extqa-' + [Guid]::NewGuid().ToString('N').Substring(0, 8))
                try {
                    New-Item -ItemType Directory -Force -Path $extTmp | Out-Null
                    $diPath = Join-Path $extTmp 'device-info.json'
                    & $secExeForQa device-info --out $diPath | Out-Null
                    $tokDir = Join-Path $extTmp 'tokens'
                    $mint = & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $repo 'scripts\new-extension-token.ps1') -ExtensionId 'swipe-keypad' -MinVersion '0.3.0' -MaxVersion '0.3.99' -Plan 'paid' -Subject 'qa' -DeviceInfoPath $diPath -OutDir (Join-Path $extTmp 'out') -ValidDays 30 -RotationDays 15 -TokenDir $tokDir -ForceNewToken 2>&1
                    $tokPath = Join-Path $extTmp 'out\swipe-keypad.token.json'
                    $sigPath = Join-Path $extTmp 'out\swipe-keypad.token.sig'
                    if (-not ((Test-Path -LiteralPath $tokPath) -and (Test-Path -LiteralPath $sigPath))) { throw ('token mint failed: ' + (($mint | Select-Object -Last 4) -join ' | ')) }
                    $tokText = [System.IO.File]::ReadAllText($tokPath, [System.Text.Encoding]::UTF8)
                    $sigText = [System.IO.File]::ReadAllText($sigPath, [System.Text.Encoding]::UTF8)
                    $instResp = Invoke-QaApi -App $app -Method POST -Path '/api/extensions/license' -Body @{ id = 'swipe-keypad'; token = $tokText; signature = $sigText }
                    $swInst = @($instResp.extensions | Where-Object { $_.id -eq 'swipe-keypad' })[0]
                    $toggleOn = Invoke-QaApi -App $app -Method POST -Path '/api/extensions/toggle' -Body @{ id = 'swipe-keypad'; enabled = $true }
                    $swOn = @($toggleOn.extensions | Where-Object { $_.id -eq 'swipe-keypad' })[0]
                    $toggleOff = $null
                    try { $toggleOff = Invoke-QaApi -App $app -Method POST -Path '/api/extensions/toggle' -Body @{ id = 'swipe-keypad'; enabled = $false } } catch { }
                    $extRoundOk = ($instResp.ok -eq $true) -and ($instResp.grant.id -eq 'swipe-keypad') -and ($instResp.grant.plan -eq 'paid') -and ($swInst.licensed -eq $true) -and ($swInst.status -eq 'disabled') -and (Test-Path -LiteralPath (Join-Path $app.DataDir 'licenses\extensions\swipe-keypad.json')) -and ($toggleOn.ok -eq $true) -and ($swOn.enabled -eq $true) -and ($null -ne $toggleOff -and $toggleOff.ok -eq $true)
                    $extRoundDetail = ("install=" + $instResp.ok + " grant=" + $instResp.grant.plan + " licensed=" + $swInst.licensed + " toggle=" + $toggleOn.ok + " off=" + $(if ($toggleOff) { $toggleOff.ok } else { 'n/a' }))
                } catch { $extRoundOk = $false; $extRoundDetail = 'err=' + $_.Exception.Message }
                finally { Remove-Item -LiteralPath $extTmp -Recurse -Force -ErrorAction SilentlyContinue }
            }
            Assert-Qa -Name 'extension_license_rotating_token_install_roundtrip' -Condition $extRoundOk -Detail $extRoundDetail -Severity 'severe' -Category 'security'

            # 0.2.12-beta.1: skins package security guards (declarative manifest,
            # SVG/raster allowlists, ZIP limits, no eval, CSP, docs/Workshop).
            $skStaticOk = $false; $skStaticDetail = ''
            try {
                $skRust = Get-Content (Join-Path $repo 'src\skins.rs') -Raw -Encoding UTF8
                $skJs = Get-Content (Join-Path $repo 'src\ui\skins.js') -Raw -Encoding UTF8
                $skCss = Get-Content (Join-Path $repo 'src\ui\skins.css') -Raw -Encoding UTF8
                $skIdx = Get-Content (Join-Path $repo 'src\ui\index.html') -Raw -Encoding UTF8
                $skMan = Get-Content (Join-Path $repo 'assets\skins\vice-pastel\skin.json') -Raw -Encoding UTF8
                $skWeb = Get-Content (Join-Path $repo 'src\web.rs') -Raw -Encoding UTF8
                $skDoc = if (Test-Path (Join-Path $repo 'docs\SKINS.md')) { Get-Content (Join-Path $repo 'docs\SKINS.md') -Raw -Encoding UTF8 } else { '' }
                $skWsDoc = if (Test-Path (Join-Path $repo 'docs\STEAM-WORKSHOP.md')) { Get-Content (Join-Path $repo 'docs\STEAM-WORKSHOP.md') -Raw -Encoding UTF8 } else { '' }
                $skStaticOk = ($skRust -match 'sanitize_svg') -and ($skRust -match 'validate_svg_attrs') -and ($skRust -match 'MAX_SKIN_ZIP_BYTES') -and ($skRust -match 'MAX_SKIN_UNPACKED_BYTES') -and ($skRust -match 'deny_unknown_fields') -and ($skRust -match 'import_zip') -and ($skRust -match 'render_skin_sound') -and ($skRust -match 'skin_volume') -and ($skJs -notmatch '\beval\s*\(') -and ($skJs -notmatch 'new Function') -and ($skJs -match 'window\.Skins') -and ($skJs -match 'api/skins/audio') -and ($skJs -match 'skin-volume') -and ($skJs -match 'skin-preview-kind') -and ($skCss -match 'skin-stage') -and ($skCss -match 'prefers-reduced-motion') -and ($skIdx -match 'skins\.css') -and ($skIdx -match 'skins\.js') -and ($skMan -match '"id":\s*"vice-pastel"') -and ($skMan -match '"schema_version":\s*1') -and ($skWeb -match 'api/skins/import') -and ($skWeb -match 'api/skins/asset/') -and ($skWeb -match "default-src 'none'") -and ($skWeb -match 'img-src ''self'' data: blob:') -and ($skDoc -match 'skin\.json') -and ($skDoc -match 'Steam Workshop') -and ($skWsDoc -match 'ISteamUGC') -and ($skWsDoc -match 'SubmitItemUpdate') -and ($skWsDoc -match 'Legal Agreement')
                $skStaticDetail = ("rust=" + ($skRust -match 'sanitize_svg') + " jsNoEval=" + ($skJs -notmatch '\beval\s*\(') + " css=" + ($skCss -match 'skin-stage') + " index=" + ($skIdx -match 'skins\.js') + " manifest=" + ($skMan -match 'vice-pastel') + " docs=" + ($skDoc.Length -gt 500) + "/" + ($skWsDoc.Length -gt 500))
            } catch { $skStaticOk = $false; $skStaticDetail = "err=" + $_.Exception.Message }
            Assert-Qa -Name 'skins_static_security_guards_and_docs' -Condition $skStaticOk -Detail $skStaticDetail -Severity 'severe' -Category 'security'

            # 0.2.11-beta.2 (iteration 2): Master Orchestra themes + conductor maneuvers.
            $mxPrep = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/prepare' -Body @{ id = 'avtoslalom'; title = 'Автослалом'; tick_ms = 50; controls = @('left', 'right'); sounds = @('start', 'pass', 'over'); theme = 'master-epic' } -TimeoutSec 90
            $mxPlan = $mxPrep.electronika.plan
            $mxFam = @($mxPlan.orchestra.families | ForEach-Object { $_.id })
            $mxMoves = @($mxPlan.theme.conductor.moves | ForEach-Object { $_.kind })
            $mxBase = [double]$mxPlan.theme.bpm
            $mxEpicOk = ($mxPrep.ok -eq $true) -and ($mxPrep.electronika.lazy -eq $true) -and ($mxPlan.theme.kind -eq 'orchestra') -and ($mxPlan.theme.style -eq 'epic') -and ([string]$mxPlan.theme.title -match 'Мастер-оркестр') -and ([int]$mxPlan.orchestra.parts -ge 16) -and (@($mxPlan.instruments).Count -ge 16) -and ($mxFam -contains 'strings') -and ($mxFam -contains 'choir') -and ($mxFam -contains 'brass') -and ($mxFam -contains 'woodwinds') -and ($mxFam -contains 'keyboards') -and ($mxFam -contains 'percussion') -and ($mxFam -contains 'drums') -and (($mxMoves -join ',') -eq 'hold,tension,hold,ritardando') -and ([double]$mxPlan.theme.conductor.min_bpm -lt $mxBase * 0.8) -and ([double]$mxPlan.theme.conductor.max_bpm -gt $mxBase * 1.05) -and ([double]$mxPlan.theme.loop_seconds -gt 8.0 * 4.0 * 60.0 / $mxBase - 0.5)
            $mxHybPrep = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/prepare' -Body @{ id = 'nu-pogodi'; title = 'Ну, погоди!'; tick_ms = 50; controls = @('left', 'right'); sounds = @('start', 'over'); theme = 'master-hybrid'; conductor = 'hold' } -TimeoutSec 90
            $mxHyb = $mxHybPrep.electronika.plan
            $mxHybMoves = @($mxHyb.theme.conductor.moves | ForEach-Object { $_.kind })
            $mxHybFamilies = @($mxHyb.orchestra.families | ForEach-Object { $_.id })
            $mxHybOk = ($mxHybPrep.ok -eq $true) -and ($mxHyb.theme.style -eq 'hybrid') -and ([int]$mxHyb.orchestra.parts -ge 12) -and (($mxHybMoves -join ',') -eq 'hold') -and ([math]::Abs([double]$mxHyb.theme.conductor.min_bpm - [double]$mxHyb.theme.bpm) -lt 0.01) -and ([math]::Abs([double]$mxHyb.theme.conductor.max_bpm - [double]$mxHyb.theme.bpm) -lt 0.01) -and ([math]::Abs([double]$mxHyb.theme.loop_seconds - 8.0 * 4.0 * 60.0 / [double]$mxHyb.theme.bpm) -lt 0.05) -and ($mxHybFamilies -contains 'synth') -and ($mxHybFamilies -contains 'strings')
            $mxManPrep = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/prepare' -Body @{ id = 'tainy-okeana'; title = 'Тайны океана'; tick_ms = 50; controls = @('left', 'right'); sounds = @('start', 'over'); theme = 'master-chamber'; conductor = 'maneuver' } -TimeoutSec 90
            $mxMan = $mxManPrep.electronika.plan
            $mxManMoves = @($mxMan.theme.conductor.moves | ForEach-Object { $_.kind })
            $mxManOk = ($mxManPrep.ok -eq $true) -and ($mxMan.theme.style -eq 'chamber') -and ([int]$mxMan.orchestra.parts -ge 9) -and ($mxManMoves -contains 'rubato') -and ($mxManMoves -contains 'ritardando') -and ($mxManMoves -contains 'accelerando') -and ([double]$mxMan.theme.conductor.min_bpm -lt [double]$mxMan.theme.bpm * 0.85) -and ([double]$mxMan.theme.conductor.max_bpm -gt [double]$mxMan.theme.bpm * 1.05)
            $mxArcPrep = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/prepare' -Body @{ id = 'vesely-povar'; title = 'Весёлый повар'; tick_ms = 50; controls = @('left', 'right'); sounds = @('start', 'over'); theme = 'master-arcade'; conductor = 'build' } -TimeoutSec 90
            $mxArc = $mxArcPrep.electronika.plan
            $mxArcMoves = @($mxArc.theme.conductor.moves | ForEach-Object { $_.kind })
            $mxArcOk = ($mxArcPrep.ok -eq $true) -and ($mxArc.theme.style -eq 'arcade') -and ($mxArcMoves -contains 'tension') -and ([double]$mxArc.theme.conductor.max_bpm -gt [double]$mxArc.theme.bpm * 1.2) -and ([double]$mxArc.theme.loop_seconds -gt 8.0 * 4.0 * 60.0 / [double]$mxArc.theme.bpm)
            $mxBadCond = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/prepare' -Body @{ id = 'avtoslalom'; title = 'Автослалом'; tick_ms = 50; controls = @('left', 'right'); sounds = @('start'); theme = 'master-epic'; conductor = 'warp' } -TimeoutSec 30
            $mxBadTheme = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/prepare' -Body @{ id = 'avtoslalom'; title = 'Автослалом'; tick_ms = 50; controls = @('left', 'right'); sounds = @('start'); theme = 'master-nope' } -TimeoutSec 30
            $mxOk = $mxEpicOk -and $mxHybOk -and $mxManOk -and $mxArcOk -and ($mxBadCond.ok -eq $false) -and ($mxBadTheme.ok -eq $false)
            Assert-Qa -Name 'electronika_master_orchestra_themes_and_conductor_api' -Condition $mxOk -Detail ("epic=" + $mxEpicOk + " parts=" + $mxPlan.orchestra.parts + " moves=" + ($mxMoves -join '/') + " range=" + $mxPlan.theme.conductor.min_bpm + ".." + $mxPlan.theme.conductor.max_bpm + " hybrid=" + $mxHybOk + " maneuver=" + $mxManOk + " arcade=" + $mxArcOk + " badCond=" + $mxBadCond.ok) -Severity 'severe' -Category 'audio'

            # 0.2.11-beta.2 (iteration 3): learned style cards -> 8/16/32-bit compositions
            # and 8/16/32-bit WAV export (u8 / i16 / f32).
            $lcPrep = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/prepare' -Body @{ id = 'avtoslalom'; title = 'Автослалом'; tick_ms = 50; controls = @('left', 'right'); sounds = @('start', 'over'); theme = 'learned-endfield' } -TimeoutSec 90
            $lc = $lcPrep.electronika.plan
            $lcFam = @($lc.orchestra.families | ForEach-Object { $_.id })
            $lcMoves = @($lc.theme.conductor.moves | ForEach-Object { $_.kind })
            $lc32Ok = ($lcPrep.ok -eq $true) -and ($lcPrep.electronika.lazy -eq $true) -and ($lc.theme.kind -eq 'learned') -and ([int]$lc.theme.bit.bits -eq 32) -and ($lc.theme.bit.renderer -eq 'orchestra') -and ($lc.theme.bit.format -eq 'f32') -and ($lc.theme.card.id -eq 'endfield') -and ([int]$lc.theme.card.bpm -eq 156) -and ([string]$lc.theme.card.key_name -match 'минор') -and ($lc.theme.card.mode -eq 'minor') -and ([double]$lc.theme.card.build_index -gt 0.1) -and (($lcMoves -join ',') -eq 'hold,tension,hold,ritardando') -and ([int]$lc.orchestra.parts -ge 14) -and ($lcFam -contains 'strings') -and ($lcFam -contains 'choir') -and ([double]$lc.theme.loop_seconds -gt 5.0)
            $lcWav32 = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/electronika/audio/export') -Headers $app.Headers -ContentType 'application/json' -Body ([Text.Encoding]::UTF8.GetBytes('{"container":"wav","bits":32}'))
            $lcWav32Bytes = [byte[]]$lcWav32.Content
            $lcWav32Ok = ([Text.Encoding]::ASCII.GetString($lcWav32Bytes[0..3]) -eq 'RIFF') -and ([BitConverter]::ToUInt16($lcWav32Bytes, 20) -eq 3) -and ([BitConverter]::ToUInt16($lcWav32Bytes, 34) -eq 32) -and ([BitConverter]::ToUInt16($lcWav32Bytes, 22) -eq 2) -and ([string]$lcWav32.Headers['Content-Disposition'] -match 'preview-f32\.wav') -and ($lcWav32Bytes.Length -gt 100000)
            $lcPrep16 = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/prepare' -Body @{ id = 'tainy-okeana'; title = 'Тайны океана'; tick_ms = 50; controls = @('left', 'right'); sounds = @('start', 'over'); theme = 'learned-shirabe' } -TimeoutSec 90
            $lc16 = $lcPrep16.electronika.plan
            $lc16Parts = @($lc16.score.tracks | ForEach-Object { $_.instrument.id })
            $lc16Ok = ($lcPrep16.ok -eq $true) -and ([int]$lc16.theme.bit.bits -eq 16) -and ($lc16.theme.bit.renderer -eq 'orchestra') -and ($lc16.theme.bit.format -eq 'i16') -and ($lc16.theme.card.id -eq 'shirabe') -and ([int]$lc16.theme.card.bpm -eq 60) -and ([int]$lc16.theme.bpm -eq 120) -and ([string]$lc16.theme.card.key_name -match 'мажор') -and ([int]$lc16.orchestra.parts -eq 7) -and ($lc16Parts -contains 'organ') -and ($lc16Parts -contains 'synth_bass') -and ($lc16Parts -contains 'drums')
            $lcPrep8 = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/prepare' -Body @{ id = 'vesely-povar'; title = 'Весёлый повар'; tick_ms = 50; controls = @('left', 'right'); sounds = @('start', 'over'); theme = 'learned-winter' } -TimeoutSec 90
            $lc8 = $lcPrep8.electronika.plan
            $lc8Tracks = @($lc8.score.tracks | ForEach-Object { $_.instrument.id })
            $lc8Fam = @($lc8.orchestra.families | ForEach-Object { $_.id })
            $lc8Ok = ($lcPrep8.ok -eq $true) -and ([int]$lc8.theme.bit.bits -eq 8) -and ($lc8.theme.bit.renderer -eq 'nes_apu') -and ($lc8.theme.bit.format -eq 'u8') -and ($lc8.theme.card.id -eq 'winter') -and ([int]$lc8.theme.bpm -eq 161) -and ([int]$lc8.orchestra.parts -eq 4) -and (($lc8Tracks -join ',') -eq 'pulse1,pulse2,triangle,noise') -and (@($lc8.instruments).Count -eq 5) -and (($lc8Fam -join ',') -eq 'nes_apu') -and (@($lc8.theme.conductor.moves).Count -eq 4)
            $lcWav8 = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/electronika/audio/export') -Headers $app.Headers -ContentType 'application/json' -Body ([Text.Encoding]::UTF8.GetBytes('{"container":"wav","bits":8}'))
            $lcWav8Bytes = [byte[]]$lcWav8.Content
            $lcWav8Ok = ([Text.Encoding]::ASCII.GetString($lcWav8Bytes[0..3]) -eq 'RIFF') -and ([BitConverter]::ToUInt16($lcWav8Bytes, 20) -eq 1) -and ([BitConverter]::ToUInt16($lcWav8Bytes, 34) -eq 8) -and ([string]$lcWav8.Headers['Content-Disposition'] -match 'preview-u8\.wav') -and ($lcWav8Bytes.Length -gt 100000)
            $lcWav16 = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/electronika/audio/export') -Headers $app.Headers -ContentType 'application/json' -Body ([Text.Encoding]::UTF8.GetBytes('{"container":"wav","bits":16}'))
            $lcWav16Bytes = [byte[]]$lcWav16.Content
            $lcWav16Ok = ([Text.Encoding]::ASCII.GetString($lcWav16Bytes[0..3]) -eq 'RIFF') -and ([BitConverter]::ToUInt16($lcWav16Bytes, 20) -eq 1) -and ([BitConverter]::ToUInt16($lcWav16Bytes, 34) -eq 16) -and ([string]$lcWav16.Headers['Content-Disposition'] -match 'preview\.wav')
            $lcBadBit = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/prepare' -Body @{ id = 'avtoslalom'; title = 'Автослалом'; tick_ms = 50; controls = @('left', 'right'); sounds = @('start'); theme = 'learned-winter'; bit = 24 } -TimeoutSec 30
            $lcBadWav = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/export' -Body @{ container = 'wav'; bits = 24 } -TimeoutSec 30
            $lcBadWavBits = ($lcBadWav.ok -eq $false) -and ([string]$lcBadWav.error -match '8, 16')
            $lcPrepRG = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/prepare' -Body @{ id = 'avtoslalom'; title = 'Автослалом'; tick_ms = 50; controls = @('left', 'right'); sounds = @('start', 'over'); theme = 'learned-renegade' } -TimeoutSec 90
            $lcRG = $lcPrepRG.electronika.plan
            $lcRgOk = ($lcPrepRG.ok -eq $true) -and ([int]$lcRG.theme.bit.bits -eq 16) -and ($lcRG.theme.bit.renderer -eq 'orchestra') -and ($lcRG.theme.bit.format -eq 'i16') -and ($lcRG.theme.card.id -eq 'renegade') -and ([int]$lcRG.theme.card.bpm -eq 77) -and ([int]$lcRG.theme.bpm -eq 154) -and ([string]$lcRG.theme.card.key_name -match 'мажор') -and ([int]$lcRG.orchestra.parts -eq 7) -and (@($lcRG.theme.conductor.moves).Count -eq 4)
            $lcPrepRC = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/prepare' -Body @{ id = 'nu-pogodi'; title = 'Ну, погоди!'; tick_ms = 50; controls = @('left', 'right'); sounds = @('start', 'over'); theme = 'learned-radcat' } -TimeoutSec 90
            $lcRC = $lcPrepRC.electronika.plan
            $lcRcOk = ($lcPrepRC.ok -eq $true) -and ([int]$lcRC.theme.bit.bits -eq 8) -and ($lcRC.theme.bit.renderer -eq 'nes_apu') -and ($lcRC.theme.bit.format -eq 'u8') -and ($lcRC.theme.card.id -eq 'radcat') -and ([int]$lcRC.theme.card.bpm -eq 61) -and ([int]$lcRC.theme.bpm -eq 122) -and ([string]$lcRC.theme.card.key_name -match 'минор') -and ([int]$lcRC.orchestra.parts -eq 4)
            $lcPrepFS = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/prepare' -Body @{ id = 'avtoslalom'; title = 'Автослалом'; tick_ms = 50; controls = @('left', 'right'); sounds = @('start', 'over'); theme = 'learned-firestarter' } -TimeoutSec 90
            $lcFS = $lcPrepFS.electronika.plan
            $lcFsOk = ($lcPrepFS.ok -eq $true) -and ([int]$lcFS.theme.bit.bits -eq 8) -and ($lcFS.theme.bit.renderer -eq 'nes_apu') -and ($lcFS.theme.card.id -eq 'firestarter') -and ([int]$lcFS.theme.bpm -eq 131) -and ([string]$lcFS.theme.card.key_name -match 'мажор') -and ([int]$lcFS.orchestra.parts -eq 4) -and (@($lcFS.theme.conductor.moves).Count -eq 4)
            $lcPrepIS = Invoke-QaApi -App $app -Method POST -Path '/api/electronika/audio/prepare' -Body @{ id = 'tainy-okeana'; title = 'Тайны океана'; tick_ms = 50; controls = @('left', 'right'); sounds = @('start', 'over'); theme = 'learned-interstellar' } -TimeoutSec 90
            $lcIS = $lcPrepIS.electronika.plan
            $lcISMoves = @($lcIS.theme.conductor.moves | ForEach-Object { $_.kind })
            $lcIsOk = ($lcPrepIS.ok -eq $true) -and ([int]$lcIS.theme.bit.bits -eq 32) -and ($lcIS.theme.bit.renderer -eq 'orchestra') -and ($lcIS.theme.bit.format -eq 'f32') -and ($lcIS.theme.card.id -eq 'interstellar') -and ([int]$lcIS.theme.card.bpm -eq 99) -and ([string]$lcIS.theme.card.key_name -match 'мажор') -and ([int]$lcIS.orchestra.parts -ge 12) -and (($lcISMoves -join ',') -eq 'hold,ritardando,rubato,accelerando') -and ([double]$lcIS.theme.card.dynamic_range -gt 0.8)
            $lcOk = $lc32Ok -and $lcWav32Ok -and $lc16Ok -and $lc8Ok -and $lcWav8Ok -and $lcWav16Ok -and $lcRgOk -and $lcRcOk -and $lcFsOk -and $lcIsOk -and ($lcBadBit.ok -eq $false) -and $lcBadWavBits
            Assert-Qa -Name 'electronika_learned_cards_8_16_32_bit_composition_and_export' -Condition $lcOk -Detail ("c32=" + $lc32Ok + " wav32=" + $lcWav32Ok + " c16=" + $lc16Ok + " c8=" + $lc8Ok + " wav8=" + $lcWav8Ok + " wav16=" + $lcWav16Ok + " renegade=" + $lcRgOk + " radcat=" + $lcRcOk + " firestarter=" + $lcFsOk + " interstellar=" + $lcIsOk + " badBit=" + $lcBadBit.ok + " badWavBits=" + $lcBadWavBits + " card=" + $lc.theme.card.id + "/" + $lc.theme.card.key_name + "/" + $lc.theme.card.bpm + " parts=" + $lc.orchestra.parts + " err=" + $lcPrep.error + $lcPrep8.error + $lcPrep16.error) -Severity 'severe' -Category 'audio'


            # 0.2.12-beta.1: animated skins module — catalog, builtin skin, assets,
            # Audio Engine soundscape (dry-run offline render), ZIP import/delete.
            $skCat = Invoke-QaApi -App $app -Path '/api/skins'
            $skBuiltin = @($skCat.skins | Where-Object { $_.id -eq 'vice-pastel' }) | Select-Object -First 1
            $skBuiltinAurora = @($skCat.skins | Where-Object { $_.id -eq 'aurora-glass' }) | Select-Object -First 1
            $skCatOk = ($skCat.ok -eq $true) -and ($skCat.active -eq 'default') -and ($null -ne $skBuiltin) -and ($skBuiltin.builtin -eq $true) -and ([int]@($skBuiltin.manifest.layers).Count -ge 8) -and ([int]@($skBuiltin.manifest.reactions).Count -ge 10) -and ($null -ne $skBuiltinAurora) -and ($skBuiltinAurora.builtin -eq $true) -and ([int]@($skBuiltinAurora.manifest.layers).Count -eq 8) -and ([int]@($skBuiltinAurora.manifest.reactions).Count -eq 12) -and (@($skCat.skins | Where-Object { $_.builtin -eq $true }).Count -eq 3) -and ($skCat.workshop.available -eq $false)
            $skAct = Invoke-QaApi -App $app -Method POST -Path '/api/skins/activate' -Body @{ id = 'vice-pastel' }
            $skActive = Invoke-QaApi -App $app -Path '/api/skins/active'
            $skBoot = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $skActOk = ($skAct.ok -eq $true) -and ($skAct.active -eq 'vice-pastel') -and ($skActive.ok -eq $true) -and ($skActive.id -eq 'vice-pastel') -and ($skActive.active -eq $true) -and ($skActive.builtin -eq $true) -and ($skActive.manifest.id -eq 'vice-pastel') -and ($skBoot.config.app.ui_skin -eq 'vice-pastel') -and ([int]@($skActive.manifest.layers).Count -eq 11) -and ([int]@($skActive.manifest.reactions).Count -eq 12)
            $skAssetResp = Invoke-WebRequest -UseBasicParsing -Uri ($app.BaseUrl + '/api/skins/asset/vice-pastel/palms.svg') -Headers $app.Headers -TimeoutSec 20
            $skSvg = if ($skAssetResp.Content -is [byte[]]) { [Text.Encoding]::UTF8.GetString([byte[]]$skAssetResp.Content) } else { [string]$skAssetResp.Content }
            $skCsp = [string]$skAssetResp.Headers['Content-Security-Policy']
            $skCruiserResp = Invoke-WebRequest -UseBasicParsing -Uri ($app.BaseUrl + '/api/skins/asset/vice-pastel/cruiser.svg') -Headers $app.Headers -TimeoutSec 20
            $skCruiserSvg = if ($skCruiserResp.Content -is [byte[]]) { [Text.Encoding]::UTF8.GetString([byte[]]$skCruiserResp.Content) } else { [string]$skCruiserResp.Content }
            $skAssetOk = ($skAssetResp.StatusCode -eq 200) -and ([string]$skAssetResp.Headers['Content-Type'] -match 'image/svg\+xml') -and ($skSvg -match '<svg') -and ($skSvg -notmatch '<script') -and ($skCsp -match "default-src 'none'") -and ($skCsp -match 'sandbox') -and ($skCruiserResp.StatusCode -eq 200) -and ($skCruiserSvg -match '<svg') -and ($skCruiserSvg -notmatch '<script')
            $skAssetDenied = $false
            try { [void](Invoke-WebRequest -UseBasicParsing -Uri ($app.BaseUrl + '/api/skins/asset/vice-pastel/palms.svg') -TimeoutSec 10) } catch { $skAssetDenied = $true }
            $skAssetMissing = $false
            try { [void](Invoke-WebRequest -UseBasicParsing -Uri ($app.BaseUrl + '/api/skins/asset/vice-pastel/evil.svg') -Headers $app.Headers -TimeoutSec 10) } catch { $skAssetMissing = ([int]$_.Exception.Response.StatusCode -eq 404) }
            $skA1 = Invoke-QaApi -App $app -Method POST -Path '/api/skins/audio' -Body @{ kind = 'click'; pan = 0.3 } -TimeoutSec 30
            $skA2 = Invoke-QaApi -App $app -Method POST -Path '/api/skins/audio' -Body @{ kind = 'splash'; pan = 0 } -TimeoutSec 30
            $skA3 = Invoke-QaApi -App $app -Method POST -Path '/api/skins/audio' -Body @{ kind = 'power-on'; pan = 0 } -TimeoutSec 30
            $skA4 = Invoke-QaApi -App $app -Method POST -Path '/api/skins/audio' -Body @{ kind = 'power-off'; pan = 0 } -TimeoutSec 30
            $skA5 = Invoke-QaApi -App $app -Method POST -Path '/api/skins/audio' -Body @{ kind = 'ambient'; pan = 0 } -TimeoutSec 60
            $skA6 = Invoke-QaApi -App $app -Method POST -Path '/api/skins/audio' -Body @{ kind = 'ambient-stop'; pan = 0 } -TimeoutSec 30
            $skABad = Invoke-QaApi -App $app -Method POST -Path '/api/skins/audio' -Body @{ kind = 'nope'; pan = 0 } -TimeoutSec 30
            $skAudioOk = ($skA1.ok -eq $true) -and ($skA1.audio.kind -eq 'click') -and ($null -eq $skA1.audio.style) -and ($skA1.audio.state -eq 'rendered') -and ([double]$skA1.audio.peak -gt 0.01) -and ([double]$skA1.audio.duration_seconds -gt 0.04) -and ($skA2.ok -eq $true) -and ($skA2.audio.kind -eq 'splash') -and ($skA2.audio.style -eq 'vice-splash') -and ([double]$skA2.audio.duration_seconds -gt 2.0) -and ($skA3.ok -eq $true) -and ($skA3.audio.kind -eq 'power-on') -and ($skA3.audio.style -eq 'vice-power-on') -and ([double]$skA3.audio.peak -gt 0.01) -and ($skA4.ok -eq $true) -and ($skA4.audio.kind -eq 'power-off') -and ($skA4.audio.style -eq 'vice-power-off') -and ($skA5.ok -eq $true) -and ($skA5.audio.kind -eq 'ambient') -and ($skA5.audio.style -eq 'vice-sunset') -and ([double]$skA5.audio.duration_seconds -gt 19.0) -and ([double]$skA5.audio.peak -le 0.98) -and ($skA6.ok -eq $true) -and ($skA6.audio.state -eq 'stopped') -and ($skABad.ok -eq $false)
            # 0.2.12-beta.3: second built-in skin aurora-glass — manifest, SVG, own
            # Audio Engine style set (aurora-flow/splash/power-on/power-off), builtin guard.
            $skAurAct = Invoke-QaApi -App $app -Method POST -Path '/api/skins/activate' -Body @{ id = 'aurora-glass' } -TimeoutSec 20
            $skAurActive = Invoke-QaApi -App $app -Path '/api/skins/active' -TimeoutSec 20
            $skAurAssetResp = Invoke-WebRequest -UseBasicParsing -Uri ($app.BaseUrl + '/api/skins/asset/aurora-glass/aurora-orb.svg') -Headers $app.Headers -TimeoutSec 20
            $skAurSvg = if ($skAurAssetResp.Content -is [byte[]]) { [Text.Encoding]::UTF8.GetString([byte[]]$skAurAssetResp.Content) } else { [string]$skAurAssetResp.Content }
            $skAurAmb = Invoke-QaApi -App $app -Method POST -Path '/api/skins/audio' -Body @{ kind = 'ambient'; pan = 0 } -TimeoutSec 60
            $skAurSplash = Invoke-QaApi -App $app -Method POST -Path '/api/skins/audio' -Body @{ kind = 'splash'; pan = 0 } -TimeoutSec 30
            $skAurPowOn = Invoke-QaApi -App $app -Method POST -Path '/api/skins/audio' -Body @{ kind = 'power-on'; pan = 0 } -TimeoutSec 30
            $skAurPowOff = Invoke-QaApi -App $app -Method POST -Path '/api/skins/audio' -Body @{ kind = 'power-off'; pan = 0 } -TimeoutSec 30
            $skAurStop = Invoke-QaApi -App $app -Method POST -Path '/api/skins/audio' -Body @{ kind = 'ambient-stop'; pan = 0 } -TimeoutSec 30
            $skAurDel = Invoke-QaApi -App $app -Method POST -Path '/api/skins/delete' -Body @{ id = 'aurora-glass' } -TimeoutSec 20
            $skAurOk = ($skAurAct.ok -eq $true) -and ($skAurActive.id -eq 'aurora-glass') -and ($skAurActive.builtin -eq $true) -and ([int]@($skAurActive.manifest.layers).Count -eq 8) -and ([int]@($skAurActive.manifest.reactions).Count -eq 12) -and ($skAurAssetResp.StatusCode -eq 200) -and ([string]$skAurAssetResp.Headers['Content-Type'] -match 'image/svg\+xml') -and ($skAurSvg -match '<svg') -and ($skAurSvg -notmatch '<script') -and ($skAurAmb.ok -eq $true) -and ($skAurAmb.audio.kind -eq 'ambient') -and ($skAurAmb.audio.style -eq 'aurora-flow') -and ([double]$skAurAmb.audio.duration_seconds -gt 19.0) -and ([double]$skAurAmb.audio.peak -le 0.98) -and ($skAurSplash.ok -eq $true) -and ($skAurSplash.audio.style -eq 'aurora-splash') -and ([double]$skAurSplash.audio.duration_seconds -gt 3.0) -and ($skAurPowOn.ok -eq $true) -and ($skAurPowOn.audio.style -eq 'aurora-power-on') -and ($skAurPowOff.ok -eq $true) -and ($skAurPowOff.audio.style -eq 'aurora-power-off') -and ($skAurStop.ok -eq $true) -and ($skAurStop.audio.state -eq 'stopped') -and ($skAurDel.ok -eq $false)
            [void](Invoke-QaApi -App $app -Method POST -Path '/api/skins/activate' -Body @{ id = 'vice-pastel' } -TimeoutSec 20)
            $skTmp = Join-Path $env:TEMP ('dsm-skin-qa-' + [Guid]::NewGuid().ToString('N').Substring(0, 8))
            New-Item -ItemType Directory -Force -Path $skTmp | Out-Null
            $skManifest = @'
{"schema_version":1,"id":"qa-mini","name":"QA Mini","version":"1.0.0","author":"QA","license":"MIT","palette":{"bg":"#101020","bg2":"#202040","surface":"#181830","accent":"#FF7EB6","accent2":"#5CE1E6","text":"#FFFFFF","muted":"#CCCCCC","glow":"#FFAA88"},"layers":[{"id":"sky","kind":"sky","depth":0.1,"opacity":1.0,"speed":0.4,"color_a":"#223355","color_b":"#FFAA88"}],"reactions":[]}
'@
            $zipPath = Join-Path $skTmp 'qa-mini.zip'
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            $zip = [IO.Compression.ZipFile]::Open($zipPath, 'Create')
            $entry = $zip.CreateEntry('skin.json')
            $sw = New-Object IO.StreamWriter($entry.Open(), (New-Object Text.UTF8Encoding($false)))
            $sw.Write($skManifest.Trim()); $sw.Close(); $zip.Dispose()
            $zipBytes = [IO.File]::ReadAllBytes($zipPath)
            $impResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/skins/import') -Headers $app.Headers -ContentType 'application/zip' -Body $zipBytes -TimeoutSec 30
            $imp = if ($impResp.Content -is [byte[]]) { ([Text.Encoding]::UTF8.GetString([byte[]]$impResp.Content)) | ConvertFrom-Json } else { ([string]$impResp.Content) | ConvertFrom-Json }
            $skImpAct = Invoke-QaApi -App $app -Method POST -Path '/api/skins/activate' -Body @{ id = 'qa-mini' } -TimeoutSec 20
            $skImpActive = Invoke-QaApi -App $app -Path '/api/skins/active'
            $skDel = Invoke-QaApi -App $app -Method POST -Path '/api/skins/delete' -Body @{ id = 'qa-mini' } -TimeoutSec 20
            $skDelCfg = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $skImpOk = ($imp.ok -eq $true) -and ($imp.installed.id -eq 'qa-mini') -and (@($imp.catalog.skins | Where-Object { $_.id -eq 'qa-mini' }).Count -eq 1) -and ($skImpAct.ok -eq $true) -and ($skImpActive.id -eq 'qa-mini') -and ([int]@($skImpActive.manifest.layers).Count -eq 1) -and ($skDel.ok -eq $true) -and ($skDelCfg.config.app.ui_skin -eq 'default') -and (@($skDel.catalog.skins | Where-Object { $_.id -eq 'qa-mini' }).Count -eq 0)
            $skBadImpResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/skins/import') -Headers $app.Headers -ContentType 'application/zip' -Body ([Text.Encoding]::ASCII.GetBytes('not-a-zip-payload')) -TimeoutSec 20
            $skBadImp = if ($skBadImpResp.Content -is [byte[]]) { ([Text.Encoding]::UTF8.GetString([byte[]]$skBadImpResp.Content)) | ConvertFrom-Json } else { ([string]$skBadImpResp.Content) | ConvertFrom-Json }
            $skBadZipOk = ($skBadImp.ok -eq $false)
            $skSndOff = Invoke-QaApi -App $app -Method POST -Path '/api/skins/settings' -Body @{ sounds = $false } -TimeoutSec 20
            $skSndAud = Invoke-QaApi -App $app -Method POST -Path '/api/skins/audio' -Body @{ kind = 'click' } -TimeoutSec 20
            $skSndStop = Invoke-QaApi -App $app -Method POST -Path '/api/skins/audio' -Body @{ kind = 'ambient-stop' } -TimeoutSec 20
            $skSndOn = Invoke-QaApi -App $app -Method POST -Path '/api/skins/settings' -Body @{ sounds = $true } -TimeoutSec 20
            $skVolSet = Invoke-QaApi -App $app -Method POST -Path '/api/skins/settings' -Body @{ volume = 35 } -TimeoutSec 20
            $skVolClamp = Invoke-QaApi -App $app -Method POST -Path '/api/skins/settings' -Body @{ volume = 150 } -TimeoutSec 20
            $skVolBack = Invoke-QaApi -App $app -Method POST -Path '/api/skins/settings' -Body @{ volume = 60 } -TimeoutSec 20
            $skSndOk = ($skSndOff.ok -eq $true) -and ($skSndOff.catalog.skin_sounds -eq $false) -and ($skSndAud.ok -eq $true) -and ($skSndAud.audio.state -eq 'disabled') -and ($skSndStop.ok -eq $true) -and ($skSndStop.audio.state -eq 'stopped') -and ($skSndOn.ok -eq $true) -and ($skSndOn.catalog.skin_sounds -eq $true) -and ($skVolSet.ok -eq $true) -and ([int]$skVolSet.catalog.skin_volume -eq 35) -and ([int]$skVolSet.config.app.ui_skin_volume -eq 35) -and ($skVolClamp.ok -eq $true) -and ([int]$skVolClamp.catalog.skin_volume -eq 100) -and ($skVolBack.ok -eq $true) -and ([int]$skVolBack.catalog.skin_volume -eq 60)
            [void](Invoke-QaApi -App $app -Method POST -Path '/api/skins/activate' -Body @{ id = 'default' } -TimeoutSec 20)
            Remove-Item -LiteralPath $skTmp -Recurse -Force -ErrorAction SilentlyContinue
            $skOk = $skCatOk -and $skActOk -and $skAssetOk -and $skAssetDenied -and $skAssetMissing -and $skAudioOk -and $skAurOk -and $skImpOk -and $skBadZipOk -and $skSndOk
            Assert-Qa -Name 'skins_catalog_assets_audio_zip_import_and_settings' -Condition $skOk -Detail ("cat=" + $skCatOk + " act=" + $skActOk + " asset=" + $skAssetOk + "/" + $skAssetDenied + "/" + $skAssetMissing + " audio=" + $skAudioOk + " click=" + $skA1.audio.peak + "/" + $skA1.audio.duration_seconds + " splash=" + $skA2.audio.duration_seconds + " ambient=" + $skA5.audio.duration_seconds + "/" + $skA5.audio.peak + " import=" + $skImpOk + " badzip=" + $skBadZipOk + " aurora=" + $skAurOk + "/" + $skAurAmb.audio.style + "/" + $skAurAmb.audio.duration_seconds + "/" + $skAurSplash.audio.duration_seconds + " sound=" + $skSndOk + " err=" + $skA1.error + $imp.error + $skAct.error) -Severity 'severe' -Category 'ui'

            $seekIdle = Invoke-QaApi -App $app -Method POST -Path '/api/audio/seek' -Body @{ seconds = 0.1 }
            $volBad = Invoke-QaApi -App $app -Method POST -Path '/api/audio/volume' -Body @{ volume = 3.0 }
            $volOk = Invoke-QaApi -App $app -Method POST -Path '/api/audio/volume' -Body @{ volume = 0.35 }
            $volOkCheck = ($volOk.ok -eq $true) -and ([math]::Abs([double]$volOk.audio.playback.volume - 0.35) -lt 0.001) -and ($volOk.audio.lazy -eq $true)
            $badFmt400 = $false
            try {
                [void](Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/export') -Headers $app.Headers -ContentType 'application/json' -Body ([Text.Encoding]::UTF8.GetBytes('{"format":"mp3"}')) -TimeoutSec 15)
            } catch {
                $respObj = $_.Exception.Response
                if ($null -ne $respObj) { $badFmt400 = ([int]$respObj.StatusCode -eq 400) }
            }
            $transportErrorsOk = ($seekIdle.ok -eq $false) -and (-not [string]::IsNullOrWhiteSpace([string]$seekIdle.error)) -and ($volBad.ok -eq $false) -and $volOkCheck -and $badFmt400
            Assert-Qa -Name 'audio_transport_errors_volume_and_export_validation' -Condition $transportErrorsOk -Detail ("seekIdle=" + $seekIdle.ok + " volBad=" + $volBad.ok + " volOk=" + $volOkCheck + " badFormat400=" + $badFmt400) -Severity 'severe' -Category 'audio'

            # Live WASAPI path is silent (zero-amplitude WAV) so automated QA never
            # beeps at the user; without a device the call must fail cleanly while
            # status/offline export stay available.
            $silentWav = New-QaAudioWavBytes -Rate 48000 -DurationMs 300 -Silent
            $upSilentResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/load') -Headers @{ 'X-DSM-Token' = $app.Token; 'X-DSM-Audio-Name' = 'qa-silent.wav' } -ContentType 'application/octet-stream' -Body $silentWav -TimeoutSec 20
            $upSilent = ([Text.Encoding]::UTF8.GetString($upSilentResp.RawContentStream.ToArray())) | ConvertFrom-Json
            [void](Invoke-QaApi -App $app -Method POST -Path '/api/audio/volume' -Body @{ volume = 0.05 })
            $playResp = Invoke-QaApi -App $app -Method POST -Path '/api/audio/play' -Body @{} -TimeoutSec 25
            $liveMode = 'none'
            $liveOk = $false
            if ($playResp.ok -eq $true) {
                $liveMode = 'wasapi'
                $fin = Wait-QaUntil -TimeoutSec 8 -Condition { $s = Invoke-QaApi -App $app -Path '/api/audio/status'; if ([string]$s.audio.playback.state -in @('finished', 'idle') -and $s.audio.lazy -eq $true) { $s } else { $null } }
                $liveOk = ($null -ne $fin) -and ($fin.audio.lazy -eq $true)
            } else {
                $liveMode = 'no-device'
                $afterFail = Invoke-QaApi -App $app -Path '/api/audio/status'
                $liveOk = (-not [string]::IsNullOrWhiteSpace([string]$playResp.error)) -and ($afterFail.ok -eq $true) -and ($afterFail.audio.lazy -eq $true) -and ($afterFail.audio.loaded -eq $true)
            }
            $stopResp = Invoke-QaApi -App $app -Method POST -Path '/api/audio/stop' -Body @{}
            $liveOk = $liveOk -and ($stopResp.ok -eq $true) -and ($stopResp.audio.lazy -eq $true) -and ([string]$stopResp.audio.playback.state -eq 'idle')
            Assert-Qa -Name 'audio_live_play_or_clean_no_device_degradation' -Condition $liveOk -Detail ("mode=" + $liveMode + " playOk=" + $playResp.ok + " error=" + $playResp.error + " stopped=" + $stopResp.ok + "/" + $stopResp.audio.playback.state + " lazy=" + $stopResp.audio.lazy) -Severity 'severe' -Category 'audio'

            # Live WASAPI transport: 3 s silent clip -> play -> pause (position holds) ->
            # seek while paused (settles at 2.0) -> resume -> stop (idle, lazy=true).
            # Without a device the play call must fail cleanly and stay lazy.
            $transWav = New-QaAudioWavBytes -Rate 48000 -DurationMs 3000 -Silent
            $trUpResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/load') -Headers @{ 'X-DSM-Token' = $app.Token; 'X-DSM-Audio-Name' = 'qa-transport.wav' } -ContentType 'application/octet-stream' -Body $transWav -TimeoutSec 20
            $trUp = ([Text.Encoding]::UTF8.GetString($trUpResp.RawContentStream.ToArray())) | ConvertFrom-Json
            [void](Invoke-QaApi -App $app -Method POST -Path '/api/audio/volume' -Body @{ volume = 0.05 })
            $trPlay = Invoke-QaApi -App $app -Method POST -Path '/api/audio/play' -Body @{} -TimeoutSec 25
            $trOk = $false; $trMode = 'none'; $trDetail = ''
            if ($trPlay.ok -eq $true) {
                $trMode = 'wasapi'
                Start-Sleep -Milliseconds 350
                $trPlaying = Invoke-QaApi -App $app -Path '/api/audio/status'
                $trPause = Invoke-QaApi -App $app -Method POST -Path '/api/audio/pause' -Body @{}
                Start-Sleep -Milliseconds 120
                $trP1 = Invoke-QaApi -App $app -Path '/api/audio/status'
                Start-Sleep -Milliseconds 300
                $trP2 = Invoke-QaApi -App $app -Path '/api/audio/status'
                $trHeld = [math]::Abs([double]$trP2.audio.playback.position_seconds - [double]$trP1.audio.playback.position_seconds) -lt 0.05
                $trSeek = Invoke-QaApi -App $app -Method POST -Path '/api/audio/seek' -Body @{ seconds = 2.0 }
                Start-Sleep -Milliseconds 260
                $trSeekStatus = Invoke-QaApi -App $app -Path '/api/audio/status'
                $trSeekPos = [double]$trSeekStatus.audio.playback.position_seconds
                $trResume = Invoke-QaApi -App $app -Method POST -Path '/api/audio/resume' -Body @{}
                Start-Sleep -Milliseconds 300
                $trAfterResume = Invoke-QaApi -App $app -Path '/api/audio/status'
                $trStop = Invoke-QaApi -App $app -Method POST -Path '/api/audio/stop' -Body @{}
                $trOk = ($trUp.ok -eq $true) -and ($trUp.audio.lazy -eq $true) -and ($trPlaying.audio.playback.state -eq 'playing') -and ($trPlaying.audio.lazy -eq $false) -and ($trPause.ok -eq $true) -and ($trPause.audio.playback.state -eq 'paused') -and ($trP1.audio.playback.state -eq 'paused') -and $trHeld -and ($trSeek.ok -eq $true) -and ($trSeekStatus.audio.playback.state -eq 'paused') -and ($trSeekPos -ge 1.95) -and ($trSeekPos -le 2.15) -and ($trResume.ok -eq $true) -and ($trResume.audio.playback.state -eq 'playing') -and ($trAfterResume.audio.playback.state -eq 'playing') -and ([double]$trAfterResume.audio.playback.position_seconds -ge 2.0) -and ($trStop.ok -eq $true) -and ($trStop.audio.playback.state -eq 'idle') -and ($trStop.audio.lazy -eq $true)
                $trDetail = ("played=" + $trPlaying.audio.playback.state + " paused=" + $trPause.audio.playback.state + " held=" + $trHeld + " seek=" + $trSeekPos + " resumed=" + $trResume.audio.playback.state + " pos=" + $trAfterResume.audio.playback.position_seconds + " stopped=" + $trStop.audio.playback.state + "/lazy=" + $trStop.audio.lazy)
            } else {
                $trMode = 'no-device'
                $trAfterFail = Invoke-QaApi -App $app -Path '/api/audio/status'
                $trStop = Invoke-QaApi -App $app -Method POST -Path '/api/audio/stop' -Body @{}
                $trOk = (-not [string]::IsNullOrWhiteSpace([string]$trPlay.error)) -and ($trAfterFail.ok -eq $true) -and ($trAfterFail.audio.lazy -eq $true) -and ($trStop.audio.playback.state -eq 'idle')
                $trDetail = ("error=" + $trPlay.error + " lazy=" + $trAfterFail.audio.lazy)
            }
            Assert-Qa -Name 'audio_live_transport_pause_seek_resume_stop' -Condition $trOk -Detail ("mode=" + $trMode + " " + $trDetail) -Severity 'severe' -Category 'audio'
        } catch {
            Assert-Qa -Name 'audio_api_and_export_block' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'audio'
        }
        # 0.2.13-beta.3: Tempo Reader + tempo-locked layer API (fractional BPM,
        # key/phase reading; 4-bar layer on exact beat grid; WAV/FLAC export).
        try {
            $tempoWav = New-QaTempoClickWavBytes -Rate 48000 -DurationMs 6000 -Bpm 120.0
            $mAnalyzeResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/music/analyze') -Headers $app.Headers -ContentType 'audio/wav' -Body $tempoWav -TimeoutSec 30
            $mAnalyze = ([Text.Encoding]::UTF8.GetString($mAnalyzeResp.RawContentStream.ToArray())) | ConvertFrom-Json
            $mRead = $mAnalyze.music.reading
            $mAnalyzeOk = ($mAnalyze.ok -eq $true) -and ($mAnalyze.music.mode -eq 'tempo_analyzed') -and ($null -ne $mRead) -and ([math]::Abs([double]$mRead.bpm - 120.0) -le 0.8) -and ([string]$mRead.lock -eq 'locked') -and ([double]$mRead.confidence -ge 0.5) -and ($null -ne $mRead.key) -and ($mAnalyze.music.layer -eq $null)
            Assert-Qa -Name 'music_tempo_reader_analyze_api' -Condition $mAnalyzeOk -Detail ("ok=" + $mAnalyze.ok + " bpm=" + $mRead.bpm + " raw=" + $mRead.bpm_raw + " lock=" + $mRead.lock + " conf=" + $mRead.confidence + " key=" + $mRead.key.tonic + "/" + $mRead.key.mode + " next=" + $mRead.next_beat_ms) -Severity 'severe' -Category 'audio'

            $mPrep = Invoke-QaApi -App $app -Method POST -Path '/api/music/prepare' -Body @{ style = 'racer'; layers = @('accompaniment'); beats = 16; seed = 7 } -TimeoutSec 30
            $mLayer = $mPrep.music.layer
            $mPrepOk = ($mPrep.ok -eq $true) -and ($mPrep.music.mode -eq 'tempo_lock') -and ($null -ne $mLayer) -and ([string]$mLayer.style -eq 'racer') -and ([int]$mLayer.beats -eq 16) -and ([int]$mLayer.beats_per_bar -eq 4) -and ([int]$mLayer.seed -eq 7) -and ([math]::Abs([double]$mLayer.grid.tempo_bpm - [double]$mRead.bpm) -lt 0.01) -and ([int]$mLayer.grid.beats -eq 16) -and (@($mLayer.layers).Count -eq 4) -and ([int]$mLayer.notes -gt 20) -and ([int]$mLayer.loop_frames -gt 1000) -and ([double]$mLayer.audio.peak -le 1.001) -and ([string]$mLayer.sync.align -eq 'downbeat') -and ([string]$mLayer.sync.quantize -eq 'bar')
            Assert-Qa -Name 'music_tempo_locked_prepare_api_and_grid' -Condition $mPrepOk -Detail ("ok=" + $mPrep.ok + " style=" + $mLayer.style + " bpm=" + $mLayer.grid.tempo_bpm + " frames=" + $mLayer.loop_frames + " notes=" + $mLayer.notes + " peak=" + $mLayer.audio.peak + " err=" + $mPrep.error) -Severity 'severe' -Category 'audio'

            $mExpWav = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/music/export') -Headers $app.Headers -ContentType 'application/json' -Body '{"container":"wav","format":"i16"}' -TimeoutSec 30
            $mWavBytes = [byte[]]$mExpWav.Content
            $mExpFlac = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/music/export') -Headers $app.Headers -ContentType 'application/json' -Body '{"container":"flac","bits":16}' -TimeoutSec 30
            $mFlacBytes = [byte[]]$mExpFlac.Content
            $mExpOk = ([Text.Encoding]::ASCII.GetString($mWavBytes[0..3]) -eq 'RIFF') -and ([string]$mExpWav.Headers['Content-Type'] -match 'audio/wav') -and ([string]$mExpWav.Headers['Content-Disposition'] -match 'tempo-layer-.*\.wav') -and ($mWavBytes.Length -gt 20000) -and ([Text.Encoding]::ASCII.GetString($mFlacBytes[0..3]) -eq 'fLaC') -and ([string]$mExpFlac.Headers['Content-Type'] -match 'audio/flac') -and ([string]$mExpFlac.Headers['Content-Disposition'] -match 'tempo-layer-.*\.flac') -and ($mFlacBytes.Length -gt 10000)
            Assert-Qa -Name 'music_tempo_layer_export_wav_flac' -Condition $mExpOk -Detail ("wav=" + $mWavBytes.Length + " flac=" + $mFlacBytes.Length + " ctype=" + $mExpWav.Headers['Content-Type'] + " disp=" + $mExpWav.Headers['Content-Disposition']) -Severity 'severe' -Category 'audio'

            $mStatus = Invoke-QaApi -App $app -Path '/api/music/status'
            $mBadStyle = Invoke-QaApi -App $app -Method POST -Path '/api/music/prepare' -Body @{ style = 'nope' }
            $mBadLayer = Invoke-QaApi -App $app -Method POST -Path '/api/music/prepare' -Body @{ layers = @('bogus') }
            $jsMusicTxt = [string]$js.Content
            $webMusicTxt = Get-Content (Join-Path $repo 'src\web.rs') -Raw -Encoding UTF8
            $mStatusOk = ($mStatus.ok -eq $true) -and ($mStatus.music.mode -eq 'tempo_lock') -and ($null -ne $mStatus.music.layer) -and ($mBadStyle.ok -eq $false) -and ($mBadLayer.ok -eq $false) -and ($mStatus.music.layer.style -eq 'racer') -and ($jsMusicTxt -match 'music-tempo-card') -and ($jsMusicTxt -match 'data-music-analyze') -and ($jsMusicTxt -match 'data-music-prepare') -and ($jsMusicTxt -match '/api/music/analyze') -and ($jsMusicTxt -match '/api/music/prepare') -and ($jsMusicTxt -match '/api/music/export') -and ($webMusicTxt -match '"/api/music/status"') -and ($webMusicTxt -match '"/api/music/analyze"') -and ($webMusicTxt -match '"/api/music/prepare"') -and ($webMusicTxt -match '"/api/music/export"')
            Assert-Qa -Name 'music_tempo_status_guard_and_ui_static' -Condition $mStatusOk -Detail ("status=" + $mStatus.ok + " mode=" + $mStatus.music.mode + " badStyle=" + $mBadStyle.ok + " badLayer=" + $mBadLayer.ok + " ui=" + ($jsMusicTxt -match 'music-tempo-card')) -Severity 'severe' -Category 'audio'
        } catch {
            Assert-Qa -Name 'music_tempo_reader_api_block' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'audio'
        }
        # 0.2.14-beta.1 (Step 2): Studio FX bus + mastering chain (Song Engine).
        try {
            $stRender = Invoke-QaApi -App $app -Method POST -Path '/api/audio/studio/render' -Body @{ style = 'racer'; seed = 7; bars = 4 } -TimeoutSec 60
            $stRep = $stRender.report
            $stMaster = $stRep.master
            $stPost = $stMaster.post
            $stPre = $stMaster.pre
            $stOk = ($stRender.ok -eq $true) -and ([string]$stRep.schema -eq 'dsm.audio.studio.v1') -and ([string]$stRep.style -eq 'racer') -and ([int]$stRep.bars -eq 4) -and ([string]$stRep.fx_preset -eq 'racer-studio') -and ([int]$stRep.loop_frames -gt 10000) -and ([int]$stRep.fx_tail_frames -gt 0) -and ($stRep.fx.reverb.enabled -eq $true) -and ($stRep.fx.delay.enabled -eq $true) -and ([math]::Abs([double]$stMaster.target_lufs - (-14.0)) -lt 0.01) -and ([double]$stMaster.drive_gain -gt 0.0) -and ([math]::Abs([double]$stPost.integrated_lufs - (-14.0)) -le 3.0) -and ($null -ne $stPre.integrated_lufs) -and ([double]$stPost.true_peak_4x -le 0.96) -and ([double]$stPost.sample_peak -le 0.950001) -and ([double]$stRep.audio.peak -le 0.950001) -and ([int]$stRep.audio.rate -eq 48000)
            Assert-Qa -Name 'studio_fx_master_render_api' -Condition $stOk -Detail ("ok=" + $stRender.ok + " preset=" + $stRep.fx_preset + " frames=" + $stRep.loop_frames + " tail=" + $stRep.fx_tail_frames + " pre=" + $stPre.integrated_lufs + " post=" + $stPost.integrated_lufs + " tp=" + $stPost.true_peak_4x + " peak=" + $stPost.sample_peak + " err=" + $stRender.error) -Severity 'severe' -Category 'audio'

            $stExpWav = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/studio/export') -Headers $app.Headers -ContentType 'application/json' -Body '{"container":"wav","format":"i16"}' -TimeoutSec 60
            $stWavBytes = [byte[]]$stExpWav.Content
            $stExpFlac = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/studio/export') -Headers $app.Headers -ContentType 'application/json' -Body '{"container":"flac","bits":16}' -TimeoutSec 60
            $stFlacBytes = [byte[]]$stExpFlac.Content
            $stStatus = Invoke-QaApi -App $app -Path '/api/audio/studio/status'
            $stExpOk = ([Text.Encoding]::ASCII.GetString($stWavBytes[0..3]) -eq 'RIFF') -and ([string]$stExpWav.Headers['Content-Type'] -match 'audio/wav') -and ([string]$stExpWav.Headers['Content-Disposition'] -match 'studio-racer\.wav') -and ($stWavBytes.Length -gt 20000) -and ([Text.Encoding]::ASCII.GetString($stFlacBytes[0..3]) -eq 'fLaC') -and ([string]$stExpFlac.Headers['Content-Type'] -match 'audio/flac') -and ([string]$stExpFlac.Headers['Content-Disposition'] -match 'studio-racer\.flac') -and ($stFlacBytes.Length -gt 10000) -and ($stStatus.ok -eq $true) -and ($stStatus.studio.prepared -eq $true) -and ([string]$stStatus.studio.report.style -eq 'racer')
            Assert-Qa -Name 'studio_fx_master_export_and_status_api' -Condition $stExpOk -Detail ("wav=" + $stWavBytes.Length + " flac=" + $stFlacBytes.Length + " prepared=" + $stStatus.studio.prepared + " disp=" + $stExpWav.Headers['Content-Disposition']) -Severity 'severe' -Category 'audio'

            $stOcean = Invoke-QaApi -App $app -Method POST -Path '/api/audio/studio/render' -Body @{ style = 'ocean'; seed = 9; bars = 4 } -TimeoutSec 60
            $stBad = Invoke-QaApi -App $app -Method POST -Path '/api/audio/studio/render' -Body @{ style = 'nope' }
            $stStatus2 = Invoke-QaApi -App $app -Path '/api/audio/studio/status'
            $jsStudioTxt = [string]$js.Content
            $webStudioTxt = Get-Content (Join-Path $repo 'src\web.rs') -Raw -Encoding UTF8
            $stGuardOk = ($stOcean.ok -eq $true) -and ([string]$stOcean.report.fx_preset -eq 'ocean-studio') -and ([math]::Abs([double]$stOcean.report.master.target_lufs - (-17.0)) -lt 0.01) -and ($stBad.ok -eq $false) -and ([string]$stStatus2.studio.last_error -match 'Неизвестный стиль') -and ([string]$stStatus2.studio.report.style -eq 'ocean') -and ($jsStudioTxt -match 'studio-fx-card') -and ($jsStudioTxt -match 'data-studio-render') -and ($jsStudioTxt -match 'data-studio-export') -and ($jsStudioTxt -match '/api/audio/studio/render') -and ($jsStudioTxt -match '/api/audio/studio/export') -and ($webStudioTxt -match '"/api/audio/studio/status"') -and ($webStudioTxt -match '"/api/audio/studio/render"') -and ($webStudioTxt -match '"/api/audio/studio/export"')
            Assert-Qa -Name 'studio_fx_master_ocean_guard_and_ui_static' -Condition $stGuardOk -Detail ("ocean=" + $stOcean.ok + " preset=" + $stOcean.report.fx_preset + " bad=" + $stBad.ok + " kept=" + $stStatus2.studio.report.style + " ui=" + ($jsStudioTxt -match 'studio-fx-card')) -Severity 'severe' -Category 'audio'
        } catch {
            Assert-Qa -Name 'studio_fx_master_api_block' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'audio'
        }
        # 0.2.14-beta.2 (Step 3): spatial ambient + adaptive waiting music.
        try {
            $genAmb = Invoke-QaApi -App $app -Method POST -Path '/api/audio/ambient/render' -Body @{ seed = 42; mode = 'lydian'; duration_seconds = 8; density = 0.45; motion = 0.4; brightness = 0.5; lufs_target = -20 } -TimeoutSec 60
            $ambRep = $genAmb.report
            $genAmbWav = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/ambient/export') -Headers $app.Headers -ContentType 'application/json' -Body '{"container":"wav","format":"i16"}' -TimeoutSec 60
            $ambWavBytes = [byte[]]$genAmbWav.Content
            $genAmbFlac = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/ambient/export') -Headers $app.Headers -ContentType 'application/json' -Body '{"container":"flac","bits":16}' -TimeoutSec 60
            $ambFlacBytes = [byte[]]$genAmbFlac.Content
            $genAmbStatus = Invoke-QaApi -App $app -Path '/api/audio/ambient/status'
            $ambOk = ($genAmb.ok -eq $true) -and ([string]$ambRep.schema -eq 'dsm.audio.ambient.v1') -and ([string]$ambRep.mode -eq 'lydian') -and ([int]$ambRep.frames -eq 384000) -and ([int]$ambRep.layers -eq 5) -and ([int]$ambRep.events -ge 1) -and ([double]$ambRep.true_peak_4x -le 0.96) -and ([double]$ambRep.audio.peak -le 0.950001) -and ([math]::Abs([double]$ambRep.integrated_lufs - (-20.0)) -le 3.0) -and ([Text.Encoding]::ASCII.GetString($ambWavBytes[0..3]) -eq 'RIFF') -and ([string]$genAmbWav.Headers['Content-Type'] -match 'audio/wav') -and ([string]$genAmbWav.Headers['Content-Disposition'] -match 'ambient-spatial\.wav') -and ($ambWavBytes.Length -gt 10000) -and ([Text.Encoding]::ASCII.GetString($ambFlacBytes[0..3]) -eq 'fLaC') -and ([string]$genAmbFlac.Headers['Content-Type'] -match 'audio/flac') -and ($genAmbStatus.ok -eq $true) -and ($genAmbStatus.ambient.prepared -eq $true) -and ([string]$genAmbStatus.ambient.report.mode -eq 'lydian')
            Assert-Qa -Name 'generative_ambient_render_export_api' -Condition $ambOk -Detail ("ok=" + $genAmb.ok + " mode=" + $ambRep.mode + " frames=" + $ambRep.frames + " events=" + $ambRep.events + " lufs=" + $ambRep.integrated_lufs + " tp=" + $ambRep.true_peak_4x + " wav=" + $ambWavBytes.Length + " flac=" + $ambFlacBytes.Length) -Severity 'severe' -Category 'audio'

            $genWait = Invoke-QaApi -App $app -Method POST -Path '/api/audio/waiting/render' -Body @{ seed = 7; expected_seconds = 6; open_ended = $false; max_seconds = 30; urgency = 0.35; lufs_target = -21 } -TimeoutSec 60
            $waitRep = $genWait.report
            $waitPhases = @($waitRep.phases)
            $waitFiniteOk = ($genWait.ok -eq $true) -and ([string]$waitRep.schema -eq 'dsm.audio.waiting.v1') -and ($waitRep.loopable -eq $false) -and ([int]$waitRep.frames -eq 288000) -and ([int]$waitRep.phase_count -eq 2) -and ($waitPhases.Count -eq 2) -and ([double]$waitPhases[1].entropy -le [double]$waitPhases[0].entropy + 0.000001) -and ([double]$waitRep.bpm -ge 60.0) -and ([double]$waitRep.bpm -le 72.0) -and ([double]$waitRep.true_peak_4x -le 0.96) -and ([double]$waitRep.audio.peak -le 0.950001) -and ([math]::Abs([double]$waitRep.integrated_lufs - (-21.0)) -le 3.0)
            $genWaitWav = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/waiting/export') -Headers $app.Headers -ContentType 'application/json' -Body '{"container":"wav","format":"i16"}' -TimeoutSec 60
            $waitWavBytes = [byte[]]$genWaitWav.Content
            $genOpen = Invoke-QaApi -App $app -Method POST -Path '/api/audio/waiting/render' -Body @{ seed = 8; open_ended = $true; max_seconds = 30; urgency = 0.3; lufs_target = -21 } -TimeoutSec 60
            $openRep = $genOpen.report
            $openPhases = @($openRep.phases)
            $openOk = ($genOpen.ok -eq $true) -and ($openRep.loopable -eq $true) -and ([int]$openRep.frames -eq 1440000) -and ([int]$openRep.phase_count -eq 4) -and ($openPhases.Count -eq 4) -and ([double]$openPhases[1].entropy -le [double]$openPhases[0].entropy + 0.000001) -and ([double]$openPhases[2].entropy -le [double]$openPhases[1].entropy + 0.000001) -and ([double]$openPhases[3].entropy -le [double]$openPhases[2].entropy + 0.000001) -and ([double]$openRep.true_peak_4x -le 0.96) -and ([double]$openRep.audio.peak -le 0.950001)
            $genWaitStatus = Invoke-QaApi -App $app -Path '/api/audio/waiting/status'
            $waitOk = $waitFiniteOk -and $openOk -and ([Text.Encoding]::ASCII.GetString($waitWavBytes[0..3]) -eq 'RIFF') -and ([string]$genWaitWav.Headers['Content-Disposition'] -match 'waiting\.wav') -and ($waitWavBytes.Length -gt 10000) -and ($genWaitStatus.ok -eq $true) -and ($genWaitStatus.waiting.prepared -eq $true) -and ($genWaitStatus.waiting.report.loopable -eq $true)
            Assert-Qa -Name 'generative_waiting_render_export_api' -Condition $waitOk -Detail ("finite=" + $waitFiniteOk + " finitePhases=" + $waitPhases.Count + " bpm=" + $waitRep.bpm + " open=" + $openOk + " openFrames=" + $openRep.frames + " loopable=" + $openRep.loopable + " wav=" + $waitWavBytes.Length) -Severity 'severe' -Category 'audio'

            $genAmbBad = Invoke-QaApi -App $app -Method POST -Path '/api/audio/ambient/render' -Body @{ mode = 'bogus' }
            $genWaitBad = Invoke-QaApi -App $app -Method POST -Path '/api/audio/waiting/render' -Body @{ expected_seconds = 60; max_seconds = 30 }
            $genAmbStatus2 = Invoke-QaApi -App $app -Path '/api/audio/ambient/status'
            $jsGenTxt = [string]$js.Content
            $webGenTxt = Get-Content (Join-Path $repo 'src\web.rs') -Raw -Encoding UTF8
            $genGuardOk = ($genAmbBad.ok -eq $false) -and ($genWaitBad.ok -eq $false) -and ([string]$genAmbStatus2.ambient.last_error -match 'лад') -and ([string]$genAmbStatus2.ambient.report.mode -eq 'lydian') -and ($jsGenTxt -match 'generative-card') -and ($jsGenTxt -match 'data-ambient-render') -and ($jsGenTxt -match 'data-waiting-render') -and ($jsGenTxt -match 'data-ambient-export') -and ($jsGenTxt -match 'data-waiting-export') -and ($jsGenTxt -match '/api/audio/ambient/render') -and ($jsGenTxt -match '/api/audio/waiting/render') -and ($webGenTxt -match '"/api/audio/ambient/status"') -and ($webGenTxt -match '"/api/audio/ambient/render"') -and ($webGenTxt -match '"/api/audio/ambient/export"') -and ($webGenTxt -match '"/api/audio/waiting/status"') -and ($webGenTxt -match '"/api/audio/waiting/render"') -and ($webGenTxt -match '"/api/audio/waiting/export"')
            Assert-Qa -Name 'generative_guards_and_ui_static' -Condition $genGuardOk -Detail ("ambBad=" + $genAmbBad.ok + " waitBad=" + $genWaitBad.ok + " kept=" + $genAmbStatus2.ambient.report.mode + " ui=" + ($jsGenTxt -match 'generative-card')) -Severity 'severe' -Category 'audio'
        } catch {
            Assert-Qa -Name 'generative_ambient_waiting_api_block' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'audio'
        }
        # 0.2.14-beta.3 (Step 4): ITU-R BS.775 5.1 surround upmix, 6-ch WAV, downmix, WASAPI shared status.
        try {
            $sr = Invoke-QaApi -App $app -Method POST -Path '/api/audio/surround/render' -Body @{ source = 'ambient'; mode = 'lydian'; duration_seconds = 8; seed = 42; bass_management = $true } -TimeoutSec 120
            $surRep = $sr.report
            $surM = $surRep.metrics
            $surWavResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/surround/export') -Headers $app.Headers -ContentType 'application/json' -Body '{"format":"f32"}' -TimeoutSec 120
            $surWavBytes = [byte[]]$surWavResp.Content
            $surStatus = Invoke-QaApi -App $app -Path '/api/audio/surround/status'
            $surOk = ($sr.ok -eq $true) -and ([string]$surRep.schema -eq 'dsm.audio.surround.v1') -and ([string]$surRep.source -eq 'ambient') -and ([int]$surRep.channels -eq 6) -and ([string]$surRep.layout -eq 'FL,FR,FC,LFE,BL,BR') -and ([int]$surRep.channel_mask -eq 63) -and ([int]$surRep.frames -eq 384000) -and ([double]$surM.sample_peak -le 0.9501) -and ([double]$surM.true_peak_4x -le 0.9501) -and ([double]$surM.lfe_hf_ratio_db -le -20.0) -and (@($surM.channel_peaks).Count -eq 6) -and ($null -ne $surM.integrated_lufs) -and ([double]$surRep.downmix.peak -le 0.9501) -and ([double]$surRep.downmix.true_peak_4x -le 0.9501) -and ($surRep.bass_management.enabled -eq $true) -and ([string]$surRep.bass_management.route -eq 'fronts') -and ([int]$surRep.channels -eq 6)
            $surWavOk = ([Text.Encoding]::ASCII.GetString($surWavBytes[0..3]) -eq 'RIFF') -and ([Text.Encoding]::ASCII.GetString($surWavBytes[8..11]) -eq 'WAVE') -and ([Text.Encoding]::ASCII.GetString($surWavBytes[12..15]) -eq 'fmt ') -and ($surWavBytes[20] -eq 0xFE) -and ($surWavBytes[21] -eq 0xFF) -and ($surWavBytes[22] -eq 6) -and ($surWavBytes[23] -eq 0) -and ($surWavBytes[40] -eq 0x3F) -and ($surWavBytes[41] -eq 0) -and ([Text.Encoding]::ASCII.GetString($surWavBytes[60..63]) -eq 'fact') -and ([Text.Encoding]::ASCII.GetString($surWavBytes[72..75]) -eq 'data') -and ($surWavBytes.Length -eq (80 + 384000 * 6 * 4)) -and ([string]$surWavResp.Headers['Content-Type'] -match 'audio/wav') -and ([string]$surWavResp.Headers['Content-Disposition'] -match 'surround-5\.1-f32\.wav') -and ($surStatus.ok -eq $true) -and ($surStatus.surround.prepared -eq $true) -and ([string]$surStatus.surround.report.source -eq 'ambient') -and ([int]$surStatus.surround.playback.output_channels -eq 6) -and ([string]$surStatus.surround.playback.state -eq 'idle') -and ($null -eq $surStatus.surround.last_error)
            Assert-Qa -Name 'surround_51_render_export_api' -Condition ($surOk -and $surWavOk) -Detail ("ok=" + $sr.ok + " source=" + $surRep.source + " frames=" + $surRep.frames + " tp=" + $surM.true_peak_4x + " lfe=" + $surM.lfe_hf_ratio_db + " lufs=" + $surM.integrated_lufs + " wav=" + $surWavBytes.Length + " status=" + $surStatus.surround.prepared) -Severity 'severe' -Category 'audio'

            $surI24Resp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/surround/export') -Headers $app.Headers -ContentType 'application/json' -Body '{"format":"i24"}' -TimeoutSec 120
            $surI24Bytes = [byte[]]$surI24Resp.Content
            $surI24Ok = ($surI24Bytes[34] -eq 24) -and ($surI24Bytes[35] -eq 0) -and ($surI24Bytes[44] -eq 1) -and ($surI24Bytes[45] -eq 0) -and ($surI24Bytes.Length -eq (80 + 384000 * 6 * 3)) -and ([string]$surI24Resp.Headers['Content-Disposition'] -match 'surround-5\.1-i24\.wav')
            $surDmWavResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/surround/downmix') -Headers $app.Headers -ContentType 'application/json' -Body '{"container":"wav","format":"i16"}' -TimeoutSec 120
            $surDmBytes = [byte[]]$surDmWavResp.Content
            $surDmFlacResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/surround/downmix') -Headers $app.Headers -ContentType 'application/json' -Body '{"container":"flac","bits":16}' -TimeoutSec 120
            $surDmFlacBytes = [byte[]]$surDmFlacResp.Content
            $surDmOk = ([Text.Encoding]::ASCII.GetString($surDmBytes[0..3]) -eq 'RIFF') -and ($surDmBytes[22] -eq 2) -and ($surDmBytes.Length -gt 10000) -and ([string]$surDmWavResp.Headers['Content-Disposition'] -match 'surround-downmix\.wav') -and ([string]$surDmWavResp.Headers['Content-Type'] -match 'audio/wav') -and ([Text.Encoding]::ASCII.GetString($surDmFlacBytes[0..3]) -eq 'fLaC') -and ([string]$surDmFlacResp.Headers['Content-Disposition'] -match 'surround-downmix\.flac')
            $srWait = Invoke-QaApi -App $app -Method POST -Path '/api/audio/surround/render' -Body @{ source = 'waiting'; duration_seconds = 6; seed = 7; urgency = 0.35 } -TimeoutSec 120
            $sw = $srWait.report
            $swOk = ($srWait.ok -eq $true) -and ([string]$sw.source -eq 'waiting') -and ([int]$sw.frames -eq 288000) -and ([double]$sw.metrics.true_peak_4x -le 0.9501) -and ([double]$sw.metrics.lfe_hf_ratio_db -le -20.0) -and ([string]$sw.layout -eq 'FL,FR,FC,LFE,BL,BR')
            Assert-Qa -Name 'surround_51_i24_downmix_waiting_api' -Condition ($surI24Ok -and $surDmOk -and $swOk) -Detail ("i24=" + $surI24Ok + " i24Len=" + $surI24Bytes.Length + " downmix=" + $surDmOk + " wav=" + $surDmBytes.Length + " flac=" + $surDmFlacBytes.Length + " waiting=" + $swOk + " waitFrames=" + $sw.frames) -Severity 'severe' -Category 'audio'

            $srBadSrc = Invoke-QaApi -App $app -Method POST -Path '/api/audio/surround/render' -Body @{ source = 'bogus' }
            $srBadGain = Invoke-QaApi -App $app -Method POST -Path '/api/audio/surround/render' -Body @{ source = 'ambient'; centre_gain_db = 50 } -TimeoutSec 120
            $surStatusKept = Invoke-QaApi -App $app -Path '/api/audio/surround/status'
            $srStop = Invoke-QaApi -App $app -Method POST -Path '/api/audio/surround/stop' -Body @{}
            $jsSurTxt = [string]$js.Content
            $i18nSurTxt = Get-Content (Join-Path $repo 'src\ui\i18n-en.js') -Raw -Encoding UTF8
            $webSurTxt = Get-Content (Join-Path $repo 'src\web.rs') -Raw -Encoding UTF8
            $surGuardOk = ($srBadSrc.ok -eq $false) -and ($srBadGain.ok -eq $false) -and ([string]$surStatusKept.surround.report.source -eq 'waiting') -and ([string]$surStatusKept.surround.last_error -match 'Upmix') -and ($srStop.ok -eq $true) -and ([string]$srStop.playback.state -eq 'idle') -and ([int]$srStop.playback.output_channels -eq 6) -and ($jsSurTxt -match 'surround-card') -and ($jsSurTxt -match 'data-surround-render') -and ($jsSurTxt -match 'data-surround-export') -and ($jsSurTxt -match 'data-surround-export24') -and ($jsSurTxt -match 'data-surround-downmix') -and ($jsSurTxt -match 'data-surround-play') -and ($jsSurTxt -match '/api/audio/surround/render') -and ($jsSurTxt -match '/api/audio/surround/status') -and ($jsSurTxt -match '/api/audio/surround/downmix') -and ($i18nSurTxt -match 'Объёмный звук 5\.1') -and ($i18nSurTxt -match 'Рендер 5\.1') -and ($i18nSurTxt -match 'Скачать стерео-даунмикс') -and ($webSurTxt -match '"/api/audio/surround/status"') -and ($webSurTxt -match '"/api/audio/surround/render"') -and ($webSurTxt -match '"/api/audio/surround/export"') -and ($webSurTxt -match '"/api/audio/surround/downmix"') -and ($webSurTxt -match '"/api/audio/surround/play"') -and ($webSurTxt -match '"/api/audio/surround/pause"') -and ($webSurTxt -match '"/api/audio/surround/resume"') -and ($webSurTxt -match '"/api/audio/surround/stop"')
            Assert-Qa -Name 'surround_51_guards_and_ui_static' -Condition $surGuardOk -Detail ("badSrc=" + $srBadSrc.ok + " badGain=" + $srBadGain.ok + " kept=" + $surStatusKept.surround.report.source + " stop=" + $srStop.playback.state + " ui=" + ($jsSurTxt -match 'surround-card')) -Severity 'severe' -Category 'audio'
        } catch {
            Assert-Qa -Name 'surround_51_api_block' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'audio'
        }
        # 0.2.14-beta.4 (Step 5): MusicDirector, AdaptiveScore, sync/Follow retune, transitions, playback.
        try {
            $mdBoot = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $mdCfgDefaults = ($mdBoot.config.app.music_mode -eq 'off') -and ([int]$mdBoot.config.app.music_volume -eq 80) -and ([math]::Abs([double]$mdBoot.config.app.music_layer_gain - 0.75) -lt 0.001) -and ($mdBoot.config.app.music_follow_tempo -eq $true) -and ($mdBoot.config.app.music_auto_transitions -eq $true) -and ($mdBoot.config.app.music_source -eq 'auto')
            $mdWav = New-QaTempoClickWavBytes -Rate 48000 -DurationMs 6000 -Bpm 120.0
            $mdAnalyzeResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/music/analyze') -Headers $app.Headers -ContentType 'audio/wav' -Body $mdWav -TimeoutSec 30
            $mdAnalyze = ([Text.Encoding]::UTF8.GetString($mdAnalyzeResp.RawContentStream.ToArray())) | ConvertFrom-Json
            $mdReadBpm = [double]$mdAnalyze.music.reading.bpm
            $mdPrepAd = Invoke-QaApi -App $app -Method POST -Path '/api/music/prepare' -Body @{ adaptive = $true; style = 'racer'; state = 'game'; seed = 42 } -TimeoutSec 60
            $mdAd = $mdPrepAd.music.adaptive
            $mdGameRms = [double]$mdAd.audio.rms
            $mdStatus = Invoke-QaApi -App $app -Path '/api/music/status'
            $mdAdOk = ($mdAnalyze.ok -eq $true) -and ([math]::Abs($mdReadBpm - 120.0) -le 0.8) -and ($mdPrepAd.ok -eq $true) -and ($null -ne $mdAd) -and ([string]$mdAd.schema -eq 'dsm.audio.adaptive_score.v1') -and ([string]$mdAd.style -eq 'racer') -and ([string]$mdAd.state -eq 'game') -and ([int]$mdAd.mask -eq 7) -and (@($mdAd.layers).Count -eq 3) -and ([int]$mdAd.masks.menu -eq 1) -and ([int]$mdAd.masks.idle -eq 9) -and ([int]$mdAd.masks.loading -eq 3) -and ([int]$mdAd.masks.notification -eq 15) -and ([math]::Abs([double]$mdAd.tempo_bpm - $mdReadBpm) -le 0.8) -and ([double]$mdAd.audio.peak -le 0.9501) -and ([double]$mdAd.audio.true_peak -le 0.9501) -and ($mdGameRms -gt 0.005) -and ([int]$mdAd.loop_frames -gt 48000) -and ($null -ne $mdStatus.music.director) -and ([string]$mdStatus.music.director.schema -eq 'dsm.audio.music_director.v1') -and ([string]$mdStatus.music.director.current -eq 'silence') -and (@($mdStatus.music.director.priorities).Count -eq 4) -and ([string]$mdStatus.config.music_mode -eq 'off') -and ([int]$mdStatus.config.music_volume -eq 80) -and ([math]::Abs([double]$mdStatus.config.music_layer_gain - 0.75) -lt 0.001) -and ($mdStatus.config.music_follow_tempo -eq $true) -and ($mdStatus.config.music_auto_transitions -eq $true) -and ([string]$mdStatus.config.music_source -eq 'auto') -and ($mdStatus.music.sources.adaptive -eq $true) -and ($mdStatus.music.sources.external -eq $true) -and $mdCfgDefaults
            Assert-Qa -Name 'music_director_adaptive_prepare_state_api' -Condition $mdAdOk -Detail ("readBpm=" + $mdReadBpm + " prep=" + $mdPrepAd.ok + " style=" + $mdAd.style + " state=" + $mdAd.state + " mask=" + $mdAd.mask + " rms=" + $mdGameRms + " peak=" + $mdAd.audio.peak + " cfg=" + $mdCfgDefaults + " director=" + $mdStatus.music.director.current + " err=" + $mdPrepAd.error) -Severity 'severe' -Category 'audio'

            $mdMenu = Invoke-QaApi -App $app -Method POST -Path '/api/music/state' -Body @{ state = 'menu' } -TimeoutSec 30
            $mdMenuRms = [double]$mdMenu.music.adaptive.audio.rms
            $mdIdle = Invoke-QaApi -App $app -Method POST -Path '/api/music/state' -Body @{ state = 'idle' } -TimeoutSec 30
            $mdBadState = Invoke-QaApi -App $app -Method POST -Path '/api/music/state' -Body @{ state = 'bogus' } -TimeoutSec 30
            $mdStateOk = ($mdMenu.ok -eq $true) -and ([string]$mdMenu.music.adaptive.state -eq 'menu') -and ([int]$mdMenu.music.adaptive.mask -eq 1) -and (@($mdMenu.music.adaptive.layers).Count -eq 1) -and ($mdMenuRms -gt 0.001) -and ($mdMenuRms -lt $mdGameRms) -and ($mdIdle.ok -eq $true) -and ([string]$mdIdle.music.adaptive.state -eq 'idle') -and ([int]$mdIdle.music.adaptive.mask -eq 9) -and ($mdBadState.ok -eq $false) -and ([string]$mdIdle.music.adaptive.state -eq 'idle')
            Assert-Qa -Name 'music_director_adaptive_state_switch_api' -Condition $mdStateOk -Detail ("menu=" + $mdMenu.ok + " menuRms=" + $mdMenuRms + " gameRms=" + $mdGameRms + " idleMask=" + $mdIdle.music.adaptive.mask + " bad=" + $mdBadState.ok) -Severity 'severe' -Category 'audio'
        } catch {
            Assert-Qa -Name 'music_director_adaptive_api_block' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'audio'
        }
        try {
            $mdPrepLayer = Invoke-QaApi -App $app -Method POST -Path '/api/music/prepare' -Body @{ style = 'racer'; layers = @('accompaniment'); beats = 16; seed = 7 } -TimeoutSec 60
            $mdLayerBpm = [double]$mdPrepLayer.music.layer.grid.tempo_bpm
            $mdSync = Invoke-QaApi -App $app -Method POST -Path '/api/music/sync' -Body @{ lock = 'follow'; octave = 'half'; quantize = 'bar'; auto_transitions = $false } -TimeoutSec 60
            $mdSyncBpm = [double]$mdSync.music.layer.grid.tempo_bpm
            $mdBadSync = Invoke-QaApi -App $app -Method POST -Path '/api/music/sync' -Body @{ lock = 'bogus' }
            $mdTr = Invoke-QaApi -App $app -Method POST -Path '/api/music/transition' -Body @{ kind = 'riser'; beats = 4; quantize = 'bar'; target = 'lead'; gain = 0.5 } -TimeoutSec 60
            $mdT = $mdTr.transition
            $mdExpFrames = [math]::Round(4.0 * 60.0 / [double]$mdT.tempo_bpm * 48000.0)
            $mdBadTr = Invoke-QaApi -App $app -Method POST -Path '/api/music/transition' -Body @{ kind = 'bogus' }
            $mdBadBeats = Invoke-QaApi -App $app -Method POST -Path '/api/music/transition' -Body @{ kind = 'riser'; beats = 0 }
            $mdStatus2 = Invoke-QaApi -App $app -Path '/api/music/status'
            $mdSyncOk = ($mdPrepLayer.ok -eq $true) -and ($mdSync.ok -eq $true) -and ([string]$mdSync.music.sync.octave -eq 'half') -and ($mdSync.music.sync.last_retuned -eq $true) -and ([math]::Abs($mdSyncBpm * 2.0 - $mdLayerBpm) -le 0.05) -and ([string]$mdSync.music.layer.sync.octave -eq 'half') -and ($mdSync.music.director.auto_transitions -eq $false) -and ($mdBadSync.ok -eq $false) -and ([math]::Abs([double]$mdStatus2.music.layer.grid.tempo_bpm - $mdSyncBpm) -le 0.001) -and ($mdTr.ok -eq $true) -and ([string]$mdT.schema -eq 'dsm.music.transition.v1') -and ([string]$mdT.kind -eq 'riser') -and ([int]$mdT.beats -eq 4) -and ([string]$mdT.quantize -eq 'bar') -and ([string]$mdT.target -eq 'lead') -and ([double]$mdT.scheduled_beats -ge 0.0) -and ([double]$mdT.scheduled_beats -le 4.0) -and ([math]::Abs([double]$mdT.scheduled_ms - ([double]$mdT.scheduled_beats * 60000.0 / [double]$mdT.tempo_bpm)) -le 2.0) -and ([math]::Abs([double]$mdT.scheduled_seconds - ([double]$mdT.scheduled_ms / 1000.0)) -le 0.002) -and ([math]::Abs([double]$mdT.tempo_bpm - $mdSyncBpm) -le 0.001) -and ([int]$mdT.stem_frames -eq $mdExpFrames) -and ([double]$mdT.stem_peak -le 0.9501) -and ([double]$mdT.stem_true_peak -le 0.9501) -and ([double]$mdT.stem_rms -gt 0.001) -and ($null -ne $mdT.stem_lufs) -and ($mdBadTr.ok -eq $false) -and ($mdBadBeats.ok -eq $false) -and ([string]$mdStatus2.music.transition.kind -eq 'riser')
            Assert-Qa -Name 'music_director_sync_retune_transition_api' -Condition $mdSyncOk -Detail ("layerBpm=" + $mdLayerBpm + " syncBpm=" + $mdSyncBpm + " retuned=" + $mdSync.music.sync.last_retuned + " tr=" + $mdTr.ok + " kind=" + $mdT.kind + " sched=" + $mdT.scheduled_beats + " frames=" + $mdT.stem_frames + "/" + $mdExpFrames + " peak=" + $mdT.stem_peak + " badSync=" + $mdBadSync.ok + " badTr=" + $mdBadTr.ok) -Severity 'severe' -Category 'audio'

            $mdPlay = Invoke-QaApi -App $app -Method POST -Path '/api/music/play' -Body @{ target = 'layer'; volume = 0.6; layer_gain = 0.5 } -TimeoutSec 30
            if ($mdPlay.ok -eq $true) {
                Start-Sleep -Milliseconds 380
                $mdPlaying = Invoke-QaApi -App $app -Path '/api/music/status'
                $mdPause = Invoke-QaApi -App $app -Method POST -Path '/api/music/pause' -Body @{} -TimeoutSec 20
                Start-Sleep -Milliseconds 260
                $mdPaused = Invoke-QaApi -App $app -Path '/api/music/status'
                $mdResume = Invoke-QaApi -App $app -Method POST -Path '/api/music/resume' -Body @{} -TimeoutSec 20
                Start-Sleep -Milliseconds 260
                $mdResumed = Invoke-QaApi -App $app -Path '/api/music/status'
                $mdStop = Invoke-QaApi -App $app -Method POST -Path '/api/music/stop' -Body @{} -TimeoutSec 20
                $mdPlayMode = 'device'
                $mdPlayOk = ($mdPlaying.music.playback.active -eq $true) -and ([string]$mdPlaying.music.playback.state -eq 'playing') -and ([string]$mdPlaying.music.playback.target -eq 'layer') -and ([double]$mdPlaying.music.playback.loop_seconds -gt 0.0) -and ([double]$mdPlaying.music.playback.position_seconds -ge 0.0) -and ([string]$mdPlaying.music.director.current -eq 'external-track') -and ($mdPlaying.music.director.claims.external_track -eq $true) -and ($mdPause.ok -eq $true) -and ([string]$mdPaused.music.playback.state -eq 'paused') -and ($mdResume.ok -eq $true) -and ([string]$mdResumed.music.playback.state -eq 'playing') -and ($mdStop.ok -eq $true) -and ([string]$mdStop.music.playback.state -eq 'idle') -and ([string]$mdStop.music.director.current -eq 'silence') -and ($mdStop.music.director.claims.external_track -eq $false)
                $mdPlayDetail = ("mode=device pos=" + $mdPlaying.music.playback.position_seconds + " loop=" + $mdPlaying.music.playback.loop_seconds + " paused=" + $mdPaused.music.playback.state + " resumed=" + $mdResumed.music.playback.state + " stop=" + $mdStop.music.playback.state + "/" + $mdStop.music.director.current)
            } else {
                $mdPlayMode = 'no-device'
                $mdAfterFail = Invoke-QaApi -App $app -Path '/api/music/status'
                $mdStop = Invoke-QaApi -App $app -Method POST -Path '/api/music/stop' -Body @{} -TimeoutSec 20
                $mdPlayOk = (-not [string]::IsNullOrWhiteSpace([string]$mdPlay.error)) -and ($mdAfterFail.music.playback.state -eq 'idle') -and ([string]$mdAfterFail.music.director.current -eq 'silence') -and ($mdStop.music.playback.state -eq 'idle')
                $mdPlayDetail = ("mode=no-device err=" + $mdPlay.error)
            }
            $jsMdTxt = [string]$js.Content
            $i18nMdTxt = Get-Content (Join-Path $repo 'src\ui\i18n-en.js') -Raw -Encoding UTF8
            $webMdTxt = Get-Content (Join-Path $repo 'src\web.rs') -Raw -Encoding UTF8
            $mdStaticOk = ($jsMdTxt -match 'music-director-card') -and ($jsMdTxt -match 'sys-music-card') -and ($jsMdTxt -match 'data-md-prepare-adaptive') -and ($jsMdTxt -match 'data-md-state-apply') -and ($jsMdTxt -match 'data-md-play') -and ($jsMdTxt -match 'data-md-sync') -and ($jsMdTxt -match 'data-md-transition-go') -and ($jsMdTxt -match '/api/music/play') -and ($jsMdTxt -match '/api/music/sync') -and ($jsMdTxt -match '/api/music/transition') -and ($jsMdTxt -match '/api/music/state') -and ($jsMdTxt -match 'data-app-select="music_mode"') -and ($jsMdTxt -match 'music_follow_tempo') -and ($jsMdTxt -match 'music_auto_transitions') -and ($i18nMdTxt -match 'Адаптивная музыка и переходы') -and ($i18nMdTxt -match 'Музыка и MusicDirector') -and ($i18nMdTxt -match 'Применить sync') -and ($i18nMdTxt -match 'Сменить состояние') -and ($webMdTxt -match '"/api/music/play"') -and ($webMdTxt -match '"/api/music/pause"') -and ($webMdTxt -match '"/api/music/resume"') -and ($webMdTxt -match '"/api/music/stop"') -and ($webMdTxt -match '"/api/music/sync"') -and ($webMdTxt -match '"/api/music/transition"') -and ($webMdTxt -match '"/api/music/state"')
            Assert-Qa -Name 'music_director_playback_and_ui_static' -Condition ($mdPlayOk -and $mdStaticOk) -Detail ("play=" + $mdPlay.ok + " " + $mdPlayDetail + " static=" + $mdStaticOk) -Severity 'severe' -Category 'audio'
        } catch {
            Assert-Qa -Name 'music_director_sync_playback_api_block' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'audio'
        }
        # 0.2.15-beta.1 (Step 6): Skin API v2 — dry-run validate, v1->v2 migration,
        # tokens/motion/shell/audio hooks, strict negative security cases.
        try {
            $sk2Tmp = Join-Path $env:TEMP ('dsm-skin-v2-qa-' + [Guid]::NewGuid().ToString('N').Substring(0, 8))
            New-Item -ItemType Directory -Force -Path $sk2Tmp | Out-Null
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            $mkZip = {
                param($zipPath, $entries)
                $zip = [IO.Compression.ZipFile]::Open($zipPath, 'Create')
                foreach ($name in $entries.Keys) {
                    $entry = $zip.CreateEntry($name)
                    $sw = New-Object IO.StreamWriter($entry.Open(), (New-Object Text.UTF8Encoding($false)))
                    $sw.Write([string]$entries[$name]); $sw.Close()
                }
                $zip.Dispose()
            }
            $sk2Svg = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><defs><linearGradient id="g"><stop offset="0" stop-color="#fff"/></linearGradient></defs><rect width="32" height="32" rx="6" fill="url(#g)"/></svg>'
            $sk2Json = '{"schema_version":2,"id":"qa-v2","name":"QA V2 Skin","version":"2.0.0","author":"QA","license":"MIT","min_app_version":"0.2.14","palette":{"bg":"#101020","bg2":"#202040","surface":"#181830","accent":"#FF7EB6","accent2":"#5CE1E6","text":"#FFFFFF","muted":"#CCCCCC","glow":"#FFAA88"},"tokens":{"radius":{"card":22,"control":14,"tile":20},"density":"comfortable","glass":{"blur":16,"alpha":0.62,"saturate":1.15},"shadow":"soft","accent_ink":"#0B0E14","focus":{"style":"ring-glow","width":2,"offset":2},"cursor":{"fx":"spotlight","radius":120,"opacity":0.22}},"motion":{"pack":"fluid","speed":1.0,"easing":"standard","screen_in":"zoom-soft","tile_focus":"lift-glow","press":"ripple"},"shell":{"home":{"layout":"tiles","hero":"gamepad"},"boot":{"preset":"wave-bloom","duration_ms":2200,"logo_asset":"mark.svg","sound":"splash"},"splash":{"preset":"ring-pulse","duration_ms":1400,"sound":"power-on"},"suspend":{"preset":"dim","duration_ms":800,"sound":"suspend-down"},"resume":{"preset":"brighten","duration_ms":900,"sound":"resume-up"}},"layers":[{"id":"waves","kind":"waves","depth":0.4,"opacity":0.9,"speed":0.8,"params":{"bands":5,"amplitude":0.32}},{"id":"bells","kind":"particles","depth":0.6,"opacity":0.7,"speed":0.4,"params":{"variant":"stars","count":18}},{"id":"mark","kind":"image","asset":"mark.svg","params":{"anchor":"center","scale":1.2,"fit":"contain","motion":"breathe"}}],"reactions":[{"trigger":"tile-open","effect":"tile-bounce","target":"@tiles","strength":0.8,"duration_ms":420,"cooldown_ms":80},{"trigger":"dpad-up","effect":"focus-beacon","target":"@active-tile","strength":0.7,"duration_ms":300,"cooldown_ms":50},{"trigger":"suspend","effect":"zoom-pulse","target":"@shell","strength":0.6,"duration_ms":500,"cooldown_ms":0}],"audio":{"enabled":true,"ambient":"song-ocean","ui_pack":"glass","spatial_mode":"pan_filter","hooks":{"confirm":"confirm","back":"back","toggle":"toggle"}}}'
            $sk2ZipPath = Join-Path $sk2Tmp 'qa-v2.zip'
            & $mkZip $sk2ZipPath @{ 'skin.json' = $sk2Json; 'mark.svg' = $sk2Svg }
            $sk2ZipBytes = [IO.File]::ReadAllBytes($sk2ZipPath)
            $sk2ValJsonResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/skins/validate') -Headers $app.Headers -ContentType 'application/json' -Body ([Text.Encoding]::UTF8.GetBytes($sk2Json)) -TimeoutSec 30
            $sk2ValJson = ([string]$sk2ValJsonResp.Content) | ConvertFrom-Json
            $sk2CatBefore = Invoke-QaApi -App $app -Path '/api/skins'
            $sk2ValZipResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/skins/validate') -Headers $app.Headers -ContentType 'application/zip' -Body $sk2ZipBytes -TimeoutSec 30
            $sk2ValZip = ([string]$sk2ValZipResp.Content) | ConvertFrom-Json
            $sk2CatDry = Invoke-QaApi -App $app -Path '/api/skins'
            $sk2ImpResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/skins/import') -Headers $app.Headers -ContentType 'application/zip' -Body $sk2ZipBytes -TimeoutSec 30
            $sk2Imp = ([string]$sk2ImpResp.Content) | ConvertFrom-Json
            $sk2Act = Invoke-QaApi -App $app -Method POST -Path '/api/skins/activate' -Body @{ id = 'qa-v2' } -TimeoutSec 20
            $sk2Active = Invoke-QaApi -App $app -Path '/api/skins/active' -TimeoutSec 20
            $sk2Aud = Invoke-QaApi -App $app -Method POST -Path '/api/skins/audio' -Body @{ kind = 'confirm'; pan = 0.1 } -TimeoutSec 30
            $sk2AudAmb = Invoke-QaApi -App $app -Method POST -Path '/api/skins/audio' -Body @{ kind = 'ambient'; pan = 0.0 } -TimeoutSec 60
            $sk2AudStop = Invoke-QaApi -App $app -Method POST -Path '/api/skins/audio' -Body @{ kind = 'ambient-stop'; pan = 0.0 } -TimeoutSec 20
            $sk2Builtin = @($sk2CatBefore.skins | Where-Object { $_.id -eq 'vice-pastel' }) | Select-Object -First 1
            $sk2Item = @($sk2Imp.catalog.skins | Where-Object { $_.id -eq 'qa-v2' }) | Select-Object -First 1
            $sk2Ok = ($sk2ValJson.ok -eq $true) -and ($sk2ValJson.valid -eq $true) -and ($sk2ValJson.dry_run -eq $true) -and ([int]$sk2ValJson.source_schema -eq 2) -and ($sk2ValJson.package -eq $false) -and ($sk2ValJson.assets_checked -eq $false) -and ([string]$sk2ValJson.manifest.id -eq 'qa-v2') -and ([int]$sk2ValJson.manifest.tokens.glass.blur -eq 16) -and ([string]$sk2ValJson.manifest.motion.pack -eq 'fluid') -and ([string]$sk2ValJson.manifest.shell.home.layout -eq 'tiles') -and ([string]$sk2ValJson.manifest.audio.ui_pack -eq 'glass') -and ([string]$sk2ValJson.manifest.audio.spatial_mode -eq 'pan_filter') -and ([string]$sk2ValJson.manifest.audio.hooks.confirm -eq 'confirm') -and ([string]$sk2ValJson.manifest.audio.ambient -eq 'song-ocean') -and (@($sk2ValJson.assets) -contains 'mark.svg')
            $sk2ZipOk = ($sk2ValZip.ok -eq $true) -and ([int]$sk2ValZip.source_schema -eq 2) -and ($sk2ValZip.package -eq $true) -and ($sk2ValZip.assets_checked -eq $true) -and (@($sk2ValZip.assets) -contains 'mark.svg') -and (@($sk2CatBefore.skins | Where-Object { $_.id -eq 'qa-v2' }).Count -eq 0) -and (@($sk2CatDry.skins | Where-Object { $_.id -eq 'qa-v2' }).Count -eq 0) -and ([int]$sk2CatBefore.skin_api_version -eq 2) -and ($null -ne $sk2Builtin) -and ([int]$sk2Builtin.source_schema -eq 1) -and ([int]$sk2Builtin.manifest.schema_version -eq 2) -and ([int]@($sk2Builtin.manifest.layers).Count -eq 11)
            $sk2ImpOk = ($sk2Imp.ok -eq $true) -and ([string]$sk2Imp.installed.id -eq 'qa-v2') -and ([int]$sk2Imp.installed.source_schema -eq 2) -and ($null -ne $sk2Item) -and ([int]$sk2Item.source_schema -eq 2) -and ([string]$sk2Item.manifest.motion.pack -eq 'fluid') -and ($sk2Act.ok -eq $true) -and ($sk2Active.ok -eq $true) -and ([string]$sk2Active.id -eq 'qa-v2') -and ([int]$sk2Active.source_schema -eq 2) -and ([string]$sk2Active.manifest.motion.pack -eq 'fluid') -and ([int]$sk2Active.manifest.tokens.radius.card -eq 22) -and ([string]$sk2Active.manifest.shell.boot.logo_asset -eq 'mark.svg') -and ($sk2Aud.ok -eq $true) -and ([string]$sk2Aud.audio.kind -eq 'confirm') -and ([string]$sk2Aud.audio.state -eq 'rendered') -and ([double]$sk2Aud.audio.peak -gt 0.01) -and ($sk2AudAmb.ok -eq $true) -and ([string]$sk2AudAmb.audio.style -eq 'song-ocean') -and ([string]$sk2AudAmb.audio.state -eq 'rendered') -and ([double]$sk2AudAmb.audio.duration_seconds -gt 19.0) -and ($sk2AudStop.ok -eq $true) -and ([string]$sk2AudStop.audio.state -eq 'stopped')
            Assert-Qa -Name 'skins_v2_validate_migration_import_and_audio_api' -Condition ($sk2Ok -and $sk2ZipOk -and $sk2ImpOk) -Detail ("json=" + $sk2Ok + " zip=" + $sk2ZipOk + " import=" + $sk2ImpOk + " src=" + $sk2ValJson.source_schema + " imp=" + $sk2Imp.ok + " active=" + $sk2Active.id + " audio=" + $sk2Aud.ok + "/" + $sk2Aud.audio.state + " amb=" + $sk2AudAmb.ok + "/" + $sk2AudAmb.audio.style + "/" + $sk2AudAmb.audio.duration_seconds + " err=" + $sk2ValJson.error + $sk2Imp.error) -Severity 'severe' -Category 'security'
            $sk2Del = Invoke-QaApi -App $app -Method POST -Path '/api/skins/delete' -Body @{ id = 'qa-v2' } -TimeoutSec 20
            [void](Invoke-QaApi -App $app -Method POST -Path '/api/skins/activate' -Body @{ id = 'default' } -TimeoutSec 20)

            # Negative schema/security cases must all fail closed and leave no files behind.
            $tryVal = {
                param($text)
                try {
                    $r = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/skins/validate') -Headers $app.Headers -ContentType 'application/json' -Body ([Text.Encoding]::UTF8.GetBytes([string]$text)) -TimeoutSec 20
                    return (([string]$r.Content) | ConvertFrom-Json)
                } catch { return [pscustomobject]@{ ok = $false; error = 'http' } }
            }
            $vBadUnknown = & $tryVal ($sk2Json.Replace('"schema_version":2,', '"schema_version":2,"script":"alert(1)",'))
            $vBadToken = & $tryVal ($sk2Json.Replace('"blur":16', '"blur":40'))
            $vBadMotion = & $tryVal ($sk2Json.Replace('"pack":"fluid"', '"pack":"fast"'))
            $vBadHook = & $tryVal ($sk2Json.Replace('"confirm":"confirm"', '"confirm":"boom"'))
            $vBadVersion = & $tryVal ($sk2Json.Replace('"min_app_version":"0.2.14"', '"min_app_version":"9.9.9"'))
            $vBadLayer = & $tryVal ($sk2Json.Replace('"kind":"waves"', '"kind":"shader"'))
            $vBadTarget = & $tryVal ($sk2Json.Replace('"target":"@tiles"', '"target":"body > *"'))
            $v1Base = '{"schema_version":1,"id":"qa-v1-neg","name":"QA V1","version":"1.0.0","author":"QA","license":"MIT","palette":{"bg":"#101020","bg2":"#202040","surface":"#181830","accent":"#FF7EB6","accent2":"#5CE1E6","text":"#FFFFFF","muted":"#CCCCCC","glow":"#FFAA88"},"layers":[{"id":"sky","kind":"sky","depth":0.1,"opacity":1.0,"speed":0.4}],"reactions":[{"trigger":"button-any","effect":"ripple"}]}'
            $vBadV1Trigger = & $tryVal ($v1Base.Replace('"trigger":"button-any"', '"trigger":"tile-open"'))
            $vBadV1Field = & $tryVal ($v1Base.Replace('"schema_version":1,', '"schema_version":1,"tokens":{},'))
            $sk2NegZip = {
                param($zipPath, $entries)
                & $mkZip $zipPath $entries
                $bytes = [IO.File]::ReadAllBytes($zipPath)
                $r = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/skins/validate') -Headers $app.Headers -ContentType 'application/zip' -Body $bytes -TimeoutSec 20
                return (([string]$r.Content) | ConvertFrom-Json)
            }
            $vBadMissing = & $sk2NegZip (Join-Path $sk2Tmp 'missing.zip') @{ 'skin.json' = $sk2Json }
            $sk2JsonCon = $sk2Json.Replace('"asset":"mark.svg"', '"asset":"con.png"')
            $vBadName = & $sk2NegZip (Join-Path $sk2Tmp 'name.zip') @{ 'skin.json' = $sk2JsonCon; 'con.png' = 'x' }
            $sk2BadSvg = '<svg xmlns="http://www.w3.org/2000/svg"><filter id="f1"><feGaussianBlur stdDeviation="1"/></filter><filter id="f2"><feGaussianBlur stdDeviation="1"/></filter><filter id="f3"><feGaussianBlur stdDeviation="1"/></filter><filter id="f4"><feGaussianBlur stdDeviation="1"/></filter><filter id="f5"><feGaussianBlur stdDeviation="1"/></filter></svg>'
            $vBadSvg = & $sk2NegZip (Join-Path $sk2Tmp 'svg.zip') @{ 'skin.json' = $sk2Json; 'mark.svg' = $sk2BadSvg }
            $vBadExtra = & $sk2NegZip (Join-Path $sk2Tmp 'extra.zip') @{ 'skin.json' = $sk2Json; 'mark.svg' = $sk2Svg; 'extra.svg' = $sk2Svg }
            $sk2CatAfter = Invoke-QaApi -App $app -Path '/api/skins'
            $sk2NegAll = @($vBadUnknown, $vBadToken, $vBadMotion, $vBadHook, $vBadVersion, $vBadLayer, $vBadTarget, $vBadV1Trigger, $vBadV1Field, $vBadMissing, $vBadName, $vBadSvg, $vBadExtra)
            $sk2NegOk = ($sk2Del.ok -eq $true) -and (@($sk2NegAll | Where-Object { $_.ok -ne $false -or [string]::IsNullOrWhiteSpace([string]$_.error) }).Count -eq 0) -and (@($sk2CatAfter.skins | Where-Object { $_.id -eq 'qa-v2' }).Count -eq 0) -and ($sk2CatAfter.active -eq 'default')
            Assert-Qa -Name 'skins_v2_negative_schema_and_package_security' -Condition $sk2NegOk -Detail ("cases=" + $sk2NegAll.Count + " rejected=" + @($sk2NegAll | Where-Object { $_.ok -eq $false }).Count + " unknown=" + $vBadUnknown.error + " token=" + $vBadToken.error + " hook=" + $vBadHook.error + " version=" + $vBadVersion.error + " name=" + $vBadName.error + " svg=" + $vBadSvg.error + " extra=" + $vBadExtra.error + " del=" + $sk2Del.ok) -Severity 'severe' -Category 'security'

            # Live payload exposes battery.state/connected for v2 triggers (dev link override).
            try {
                [void](Invoke-QaApi -App $app -Method POST -Path '/api/dev/link' -Body @{ display = @{ connected = $true; has_state = $true; full_mode = $true; transport = 'usb'; controller_kind = 'dualsense' }; live = @{ connected = $true; has_state = $true; full = $true; l2 = 200; r2 = 10; pressed = @(); lx = 128; ly = 128; rx = 128; ry = 128; battery = @{ percent = 100; state = 'charging' } } } -TimeoutSec 20)
                $sk2Live = Invoke-QaApi -App $app -Path '/api/live' -TimeoutSec 20
                $sk2LiveOk = ($sk2Live.live.connected -eq $true) -and ([int]$sk2Live.live.battery.percent -eq 100) -and ([string]$sk2Live.live.battery.state -eq 'charging') -and (@($sk2Live.live.touch).Count -eq 2)
                [void](Invoke-QaApi -App $app -Method POST -Path '/api/dev/link' -Body @{ clear = $true } -TimeoutSec 20)
                Assert-Qa -Name 'skins_v2_live_battery_state_contract' -Condition $sk2LiveOk -Detail ("connected=" + $sk2Live.live.connected + " battery=" + $sk2Live.live.battery.percent + "/" + $sk2Live.live.battery.state) -Severity 'severe' -Category 'ui'
            } catch {
                try { [void](Invoke-QaApi -App $app -Method POST -Path '/api/dev/link' -Body @{ clear = $true } -TimeoutSec 10) } catch {}
                Assert-Qa -Name 'skins_v2_live_battery_state_contract' -Condition $false -Detail $_.Exception.Message -Severity 'severe' -Category 'ui'
            }
            Remove-Item -LiteralPath $sk2Tmp -Recurse -Force -ErrorAction SilentlyContinue
        } catch {
            Assert-Qa -Name 'skins_v2_api_block' -Condition $false -Detail $_.Exception.Message -Severity 'severe' -Category 'security'
        }
        # 0.2.15-beta.2 (Step 7): PS shell as optional second UI variant; classic stays default.
        try {
            $psBoot = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $psCfg = $psBoot.config | ConvertTo-Json -Depth 12 | ConvertFrom-Json
            $psCfg.app.ui_variant = 'playstation'
            $psPut = Invoke-QaApi -App $app -Method PUT -Path '/api/config' -Body $psCfg -TimeoutSec 20
            $psGet = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $psRound = ([string]$psPut.config.app.ui_variant -eq 'playstation') -and ([string]$psGet.config.app.ui_variant -eq 'playstation')
            $psBadStatus = 0
            try {
                $psBadCfg = $psGet.config | ConvertTo-Json -Depth 12 | ConvertFrom-Json
                $psBadCfg.app.ui_variant = 'xbox'
                [void](Invoke-QaApi -App $app -Method PUT -Path '/api/config' -Body $psBadCfg -TimeoutSec 20)
            } catch {
                try { $psBadStatus = [int]$_.Exception.Response.StatusCode } catch { $psBadStatus = 0 }
            }
            $psRestoreCfg = $psGet.config | ConvertTo-Json -Depth 12 | ConvertFrom-Json
            $psRestoreCfg.app.ui_variant = 'classic'
            [void](Invoke-QaApi -App $app -Method PUT -Path '/api/config' -Body $psRestoreCfg -TimeoutSec 20)
            $psFinal = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $psCfgOk = $psRound -and ($psBadStatus -eq 400) -and ([string]$psFinal.config.app.ui_variant -eq 'classic')
            Assert-Qa -Name 'ui_variant_config_roundtrip_and_strict_enum' -Condition $psCfgOk -Detail ("roundtrip=" + $psRound + " invalid=" + $psBadStatus + " restored=" + $psFinal.config.app.ui_variant) -Severity 'severe' -Category 'ui'
        } catch {
            Assert-Qa -Name 'ui_variant_config_roundtrip_and_strict_enum' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui'
        }
        try {
            $psCssResp = Invoke-WebRequest -Uri ($app.BaseUrl + '/ps-shell.css') -UseBasicParsing -TimeoutSec 15
            $psJsResp = Invoke-WebRequest -Uri ($app.BaseUrl + '/ps-shell.js') -UseBasicParsing -TimeoutSec 15
            $psCssDisk = Get-Content (Join-Path $repo 'src\ui\ps-shell.css') -Raw -Encoding UTF8
            $psJsDisk = Get-Content (Join-Path $repo 'src\ui\ps-shell.js') -Raw -Encoding UTF8
            $psAppDisk = Get-Content (Join-Path $repo 'src\ui\app.js') -Raw -Encoding UTF8
            $psIdxDisk = Get-Content (Join-Path $repo 'src\ui\index.html') -Raw -Encoding UTF8
            $psI18nDisk = Get-Content (Join-Path $repo 'src\ui\i18n-en.js') -Raw -Encoding UTF8
            $psDoc = if (Test-Path (Join-Path $repo 'docs\PS-SHELL.md')) { Get-Content (Join-Path $repo 'docs\PS-SHELL.md') -Raw -Encoding UTF8 } else { '' }
            $psNotes = if (Test-Path (Join-Path $repo 'docs\CHANGELOG-0.2.15-NOTES.md')) { Get-Content (Join-Path $repo 'docs\CHANGELOG-0.2.15-NOTES.md') -Raw -Encoding UTF8 } else { '' }
            $psCssMarkers = ($psCssDisk -match 'body\[data-ui-variant="playstation"\]') -and ($psCssDisk -match '#home-tiles') -and ($psCssDisk -match '#home-hero') -and ($psCssDisk -match '#home-widgets') -and ($psCssDisk -match '#home-visualizer') -and ($psCssDisk -match '#shell-boot') -and ($psCssDisk -match 'scroll-snap-type:\s*x mandatory') -and ($psCssDisk -match ':focus-visible') -and ($psCssDisk -match 'prefers-reduced-motion') -and ($psCssDisk -match 'prefers-reduced-transparency') -and ($psCssDisk -match 'forced-colors') -and ($psCssDisk -match 'var\(--sk-radius-tile')
            $psBadSelectors = @()
            foreach ($ln in ($psCssDisk -split "`n")) {
                $trim = $ln.Trim()
                if ($trim -eq '' -or $trim -notmatch '\{') { continue }
                if ($trim -match '^(@|/\*|\*|from\b|to\b|\d+%)') { continue }
                $sel = ($trim -split '\{', 2)[0].Trim()
                if ($sel -ne '' -and $sel -notmatch '^body\[data-ui-variant="playstation"\]') { $psBadSelectors += $sel }
            }
            $psScoped = @($psBadSelectors).Count -eq 0
            $psJsMarkers = ($psJsDisk -match 'window\.PSShell') -and ($psJsDisk -match 'home-tiles') -and ($psJsDisk -match 'data-perf-level') -and ($psJsDisk -match 'replayBoot') -and ($psJsDisk -match 'skipBoot') -and ($psJsDisk -match 'Skins\.fire') -and ($psJsDisk -notmatch 'new Function') -and ($psJsDisk -notmatch '\beval\s*\(')
            $psWireMarkers = ($psAppDisk -match 'ui_variant') -and ($psAppDisk -match 'applyUiVariant') -and ($psAppDisk -match 'data-shell-variant') -and ($psAppDisk -match 'id="ps-home"') -and ($psAppDisk -match 'data-ui-variant') -and ($psIdxDisk -match 'ps-shell\.css') -and ($psIdxDisk -match 'ps-shell\.js')
            $psI18nOk = ($psI18nDisk -match '"Оболочка интерфейса": "Interface shell"') -and ($psI18nDisk -match '"Gamepad": "Gamepad"' -or $psI18nDisk -match '"Геймпад": "Gamepad"')
            $psServedOk = ($psCssResp.StatusCode -eq 200) -and ($psJsResp.StatusCode -eq 200) -and ($psCssResp.Content -match 'data-ui-variant') -and ($psJsResp.Content -match 'PSShell')
            $psDocsOk = ($psDoc.Length -gt 600) -and ($psDoc -match 'ui_variant') -and ($psDoc -match 'home-tiles') -and ($psDoc -match 'FPS') -and ($psNotes -match 'Шаг 7')
            $psStaticOk = $psCssMarkers -and $psScoped -and $psJsMarkers -and $psWireMarkers -and $psI18nOk -and $psServedOk -and $psDocsOk
            Assert-Qa -Name 'ps_shell_static_assets_scoping_and_docs' -Condition $psStaticOk -Detail ("css=" + $psCssMarkers + " scoped=" + $psScoped + " bad=" + (@($psBadSelectors) -join '|') + " js=" + $psJsMarkers + " wire=" + $psWireMarkers + " served=" + $psServedOk + " docs=" + $psDocsOk) -Severity 'severe' -Category 'ui'
        } catch {
            Assert-Qa -Name 'ps_shell_static_assets_scoping_and_docs' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui'
        }
        # 0.2.15-beta.3 (Step 8): scene schema v3 + trusted vector3d renderer.
        try {
            $v3Cat = Invoke-QaApi -App $app -Path '/api/skins'
            $v3Builtin = @($v3Cat.skins | Where-Object { $_.id -eq 'liquid-glass' }) | Select-Object -First 1
            $v3BuiltinOk = ($null -ne $v3Builtin) -and ($v3Builtin.builtin -eq $true) -and ([int]$v3Builtin.schema_version -eq 3) -and ([int]$v3Builtin.source_schema -eq 3) -and ([string]$v3Builtin.manifest.renderer -eq 'vector3d') -and ($null -ne $v3Builtin.manifest.scene) -and (@($v3Builtin.manifest.scene.nodes).Count -eq 8) -and ([int]$v3Builtin.manifest.scene.camera.fov_deg -eq 45)
            $v3ManifestText = (Get-Content (Join-Path $repo 'assets\skins\liquid-glass\skin.json') -Raw -Encoding UTF8).Replace('"id": "liquid-glass"', '"id": "qa-scene-v3"')
            $v3ValResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/skins/validate') -Headers $app.Headers -ContentType 'application/json' -Body ([Text.Encoding]::UTF8.GetBytes($v3ManifestText)) -TimeoutSec 20
            $v3Val = ([string]$v3ValResp.Content) | ConvertFrom-Json
            $v3ValOk = ($v3Val.ok -eq $true) -and ($v3Val.valid -eq $true) -and ([int]$v3Val.source_schema -eq 3) -and ([string]$v3Val.manifest.renderer -eq 'vector3d') -and (@($v3Val.manifest.scene.nodes).Count -eq 8)
            $tryV3Val = {
                param($txt)
                try {
                    $r = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/skins/validate') -Headers $app.Headers -ContentType 'application/json' -Body ([Text.Encoding]::UTF8.GetBytes($txt)) -TimeoutSec 20
                    return (([string]$r.Content) | ConvertFrom-Json)
                } catch { return [pscustomobject]@{ ok = $false; error = 'http' } }
            }
            $v3BadKind = & $tryV3Val ($v3ManifestText.Replace('"id": "sky", "type": "gradient"', '"id": "sky", "type": "shader"'))
            $v3BadScript = & $tryV3Val ($v3ManifestText.Replace('"renderer": "vector3d",', '"renderer": "vector3d", "script": "alert(1)",'))
            $v3BadPath = & $tryV3Val ($v3ManifestText.Replace('"id": "lake", "type": "rect", "rect": [-2.2, -1.3, 2.2, -0.55]', '"id": "lake", "type": "path", "d": "M0 0 <script>"'))
            $v3BadEffect = & $tryV3Val ($v3ManifestText.Replace('"effect": "scene-pulse"', '"effect": "eval"'))
            $v3BadList = @($v3BadKind, $v3BadScript, $v3BadPath, $v3BadEffect)
            $v3NegOk = (@($v3BadList | Where-Object { $_.ok -ne $false })).Count -eq 0
            $v3Act = Invoke-QaApi -App $app -Method POST -Path '/api/skins/activate' -Body @{ id = 'liquid-glass' } -TimeoutSec 20
            $v3Active = Invoke-QaApi -App $app -Path '/api/skins/active' -TimeoutSec 20
            $v3ActOk = ($v3Act.ok -eq $true) -and ($v3Active.builtin -eq $true) -and ([string]$v3Active.manifest.renderer -eq 'vector3d') -and ([int]$v3Active.manifest.schema_version -eq 3) -and (@($v3Active.manifest.scene.nodes).Count -eq 8)
            $visR = Invoke-QaApi -App $app -Path '/api/audio/visualizer' -TimeoutSec 20
            $visOk = ($visR.ok -eq $true) -and ([string]$visR.visualizer.schema -eq 'dsm.audio.visualizer.v1') -and ($visR.visualizer.synthetic -eq $true) -and ([double]$visR.visualizer.bands.low -ge 0) -and ([double]$visR.visualizer.bands.low -le 1) -and ([double]$visR.visualizer.bands.high -ge 0) -and ([double]$visR.visualizer.energy -ge 0) -and ([double]$visR.visualizer.energy -le 1)
            Assert-Qa -Name 'audio_visualizer_envelope_api' -Condition $visOk -Detail ("ok=" + $visR.ok + " schema=" + $visR.visualizer.schema + " synthetic=" + $visR.visualizer.synthetic + " low=" + [math]::Round([double]$visR.visualizer.bands.low, 2)) -Severity 'moderate' -Category 'audio'
            [void](Invoke-QaApi -App $app -Method POST -Path '/api/skins/activate' -Body @{ id = 'default' } -TimeoutSec 20)
            $v3RendResp = Invoke-WebRequest -Uri ($app.BaseUrl + '/skins-renderer.js') -UseBasicParsing -TimeoutSec 15
            $v3RendDisk = Get-Content (Join-Path $repo 'src\ui\skins-renderer.js') -Raw -Encoding UTF8
            $v3IdxDisk = Get-Content (Join-Path $repo 'src\ui\index.html') -Raw -Encoding UTF8
            $v3Doc = if (Test-Path (Join-Path $repo 'docs\SKINS-V3-SCENE.md')) { Get-Content (Join-Path $repo 'docs\SKINS-V3-SCENE.md') -Raw -Encoding UTF8 } else { '' }
            $v3StaticOk = ($v3RendResp.StatusCode -eq 200) -and ($v3RendResp.Content -match 'SkinRenderer') -and ($v3RendDisk -match 'webgl2') -and ($v3RendDisk -match 'webglcontextlost') -and ($v3RendDisk -match 'prefers-reduced-motion') -and ($v3RendDisk -match 'canvas2d') -and ($v3RendDisk -notmatch 'new Function') -and ($v3RendDisk -notmatch '\beval\s*\(') -and ($v3IdxDisk -match 'skins-renderer\.js') -and ($v3Doc.Length -gt 800) -and ($v3Doc -match 'schema_version') -and ($v3Doc -match 'vector3d')
            Assert-Qa -Name 'skins_v3_scene_schema_validate_and_static' -Condition ($v3BuiltinOk -and $v3ValOk -and $v3NegOk -and $v3ActOk -and $v3StaticOk) -Detail ("builtin=" + $v3BuiltinOk + " validate=" + $v3ValOk + " neg=" + $v3NegOk + " active=" + $v3ActOk + " static=" + $v3StaticOk + " bad=" + (@($v3BadList | Where-Object { $_.ok -ne $false }).Count)) -Severity 'severe' -Category 'security'
        } catch {
            Assert-Qa -Name 'skins_v3_scene_schema_validate_and_static' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'security'
        }
        $rc96Boot = Invoke-QaApi -App $app -Path '/api/bootstrap'
        $rc96Live = Invoke-QaApi -App $app -Path '/api/live'
        $rc96Defaults = ([string]$rc96Boot.config.app.legacy_gamepad_emulation -eq 'rumblepad2') -and ([string]$rc96Boot.display.legacy_gamepad_emulation -eq 'rumblepad2') -and ($rc96Live.display.PSObject.Properties.Name -contains 'ffb_rumble') -and (@($rc96Live.display.ffb_rumble).Count -eq 2) -and ([math]::Abs([double]$rc96Boot.config.base.stick_boost_strength - 0.5) -lt 0.001) -and ([math]::Abs([double]$rc96Boot.config.base.stick_boost_max - 2.0) -lt 0.001) -and ([math]::Abs([double]$rc96Boot.config.base.stick_boost_exp - 1.6) -lt 0.001)
        Assert-Qa -Name 'rc96_config_driver_emulation_ffb_and_cursor_boost_defaults' -Condition $rc96Defaults -Detail ("emulation=" + $rc96Boot.config.app.legacy_gamepad_emulation + "/" + $rc96Boot.display.legacy_gamepad_emulation + " ffb=" + ($rc96Live.display.ffb_rumble -join ',') + " boost=" + $rc96Boot.config.base.stick_boost_strength + "/" + $rc96Boot.config.base.stick_boost_max + "/" + $rc96Boot.config.base.stick_boost_exp) -Severity 'severe' -Category 'ui'
        try {
            $cfg96 = $rc96Boot.config
            $cfg96.app.legacy_gamepad_emulation = 'generic'
            $put96 = Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $cfg96
            $b96g = Invoke-QaApi -App $app -Path '/api/bootstrap'
            # PS 5.1 returns live property references: deep-clone before mutating so
            # the second PUT cannot rewrite $b96g.config.app.legacy_gamepad_emulation.
            $cfg96b = $b96g.config | ConvertTo-Json -Depth 12 | ConvertFrom-Json
            $cfg96b.app.legacy_gamepad_emulation = 'rumblepad2'
            $put96b = Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $cfg96b
            $b96r = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $rc96Roundtrip = ($put96.ok -eq $true) -and ($put96b.ok -eq $true) -and ([string]$put96.config.app.legacy_gamepad_emulation -eq 'generic') -and ([string]$b96g.config.app.legacy_gamepad_emulation -eq 'generic') -and ([string]$b96g.display.legacy_gamepad_emulation -eq 'generic') -and ([string]$b96r.config.app.legacy_gamepad_emulation -eq 'rumblepad2') -and ([string]$b96r.display.legacy_gamepad_emulation -eq 'rumblepad2')
            Assert-Qa -Name 'rc96_config_driver_emulation_roundtrip' -Condition $rc96Roundtrip -Detail ("generic=" + $b96g.config.app.legacy_gamepad_emulation + "/" + $b96g.display.legacy_gamepad_emulation + " restored=" + $b96r.config.app.legacy_gamepad_emulation + "/" + $b96r.display.legacy_gamepad_emulation) -Severity 'severe' -Category 'ui'
        } catch { Assert-Qa -Name 'rc96_config_driver_emulation_roundtrip' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }
        # STT 0.2.3 host integration: package discovery + corrupt config backup warning.
        $sttExtHost = @($boot.extensions | Where-Object { $_.id -eq 'stt' -and $_.valid -eq $true })
        Assert-Qa -Name 'extension_stt_discovered_host' -Condition ($sttExtHost.Count -eq 1 -and [string]$sttExtHost[0].version -eq $sttVersion) -Detail ("stt=" + $sttVersion) -Severity 'severe' -Category 'ui'
        try {
            $sttCfgDir = Join-Path $app.DataDir 'stt'; New-Item -ItemType Directory -Force -Path $sttCfgDir | Out-Null
            [IO.File]::WriteAllText((Join-Path $sttCfgDir 'config.json'), '{ broken json with custom commands', (New-Object System.Text.UTF8Encoding($false)))
            $sttWarn = Invoke-QaApi -App $app -Path '/api/stt/config'
            $sttBak = @(Get-ChildItem -LiteralPath $sttCfgDir -Filter 'config.json.corrupt-*' -ErrorAction SilentlyContinue)
            $warnOk = ($sttWarn.ok -eq $true) -and ([string]$sttWarn.config.config_warning -match 'config\.json\.corrupt-') -and ($sttBak.Count -eq 1)
            Assert-Qa -Name 'stt_corrupt_config_backup_warning' -Condition $warnOk -Detail ("warn=" + $sttWarn.config.config_warning + " backups=" + $sttBak.Count) -Severity 'severe' -Category 'stt'
            [void](Invoke-QaApi -App $app -Method 'PUT' -Path '/api/stt/config' -Body @{ language = 'auto' })
        } catch { Assert-Qa -Name 'stt_corrupt_config_backup_warning' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'stt' }
        Assert-Qa -Name 'rc5_theme_toggle_tabs_and_reorg_present' -Condition ($hasThemeSeg -and $hasRc5Ui) -Detail ("seg=" + $hasThemeSeg + " js=" + $hasRc5Ui) -Severity 'severe' -Category 'ui'
        $hasRc5Css = ($css.Content -match '\.theme-toggle') -and ($css.Content -match 'is-resolved') -and ($css.Content -match '\.sys-subfold') -and ($css.Content -match 'forced-colors') -and ($css.Content -match 'max-width: 900px')
        Assert-Qa -Name 'rc5_theme_toggle_mobile_and_subfold_css' -Condition $hasRc5Css -Detail '' -Severity 'moderate' -Category 'ui'
        $findGet = Invoke-QaApi -App $app -Path '/api/gamepad/find'
        $findIdle = ($findGet.ok -eq $true) -and ($findGet.locator.active -eq $false) -and ([int]$findGet.locator.period_ms -eq 5000) -and ([int]$findGet.locator.repeats -eq 6) -and ([string]$findGet.locator.pattern -eq 'SOS')
        Assert-Qa -Name 'gamepad_find_idle_contract' -Condition $findIdle -Detail ("loc=" + ($findGet.locator | ConvertTo-Json -Compress)) -Severity 'severe' -Category 'ui'
        $findPost = Invoke-QaApi -App $app -Method 'POST' -Path '/api/gamepad/find' -Body @{}
        $findPostOk = ($findPost.ok -eq $true -and $findPost.locator.active -eq $true) -or ($findPost.ok -eq $false -and -not [string]::IsNullOrWhiteSpace([string]$findPost.error) -and $findPost.locator.active -eq $false)
        Assert-Qa -Name 'gamepad_find_start_or_fail_closed' -Condition $findPostOk -Detail ("ok=" + $findPost.ok + " active=" + $findPost.locator.active + " err=" + $findPost.error) -Severity 'severe' -Category 'ui'
        $findDel = Invoke-QaApi -App $app -Method 'DELETE' -Path '/api/gamepad/find' -Body @{}
        Assert-Qa -Name 'gamepad_find_cancel_idle' -Condition ($findDel.ok -eq $true -and $findDel.locator.active -eq $false) -Detail '' -Severity 'moderate' -Category 'ui' 
        $lic = Invoke-QaApi -App $app -Path '/api/license'
        $licOk = ($lic.ok -eq $true) -and ($lic.license.gating_enabled -eq $false) -and ([string]$lic.license.source -eq 'none') -and (@($lic.license.products).Count -ge 2) -and ($null -ne $lic.license.steam)
        Assert-Qa -Name 'license_api_default_none_gating_off' -Condition $licOk -Detail ("source=" + $lic.license.source + " gating=" + $lic.license.gating_enabled) -Severity 'severe' -Category 'ui'
        $licEditionOk = ([string]$lic.license.edition -eq 'direct') -and ([string]$lic.license.note -notmatch 'rc2|rc3') -and ($lic.license.gating_enabled -eq $false)
        Assert-Qa -Name 'license_edition_direct_note_clean' -Condition $licEditionOk -Detail ("edition=" + $lic.license.edition + " note=" + $lic.license.note) -Severity 'moderate' -Category 'ui'
        $bat0 = Invoke-QaApi -App $app -Path '/api/battery'
        $bat0Ok = ($bat0.ok -eq $true) -and ($bat0.battery.supported -eq $true) -and ($null -ne $bat0.battery.stats) -and ([string]$bat0.battery.recommendation.level -eq 'insufficient') -and ([double]$bat0.battery.stats.cycles_estimate -eq 0) -and ([string]$bat0.battery.method_note -match 'Chalmers') -and ([string]$bat0.battery.level_note -match '10%') -and ([string]$bat0.battery.residual_status -eq 'not_measured') -and ([int]$bat0.battery.measurements_count -eq 0) -and ($bat0.battery.PSObject.Properties.Name -contains 'collector_alive')
        Assert-Qa -Name 'battery_health_defaults_honest' -Condition $bat0Ok -Detail ("rec=" + $bat0.battery.recommendation.level + " cycles=" + $bat0.battery.stats.cycles_estimate) -Severity 'severe' -Category 'ui'
        $batBad = Invoke-QaApi -App $app -Method 'POST' -Path '/api/battery/measurement' -Body @{ residual_percent = 150; method = 'qa'; note = '' }
        Assert-Qa -Name 'battery_measurement_rejects_out_of_range' -Condition ($batBad.ok -eq $false -and -not [string]::IsNullOrWhiteSpace([string]$batBad.error)) -Detail ("ok=" + $batBad.ok) -Severity 'severe' -Category 'ui'
        $batTiny = Invoke-QaApi -App $app -Method 'POST' -Path '/api/battery/measurement' -Body @{ residual_percent = 0.05; method = 'qa'; note = '' }
        Assert-Qa -Name 'battery_measurement_rejects_below_min_0_1' -Condition ($batTiny.ok -eq $false) -Detail ("ok=" + $batTiny.ok) -Severity 'severe' -Category 'ui'
        $batSet = Invoke-QaApi -App $app -Method 'POST' -Path '/api/battery/measurement' -Body @{ residual_percent = 78.5; method = 'lab bench'; note = 'QA bench' }
        $batSetOk = ($batSet.ok -eq $true) -and ($null -ne $batSet.battery.measurement) -and ([double]$batSet.battery.measurement.residual_percent -eq 78.5) -and ([string]$batSet.battery.measurement.method -eq 'lab bench') -and ([string]$batSet.battery.recommendation.level -eq 'replace')
        Assert-Qa -Name 'battery_measurement_replace_recommendation' -Condition $batSetOk -Detail ("rec=" + $batSet.battery.recommendation.level + " pct=" + $batSet.battery.measurement.residual_percent) -Severity 'severe' -Category 'ui'
        $batPath = Join-Path $app.DataDir 'battery\telemetry.json'
        $batPersist = (Test-Path -LiteralPath $batPath) -and ((Get-Content -LiteralPath $batPath -Raw -Encoding UTF8) -match '"residual_percent":\s*78\.5')
        Assert-Qa -Name 'battery_telemetry_persisted_locally' -Condition $batPersist -Detail ("exists=" + (Test-Path -LiteralPath $batPath)) -Severity 'severe' -Category 'ui'
        $batGet = Invoke-QaApi -App $app -Path '/api/battery'
        Assert-Qa -Name 'battery_measurement_visible_in_api' -Condition ($null -ne $batGet.battery.measurement -and ([string]$batGet.battery.recommendation.level -eq 'replace')) -Detail '' -Severity 'severe' -Category 'ui'
        $batHist = Invoke-QaApi -App $app -Path '/api/battery/history'
        $batHistOk = ($batHist.ok -eq $true) -and ($null -ne $batHist.history) -and ([int]$batHist.history.count -ge 1) -and ([double]$batHist.history.measurements[0].residual_percent -eq 78.5) -and ($batGet.battery.PSObject.Properties.Name -contains 'reminder') -and ($batGet.battery.PSObject.Properties.Name -contains 'trend')
        Assert-Qa -Name 'battery_history_api_and_reminder_fields' -Condition $batHistOk -Detail ("count=" + $batHist.history.count + " reminder=" + ($batGet.battery.reminder | ConvertTo-Json -Compress)) -Severity 'severe' -Category 'ui'
        $csvResp = Invoke-WebRequest -UseBasicParsing -Uri ($app.BaseUrl + '/api/battery/export.csv') -Headers $app.Headers -TimeoutSec 15
        $csvText = [Text.Encoding]::UTF8.GetString($csvResp.RawContentStream.ToArray())
        if (-not $csvText -or $csvText -notmatch 'summary,') { $csvText = [string]$csvResp.Content }
        $csvOk = ($csvResp.StatusCode -eq 200) -and ($csvText -match 'section,key_or_measured_at_unix') -and ($csvText -match 'summary,cycles_estimate,') -and ($csvText -match 'measurement,\d+,78\.5,') -and ($csvText -match 'summary,schema,2')
        Assert-Qa -Name 'battery_csv_export' -Condition $csvOk -Detail ("len=" + $csvText.Length) -Severity 'severe' -Category 'ui'

        # Config round-trip through the same PUT used by the UI.
        if ($boot) {
            $cfg = $boot.config
            $cfg.app.gamepad_feedback = 'off'
            $cfg.app.auto_update = $false
            $cfg.app.update_pin_required = $true
            $cfg.app.ui_effects = 'off'
            $cfg.app.ui_effect_theme = 'rain'
            $cfg.app.ui_steam_wallpaper = $true
            $cfg.app.hide_pin_from_capture = $true
            $cfg.app.energy_saver = $false
            $cfg.app.game_haptics.enabled = $true
            $cfg.app.game_haptics.port = 5311
            $cfg.app.game_haptics.rumble = $false
            $cfg.app.game_haptics.triggers = $true
            $cfg.app.game_haptics.gear_pulse = $false
            $desk = @($cfg.profiles | Where-Object { $_.id -eq 'desktop' })[0]
            if ($desk) {
                $desk | Add-Member -NotePropertyName gyro -NotePropertyValue @{ gyro_enabled = $true; gyro_activation = 'always'; gyro_sensitivity = 24.0 } -Force
            }
            [void](Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $cfg)
            $boot2 = Invoke-QaApi -App $app -Path '/api/bootstrap'
            Assert-Qa -Name 'ui_effects_roundtrip_off' -Condition ([string]$boot2.config.app.ui_effects -eq 'off') -Detail ("value=" + $boot2.config.app.ui_effects) -Severity 'moderate' -Category 'ui'
            Assert-Qa -Name 'ui_effect_theme_roundtrip_rain' -Condition ([string]$boot2.config.app.ui_effect_theme -eq 'rain') -Detail ("value=" + $boot2.config.app.ui_effect_theme) -Severity 'moderate' -Category 'ui'
            Assert-Qa -Name 'ui_steam_wallpaper_roundtrip_on' -Condition ($boot2.config.app.ui_steam_wallpaper -eq $true) -Detail ("value=" + $boot2.config.app.ui_steam_wallpaper) -Severity 'moderate' -Category 'ui'
            $steamOn = Invoke-QaApi -App $app -Path '/api/steam/recent'
            $sw = $steamOn.steam
            $steamOnOk = ($steamOn.ok -eq $true) -and ($sw.enabled -eq $true) -and ($sw.steam_found -eq $true) -and (@($sw.games).Count -eq 1) -and ([int]$sw.games[0].appid -eq 4162040) -and ($null -ne $sw.wallpaper) -and ([int]$sw.wallpaper.appid -eq 4162040) -and ([string]$sw.wallpaper.name -eq 'QA Wallpaper') -and ([string]$sw.wallpaper.art_kind -eq 'library_hero.png') -and ([string]$sw.wallpaper.mime -eq 'image/png') -and ([string]$sw.wallpaper.data_url -match '^data:image/png;base64,') -and ([string]$sw.note -match 'локальные файлы Steam')
            Assert-Qa -Name 'steam_recent_enabled_local_contract' -Condition $steamOnOk -Detail ("steam_found=" + $sw.steam_found + " games=" + @($sw.games).Count + " wp=" + ($null -ne $sw.wallpaper) + " kind=" + $(if ($sw.wallpaper) { $sw.wallpaper.art_kind } else { 'none' })) -Severity 'severe' -Category 'ui'
            Assert-Qa -Name 'config_feedback_roundtrip_off' -Condition ([string]$boot2.config.app.gamepad_feedback -eq 'off') -Detail ("value=" + $boot2.config.app.gamepad_feedback) -Severity 'moderate' -Category 'ui'
            $cfgBack2 = $boot2.config
            $ghRt = $cfgBack2.app.game_haptics
            $rtOk = ($cfgBack2.app.energy_saver -eq $false) -and ($null -ne $ghRt) -and ($ghRt.enabled -eq $true) -and ([int]$ghRt.port -eq 5311) -and ($ghRt.rumble -eq $false) -and ($ghRt.triggers -eq $true) -and ($ghRt.gear_pulse -eq $false)
            Assert-Qa -Name 'energy_and_game_haptics_roundtrip' -Condition $rtOk -Detail ("energy_saver=" + $cfgBack2.app.energy_saver + " gh=" + ($ghRt | ConvertTo-Json -Compress)) -Severity 'severe' -Category 'ui'
            $desk2 = @($boot2.config.profiles | Where-Object { $_.id -eq 'desktop' })[0]
            $pgOk = ($null -ne $desk2 -and $null -ne $desk2.gyro -and $desk2.gyro.gyro_enabled -eq $true -and [string]$desk2.gyro.gyro_activation -eq 'always' -and [math]::Abs([double]$desk2.gyro.gyro_sensitivity - 24.0) -lt 0.01)
            Assert-Qa -Name 'profile_gyro_override_roundtrip' -Condition $pgOk -Detail ("profile_gyro=" + ($desk2.gyro | ConvertTo-Json -Compress)) -Severity 'moderate' -Category 'ui'
            $pinRtOk = ($cfgBack2.app.update_pin_required -eq $true) -and ($cfgBack2.app.hide_pin_from_capture -eq $true) -and ($boot2.updates.security.pin_required -eq $true) -and ($boot2.updates.hide_pin_from_capture -eq $true)
            Assert-Qa -Name 'updates_security_toggles_roundtrip' -Condition $pinRtOk -Detail ("pin_required=" + $cfgBack2.app.update_pin_required + " sec=" + $boot2.updates.security.pin_required + " hide_capture=" + $cfgBack2.app.hide_pin_from_capture + " upd=" + $boot2.updates.hide_pin_from_capture) -Severity 'severe' -Category 'ui'
            $cfg2 = $boot2.config
            $cfg2.app.gamepad_feedback = 'auto'
            $cfg2.app.update_pin_required = $false
            $cfg2.app.ui_effects = 'auto'
            $cfg2.app.ui_effect_theme = 'auto'
            $cfg2.app.ui_steam_wallpaper = $false
            $cfg2.app.hide_pin_from_capture = $false
            $cfg2.app.energy_saver = $true
            $cfg2.app.game_haptics.enabled = $false
            $cfg2.app.game_haptics.port = 5300
            $cfg2.app.game_haptics.rumble = $true
            $cfg2.app.game_haptics.triggers = $true
            $cfg2.app.game_haptics.gear_pulse = $true
            $desk3 = @($cfg2.profiles | Where-Object { $_.id -eq 'desktop' })[0]
            if ($desk3 -and ($desk3.PSObject.Properties.Name -contains 'gyro')) { $desk3.PSObject.Properties.Remove('gyro') }
            [void](Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $cfg2)
            $boot3 = Invoke-QaApi -App $app -Path '/api/bootstrap'
            Assert-Qa -Name 'ui_effects_restored_auto' -Condition ([string]$boot3.config.app.ui_effects -eq 'auto') -Detail ("value=" + $boot3.config.app.ui_effects) -Severity 'moderate' -Category 'ui'
            Assert-Qa -Name 'ui_effect_theme_restored_auto' -Condition ([string]$boot3.config.app.ui_effect_theme -eq 'auto') -Detail ("value=" + $boot3.config.app.ui_effect_theme) -Severity 'moderate' -Category 'ui'
            Assert-Qa -Name 'ui_steam_wallpaper_restored_off' -Condition ($boot3.config.app.ui_steam_wallpaper -eq $false) -Detail ("value=" + $boot3.config.app.ui_steam_wallpaper) -Severity 'moderate' -Category 'ui'
            $steamOff2 = Invoke-QaApi -App $app -Path '/api/steam/recent'
            Assert-Qa -Name 'steam_recent_disabled_again' -Condition ($steamOff2.ok -eq $true -and $steamOff2.steam.enabled -eq $false) -Detail ("enabled=" + $steamOff2.steam.enabled) -Severity 'moderate' -Category 'ui'
            Assert-Qa -Name 'config_feedback_roundtrip_auto' -Condition ([string]$boot3.config.app.gamepad_feedback -eq 'auto') -Detail ("value=" + $boot3.config.app.gamepad_feedback) -Severity 'moderate' -Category 'ui'
            $cfgBack3 = $boot3.config
            $ghRestored = $cfgBack3.app.game_haptics
            $restoredOk = ($cfgBack3.app.energy_saver -eq $true) -and ($ghRestored.enabled -eq $false) -and ([int]$ghRestored.port -eq 5300) -and ($ghRestored.rumble -eq $true) -and ($ghRestored.triggers -eq $true) -and ($ghRestored.gear_pulse -eq $true)
            Assert-Qa -Name 'energy_and_game_haptics_restored' -Condition $restoredOk -Detail ("energy_saver=" + $cfgBack3.app.energy_saver + " gh=" + ($ghRestored | ConvertTo-Json -Compress)) -Severity 'moderate' -Category 'ui'
            Assert-Qa -Name 'updates_security_toggles_restored' -Condition ($cfgBack3.app.update_pin_required -eq $false -and $cfgBack3.app.hide_pin_from_capture -eq $false -and $boot3.updates.security.pin_required -eq $false) -Detail ("pin_required=" + $cfgBack3.app.update_pin_required + " hide_capture=" + $cfgBack3.app.hide_pin_from_capture) -Severity 'moderate' -Category 'ui'
            $desk4 = @($boot3.config.profiles | Where-Object { $_.id -eq 'desktop' })[0]
            Assert-Qa -Name 'profile_gyro_override_can_be_cleared' -Condition ($null -ne $desk4 -and ($desk4.PSObject.Properties.Name -notcontains 'gyro')) -Detail '' -Severity 'moderate' -Category 'ui'

            # Synthetic Forza Horizon Data Out packet over loopback UDP must drive
            # live.game_haptics (no game installed in QA/VM).
            $cfgGh = (Invoke-QaApi -App $app -Path '/api/bootstrap').config
            $cfgGh.app.game_haptics.enabled = $true
            $cfgGh.app.game_haptics.port = 5391
            $cfgGh.app.game_haptics.rumble = $true
            $cfgGh.app.game_haptics.triggers = $true
            $cfgGh.app.game_haptics.gear_pulse = $true
            [void](Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $cfgGh)
            $ghListening = Wait-QaUntil -TimeoutSec 8 -Condition { $l = Invoke-QaApi -App $app -Path '/api/live'; $g = $l.live.game_haptics; if ($g.enabled -eq $true -and $g.listening -eq $true -and [int]$g.port -eq 5391) { $l } else { $null } }
            Assert-Qa -Name 'game_haptics_listens_after_enable' -Condition ($null -ne $ghListening) -Detail ("gh=" + $(if ($ghListening) { $ghListening.live.game_haptics | ConvertTo-Json -Compress } else { 'not listening' })) -Severity 'severe' -Category 'ui'

            $pkt = New-Object byte[] 324
            [BitConverter]::GetBytes([int]1).CopyTo($pkt, 0)
            [BitConverter]::GetBytes([single]8000.0).CopyTo($pkt, 8)
            [BitConverter]::GetBytes([single]900.0).CopyTo($pkt, 12)
            [BitConverter]::GetBytes([single]6200.0).CopyTo($pkt, 16)
            [BitConverter]::GetBytes([single]41.0).CopyTo($pkt, 244 + 12)
            [BitConverter]::GetBytes([single]62000.0).CopyTo($pkt, 244 + 32)
            $pkt[244 + 71] = 210
            $pkt[244 + 72] = 30
            $pkt[244 + 75] = 4
            $udp = New-Object System.Net.Sockets.UdpClient
            try {
                for ($i = 0; $i -lt 18; $i++) {
                    [void]$udp.Send($pkt, $pkt.Length, '127.0.0.1', 5391)
                    Start-Sleep -Milliseconds 45
                }
            } finally { $udp.Close() }
            $lvGh = Invoke-QaApi -App $app -Path '/api/live'
            $ghNow = $lvGh.live.game_haptics
            if ($ghNow.active -ne $true) {
                # The UDP reader thread may need a few ms to consume the last
                # packets; poll briefly instead of racing it (flaky under load).
                $ghReady = Wait-QaUntil -TimeoutSec 3 -Condition { $g = (Invoke-QaApi -App $app -Path '/api/live').live.game_haptics; if ($g.packets -ge 15 -and $g.active -eq $true) { $g } else { $null } }
                if ($null -ne $ghReady) { $ghNow = $ghReady }
            }
            $ghDriveOk = ($ghNow.enabled -eq $true) -and ($ghNow.listening -eq $true) -and ([int]$ghNow.packets -ge 15) -and ($ghNow.active -eq $true) -and ([math]::Abs([double]$ghNow.speed_kmh - 147.6) -lt 1.0) -and ([int]$ghNow.gear -eq 4) -and ([int]$ghNow.rpm -ge 6000) -and ([int]$ghNow.rumble_left -gt 0 -or [int]$ghNow.rumble_right -gt 0)
            Assert-Qa -Name 'forza_udp_telemetry_drives_game_haptics' -Condition $ghDriveOk -Detail ("gh=" + ($ghNow | ConvertTo-Json -Compress)) -Severity 'severe' -Category 'ui'
            $cfgOff = (Invoke-QaApi -App $app -Path '/api/bootstrap').config
            $cfgOff.app.game_haptics.enabled = $false
            $cfgOff.app.game_haptics.port = 5300
            [void](Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $cfgOff)
            $ghStopped = Wait-QaUntil -TimeoutSec 8 -Condition { $l = Invoke-QaApi -App $app -Path '/api/live'; $g = $l.live.game_haptics; if ($g.enabled -eq $false -and $g.listening -eq $false) { $l } else { $null } }
            Assert-Qa -Name 'game_haptics_stops_when_disabled' -Condition ($null -ne $ghStopped) -Detail ("gh=" + $(if ($ghStopped) { $ghStopped.live.game_haptics | ConvertTo-Json -Compress } else { 'still enabled' })) -Severity 'severe' -Category 'ui'
        }

        # 0.2.9 synthetic release: available updates drive the in-app banner,
        # "Обновить всё", deep link and install-all queue (PIN is off by default).
        try {
            $inj = Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/updates' -Body @{ app_version = '99.0.0'; ext_version = '0.3.99'; stt_version = '0.2.99'; driver_installed = $false }
            $us = Invoke-QaApi -App $app -Path '/api/updates'
            $avail = @($us.updates.modules | Where-Object { $_.available -eq $true -and $_.installable -eq $true } | ForEach-Object { [string]$_.id })
            $availOk = ($inj.ok -eq $true) -and ($us.updates.any_available -eq $true) -and ($us.updates.auto_update -eq $false) -and ($us.updates.security.pin_required -eq $false) -and ($avail -contains 'app') -and ($avail -contains 'swipe-keypad')
            Assert-Qa -Name 'synthetic_updates_available_defaults' -Condition $availOk -Detail ("avail=" + ($avail -join ',') + " any=" + $us.updates.any_available + " auto=" + $us.updates.auto_update + " pin=" + $us.updates.security.pin_required) -Severity 'severe' -Category 'ui'
            $uSig = Invoke-QaApi -App $app -Path '/api/updates'
            $queuedBefore = [int]$uSig.updates.queued
            Assert-Qa -Name 'updates_queue_empty_before_install_all' -Condition ($queuedBefore -eq 0) -Detail ("queued=" + $queuedBefore) -Severity 'moderate' -Category 'ui'
        } catch { Assert-Qa -Name 'synthetic_updates_available_defaults' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }

        # Put the test profile into Simple mode with onboarding dismissed so the
        # headless browser renders the Simple screen (including the gyro card).
        if ($boot) {
            $b4 = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $cfg4 = $b4.config
            $cfg4.app.onboarding = 'done'
            $cfg4.app.ui_mode = 'simple'
            $cfg4.app.ui_effects = 'on'
            $cfg4.app.ui_effect_theme = 'auto'
            $cfg4.app.ui_steam_wallpaper = $true
            $cfg4.app.ui_theme = 'light'
            [void](Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' $cfg4)
        }

        # Headless Edge: run the real JS application and check that dynamic UI rendered.
        $edge = 'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe'
        if (-not (Test-Path -LiteralPath $edge)) { $edge = 'C:\Program Files\Microsoft\Edge\Application\msedge.exe' }
        if (Test-Path -LiteralPath $edge) {
            $profile = Join-Path $app.DataDir 'edge-profile'
            $dom = & $edge --headless=new --disable-gpu --no-first-run --no-default-browser-check --user-data-dir="$profile" --virtual-time-budget=7000 --dump-dom $app.Url 2>$null | Out-String
            $hasShell = ($dom -match 'DualSense Mouse') -and ($dom -match 'screen-gamepad')
            $hasDynamic = ($dom -match 'Проверка драйвера мыши') -or ($dom -match 'Swipe-KeyPad') -or ($dom -match 'DualSense')
            Assert-Qa -Name 'edge_headless_ui_rendered' -Condition ($hasShell -and $hasDynamic -and $dom.Length -gt 5000) -Detail ("dom_len=" + $dom.Length) -Severity 'severe' -Category 'ui'
            $hasDriverCard = ($dom -match 'Проверка драйвера мыши') -or ($dom -match 'simple-driver-title')
            $hasOnboarding = ($dom -match 'onboarding') -or ($dom -match 'screen-gamepad')
            Assert-Qa -Name 'edge_headless_js_booted' -Condition ($hasDriverCard -or $hasOnboarding) -Detail '' -Severity 'severe' -Category 'ui'
            $hasRc97ClockDom = ($dom -match 'id="hdr-clock"') -and ($dom -match 'id="simple-clock-card"') -and ($dom -match 'id="simple-clock-palette"') -and ($dom -match 'data-clock-palette="green"') -and ($dom -match 'data-clock-pref="auto"') -and ($dom -match 'class="ck-digit') -and ($dom -match 'ck-seg is-on') -and ($dom -match '<option value="auto"[^>]*selected') -and ($dom -match 'data-clock-ready="1"')
            Assert-Qa -Name 'edge_rc97_clock_header_and_home_card_rendered' -Condition $hasRc97ClockDom -Detail ("hdr=" + ($dom -match 'id="hdr-clock"') + " card=" + ($dom -match 'id="simple-clock-card"') + " green=" + ($dom -match 'data-clock-palette="green"') + " digits=" + ($dom -match 'ck-digit') + " lit=" + ($dom -match 'ck-seg is-on') + " autoSel=" + ($dom -match '<option value="auto"[^>]*selected')) -Severity 'severe' -Category 'ui'
            $hasGyroCard = ($dom -match 'simple-gyro-card') -and ($dom -match 'gyro-verify') -and ($dom -match 'data-gyro-arrow') -and ($dom -match 'data-gyro-verify-hint')
            $gyroSafeSel = ($dom -match 'value="l3" selected') -or ($dom -match '<option value="l3"[^>]*selected')
            Assert-Qa -Name 'edge_simple_gyro_card_rendered' -Condition $hasGyroCard -Detail ("simple-gyro-card=" + ($dom -match 'simple-gyro-card') + " gyro-verify=" + ($dom -match 'gyro-verify') + " arrow=" + ($dom -match 'data-gyro-arrow')) -Severity 'severe' -Category 'ui'
            Assert-Qa -Name 'edge_gyro_safe_activation_selected' -Condition $gyroSafeSel -Detail '' -Severity 'moderate' -Category 'ui'
            $hasSimpleCols = ($dom -match 'simple-col-main') -and ($dom -match 'simple-col-side')
            $hasDriverFold = ($dom -match '<details class="driver-explain"') -and ($dom -match 'data-simple-action="driver-details"')
            $hasUpdFolds = ($dom -match 'upd-toolbar') -and ($dom -match 'upd-simple-more')
            Assert-Qa -Name 'edge_simple_dashboard_two_columns' -Condition ($hasSimpleCols -and $hasDriverFold -and $hasUpdFolds) -Detail ("cols=" + $hasSimpleCols + " driverFold=" + $hasDriverFold + " updSimpleMore=" + ($dom -match 'upd-simple-more') + " updToolbar=" + ($dom -match 'upd-toolbar')) -Severity 'severe' -Category 'ui'
            # 0.2.9: available-update banner + enabled "Обновить всё" button are
            # rendered (structural markers; headless Edge output encoding is not
            # reliable for Cyrillic text comparisons in PowerShell 5.1).
            $hasBanner = ($dom -match 'data-banner="update-available"') -and ($dom -match 'data-banner-action="open-updates"')
            $hasAllBtn = ($dom -match 'data-update-install-all(?![^>]*\bdisabled\b)')
            Assert-Qa -Name 'edge_update_banner_and_update_all_rendered' -Condition ($hasBanner -and $hasAllBtn) -Detail ("banner=" + $hasBanner + " allBtn=" + $hasAllBtn) -Severity 'severe' -Category 'ui'
            $hasBattCard = ($dom -match 'simple-battery-card') -and ($dom -match 'data-battery-view') -and ($dom -match 'data-battery-summary') -and ($dom -match 'data-battery-recommendation="replace"') -and ($dom -match 'data-battery-residual="78\.5"') -and ($dom -match 'data-battery-measurement="1"')
            Assert-Qa -Name 'edge_battery_card_renders_external_measurement' -Condition $hasBattCard -Detail ("card=" + ($dom -match 'simple-battery-card') + " rec=" + ($dom -match 'data-battery-recommendation="replace"')) -Severity 'severe' -Category 'ui'
            $hasLicLine = ($dom -match 'simple-license-line') -and ($dom -match 'data-license-source="none"') -and ($dom -match 'data-license-gating="off"') -and ($dom -match 'data-battery-residual-status="external"') -and ($dom -match 'data-battery-export="1"')
            Assert-Qa -Name 'edge_license_and_battery_rc2_markers' -Condition $hasLicLine -Detail ("lic=" + ($dom -match 'simple-license-line') + " exp=" + ($dom -match 'data-battery-export="1"')) -Severity 'severe' -Category 'ui'
            $hasRc3Simple = ($dom -match 'id="hdr-daypart"') -and ($dom -match 'data-daypart="(morning|day|evening|night)"') -and ($dom -match 'data-slot="([0-9]|1[01])"') -and ($dom -match 'fx-under') -and ($dom -match 'fx-over') -and ($dom -match 'data-fx="(snow|none)"') -and ($dom -match 'simple-gamepad-card') -and ($dom -match 'simple-pad-wrap') -and ($dom -match 'simple-pad-shape-seg') -and ($dom -match 'pad-photo') -and ($dom -match 'data-source="cross"') -and ($dom -match 'data-find-gamepad="1"') -and ($dom -match 'data-simple-effects="on"')
            Assert-Qa -Name 'edge_rc3_daypart_snow_gamepad_rendered' -Condition $hasRc3Simple -Detail ("daypart=" + ($dom -match 'data-daypart="') + " fx=" + ($dom -match 'data-fx="') + " pad=" + ($dom -match 'simple-gamepad-card') + " find=" + ($dom -match 'data-find-gamepad="1"')) -Severity 'severe' -Category 'ui'
            $hasRc4Simple = ($dom -match 'class="daypart-scene"') -and ($dom -match 'data-scene="[a-z-]+"') -and ($dom -match 'data-scene-index="([0-9]|1[01])"') -and ($dom -match 'data-fx-theme="auto"') -and ($dom -match 'id="simple-effect-theme"') -and ($dom -match 'data-simple-steam-wallpaper') -and ($dom -match 'data-steam-wallpaper="(on|empty)"') -and ($dom -match 'data-battery-reminder="(ok|due)"') -and ($dom -match 'data-battery-history="1"')
            Assert-Qa -Name 'edge_rc4_scenes_steam_battery_rendered' -Condition $hasRc4Simple -Detail ("scene=" + ($dom -match 'daypart-scene') + " steam=" + ($dom -match 'data-steam-wallpaper=') + " hist=" + ($dom -match 'data-battery-history=')) -Severity 'severe' -Category 'ui'
            $hasRc5Simple = ($dom -match 'id="hdr-theme-seg"') -and ($dom -match 'data-theme-pref="light"') -and ($dom -match 'data-hdr-theme="light"[^>]*aria-pressed="true"') -and ($dom -match 'data-theme="light"') -and ($dom -match 'simple-effects-seg') -and ($dom -match 'simple-extra') -and ($dom -match 'data-simple-steam-wallpaper')
            Assert-Qa -Name 'edge_rc5_theme_toggle_and_simple_reorg_rendered' -Condition $hasRc5Simple -Detail ("pref=" + ($dom -match 'data-theme-pref="') + " lightActive=" + ($dom -match 'data-hdr-theme="light"[^>]*aria-pressed="true"')) -Severity 'severe' -Category 'ui'
            $hasRc6Simple = ($dom -match 'data-steam-wallpaper="on"') -and ($dom -match 'data-steam-appid="4162040"') -and ($dom -match 'class="fx-wallpaper is-on"') -and ($dom -match 'id="simple-steam-preview"(?![^>]*\bhidden\b)') -and ($dom -match 'data-appid="4162040"') -and ($dom -match 'steam-preview-name')
            Assert-Qa -Name 'edge_rc6_steam_wallpaper_and_preview_rendered' -Condition $hasRc6Simple -Detail ("state=" + ($dom -match 'data-steam-wallpaper="[a-z]+"') + " wpOn=" + ($dom -match 'fx-wallpaper is-on') + " preview=" + ($dom -match 'steam-preview')) -Severity 'severe' -Category 'ui'
            # RC9.7: real-browser check of the 7-segment clock: digits lit, auto palette
            # resolves silver in the dark theme and green in the light theme, and the
            # Home card palette select applies amber immediately (then restores auto).
            try {
                $clockExpr = @'
(async function(){
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const de = document.documentElement;
  const adv = document.querySelector('#ui-mode-switch [data-ui-mode="advanced"]'); if (adv) { adv.click(); await sleep(500); }
  const navSys = document.querySelector('#nav [data-nav="system"]'); if (navSys) { navSys.click(); await sleep(700); }
  const tabLook = document.querySelector('#sys-tab-look'); if (tabLook) { tabLook.click(); await sleep(700); }
  const hdr = document.getElementById('hdr-clock');
  const card = document.getElementById('sys-clock');
  const sel = document.getElementById('sys-clock-palette');
  const out = {};
  out.theme = de.dataset.theme || '';
  out.prefAuto = de.dataset.clockPref || '';
  out.resolvedAuto = de.dataset.clockPalette || '';
  out.hdrDigits = hdr ? hdr.querySelectorAll('.ck-digit').length : 0;
  out.hdrOn = hdr ? hdr.querySelectorAll('.ck-seg.is-on').length : 0;
  out.cardDigits = card ? card.querySelectorAll('.ck-digit').length : 0;
  out.cardOn = card ? card.querySelectorAll('.ck-seg.is-on').length : 0;
  out.clockText = hdr ? (hdr.dataset.clockText || '') : '';
  out.hdrAria = hdr ? (hdr.getAttribute('aria-label') || '') : '';
  out.hdrDay = hdr && hdr.querySelector('[data-clock-day]') ? hdr.querySelector('[data-clock-day]').textContent : '';
  out.cardDay = card && card.querySelector('[data-clock-day]') ? card.querySelector('[data-clock-day]').textContent : '';
  out.hdrRect = hdr ? [Math.round(hdr.getBoundingClientRect().width), Math.round(hdr.getBoundingClientRect().height)] : [0, 0];
  out.cardRect = card ? [Math.round(card.getBoundingClientRect().width), Math.round(card.getBoundingClientRect().height)] : [0, 0];
  out.selValue = sel ? sel.value : '';
  out.hint = (document.getElementById('sys-clock-palette-note') || {}).textContent || '';
  const darkBtn = document.querySelector('#hdr-theme-seg [data-hdr-theme="dark"]');
  if (darkBtn) { darkBtn.click(); await sleep(450); }
  out.dark = { theme: de.dataset.theme || '', resolved: de.dataset.clockPalette || '', hdr: hdr ? hdr.dataset.clockPalette : '', card: card ? card.dataset.clockPalette : '' };
  const lightBtn = document.querySelector('#hdr-theme-seg [data-hdr-theme="light"]');
  if (lightBtn) { lightBtn.click(); await sleep(450); }
  out.light = { theme: de.dataset.theme || '', resolved: de.dataset.clockPalette || '' };
  if (sel) { sel.value = 'amber'; sel.dispatchEvent(new Event('change', { bubbles: true })); await sleep(350); }
  out.amber = { pref: de.dataset.clockPref || '', resolved: de.dataset.clockPalette || '', hdr: hdr ? hdr.dataset.clockPalette : '', card: card ? card.dataset.clockPalette : '' };
  if (sel) { sel.value = 'auto'; sel.dispatchEvent(new Event('change', { bubbles: true })); await sleep(350); }
  out.restored = { pref: de.dataset.clockPref || '', resolved: de.dataset.clockPalette || '', sel: sel ? sel.value : '' };
  return JSON.stringify(out);
})()
'@
                $clk = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 3500 -Expression $clockExpr).Value | ConvertFrom-Json
                $clkDigitsOk = ([int]$clk.hdrDigits -eq 6) -and ([int]$clk.cardDigits -eq 6) -and ([int]$clk.hdrOn -ge 8) -and ([int]$clk.cardOn -ge 8) -and ([string]$clk.clockText -match '^\d{6}$') -and ([string]$clk.hdrAria -match '\d\d:\d\d:\d\d') -and (-not [string]::IsNullOrWhiteSpace([string]$clk.hdrDay)) -and (-not [string]::IsNullOrWhiteSpace([string]$clk.cardDay)) -and ([int]$clk.hdrRect[0] -gt 40) -and ([int]$clk.cardRect[0] -gt 120) -and ([string]$clk.selValue -eq 'auto') -and (-not [string]::IsNullOrWhiteSpace([string]$clk.hint))
                $clkAutoOk = ([string]$clk.theme -eq 'light') -and ([string]$clk.prefAuto -eq 'auto') -and ([string]$clk.resolvedAuto -eq 'green') -and ([string]$clk.dark.theme -eq 'dark') -and ([string]$clk.dark.resolved -eq 'silver') -and ([string]$clk.dark.hdr -eq 'silver') -and ([string]$clk.dark.card -eq 'silver') -and ([string]$clk.light.theme -eq 'light') -and ([string]$clk.light.resolved -eq 'green')
                $clkManualOk = ([string]$clk.amber.pref -eq 'amber') -and ([string]$clk.amber.resolved -eq 'amber') -and ([string]$clk.amber.hdr -eq 'amber') -and ([string]$clk.amber.card -eq 'amber') -and ([string]$clk.restored.pref -eq 'auto') -and ([string]$clk.restored.resolved -eq 'green') -and ([string]$clk.restored.sel -eq 'auto')
                Assert-Qa -Name 'edge_cdp_rc97_clock_digits_auto_theme_and_palette_switch' -Condition ($clkDigitsOk -and $clkAutoOk -and $clkManualOk) -Detail ("digits=" + $clk.hdrDigits + "/" + $clk.cardDigits + " on=" + $clk.hdrOn + "/" + $clk.cardOn + " text=" + $clk.clockText + " aria=" + ([string]$clk.hdrAria).Length + " rect=" + ($clk.hdrRect -join 'x') + "/" + ($clk.cardRect -join 'x') + " lightAuto=" + $clk.resolvedAuto + " darkAuto=" + $clk.dark.resolved + " amber=" + $clk.amber.hdr + "/" + $clk.amber.card + " restored=" + $clk.restored.pref + "/" + $clk.restored.resolved) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'edge_cdp_rc97_clock_digits_auto_theme_and_palette_switch' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }
            # 0.2.11: unified phosphor clock — geometry (digit breathing + compact date gap),
            # no second colour on seconds across all palettes (incl. violet), Straight | Lean
            # mutually exclusive toggle, per-marker custom colours, Apply to all, Reset, persistence.
            $clockTunePre = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const q = s => document.querySelector(s);
  const setColor = (el, value) => { el.value = value; el.dispatchEvent(new Event('input', { bubbles: true })); el.dispatchEvent(new Event('change', { bubbles: true })); };
  const boot = async () => { try { const t = sessionStorage.getItem('dsm_token') || ''; return await (await fetch('/api/bootstrap', { headers: { 'X-DSM-Token': t }, cache: 'no-store', credentials: 'omit' })).json(); } catch (_) { return null; } };
  (async () => {
    const out = { error: null };
    try {
      const adv = q('#ui-mode-switch [data-ui-mode="advanced"]'); if (adv) { adv.click(); await sleep(500); }
      const nav = q('#nav [data-nav="system"]'); if (nav) nav.click();
      await sleep(700);
      const tab = q('#sys-tab-look'); if (tab) { tab.click(); await sleep(700); }
      const lightBtn = q('#hdr-theme-seg [data-hdr-theme="light"]'); if (lightBtn) { lightBtn.click(); await sleep(350); }
      const host = q('#sys-look-card'), card = q('#sys-clock');
      const controls = host ? host.querySelector('[data-clock-controls="sys"]') : null;
      out.controls = !!controls;
      out.paletteOptions = controls ? [...controls.querySelectorAll('[data-clock-palette-select] option')].map(o => o.value) : [];
      const leanBtn = controls ? controls.querySelector('button[data-clock-lean="lean"]') : null;
      const straightBtn = controls ? controls.querySelector('button[data-clock-lean="straight"]') : null;
      out.leanButtons = controls ? [...controls.querySelectorAll('button[data-clock-lean]')].map(b => b.dataset.clockLean) : [];
      out.initialLean = card ? card.dataset.clockLean : '';
      const rects = [...card.querySelectorAll('.ck-digit')].map(e => e.getBoundingClientRect());
      const dWrap = card.querySelector('.dsm-clock-digits').getBoundingClientRect();
      const eRect = card.querySelector('.dsm-clock-extra').getBoundingClientRect();
      const cRect = card.getBoundingClientRect();
      out.digitGap = +(rects[1].left - rects[0].right).toFixed(2);
      out.groupGap = +(rects[2].left - rects[1].right).toFixed(2);
      out.between = +(eRect.left - dWrap.right).toFixed(2);
      out.cardW = Math.round(cRect.width);
      out.leftPad = Math.round(dWrap.left - cRect.left);
      out.rightPad = Math.round(cRect.right - eRect.right);
      const sel = controls.querySelector('[data-clock-palette-select]');
      const colorOf = s => { const e = card.querySelector(s); return e ? getComputedStyle(e).backgroundColor : ''; };
      const segColor = n => { const e = card.querySelector('.ck-digit[data-ck-digit="' + n + '"] .ck-seg.is-on'); return e ? getComputedStyle(e, '::after').backgroundColor : ''; };
      const combos = {};
      for (const p of ['silver', 'green', 'neon', 'amber', 'ice', 'red']) {
        sel.value = p; sel.dispatchEvent(new Event('change', { bubbles: true })); await sleep(160);
        const d0 = segColor(0), sec = segColor(4), colon = colorOf('.ck-colon i');
        combos[p] = { d0: d0, sec: sec, colon: colon, resolved: card.dataset.clockPalette, uniform: (d0 === sec && d0 === colon) };
      }
      out.combos = combos;
      const presets = {};
      for (const p of ['violet', 'sunset', 'aurora']) {
        sel.value = p; sel.dispatchEvent(new Event('change', { bubbles: true })); await sleep(180);
        const inputs = [...controls.querySelectorAll('[data-clock-color]')];
        presets[p] = {
          resolved: card.dataset.clockPalette,
          vals: inputs.map(i => i.value.toLowerCase()),
          srcs: inputs.map(i => i.dataset.clockSource),
          d0: segColor(0), min: segColor(2), sec: segColor(4), colon: colorOf('.ck-colon i'),
          day: getComputedStyle(card.querySelector('.dsm-clock-day')).color,
          date: getComputedStyle(card.querySelector('.dsm-clock-date')).color
        };
      }
      out.presets = presets;
      sel.value = 'auto'; sel.dispatchEvent(new Event('change', { bubbles: true })); await sleep(180);
      out.autoResolved = card.dataset.clockPalette;
      straightBtn.click(); await sleep(200);
      out.straight = { root: card.dataset.clockLean, html: document.documentElement.dataset.clockLean, straightPressed: straightBtn.getAttribute('aria-pressed'), leanPressed: leanBtn.getAttribute('aria-pressed'), transform: getComputedStyle(card.querySelector('.ck-digit')).transform };
      await sleep(750); const bS = await boot(); out.savedLeanOff = bS ? bS.config.app.clock_lean : null;
      leanBtn.click(); await sleep(200);
      out.lean = { root: card.dataset.clockLean, html: document.documentElement.dataset.clockLean, straightPressed: straightBtn.getAttribute('aria-pressed'), leanPressed: leanBtn.getAttribute('aria-pressed'), transform: getComputedStyle(card.querySelector('.ck-digit')).transform };
      await sleep(750); const bL = await boot(); out.savedLeanOn = bL ? bL.config.app.clock_lean : null;
      const d0Input = controls.querySelector('[data-clock-color="d0"]');
      setColor(d0Input, '#ff00aa'); await sleep(180);
      out.d0Color = segColor(0); out.d0Source = d0Input.dataset.clockSource;
      const allInput = controls.querySelector('[data-clock-color-all]');
      allInput.value = '#00c8ff'; allInput.dispatchEvent(new Event('input', { bubbles: true })); await sleep(80);
      controls.querySelector('[data-clock-apply-all]').click(); await sleep(240);
      out.allValues = [...controls.querySelectorAll('[data-clock-color]')].map(i => ({ k: i.dataset.clockColor, v: i.value.toLowerCase(), src: i.dataset.clockSource }));
      out.allVars = { d0: card.style.getPropertyValue('--ck-u0'), d5: card.style.getPropertyValue('--ck-u5'), sep: card.style.getPropertyValue('--ck-usep'), day: card.style.getPropertyValue('--ck-uday'), date: card.style.getPropertyValue('--ck-udate') };
      out.allComputed = { d0: segColor(0), sec: segColor(4), colon: colorOf('.ck-colon i'), day: getComputedStyle(card.querySelector('.dsm-clock-day')).color, date: getComputedStyle(card.querySelector('.dsm-clock-date')).color };
      await sleep(780); const bA = await boot(); out.savedAll = bA ? { palette: bA.config.app.clock_palette, d0: bA.config.app.clock_colors.d0, day: bA.config.app.clock_colors.day, date: bA.config.app.clock_colors.date, sep: bA.config.app.clock_colors.separators } : null;
      controls.querySelector('[data-clock-reset-colors]').click(); await sleep(240);
      out.resetValues = [...controls.querySelectorAll('[data-clock-color]')].map(i => i.value.toLowerCase());
      out.resetCustom = [...controls.querySelectorAll('[data-clock-color]')].filter(i => i.dataset.clockSource === 'custom').length;
      out.resetVars = { d0: card.style.getPropertyValue('--ck-u0'), day: card.style.getPropertyValue('--ck-uday') };
      await sleep(780); const bR = await boot(); out.savedReset = bR ? bR.config.app.clock_colors : null;
    } catch (e) { out.error = String(e && e.message || e); }
    window.__clockTuneResult = JSON.stringify(out);
    res(window.__clockTuneResult);
  })();
})
'@
            try {
                $ct = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 3600 -PreExpression $clockTunePre -Expression 'window.__clockTuneResult || "{}"').Value | ConvertFrom-Json
                $ctBtns = ((@($ct.leanButtons) -join ',') -eq 'straight,lean') -and ($ct.initialLean -eq 'lean')
                $ctGeo = ([double]$ct.digitGap -ge 5.0) -and ([double]$ct.groupGap -ge 30.0) -and ([double]$ct.between -ge 16.0) -and ([double]$ct.between -le 34.0) -and ([int]$ct.cardW -le 582) -and ([math]::Abs([int]$ct.leftPad - [int]$ct.rightPad) -le 3)
                $ctPalettes = $true; $ctPalDetail = @()
                foreach ($p in @('silver', 'green', 'neon', 'amber', 'ice', 'red')) {
                    $c = $ct.combos.$p
                    $okP = ($null -ne $c) -and ($c.resolved -eq $p) -and ($c.uniform -eq $true) -and (-not [string]::IsNullOrWhiteSpace([string]$c.d0))
                    if (-not $okP) { $ctPalettes = $false }
                    $ctPalDetail += ($p + '=' + $c.resolved + '/' + $c.uniform)
                }
                $ctOpts = (@($ct.paletteOptions) -join ',') -eq 'auto,silver,green,neon,amber,ice,red,violet,sunset,aurora'
                # Saved signature presets: violet (approved pink/violet/cyan), sunset (dark
                # theme), aurora (light theme). Exact marker values + computed colours.
                $ctPresetSpecs = @(
                    @{ id = 'violet'; vals = '#ff7ad9,#ff7ad9,#c9a2ff,#c9a2ff,#7be7ff,#7be7ff,#e2d0ff,#ffd1f3,#9fe8ff'; d0 = 'rgb(255, 122, 217)'; min = 'rgb(201, 162, 255)'; sec = 'rgb(123, 231, 255)'; colon = 'rgb(226, 208, 255)'; day = 'rgb(255, 209, 243)'; date = 'rgb(159, 232, 255)' },
                    @{ id = 'sunset'; vals = '#ff8f5c,#ff8f5c,#ff5f9e,#ff5f9e,#ffd166,#ffd166,#ffb38a,#ffe0d2,#ffc37a'; d0 = 'rgb(255, 143, 92)'; min = 'rgb(255, 95, 158)'; sec = 'rgb(255, 209, 102)'; colon = 'rgb(255, 179, 138)'; day = 'rgb(255, 224, 210)'; date = 'rgb(255, 195, 122)' },
                    @{ id = 'aurora'; vals = '#5eead4,#5eead4,#38bdf8,#38bdf8,#a78bfa,#a78bfa,#99f6e4,#d7fff8,#7dd3fc'; d0 = 'rgb(94, 234, 212)'; min = 'rgb(56, 189, 248)'; sec = 'rgb(167, 139, 250)'; colon = 'rgb(153, 246, 228)'; day = 'rgb(215, 255, 248)'; date = 'rgb(125, 211, 252)' }
                )
                $ctPresetsOk = $true; $ctPresetDetail = @()
                foreach ($spec in $ctPresetSpecs) {
                    $prop = $ct.presets.PSObject.Properties[$spec.id]
                    $pr = if ($prop) { $prop.Value } else { $null }
                    $srcOk = ($null -ne $pr) -and (@($pr.srcs).Count -eq 9) -and (@($pr.srcs | Where-Object { $_ -ne 'palette' }).Count -eq 0)
                    $okPr = ($null -ne $pr) -and ($pr.resolved -eq $spec.id) -and ((@($pr.vals) -join ',') -eq $spec.vals) -and $srcOk -and ($pr.d0 -eq $spec.d0) -and ($pr.min -eq $spec.min) -and ($pr.sec -eq $spec.sec) -and ($pr.colon -eq $spec.colon) -and ($pr.day -eq $spec.day) -and ($pr.date -eq $spec.date)
                    if (-not $okPr) { $ctPresetsOk = $false }
                    $ctPresetDetail += ($spec.id + '=' + $okPr)
                }
                $ctStraight = ($ct.straight.root -eq 'straight') -and ($ct.straight.html -eq 'straight') -and ($ct.straight.straightPressed -eq 'true') -and ($ct.straight.leanPressed -eq 'false') -and ($ct.straight.transform -eq 'none') -and ($ct.savedLeanOff -eq $false)
                $ctLean = ($ct.lean.root -eq 'lean') -and ($ct.lean.html -eq 'lean') -and ($ct.lean.straightPressed -eq 'false') -and ($ct.lean.leanPressed -eq 'true') -and ([string]$ct.lean.transform -ne 'none') -and ($ct.savedLeanOn -eq $true)
                $ctD0 = ($ct.d0Color -eq 'rgb(255, 0, 170)') -and ($ct.d0Source -eq 'custom')
                $allExpected = @('d0','d1','d2','d3','d4','d5','separators','day','date')
                $ctAllInputs = (@($ct.allValues).Count -eq 9) -and (@($ct.allValues | Where-Object { $_.v -eq '#00c8ff' -and $_.src -eq 'custom' }).Count -eq 9)
                $ctAllVars = ($ct.allVars.d0 -eq '#00c8ff') -and ($ct.allVars.d5 -eq '#00c8ff') -and ($ct.allVars.sep -eq '#00c8ff') -and ($ct.allVars.day -eq '#00c8ff') -and ($ct.allVars.date -eq '#00c8ff')
                $ctAllCalc = ($ct.allComputed.d0 -eq 'rgb(0, 200, 255)') -and ($ct.allComputed.sec -eq 'rgb(0, 200, 255)') -and ($ct.allComputed.colon -eq 'rgb(0, 200, 255)') -and ($ct.allComputed.day -eq 'rgb(0, 200, 255)') -and ($ct.allComputed.date -eq 'rgb(0, 200, 255)')
                $ctSavedAll = ($ct.savedAll.palette -eq 'auto') -and ($ct.savedAll.d0 -eq '#00c8ff') -and ($ct.savedAll.day -eq '#00c8ff') -and ($ct.savedAll.date -eq '#00c8ff') -and ($ct.savedAll.sep -eq '#00c8ff')
                $ctReset = ((@($ct.resetValues) -join ',') -eq '#8dffae,#8dffae,#8dffae,#8dffae,#8dffae,#8dffae,#8dffae,#c4ffda,#6fbf92') -and ([int]$ct.resetCustom -eq 0) -and ($ct.resetVars.d0 -eq '#8dffae') -and ($ct.resetVars.day -eq '#c4ffda') -and ([int]$ct.resetCustom -eq 0) -and ([string]::IsNullOrEmpty([string]$ct.savedReset.d0)) -and ([string]::IsNullOrEmpty([string]$ct.savedReset.day))
                $ctOk = ($null -eq $ct.error) -and ($ct.controls -eq $true) -and $ctBtns -and $ctGeo -and $ctPalettes -and $ctPresetsOk -and $ctOpts -and $ctStraight -and $ctLean -and $ctD0 -and $ctAllInputs -and $ctAllVars -and $ctAllCalc -and $ctSavedAll -and $ctReset
                Assert-Qa -Name 'edge_cdp_rc98_clock_phosphor_geometry_palettes_lean_colors' -Condition $ctOk -Detail ("geo=" + $ct.digitGap + "/" + $ct.groupGap + "/" + $ct.between + " card=" + $ct.cardW + " pads=" + $ct.leftPad + "/" + $ct.rightPad + " opts=" + $ctOpts + " palettes=" + ($ctPalDetail -join ',') + " presets=" + ($ctPresetDetail -join ',') + " straight=" + $ctStraight + " lean=" + $ctLean + " d0=" + $ct.d0Color + " allInputs=" + $ctAllInputs + " allVars=" + $ctAllVars + " allCalc=" + $ctAllCalc + " savedAll=" + $ctSavedAll + " reset=" + $ctReset + " err=" + $ct.error) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'edge_cdp_rc98_clock_phosphor_geometry_palettes_lean_colors' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }

            # 0.2.11: big clock window moved to Settings -> Appearance; Simple keeps compact
            # controls only; a focused select keeps its single chevron in light theme; the
            # Audio "choose file" button is usable before any source is loaded.
            $uiMiscPre = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const adv = document.querySelector('#ui-mode-switch [data-ui-mode="advanced"]'); if (adv) { adv.click(); await sleep(500); }
  const simpleBtn = document.querySelector('#ui-mode-switch [data-ui-mode="simple"]'); if (simpleBtn) { simpleBtn.click(); await sleep(900); }
  res(1);
})
'@
            $uiMiscExpr = @'
(async function(){
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const q = s => document.querySelector(s);
  const out = {};
  const sc = q('#simple-clock-card');
  out.simple = { active: (q('.screen.is-active') || {}).id || '', card: !!sc, big: !!q('#simple-clock'), controls: !!q('#simple-clock-card [data-clock-controls="simple"]'), hint: sc ? ((sc.querySelector('.card-desc') || {}).textContent || '') : '' };
  const adv = q('#ui-mode-switch [data-ui-mode="advanced"]'); if (adv) { adv.click(); await sleep(600); }
  const nav = q('#nav [data-nav="system"]'); if (nav) { nav.click(); await sleep(700); }
  const tab = q('#sys-tab-look'); if (tab) { tab.click(); await sleep(700); }
  const lightBtn = q('#hdr-theme-seg [data-hdr-theme="light"]'); if (lightBtn) { lightBtn.click(); await sleep(400); }
  const clock = q('#sys-clock'), sel = q('#sys-clock-palette');
  if (sel && !sel.disabled) { sel.focus(); await sleep(80); }
  const cs = sel ? getComputedStyle(sel) : null;
  out.clock = { hasClock: !!clock, digits: clock ? clock.querySelectorAll('.ck-digit').length : 0, on: clock ? clock.querySelectorAll('.ck-seg.is-on').length : 0, w: clock ? Math.round(clock.getBoundingClientRect().width) : 0, day: clock && clock.querySelector('[data-clock-day]') ? clock.querySelector('[data-clock-day]').textContent : '', selValue: sel ? sel.value : '', focused: document.activeElement === sel, repeat: cs ? cs.backgroundRepeat : '', size: cs ? cs.backgroundSize : '', theme: document.documentElement.dataset.theme || '' };
  const audioNav = q('#nav [data-nav="audio"]'); if (audioNav) { audioNav.click(); await sleep(900); }
  const pick = q('#screen-audio [data-audio-pick]'), file = q('#screen-audio [data-audio-file]');
  out.audio = { active: (q('.screen.is-active') || {}).id || '', pick: !!pick, pickDisabled: pick ? pick.disabled : null, accept: file ? (file.getAttribute('accept') || '') : '', loaded: (q('#screen-audio [data-audio-out="name"]') || {}).textContent || '' };
  // Restore Simple mode so the tests that follow see the same default surface as before.
  const backSimple = q('#ui-mode-switch [data-ui-mode="simple"]'); if (backSimple) { backSimple.click(); await sleep(500); }
  return JSON.stringify(out);
})()
'@
            try {
                $misc = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 4300 -PreExpression $uiMiscPre -Expression $uiMiscExpr).Value | ConvertFrom-Json
                $clockMoveOk = ($misc.simple.active -eq 'screen-simple') -and ($misc.simple.card -eq $true) -and ($misc.simple.big -eq $false) -and ($misc.simple.controls -eq $true) -and ([string]$misc.simple.hint -match 'Оформление') -and ($misc.clock.hasClock -eq $true) -and ([int]$misc.clock.digits -eq 6) -and ([int]$misc.clock.on -ge 8) -and ([int]$misc.clock.w -ge 450) -and (-not [string]::IsNullOrWhiteSpace([string]$misc.clock.day)) -and ([string]$misc.clock.selValue -eq 'auto') -and ([string]$misc.clock.theme -eq 'light')
                Assert-Qa -Name 'edge_cdp_0211_clock_big_window_in_settings_and_compact_simple' -Condition $clockMoveOk -Detail ("simple=" + $misc.simple.active + "/big=" + $misc.simple.big + "/controls=" + $misc.simple.controls + " bigClock=" + $misc.clock.hasClock + " digits=" + $misc.clock.digits + "/" + $misc.clock.on + " w=" + $misc.clock.w + " day=" + [string]$misc.clock.day) -Severity 'severe' -Category 'ui'
                $selFocusOk = ($misc.clock.focused -eq $true) -and ([string]$misc.clock.repeat -eq 'no-repeat') -and ([string]$misc.clock.size -match '^12px') -and ([string]$misc.clock.theme -eq 'light')
                Assert-Qa -Name 'edge_cdp_0211_light_select_focus_single_chevron' -Condition $selFocusOk -Detail ("focused=" + $misc.clock.focused + " repeat=" + [string]$misc.clock.repeat + " size=" + [string]$misc.clock.size + " theme=" + [string]$misc.clock.theme) -Severity 'severe' -Category 'ui'
                $audioPickOk = ($misc.audio.active -eq 'screen-audio') -and ($misc.audio.pick -eq $true) -and ($misc.audio.pickDisabled -eq $false) -and ([string]$misc.audio.accept -match '\.wav') -and ([string]$misc.audio.accept -match '\.mid')
                Assert-Qa -Name 'edge_cdp_0211_audio_pick_enabled_before_load' -Condition $audioPickOk -Detail ("active=" + $misc.audio.active + " pick=" + $misc.audio.pick + " disabled=" + $misc.audio.pickDisabled + " accept=" + [string]$misc.audio.accept + " loaded=" + [string]$misc.audio.loaded) -Severity 'severe' -Category 'audio'
            } catch { Assert-Qa -Name 'edge_cdp_0211_clock_big_window_in_settings_and_compact_simple' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }
            try { $cfgMiscRestore = (Invoke-QaApi -App $app -Path '/api/bootstrap').config; $cfgMiscRestore.app.ui_mode = 'simple'; [void](Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $cfgMiscRestore) } catch {}

            # 0.2.11: the secret code on the About screen (↑↑↓↓←→←→△) unlocks the
            # custom wallpaper immediately: the first 8 presses stay locked, the
            # final Triangle unlocks and shows the About confirmation note.
            $wpSecretPre = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const token = sessionStorage.getItem('dsm_token') || '';
  const api = async (path, method, body) => { const r = await fetch(path, { method: method || 'GET', headers: Object.assign({ 'X-DSM-Token': token }, body ? { 'Content-Type': 'application/json' } : {}), body: body ? JSON.stringify(body) : undefined, cache: 'no-store', credentials: 'omit' }); return r.json(); };
  const link = async pressed => api('/api/dev/link', 'POST', { display: { connected: true, has_state: true, full_mode: true, transport: 'usb', controller_kind: 'dualsense' }, live: { has_state: true, full: true, pressed: pressed } });
  await api('/api/dev/wallpaper', 'POST', { reset: true });
  await link([]);
  const nav = document.querySelector('#nav [data-nav="about"]'); if (nav) nav.click();
  await sleep(1000);
  const seq = ['dpad_up','dpad_up','dpad_down','dpad_down','dpad_left','dpad_right','dpad_left','dpad_right','triangle'];
  for (let i = 0; i < 8; i++) { await link([seq[i]]); await sleep(180); await link([]); await sleep(140); }
  const mid = await api('/api/wallpaper/status');
  await link([seq[8]]); await sleep(180); await link([]); await sleep(140);
  await sleep(900);
  const st = await api('/api/wallpaper/status');
  const note = document.getElementById('about-unlock-note');
  window.__wpSecret = JSON.stringify({ active: (document.querySelector('.screen.is-active') || {}).id || '', midUnlocked: mid.wallpaper.unlocked, unlocked: st.wallpaper.unlocked, secret: st.wallpaper.secret_unlocked, noteHidden: note ? note.hidden : null, note: note ? note.textContent : '' });
  res(1);
})
'@
            try {
                $wpSec = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 4300 -PreExpression $wpSecretPre -Expression 'window.__wpSecret || "{}"').Value | ConvertFrom-Json
                $wpSecOk = ($wpSec.active -eq 'screen-about') -and ($wpSec.midUnlocked -eq $false) -and ($wpSec.unlocked -eq $true) -and ($wpSec.secret -eq $true) -and ($wpSec.noteHidden -eq $false) -and (-not [string]::IsNullOrWhiteSpace([string]$wpSec.note))
                Assert-Qa -Name 'edge_cdp_0211_about_secret_code_unlocks_wallpaper' -Condition $wpSecOk -Detail ("active=" + $wpSec.active + " mid=" + $wpSec.midUnlocked + " unlocked=" + $wpSec.unlocked + " secret=" + $wpSec.secret + " note=" + $wpSec.noteHidden + "/" + ([string]$wpSec.note).Length) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'edge_cdp_0211_about_secret_code_unlocks_wallpaper' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }
            # 0.2.10-beta-rc6: exact 390x844 viewport via CDP (no horizontal
            # overflow, theme switch inside viewport, wallpaper/effects layers
            # never intercept clicks on card text, live preview visible).
            try {
                $cdpExpr = @'
JSON.stringify((function(){
  const de = document.documentElement, b = document.body;
  const vw = window.innerWidth;
  const seg = document.getElementById('hdr-theme-seg');
  const sr = seg ? seg.getBoundingClientRect() : null;
  const cs = el => el ? getComputedStyle(el) : null;
  const app = document.querySelector('.app');
  const over = document.getElementById('fx-over');
  const under = document.getElementById('fx-under');
  const wall = document.getElementById('fx-wallpaper');
  const segBtn = document.querySelector('#hdr-theme-seg .seg-btn');
  const sbr = segBtn ? segBtn.getBoundingClientRect() : null;
  const hitSeg = (sbr && sbr.width > 0) ? document.elementFromPoint(sbr.left + sbr.width / 2, sbr.top + sbr.height / 2) : null;
  const preview = document.querySelector('.steam-preview:not([hidden])');
  const firstCard = document.querySelector('.screen.is-active .card');
  const firstBanner = document.querySelector('#banners .banner');
  const tops = [firstCard, firstBanner].filter(Boolean).map(el => Math.round(el.getBoundingClientRect().top)).filter(t => t > 0);
  let hitCard = null;
  let hitProbe = null;
  const activeCards = [...document.querySelectorAll('.screen.is-active .card')].filter(c => { const r = c.getBoundingClientRect(); return r.width > 20 && r.height > 20; });
  if (activeCards.length) {
    let target = activeCards.find(c => { const r = c.getBoundingClientRect(); return r.bottom > 16 && r.top < innerHeight - 16 && r.right > 16 && r.left < vw - 16; });
    if (!target) { target = activeCards[0]; try { target.scrollIntoView({ block: 'center' }); } catch (_) {} }
    const r = target.getBoundingClientRect();
    const px = Math.min(vw - 2, Math.max(2, r.left + 14));
    const py = Math.min(innerHeight - 2, Math.max(2, r.top + 14));
    hitProbe = { px: Math.round(px), py: Math.round(py), top: Math.round(r.top), left: Math.round(r.left), ih: window.innerHeight };
    if (px >= 0 && py >= 0 && px < vw && py < window.innerHeight) hitCard = document.elementFromPoint(px, py);
  }
  return {
    innerWidth: vw, innerHeight: window.innerHeight,
    scrollWidth: Math.max(de.scrollWidth, b.scrollWidth),
    bodyScrollWidth: b.scrollWidth,
    firstCardTop: tops.length ? Math.min.apply(null, tops) : null,
    themeSegLeft: sr ? Math.round(sr.left) : null,
    themeSegRight: sr ? Math.round(sr.right) : null,
    appZ: cs(app) ? cs(app).zIndex : null,
    fxOverZ: cs(over) ? cs(over).zIndex : null,
    fxOverPointer: cs(over) ? cs(over).pointerEvents : null,
    fxUnderPointer: cs(under) ? cs(under).pointerEvents : null,
    wallpaperOn: !!(wall && wall.classList.contains('is-on')),
    wallpaperPointer: cs(wall) ? cs(wall).pointerEvents : null,
    hitSegInApp: !!(hitSeg && hitSeg.closest('.app')),
    hitSegTag: hitSeg ? (hitSeg.tagName + (hitSeg.id ? '#' + hitSeg.id : '')) : null,
    hitCardInApp: !!(hitCard && hitCard.closest('.app')),
    hitCardTag: hitCard ? (hitCard.tagName + '.' + String(hitCard.className || '').split(' ')[0]) : null,
    hitProbe: hitProbe,
    steamPreviewVisible: !!preview,
    steamState: de.dataset.steamWallpaper || '',
    activeScreen: (document.querySelector('.screen.is-active') || {}).id || ''
  };
})())
'@
                $mobile = Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 390 -Height 844 -WaitMs 3500 -Expression $cdpExpr
                $m = $mobile.Value | ConvertFrom-Json
                $mobileOk = ([int]$m.innerWidth -eq 390) -and ([int]$m.scrollWidth -le 390) -and ($null -ne $m.themeSegLeft) -and ([int]$m.themeSegLeft -ge 0) -and ([int]$m.themeSegRight -le 390) -and ($null -ne $m.firstCardTop) -and ([int]$m.firstCardTop -le 340)
                Assert-Qa -Name 'edge_cdp_mobile_390_no_horizontal_overflow' -Condition $mobileOk -Detail ("inner=" + $m.innerWidth + " scroll=" + $m.scrollWidth + " seg=" + $m.themeSegLeft + ".." + $m.themeSegRight + " firstCardTop=" + $m.firstCardTop) -Severity 'severe' -Category 'ui'
                # RC9.4: particles float above the app (z-index 40, pointer-events:none)
                # so they are visible over the top bar/sidebar while clicks still hit the app.
                $layersOk = ($m.hitSegInApp -eq $true) -and ($m.hitCardInApp -eq $true) -and ($m.fxOverPointer -eq 'none') -and ($m.wallpaperPointer -eq 'none') -and ($m.appZ -eq '1') -and ($m.fxOverZ -eq '40') -and ($m.wallpaperOn -eq $true) -and ($m.steamPreviewVisible -eq $true) -and ($m.steamState -eq 'on')
                Assert-Qa -Name 'edge_cdp_layers_and_wallpaper_hit_test' -Condition $layersOk -Detail ("scr=" + $m.activeScreen + " hitSeg=" + $m.hitSegInApp + "/" + $m.hitSegTag + " hitCard=" + $m.hitCardInApp + "/" + $m.hitCardTag + " probe=" + ($m.hitProbe | ConvertTo-Json -Compress) + " appZ=" + $m.appZ + " fxOverZ=" + $m.fxOverZ + " wpOn=" + $m.wallpaperOn + " preview=" + $m.steamPreviewVisible + " state=" + $m.steamState) -Severity 'severe' -Category 'ui'
            } catch {
                Assert-Qa -Name 'edge_cdp_mobile_390_no_horizontal_overflow' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui'
            }
            # RC7: wallpaper visibility balance. Capture the same 1440x900 light
            # simple screen with the fixture wallpaper on and off and compare the
            # translucent sidebar pixels (on must visibly differ and be non-flat).
            try {
                $shotOn = Join-Path $app.DataDir 'wp-on.png'
                $shotOff = Join-Path $app.DataDir 'wp-off.png'
                $wpExpr = 'JSON.stringify((function(){const w=document.getElementById("fx-wallpaper"); return {state:document.documentElement.dataset.steamWallpaper,theme:document.documentElement.dataset.theme,op:w?getComputedStyle(w).opacity:null,flt:w?getComputedStyle(w).filter:null,hasWall:!!w};})())'
                $wpOn = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 4000 -ScreenshotPath $shotOn -Expression $wpExpr).Value | ConvertFrom-Json
                $cfgWpOff = (Invoke-QaApi -App $app -Path '/api/bootstrap').config
                $cfgWpOff.app.ui_steam_wallpaper = $false
                [void](Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $cfgWpOff)
                $wpOff = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 3500 -ScreenshotPath $shotOff -Expression $wpExpr).Value | ConvertFrom-Json
                $cfgWpOn = (Invoke-QaApi -App $app -Path '/api/bootstrap').config
                $cfgWpOn.app.ui_steam_wallpaper = $true
                [void](Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $cfgWpOn)
                Add-Type -AssemblyName System.Drawing
                function Get-WpSidebarStats([string]$Path) {
                    $bmp = New-Object System.Drawing.Bitmap $Path
                    try {
                        $sum = 0.0; $sum2 = 0.0; $n = 0
                        for ($yy = 300; $yy -lt 740; $yy += 6) {
                            for ($xx = 10; $xx -lt 232; $xx += 6) {
                                $c = $bmp.GetPixel($xx, $yy)
                                $l = 0.2126 * $c.R + 0.7152 * $c.G + 0.0722 * $c.B
                                $sum += $l; $sum2 += $l * $l; $n++
                            }
                        }
                        $mean = $sum / $n
                        return @{ mean = $mean; std = [Math]::Sqrt([Math]::Max(0.0, $sum2 / $n - $mean * $mean)); n = $n }
                    } finally { $bmp.Dispose() }
                }
                $stOn = Get-WpSidebarStats $shotOn
                $stOff = Get-WpSidebarStats $shotOff
                $wpDelta = [Math]::Abs($stOn.mean - $stOff.mean)
                $wpVisOk = ($wpOn.state -eq 'on') -and ($wpOn.hasWall -eq $true) -and ($wpOff.state -eq 'off') -and ($null -ne $wpOn.op) -and ([double]$wpOn.op -ge 0.65) -and ($wpDelta -ge 4.0) -and ($stOn.std -gt $stOff.std)
                Assert-Qa -Name 'rc7_wallpaper_visibility_balance_light_1440' -Condition $wpVisOk -Detail ("opacity=" + $wpOn.op + " filter=" + $wpOn.flt + " sidebarMeanOn=" + [Math]::Round($stOn.mean, 1) + " off=" + [Math]::Round($stOff.mean, 1) + " delta=" + [Math]::Round($wpDelta, 1) + " stdOn=" + [Math]::Round($stOn.std, 1) + " off=" + [Math]::Round($stOff.std, 1)) -Severity 'severe' -Category 'ui'
            } catch {
                Assert-Qa -Name 'rc7_wallpaper_visibility_balance_light_1440' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui'
            }
            # Deep link (#t=...&go=updates) in Advanced mode opens System -> Updates.
            $bAdv = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $cfgAdv = $bAdv.config
            $cfgAdv.app.ui_mode = 'advanced'
            $cfgAdv.app.onboarding = 'done'
            [void](Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $cfgAdv)
            $profile2 = Join-Path $app.DataDir 'edge-profile-deep'
            $domDeep = & $edge --headless=new --disable-gpu --no-first-run --no-default-browser-check --user-data-dir="$profile2" --virtual-time-budget=7000 --dump-dom ($app.Url + '&go=updates') 2>$null | Out-String
            $sysActive = [bool]($domDeep -match 'class="screen is-active"[^>]*id="screen-system"' -or $domDeep -match 'id="screen-system"[^>]*class="screen is-active"')
            $updTab = [bool]($domDeep -match 'id="sys-tab-updates"[^>]*aria-selected="true"' -or $domDeep -match 'id="sys-updates-card"')
            $panelVisible = [bool]($domDeep -match 'id="sys-panel-updates"(?![^>]*\bhidden\b)')
            $bannerHiddenOnView = -not ($domDeep -match 'data-banner="update-available"')
            Assert-Qa -Name 'edge_deeplink_opens_updates_section' -Condition ($sysActive -and $updTab -and $panelVisible -and $bannerHiddenOnView) -Detail ("system=" + $sysActive + " tab=" + $updTab + " panel=" + $panelVisible + " bannerHidden=" + $bannerHiddenOnView + " domLen=" + $domDeep.Length) -Severity 'severe' -Category 'ui'
            Assert-Qa -Name 'edge_advanced_battery_card_present' -Condition ([bool]($domDeep -match 'sys-battery-card') -and [bool]($domDeep -match 'data-battery-recommendation="replace"')) -Detail '' -Severity 'moderate' -Category 'ui'
            Assert-Qa -Name 'rc8_system_about_fold_removed' -Condition (-not [bool]($domDeep -match 'sys-about-fold')) -Detail '' -Severity 'moderate' -Category 'ui'
            Assert-Qa -Name 'edge_advanced_rc3_effects_and_find_controls' -Condition ([bool]($domDeep -match 'data-app-effects="(auto|on|off)"') -and [bool]($domDeep -match 'data-find-gamepad="1"') -and [bool]($domDeep -match 'sys-effects-field')) -Detail '' -Severity 'moderate' -Category 'ui'
            Assert-Qa -Name 'edge_advanced_rc4_effects_steam_controls' -Condition ([bool]($domDeep -match 'data-app-select="ui_effect_theme"') -and [bool]($domDeep -match 'data-app-toggle="ui_steam_wallpaper"') -and [bool]($domDeep -match 'id="sys-effects-note"') -and [bool]($domDeep -match 'id="sys-steam-wallpaper-note"')) -Detail '' -Severity 'moderate' -Category 'ui'
            $hasRc6LookTab = ($domDeep -match 'id="sys-tab-look"') -and ($domDeep -match 'id="sys-panel-look"') -and ($domDeep -match 'id="sys-look-card"') -and ($domDeep -match 'id="sys-steam-preview"') -and (-not ($domDeep -match 'id="sys-look-fold"'))
            Assert-Qa -Name 'edge_rc6_look_tab_panel_rendered' -Condition $hasRc6LookTab -Detail ("tab=" + ($domDeep -match 'id="sys-tab-look"') + " panel=" + ($domDeep -match 'id="sys-panel-look"') + " card=" + ($domDeep -match 'id="sys-look-card"')) -Severity 'severe' -Category 'ui'
            # RC7: unified control heights (CDP 1440x900, System -> Оформление).
            $preLook = @'
new Promise(res => { const n=document.querySelector('.nav-item[data-nav="system"]'); if(n) n.click(); setTimeout(() => { const b=document.querySelector('#sys-tab-look'); if(b) b.click(); setTimeout(res, 350); }, 400); })
'@
            $ctrlExpr = @'
JSON.stringify((function(){
  const h = el => el ? Math.round(el.getBoundingClientRect().height * 10) / 10 : null;
  const q = s => document.querySelector(s);
  const heights = { seg: h(q('#sys-panel-look .seg')), select: h(q('#sys-panel-look .select')), mode: h(q('#ui-mode-switch')), theme: h(q('#hdr-theme-seg')), save: h(q('#save-pill')), pause: h(q('#btn-pause')) };
  const vals = Object.values(heights).filter(v => typeof v === 'number');
  return { heights: heights, min: Math.min.apply(null, vals), max: Math.max.apply(null, vals), scrollPad: getComputedStyle(document.documentElement).scrollPaddingTop, lookTab: (q('.sys-tab.is-active') || { dataset: {} }).dataset.sysTab || null };
})())
'@
            try {
                $ctrl = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 3500 -PreExpression $preLook -Expression $ctrlExpr).Value | ConvertFrom-Json
                $ctrlOk = ($ctrl.lookTab -eq 'look') -and (([double]$ctrl.max - [double]$ctrl.min) -le 1.0) -and ([double]$ctrl.min -ge 37.0) -and ($ctrl.scrollPad -eq '132px')
                Assert-Qa -Name 'rc7_control_heights_unified' -Condition $ctrlOk -Detail ("heights=" + ($ctrl.heights | ConvertTo-Json -Compress) + " scrollPad=" + $ctrl.scrollPad) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'rc7_control_heights_unified' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }
            # RC7: ARIA tabs support ArrowRight/Left/Home/End.
            $preArrow = @'
new Promise(res => { const n=document.querySelector('.nav-item[data-nav="system"]'); if(n) n.click(); setTimeout(() => { const b=document.querySelector('.sys-tab.is-active'); if(b) { b.focus(); b.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true })); } setTimeout(res, 300); }, 450); })
'@
            $arrowExpr = 'JSON.stringify({activeTab: (document.querySelector(".sys-tab.is-active") || {dataset:{}}).dataset.sysTab || null, selected: (document.querySelector("#sys-tab-gamepad") || {}).getAttribute ? document.querySelector("#sys-tab-gamepad").getAttribute("aria-selected") : null, panelHidden: (document.querySelector("#sys-panel-gamepad") || {}).hidden})'
            try {
                $arrow = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 3500 -PreExpression $preArrow -Expression $arrowExpr).Value | ConvertFrom-Json
                $arrowOk = ($arrow.activeTab -eq 'gamepad') -and ($arrow.selected -eq 'true') -and ($arrow.panelHidden -eq $false)
                Assert-Qa -Name 'rc7_system_tabs_arrow_keys' -Condition $arrowOk -Detail ("tab=" + $arrow.activeTab + " selected=" + $arrow.selected + " hidden=" + $arrow.panelHidden) -Severity 'moderate' -Category 'ui'
            } catch { Assert-Qa -Name 'rc7_system_tabs_arrow_keys' -Condition $false -Detail ($_.Exception.Message) -Severity 'moderate' -Category 'ui' }
            # RC7: tablet 1024x768 uses the compact/static topbar without overflow.
            $tabExpr = 'JSON.stringify((function(){ const cs=el=>el?getComputedStyle(el):null; const tb=document.querySelector(".topbar"); const sb=document.querySelector(".sidebar"); return {innerWidth: innerWidth, scrollWidth: Math.max(document.documentElement.scrollWidth, document.body.scrollWidth), topbarPos: cs(tb)?cs(tb).position:null, topbarH: tb?Math.round(tb.getBoundingClientRect().height):null, sidebarPos: cs(sb)?cs(sb).position:null, sidebarH: sb?Math.round(sb.getBoundingClientRect().height):null}; })())'
            try {
                $tab = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1024 -Height 768 -WaitMs 3500 -Expression $tabExpr).Value | ConvertFrom-Json
                $tabOk = ([int]$tab.innerWidth -eq 1024) -and ([int]$tab.scrollWidth -le 1024) -and ([int]$tab.topbarH -le 132) -and ($tab.topbarPos -eq 'static')
                Assert-Qa -Name 'rc7_tablet_1024_no_overflow_themed_static_topbar' -Condition $tabOk -Detail ("inner=" + $tab.innerWidth + " scroll=" + $tab.scrollWidth + " topbar=" + $tab.topbarPos + "/" + $tab.topbarH + " sidebar=" + $tab.sidebarPos + "/" + $tab.sidebarH) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'rc7_tablet_1024_no_overflow_themed_static_topbar' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }
            # RC8: Credit / About screen (CDP 1440x900): nav, SVG splash, bundled docs, copyright, license card.
            $aboutPre = 'new Promise(res => { const n=document.querySelector(".nav-item[data-nav=\"about\"]"); if(n) n.click(); setTimeout(res, 1600); })'
            $aboutExpr = @'
JSON.stringify((function(){
  const q = s => document.querySelector(s);
  const img = q('#about-splash-img');
  const active = q('.screen.is-active');
  const docs = {};
  document.querySelectorAll('[data-about-body]').forEach(b => { docs[b.dataset.aboutBody] = (b.textContent || '').trim().length; });
  return { active: active ? active.id : null, navActive: q('.nav-item.is-active') ? q('.nav-item.is-active').dataset.nav : null,
    version: q('#about-version') ? q('#about-version').textContent : '', edition: q('#about-edition') ? q('#about-edition').textContent : '',
    imgOk: !!(img && img.complete && img.naturalWidth >= 1000 && img.naturalHeight >= 400 && img.getBoundingClientRect().width >= 300),
    splashOnlyImg: !!(() => { const sp = q('.about-splash'); return sp && sp.children.length === 1 && sp.firstElementChild === img; })(),
    heroLead: !!q('.about-hero-copy .about-lead'), heroEyebrow: !!q('.about-hero-copy .eyebrow'), imgAlt: img ? (img.getAttribute('alt') || '') : '',
    docs: docs, copyright: q('#about-copyright') ? q('#about-copyright').textContent : '',
    licenseSource: q('#sys-license-body [data-license-source]') ? q('#sys-license-body [data-license-source]').dataset.licenseSource : null,
    sections: document.querySelectorAll('[data-about-doc]').length, scrollW: document.documentElement.scrollWidth, innerW: innerWidth };
})())
'@
            try {
                $about = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 3500 -PreExpression $aboutPre -Expression $aboutExpr).Value | ConvertFrom-Json
                $aboutDocsOk = $true
                foreach ($k in @('release_notes', 'third_party', 'eula', 'license_policy', 'license')) {
                    if (-not ($about.docs.PSObject.Properties.Name -contains $k) -or [int]$about.docs.$k -lt 80) { $aboutDocsOk = $false }
                }
                $aboutOk = ($about.active -eq 'screen-about') -and ($about.navActive -eq 'about') -and ([string]$about.version -match [regex]::Escape($version)) -and ([string]$about.edition -match 'Direct') -and ($about.imgOk -eq $true) -and $aboutDocsOk -and ([string]$about.copyright -match '^© 2026 Just4Sense product of Just4KL brand\. All rights reserved\.$') -and ($about.licenseSource -eq 'none') -and ([int]$about.sections -ge 5) -and ([int]$about.scrollW -le [int]$about.innerW + 1)
                Assert-Qa -Name 'rc8_credit_about_screen_rendered' -Condition $aboutOk -Detail ("active=" + $about.active + " img=" + $about.imgOk + " docs=" + ($about.docs | ConvertTo-Json -Compress) + " scroll=" + $about.scrollW + "/" + $about.innerW) -Severity 'severe' -Category 'ui'

                $aboutCleanOk = ($about.splashOnlyImg -eq $true) -and ($about.heroLead -eq $false) -and ($about.heroEyebrow -eq $false) -and ([string]$about.imgAlt -eq 'Логотип Just4Sense')
                Assert-Qa -Name 'edge_cdp_0211_about_clean_logo_no_repeated_copy' -Condition $aboutCleanOk -Detail ("splashOnlyImg=" + $about.splashOnlyImg + " lead=" + $about.heroLead + " eyebrow=" + $about.heroEyebrow + " alt=" + [string]$about.imgAlt) -Severity 'moderate' -Category 'ui'
            } catch { Assert-Qa -Name 'rc8_credit_about_screen_rendered' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }
            # RC8/RC9: Credit and Электроника are reachable in Simple mode too (mobile 390x844: Главная + Электроника + О программе).
            $bSimple = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $cfgSimple = $bSimple.config
            $cfgSimple.app.ui_mode = 'simple'
            [void](Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $cfgSimple)
            $aboutSimplePre = 'new Promise(res => { const n=document.querySelector(".nav-item[data-nav=\"about\"]"); if(n) n.click(); setTimeout(res, 1700); })'
            $aboutSimpleExpr = 'JSON.stringify((function(){ const q=s=>document.querySelector(s); const visible=[...document.querySelectorAll("#nav [data-nav]")].filter(b=>getComputedStyle(b).display!=="none" && b.getBoundingClientRect().width>0).map(b=>b.dataset.nav); return {active:(q(".screen.is-active")||{}).id||null, nav:visible, mode: document.documentElement.dataset.uiMode, scrollW: document.documentElement.scrollWidth, innerW: innerWidth}; })())'
            try {
                $abSimple = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 390 -Height 844 -WaitMs 4000 -PreExpression $aboutSimplePre -Expression $aboutSimpleExpr).Value | ConvertFrom-Json
                $abSimpleOk = ($abSimple.active -eq 'screen-about') -and ($abSimple.mode -eq 'simple') -and (@($abSimple.nav) -contains 'simple') -and (@($abSimple.nav) -contains 'electronika') -and (@($abSimple.nav) -contains 'about') -and (@($abSimple.nav).Count -eq 3) -and ([int]$abSimple.scrollW -le [int]$abSimple.innerW + 1)
                Assert-Qa -Name 'rc8_credit_accessible_in_simple_mode_mobile' -Condition $abSimpleOk -Detail ("active=" + $abSimple.active + " nav=" + (@($abSimple.nav) -join ',') + " scroll=" + $abSimple.scrollW + "/" + $abSimple.innerW) -Severity 'moderate' -Category 'ui'
            } catch { Assert-Qa -Name 'rc8_credit_accessible_in_simple_mode_mobile' -Condition $false -Detail ($_.Exception.Message) -Severity 'moderate' -Category 'ui' }
            $bRestore = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $cfgRestore = $bRestore.config
            $cfgRestore.app.ui_mode = 'advanced'
            [void](Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $cfgRestore)
            # RC8: legacy DOOM "modern" preset + old bindings migrate to the new standard layout via config API.
            $bDoom = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $cfgDoom = $bDoom.config
            $cfgDoom.doom.discovered = $true
            $cfgDoom.doom.layout = 'modern'
            $cfgDoom.doom.bindings = @{ cross = 'accept_fire'; square = 'use'; l1 = 'none'; r1 = 'run'; ls_left = 'turn_left'; ls_right = 'turn_right'; rs_left = 'strafe_left'; rs_right = 'strafe_right' }
            [void](Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $cfgDoom)
            $bDoom2 = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $dCfg = $bDoom2.config.doom
            $doomCfgOk = ($dCfg.layout -eq 'classic') -and ($dCfg.bindings.cross -eq 'jump') -and ($dCfg.bindings.square -eq 'fire') -and ($dCfg.bindings.l1 -eq 'prev_weapon') -and ($dCfg.bindings.r1 -eq 'next_weapon') -and ($dCfg.bindings.ls_left -eq 'strafe_left') -and ($dCfg.bindings.rs_left -eq 'turn_left') -and ($dCfg.bindings.r2 -eq 'fire') -and ($dCfg.bindings.l2 -eq 'use')
            Assert-Qa -Name 'rc8_doom_legacy_preset_migrates_to_standard' -Condition $doomCfgOk -Detail ("layout=" + $dCfg.layout + " cross=" + $dCfg.bindings.cross + " l1=" + $dCfg.bindings.l1 + " ls_left=" + $dCfg.bindings.ls_left) -Severity 'severe' -Category 'ui'
            $preDoom = 'new Promise(res => { const n=document.querySelector(".nav-item[data-nav=\"system\"]"); if(n) n.click(); setTimeout(res, 1300); })'
            $exprDoom = 'JSON.stringify((function(){ const v=s=>{const e=document.querySelector("[data-doom-bind=\""+s+"\"]"); return e?e.value:null;}; const acts=[...document.querySelectorAll("[data-doom-bind=\"cross\"] option")].map(o=>o.value); return {present: !!document.querySelector("#sys-doom-card"), cross:v("cross"),square:v("square"),l1:v("l1"),r1:v("r1"),lsLeft:v("ls_left"),rsLeft:v("rs_left"),hasJump:acts.includes("jump"),hasPrev:acts.includes("prev_weapon"),hasNext:acts.includes("next_weapon")}; })())'
            try {
                $doomUi = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 3500 -PreExpression $preDoom -Expression $exprDoom).Value | ConvertFrom-Json
                $doomUiOk = ($doomUi.present -eq $true) -and ($doomUi.cross -eq 'jump') -and ($doomUi.square -eq 'fire') -and ($doomUi.l1 -eq 'prev_weapon') -and ($doomUi.r1 -eq 'next_weapon') -and ($doomUi.lsLeft -eq 'strafe_left') -and ($doomUi.rsLeft -eq 'turn_left') -and ($doomUi.hasJump -eq $true) -and ($doomUi.hasPrev -eq $true) -and ($doomUi.hasNext -eq $true)
                Assert-Qa -Name 'rc8_doom_editor_renders_new_standard_bindings' -Condition $doomUiOk -Detail ("cross=" + $doomUi.cross + " square=" + $doomUi.square + " l1=" + $doomUi.l1 + " r1=" + $doomUi.r1 + " jumpAction=" + $doomUi.hasJump) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'rc8_doom_editor_renders_new_standard_bindings' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }
            # RC9: Электроника СССР — parser self-tests, LCD render and four cartridges (CDP 1440x900).
            # RC9.8 gates the app behind "connect a gamepad" when live data is absent; feed the
            # synthetic dev link so the Electronika status shows the connected live-stream form.
            try { [void](Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/link' -Body @{ display = @{ connected = $true } }) } catch {}
            $elPre = 'new Promise(res => { const n=document.querySelector(".nav-item[data-nav=\"electronika\"]"); if(n) n.click(); setTimeout(res, 1900); })'
            $elExpr = @'
JSON.stringify((function(){
  const q = s => document.querySelector(s);
  const canvas = q('#el-canvas'); let dark = 0;
  if (canvas) { const ctx = canvas.getContext('2d'); const d = ctx.getImageData(140, 62, 480, 280).data; for (let i = 0; i < d.length; i += 16) { if (d[i] + d[i+1] + d[i+2] < 200) dark++; } }
  const t = window.Electronika && window.Electronika.__test ? window.Electronika.__test.run() : null;
  let stateOk = false; try { const st = JSON.parse((q('#el-state') || {}).textContent || '{}'); stateOk = !!st.id && st.mode === 'playing'; } catch (_) {}
  return { active: (q('.screen.is-active') || {}).id || null, engine: window.Electronika ? window.Electronika.version : null,
    cards: [...document.querySelectorAll('[data-el-game]')].map(b => b.dataset.elGame), activeCard: q('[data-el-game].is-active') ? q('[data-el-game].is-active').dataset.elGame : null,
    canvas: canvas ? [canvas.width, canvas.height, dark] : null, test: t, parsed: (q('#el-parsed') || {}).textContent || '', stateOk: stateOk,
    legend: [...document.querySelectorAll('.el-pad-chip')].map(c => (c.textContent || '').trim()),
    padStatus: (q('#el-pad-status') || {}).textContent || '', overlay: (t && t.overlay) || null,
    scrollW: document.documentElement.scrollWidth, innerW: innerWidth };
})())
'@
            try {
                $el = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 4200 -PreExpression $elPre -Expression $elExpr).Value | ConvertFrom-Json
                $elTest = $el.test
                $elTestOk = ($null -ne $elTest) -and ($elTest.ok -eq $true) -and (@($elTest.games).Count -eq 4) -and (@($elTest.parsed).Count -eq 4) -and (@($elTest.errors).Count -eq 0)
                $elCards = @($el.cards)
                $elCardsOk = ($elCards.Count -eq 4) -and ($elCards -contains 'avtoslalom') -and ($elCards -contains 'nu-pogodi') -and ($elCards -contains 'vesely-povar') -and ($elCards -contains 'tainy-okeana')
                $elLegend = @($el.legend) -join ' | '
                $elLegendOk = (@($el.legend).Count -eq 4) -and ($elLegend -match 'D-pad') -and ($elLegend -match 'Cross') -and ($elLegend -match 'Options') -and ($elLegend -match 'L1 / R1') -and ([string]$el.padStatus -match 'live-поток')
                $elOverlayOk = ($null -ne $el.overlay) -and ([double]$el.overlay.x -eq 70) -and ([double]$el.overlay.y -eq 78) -and ([double]$el.overlay.w -eq 340) -and ([double]$el.overlay.h -eq 124)
                $elOk = ($el.active -eq 'screen-electronika') -and ($el.engine -eq '1.1.0') -and $elCardsOk -and ($el.activeCard -eq 'avtoslalom') -and ($null -ne $el.canvas) -and ([int]$el.canvas[0] -eq 760) -and ([int]$el.canvas[1] -eq 480) -and ([int]$el.canvas[2] -gt 100) -and $elTestOk -and ([string]$el.parsed -match 'Парсер: OK') -and ($el.stateOk -eq $true) -and $elLegendOk -and $elOverlayOk -and ([int]$el.scrollW -le [int]$el.innerW + 1)
                Assert-Qa -Name 'rc9_electronika_engine_parse_render_selftest' -Condition $elOk -Detail ("active=" + $el.active + " eng=" + $el.engine + " cards=" + ($elCards -join ',') + " canvas=" + ($el.canvas -join 'x') + " testOk=" + $elTestOk + " legend=" + $elLegendOk + " overlay=" + ($el.overlay | ConvertTo-Json -Compress)) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'rc9_electronika_engine_parse_render_selftest' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }
            # RC9: switch cartridge to Тайны океана and drive the diver right with ArrowRight.
            $elPre2 = 'new Promise(res => { const nav=document.querySelector(".nav-item[data-nav=\"electronika\"]"); if(nav) nav.click(); setTimeout(() => { const c=document.querySelector("[data-el-game=\"tainy-okeana\"]"); if(c) c.click(); setTimeout(() => { window.dispatchEvent(new KeyboardEvent("keydown",{code:"Space",bubbles:true})); window.dispatchEvent(new KeyboardEvent("keyup",{code:"Space",bubbles:true})); setTimeout(() => { window.dispatchEvent(new KeyboardEvent("keydown",{code:"ArrowRight",bubbles:true})); setTimeout(() => { window.dispatchEvent(new KeyboardEvent("keyup",{code:"ArrowRight",bubbles:true})); setTimeout(res, 420); }, 360); }, 260); }, 1100); }, 850); })'
            $elExpr2 = @'
JSON.stringify((function(){
  const q = s => document.querySelector(s);
  const canvas = q('#el-canvas'); let dark = 0;
  if (canvas) { const ctx = canvas.getContext('2d'); const d = ctx.getImageData(140, 62, 480, 280).data; for (let i = 0; i < d.length; i += 16) { if (d[i] + d[i+1] + d[i+2] < 200) dark++; } }
  let st = {}; try { st = JSON.parse((q('#el-state') || {}).textContent || '{}'); } catch (_) {}
  return { activeCard: q('[data-el-game].is-active') ? q('[data-el-game].is-active').dataset.elGame : null, title: (q('.el-info-title') || {}).textContent || '', mode: st.mode || '', px: st.vars ? st.vars.px : null, dark: dark, parsed: (q('#el-parsed') || {}).textContent || '', status: (q('#el-status') || {}).textContent || '' };
})())
'@
            try {
                $el2 = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 4200 -PreExpression $elPre2 -Expression $elExpr2).Value | ConvertFrom-Json
                $el2Ok = ($el2.activeCard -eq 'tainy-okeana') -and ($el2.title -eq 'Тайны океана') -and ($el2.mode -eq 'playing') -and ($null -ne $el2.px) -and ([double]$el2.px -gt 1.5) -and ([int]$el2.dark -gt 100) -and ([string]$el2.parsed -match 'tainy-okeana')
                Assert-Qa -Name 'rc9_electronika_cartridge_switch_keyboard_input' -Condition $el2Ok -Detail ("card=" + $el2.activeCard + " title=" + $el2.title + " px=" + $el2.px + " dark=" + $el2.dark) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'rc9_electronika_cartridge_switch_keyboard_input' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }
            # RC9.5: геймпад приходит через существующий live-поток (/api/stream → Electronika.setPad):
            # D-pad и левый стик ведут машину, Options ставит паузу, × продолжает, R1/L1 листают картриджи.
            $elPadPre = @'
new Promise(res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const token = () => { try { return sessionStorage.getItem('dsm_token') || ''; } catch (_) { return ''; } };
  const post = body => fetch('/api/dev/link', { method: 'POST', credentials: 'omit', cache: 'no-store', headers: { 'X-DSM-Token': token(), 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
  const snap = () => { try { return JSON.parse((document.querySelector('#el-state') || {}).textContent || '{}'); } catch (_) { return {}; } };
  const activeCard = () => { const c = document.querySelector('[data-el-game].is-active'); return c ? c.dataset.elGame : null; };
  (async () => {
    const out = {};
    try {
      await post({ clear: true });
      const nav = document.querySelector('.nav-item[data-nav="electronika"]'); if (nav) nav.click();
      await sleep(900);
      const card = document.querySelector('[data-el-game="avtoslalom"]'); if (card) card.click();
      await sleep(450);
      const s0 = snap(); out.paused0 = s0.paused; out.mode0 = s0.mode;
      // 0.2.11: the cartridge opens paused; Cross resumes it (and plays the start jingle).
      await post({ display: { connected: true }, live: { lx: 128, ly: 128, rx: 128, ry: 128, l2: 0, r2: 0, pressed: ['cross'] } });
      await sleep(280);
      await post({ display: { connected: true }, live: { lx: 128, ly: 128, rx: 128, ry: 128, l2: 0, r2: 0, pressed: [] } });
      await sleep(180);
      await post({ display: { connected: true }, live: { lx: 128, ly: 128, rx: 128, ry: 128, l2: 0, r2: 0, pressed: ['dpad_right'] } });
      await sleep(560);
      const s1 = snap(); out.carX = s1.vars ? s1.vars.carX : null; out.mode1 = s1.mode; out.paused1 = s1.paused;
      const ps = document.querySelector('#el-pad-status');
      out.status1 = ps ? (ps.textContent || '') : ''; out.statusOn = !!(ps && ps.classList.contains('is-on'));
      await post({ display: { connected: true }, live: { pressed: [] } });
      await sleep(260);
      await post({ display: { connected: true }, live: { pressed: ['options'] } });
      await sleep(340);
      const s2 = snap(); out.paused2 = s2.paused; out.mode2 = s2.mode;
      await post({ display: { connected: true }, live: { pressed: [] } });
      await sleep(240);
      await post({ display: { connected: true }, live: { pressed: ['cross'] } });
      await sleep(340);
      const s3 = snap(); out.paused3 = s3.paused; out.mode3 = s3.mode;
      await post({ display: { connected: true }, live: { pressed: [] } });
      await sleep(220);
      out.cardBefore = activeCard();
      await post({ display: { connected: true }, live: { pressed: ['r1'] } });
      await sleep(420);
      out.cardNext = activeCard(); out.idNext = snap().id;
      await post({ display: { connected: true }, live: { pressed: [] } });
      await sleep(220);
      await post({ display: { connected: true }, live: { pressed: ['l1'] } });
      await sleep(420);
      out.cardPrev = activeCard(); out.idPrev = snap().id;
      await post({ display: { connected: true }, live: { lx: 128, ly: 128, rx: 128, ry: 128, l2: 0, r2: 0, pressed: [] } });
      await sleep(220);
      // 0.2.11: switching the cartridge with L1/R1 opens it paused; resume with Cross.
      await post({ display: { connected: true }, live: { lx: 128, ly: 128, rx: 128, ry: 128, l2: 0, r2: 0, pressed: ['cross'] } });
      await sleep(280);
      await post({ display: { connected: true }, live: { lx: 128, ly: 128, rx: 128, ry: 128, l2: 0, r2: 0, pressed: [] } });
      await sleep(180);
      await post({ display: { connected: true }, live: { lx: 240, ly: 128, rx: 128, ry: 128, l2: 0, r2: 0, pressed: [] } });
      await sleep(520);
      const s6 = snap(); out.carXStick = s6.vars ? s6.vars.carX : null;
      out.legend = [...document.querySelectorAll('.el-pad-chip')].map(c => (c.textContent || '').trim()).join(' | ');
    } catch (e) { out.error = String(e && e.message || e); }
    try { await post({ clear: true }); } catch (_) {}
    window.__elPadResult = JSON.stringify(out);
    res(window.__elPadResult);
  })();
})
'@
            $elPadExpr = 'window.__elPadResult || "{}"'
            try {
                $elPad = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 3600 -PreExpression $elPadPre -Expression $elPadExpr).Value | ConvertFrom-Json
                $elPadOk = ($null -eq $elPad.error) -and ($elPad.paused0 -eq $true) -and ($elPad.mode0 -eq 'playing') -and ($null -ne $elPad.carX) -and ([double]$elPad.carX -gt 2.2) -and ($elPad.statusOn -eq $true) -and ([string]$elPad.status1 -match 'live-поток') -and ($elPad.paused2 -eq $true) -and ($elPad.mode2 -eq 'playing') -and ($elPad.paused3 -eq $false) -and ($elPad.mode3 -eq 'playing') -and ($elPad.cardBefore -eq 'avtoslalom') -and ($elPad.cardNext -eq 'nu-pogodi') -and ($elPad.idNext -eq 'nu-pogodi') -and ($elPad.cardPrev -eq 'avtoslalom') -and ($elPad.idPrev -eq 'avtoslalom') -and ($null -ne $elPad.carXStick) -and ([double]$elPad.carXStick -gt 2.2) -and ([string]$elPad.legend -match 'L1 / R1')
                Assert-Qa -Name 'rc95_electronika_gamepad_live_stream_controls' -Condition $elPadOk -Detail ("pausedOnOpen=" + $elPad.paused0 + " carX=" + $elPad.carX + " stickCarX=" + $elPad.carXStick + " pausedByOptions=" + $elPad.paused2 + " resumedByCross=" + (-not [bool]$elPad.paused3) + " next=" + $elPad.cardNext + "/" + $elPad.idNext + " prev=" + $elPad.cardPrev + "/" + $elPad.idPrev + " statusOn=" + $elPad.statusOn + " err=" + $elPad.error) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'rc95_electronika_gamepad_live_stream_controls' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }
            try { [void](Invoke-QaApi -App $app -Method 'POST' -Path '/api/electronika/active' -Body @{ active = $false }) } catch {}
            # RC9.1: RU/EN switch translates the live UI (runtime DOM + MutationObserver).
            $langPre = @'
new Promise(res => {
  const b = document.querySelector('#hdr-lang-seg [data-lang="en"]');
  if (b) b.click();
  setTimeout(() => { const n = document.querySelector('.nav-item[data-nav="system"]'); if (n) n.click(); setTimeout(res, 1500); }, 750);
})
'@
            $langExpr = @'
JSON.stringify((function(){
  const q = s => document.querySelector(s);
  const navText = t => { const b = q('#nav [data-nav="' + t + '"]'); return b ? (b.textContent || '').trim() : ''; };
  const sys = q('#screen-system');
  const sysText = sys ? (sys.textContent || '') : '';
  const block = q('#sys-driver-body');
  const blockText = block ? (block.textContent || '') : '';
  return { lang: document.documentElement.lang, engine: window.DSM_I18N ? window.DSM_I18N.getLang() : null,
    dict: window.DSM_I18N ? window.DSM_I18N.dictionarySize() : 0,
    navMain: navText('simple'), navGamepad: navText('gamepad'), navSystem: navText('system'),
    enPressed: q('#hdr-lang-seg [data-lang="en"]') ? q('#hdr-lang-seg [data-lang="en"]').getAttribute('aria-pressed') : null,
    hasDriverCard: !!block, blockLen: blockText.length, blockSample: blockText.slice(0, 220),
    titleText: (q('#hdr-title') || {}).textContent || '', activeScreen: (q('.screen.is-active') || {}).id || '',
    driverText: blockText.slice(0, 500), hasEnglishDriver: /Driver|Mouse driver/.test(blockText),
    hasEnglishTitle: /Driver|System|Settings/.test((q('#hdr-title') || {}).textContent || ''),
    body: (sysText.match(/Gamepad|Driver|Input|System/g) || []).slice(0, 8) };
})())
'@
            try {
                $langUi = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 3600 -PreExpression $langPre -Expression $langExpr).Value | ConvertFrom-Json
                $langOk = ($langUi.lang -eq 'en') -and ($langUi.engine -eq 'en') -and ([int]$langUi.dict -gt 400) -and ($langUi.navMain -eq 'Home') -and ($langUi.navGamepad -eq 'Gamepad') -and ($langUi.navSystem -eq 'Settings') -and ($langUi.enPressed -eq 'true') -and $langUi.hasDriverCard -and $langUi.hasEnglishDriver -and $langUi.hasEnglishTitle
                Assert-Qa -Name 'rc91_english_ui_switch_translates_live_dom' -Condition $langOk -Detail ("lang=" + $langUi.lang + " nav=" + $langUi.navMain + "/" + $langUi.navGamepad + "/" + $langUi.navSystem + " dict=" + $langUi.dict + " driver=" + $langUi.hasEnglishDriver + " title=" + $langUi.hasEnglishTitle + " titleText=" + $langUi.titleText + " screen=" + $langUi.activeScreen + " block=" + $langUi.hasDriverCard + " len=" + $langUi.blockLen + " sample=" + $langUi.blockSample) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'rc91_english_ui_switch_translates_live_dom' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }
            try {
                $bLang = Invoke-QaApi -App $app -Path '/api/bootstrap'
                $cfgLang = $bLang.config
                $cfgLang.app.ui_lang = 'ru'
                [void](Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $cfgLang)
            } catch {}
            # 0.2.11-beta: header day/night module (no text, scene sized to the clock) and unified rounded corners.
            $headExpr = @'
JSON.stringify((function(){
  const q=s=>document.querySelector(s);
  const chip=q('#hdr-daypart'), clock=q('#hdr-clock'), svg=q('#hdr-daypart-icon svg');
  const r=e=>{ if(!e) return null; const b=e.getBoundingClientRect(); return [Math.round(b.width),Math.round(b.height)]; };
  const rad=e=>e?getComputedStyle(e).borderRadius:null;
  const ids=['#hdr-daypart','#hdr-clock','#save-pill','#btn-pause','#hdr-conn','#hdr-prof','#hdr-backend','#hdr-path','#hdr-lang-seg','#hdr-theme-seg','#ui-mode-switch'];
  const radii={}; ids.forEach(id=>{ const e=q(id); if(e) radii[id]=rad(e); });
  const segBtns=[...document.querySelectorAll('#hdr-lang-seg .seg-btn, #hdr-theme-seg .seg-btn, #ui-mode-switch .ui-mode-btn')].map(e=>rad(e));
  return { daypartText: chip ? (chip.textContent||'').trim() : null, daypart: r(chip), clock: r(clock), scene: r(svg), daypartRad: rad(chip), clockRad: rad(clock), radii: radii, segBtns: segBtns, aria: chip ? chip.getAttribute('aria-label') : null };
})())
'@
            try {
                $headUi = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 4200 -Expression $headExpr).Value | ConvertFrom-Json
                $radVals = @($headUi.radii.PSObject.Properties | ForEach-Object { [string]$_.Value })
                $radOk = ($radVals -notcontains '999px') -and ($headUi.radii.'#hdr-daypart' -eq '10px') -and ($headUi.radii.'#hdr-clock' -eq '10px') -and ($headUi.radii.'#save-pill' -eq '10px') -and ($headUi.radii.'#btn-pause' -eq '10px') -and ($headUi.radii.'#hdr-conn' -eq '10px') -and ($headUi.radii.'#hdr-prof' -eq '10px') -and ($headUi.radii.'#hdr-backend' -eq '10px') -and ($headUi.radii.'#hdr-path' -eq '10px')
                $segOk = (@($headUi.segBtns | Where-Object { $_ -ne '9px' }).Count -eq 0) -and ($headUi.radii.'#hdr-lang-seg' -eq '12px') -and ($headUi.radii.'#hdr-theme-seg' -eq '12px') -and ($headUi.radii.'#ui-mode-switch' -eq '12px')
                $headOk = ($headUi.daypartText -eq '') -and ($null -ne $headUi.daypart) -and ([int]$headUi.daypart[1] -eq 34) -and ([int]$headUi.clock[1] -eq 34) -and ([int]$headUi.scene[0] -eq 60) -and ([int]$headUi.scene[1] -eq 30) -and $radOk -and $segOk -and ([string]$headUi.aria -match '^За окном:') -and ($headUi.daypartRad -eq '10px') -and ($headUi.clockRad -eq '10px')
                Assert-Qa -Name 'edge_cdp_0211_header_daypart_scene_and_rounded_corners' -Condition $headOk -Detail ("daypart=" + (@($headUi.daypart) -join 'x') + " clock=" + (@($headUi.clock) -join 'x') + " scene=" + (@($headUi.scene) -join 'x') + " text='" + $headUi.daypartText + "' radii=" + ($headUi.radii | ConvertTo-Json -Compress) + " seg=" + (@($headUi.segBtns) -join ',') + " aria=" + $headUi.aria) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'edge_cdp_0211_header_daypart_scene_and_rounded_corners' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }

            # 0.2.11-beta: Electronika audio UI - paused on open, plan built from cartridge data, events reach the engine.
            $elAudioPre = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  (async () => {
    const out = {};
    try {
      const snap = () => (window.Electronika && window.Electronika.__test) ? window.Electronika.__test.state() : null;
      const waitAudio = async (pred, ms) => { const end = Date.now() + (ms || 25000); while (Date.now() < end) { const s = snap(); if (s && s.audio && s.audio.prepared && !s.audio.busy && pred(s)) return s; await sleep(200); } return snap(); };
      const nav = document.querySelector('.nav-item[data-nav="electronika"]'); if (nav) nav.click();
      await waitAudio(function (s) { return s.audio.themeId === 'song-racer'; }, 30000);
      await sleep(400);
      let st = snap();
      out.paused0 = !!(st && st.paused); out.mode0 = st ? st.mode : null; out.audio0 = st && st.audio ? st.audio : null;
      out.card0 = st ? st.id : null;
      out.status0 = (document.querySelector('#el-audio-status') || {}).textContent || '';
      out.chips = [...document.querySelectorAll('#el-audio-plan .el-audio-chip')].map(c => (c.textContent || '').trim());
      out.buttons = [...document.querySelectorAll('[data-el-audio]')].filter(b => !b.disabled).map(b => b.dataset.elAudio);
      out.cardTitle = (document.querySelector('#el-audio-card .card-title') || {}).textContent || '';
      const card = document.querySelector('[data-el-game="tainy-okeana"]'); if (card) card.click();
      st = await waitAudio(function (s) { return s.id === 'tainy-okeana' && s.audio.themeId === 'song-ocean'; }, 30000);
      await sleep(300);
      st = snap();
      out.card2 = st ? st.id : null; out.paused2 = st ? st.paused : null; out.audio2 = st && st.audio ? st.audio : null;
      window.dispatchEvent(new KeyboardEvent('keydown', { code: 'Space', bubbles: true }));
      window.dispatchEvent(new KeyboardEvent('keyup', { code: 'Space', bubbles: true }));
      await sleep(1100);
      st = snap();
      out.paused3 = st ? st.paused : null; out.lastEvent = st && st.audio ? st.audio.lastEvent : null;
      out.status3 = (document.querySelector('#el-audio-status') || {}).textContent || '';
      // Leave the screen: game pauses, WASAPI is released, session/plan remains.
      const nav2 = document.querySelector('.nav-item[data-nav="about"]'); if (nav2) nav2.click();
      await sleep(500);
    } catch (e) { out.error = String(e && e.message || e); }
    window.__elAudioUi = JSON.stringify(out);
    res(out);
  })();
})
'@
            try {
                $elAu = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 4200 -PreExpression $elAudioPre -Expression 'window.__elAudioUi || "{}"').Value | ConvertFrom-Json
                $fx0 = (@($elAu.audio0.effects) -join ',')
                $fx2 = (@($elAu.audio2.effects) -join ',')
                $chipsJoin = (@($elAu.chips) -join ' | ')
                $elAuOk = ($null -eq $elAu.error) -and ($elAu.paused0 -eq $true) -and ($elAu.mode0 -eq 'playing') -and ($elAu.card0 -eq 'avtoslalom') -and ($elAu.audio0.prepared -eq $true) -and ($elAu.audio0.themeId -eq 'song-racer') -and ($elAu.audio0.songStyle -eq 'racer') -and ([int]$elAu.audio0.songSections -ge 6) -and ([int]$elAu.audio0.songMotifs -ge 6) -and ([int]$elAu.audio0.instruments -ge 8) -and ([int]$elAu.audio0.scoreTracks -ge 8) -and ($fx0 -match 'start') -and ($fx0 -match 'crash') -and ($fx0 -match 'over') -and ($chipsJoin -match 'Синт-лид') -and ($chipsJoin -match 'Ударные') -and ($chipsJoin -match 'over') -and (@($elAu.buttons).Count -eq 4) -and ($elAu.cardTitle -eq 'Звук игры') -and ([string]$elAu.status0 -match 'Неоновый рейсер') -and ([string]$elAu.status0 -match ('инструменты: ' + [int]$elAu.audio0.instruments)) -and ($elAu.card2 -eq 'tainy-okeana') -and ($elAu.paused2 -eq $true) -and ($elAu.audio2.prepared -eq $true) -and ($elAu.audio2.themeId -eq 'song-ocean') -and ($elAu.audio2.songStyle -eq 'ocean') -and ($fx2 -match 'pearl') -and ($fx2 -match 'chest') -and ($fx2 -match 'hit') -and ($elAu.paused3 -eq $false) -and ($elAu.lastEvent -eq 'start') -and ([string]$elAu.status3 -match 'start')
                Assert-Qa -Name 'edge_cdp_0211_electronika_audio_paused_plan_events' -Condition $elAuOk -Detail ("paused0=" + $elAu.paused0 + " inst=" + $elAu.audio0.instruments + " tracks=" + $elAu.audio0.scoreTracks + " fx=" + $fx0 + " card2=" + $elAu.card2 + " paused2=" + $elAu.paused2 + " fx2=" + $fx2 + " paused3=" + $elAu.paused3 + " last=" + $elAu.lastEvent + " buttons=" + (@($elAu.buttons) -join ',') + " err=" + $elAu.error) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'edge_cdp_0211_electronika_audio_paused_plan_events' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }

            # 0.2.11-beta follow-up: live UI - Tokyo Drift theme label, continuous music,
            # batched events, pause/resume through the live mixer, second cartridge theme.
            $liveUiPre = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  (async () => {
    const out = {};
    try {
      const q = s => document.querySelector(s);
      const snap = () => (window.Electronika && window.Electronika.__test) ? window.Electronika.__test.state() : null;
      const waitAudio = async (pred, ms) => { const end = Date.now() + (ms || 25000); while (Date.now() < end) { const s = snap(); if (s && s.audio && s.audio.prepared && !s.audio.busy && pred(s)) return s; await sleep(200); } return snap(); };
      const nav = q('.nav-item[data-nav="electronika"]'); if (nav) nav.click();
      await waitAudio(function (s) { return s.audio.themeId === 'song-racer'; }, 30000);
      await sleep(400);
      let st = snap();
      out.theme0 = st && st.audio ? st.audio.themeId : null;
      out.loop0 = st && st.audio ? st.audio.loopSeconds : null;
      out.status0 = (q('#el-audio-status') || {}).textContent || '';
      out.plan0 = (q('#el-audio-plan') || {}).textContent || '';
      // Start the game (start jingle + continuous music through the live mixer).
      window.dispatchEvent(new KeyboardEvent('keydown', { code: 'Space', bubbles: true }));
      window.dispatchEvent(new KeyboardEvent('keyup', { code: 'Space', bubbles: true }));
      await sleep(1500);
      st = snap();
      out.playing = { paused: st ? st.paused : null, pb: st.audio.playbackState, live: st.audio.live, last: st.audio.lastEvent, queued: st.audio.queued };
      out.statusPlaying = (q('#el-audio-status') || {}).textContent || '';
      // Pause via the on-screen Pause button -> live mixer pauses too.
      const pauseBtn = q('[data-el-action="pause"]'); if (pauseBtn) pauseBtn.click();
      await sleep(800);
      st = snap();
      out.paused = { paused: st ? st.paused : null, pb: st.audio.playbackState };
      out.statusPaused = (q('#el-audio-status') || {}).textContent || '';
      // Resume via the same button (now "Продолжить").
      const resumeBtn = q('[data-el-action="pause"]'); if (resumeBtn) resumeBtn.click();
      await sleep(900);
      st = snap();
      out.resumed = { paused: st ? st.paused : null, pb: st.audio.playbackState, live: st.audio.live };
      // Switch to ocean cartridge: its theme is variant-4 and the game is paused again.
      const card = q('[data-el-game="tainy-okeana"]'); if (card) card.click();
      st = await waitAudio(function (s) { return s.id === 'tainy-okeana' && s.audio.themeId === 'song-ocean'; }, 30000);
      await sleep(300);
      st = snap();
      out.ocean = { id: st ? st.id : null, paused: st ? st.paused : null, theme: st && st.audio ? st.audio.themeId : null, loop: st && st.audio ? st.audio.loopSeconds : null, prepared: st && st.audio ? st.audio.prepared : null, style: st && st.audio ? st.audio.songStyle : null, sections: st && st.audio ? st.audio.songSections : 0 };
      out.statusOcean = (q('#el-audio-status') || {}).textContent || '';
      out.planOcean = (q('#el-audio-plan') || {}).textContent || '';
      const nav2 = q('.nav-item[data-nav="about"]'); if (nav2) nav2.click();
      await sleep(500);
    } catch (e) { out.error = String(e && e.message || e); }
    window.__liveUi2 = JSON.stringify(out);
    res(out);
  })();
})
'@
            try {
                $lui = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 4200 -PreExpression $liveUiPre -Expression 'window.__liveUi2 || "{}"').Value | ConvertFrom-Json
                $luiOk = ($null -eq $lui.error) -and ($lui.theme0 -eq 'song-racer') -and ([math]::Abs([double]$lui.loop0 - 43.2787) -lt 0.06) -and ([string]$lui.status0 -match 'Неоновый рейсер') -and ([string]$lui.plan0 -match 'непрерывный луп') -and ([string]$lui.plan0 -match 'Песня') -and ([string]$lui.plan0 -match 'synthwave') -and ($lui.playing.paused -eq $false) -and ($lui.playing.pb -eq 'playing') -and ($lui.playing.last -eq 'start') -and ([int]$lui.playing.live.accepted -ge 1) -and ([int]$lui.playing.live.played -ge 1) -and ([int]$lui.playing.queued -eq 0) -and ([string]$lui.statusPlaying -match 'играет') -and ($lui.paused.paused -eq $true) -and ($lui.paused.pb -eq 'paused') -and ([string]$lui.statusPaused -match 'пауза') -and ($lui.resumed.paused -eq $false) -and ($lui.resumed.pb -eq 'playing') -and ($lui.ocean.id -eq 'tainy-okeana') -and ($lui.ocean.paused -eq $true) -and ($lui.ocean.prepared -eq $true) -and ($lui.ocean.theme -eq 'song-ocean') -and ($lui.ocean.style -eq 'ocean') -and ([int]$lui.ocean.sections -ge 6) -and ([math]::Abs([double]$lui.ocean.loop - 60.0) -lt 0.06) -and ([string]$lui.statusOcean -match 'Шёпот океана') -and ([string]$lui.planOcean -match 'Шёпот океана') -and ([string]$lui.planOcean -match 'cinematic ambient')
                Assert-Qa -Name 'edge_cdp_0211_electronika_live_music_batch_pause_resume' -Condition $luiOk -Detail ("theme0=" + $lui.theme0 + " loop0=" + $lui.loop0 + " play=" + $lui.playing.pb + "/last=" + $lui.playing.last + "/acc=" + $lui.playing.live.accepted + "/played=" + $lui.playing.live.played + "/q=" + $lui.playing.queued + " paused=" + $lui.paused.pb + " resumed=" + $lui.resumed.pb + " ocean=" + $lui.ocean.theme + "/" + $lui.ocean.loop + "/" + $lui.ocean.paused + " err=" + $lui.error) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'edge_cdp_0211_electronika_live_music_batch_pause_resume' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }

            # 0.2.11-beta.2: UI selects for Master Orchestra themes, conductor maneuver and
            # bit depth; learned 8/16/32-bit themes switch live through the card.
            $mxUiPre = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  (async () => {
    const out = {};
    try {
      const q = s => document.querySelector(s);
      const snap = () => (window.Electronika && window.Electronika.__test) ? window.Electronika.__test.state() : null;
      const setPick = (sel, val) => { const el = q(sel); if (!el) return false; el.value = val; el.dispatchEvent(new Event('change', { bubbles: true })); return true; };
      const waitState = async (pred, ms) => { const end = Date.now() + (ms || 15000); while (Date.now() < end) { const st = snap(); if (st && st.audio && pred(st.audio)) return st; await sleep(200); } return snap(); };
      const waitAudio = async (pred, ms) => { const end = Date.now() + (ms || 25000); while (Date.now() < end) { const s = snap(); if (s && s.audio && s.audio.prepared && !s.audio.busy && pred(s)) return s; await sleep(200); } return snap(); };
      const nav = q('.nav-item[data-nav="electronika"]'); if (nav) nav.click();
      await waitAudio(function (s) { return s.audio.themeId === 'song-racer'; }, 30000);
      await sleep(400);
      let st = snap();
      out.theme0 = st && st.audio ? st.audio.themeId : null;
      out.songStyle0 = st && st.audio ? st.audio.songStyle : null;
      out.optTheme = q('#el-audio-theme') ? q('#el-audio-theme').options.length : 0;
      out.optCond = q('#el-audio-conductor') ? q('#el-audio-conductor').options.length : 0;
      out.optBit = q('#el-audio-bit') ? q('#el-audio-bit').options.length : 0;
      // Master Orchestra: hybrid + default maneuver conductor (hold -> ritardando -> rubato -> accelerando).
      setPick('#el-audio-theme', 'master-hybrid');
      st = await waitState(s => s.prepared && s.themeId === 'master-hybrid' && s.orchestraStyle === 'hybrid' && s.conductorMoves && s.conductorMoves.length === 4 && !s.busy, 15000);
      out.hybrid = { id: st.audio.themeId, kind: st.audio.themeKind, style: st.audio.orchestraStyle, moves: (st.audio.conductorMoves || []).join(','), families: (st.audio.families || []).join(','), min: st.audio.tempoMin, max: st.audio.tempoMax, status: (q('#el-audio-status') || {}).textContent || '', plan: (q('#el-audio-plan') || {}).textContent || '' };
      // Learned 8-bit NES theme: winter (card bpm 81, build -> master-arc).
      setPick('#el-audio-bit', '8');
      setPick('#el-audio-theme', 'learned-winter');
      st = await waitState(s => s.prepared && s.themeId === 'learned-winter' && s.bit === 8 && s.bitRenderer === 'nes_apu' && s.cardId === 'winter' && !s.busy, 15000);
      out.winter = { id: st.audio.themeId, kind: st.audio.themeKind, bit: st.audio.bit, renderer: st.audio.bitRenderer, card: st.audio.cardId, key: st.audio.cardKey, families: (st.audio.families || []).join(','), moves: (st.audio.conductorMoves || []).length, status: (q('#el-audio-status') || {}).textContent || '', plan: (q('#el-audio-plan') || {}).textContent || '' };
      // Learned 32-bit orchestra theme with auto bit: endfield (F minor, 156 BPM).
      setPick('#el-audio-bit', '');
      setPick('#el-audio-theme', 'learned-endfield');
      st = await waitState(s => s.prepared && s.themeId === 'learned-endfield' && s.bit === 32 && s.bitRenderer === 'orchestra' && s.cardId === 'endfield' && !s.busy, 15000);
      out.endfield = { id: st.audio.themeId, kind: st.audio.themeKind, bit: st.audio.bit, renderer: st.audio.bitRenderer, card: st.audio.cardId, key: st.audio.cardKey, build: st.audio.cardBuild, families: (st.audio.families || []).join(','), moves: (st.audio.conductorMoves || []).join(','), status: (q('#el-audio-status') || {}).textContent || '', plan: (q('#el-audio-plan') || {}).textContent || '' };
      // Conductor override via the second select on a master theme: hold.
      setPick('#el-audio-bit', '');
      setPick('#el-audio-conductor', 'hold');
      setPick('#el-audio-theme', 'master-chamber');
      st = await waitState(s => s.prepared && s.themeId === 'master-chamber' && s.orchestraStyle === 'chamber' && s.conductorMoves && s.conductorMoves.join(',') === 'hold' && !s.busy, 15000);
      out.chamber = { id: st.audio.themeId, style: st.audio.orchestraStyle, moves: (st.audio.conductorMoves || []).join(','), choice: st.audio.conductorChoice, min: st.audio.tempoMin, max: st.audio.tempoMax, status: (q('#el-audio-status') || {}).textContent || '' };
      const nav2 = q('.nav-item[data-nav="about"]'); if (nav2) nav2.click();
      await sleep(400);
    } catch (e) { out.error = String(e && e.message || e); }
    window.__mxUi = JSON.stringify(out);
    res(out);
  })();
})
'@
            try {
                $mui = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 4200 -PreExpression $mxUiPre -Expression 'window.__mxUi || "{}"').Value | ConvertFrom-Json
                $muiOk = ($null -eq $mui.error) -and ($mui.theme0 -eq 'song-racer') -and ($mui.songStyle0 -eq 'racer') -and ([int]$mui.optTheme -eq 26) -and ([int]$mui.optCond -eq 7) -and ([int]$mui.optBit -eq 4) -and ($mui.hybrid.id -eq 'master-hybrid') -and ($mui.hybrid.kind -eq 'orchestra') -and ($mui.hybrid.style -eq 'hybrid') -and ($mui.hybrid.moves -eq 'hold,ritardando,rubato,accelerando') -and ([string]$mui.hybrid.families -match 'synth') -and ([string]$mui.hybrid.families -match 'strings') -and ([double]$mui.hybrid.min -lt 100) -and ([double]$mui.hybrid.max -gt 120) -and ([string]$mui.hybrid.status -match 'Мастер-оркестр · Гибридный') -and ([string]$mui.hybrid.status -match 'темп ') -and ([string]$mui.hybrid.plan -match 'Дирижёр') -and ([string]$mui.hybrid.plan -match 'лавирование') -and ($mui.winter.id -eq 'learned-winter') -and ($mui.winter.kind -eq 'learned') -and ([int]$mui.winter.bit -eq 8) -and ($mui.winter.renderer -eq 'nes_apu') -and ($mui.winter.card -eq 'winter') -and ([string]$mui.winter.families -eq 'nes_apu') -and ([int]$mui.winter.moves -eq 4) -and ([string]$mui.winter.status -match 'Выучено: Winter') -and ([string]$mui.winter.plan -match '8 бит') -and ([string]$mui.winter.plan -match 'NES/APU') -and ([string]$mui.winter.plan -match 'Дирижёр') -and ($mui.endfield.id -eq 'learned-endfield') -and ($mui.endfield.kind -eq 'learned') -and ([int]$mui.endfield.bit -eq 32) -and ($mui.endfield.renderer -eq 'orchestra') -and ($mui.endfield.card -eq 'endfield') -and ([string]$mui.endfield.key -match 'минор') -and ([double]$mui.endfield.build -gt 0.1) -and ([string]$mui.endfield.families -match 'strings') -and ([string]$mui.endfield.families -match 'choir') -and ($mui.endfield.moves -eq 'hold,tension,hold,ritardando') -and ([string]$mui.endfield.status -match 'Выучено: Arknights Endfield') -and ([string]$mui.endfield.plan -match '32 бит') -and ([string]$mui.endfield.plan -match 'Дирижёр') -and ([string]$mui.endfield.plan -match 'Струнные') -and ($mui.chamber.id -eq 'master-chamber') -and ($mui.chamber.style -eq 'chamber') -and ($mui.chamber.moves -eq 'hold') -and ($mui.chamber.choice -eq 'hold') -and ([string]$mui.chamber.status -match 'Держать темп')
                Assert-Qa -Name 'edge_cdp_0211_master_orchestra_learned_and_bit_selects' -Condition $muiOk -Detail ("theme0=" + $mui.theme0 + " opts=" + $mui.optTheme + "/" + $mui.optCond + "/" + $mui.optBit + " hybrid=" + $mui.hybrid.style + "/" + $mui.hybrid.moves + "/" + $mui.hybrid.min + ".." + $mui.hybrid.max + " winter=" + $mui.winter.bit + "/" + $mui.winter.renderer + "/" + $mui.winter.card + " endfield=" + $mui.endfield.bit + "/" + $mui.endfield.card + "/" + $mui.endfield.moves + " chamber=" + $mui.chamber.moves + " err=" + $mui.error) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'edge_cdp_0211_master_orchestra_learned_and_bit_selects' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }

            # 0.2.12-beta.1: animated skin in Settings -> Appearance: live switch,
            # layers, reactions, parallax and teardown back to default; mobile width.
            $skUiPre = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  (async () => {
    const out = {};
    try {
      const q = s => document.querySelector(s);
      const snap = () => (window.Skins && window.Skins.__test) ? window.Skins.__test.state() : null;
      const waitState = async (pred, ms) => { const end = Date.now() + (ms || 10000); while (Date.now() < end) { const st = snap(); if (st && pred(st)) return st; await sleep(150); } return snap(); };
      const nav = q('.nav-item[data-nav="system"]'); if (nav) nav.click();
      await sleep(500);
      const tab = q('#sys-tab-look'); if (tab) tab.click();
      await sleep(700);
      out.card = !!q('#sys-skins-field');
      out.options = q('#skin-select') ? q('#skin-select').options.length : 0;
      const sel = q('#skin-select');
      if (sel) { sel.value = 'vice-pastel'; sel.dispatchEvent(new Event('change', { bubbles: true })); }
      let st = await waitState(s => s.activeId === 'vice-pastel' && s.layers && s.layers.length >= 11 && !s.error, 12000);
      await sleep(350);
      out.activeId = st && st.activeId;
      out.manifest = st && st.manifestId;
      out.layers = st && st.layers ? st.layers.slice() : [];
      out.reactions = st && st.reactions;
      out.hasSkin = document.body.classList.contains('has-skin');
      out.skinAttr = document.body.getAttribute('data-skin');
      out.stageLayers = q('#skin-stage') ? q('#skin-stage').children.length : 0;
      out.stageKinds = [...document.querySelectorAll('#skin-stage .skin-layer')].map(e => e.getAttribute('data-layer'));
      out.imgCount = document.querySelectorAll('#skin-stage img').length;
      out.imgLoaded = [...document.querySelectorAll('#skin-stage img')].some(i => i.src.indexOf('blob:') === 0);
      out.canvas = !!q('#skin-stage canvas.skin-particles-canvas');
      out.accent = getComputedStyle(document.documentElement).getPropertyValue('--skin-accent').trim();
      out.cardStatus = (q('#skin-status') || {}).textContent || '';
      out.cardText = (q('#sys-skins-field') || {}).textContent || '';
      out.soundToggle = !!(q('#skin-sound-toggle') && q('#skin-sound-toggle').checked);
      out.soundOn = st && st.soundOn;
      out.volExists = !!q('#skin-volume');
      out.volValue0 = q('#skin-volume') ? q('#skin-volume').value : null;
      out.previewKinds = q('#skin-preview-kind') ? q('#skin-preview-kind').options.length : 0;
      if (q('#skin-preview-kind')) { q('#skin-preview-kind').value = 'power-on'; q('#skin-preview-kind').dispatchEvent(new Event('change', { bubbles: true })); }
      if (q('#skin-preview-btn')) q('#skin-preview-btn').click();
      await sleep(120);
      out.previewKind = snap() ? snap().previewKind : null;
      out.previewMsg = (q('#skin-msg') || {}).textContent || '';
      if (q('#skin-volume')) { q('#skin-volume').value = '35'; q('#skin-volume').dispatchEvent(new Event('change', { bubbles: true })); }
      for (let vi = 0; vi < 10; vi++) { const c = snap(); if (c && Number(c.skinVolume) === 35) break; await sleep(120); }
      out.volAfter = snap() ? snap().skinVolume : null;
      if (q('#skin-volume')) { q('#skin-volume').value = '60'; q('#skin-volume').dispatchEvent(new Event('change', { bubbles: true })); }
      await sleep(250);
      if (window.Skins) {
        window.Skins.fire('button-any', { x: 500, y: 400 });
      }
      out.ripple = document.querySelectorAll('#skin-stage .skin-ripple').length;
      if (window.Skins) window.Skins.fire('button-cross', {});
      out.glow = document.querySelectorAll('#skin-stage .is-glow-pulse').length;
      if (window.Skins) window.Skins.setTilt(0.5, -0.3);
      out.tiltVar = getComputedStyle(document.documentElement).getPropertyValue('--sk-tilt-x').trim();
      if (window.Skins) window.Skins.fire('screen-change', {});
      out.shimmer = q('#skin-stage') ? q('#skin-stage').classList.contains('skin-shimmer') : false;
      out.overflow = Math.max(document.documentElement.scrollWidth, document.body.scrollWidth) - innerWidth;
      for (let li = 0; li < 15; li++) { const cur = snap(); if (cur && cur.liveCount > 0) { st = cur; break; } await sleep(150); }
      out.liveCount = !!(st && st.liveCount > 0);
      // 0.2.12-beta.3: second built-in skin aurora-glass in the same card.
      const selA = q('#skin-select');
      if (selA) { selA.value = 'aurora-glass'; selA.dispatchEvent(new Event('change', { bubbles: true })); }
      let sta = await waitState(s => s.activeId === 'aurora-glass' && s.layers && s.layers.length >= 8 && !s.error, 12000);
      await sleep(350);
      out.aurora = {
        activeId: sta && sta.activeId,
        manifest: sta && sta.manifestId,
        layers: sta && sta.layers ? sta.layers.slice() : [],
        reactions: sta && sta.reactions,
        skinAttr: document.body.getAttribute('data-skin'),
        stageLayers: q('#skin-stage') ? q('#skin-stage').children.length : 0,
        stageKinds: [...document.querySelectorAll('#skin-stage .skin-layer')].map(e => e.getAttribute('data-layer')),
        imgCount: document.querySelectorAll('#skin-stage img').length,
        imgLoaded: [...document.querySelectorAll('#skin-stage img')].some(i => i.src.indexOf('blob:') === 0),
        accent: getComputedStyle(document.documentElement).getPropertyValue('--skin-accent').trim(),
        cardStatus: (q('#skin-status') || {}).textContent || ''
      };
      // Back to default: stage and body classes are removed.
      const sel2 = q('#skin-select');
      if (sel2) { sel2.value = 'default'; sel2.dispatchEvent(new Event('change', { bubbles: true })); }
      st = await waitState(s => s.activeId === 'default', 10000);
      out.afterDefault = { activeId: st && st.activeId, hasSkin: document.body.classList.contains('has-skin'), stageLayers: q('#skin-stage') ? q('#skin-stage').children.length : -1 };
      window.__skUi = JSON.stringify(out);
      res(out);
    } catch (e) { out.error = String(e && e.message || e); window.__skUi = JSON.stringify(out); res(out); }
  })();
})
'@
            try {
                $sku = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 4200 -PreExpression $skUiPre -Expression 'window.__skUi || "{}"').Value | ConvertFrom-Json
                $skLayersJoined = (@($sku.layers) -join ',')
                $skKindsJoined = (@($sku.stageKinds) -join ',')
                $skAurLayers = (@($sku.aurora.layers) -join ',')
                $skAurKinds = (@($sku.aurora.stageKinds) -join ',')
                $skUiOk = ($null -eq $sku.error) -and ($sku.card -eq $true) -and ([int]$sku.options -eq 4) -and ($sku.activeId -eq 'vice-pastel') -and ($sku.manifest -eq 'vice-pastel') -and ([int]@($sku.layers).Count -eq 11) -and ($skLayersJoined -match 'sky') -and ($skLayersJoined -match 'palms') -and ($skLayersJoined -match 'cruiser') -and ($skLayersJoined -match 'particles') -and ([int]$sku.reactions -eq 12) -and ($sku.hasSkin -eq $true) -and ($sku.skinAttr -eq 'vice-pastel') -and ([int]$sku.stageLayers -eq 11) -and ($skKindsJoined -match 'sky') -and ($skKindsJoined -match 'sun') -and ($skKindsJoined -match 'ocean') -and ($skKindsJoined -match 'grid') -and ($skKindsJoined -match 'palms') -and ($skKindsJoined -match 'cruiser') -and ($skKindsJoined -match 'particles') -and ([int]$sku.imgCount -eq 3) -and ($sku.imgLoaded -eq $true) -and ($sku.canvas -eq $true) -and ($sku.accent -eq '#FF7EB6') -and ([string]$sku.cardStatus -match 'Vice Pastel') -and ([string]$sku.cardStatus -match '11') -and ([string]$sku.cardStatus -match '12') -and ($sku.soundToggle -eq $true) -and ($sku.soundOn -eq $true) -and ($sku.volExists -eq $true) -and ([string]$sku.volValue0 -eq '60') -and ([int]$sku.previewKinds -eq 7) -and ($sku.previewKind -eq 'power-on') -and ([int]$sku.volAfter -eq 35) -and ([int]$sku.ripple -ge 1) -and ([int]$sku.glow -ge 1) -and ([double]$sku.tiltVar -gt 0.4) -and ($sku.shimmer -eq $true) -and ([int]$sku.overflow -le 1) -and ($sku.liveCount -eq $true) -and ($sku.aurora.activeId -eq 'aurora-glass') -and ($sku.aurora.manifest -eq 'aurora-glass') -and ([int]@($sku.aurora.layers).Count -eq 8) -and ($skAurLayers -match 'aurora') -and ($skAurLayers -match 'orb') -and ($skAurLayers -match 'rings') -and ($skAurLayers -match 'particles') -and ([int]$sku.aurora.reactions -eq 12) -and ($sku.aurora.skinAttr -eq 'aurora-glass') -and ([int]$sku.aurora.stageLayers -eq 8) -and ($skAurKinds -match 'aurora') -and ($skAurKinds -match 'orb') -and ($skAurKinds -match 'clouds') -and ($skAurKinds -match 'particles') -and ([int]$sku.aurora.imgCount -eq 1) -and ($sku.aurora.imgLoaded -eq $true) -and ($sku.aurora.accent -eq '#5CE1E6') -and ([string]$sku.aurora.cardStatus -match 'Aurora Glass') -and ([string]$sku.aurora.cardStatus -match '8') -and ([string]$sku.aurora.cardStatus -match '12') -and ($sku.afterDefault.activeId -eq 'default') -and ($sku.afterDefault.hasSkin -eq $false) -and ([int]$sku.afterDefault.stageLayers -eq 0)
                Assert-Qa -Name 'edge_cdp_0212_skins_vice_pastel_layers_reactions_and_teardown' -Condition $skUiOk -Detail ("card=" + $sku.card + " opts=" + $sku.options + " id=" + $sku.activeId + "/" + $sku.manifest + " layers=" + @($sku.layers).Count + " reactions=" + $sku.reactions + " stage=" + $sku.stageLayers + " imgs=" + $sku.imgCount + "/" + $sku.imgLoaded + " canvas=" + $sku.canvas + " accent=" + $sku.accent + " ripple=" + $sku.ripple + " glow=" + $sku.glow + " tilt=" + $sku.tiltVar + " sound=" + $sku.soundToggle + "/" + $sku.soundOn + " shimmer=" + $sku.shimmer + " live=" + $sku.liveCount + " aurora=" + $sku.aurora.activeId + "/" + @($sku.aurora.layers).Count + "/" + $sku.aurora.stageLayers + "/" + $sku.aurora.accent + "/" + $sku.aurora.imgCount + "/" + $sku.aurora.imgLoaded + " overflow=" + $sku.overflow + " default=" + $sku.afterDefault.activeId + "/" + $sku.afterDefault.hasSkin + "/" + $sku.afterDefault.stageLayers + " status=" + ([string]$sku.cardStatus).Substring(0, [Math]::Min(120, ([string]$sku.cardStatus).Length)) + " err=" + $sku.error) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'edge_cdp_0212_skins_vice_pastel_layers_reactions_and_teardown' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }

            # 0.2.12-beta.1: skin active at 390x844: no horizontal overflow and stage stays behind the UI.
            $skMobPre = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  (async () => {
    try {
      const token = sessionStorage.getItem('dsm_token') || '';
      await fetch('/api/skins/activate', { method: 'POST', headers: { 'X-DSM-Token': token, 'Content-Type': 'application/json' }, body: JSON.stringify({ id: 'vice-pastel' }) });
      if (window.Skins && window.Skins.refresh) await window.Skins.refresh();
      await sleep(1200);
    } catch (_) {}
    res(1);
  })();
})
'@
            $skMobExpr = @'
JSON.stringify((function(){
  const q = s => document.querySelector(s);
  const st = (window.Skins && window.Skins.__test) ? window.Skins.__test.state() : null;
  const stage = q('#skin-stage');
  return {
    active: st ? st.activeId : null,
    layers: stage ? stage.children.length : 0,
    hasSkin: document.body.classList.contains('has-skin'),
    accent: getComputedStyle(document.documentElement).getPropertyValue('--skin-accent').trim(),
    stageW: stage ? Math.round(stage.getBoundingClientRect().width) : 0,
    innerW: innerWidth,
    scrollW: Math.max(document.documentElement.scrollWidth, document.body.scrollWidth),
    cardOverflow: (() => { const c = q('#sys-look-card'); if (!c) return 0; return Math.max(0, Math.round(c.getBoundingClientRect().right - innerWidth)); })()
  };
})())
'@
            try {
                $skm = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 390 -Height 844 -WaitMs 4200 -PreExpression $skMobPre -Expression $skMobExpr).Value | ConvertFrom-Json
                $skMobOk = ($skm.active -eq 'vice-pastel') -and ([int]$skm.layers -eq 11) -and ($skm.hasSkin -eq $true) -and ($skm.accent -eq '#FF7EB6') -and ([int]$skm.innerW -eq 390) -and ([int]$skm.stageW -eq 390) -and ([int]$skm.scrollW -le [int]$skm.innerW + 1) -and ([int]$skm.cardOverflow -le 1)
                Assert-Qa -Name 'edge_cdp_0212_skins_mobile_390_no_overflow' -Condition $skMobOk -Detail ("active=" + $skm.active + " layers=" + $skm.layers + " hasSkin=" + $skm.hasSkin + " stageW=" + $skm.stageW + "/" + $skm.innerW + " scroll=" + $skm.scrollW + " cardOverflow=" + $skm.cardOverflow) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'edge_cdp_0212_skins_mobile_390_no_overflow' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }
            try { [void](Invoke-QaApi -App $app -Method POST -Path '/api/skins/activate' -Body @{ id = 'default' } -TimeoutSec 20) } catch { }

            # 0.2.15-beta.1 (Step 6): Skin API v2 CDP — tokens, motion pack, hooks,
            # shell attrs, new layer kinds, reactions and reduced-motion override.
            try {
                Add-Type -AssemblyName System.IO.Compression.FileSystem
                $skC2Tmp = Join-Path $env:TEMP ('dsm-skin-v2-cdp-' + [Guid]::NewGuid().ToString('N').Substring(0, 8))
                New-Item -ItemType Directory -Force -Path $skC2Tmp | Out-Null
                $skC2Svg = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><rect width="32" height="32" rx="6" fill="#FF7EB6"/></svg>'
                $skC2Json = '{"schema_version":2,"id":"qa-v2-cdp","name":"QA V2 CDP","version":"2.0.0","author":"QA","license":"MIT","palette":{"bg":"#101020","bg2":"#202040","surface":"#181830","accent":"#FF7EB6","accent2":"#5CE1E6","text":"#FFFFFF","muted":"#CCCCCC","glow":"#FFAA88"},"tokens":{"radius":{"card":22,"control":14,"tile":20},"density":"comfortable","glass":{"blur":16,"alpha":0.62,"saturate":1.15},"shadow":"soft","accent_ink":"#0B0E14","focus":{"style":"ring-glow","width":2,"offset":2},"cursor":{"fx":"spotlight","radius":120,"opacity":0.22}},"motion":{"pack":"fluid","speed":1.0,"easing":"standard","screen_in":"zoom-soft","tile_focus":"lift-glow","press":"ripple"},"shell":{"home":{"layout":"tiles","hero":"gamepad"},"boot":{"preset":"wave-bloom","duration_ms":2200,"logo_asset":"mark.svg","sound":"splash"},"splash":{"preset":"ring-pulse","duration_ms":1400,"sound":"power-on"},"suspend":{"preset":"dim","duration_ms":800,"sound":"suspend-down"},"resume":{"preset":"brighten","duration_ms":900,"sound":"resume-up"}},"layers":[{"id":"waves","kind":"waves","depth":0.4,"opacity":0.9,"speed":0.8,"params":{"bands":5,"amplitude":0.32}},{"id":"bells","kind":"particles","depth":0.6,"opacity":0.7,"speed":0.4,"params":{"variant":"stars","count":18}},{"id":"mark","kind":"image","asset":"mark.svg","params":{"anchor":"center","scale":1.2,"fit":"contain","motion":"breathe"}}],"reactions":[{"trigger":"tile-open","effect":"tile-bounce","target":"@tiles","strength":0.8,"duration_ms":420,"cooldown_ms":80},{"trigger":"dpad-up","effect":"focus-beacon","target":"@active-tile","strength":0.7,"duration_ms":300,"cooldown_ms":50},{"trigger":"suspend","effect":"zoom-pulse","target":"@shell","strength":0.6,"duration_ms":500,"cooldown_ms":0}],"audio":{"enabled":true,"ambient":"song-ocean","ui_pack":"glass","spatial_mode":"pan_filter","hooks":{"confirm":"confirm","back":"back","toggle":"toggle"}}}'
                $skC2ZipPath = Join-Path $skC2Tmp 'qa-v2-cdp.zip'
                $skC2Zip = [IO.Compression.ZipFile]::Open($skC2ZipPath, 'Create')
                foreach ($pair in @(@('skin.json', $skC2Json), @('mark.svg', $skC2Svg))) {
                    $entry = $skC2Zip.CreateEntry([string]$pair[0])
                    $sw = New-Object IO.StreamWriter($entry.Open(), (New-Object Text.UTF8Encoding($false)))
                    $sw.Write([string]$pair[1]); $sw.Close()
                }
                $skC2Zip.Dispose()
                $skC2Bytes = [IO.File]::ReadAllBytes($skC2ZipPath)
                $skC2ImpResp = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/skins/import') -Headers $app.Headers -ContentType 'application/zip' -Body $skC2Bytes -TimeoutSec 30
                $skC2Imp = ([string]$skC2ImpResp.Content) | ConvertFrom-Json
                [void](Invoke-QaApi -App $app -Method POST -Path '/api/skins/activate' -Body @{ id = 'qa-v2-cdp' } -TimeoutSec 20)
                $skC2Pre = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  try { if (window.Skins && window.Skins.refresh) await window.Skins.refresh(); } catch (_) {}
  await sleep(900);
  res(1);
})
'@
                $skC2Expr = @'
JSON.stringify((function(){
  const st = (window.Skins && window.Skins.__test) ? window.Skins.__test.state() : null;
  const stage = document.querySelector('#skin-stage');
  const before = st ? st.reactionCount : -1;
  let fired = false, cooldownOk = true;
  try {
    window.Skins.fire('tile-open', {});
    fired = !!(stage && stage.classList.contains('is-tile-bounce'));
    const after1 = (window.Skins.__test.state() || {}).reactionCount || 0;
    window.Skins.fire('tile-open', {});
    const after2 = (window.Skins.__test.state() || {}).reactionCount || 0;
    cooldownOk = after1 === 1 && after2 === 1;
  } catch (_) {}
  const st2 = (window.Skins && window.Skins.__test) ? window.Skins.__test.state() : null;
  return {
    st: st2, fired: fired, cooldownOk: cooldownOk, before: before,
    stageLayers: stage ? stage.children.length : 0,
    waveBands: stage ? stage.querySelectorAll('.skin-kind-waves .skin-wave').length : 0,
    hasSkin: document.body.classList.contains('has-skin'),
    accent: getComputedStyle(document.documentElement).getPropertyValue('--skin-accent').trim()
  };
})())
'@
                $skC2 = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 4200 -PreExpression $skC2Pre -Expression $skC2Expr).Value | ConvertFrom-Json
                $skC2st = $skC2.st
                $skC2Ok = ($skC2Imp.ok -eq $true) -and ($skC2.hasSkin -eq $true) -and ($skC2.accent -eq '#FF7EB6') -and ($skC2st.activeId -eq 'qa-v2-cdp') -and ([int]$skC2st.schemaVersion -eq 2) -and ([int]$skC2st.sourceSchema -eq 2) -and ([int]$skC2st.apiVersion -eq 2) -and ([string]$skC2st.motionData -eq 'fluid') -and ([string]$skC2st.motionScreen -eq 'zoom-soft') -and ([string]$skC2st.density -eq 'comfortable') -and ([string]$skC2st.shellLayout -eq 'tiles') -and ([string]$skC2st.shellHero -eq 'gamepad') -and ([string]$skC2st.audioPack -eq 'glass') -and ([string]$skC2st.spatialMode -eq 'pan_filter') -and ([string]$skC2st.hooks.confirm -eq 'confirm') -and ([string]$skC2st.cssCard -eq '22px') -and ([string]$skC2st.cssGlassBlur -eq '16.0px') -and ([string]$skC2st.cssAccentInk -eq '#0B0E14') -and ([string]$skC2st.cssFocusWidth -eq '2px') -and ([int]$skC2.stageLayers -eq 3) -and ([int]$skC2.waveBands -eq 5) -and ([int]$skC2st.particleCount -eq 18) -and ([int]$skC2.before -eq 0) -and ([int]$skC2st.reactionCount -eq 1) -and ($skC2.fired -eq $true) -and ($skC2.cooldownOk -eq $true)
                Assert-Qa -Name 'edge_cdp_0215_skins_v2_tokens_motion_hooks_reactions' -Condition $skC2Ok -Detail ("active=" + $skC2st.activeId + " schema=" + $skC2st.schemaVersion + "/" + $skC2st.sourceSchema + " motion=" + $skC2st.motionData + "/" + $skC2st.motionScreen + " shell=" + $skC2st.shellLayout + "/" + $skC2st.shellHero + " audio=" + $skC2st.audioPack + "/" + $skC2st.spatialMode + " hook=" + $skC2st.hooks.confirm + " css=" + $skC2st.cssCard + "/" + $skC2st.cssGlassBlur + "/" + $skC2st.cssAccentInk + " layers=" + $skC2.stageLayers + " waves=" + $skC2.waveBands + " particles=" + $skC2st.particleCount + " fired=" + $skC2.fired + " cd=" + $skC2.cooldownOk + " reactions=" + $skC2st.reactionCount) -Severity 'severe' -Category 'ui'

                # Reduced-motion override forces motion.pack=none at runtime (CDP emulated media).
                $skC2RmPre = $skC2Pre
                $skC2RmExpr = @'
JSON.stringify((function(){
  const st = (window.Skins && window.Skins.__test) ? window.Skins.__test.state() : null;
  return st ? { activeId: st.activeId, motionData: st.motionData, reduced: st.reducedMotion, layers: st.layers.length, particles: st.particleCount } : {};
})())
'@
                $skC2Rm = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 4200 -Media 'reduce' -PreExpression $skC2RmPre -Expression $skC2RmExpr).Value | ConvertFrom-Json
                $skC2RmOk = ($skC2Rm.activeId -eq 'qa-v2-cdp') -and ([string]$skC2Rm.motionData -eq 'none') -and ($skC2Rm.reduced -eq $true) -and ([int]$skC2Rm.layers -eq 3) -and ([int]$skC2Rm.particles -eq 18)
                Assert-Qa -Name 'edge_cdp_0215_skins_v2_reduced_motion' -Condition $skC2RmOk -Detail ("active=" + $skC2Rm.activeId + " motion=" + $skC2Rm.motionData + " reduced=" + $skC2Rm.reduced + " layers=" + $skC2Rm.layers + " particles=" + $skC2Rm.particles) -Severity 'severe' -Category 'a11y'
                [void](Invoke-QaApi -App $app -Method POST -Path '/api/skins/delete' -Body @{ id = 'qa-v2-cdp' } -TimeoutSec 20)
                [void](Invoke-QaApi -App $app -Method POST -Path '/api/skins/activate' -Body @{ id = 'default' } -TimeoutSec 20)
                Remove-Item -LiteralPath $skC2Tmp -Recurse -Force -ErrorAction SilentlyContinue
            } catch {
                try { [void](Invoke-QaApi -App $app -Method POST -Path '/api/skins/activate' -Body @{ id = 'default' } -TimeoutSec 10) } catch {}
                Assert-Qa -Name 'edge_cdp_0215_skins_v2_cdp_block' -Condition $false -Detail $_.Exception.Message -Severity 'severe' -Category 'ui'
            }

            # 0.2.11-beta.2: Simple mode shows the same live photo/vector gamepad as
            # Advanced and carries the same settings (mode switch, remember, facts).
            $simplePadPre = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  (async () => {
    const out = {};
    try {
      const q = s => document.querySelector(s);
      const token = sessionStorage.getItem('dsm_token') || '';
      const api = async (path, method, body) => { const r = await fetch(path, { method: method || 'GET', headers: Object.assign({ 'X-DSM-Token': token }, body ? { 'Content-Type': 'application/json' } : {}), body: body ? JSON.stringify(body) : undefined, cache: 'no-store', credentials: 'omit' }); return r.json(); };
      const shapeVisible = shape => { const svgs = [...document.querySelectorAll('#simple-pad-wrap .pad-shape')]; const v = svgs.filter(s => s.dataset.shape === shape)[0]; return v ? getComputedStyle(v).display : ''; };
      const modeBtn = q('#ui-mode-switch [data-ui-mode="simple"]'); if (modeBtn) modeBtn.click();
      await sleep(1600);
      const wrap = q('#simple-pad-wrap');
      const shape0 = wrap ? wrap.dataset.shape : '';
      out.active = (q('.screen.is-active') || {}).id || '';
      out.wrap = !!wrap;
      out.shape0 = shape0;
      out.vis0 = shapeVisible(shape0);
      out.photo = !!(wrap && wrap.querySelector('.pad-shape[data-shape="dualsense"] image.pad-photo'));
      out.xboxPhoto = !!(wrap && wrap.querySelector('.pad-shape[data-shape="xbox"] image.pad-photo'));
      out.tags = wrap ? wrap.querySelectorAll('.pad-tags .pad-tag').length : 0;
      out.aux = wrap ? wrap.querySelectorAll('.pad-aux .pad-aux-btn').length : 0;
      out.oldDspad = !!(q('#simple-gamepad-body .ds-pad'));
      out.segBtns = q('#simple-pad-shape-seg') ? q('#simple-pad-shape-seg').querySelectorAll('[data-pad-shape]').length : 0;
      out.remember = !!(q('#simple-pad-remember'));
      out.modeStatus = (q('#simple-pad-mode-status') || {}).textContent || '';
      out.modeHid = (q('#simple-pad-mode-hid') || {}).textContent || '';
      out.wPct = wrap ? Math.round(wrap.getBoundingClientRect().width) : 0;
      out.cardW = q('#simple-gamepad-card') ? Math.round(q('#simple-gamepad-card').getBoundingClientRect().width) : 0;
      const xb = q('#simple-pad-shape-seg [data-pad-shape="xbox"]'); if (xb) xb.click();
      await sleep(1100);
      const w2 = q('#simple-pad-wrap');
      out.xbox = { shape: w2 ? w2.dataset.shape : '', display: shapeVisible('xbox'), advShape: (q('#pad-wrap') || { dataset: {} }).dataset.shape, active: (q('#simple-pad-shape-seg [data-pad-shape="xbox"]') || { classList: { contains: () => false } }).classList.contains('is-active'), modeStatus: (q('#simple-pad-mode-status') || {}).textContent || '' };
      const ds = q('#simple-pad-shape-seg [data-pad-shape="dualsense"]'); if (ds) ds.click();
      await sleep(1100);
      const w3 = q('#simple-pad-wrap');
      out.ds = { shape: w3 ? w3.dataset.shape : '', display: shapeVisible('dualsense'), photo: !!(w3 && w3.querySelector('.pad-shape[data-shape="dualsense"] image.pad-photo')), active: (q('#simple-pad-shape-seg [data-pad-shape="dualsense"]') || { classList: { contains: () => false } }).classList.contains('is-active') };
      const link = await api('/api/dev/link', 'POST', { display: { connected: true, has_state: true, full_mode: true, transport: 'usb', controller_kind: 'dualsense' }, live: { has_state: true, full: true, pressed: ['cross', 'l2'], lx: 128, ly: 128, rx: 128, ry: 128, l2: 200, r2: 0 } });
      await sleep(1400);
      out.linkOk = !!(link && link.ok !== false);
      out.live = { cross: !!q('#simple-pad-wrap .pad-zone[data-source="cross"].is-pressed'), l2: !!q('#simple-pad-wrap .pad-zone[data-source="l2"].is-pressed'), hint: (q('#simple-pad-pressed') || {}).textContent || '', advCross: !!q('#pad-wrap .pad-zone[data-source="cross"].is-pressed') };
      await api('/api/dev/link', 'POST', { display: { connected: true, has_state: true, full_mode: true, transport: 'usb', controller_kind: 'dualsense' }, live: { has_state: true, full: true, pressed: [], lx: 128, ly: 128, rx: 128, ry: 128, l2: 0, r2: 0 } });
      await sleep(500);
      out.liveCleared = !q('#simple-pad-wrap .pad-zone[data-source="cross"].is-pressed');
      out.docScroll = Math.max(document.documentElement.scrollWidth, document.body.scrollWidth);
      out.innerW = innerWidth;
      const ab = q('#ui-mode-switch [data-ui-mode="advanced"]'); if (ab) ab.click();
      await sleep(700);
      out.restored = (q('.screen.is-active') || {}).id || '';
    } catch (e) { out.error = String(e && e.message || e); }
    window.__simplePad = JSON.stringify(out);
    res(out);
  })();
})
'@
            try {
                $sp = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 4200 -PreExpression $simplePadPre -Expression 'window.__simplePad || "{}"').Value | ConvertFrom-Json
                $spOk = ($null -eq $sp.error) -and ($sp.active -eq 'screen-simple') -and ($sp.wrap -eq $true) -and (@('neutral','dualsense','xbox') -contains [string]$sp.shape0) -and ($sp.vis0 -eq 'block') -and ($sp.photo -eq $true) -and ($sp.xboxPhoto -eq $true) -and ([int]$sp.tags -ge 10) -and ([int]$sp.aux -eq 2) -and ($sp.oldDspad -eq $false) -and ([int]$sp.segBtns -eq 4) -and ($sp.remember -eq $true) -and ([string]$sp.modeStatus -match 'Режим') -and ([int]$sp.wPct -ge 300) -and ($sp.xbox.shape -eq 'xbox') -and ($sp.xbox.display -eq 'block') -and ($sp.xbox.advShape -eq 'xbox') -and ($sp.xbox.active -eq $true) -and ([string]$sp.xbox.modeStatus -match 'Xbox') -and ($sp.ds.shape -eq 'dualsense') -and ($sp.ds.display -eq 'block') -and ($sp.ds.photo -eq $true) -and ($sp.ds.active -eq $true) -and ($sp.linkOk -eq $true) -and ($sp.live.cross -eq $true) -and ($sp.live.l2 -eq $true) -and ($sp.live.advCross -eq $true) -and ([string]$sp.live.hint -match 'cross') -and ($sp.liveCleared -eq $true) -and ([int]$sp.docScroll -le [int]$sp.innerW + 1) -and ($sp.restored -eq 'screen-gamepad')
                Assert-Qa -Name 'edge_cdp_0211_simple_mode_live_photo_gamepad_and_settings' -Condition $spOk -Detail ("active=" + $sp.active + " wrap=" + $sp.wrap + "/" + $sp.shape0 + "/vis=" + $sp.vis0 + " photo=" + $sp.photo + "/" + $sp.xboxPhoto + " tags=" + $sp.tags + " aux=" + $sp.aux + " old=" + $sp.oldDspad + " seg=" + $sp.segBtns + " rem=" + $sp.remember + " w=" + $sp.wPct + "/" + $sp.cardW + " xbox=" + $sp.xbox.shape + "/" + $sp.xbox.display + "/" + $sp.xbox.advShape + "/" + $sp.xbox.active + " ds=" + $sp.ds.shape + "/" + $sp.ds.display + "/" + $sp.ds.photo + " live=" + $sp.live.cross + "/" + $sp.live.l2 + "/" + $sp.live.advCross + "/cleared=" + $sp.liveCleared + " scroll=" + $sp.docScroll + "/" + $sp.innerW + " restored=" + $sp.restored + " modeStatus=" + $sp.modeStatus + " err=" + $sp.error) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'edge_cdp_0211_simple_mode_live_photo_gamepad_and_settings' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }

            # 0.2.11-beta.3 UX/UI refactor: Simple hierarchy (hero -> live gamepad ->
            # scenarios -> gyro -> compact clock), folded clock colours, slim compact
            # banner, Audio screen tiles/transport grid and Electronika select grid.
            $uxRefPre = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  (async () => {
    const out = {};
    try {
      const q = s => document.querySelector(s);
      const rect = el => { const r = el.getBoundingClientRect(); return { l: Math.round(r.left), t: Math.round(r.top), r: Math.round(r.right), b: Math.round(r.bottom), w: Math.round(r.width), h: Math.round(r.height) }; };
      const overlap = (a, b) => !(a.r <= b.l + 1 || b.r <= a.l + 1 || a.b <= b.t + 1 || b.b <= a.t + 1);
      const simpleBtn = q('#ui-mode-switch [data-ui-mode="simple"]'); if (simpleBtn) simpleBtn.click();
      await sleep(1500);
      const col = [...document.querySelectorAll('#screen-simple .simple-col-main > section')];
      out.simpleOrder = col.map(s => s.id || s.className.replace(/\bcard\b/g, '').trim().split(/\s+/).join('-'));
      const fold = q('#simple-clock-card details.clock-colors-fold');
      out.fold = { exists: !!fold, open: fold ? fold.open : null, summary: fold ? (fold.querySelector('summary') || {}).textContent || '' : '', inputs: fold ? fold.querySelectorAll('[data-clock-color]').length : 0, inSimple: fold ? !!fold.closest('#simple-clock-card') : false };
      out.simplePad = !!q('#simple-pad-wrap') && !!q('#simple-pad-wrap .pad-shape[data-shape] image.pad-photo');
      const ban = q('#banners .banner.is-compact');
      out.banner = ban ? { text: (ban.textContent || '').replace(/\s+/g, ' ').trim(), h: Math.round(ban.getBoundingClientRect().height), display: getComputedStyle(ban).display, align: getComputedStyle(ban).alignItems } : null;
      out.bannerCount = document.querySelectorAll('#banners .banner').length;
      const adv = q('#ui-mode-switch [data-ui-mode="advanced"]'); if (adv) adv.click();
      await sleep(700);
      const navA = q('#nav [data-nav="audio"]'); if (navA) navA.click();
      await sleep(1100);
      const meta = q('#screen-audio .audio-meta');
      const tiles = meta ? [...meta.children] : [];
      const tr = tiles.map(rect);
      let tilesOverlap = false;
      for (let i = 0; i < tr.length; i++) for (let j = i + 1; j < tr.length; j++) if (overlap(tr[i], tr[j])) tilesOverlap = true;
      let labelBelowValue = true;
      for (const tile of tiles) { const dt = tile.querySelector('dt'), dd = tile.querySelector('dd'); if (!dt || !dd) continue; const a = rect(dt), b = rect(dd); if (b.t + 1 < a.b) labelBelowValue = false; }
      out.audio = {
        metaTiles: tiles.length,
        metaCols: meta ? getComputedStyle(meta).gridTemplateColumns.split(' ').length : 0,
        tilesOverlap, labelBelowValue,
        tileMinW: tr.length ? Math.min(...tr.map(x => x.w)) : 0,
        btns: document.querySelectorAll('#screen-audio .audio-btns button').length,
        gridCols: (() => { const t = q('#screen-audio .audio-transport'); return t ? getComputedStyle(t).gridTemplateColumns.split(' ').length : 0; })(),
        seekTop: q('#screen-audio .audio-seek') ? rect(q('#screen-audio .audio-seek')).t : 0,
        volTop: q('#screen-audio .audio-volume') ? rect(q('#screen-audio .audio-volume')).t : 0,
        btnsTop: q('#screen-audio .audio-btns') ? rect(q('#screen-audio .audio-btns')).t : 0,
        exportLabels: document.querySelectorAll('#screen-audio .audio-export label').length,
        scrollW: Math.max(document.documentElement.scrollWidth, document.body.scrollWidth), innerW: innerWidth,
        cardW: q('#screen-audio .audio-card') ? rect(q('#screen-audio .audio-card')).w : 0,
      };
      const navE = q('#nav [data-nav="electronika"]'); if (navE) navE.click();
      await sleep(1700);
      const pick = q('#el-audio-pick') || q('.el-audio-pick');
      const fields = pick ? [...pick.querySelectorAll('.el-audio-field')] : [];
      const fr = fields.map(rect);
      const card = q('#el-audio-card');
      const cardR = card ? rect(card) : null;
      out.electronika = {
        fields: fields.length,
        themeW: fr[0] ? fr[0].w : 0,
        condTop: fr[1] ? fr[1].t : 0, bitTop: fr[2] ? fr[2].t : 0,
        condW: fr[1] ? fr[1].w : 0, bitW: fr[2] ? fr[2].w : 0,
        pickW: pick ? rect(pick).w : 0,
        heights: [...(pick ? pick.querySelectorAll('select') : [])].map(s => Math.round(s.getBoundingClientRect().height)),
        fits: !!(cardR && fr.length === 3 && fr.every(x => x.r <= cardR.r + 1 && x.l >= cardR.l - 1)),
        scrollW: Math.max(document.documentElement.scrollWidth, document.body.scrollWidth), innerW: innerWidth,
      };
      const navG = q('#nav [data-nav="gamepad"]'); if (navG) navG.click();
      await sleep(500);
    } catch (e) { out.error = String(e && e.message || e); }
    window.__uxRef = JSON.stringify(out);
    res(out);
  })();
})
'@
            try {
                $ux = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 4200 -PreExpression $uxRefPre -Expression 'window.__uxRef || "{}"').Value | ConvertFrom-Json
                $ord = @($ux.simpleOrder)
                $iHero = [Array]::IndexOf($ord, 'simple-hero'); $iPad = [Array]::IndexOf($ord, 'simple-gamepad-card'); $iScen = [Array]::IndexOf($ord, 'simple-scenarios'); $iGyro = [Array]::IndexOf($ord, 'simple-gyro-card'); $iClock = [Array]::IndexOf($ord, 'simple-clock-card'); $iDrv = [Array]::IndexOf($ord, 'simple-driver-card')
                $orderOk = ($iHero -eq 0) -and ($iPad -eq 1) -and ($iScen -eq 2) -and ($iGyro -eq 3) -and ($iClock -eq 4) -and ($iDrv -eq 5)
                $foldOk = ($ux.fold.exists -eq $true) -and ($ux.fold.open -eq $false) -and ($ux.fold.inSimple -eq $true) -and ([int]$ux.fold.inputs -eq 9) -and ([string]$ux.fold.summary -match 'Цвета цифр')
                $banOk = ($null -ne $ux.banner) -and ([string]$ux.banner.text -match 'dry-run') -and ([int]$ux.banner.h -le 48) -and ($ux.banner.display -eq 'flex') -and ($ux.banner.align -eq 'center')
                $auOk = ([int]$ux.audio.metaTiles -eq 6) -and ([int]$ux.audio.metaCols -eq 3) -and ($ux.audio.tilesOverlap -eq $false) -and ($ux.audio.labelBelowValue -eq $true) -and ([int]$ux.audio.tileMinW -ge 90) -and ([int]$ux.audio.btns -eq 4) -and ([int]$ux.audio.gridCols -eq 3) -and ([math]::Abs([int]$ux.audio.seekTop - [int]$ux.audio.btnsTop) -le 14) -and ([math]::Abs([int]$ux.audio.volTop - [int]$ux.audio.btnsTop) -le 14) -and ([int]$ux.audio.exportLabels -eq 5) -and ([int]$ux.audio.scrollW -le [int]$ux.audio.innerW + 1)
                $elOk = ([int]$ux.electronika.fields -eq 3) -and ([math]::Abs([int]$ux.electronika.themeW - [int]$ux.electronika.pickW) -le 2) -and ([math]::Abs([int]$ux.electronika.condTop - [int]$ux.electronika.bitTop) -le 2) -and ([math]::Abs([int]$ux.electronika.condW - [int]$ux.electronika.bitW) -le 3) -and ($ux.electronika.fits -eq $true) -and (@($ux.electronika.heights | Where-Object { $_ -lt 30 -or $_ -gt 46 }).Count -eq 0)
                $uxOk = ($null -eq $ux.error) -and ($ux.simplePad -eq $true) -and $orderOk -and $foldOk -and $banOk -and $auOk -and $elOk
                Assert-Qa -Name 'edge_cdp_0211_ux_refactor_simple_order_clock_fold_banner_audio_electronika' -Condition $uxOk -Detail ("order=" + ($ord -join '>') + " fold=" + $ux.fold.exists + "/" + $ux.fold.open + "/" + $ux.fold.inputs + " bannerH=" + $(if ($ux.banner) { $ux.banner.h } else { 'x' }) + " audioMeta=" + $ux.audio.metaTiles + "/" + $ux.audio.metaCols + "/ov=" + $ux.audio.tilesOverlap + "/lab=" + $ux.audio.labelBelowValue + "/minW=" + $ux.audio.tileMinW + " transport=" + $ux.audio.btns + "/" + $ux.audio.gridCols + "/" + $ux.audio.btnsTop + "," + $ux.audio.seekTop + "," + $ux.audio.volTop + " export=" + $ux.audio.exportLabels + " el=" + $ux.electronika.fields + "/" + $ux.electronika.themeW + "/" + $ux.electronika.pickW + "/" + $ux.electronika.condTop + "," + $ux.electronika.bitTop + "/" + $ux.electronika.condW + "," + $ux.electronika.bitW + "/" + ($ux.electronika.heights -join ',') + " scroll=" + $ux.audio.scrollW + "/" + $ux.audio.innerW + " err=" + $ux.error) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'edge_cdp_0211_ux_refactor_simple_order_clock_fold_banner_audio_electronika' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }

            # 0.2.11-beta.3: 390x844 audio screen keeps 2-column stat tiles and a
            # single-column transport without horizontal page overflow.
            $uxMobPre = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  await sleep(700);
  const nav = document.querySelector('#nav [data-nav="audio"]'); if (nav) nav.click();
  await sleep(1100);
  res(1);
})
'@
            $uxMobExpr = @'
JSON.stringify((function(){
  const q = s => document.querySelector(s);
  const meta = q('#screen-audio .audio-meta'), tr = q('#screen-audio .audio-transport'), card = q('#screen-audio .audio-card');
  const cr = card ? card.getBoundingClientRect() : null;
  const tiles = meta ? [...meta.children].map(e => e.getBoundingClientRect()) : [];
  let overlap = false;
  for (let i = 0; i < tiles.length; i++) for (let j = i + 1; j < tiles.length; j++) { const a = tiles[i], b = tiles[j]; if (!(a.right <= b.left + 1 || b.right <= a.left + 1 || a.bottom <= b.top + 1 || b.bottom <= a.top + 1)) overlap = true; }
  return { active: (document.querySelector('.screen.is-active') || {}).id || '', metaCols: meta ? getComputedStyle(meta).gridTemplateColumns.split(' ').length : 0, tiles: tiles.length, overlap, trCols: tr ? getComputedStyle(tr).gridTemplateColumns.split(' ').length : 0, cardW: cr ? Math.round(cr.width) : 0, cardR: cr ? Math.round(cr.right) : 0, innerW: innerWidth, scrollW: Math.max(document.documentElement.scrollWidth, document.body.scrollWidth) };
})())
'@
            try {
                $uxm = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 390 -Height 844 -WaitMs 3600 -PreExpression $uxMobPre -Expression $uxMobExpr).Value | ConvertFrom-Json
                $uxmOk = ($uxm.active -eq 'screen-audio') -and ([int]$uxm.metaCols -eq 2) -and ([int]$uxm.tiles -eq 6) -and ($uxm.overlap -eq $false) -and ([int]$uxm.trCols -eq 1) -and ([int]$uxm.cardW -gt 280) -and ([int]$uxm.cardR -le [int]$uxm.innerW) -and ([int]$uxm.scrollW -le [int]$uxm.innerW + 1)
                Assert-Qa -Name 'edge_cdp_0211_ux_refactor_audio_mobile_390' -Condition $uxmOk -Detail ("active=" + $uxm.active + " meta=" + $uxm.metaCols + "/" + $uxm.tiles + "/ov=" + $uxm.overlap + " tr=" + $uxm.trCols + " card=" + $uxm.cardW + "/" + $uxm.cardR + "/" + $uxm.innerW + " scroll=" + $uxm.scrollW) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'edge_cdp_0211_ux_refactor_audio_mobile_390' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }

            # 0.2.11-beta: Audio UI - MP3 source shown as MP3, FLAC container/bit-depth switch, render + download.
            $uiMp3Bytes = [IO.File]::ReadAllBytes((Join-Path $repo 'tests\fixtures\audio\tone-1s-stereo.mp3'))
            [void](Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/audio/load') -Headers @{ 'X-DSM-Token' = $app.Token; 'X-DSM-Audio-Name' = 'tone-ui.mp3' } -ContentType 'application/octet-stream' -Body $uiMp3Bytes -TimeoutSec 30)
            $audioMp3Pre = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  (async () => {
    const out = {};
    try {
      const q = s => document.querySelector(s);
      const nav = q('.nav-item[data-nav="audio"]'); if (nav) nav.click();
      await sleep(1300);
      out.hdr = (q('#hdr-title') || {}).textContent || '';
      out.name = (q('#screen-audio [data-audio-out="name"]') || {}).textContent || '';
      out.kind = (q('#screen-audio [data-audio-out="kind"]') || {}).textContent || '';
      out.cardTitle = (q('#screen-audio .card-title') || {}).textContent || '';
      const cont = q('#screen-audio [data-audio-container]'); if (cont) { cont.value = 'flac'; cont.dispatchEvent(new Event('change', { bubbles: true })); }
      await sleep(250);
      const bits = q('#screen-audio [data-audio-bits]'); if (bits) { bits.value = '24'; bits.dispatchEvent(new Event('change', { bubbles: true })); }
      out.exportText = (q('#screen-audio [data-audio-export]') || {}).textContent || '';
      out.flacShown = !(q('#screen-audio [data-audio-opt="flac"]') || {}).hidden;
      out.wavHidden = !!(q('#screen-audio [data-audio-opt="wav"]') || {}).hidden;
      const msgEl = () => (q('#screen-audio [data-audio-out="message"]') || {}).textContent || '';
      const waitMsg = async (pred, ms) => { const end = Date.now() + ms; while (Date.now() < end) { const t = msgEl(); if (pred(t)) return t; await sleep(120); } return msgEl(); };
      const rbtn = q('#screen-audio [data-audio-render]'); if (rbtn) rbtn.click();
      out.renderMsg = await waitMsg(t => t.indexOf('FLAC') >= 0 && t.indexOf('байт') >= 0, 9000);
      const ebtn = q('#screen-audio [data-audio-export]'); if (ebtn) ebtn.click();
      out.exportMsg = await waitMsg(t => t.indexOf('Сохранено') >= 0 && /\.flac/.test(t), 9000);
    } catch (e) { out.error = String(e && e.message || e); }
    window.__audioMp3Ui = JSON.stringify(out);
    res(out);
  })();
})
'@
            try {
                $aMp3 = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 4200 -PreExpression $audioMp3Pre -Expression 'window.__audioMp3Ui || "{}"').Value | ConvertFrom-Json
                $aMp3Ok = ($null -eq $aMp3.error) -and ($aMp3.hdr -eq 'Аудио') -and ($aMp3.name -eq 'tone-ui.mp3') -and ($aMp3.kind -eq 'MP3') -and ($aMp3.cardTitle -eq 'Проигрыватель и конвертер') -and ($aMp3.exportText -eq 'Скачать FLAC') -and ($aMp3.flacShown -eq $true) -and ($aMp3.wavHidden -eq $true) -and ([string]$aMp3.renderMsg -match 'FLAC 24') -and ([string]$aMp3.exportMsg -match 'Сохранено') -and ([string]$aMp3.exportMsg -match '\.flac')
                Assert-Qa -Name 'edge_cdp_0211_audio_mp3_to_flac_ui' -Condition $aMp3Ok -Detail ("name=" + $aMp3.name + " kind=" + $aMp3.kind + " card=" + $aMp3.cardTitle + " export=" + $aMp3.exportText + " render=" + $aMp3.renderMsg + " exportMsg=" + $aMp3.exportMsg + " err=" + $aMp3.error) -Severity 'severe' -Category 'audio'
            } catch { Assert-Qa -Name 'edge_cdp_0211_audio_mp3_to_flac_ui' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'audio' }

            # RC9.6: English UI has no Russian leftovers across screens, tabs and
            # Electronika (bundled docs, module changelogs and code/log data are excluded).
            $enAuditPre = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const cyr = /[\u0400-\u04FF]/;
  const norm = s => String(s || '').replace(/\s+/g, ' ').trim();
  const skip = el => !!(el && el.closest && el.closest('[data-about-body], .md-body, .upd-changelog, pre, code, #logs-body, #logs-status'));
  const bad = [];
  const add = (kind, text) => { text = norm(text); if (text && cyr.test(text)) bad.push(kind + '|' + text.slice(0, 400)); };
  function collect() {
    const w = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT, null);
    let n;
    while ((n = w.nextNode())) {
      const p = n.parentNode;
      if (!p || /^(SCRIPT|STYLE|NOSCRIPT|CODE|PRE)$/.test(p.tagName) || skip(p)) continue;
      add('T', n.nodeValue);
    }
    for (const el of document.body.querySelectorAll('*')) {
      if (/^(SCRIPT|STYLE|NOSCRIPT|CODE|PRE)$/.test(el.tagName) || skip(el)) continue;
      for (const a of ['title', 'aria-label', 'placeholder', 'alt']) {
        if (el.hasAttribute(a)) add('A:' + a, el.getAttribute(a));
      }
    }
  }
  (async () => {
    try {
      const adv = document.querySelector('#ui-mode-switch [data-ui-mode="advanced"]'); if (adv) { adv.click(); await sleep(700); }
      const enBtn = document.querySelector('#hdr-lang-seg [data-lang="en"]'); if (enBtn) enBtn.click();
      await sleep(1300);
      collect();
      const navs = [...document.querySelectorAll('#nav [data-nav]')].filter(b => getComputedStyle(b).display !== 'none' && b.getBoundingClientRect().width > 0).map(b => b.dataset.nav);
      for (const nav of navs) {
        const b = document.querySelector('#nav [data-nav="' + nav + '"]'); if (!b) continue;
        b.click(); await sleep(750); collect();
        if (nav === 'system') {
          const tabs = [...document.querySelectorAll('#screen-system [data-sys-tab]')].map(t => t.dataset.sysTab);
          for (const tab of tabs) { const tb = document.querySelector('#screen-system [data-sys-tab="' + tab + '"]'); if (!tb) continue; tb.click(); await sleep(650); collect(); }
        }
        if (nav === 'profiles') {
          const tabs = [...document.querySelectorAll('#screen-profiles [data-pe-tab]')].map(t => t.dataset.peTab);
          for (const tab of tabs) { const tb = document.querySelector('#screen-profiles [data-pe-tab="' + tab + '"]'); if (!tb) continue; tb.click(); await sleep(550); collect(); }
        }
        if (nav === 'electronika') { await sleep(700); collect(); }
      }
      const ruBtn = document.querySelector('#hdr-lang-seg [data-lang="ru"]'); if (ruBtn) ruBtn.click();
      await sleep(700);
    } catch (e) { bad.push('ERR|' + String(e && e.message || e)); }
    window.__enAuditBad = JSON.stringify([...new Set(bad)]);
    res(1);
  })();
})
'@
            try {
                $enAudit = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 4200 -PreExpression $enAuditPre -Expression 'window.__enAuditBad || "[]"').Value | ConvertFrom-Json
                $enAuditArr = @($enAudit)
                try { [IO.File]::WriteAllLines((Join-Path $env:TEMP 'opencode\en_leftovers_rc96.txt'), [string[]]$enAuditArr, (New-Object System.Text.UTF8Encoding($false))) } catch {}
                Assert-Qa -Name 'rc96_english_ui_no_russian_leftovers' -Condition ($enAuditArr.Count -eq 0) -Detail ("leftovers=" + $enAuditArr.Count + " " + (($enAuditArr | Select-Object -First 4) -join ' // ')) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'rc96_english_ui_no_russian_leftovers' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }
            # 0.2.11 Audio Engine card in Advanced mode (real browser): upload a generated WAV
            # through the file input, verify controls/status and Render; the stream stays lazy.
            $audioUiPre = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  function wavBytes(rate, ms) {
    const frames = Math.round(rate * ms / 1000), size = 44 + frames * 2;
    const b = new Uint8Array(size), dv = new DataView(b.buffer);
    const tag = (o, s) => { for (let i = 0; i < s.length; i++) b[o + i] = s.charCodeAt(i); };
    tag(0, 'RIFF'); dv.setUint32(4, 36 + frames * 2, true); tag(8, 'WAVE'); tag(12, 'fmt ');
    dv.setUint32(16, 16, true); dv.setUint16(20, 1, true); dv.setUint16(22, 1, true);
    dv.setUint32(24, rate, true); dv.setUint32(28, rate * 2, true); dv.setUint16(32, 2, true); dv.setUint16(34, 16, true);
    tag(36, 'data'); dv.setUint32(40, frames * 2, true);
    for (let i = 0; i < frames; i++) dv.setInt16(44 + i * 2, Math.round(Math.sin(2 * Math.PI * 440 * i / rate) * 3000), true);
    return b;
  }
  (async () => {
    const out = { error: null };
    try {
      const nav = document.querySelector('#nav [data-nav="audio"]'); if (nav) nav.click();
      await sleep(900);
      const host = document.getElementById('screen-audio');
      out.active = (document.querySelector('.screen.is-active') || {}).id || '';
      const activeNav = document.querySelector('#nav .nav-item.is-active');
      out.navActive = activeNav && activeNav.dataset ? activeNav.dataset.nav : '';
      out.ready = host ? host.dataset.ready : '';
      out.card = !!document.querySelector('#screen-audio .audio-card');
      out.pick = !!document.querySelector('#screen-audio [data-audio-pick]');
      const input = document.querySelector('#screen-audio [data-audio-file]');
      const dt = new DataTransfer();
      dt.items.add(new File([wavBytes(48000, 250)], 'ui-tone.wav', { type: 'audio/wav' }));
      if (input) { input.files = dt.files; input.dispatchEvent(new Event('change', { bubbles: true })); }
      await sleep(1200);
      const txt = s => { const e = document.querySelector('#screen-audio [data-audio-out="' + s + '"]'); return e ? (e.textContent || '').trim() : ''; };
      out.name = txt('name'); out.kind = txt('kind'); out.duration = txt('duration'); out.rate = txt('rate'); out.channels = txt('channels'); out.state = txt('state');
      const btn = s => { const e = document.querySelector('#screen-audio ' + s); return e ? { disabled: !!e.disabled } : null; };
      out.play = btn('[data-audio-play]'); out.pause = btn('[data-audio-pause]'); out.resume = btn('[data-audio-resume]'); out.stop = btn('[data-audio-stop]'); out.exportBtn = btn('[data-audio-export]'); out.renderBtn = btn('[data-audio-render]'); out.midiBtn = btn('[data-audio-midi]');
      out.formats = [...document.querySelectorAll('#screen-audio [data-audio-format] option')].map(o => o.value);
      out.rates = [...document.querySelectorAll('#screen-audio [data-audio-rate] option')].map(o => o.value);
      out.channelsOpts = [...document.querySelectorAll('#screen-audio [data-audio-channels] option')].map(o => o.value);
      const render = document.querySelector('#screen-audio [data-audio-render]'); if (render) render.click();
      await sleep(1100);
      out.message = txt('message');
      out.scrollW = Math.max(document.documentElement.scrollWidth, document.body.scrollWidth); out.innerW = innerWidth;
      const card = host ? host.querySelector('.audio-card') : null;
      out.cardRect = card ? [Math.round(card.getBoundingClientRect().width), Math.round(card.getBoundingClientRect().height)] : null;
      try {
        const raw = sessionStorage.getItem('dsm_token') || '';
        const st = await (await fetch('/api/audio/status', { headers: { 'X-DSM-Token': raw }, cache: 'no-store', credentials: 'omit' })).json();
        out.apiLoaded = !!(st && st.audio && st.audio.loaded);
        out.apiName = st && st.audio && st.audio.source ? st.audio.source.name : '';
        out.apiLazy = st && st.audio ? st.audio.lazy : null;
      } catch (e) { out.apiError = String(e && e.message || e); }
    } catch (e) { out.error = String(e && e.message || e); }
    window.__audioUiResult = JSON.stringify(out);
    res(window.__audioUiResult);
  })();
})
'@
            try {
                $au = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 3600 -PreExpression $audioUiPre -Expression 'window.__audioUiResult || "{}"').Value | ConvertFrom-Json
                $auButtons = ($au.play.disabled -eq $false) -and ($au.pause.disabled -eq $true) -and ($au.resume.disabled -eq $true) -and ($au.stop.disabled -eq $true) -and ($au.exportBtn.disabled -eq $false) -and ($au.renderBtn.disabled -eq $false) -and ($au.midiBtn.disabled -eq $true)
                $auOk = ($null -eq $au.error) -and ($au.active -eq 'screen-audio') -and ($au.navActive -eq 'audio') -and ($au.ready -eq '1') -and ($au.card -eq $true) -and ($au.pick -eq $true) -and ($au.name -eq 'ui-tone.wav') -and ($au.kind -eq 'WAV') -and ([string]$au.duration -match '^0\.25') -and ($au.rate -eq '48000 Hz') -and ($au.channels -eq '1') -and $auButtons -and ((@($au.formats) -join ',') -eq 'i16,u8,i32,f32') -and ((@($au.rates) -join ',') -eq '48000,44100') -and ((@($au.channelsOpts) -join ',') -eq '2,1') -and ([string]$au.message -match 'Hz') -and ([string]$au.message -match '\d+') -and ($au.apiLoaded -eq $true) -and ($au.apiName -eq 'ui-tone.wav') -and ($au.apiLazy -eq $true) -and ([int]$au.scrollW -le [int]$au.innerW + 1) -and ($null -ne $au.cardRect) -and ([int]$au.cardRect[0] -gt 400)
                Assert-Qa -Name 'edge_cdp_audio_card_upload_render_lazy' -Condition $auOk -Detail ("active=" + $au.active + "/" + $au.navActive + " card=" + $au.card + " name=" + $au.name + " kind=" + $au.kind + " dur=" + $au.duration + " rate=" + $au.rate + " ch=" + $au.channels + " buttons=" + $auButtons + " msg=" + $au.message + " api=" + $au.apiName + "/lazy=" + $au.apiLazy + " scroll=" + $au.scrollW + "/" + $au.innerW + " err=" + $au.error) -Severity 'severe' -Category 'audio'
            } catch { Assert-Qa -Name 'edge_cdp_audio_card_upload_render_lazy' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'audio' }
            # 0.2.11: full Audio Engine UI cycle — upload WAV, Render, Export WAV,
            # Play → Pause (position holds) → Seek while paused → Resume → Stop,
            # volume change reaches the server, then FLAC upload/Render through
            # the same file input and the choose-file button is enabled up front.
            $audioFlowPre = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const out = { error: null };
  const token = sessionStorage.getItem('dsm_token') || '';
  const api = async (path, method, body) => { const r = await fetch(path, { method: method || 'GET', headers: Object.assign({ 'X-DSM-Token': token }, body ? { 'Content-Type': 'application/json' } : {}), body: body ? JSON.stringify(body) : undefined, cache: 'no-store', credentials: 'omit' }); return r.json(); };
  const txt = s => { const e = document.querySelector('#screen-audio [data-audio-out="' + s + '"]'); return e ? (e.textContent || '').trim() : ''; };
  const btn = s => { const e = document.querySelector('#screen-audio ' + s); return e ? { disabled: !!e.disabled } : null; };
  const waitFor = async (fn, ms) => { const end = Date.now() + (ms || 5000); while (Date.now() < end) { if (fn()) return true; await sleep(100); } return false; };
  function wavBytes(rate, ms, amp) {
    const frames = Math.round(rate * ms / 1000), size = 44 + frames * 2;
    const b = new Uint8Array(size), dv = new DataView(b.buffer);
    const tag = (o, s) => { for (let i = 0; i < s.length; i++) b[o + i] = s.charCodeAt(i); };
    tag(0, 'RIFF'); dv.setUint32(4, 36 + frames * 2, true); tag(8, 'WAVE'); tag(12, 'fmt ');
    dv.setUint32(16, 16, true); dv.setUint16(20, 1, true); dv.setUint16(22, 1, true);
    dv.setUint32(24, rate, true); dv.setUint32(28, rate * 2, true); dv.setUint16(32, 2, true); dv.setUint16(34, 16, true);
    tag(36, 'data'); dv.setUint32(40, frames * 2, true);
    for (let i = 0; i < frames; i++) dv.setInt16(44 + i * 2, Math.round(Math.sin(2 * Math.PI * 440 * i / rate) * amp), true);
    return b;
  }
  (async () => {
    try {
      const nav = document.querySelector('#nav [data-nav="audio"]'); if (nav) nav.click();
      await sleep(900);
      const pick0 = document.querySelector('#screen-audio [data-audio-pick]');
      out.pickInitial = pick0 ? !pick0.disabled : null;
      const input = document.querySelector('#screen-audio [data-audio-file]');
      out.accept = input ? (input.getAttribute('accept') || '') : '';
      const dt = new DataTransfer();
      dt.items.add(new File([wavBytes(48000, 3000, 0)], 'ui-transport.wav', { type: 'audio/wav' }));
      input.files = dt.files; input.dispatchEvent(new Event('change', { bubbles: true }));
      await waitFor(() => txt('name') === 'ui-transport.wav', 5000);
      out.loaded = { name: txt('name'), kind: txt('kind'), state: txt('state'), play: btn('[data-audio-play]'), exportBtn: btn('[data-audio-export]'), midiBtn: btn('[data-audio-midi]') };
      const renderBtn = document.querySelector('#screen-audio [data-audio-render]'); if (renderBtn) renderBtn.click();
      await waitFor(() => txt('message').indexOf(':') >= 0, 5000);
      out.renderMsg = txt('message');
      const expBtn = document.querySelector('#screen-audio [data-audio-export]'); if (expBtn) expBtn.click();
      await waitFor(() => txt('message').indexOf(':') >= 0 && txt('message') !== out.renderMsg, 5000);
      out.exportMsg = txt('message');
      const playBtn = document.querySelector('#screen-audio [data-audio-play]'); if (playBtn) playBtn.click();
      await waitFor(() => txt('state') === 'Играет', 7000);
      out.playing = { state: txt('state'), pause: btn('[data-audio-pause]'), stop: btn('[data-audio-stop]'), pos: txt('position') };
      await sleep(250);
      const pauseBtn = document.querySelector('#screen-audio [data-audio-pause]'); if (pauseBtn) pauseBtn.click();
      await waitFor(() => txt('state') === 'На паузе', 4000);
      const posA = parseFloat(txt('position')) || 0; await sleep(450); const posB = parseFloat(txt('position')) || 0;
      out.paused = { state: txt('state'), resume: btn('[data-audio-resume]'), play: btn('[data-audio-play]'), held: Math.abs(posB - posA) < 0.08, posA: posA, posB: posB };
      const seek = document.querySelector('#screen-audio [data-audio-seek]');
      if (seek) { seek.value = '1.5'; seek.dispatchEvent(new Event('input', { bubbles: true })); seek.dispatchEvent(new Event('change', { bubbles: true })); }
      await waitFor(() => { const p = parseFloat(txt('position')) || 0; return p >= 1.4 && p <= 1.75; }, 3000);
      out.seekPos = parseFloat(txt('position')) || 0;
      const resumeBtn = document.querySelector('#screen-audio [data-audio-resume]'); if (resumeBtn) resumeBtn.click();
      await waitFor(() => txt('state') === 'Играет', 4000);
      await sleep(200);
      const stopBtn = document.querySelector('#screen-audio [data-audio-stop]'); if (stopBtn) stopBtn.click();
      await waitFor(() => txt('state') === 'Остановлено', 4000);
      out.stopped = { state: txt('state'), stop: btn('[data-audio-stop]'), play: btn('[data-audio-play]') };
      const vol = document.querySelector('#screen-audio [data-audio-volume]');
      if (vol) { vol.value = '0.45'; vol.dispatchEvent(new Event('input', { bubbles: true })); vol.dispatchEvent(new Event('change', { bubbles: true })); }
      await sleep(800);
      const stVol = await api('/api/audio/status');
      out.volume = stVol && stVol.audio && stVol.audio.playback ? stVol.audio.playback.volume : null;
      const flacB64 = '__FLAC_B64__';
      const bin = atob(flacB64); const arr = new Uint8Array(bin.length); for (let i = 0; i < bin.length; i++) arr[i] = bin.charCodeAt(i);
      const dt2 = new DataTransfer(); dt2.items.add(new File([arr], 'ui-test.flac', { type: 'audio/flac' }));
      input.files = dt2.files; input.dispatchEvent(new Event('change', { bubbles: true }));
      await waitFor(() => txt('name') === 'ui-test.flac', 5000);
      out.flac = { name: txt('name'), kind: txt('kind'), rate: txt('rate'), channels: txt('channels'), state: txt('state'), play: btn('[data-audio-play]'), midiBtn: btn('[data-audio-midi]') };
      const prevMsg = txt('message');
      const r2 = document.querySelector('#screen-audio [data-audio-render]'); if (r2) r2.click();
      await waitFor(() => txt('message') !== prevMsg && txt('message').indexOf('48000') >= 0, 5000);
      out.flacRenderMsg = txt('message');
    } catch (e) { out.error = String(e && e.message || e); }
    window.__audioFlow = JSON.stringify(out);
    res(window.__audioFlow);
  })();
})
'@
            try {
                $audioFlow = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 3600 -PreExpression ($audioFlowPre.Replace('__FLAC_B64__', 'ZkxhQwAAACIQABAAAC6YAC6YC7gC8AAAEADj57lCO84XEkUz/FhhriJ1AwAAEgAAAAAAAAAAAAAAAAAAAAAQAAQAACggAAAAcmVmZXJlbmNlIGxpYkZMQUMgMS40LjMgMjAyMzA2MjMAAAAAgQAgAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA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GLE1HBMvXJYaMiqnH3TyrIugeRDsBbDiecGM5job8Is+qRkVDwqHTcyhizNE01aPvlrX5NMMdG1uI8FJHSZEu+sxvnP6o8EPNF+1RCymwv3FAOxIy1ztLgmlblLnGGYSe1bDzKNNoVDLeWcpuX6qbVSNum3km6zI2GaPyAYS5Fab45ll5WuxCjyCCi2pluWLDnej7NsAxg0/B0YGbyu/o3ySIGZ/aX+6LauXM/GVVesk08FgTH7zOkh4JZXjRXIRCWkInv0jXq6DZssHRBaEkP8Lta9jcLY8frpiSzn4tkQzof1V96mPXNyx6Jea8mXpaWSmF8s0Fj85L87TUcz2U9gq6/xWkyOsJBxzBpHLdK25P05lJIjjJSKZxx8yE5OvbMPO4I9MYLfOQaQlsjaYbROaL7IgE7MXOdGkmNTrtCqby8ER4aiZR5Dsbv5DU0YwqtY0KygUoc+0ATbfSM9urkVlSkWoxsOTK/7jm2kRApXcJD/HSKRQElck2kFIAl61CSQ58Qr6k0beG06JcShABKltkuM8oOYlq3sumpVL58v8j89XojvS+ybl53fkAcMil7fcLeNMOuCoLE/nvDMX8352LSGpV/UxhgyIb4RCGJb+iBM8lwv7vklDqUmeCKHnGGPaES7jGA5e8vaBXgIiUiKOfsMptqi3SLLZqwFklXP8RP9FdyslOE12jQ2jXo7NF8kwXcqFpbvoSlfnJE96ZnF1rl65uKUC4/UNfYZ6e6VoTEEEaQD5Z2dKz1wyO88qEtIgt5E1+Mdo3Os0hweqsWcVmJ3CscmCJPmXT/nnkOL0bEOnyU/X+rAAATTAAKXACmoVlfTho+Bm2A+/AKVwF14JMzheACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACACAAP//////////D//////////w//////////+wF2gF6QR3EyiDMmdZEmrZpmM3zGNbLIN6E1ikryS4E8ulhojUT/Nui5cmdeeGscfdc86HNEoVQaYrnH7W7jkvwPhbPe2OuaeWi377aboRXqjB/xUcddo5qklEO72OnHlwhUzS0wnrHsdG/ihJHvpBkATIgeWzmpcMcS7ifyTFRbz1AxMpTKEF6rQEwYf8ywmpK7PLfepbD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')) -Expression 'window.__audioFlow || "{}"').Value | ConvertFrom-Json
                $fl = $audioFlow.loaded; $pl = $audioFlow.playing; $pa = $audioFlow.paused; $stp = $audioFlow.stopped; $flac = $audioFlow.flac
                $audioFlowOk = ($null -eq $audioFlow.error) -and ($audioFlow.pickInitial -eq $true) -and ([string]$audioFlow.accept -match '\.wav') -and ([string]$audioFlow.accept -match '\.flac') -and ([string]$audioFlow.accept -match '\.mid') -and ($fl.name -eq 'ui-transport.wav') -and ($fl.kind -eq 'WAV') -and ($fl.play.disabled -eq $false) -and ($fl.exportBtn.disabled -eq $false) -and ($fl.midiBtn.disabled -eq $true) -and ([string]$audioFlow.renderMsg -match '48000') -and ([string]$audioFlow.exportMsg -match 'ui-transport') -and ($pl.state -eq 'Играет') -and ($pl.pause.disabled -eq $false) -and ($pl.stop.disabled -eq $false) -and ($pa.state -eq 'На паузе') -and ($pa.resume.disabled -eq $false) -and ($pa.play.disabled -eq $true) -and ($pa.held -eq $true) -and ([double]$audioFlow.seekPos -ge 1.4) -and ([double]$audioFlow.seekPos -le 1.75) -and ($stp.state -eq 'Остановлено') -and ($stp.stop.disabled -eq $true) -and ($stp.play.disabled -eq $false) -and ([math]::Abs([double]$audioFlow.volume - 0.45) -lt 0.01) -and ($flac.name -eq 'ui-test.flac') -and ($flac.kind -eq 'FLAC') -and ($flac.rate -eq '48000 Hz') -and ($flac.channels -eq '2') -and ($flac.play.disabled -eq $false) -and ($flac.midiBtn.disabled -eq $true) -and ([string]$audioFlow.flacRenderMsg -match '48000')
                Assert-Qa -Name 'edge_cdp_0211_audio_transport_play_pause_seek_resume_stop_volume_export_flac' -Condition $audioFlowOk -Detail ("pick=" + $audioFlow.pickInitial + " accept=" + $audioFlow.accept + " loaded=" + $fl.name + "/" + $fl.kind + " render=" + ([string]$audioFlow.renderMsg) + " export=" + ([string]$audioFlow.exportMsg) + " play=" + $pl.state + " pause=" + $pa.state + "/held=" + $pa.held + " seek=" + $audioFlow.seekPos + " stop=" + $stp.state + " vol=" + $audioFlow.volume + " flac=" + $flac.kind + "/" + $flac.rate + "/" + $flac.channels + " flacRender=" + ([string]$audioFlow.flacRenderMsg) + " err=" + $audioFlow.error) -Severity 'severe' -Category 'audio'
            } catch { Assert-Qa -Name 'edge_cdp_0211_audio_transport_play_pause_seek_resume_stop_volume_export_flac' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'audio' }
            $audioMobPre = 'new Promise(res => { const n=document.querySelector("#nav [data-nav=\"audio\"]"); if(n) n.click(); setTimeout(res, 1100); })'
            $audioMobExpr = 'JSON.stringify((function(){ const h=document.getElementById("screen-audio"), c=h?h.querySelector(".audio-card"):null, g=h?h.querySelector(".audio-grid"):null; return {active:(document.querySelector(".screen.is-active")||{}).id||"", scrollW: Math.max(document.documentElement.scrollWidth, document.body.scrollWidth), innerW: innerWidth, card: c?[Math.round(c.getBoundingClientRect().left),Math.round(c.getBoundingClientRect().right),Math.round(c.getBoundingClientRect().width)]:null, gridCols: g?getComputedStyle(g).gridTemplateColumns:"", name: (h&&h.querySelector("[data-audio-out=\"name\"]")||{}).textContent||""}; })())'
            try {
                $am = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 390 -Height 844 -WaitMs 3600 -PreExpression $audioMobPre -Expression $audioMobExpr).Value | ConvertFrom-Json
                $amOk = ($am.active -eq 'screen-audio') -and ([int]$am.scrollW -le [int]$am.innerW) -and ($null -ne $am.card) -and ([int]$am.card[0] -ge 0) -and ([int]$am.card[1] -le [int]$am.innerW) -and ([int]$am.card[2] -gt 280) -and ([string]$am.gridCols -notmatch '\s') -and (([string]$am.name -eq 'ui-tone.wav') -or ([string]$am.name -eq 'ui-test.flac'))
                Assert-Qa -Name 'edge_cdp_audio_mobile_390_single_column_no_overflow' -Condition $amOk -Detail ("active=" + $am.active + " scroll=" + $am.scrollW + "/" + $am.innerW + " card=" + (@($am.card) -join '..') + " cols=" + $am.gridCols + " name=" + $am.name) -Severity 'severe' -Category 'audio'
            } catch { Assert-Qa -Name 'edge_cdp_audio_mobile_390_single_column_no_overflow' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'audio' }
            # 0.2.11 regression: without live gamepad data the connect gate must cover
            # #app (even when onboarding=done), and "set up without gamepad" returns the
            # app surface. -NoSkipOnboarding disables the cdp-eval auto-dismiss.
            $onbExpr = @'
JSON.stringify((function(){
  const onb = document.getElementById('onboarding'), app = document.getElementById('app');
  const sec = document.getElementById('ob-secondary'), stage = document.getElementById('ob-stage-wrap');
  const skipRect = sec ? sec.getBoundingClientRect() : null;
  const legacy = { skip: !!document.getElementById('ob-skip'), kicker: !!document.getElementById('ob-kicker'), lead: !!document.getElementById('ob-lead'), values: !!document.getElementById('ob-values'), primaryHidden: (document.getElementById('ob-primary') || {}).hidden === true, wordmark: ((document.querySelector('#onboarding .ob-wordmark') || {}).textContent || '').trim(), wordmarkSize: parseFloat(getComputedStyle(document.querySelector('#onboarding .ob-wordmark')).fontSize) || 0 };
  const before = { onbHidden: onb ? onb.hidden : null, appHidden: app ? app.hidden : null, bodyOnb: document.body.classList.contains('is-onboarding'), skipText: sec ? (sec.textContent || '').trim() : '', skipW: skipRect ? Math.round(skipRect.width) : 0, stage: stage ? [Math.round(stage.getBoundingClientRect().width), Math.round(stage.getBoundingClientRect().height)] : null, legacy: legacy };
  if (sec && skipRect && skipRect.width > 0) sec.click();
  return { before: before, after: { onbHidden: onb ? onb.hidden : null, appHidden: app ? app.hidden : null, active: (document.querySelector('.screen.is-active') || {}).id || '', navVisible: [...document.querySelectorAll('#nav [data-nav]')].filter(b => getComputedStyle(b).display !== 'none' && b.getBoundingClientRect().width > 0).length } };
})())
'@
            # QA determinism: mask a physical controller attached to the host — the gate is
            # defined for "no live gamepad data" and the dev-link override does exactly that.
            try { Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/link' -Body @{ display = @{ connected = $false; has_state = $false; full_mode = $false; transport = 'usb'; controller_kind = '' }; live = @{ has_state = $false; full = $false; pressed = @() } } | Out-Null } catch {}
            Start-Sleep -Milliseconds 300
            try {
                $onb = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 4300 -NoSkipOnboarding -Expression $onbExpr).Value | ConvertFrom-Json
                $onbOk = ($onb.before.onbHidden -eq $false) -and ($onb.before.appHidden -eq $true) -and ($onb.before.bodyOnb -eq $true) -and (-not [string]::IsNullOrWhiteSpace([string]$onb.before.skipText)) -and ([int]$onb.before.skipW -gt 20) -and ($onb.before.legacy.skip -eq $false) -and ($onb.before.legacy.kicker -eq $false) -and ($onb.before.legacy.lead -eq $false) -and ($onb.before.legacy.values -eq $false) -and ($onb.before.legacy.primaryHidden -eq $true) -and ($onb.before.legacy.wordmark -eq 'Just4Sense') -and ($onb.before.legacy.wordmarkSize -ge 24) -and ($null -ne $onb.before.stage) -and ([int]$onb.before.stage[0] -gt 300) -and ([int]$onb.before.stage[1] -gt 200) -and ($onb.after.onbHidden -eq $true) -and ($onb.after.appHidden -eq $false) -and ($onb.after.active -eq 'screen-gamepad') -and ([int]$onb.after.navVisible -ge 8)
                Assert-Qa -Name 'edge_cdp_rc98_onboarding_gate_and_skip' -Condition $onbOk -Detail ("before onb=" + $onb.before.onbHidden + " app=" + $onb.before.appHidden + " action='" + $onb.before.skipText + "'/" + $onb.before.skipW + " legacySkip=" + $onb.before.legacy.skip + "/kicker=" + $onb.before.legacy.kicker + "/lead=" + $onb.before.legacy.lead + "/values=" + $onb.before.legacy.values + "/primaryHidden=" + $onb.before.legacy.primaryHidden + "/wordmark=" + $onb.before.legacy.wordmark + "@" + [Math]::Round($onb.before.legacy.wordmarkSize) + " stage=" + (@($onb.before.stage) -join 'x') + " after onb=" + $onb.after.onbHidden + " app=" + $onb.after.appHidden + " active=" + $onb.after.active + " nav=" + $onb.after.navVisible) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'edge_cdp_rc98_onboarding_gate_and_skip' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }
            try { [void](Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/link' -Body @{ clear = $true }) } catch {}
            # 0.2.11: Step 1 scene — restored motion + separate Dark/Light palettes
            # + lock-stable RU/EN. Dedicated headless Edge CDP session: theme clicks,
            # dev link (DualSense/Xbox), timings, layer states and click-returns.
            $obSess = $null
            $obEdgeProc = $null
            $obProfile = $null
            try {
                $obBase = (Invoke-QaApi -App $app -Path '/api/bootstrap').config
                $obSavedLang = [string]$obBase.app.ui_lang
                $obSavedTheme = [string]$obBase.app.ui_theme
                $obSavedStage = [string]$obBase.app.onboarding
                $obCfg = $obBase
                $obCfg.app.onboarding = 'not_started'
                $obCfg.app.ui_lang = 'ru'
                $obCfg.app.ui_theme = 'dark'
                [void](Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $obCfg)
                Start-Sleep -Milliseconds 450
                Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/link' -Body @{ display = @{ connected = $false; has_state = $false; full_mode = $false; transport = 'usb'; controller_kind = '' }; live = @{ has_state = $false; full = $false; pressed = @() } } | Out-Null

                $obPort = Get-FreeTcpPort
                $obProfile = Join-Path $env:TEMP ("dsm-edge-onscene-" + [Guid]::NewGuid().ToString('N').Substring(0, 8))
                $obEdgeArgs = @('--headless=new', '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--disable-extensions', "--remote-debugging-port=$obPort", "--user-data-dir=$obProfile", '--window-size=1440,900', 'about:blank')
                $obEdgeProc = Start-Process -FilePath $edge -ArgumentList $obEdgeArgs -PassThru -WindowStyle Hidden
                $obTargets = $null
                for ($i = 0; $i -lt 80; $i++) {
                    Start-Sleep -Milliseconds 200
                    try { $obTargets = Invoke-RestMethod -Uri ("http://127.0.0.1:{0}/json" -f $obPort) -TimeoutSec 2; if (@($obTargets | Where-Object { $_.type -eq 'page' }).Count -gt 0) { break } } catch {}
                }
                $obPage = @($obTargets | Where-Object { $_.type -eq 'page' })[0]
                if (-not $obPage) { throw 'Edge CDP: нет page-цели' }
                $obWs = [System.Net.WebSockets.ClientWebSocket]::new()
                $obWs.ConnectAsync([Uri]$obPage.webSocketDebuggerUrl, [System.Threading.CancellationToken]::None).Wait()
                $obSess = @{ Ws = $obWs; NextId = 0 }
                [void](Send-CdpCommand $obSess 'Page.enable' @{})
                [void](Send-CdpCommand $obSess 'Runtime.enable' @{})
                [void](Send-CdpCommand $obSess 'Emulation.setDeviceMetricsOverride' @{ width = 1440; height = 900; deviceScaleFactor = 1; mobile = $false })
                [void](Send-CdpCommand $obSess 'Emulation.setFocusEmulationEnabled' @{ enabled = $true })

                function Invoke-ObJs([string]$Expr) {
                    $r = Send-CdpCommand $obSess 'Runtime.evaluate' @{ expression = $Expr; returnByValue = $true; awaitPromise = $true }
                    if ($r.PSObject.Properties.Name -contains 'exceptionDetails') { throw ("JS exception: " + ($r.exceptionDetails | ConvertTo-Json -Compress -Depth 4)) }
                    if ($r.PSObject.Properties.Name -contains 'result') { return $r.result.value }
                    return $null
                }
                function Test-ObJs([string]$Expr, [int]$TimeoutMs = 6000) {
                    $sw = [Diagnostics.Stopwatch]::StartNew()
                    while ($sw.ElapsedMilliseconds -lt $TimeoutMs) {
                        try { if (Invoke-ObJs $Expr) { return $true } } catch {}
                        Start-Sleep -Milliseconds 35
                    }
                    return $false
                }
                function Set-ObLink([bool]$On, [string]$Kind = 'dualsense', [string[]]$Pressed = @()) {
                    if ($On) {
                        Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/link' -Body @{ display = @{ connected = $true; has_state = $true; full_mode = $true; transport = 'usb'; controller_kind = $Kind }; live = @{ has_state = $true; full = $true; pressed = $Pressed } } | Out-Null
                    } else {
                        Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/link' -Body @{ display = @{ connected = $false; has_state = $false; full_mode = $false; transport = 'usb'; controller_kind = '' }; live = @{ has_state = $false; full = $false; pressed = @() } } | Out-Null
                    }
                }
                function Open-ObStep1 {
                    Set-ObLink $false
                    [void](Invoke-ObJs 'location.reload(); 1')
                    Start-Sleep -Milliseconds 4300
                }
                $obSceneExpr = @'
JSON.stringify((function(){
  const onb = document.getElementById('onboarding'), art = document.getElementById('ob-art-host');
  const rim = document.getElementById('ob-svg-rim'), dark = document.getElementById('ob-svg-dark');
  const specific = document.getElementById('ob-svg-specific'), cv = document.getElementById('ob-code-canvas');
  const au = document.getElementById('ob-aurora'), wrap = document.getElementById('ob-stage-wrap');
  const cs = getComputedStyle(onb), cvs = getComputedStyle(cv);
  const a = au.getBoundingClientRect();
  const svgR = rim.getBoundingClientRect();
  let expX = svgR.left + svgR.width / 2, expY = svgR.top + svgR.height / 2;
  try {
    const bb = document.getElementById('obRimLine').getBBox();
    if (bb && bb.width > 10) {
      expX = svgR.left + ((bb.x + bb.width / 2) / 560) * svgR.width;
      expY = svgR.top + ((bb.y + bb.height / 2) / 430) * svgR.height;
    }
  } catch (_) {}
  const d = cv.getContext('2d').getImageData(0, 0, cv.width, cv.height).data;
  let green = 0, blue = 0, ink = 0;
  for (let i = 0; i < d.length; i += 16) { if (d[i+3] > 24) { ink++; if (d[i+1] > d[i] + 12 && d[i+1] > d[i+2] + 12 && d[i+1] > 58) green++; if (d[i+2] > d[i+1] + 12 && d[i+2] > d[i] + 12 && d[i+2] > 58) blue++; } }
  const layerOp = sel => parseFloat(getComputedStyle(au.querySelector(sel)).opacity);
  const img = specific.querySelector('image');
  return {
    visible: !onb.hidden, appHidden: document.getElementById('app').hidden,
    phase: art.dataset.obPhase, onbPhase: onb.dataset.obPhase, model: wrap.dataset.model, rendered: specific.dataset.rendered || '',
    theme: document.documentElement.dataset.theme, lang: document.documentElement.lang,
    title: document.getElementById('ob-title').textContent, hint: document.getElementById('ob-hint').textContent,
    activeTheme: (document.querySelector('#ob-theme-seg .is-active') || { dataset: {} }).dataset.obTheme || '',
    notranslate: document.documentElement.getAttribute('translate') === 'no' && !!document.querySelector('meta[name="google"][content="notranslate"]'),
    bg: cs.backgroundImage, beforeOp: parseFloat(getComputedStyle(onb, '::before').opacity),
    titleColor: getComputedStyle(document.getElementById('ob-title')).color,
    secondaryColor: getComputedStyle(document.getElementById('ob-secondary')).color,
    primaryColor: getComputedStyle(document.getElementById('ob-primary')).color,
    hintHidden: document.getElementById('ob-hint').hidden,
    step: onb.dataset.obStep || '',
    wordmark: ((document.querySelector('#onboarding .ob-wordmark') || {}).textContent || '').trim(),
    wordmarkSize: parseFloat(getComputedStyle(document.querySelector('#onboarding .ob-wordmark')).fontSize) || 0,
    legacy: { skip: !!document.getElementById('ob-skip'), kicker: !!document.getElementById('ob-kicker'), lead: !!document.getElementById('ob-lead'), values: !!document.getElementById('ob-values'), primaryHidden: (document.getElementById('ob-primary') || {}).hidden === true, primaryVisible: !!(document.getElementById('ob-primary') && !document.getElementById('ob-primary').hidden && getComputedStyle(document.getElementById('ob-primary')).display !== 'none'), secondaryVisible: !!(document.getElementById('ob-secondary') && !document.getElementById('ob-secondary').hidden && getComputedStyle(document.getElementById('ob-secondary')).display !== 'none') },
    rimOp: parseFloat(getComputedStyle(rim).opacity), darkOp: parseFloat(getComputedStyle(dark).opacity),
    darkMask: getComputedStyle(dark).maskImage || getComputedStyle(dark).webkitMaskImage || 'none',
    rimLineAnim: getComputedStyle(document.getElementById('obRimLine')).animationName,
    specOp: parseFloat(getComputedStyle(specific).opacity), specFilter: getComputedStyle(specific).filter,
    imgHref: img ? (img.getAttribute('href') || '') : '', imgW: img ? Math.round(img.getBoundingClientRect().width) : 0,
    cvOp: parseFloat(cvs.opacity), green: green, blue: blue, ink: ink,
    auMask: getComputedStyle(au).maskImage || getComputedStyle(au).webkitMaskImage || '',
    auDx: Math.round((a.left + a.width / 2) - expX), auDy: Math.round((a.top + a.height / 2) - expY), auW: Math.round(a.width),
    bloomOp: layerOp('.ob-aura-bloom'), ringOp: layerOp('.ob-aura-ring'), raysOp: layerOp('.ob-aura-rays'), ringsOp: layerOp('.ob-aura-rings')
  };
})())
'@

                # --- A. Dark theme start segment (reference ob_03_gallery_ds_rainbow_rim) ---
                [void](Send-CdpCommand $obSess 'Page.navigate' @{ url = $app.Url })
                Start-Sleep -Milliseconds 4300
                $obDark = (Invoke-ObJs $obSceneExpr) | ConvertFrom-Json
                $obDarkOk = ($obDark.visible -eq $true) -and ($obDark.appHidden -eq $true) -and ($obDark.phase -eq 'dark') -and ($obDark.onbPhase -eq 'dark') -and ($obDark.theme -eq 'dark') -and ($obDark.lang -eq 'ru') -and ($obDark.title -eq 'Подключите геймпад') -and ($obDark.notranslate -eq $true) -and ($obDark.activeTheme -eq 'dark') -and ($obDark.rimOp -gt 0.95) -and ($obDark.darkOp -gt 0.95) -and ($obDark.darkMask -eq 'none') -and ([string]$obDark.rimLineAnim -match 'obPrismHueLoop') -and ($obDark.cvOp -gt 0.95) -and ([int]$obDark.green -gt 40) -and ([int]$obDark.green -gt [int]$obDark.blue) -and ([string]$obDark.auMask -match 'radial-gradient') -and ([string]$obDark.auMask -match '30%') -and ([math]::Abs([int]$obDark.auDx) -le 6) -and ([math]::Abs([int]$obDark.auDy) -le 6) -and ($obDark.ringOp -gt 0.6) -and ($obDark.bloomOp -gt 0.6) -and ($obDark.raysOp -lt 0.3) -and ([string]$obDark.bg -match 'rgb\(18, 63, 130\)') -and ([string]$obDark.titleColor -eq 'rgb(244, 249, 255)') -and ($obDark.step -eq '1') -and ($obDark.hintHidden -eq $false) -and ($obDark.legacy.skip -eq $false) -and ($obDark.legacy.kicker -eq $false) -and ($obDark.legacy.lead -eq $false) -and ($obDark.legacy.values -eq $false) -and ($obDark.legacy.primaryHidden -eq $true) -and ($obDark.legacy.primaryVisible -eq $false) -and ($obDark.legacy.secondaryVisible -eq $true) -and ($obDark.wordmark -eq 'Just4Sense') -and ($obDark.wordmarkSize -ge 26)
                Assert-Qa -Name 'edge_cdp_0211_onboarding_dark_start_reference_scene' -Condition $obDarkOk -Detail ("phase=" + $obDark.phase + "/" + $obDark.onbPhase + " theme=" + $obDark.theme + " rim=" + $obDark.rimOp + " dark=" + $obDark.darkOp + " mask=" + $obDark.darkMask + " rimAnim=" + $obDark.rimLineAnim + " rain=" + $obDark.green + "g/" + $obDark.blue + "b cvOp=" + $obDark.cvOp + " auMask=" + $obDark.auMask + " bloom=" + $obDark.bloomOp + " dx=" + $obDark.auDx + " dy=" + $obDark.auDy + " ring=" + $obDark.ringOp + " rays=" + $obDark.raysOp + " bg=" + $obDark.bg + " titleColor=" + $obDark.titleColor + " step=" + $obDark.step + " wordmark=" + $obDark.wordmark + "@" + [Math]::Round($obDark.wordmarkSize) + " legacy=" + $obDark.legacy.skip + "/" + $obDark.legacy.kicker + "/" + $obDark.legacy.lead + "/" + $obDark.legacy.values + " primaryHidden=" + $obDark.legacy.primaryHidden + " secondaryVisible=" + $obDark.legacy.secondaryVisible) -Severity 'severe' -Category 'ui'

                # --- B. Light theme really differs on Step 1 (scene + ink + rain + controls) ---
                [void](Invoke-ObJs 'document.querySelector("#ob-theme-seg [data-ob-theme=\"light\"]").click(); 1')
                Start-Sleep -Milliseconds 1100
                $obLight = (Invoke-ObJs $obSceneExpr) | ConvertFrom-Json
                $obCfgLight = (Invoke-QaApi -App $app -Path '/api/bootstrap').config
                $obLightOk = ($obLight.theme -eq 'light') -and ($obLight.activeTheme -eq 'light') -and ($obLight.phase -eq 'dark') -and ($obLight.rimOp -gt 0.95) -and ($obLight.darkOp -gt 0.95) -and ([string]$obLight.bg -match 'rgb\(255, 255, 255\)') -and ([string]$obLight.bg -ne [string]$obDark.bg) -and ([string]$obLight.titleColor -eq 'rgb(12, 26, 51)') -and ([string]$obLight.titleColor -ne [string]$obDark.titleColor) -and ([string]$obLight.secondaryColor -eq 'rgb(22, 48, 92)') -and ([string]$obLight.primaryColor -eq 'rgb(255, 255, 255)') -and ([string]$obLight.wordmark -eq 'Just4Sense') -and ($obLight.cvOp -gt 0.7) -and ([int]$obLight.blue -gt 20) -and ([int]$obLight.blue -gt [int]$obLight.green) -and ([string]$obCfgLight.app.ui_theme -eq 'light')
                Assert-Qa -Name 'edge_cdp_0211_onboarding_step1_light_theme_differs' -Condition $obLightOk -Detail ("theme=" + $obLight.theme + "/" + $obLight.activeTheme + " bgLight=" + [bool]($obLight.bg -match 'rgb\(255, 255, 255\)') + " title=" + $obLight.titleColor + " secondary=" + $obLight.secondaryColor + " primary=" + $obLight.primaryColor + " rim=" + $obLight.rimOp + " dark=" + $obLight.darkOp + " rain=" + $obLight.blue + "b/" + $obLight.green + "g cfgTheme=" + $obCfgLight.app.ui_theme) -Severity 'severe' -Category 'ui'
                [void](Invoke-ObJs 'document.querySelector("#ob-theme-seg [data-ob-theme=\"dark\"]").click(); 1')
                Start-Sleep -Milliseconds 900
                $obBackDark = (Invoke-ObJs $obSceneExpr) | ConvertFrom-Json

                # --- C. RU/EN lock on Step 1: no spontaneous language flip ---
                [void](Invoke-ObJs @'
(function () {
  window.__obLang = { set: [], html: 0, titles: [] };
  try {
    const eng = window.DSM_I18N;
    if (eng && !eng.__traced) {
      const orig = eng.setLang;
      eng.setLang = function (next) { window.__obLang.set.push(String(next)); return orig.apply(this, arguments); };
      eng.__traced = true;
    }
  } catch (_) {}
  try {
    new MutationObserver(function () { window.__obLang.html++; }).observe(document.documentElement, { attributes: true, attributeFilter: ['lang'] });
  } catch (_) {}
  window.__obLangTimer = setInterval(function () {
    const t = (document.getElementById('ob-title') || {}).textContent || '';
    const l = window.__obLang.titles;
    if (!l.length || l[l.length - 1] !== t) l.push(t);
  }, 80);
  return 1;
})()
'@)
                Start-Sleep -Milliseconds 4600
                [void](Invoke-ObJs 'document.querySelector("#ob-theme-seg [data-ob-theme=\"light\"]").click(); 1')
                Start-Sleep -Milliseconds 350
                [void](Invoke-ObJs 'document.querySelector("#ob-theme-seg [data-ob-theme=\"dark\"]").click(); 1')
                Start-Sleep -Milliseconds 1500
                $obRuTrace = (Invoke-ObJs 'JSON.stringify({ trace: window.__obLang, lang: document.documentElement.lang, hint: document.getElementById("ob-hint").textContent, activeLang: (document.querySelector("#hdr-lang-seg .is-active") || { dataset: {} }).dataset.lang })') | ConvertFrom-Json
                $obRuOk = ([string]$obRuTrace.lang -eq 'ru') -and ([string]$obRuTrace.activeLang -eq 'ru') -and (@($obRuTrace.trace.set).Count -eq 0) -and ([int]$obRuTrace.trace.html -eq 0) -and (@($obRuTrace.trace.titles) -join '|') -eq 'Подключите геймпад' -and ([string]$obRuTrace.hint -match 'Пока не видим геймпад')
                Assert-Qa -Name 'edge_cdp_0211_onboarding_step1_ru_stable_no_flip' -Condition $obRuOk -Detail ("lang=" + $obRuTrace.lang + "/" + $obRuTrace.activeLang + " setLang=" + (@($obRuTrace.trace.set) -join ',') + " htmlMutations=" + $obRuTrace.trace.html + " titles=" + (@($obRuTrace.trace.titles) -join ' / ') + " hintWarn=" + [bool]($obRuTrace.hint -match 'Пока не видим геймпад')) -Severity 'severe' -Category 'ui'

                # Rapid A->B->A toggles (RU->EN->RU, Dark->Light->Dark) must persist the
                # LAST choice: the save loop once skipped the follow-up PUT while the first
                # request was in flight and left the intermediate value on disk.
                [void](Invoke-ObJs 'window.__obLang = { set: [], html: 0, titles: [] }; 1')
                [void](Invoke-ObJs 'document.querySelector("#hdr-lang-seg [data-lang=\"en\"]").click(); 1')
                Start-Sleep -Milliseconds 350
                [void](Invoke-ObJs 'document.querySelector("#hdr-lang-seg [data-lang=\"ru\"]").click(); 1')
                [void](Invoke-ObJs 'document.querySelector("#ob-theme-seg [data-ob-theme=\"light\"]").click(); 1')
                Start-Sleep -Milliseconds 350
                [void](Invoke-ObJs 'document.querySelector("#ob-theme-seg [data-ob-theme=\"dark\"]").click(); 1')
                Start-Sleep -Milliseconds 1700
                $obAbaCfg = (Invoke-QaApi -App $app -Path '/api/bootstrap').config
                $obAba = (Invoke-ObJs $obSceneExpr) | ConvertFrom-Json
                $obAbaOk = ([string]$obAbaCfg.app.ui_lang -eq 'ru') -and ([string]$obAbaCfg.app.ui_theme -eq 'dark') -and ([string]$obAba.theme -eq 'dark') -and ([string]$obAba.lang -eq 'ru') -and ([string]$obAba.title -eq 'Подключите геймпад') -and ([string]$obAba.bg -match 'rgb\(18, 63, 130\)')
                Assert-Qa -Name 'edge_cdp_0211_rapid_aba_toggle_persists_last_choice' -Condition $obAbaOk -Detail ("cfg=" + $obAbaCfg.app.ui_lang + "/" + $obAbaCfg.app.ui_theme + " ui=" + $obAba.lang + "/" + $obAba.theme + " title=" + $obAba.title + " bgDark=" + [bool]($obAba.bg -match 'rgb\(18, 63, 130\)')) -Severity 'severe' -Category 'ui'
                # Explicit RU -> EN switch on Step 1: exactly one engine switch, no extra <html lang> writes.
                [void](Invoke-ObJs 'window.__obLang = { set: [], html: 0, titles: [] }; 1')
                [void](Invoke-ObJs 'document.querySelector("#hdr-lang-seg [data-lang=\"en\"]").click(); 1')
                Start-Sleep -Milliseconds 1300
                $obEnTrace = (Invoke-ObJs 'JSON.stringify({ trace: window.__obLang, lang: document.documentElement.lang, hint: document.getElementById("ob-hint").textContent, activeLang: (document.querySelector("#hdr-lang-seg .is-active") || { dataset: {} }).dataset.lang })') | ConvertFrom-Json
                Start-Sleep -Milliseconds 4200
                [void](Invoke-ObJs 'document.querySelector("#ob-theme-seg [data-ob-theme=\"light\"]").click(); 1')
                Start-Sleep -Milliseconds 350
                [void](Invoke-ObJs 'document.querySelector("#ob-theme-seg [data-ob-theme=\"dark\"]").click(); 1')
                Start-Sleep -Milliseconds 1400
                $obEnTrace2 = (Invoke-ObJs @'
JSON.stringify((function () {
  const ob = document.getElementById('onboarding');
  const text = ob.textContent + ' ' + [...ob.querySelectorAll('[aria-label],[title]')].map(e => (e.getAttribute('aria-label') || '') + ' ' + (e.getAttribute('title') || '')).join(' ');
  const cyr = text.match(/[\u0400-\u04FF]+/g) || [];
  return { trace: window.__obLang, lang: document.documentElement.lang, title: document.getElementById('ob-title').textContent, hint: document.getElementById('ob-hint').textContent, cyr: [...new Set(cyr)].slice(0, 8), activeLang: (document.querySelector('#hdr-lang-seg .is-active') || { dataset: {} }).dataset.lang };
})())
'@) | ConvertFrom-Json
                $obEnOk = ([string]$obEnTrace.lang -eq 'en') -and ([string]$obEnTrace.activeLang -eq 'en') -and (@($obEnTrace.trace.set) -join ',') -eq 'en' -and ([int]$obEnTrace.trace.html -eq 1) -and ([string]$obEnTrace.hint -match 'No gamepad detected yet') -and ([string]$obEnTrace2.lang -eq 'en') -and ([string]$obEnTrace2.activeLang -eq 'en') -and (@($obEnTrace2.trace.set) -join ',') -eq 'en' -and ([int]$obEnTrace2.trace.html -eq 1) -and ([string]$obEnTrace2.title -eq 'Connect a gamepad') -and ([string]$obEnTrace2.hint -match 'No gamepad detected yet') -and (@($obEnTrace2.cyr).Count -eq 0) -and (@($obEnTrace2.trace.titles | Where-Object { $_ -eq 'Connect a gamepad' }).Count -ge 1)
                Assert-Qa -Name 'edge_cdp_0211_onboarding_step1_en_stable_and_no_cyrillic' -Condition $obEnOk -Detail ("lang=" + $obEnTrace2.lang + "/" + $obEnTrace2.activeLang + " setLang=" + (@($obEnTrace2.trace.set) -join ',') + " htmlMutations=" + $obEnTrace2.trace.html + " title=" + $obEnTrace2.title + " hintEn=" + [bool]($obEnTrace2.hint -match 'No gamepad detected yet') + " cyr=" + (@($obEnTrace2.cyr) -join ',') + " titles=" + (@($obEnTrace2.trace.titles) -join ' / ')) -Severity 'severe' -Category 'ui'
                # EN must survive a reload on Step 1: app.ui_lang=en is applied at boot and no
                # Russian source string leaks before/without the translator.
                Open-ObStep1
                $obEnReload = (Invoke-ObJs @'
JSON.stringify((function () {
  const ob = document.getElementById('onboarding');
  const text = ob.textContent + ' ' + [...ob.querySelectorAll('[aria-label],[title]')].map(e => (e.getAttribute('aria-label') || '') + ' ' + (e.getAttribute('title') || '')).join(' ');
  const cyr = text.match(/[\u0400-\u04FF]+/g) || [];
  return { lang: document.documentElement.lang, title: document.getElementById('ob-title').textContent, hint: document.getElementById('ob-hint').textContent, live: document.getElementById('ob-live-status').textContent, cyr: [...new Set(cyr)].slice(0, 8), activeLang: (document.querySelector('#hdr-lang-seg .is-active') || { dataset: {} }).dataset.lang };
})())
'@) | ConvertFrom-Json
                $obEnReloadOk = ([string]$obEnReload.lang -eq 'en') -and ([string]$obEnReload.activeLang -eq 'en') -and ([string]$obEnReload.title -eq 'Connect a gamepad') -and ([string]$obEnReload.hint -match 'Plug the cable|No gamepad detected') -and ([string]$obEnReload.live -match 'Step 1 of 2\. Connect a gamepad\.') -and (@($obEnReload.cyr).Count -eq 0)
                Assert-Qa -Name 'edge_cdp_0211_onboarding_step1_en_survives_reload' -Condition $obEnReloadOk -Detail ("lang=" + $obEnReload.lang + "/" + $obEnReload.activeLang + " title=" + $obEnReload.title + " hintEn=" + [bool]($obEnReload.hint -match 'Plug the cable|No gamepad detected') + " live=" + $obEnReload.live + " cyr=" + (@($obEnReload.cyr) -join ',')) -Severity 'severe' -Category 'ui'
                [void](Invoke-ObJs 'clearInterval(window.__obLangTimer); 1')

                # --- D. DualSense reveal: rainbow flare -> keynote light (photo emerges from the dark silhouette) -> Step 2 ---
                [void](Invoke-ObJs 'document.querySelector("#hdr-lang-seg [data-lang=\"ru\"]").click(); 1')
                Start-Sleep -Milliseconds 700
                Open-ObStep1
                [void](Invoke-ObJs @'
(function () {
  if (window.__obTlTimer) clearInterval(window.__obTlTimer);
  const tl = window.__obTl = { events: [], sawHud: false, flip: '', sawFlip: false };
  const push = ph => { const last = tl.events.length ? tl.events[tl.events.length - 1] : null; if (!last || last.ph !== ph) tl.events.push({ ph: ph, t: Math.round(performance.now()) }); };
  window.__obTlTimer = setInterval(function () {
    const art = document.getElementById('ob-art-host');
    const hud = document.getElementById('hud-layer');
    const onb = document.getElementById('onboarding');
    if (hud && /is-booting|is-idle|is-done/.test(hud.className)) tl.sawHud = true;
    if (onb && onb.classList.contains('is-flip-20f') && !tl.sawFlip) {
      tl.sawFlip = true;
      const cs = getComputedStyle(onb);
      tl.flip = cs.animationDuration + '|' + cs.animationName;
    }
    if (art) push(art.dataset.obPhase);
  }, 10);
  return 1;
})()
'@)
                Set-ObLink $true 'dualsense'
                $obSawRainbow = Test-ObJs 'document.getElementById("ob-art-host").dataset.obPhase === "rainbow"' 3000
                # Force style recalcs by polling the live layer opacities (headless has no steady frame pump).
                [void](Test-ObJs 'document.getElementById("ob-art-host").dataset.obPhase === "rainbow" && parseFloat(getComputedStyle(document.querySelector(".ob-aura-rays")).opacity) > 0.35 && parseFloat(getComputedStyle(document.getElementById("ob-svg-rim")).opacity) > 0.95' 3000)
                $obRainbow = (Invoke-ObJs $obSceneExpr) | ConvertFrom-Json
                $obSawLight = Test-ObJs 'document.getElementById("ob-art-host").dataset.obPhase === "light" && parseFloat(getComputedStyle(document.getElementById("ob-svg-specific")).opacity) > 0.15 && parseFloat(getComputedStyle(document.getElementById("ob-svg-specific")).opacity) < 0.92 && parseFloat(getComputedStyle(document.getElementById("ob-svg-dark")).opacity) < 0.95' 3000
                $obLightPhase = (Invoke-ObJs $obSceneExpr) | ConvertFrom-Json
                $obSawStep2 = Test-ObJs 'document.getElementById("onboarding").dataset.obStep === "2"' 5000
                Start-Sleep -Milliseconds 900
                $obDsEnd = (Invoke-ObJs $obSceneExpr) | ConvertFrom-Json
                $obDsTl = (Invoke-ObJs 'JSON.stringify(window.__obTl)') | ConvertFrom-Json
                $obEvR = @($obDsTl.events | Where-Object { $_.ph -eq 'rainbow' })[0]
                $obEvL = @($obDsTl.events | Where-Object { $_.ph -eq 'light' -and $obEvR -and $_.t -gt $obEvR.t })[0]
                $obEvM = @($obDsTl.events | Where-Object { $_.ph -eq 'model' -and $obEvR -and $_.t -gt $obEvR.t })[0]
                $obMsRl = if ($obEvR -and $obEvL) { [int]$obEvL.t - [int]$obEvR.t } else { -1 }
                $obMsRm = if ($obEvR -and $obEvM) { [int]$obEvM.t - [int]$obEvR.t } else { -1 }
                $obRainbowOk = $obSawRainbow -and ($obRainbow.phase -eq 'rainbow') -and ($obRainbow.hintHidden -eq $true) -and ($obRainbow.rimOp -gt 0.95) -and ($obRainbow.darkOp -gt 0.9) -and ([string]$obRainbow.rimLineAnim -match 'obRimTrace') -and ($obRainbow.ringOp -gt 0.6) -and ($obRainbow.raysOp -gt 0.35) -and ([string]$obRainbow.bg -match 'rgb\(29, 86, 174\)') -and ($obRainbow.cvOp -lt 0.92)
                Assert-Qa -Name 'edge_cdp_0211_onboarding_step1_rainbow_flare' -Condition $obRainbowOk -Detail ("phase=" + $obRainbow.phase + " hintHidden=" + $obRainbow.hintHidden + " rim=" + $obRainbow.rimOp + " dark=" + $obRainbow.darkOp + " rimAnim=" + $obRainbow.rimLineAnim + " ring=" + $obRainbow.ringOp + " rays=" + $obRainbow.raysOp + " bloom=" + $obRainbow.bloomOp + " cvOp=" + $obRainbow.cvOp + " bg=" + $obRainbow.bg) -Severity 'severe' -Category 'ui'
                $obLightPhaseOk = $obSawLight -and ($obLightPhase.phase -eq 'light') -and ($obLightPhase.beforeOp -gt 0.15) -and ([string]$obLightPhase.bg -match 'rgb\(168, 210, 255\)') -and ([string]$obLightPhase.rendered -eq 'dualsense') -and ([string]$obLightPhase.imgHref -eq '/dualsense-reference.png') -and ($obLightPhase.specOp -gt 0.15) -and ($obLightPhase.darkOp -lt 0.95) -and ($obLightPhase.raysOp -gt 0.65) -and ($obLightPhase.ringsOp -gt 0.5) -and ($obLightPhase.bloomOp -gt 0.9) -and ([string]$obLightPhase.specFilter -ne 'none')
                Assert-Qa -Name 'edge_cdp_0211_onboarding_keynote_light_emerges_from_silhouette' -Condition $obLightPhaseOk -Detail ("phase=" + $obLightPhase.phase + "/" + $obLightPhase.rendered + " src=" + $obLightPhase.imgHref + " photoOp=" + $obLightPhase.specOp + " photoFilter=" + $obLightPhase.specFilter + " darkOp=" + $obLightPhase.darkOp + " beforeOp=" + $obLightPhase.beforeOp + " rays=" + $obLightPhase.raysOp + " rings=" + $obLightPhase.ringsOp + " bloom=" + $obLightPhase.bloomOp + " bgLight=" + [bool]($obLightPhase.bg -match 'rgb\(168, 210, 255\)')) -Severity 'severe' -Category 'ui'
                $obDsEndOk = $obSawStep2 -and ($obDsEnd.phase -eq 'model') -and ($obDsEnd.onbPhase -eq 'model') -and ($obDsEnd.model -eq 'dualsense') -and ($obDsEnd.specOp -gt 0.98) -and ($obDsEnd.darkOp -lt 0.03) -and ($obDsEnd.rimOp -lt 0.03) -and ($obDsEnd.raysOp -gt 0.8) -and ($obDsEnd.beforeOp -gt 0.98) -and ($obDsEnd.ringsOp -gt 0.75) -and ([math]::Abs([int]$obDsEnd.auDx) -le 6) -and ([math]::Abs([int]$obDsEnd.auDy) -le 6) -and ([string]$obDsEnd.imgHref -eq '/dualsense-reference.png') -and ($obDsTl.sawHud -eq $true) -and ([int]$obMsRl -ge 850) -and ([int]$obMsRl -le 1350) -and ([int]$obMsRm -ge 2350) -and ([int]$obMsRm -le 3050) -and ([string]$obDsTl.flip -eq '0.333s|obFlip20Frame')
                Assert-Qa -Name 'edge_cdp_0211_onboarding_ds_reveal_timeline_and_step2_bloom_behind_pad' -Condition $obDsEndOk -Detail ("phase=" + $obDsEnd.phase + "/" + $obDsEnd.onbPhase + " model=" + $obDsEnd.model + " photoOp=" + $obDsEnd.specOp + " darkOp=" + $obDsEnd.darkOp + " rim=" + $obDsEnd.rimOp + " rays=" + $obDsEnd.raysOp + " dx=" + $obDsEnd.auDx + " dy=" + $obDsEnd.auDy + " lightAt=" + $obMsRl + "ms modelAt=" + $obMsRm + "ms flip=" + $obDsTl.flip + " hud=" + $obDsTl.sawHud + " events=" + ((@($obDsTl.events) | ForEach-Object { $_.ph + '@' + $_.t }) -join ',')) -Severity 'severe' -Category 'ui'

                # Link lost -> reverse flip back to Step 1; aurora must stay centred on the silhouette.
                Set-ObLink $false
                $obBackStep1 = Test-ObJs '!document.getElementById("onboarding").hidden && document.getElementById("ob-art-host").dataset.obPhase === "dark" && document.getElementById("onboarding").dataset.obStep === "1"' 5000
                Start-Sleep -Milliseconds 900
                $obAfterLost = (Invoke-ObJs $obSceneExpr) | ConvertFrom-Json
                $obAfterLostOk = $obBackStep1 -and ($obAfterLost.phase -eq 'dark') -and ($obAfterLost.rimOp -gt 0.95) -and ($obAfterLost.darkOp -gt 0.95) -and ($obAfterLost.specOp -lt 0.05) -and ([math]::Abs([int]$obAfterLost.auDx) -le 6) -and ([math]::Abs([int]$obAfterLost.auDy) -le 6) -and ([math]::Abs([int]$obAfterLost.auW - [int]$obDark.auW) -le 4)
                Assert-Qa -Name 'edge_cdp_0211_onboarding_link_lost_returns_to_centred_dark_step1' -Condition $obAfterLostOk -Detail ("phase=" + $obAfterLost.phase + " rim=" + $obAfterLost.rimOp + " dark=" + $obAfterLost.darkOp + " photoOp=" + $obAfterLost.specOp + " dx=" + $obAfterLost.auDx + " dy=" + $obAfterLost.auDy + " auW=" + $obAfterLost.auW + "/" + $obDark.auW) -Severity 'severe' -Category 'ui'

                # --- D2. Reveal waits for the confirmed controller kind (controller_kind) ---
                Open-ObStep1
                Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/link' -Body @{ display = @{ connected = $true; has_state = $true; full_mode = $true; transport = 'usb'; controller_kind = '' }; live = @{ has_state = $true; full = $true; pressed = @() } } | Out-Null
                Start-Sleep -Milliseconds 320
                $obKindWait = (Invoke-ObJs $obSceneExpr) | ConvertFrom-Json
                Set-ObLink $true 'dualsense'
                $obKindStart = Test-ObJs 'document.getElementById("ob-art-host").dataset.obPhase === "rainbow" && document.getElementById("ob-stage-wrap").dataset.model === "dualsense"' 1300
                $obKindMid = (Invoke-ObJs $obSceneExpr) | ConvertFrom-Json
                Set-ObLink $false
                $obKindBack = Test-ObJs 'document.getElementById("ob-art-host").dataset.obPhase === "dark" && document.getElementById("onboarding").dataset.obStep === "1"' 5000
                Start-Sleep -Milliseconds 700
                $obKindOk = ($obKindWait.phase -eq 'dark') -and ($obKindWait.step -eq '1') -and ($obKindWait.hintHidden -eq $false) -and $obKindStart -and ($obKindMid.phase -eq 'rainbow') -and ($obKindMid.model -eq 'dualsense') -and ($obKindMid.rendered -eq 'dualsense') -and ($obKindMid.hintHidden -eq $true) -and $obKindBack
                Assert-Qa -Name 'edge_cdp_0211_onboarding_reveal_waits_for_confirmed_kind' -Condition $obKindOk -Detail ("wait=" + $obKindWait.phase + "/step" + $obKindWait.step + "/hintHidden=" + $obKindWait.hintHidden + " start=" + $obKindStart + " mid=" + $obKindMid.phase + "/" + $obKindMid.model + "/rendered=" + $obKindMid.rendered + "/hintHidden=" + $obKindMid.hintHidden + " back=" + $obKindBack) -Severity 'severe' -Category 'ui'
                # --- E. Xbox reveal uses the real Xbox photo + light theme stays light through the reveal ---
                Open-ObStep1
                [void](Invoke-ObJs 'document.querySelector("#ob-theme-seg [data-ob-theme=\"light\"]").click(); 1')
                Start-Sleep -Milliseconds 800
                Set-ObLink $true 'xbox_wireless'
                $obSawLightX = Test-ObJs 'document.getElementById("ob-art-host").dataset.obPhase === "light" && parseFloat(getComputedStyle(document.getElementById("ob-svg-specific")).opacity) > 0.15 && parseFloat(getComputedStyle(document.getElementById("ob-svg-specific")).opacity) < 0.92 && parseFloat(getComputedStyle(document.getElementById("ob-svg-dark")).opacity) < 0.95' 3000
                $obXbLight = (Invoke-ObJs $obSceneExpr) | ConvertFrom-Json
                $obSawStep2X = Test-ObJs 'document.getElementById("onboarding").dataset.obStep === "2"' 5000
                Start-Sleep -Milliseconds 900
                $obXbEnd = (Invoke-ObJs $obSceneExpr) | ConvertFrom-Json
                $obXbOk = $obSawLightX -and $obSawStep2X -and ($obXbLight.rendered -eq 'xbox') -and ([string]$obXbLight.imgHref -eq '/xbox-reference.png') -and ($obXbLight.specOp -gt 0.15) -and ($obXbLight.raysOp -gt 0.6) -and ($obXbEnd.theme -eq 'light') -and ($obXbEnd.phase -eq 'model') -and ($obXbEnd.model -eq 'xbox') -and ($obXbEnd.specOp -gt 0.98) -and ($obXbEnd.darkOp -lt 0.03) -and ($obXbEnd.rimOp -lt 0.03) -and ($obXbEnd.beforeOp -gt 0.98) -and ([string]$obXbEnd.bg -match 'rgb\(255, 255, 255\)') -and ([string]$obXbEnd.titleColor -eq 'rgb(12, 26, 51)') -and ([math]::Abs([int]$obXbEnd.auDx) -le 6) -and ([math]::Abs([int]$obXbEnd.auDy) -le 6) -and ([string]$obXbEnd.imgHref -eq '/xbox-reference.png')
                Assert-Qa -Name 'edge_cdp_0211_onboarding_xbox_reveal_in_light_theme' -Condition $obXbOk -Detail ("light=" + $obXbLight.phase + "/" + $obXbLight.rendered + " src=" + $obXbLight.imgHref + " photoOp=" + $obXbLight.specOp + " end=" + $obXbEnd.phase + "/" + $obXbEnd.model + "/" + $obXbEnd.theme + " endPhoto=" + $obXbEnd.specOp + " dark=" + $obXbEnd.darkOp + " rim=" + $obXbEnd.rimOp + " rays=" + $obXbEnd.raysOp + " bgLight=" + [bool]($obXbEnd.bg -match 'rgb\(255, 255, 255\)') + " titleColor=" + $obXbEnd.titleColor + " dx=" + $obXbEnd.auDx + " dy=" + $obXbEnd.auDy) -Severity 'severe' -Category 'ui'

                # --- F. Step 2 EN audit incl. a live response (echo + chips + hint) ---
                [void](Invoke-ObJs 'document.querySelector("#hdr-lang-seg [data-lang=\"en\"]").click(); 1')
                Start-Sleep -Milliseconds 900
                $obStep2En = (Invoke-ObJs @'
JSON.stringify((function () {
  const ob = document.getElementById('onboarding');
  const text = ob.textContent + ' ' + [...ob.querySelectorAll('[aria-label],[title]')].map(e => (e.getAttribute('aria-label') || '') + ' ' + (e.getAttribute('title') || '')).join(' ');
  const cyr = text.match(/[\u0400-\u04FF]+/g) || [];
  return { lang: document.documentElement.lang, title: document.getElementById('ob-title').textContent, cyr: [...new Set(cyr)].slice(0, 8), primary: document.getElementById('ob-primary').textContent, status: document.getElementById('ob-status-text').textContent };
})())
'@) | ConvertFrom-Json
                Assert-Qa -Name 'edge_cdp_0211_onboarding_step2_english_zero_cyrillic' -Condition (($obStep2En.lang -eq 'en') -and (@($obStep2En.cyr).Count -eq 0) -and ([string]$obStep2En.primary -eq 'Open settings')) -Detail ("lang=" + $obStep2En.lang + " primary=" + $obStep2En.primary + " status=" + $obStep2En.status + " cyr=" + (@($obStep2En.cyr) -join ',')) -Severity 'severe' -Category 'ui'
                Set-ObLink $true 'xbox_wireless' @('cross')
                $obResponded = Test-ObJs 'document.getElementById("onboarding").dataset.obStep === "2" && document.getElementById("ob-echo-title").textContent.indexOf("Response received") === 0' 4000
                Start-Sleep -Milliseconds 500
                $obRespEn = (Invoke-ObJs @'
JSON.stringify((function () {
  const ob = document.getElementById('onboarding');
  const text = ob.textContent + ' ' + [...ob.querySelectorAll('[aria-label],[title]')].map(e => (e.getAttribute('aria-label') || '') + ' ' + (e.getAttribute('title') || '')).join(' ');
  const cyr = text.match(/[\u0400-\u04FF]+/g) || [];
  return { echoTitle: document.getElementById('ob-echo-title').textContent, echoText: document.getElementById('ob-echo-text').textContent, chips: [...ob.querySelectorAll('.ob-chip')].map(c => c.textContent), primaryDisabled: document.getElementById('ob-primary').disabled, cyr: [...new Set(cyr)].slice(0, 8), lang: document.documentElement.lang };
})())
'@) | ConvertFrom-Json
                $obRespOk = $obResponded -and ($obRespEn.primaryDisabled -eq $false) -and ([string]$obRespEn.echoTitle -match '^Response received') -and ([string]$obRespEn.echoText -match '^Received: ') -and (@($obRespEn.chips).Count -ge 1) -and (@($obRespEn.cyr).Count -eq 0)
                Assert-Qa -Name 'edge_cdp_0211_onboarding_step2_english_response_echo' -Condition $obRespOk -Detail ("title=" + $obRespEn.echoTitle + " text=" + $obRespEn.echoText + " chips=" + (@($obRespEn.chips) -join ',') + " primaryDisabled=" + $obRespEn.primaryDisabled + " cyr=" + (@($obRespEn.cyr) -join ',')) -Severity 'severe' -Category 'ui'
                # Mobile 390: the Step 1 scene (rain + annular aurora + silhouette) never
                # overflows horizontally and keeps the dark start state.
                Set-ObLink $false
                [void](Send-CdpCommand $obSess 'Emulation.setDeviceMetricsOverride' @{ width = 390; height = 844; deviceScaleFactor = 1; mobile = $true })
                [void](Invoke-ObJs 'location.reload(); 1')
                Start-Sleep -Milliseconds 4300
                $obMob = (Invoke-ObJs @'
JSON.stringify((function () {
  const onb = document.getElementById('onboarding'), art = document.getElementById('ob-art-host'), au = document.getElementById('ob-aurora');
  const a = au.getBoundingClientRect();
  return { sw: Math.max(document.documentElement.scrollWidth, document.body.scrollWidth), iw: window.innerWidth, artW: Math.round(art.getBoundingClientRect().width), phase: art.dataset.obPhase, rimOp: parseFloat(getComputedStyle(document.getElementById('ob-svg-rim')).opacity), auW: Math.round(a.width), visible: !onb.hidden };
})())
'@) | ConvertFrom-Json
                $obMobOk = ($obMob.visible -eq $true) -and ($obMob.phase -eq 'dark') -and ($obMob.rimOp -gt 0.95) -and ([int]$obMob.sw -le ([int]$obMob.iw + 1)) -and ([int]$obMob.artW -le 366) -and ([int]$obMob.auW -ge 480)
                Assert-Qa -Name 'edge_cdp_0211_onboarding_step1_mobile_390_no_overflow' -Condition $obMobOk -Detail ("scrollW=" + $obMob.sw + "/" + $obMob.iw + " artW=" + $obMob.artW + " auW=" + $obMob.auW + " phase=" + $obMob.phase + " rim=" + $obMob.rimOp) -Severity 'severe' -Category 'ui'
            } catch {
                Assert-Qa -Name 'edge_cdp_0211_onboarding_scene_suite_runtime' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui'
            } finally {
                try { [void](Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/link' -Body @{ clear = $true }) } catch {}
                if ($obSess) { try { $obSess.Ws.Dispose() } catch {} }
                if ($obEdgeProc -and -not $obEdgeProc.HasExited) { try { $obEdgeProc.Kill() } catch {} }
                Start-Sleep -Milliseconds 250
                if ($obProfile -and (Test-Path -LiteralPath $obProfile)) { Remove-QaTemp $obProfile }
                if ($obSavedLang -or $obSavedTheme -or $obSavedStage) {
                    try {
                        $obRestore = (Invoke-QaApi -App $app -Path '/api/bootstrap').config
                        if ($obSavedLang) { $obRestore.app.ui_lang = $obSavedLang }
                        if ($obSavedTheme) { $obRestore.app.ui_theme = $obSavedTheme }
                        if ($obSavedStage) { $obRestore.app.onboarding = $obSavedStage }
                        [void](Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $obRestore)
                        Start-Sleep -Milliseconds 350
                    } catch {}
                }
            }
            # 0.2.11: Gamepad screen — the recognized controller (DualSense / Xbox) is
            # shown as its real reference photo; zones stay clickable hotspots with
            # hover/selected/pressed glow; Neutral keeps the generic vector scheme.
            try {
                $padCfgB = Invoke-QaApi -App $app -Path '/api/bootstrap'
                $padCfg = $padCfgB.config
                $padCfg.app.onboarding = 'done'; $padCfg.app.ui_mode = 'advanced'; $padCfg.app.ui_lang = 'ru'; $padCfg.app.ui_theme = 'dark'; $padCfg.app.pad_auto_mode = $true
                [void](Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $padCfg)
                Start-Sleep -Milliseconds 450
                Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/link' -Body @{ display = @{ connected = $true; has_state = $true; full_mode = $true; transport = 'usb'; controller_kind = 'dualsense' }; live = @{ has_state = $true; full = $true; pressed = @() } } | Out-Null
                Start-Sleep -Milliseconds 350
                $padExpr = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const nav = document.querySelector('#nav [data-nav="gamepad"]'); if (nav) nav.click();
  await sleep(800);
  const clickShape = async v => { const b = document.querySelector('#pad-shape-seg [data-pad-shape="' + v + '"]'); if (b) b.click(); await sleep(600); };
  const visibleShape = () => [...document.querySelectorAll('#pad-art .pad-shape')].find(s => getComputedStyle(s).display !== 'none') || null;
  const snap = () => {
    const svg = visibleShape();
    const img = svg ? svg.querySelector('image.pad-photo') : null;
    const zones = svg ? [...svg.querySelectorAll('.pad-zone')] : [];
    const r = img ? img.getBoundingClientRect() : null;
    const tags = [...document.querySelectorAll('#pad-tags .pad-tag')].filter(t => getComputedStyle(t).display !== 'none');
    const outside = !!r && tags.length > 0 && tags.every(t => { const tr = t.getBoundingClientRect(); const cx = tr.left + tr.width / 2, cy = tr.top + tr.height / 2; return !(cx > r.left && cx < r.right && cy > r.top && cy < r.bottom); });
    return {
      wrapShape: document.getElementById('pad-wrap').dataset.shape, svgShape: svg ? svg.dataset.shape : '', photo: !!img,
      href: img ? (img.getAttribute('href') || '') : '', photoW: r ? Math.round(r.width) : 0, photoH: r ? Math.round(r.height) : 0,
      zones: zones.length, sources: zones.map(z => z.dataset.source).sort(), tags: tags.length, leaders: svg ? svg.querySelectorAll('.pad-leader').length : 0, outsidePhoto: outside,
      lightbar: svg ? svg.querySelectorAll('.pad-lightbar, .ds-lightbar, .xb-lightbar').length : 0
    };
  };
  const out = {};
  await clickShape('dualsense'); out.dualsense = snap();
  await clickShape('xbox'); out.xbox = snap();
  await clickShape('neutral'); out.neutral = snap();
  await clickShape('dualsense');
  const wrapEl = document.getElementById('pad-wrap');
  if (wrapEl && wrapEl.scrollIntoView) { try { wrapEl.scrollIntoView({ block: 'center' }); } catch (_) {} await sleep(350); }
  const svg = visibleShape();
  const zc = svg ? svg.querySelector('.pad-zone[data-source="circle"] .zp-hit') : null;
  if (zc) {
    const rc = zc.getBoundingClientRect();
    const hit = document.elementFromPoint(rc.left + rc.width / 2, rc.top + rc.height / 2);
    const zone = hit && hit.closest ? hit.closest('.pad-zone') : null;
    if (zone) zone.dispatchEvent(new MouseEvent('click', { bubbles: true }));
    await sleep(500);
    out.clicked = { hitSource: zone ? zone.dataset.source : '', selected: (document.querySelector('#pad-wrap .pad-zone.is-selected[data-source]') || { dataset: {} }).dataset.source || '' };
  }
  res(JSON.stringify(out));
})
'@
                $padUi = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 4300 -Expression $padExpr).Value | ConvertFrom-Json
                $padDsSources = 'circle,create,cross,dpad_down,dpad_left,dpad_right,dpad_up,l1,l2,l3,mute,options,ps,r1,r2,r3,square,touch_click,triangle'
                $padXbSources = 'circle,create,cross,dpad_down,dpad_left,dpad_right,dpad_up,l1,l2,l3,options,ps,r1,r2,r3,square,triangle'
                $padOk = ($padUi.dualsense.wrapShape -eq 'dualsense') -and ($padUi.dualsense.svgShape -eq 'dualsense') -and ($padUi.dualsense.photo -eq $true) -and ($padUi.dualsense.href -eq '/dualsense-reference.png') -and ([int]$padUi.dualsense.photoW -gt 300) -and ([int]$padUi.dualsense.photoH -gt 200) -and ((@($padUi.dualsense.sources) -join ',') -eq $padDsSources) -and ([int]$padUi.dualsense.tags -eq 19) -and ($padUi.xbox.wrapShape -eq 'xbox') -and ($padUi.xbox.svgShape -eq 'xbox') -and ($padUi.xbox.photo -eq $true) -and ($padUi.xbox.href -eq '/xbox-reference.png') -and ([int]$padUi.xbox.photoW -gt 300) -and ((@($padUi.xbox.sources) -join ',') -eq $padXbSources) -and ([int]$padUi.xbox.tags -eq 17) -and ($padUi.neutral.wrapShape -eq 'neutral') -and ($padUi.neutral.svgShape -eq 'neutral') -and ($padUi.neutral.photo -eq $false) -and ($padUi.neutral.lightbar -gt 0) -and ($padUi.clicked.hitSource -eq 'circle') -and ($padUi.clicked.selected -eq 'circle')
                Assert-Qa -Name 'edge_cdp_0211_pad_photo_skins_dualsense_xbox_neutral' -Condition $padOk -Detail ("ds=" + $padUi.dualsense.wrapShape + "/" + $padUi.dualsense.href + " photo=" + $padUi.dualsense.photo + " " + $padUi.dualsense.photoW + "x" + $padUi.dualsense.photoH + " zones=" + $padUi.dualsense.zones + " tags=" + $padUi.dualsense.tags + " | xb=" + $padUi.xbox.wrapShape + "/" + $padUi.xbox.href + " zones=" + $padUi.xbox.zones + " tags=" + $padUi.xbox.tags + " | neutral=" + $padUi.neutral.svgShape + "/photo=" + $padUi.neutral.photo + "/lightbar=" + $padUi.neutral.lightbar + " | click=" + $padUi.clicked.hitSource + "->" + $padUi.clicked.selected) -Severity 'severe' -Category 'ui'

                $padCalloutsOk = ([int]$padUi.dualsense.leaders -eq 19) -and ([int]$padUi.xbox.leaders -eq 17) -and ($padUi.dualsense.outsidePhoto -eq $true) -and ($padUi.xbox.outsidePhoto -eq $true) -and ([int]$padUi.dualsense.tags -eq 19) -and ([int]$padUi.xbox.tags -eq 17)
                Assert-Qa -Name 'edge_cdp_0211_pad_photo_callouts_outside_with_leaders' -Condition $padCalloutsOk -Detail ("leaders=" + $padUi.dualsense.leaders + "/" + $padUi.xbox.leaders + " outside=" + $padUi.dualsense.outsidePhoto + "/" + $padUi.xbox.outsidePhoto + " tags=" + $padUi.dualsense.tags + "/" + $padUi.xbox.tags) -Severity 'severe' -Category 'ui'                # Live pressed state over the photo hotspot: cross pressed via dev link -> glow overlay visible.
                Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/link' -Body @{ display = @{ connected = $true; has_state = $true; full_mode = $true; transport = 'usb'; controller_kind = 'dualsense' }; live = @{ has_state = $true; full = $true; pressed = @('cross') } } | Out-Null
                $padPressPre = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const nav = document.querySelector('#nav [data-nav="gamepad"]'); if (nav) nav.click();
  await sleep(1500);
  const z = document.querySelector('#pad-wrap[data-shape="dualsense"] .pad-shape[data-shape="dualsense"] .pad-zone[data-source="cross"]');
  const p = z ? z.querySelector('.zp-press') : null;
  let op = 0;
  for (let i = 0; i < 25; i++) {
    await sleep(45);
    op = p ? parseFloat(getComputedStyle(p).opacity) : 0;
    if (op > 0.8) break;
  }
  window.__padPressed = JSON.stringify({
    shape: document.getElementById('pad-wrap').dataset.shape,
    hasZone: !!z, isPressed: z ? z.classList.contains('is-pressed') : false,
    pressedOp: op, hasPress: !!p, outline: z ? getComputedStyle(z.querySelector('.zone-outline')).stroke : ''
  });
  res(1);
})
'@
                $padPr = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 3800 -PreExpression $padPressPre -Expression 'window.__padPressed').Value | ConvertFrom-Json
                $padPrOk = ($padPr.shape -eq 'dualsense') -and ($padPr.hasZone -eq $true) -and ($padPr.isPressed -eq $true) -and ($padPr.hasPress -eq $true) -and ([double]$padPr.pressedOp -gt 0.8) -and ([string]$padPr.outline -match 'rgb\(52, 211, 153\)')
                Assert-Qa -Name 'edge_cdp_0211_pad_photo_pressed_glow' -Condition $padPrOk -Detail ("shape=" + $padPr.shape + " zone=" + $padPr.hasZone + " pressed=" + $padPr.isPressed + " op=" + $padPr.pressedOp + " hasPress=" + $padPr.hasPress + " outline=" + $padPr.outline) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'edge_cdp_0211_pad_photo_skins_dualsense_xbox_neutral' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }
            try { [void](Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/link' -Body @{ clear = $true }) } catch {}
            try {
                $padRest = (Invoke-QaApi -App $app -Path '/api/bootstrap').config
                $padRest.app.pad_auto_mode = $true
                [void](Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $padRest)
                Start-Sleep -Milliseconds 300
            } catch {}
            # 0.2.11 regression: clock controls in Settings -> Appearance share state with
            # the header chip (lean/colours/apply-all/reset), and restore auto/lean/defaults.
            $clkSysPre = 'new Promise(res => { const n=document.querySelector("#nav [data-nav=\"system\"]"); if(n) n.click(); setTimeout(() => { const t=document.querySelector("#sys-tab-look"); if(t) t.click(); setTimeout(res, 1000); }, 650); })'
            $clkSysExpr = @'
JSON.stringify((function(){
  const q = s => document.querySelector(s);
  const host = q('#screen-system'), controls = host ? host.querySelector('[data-clock-controls="sys"]') : null;
  const chip = q('#hdr-clock');
  const out = { active: (q('.screen.is-active') || {}).id || '', tab: q('#screen-system .sys-tab.is-active') ? q('#screen-system .sys-tab.is-active').dataset.sysTab : '', controls: !!controls, err: null };
  try {
    if (!controls || !chip) throw new Error('missing controls or chip');
    const sel = controls.querySelector('[data-clock-palette-select]');
    const straight = controls.querySelector('button[data-clock-lean="straight"]');
    const lean = controls.querySelector('button[data-clock-lean="lean"]');
    out.paletteBefore = sel ? sel.value : '';
    out.inputs = controls.querySelectorAll('[data-clock-color]').length;
    out.leanButtons = [...controls.querySelectorAll('button[data-clock-lean]')].map(b => b.dataset.clockLean);
    if (straight) straight.click();
    const chipColor0 = () => { const e = chip.querySelector('.ck-digit[data-ck-digit="0"] .ck-seg.is-on'); return e ? getComputedStyle(e, '::after').backgroundColor : ''; };
    out.straight = { chipLean: chip.dataset.clockLean, chipTransform: getComputedStyle(chip.querySelector('.ck-digit')).transform, pressed: straight ? straight.getAttribute('aria-pressed') : null };
    const d0 = controls.querySelector('[data-clock-color="d0"]');
    if (d0) { d0.value = '#00ff00'; d0.dispatchEvent(new Event('input', { bubbles: true })); d0.dispatchEvent(new Event('change', { bubbles: true })); }
    out.d0 = { chipVar: chip.style.getPropertyValue('--ck-u0'), color: chipColor0() };
    const all = controls.querySelector('[data-clock-color-all]');
    if (all) { all.value = '#ff8800'; all.dispatchEvent(new Event('input', { bubbles: true })); }
    const apply = controls.querySelector('[data-clock-apply-all]'); if (apply) apply.click();
    out.all = { chipVars: ['--ck-u0','--ck-u5','--ck-usep','--ck-uday','--ck-udate'].map(v => chip.style.getPropertyValue(v)), color: chipColor0(), values: [...controls.querySelectorAll('[data-clock-color]')].every(i => i.value.toLowerCase() === '#ff8800') };
    const reset = controls.querySelector('[data-clock-reset-colors]'); if (reset) reset.click();
    out.reset = { custom: [...controls.querySelectorAll('[data-clock-color]')].filter(i => i.dataset.clockSource === 'custom').length, chipVar: chip.style.getPropertyValue('--ck-u0'), resolved: chip.dataset.clockPalette };
    if (sel) { sel.value = 'auto'; sel.dispatchEvent(new Event('change', { bubbles: true })); }
    if (lean) lean.click();
    out.restored = { chipLean: chip.dataset.clockLean, palette: chip.dataset.clockPref, selected: sel ? sel.value : '', chipVar: chip.style.getPropertyValue('--ck-u0') };
  } catch (e) { out.err = String(e && e.message || e); }
  return out;
})())
'@
            try {
                $ct2 = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 3600 -PreExpression $clkSysPre -Expression $clkSysExpr).Value | ConvertFrom-Json
                $ct2Vars = (@($ct2.all.chipVars | Where-Object { $_ -eq '#ff8800' }).Count -eq 5)
                $ct2Reset = ($ct2.reset.custom -eq 0) -and ((($ct2.reset.chipVar -eq '#8dffae') -and ($ct2.reset.resolved -eq 'green')) -or (($ct2.reset.chipVar -eq '#edf3fd') -and ($ct2.reset.resolved -eq 'silver')))
                $ct2Ok = ($null -eq $ct2.err) -and ($ct2.active -eq 'screen-system') -and ($ct2.tab -eq 'look') -and ($ct2.controls -eq $true) -and ($ct2.paletteBefore -eq 'auto') -and ([int]$ct2.inputs -eq 9) -and ((@($ct2.leanButtons) -join ',') -eq 'straight,lean') -and ($ct2.straight.chipLean -eq 'straight') -and ($ct2.straight.chipTransform -eq 'none') -and ($ct2.straight.pressed -eq 'true') -and ($ct2.d0.chipVar -eq '#00ff00') -and ($ct2.d0.color -eq 'rgb(0, 255, 0)') -and $ct2Vars -and ($ct2.all.color -eq 'rgb(255, 136, 0)') -and ($ct2.all.values -eq $true) -and $ct2Reset -and ($ct2.restored.chipLean -eq 'lean') -and ($ct2.restored.palette -eq 'auto') -and ($ct2.restored.selected -eq 'auto') -and ($ct2.restored.chipVar -eq $ct2.reset.chipVar)
                Assert-Qa -Name 'edge_cdp_rc98_clock_settings_controls_and_chip_sync' -Condition $ct2Ok -Detail ("active=" + $ct2.active + "/" + $ct2.tab + " controls=" + $ct2.controls + " inputs=" + $ct2.inputs + " straight=" + $ct2.straight.chipLean + "/" + $ct2.straight.chipTransform + " d0=" + $ct2.d0.chipVar + "/" + $ct2.d0.color + " allVars=" + $ct2Vars + " allColor=" + $ct2.all.color + " allValues=" + $ct2.all.values + " reset=" + $ct2Reset + " restored=" + $ct2.restored.chipLean + "/" + $ct2.restored.palette + "/" + $ct2.restored.chipVar + " err=" + $ct2.err) -Severity 'severe' -Category 'ui'
            } catch { Assert-Qa -Name 'edge_cdp_rc98_clock_settings_controls_and_chip_sync' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }
            # "Обновить всё" API: queues all available updates, non-app first, app last.
            $allResp = Invoke-QaApi -App $app -Method 'POST' -Path '/api/updates/install-all' -Body @{}
            $qIds = @($allResp.queued | ForEach-Object { [string]$_ })
            $orderOk = ($allResp.ok -eq $true) -and ($qIds.Count -ge 2) -and ($qIds[$qIds.Count - 1] -eq 'app') -and (-not ($qIds[0..($qIds.Count - 2)] -contains 'app'))
            Assert-Qa -Name 'updates_install_all_queues_app_last' -Condition $orderOk -Detail ("queued=" + ($qIds -join ',')) -Severity 'severe' -Category 'ui'
            $drained = Wait-QaUntil -TimeoutSec 25 -Condition { $u = (Invoke-QaApi -App $app -Path '/api/updates').updates; if ($null -eq $u.busy -and [int]$u.queued -eq 0) { $u } else { $null } }
            Assert-Qa -Name 'updates_install_all_queue_drained_without_pin' -Condition ($null -ne $drained -and ($drained.security.pin_required -eq $false)) -Detail ("busy=" + $(if ($drained) { $drained.busy } else { 'timeout' }) + " queued=" + $(if ($drained) { $drained.queued } else { 'n/a' })) -Severity 'severe' -Category 'ui'
        } else {
            Assert-Qa -Name 'edge_headless_ui_rendered' -Condition $false -Detail 'Microsoft Edge не найден — браузерные проверки QA не выполнены' -Severity 'severe' -Category 'ui'
        }
        # 0.2.11: custom wallpaper (GIF / SVG / JPEG / PNG): locked by default, 10 h
        # running time or the About secret code unlocks, upload/format validation,
        # token-protected serving and removal. Uses DSM_TEST_HOOKS for the uptime jump.
        try {
            $wpReset = Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/wallpaper' -Body @{ reset = $true }
            $wp0 = Invoke-QaApi -App $app -Path '/api/wallpaper/status'
            $wpBoot = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $wp0Ok = ($wpReset.ok -eq $true) -and ($wp0.ok -eq $true) -and ($wp0.wallpaper.unlocked -eq $false) -and ([int]$wp0.wallpaper.used_seconds -eq 0) -and ([int]$wp0.wallpaper.threshold_seconds -eq 36000) -and ([int]$wp0.wallpaper.remaining_seconds -eq 36000) -and ($wp0.wallpaper.custom.available -eq $false) -and ($null -ne $wpBoot.wallpaper) -and ($wpBoot.wallpaper.unlocked -eq $false)
            Assert-Qa -Name 'wallpaper_status_locked_defaults' -Condition $wp0Ok -Detail ("unlocked=" + $wp0.wallpaper.unlocked + " used=" + $wp0.wallpaper.used_seconds + " threshold=" + $wp0.wallpaper.threshold_seconds + " custom=" + $wp0.wallpaper.custom.available) -Severity 'severe' -Category 'ui'

            $wpPng = [Convert]::FromBase64String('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')
            $wpJpg = [Convert]::FromBase64String('/9j/4AAQSkZJRgABAQEAYABgAAD/2wBDAAMCAgMCAgMDAwMEAwMEBQgFBQQEBQoHBwYIDAoMDAsKCwsNDhIQDQ4RDgsLEBYQERMUFRUVDA8XGBYUGBIUFRT/2wBDAQMEBAUEBQkFBQkUDQsNFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBT/wAARCAAkAEADASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9oADAMBAAIRAxEAPwDxeGOr8EdRQxVfgir9+xuJ3Pz/AAmHJYY6vQx1HDHV6COvg8bidz7PCYfYlhjq9BHUcEdX4I6+DxuJ3PssJQJYI6vwRVFDHV+GOvg8bidz7LCYfY8igiq9DH0qOGOr0MVf0VjcTufhmEw5LBF0q9DH0qOGLpV+GLpXweNxO59lhMPsSwRVfgjqKGKr8EVfB43En2WEw+xLBF0q9DHUcMdXoYq+DxuJ3Ps8Jh9jyCFRxV+BRRRX9MY17n4BhOhfhUVfgUUUV8HjW9T7HCIvwqKvwKKKK+DxrZ9nhEXoVHFX4VFFFfB41vU+zwi2P//Z')
            $wpGif = [Convert]::FromBase64String('R0lGODlhCAAIAPcAAAAAAAAAMwAAZgAAmQAAzAAA/wArAAArMwArZgArmQArzAAr/wBVAABVMwBVZgBVmQBVzABV/wCAAACAMwCAZgCAmQCAzACA/wCqAACqMwCqZgCqmQCqzACq/wDVAADVMwDVZgDVmQDVzADV/wD/AAD/MwD/ZgD/mQD/zAD//zMAADMAMzMAZjMAmTMAzDMA/zMrADMrMzMrZjMrmTMrzDMr/zNVADNVMzNVZjNVmTNVzDNV/zOAADOAMzOAZjOAmTOAzDOA/zOqADOqMzOqZjOqmTOqzDOq/zPVADPVMzPVZjPVmTPVzDPV/zP/ADP/MzP/ZjP/mTP/zDP//2YAAGYAM2YAZmYAmWYAzGYA/2YrAGYrM2YrZmYrmWYrzGYr/2ZVAGZVM2ZVZmZVmWZVzGZV/2aAAGaAM2aAZmaAmWaAzGaA/2aqAGaqM2aqZmaqmWaqzGaq/2bVAGbVM2bVZmbVmWbVzGbV/2b/AGb/M2b/Zmb/mWb/zGb//5kAAJkAM5kAZpkAmZkAzJkA/5krAJkrM5krZpkrmZkrzJkr/5lVAJlVM5lVZplVmZlVzJlV/5mAAJmAM5mAZpmAmZmAzJmA/5mqAJmqM5mqZpmqmZmqzJmq/5nVAJnVM5nVZpnVmZnVzJnV/5n/AJn/M5n/Zpn/mZn/zJn//8wAAMwAM8wAZswAmcwAzMwA/8wrAMwrM8wrZswrmcwrzMwr/8xVAMxVM8xVZsxVmcxVzMxV/8yAAMyAM8yAZsyAmcyAzMyA/8yqAMyqM8yqZsyqmcyqzMyq/8zVAMzVM8zVZszVmczVzMzV/8z/AMz/M8z/Zsz/mcz/zMz///8AAP8AM/8AZv8Amf8AzP8A//8rAP8rM/8rZv8rmf8rzP8r//9VAP9VM/9VZv9Vmf9VzP9V//+AAP+AM/+AZv+Amf+AzP+A//+qAP+qM/+qZv+qmf+qzP+q///VAP/VM//VZv/Vmf/VzP/V////AP//M///Zv//mf//zP///wAAAAAAAAAAAAAAACH5BAEAAPwALAAAAAAIAAgAAAgwAJW4WUJHyRsldOgscWMQYZGFCukMTLhQSR2BS4goZHiQopuLdA4WKThw4kaCGAMCADs=')
            $wpSvg = [Text.Encoding]::UTF8.GetBytes('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 36"><rect width="64" height="36" fill="#2a6df0"/><circle cx="46" cy="18" r="12" fill="#ffb347"/></svg>')
            $wpUpload = {
                param([byte[]]$Bytes, [string]$Name)
                $r = Invoke-WebRequest -UseBasicParsing -Method POST -Uri ($app.BaseUrl + '/api/wallpaper/custom') -Headers @{ 'X-DSM-Token' = $app.Token; 'X-DSM-Wallpaper-Name' = [Uri]::EscapeDataString($Name) } -ContentType 'application/octet-stream' -Body $Bytes -TimeoutSec 20
                return ([Text.Encoding]::UTF8.GetString($r.RawContentStream.ToArray())) | ConvertFrom-Json
            }
            $lockedUp = & $wpUpload $wpPng 'locked.png'
            $wpAfterLocked = Invoke-QaApi -App $app -Path '/api/wallpaper/status'
            $lockedUpOk = ($lockedUp.ok -eq $false) -and ([string]$lockedUp.error -match 'заблокирована') -and ($wpAfterLocked.wallpaper.unlocked -eq $false) -and ($wpAfterLocked.wallpaper.custom.available -eq $false)
            Assert-Qa -Name 'wallpaper_upload_rejected_while_locked' -Condition $lockedUpOk -Detail ("ok=" + $lockedUp.ok + " err=" + $lockedUp.error + " available=" + $wpAfterLocked.wallpaper.custom.available) -Severity 'severe' -Category 'ui'

            $unlockApi = Invoke-QaApi -App $app -Method 'POST' -Path '/api/wallpaper/unlock' -Body @{ code = 'secret' }
            $unlockApiOk = ($unlockApi.ok -eq $true) -and ($unlockApi.wallpaper.unlocked -eq $true) -and ($unlockApi.wallpaper.secret_unlocked -eq $true) -and ([int]$unlockApi.wallpaper.used_seconds -eq 0)
            Assert-Qa -Name 'wallpaper_secret_unlock_api' -Condition $unlockApiOk -Detail ("unlocked=" + $unlockApi.wallpaper.unlocked + " secret=" + $unlockApi.wallpaper.secret_unlocked) -Severity 'severe' -Category 'ui'

            # Format matrix: PNG -> JPEG -> GIF -> SVG, each replaces the previous file;
            # GET /api/wallpaper/custom returns the same bytes/MIME with a sandbox CSP.
            $wpMatrix = @(
                @{ name = 'Мой фон.png'; bytes = $wpPng; kind = 'png'; mime = 'image/png' },
                @{ name = 'photo.JPG'; bytes = $wpJpg; kind = 'jpeg'; mime = 'image/jpeg' },
                @{ name = 'anim.gif'; bytes = $wpGif; kind = 'gif'; mime = 'image/gif' },
                @{ name = 'vector.svg'; bytes = $wpSvg; kind = 'svg'; mime = 'image/svg+xml' }
            )
            $matrixOk = $true; $matrixDetail = @()
            foreach ($wpm in $wpMatrix) {
                $up = & $wpUpload $wpm.bytes $wpm.name
                $c = $up.wallpaper.custom
                $get = Invoke-WebRequest -UseBasicParsing -Uri ($app.BaseUrl + '/api/wallpaper/custom') -Headers @{ 'X-DSM-Token' = $app.Token } -TimeoutSec 20
                $got = $get.RawContentStream.ToArray()
                $same = ($got.Length -eq $wpm.bytes.Length)
                if ($same) { for ($bi = 0; $bi -lt $got.Length; $bi++) { if ($got[$bi] -ne $wpm.bytes[$bi]) { $same = $false; break } } }
                $ctype = [string]$get.Headers['Content-Type']
                $csp = [string]$get.Headers['Content-Security-Policy']
                $okM = ($up.ok -eq $true) -and ($c.available -eq $true) -and ([string]$c.kind -eq $wpm.kind) -and ([string]$c.mime -eq $wpm.mime) -and ([int]$c.bytes -eq $wpm.bytes.Length) -and ([string]$c.name -eq $wpm.name) -and $same -and ($ctype -eq $wpm.mime) -and ($csp -match 'sandbox') -and ($get.StatusCode -eq 200)
                if (-not $okM) { $matrixOk = $false }
                $matrixDetail += ($wpm.kind + '=' + $okM + '/' + $ctype + '/' + $same + '/' + [string]$c.name)
            }
            Assert-Qa -Name 'wallpaper_upload_formats_gif_svg_jpeg_png_roundtrip' -Condition $matrixOk -Detail ($matrixDetail -join ' ') -Severity 'severe' -Category 'ui'

            $badSvg = [Text.Encoding]::UTF8.GetBytes('<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>')
            $badSvgUp = & $wpUpload $badSvg 'evil.svg'
            $badTxtUp = & $wpUpload ([Text.Encoding]::ASCII.GetBytes('not an image')) 'fake.png'
            $kept = (Invoke-QaApi -App $app -Path '/api/wallpaper/status').wallpaper.custom
            $badUpOk = ($badSvgUp.ok -eq $false) -and ($badTxtUp.ok -eq $false) -and ($kept.available -eq $true) -and ([string]$kept.kind -eq 'svg') -and ([string]$kept.name -eq 'vector.svg')
            Assert-Qa -Name 'wallpaper_invalid_or_unsafe_upload_rejected_keeps_current' -Condition $badUpOk -Detail ("svg=" + $badSvgUp.ok + " txt=" + $badTxtUp.ok + " kept=" + $kept.kind + "/" + $kept.name) -Severity 'severe' -Category 'ui'

            $wpHost = '127.0.0.1:' + $app.Port
            $wpRawNoToken = Invoke-QaRawHttp -Port $app.Port -RequestText ("GET /api/wallpaper/custom HTTP/1.1`r`nHost: {0}`r`nConnection: close`r`n`r`n" -f $wpHost)
            $wpRawBadHost = Invoke-QaRawHttp -Port $app.Port -RequestText ("GET /api/wallpaper/custom HTTP/1.1`r`nHost: evil.example`r`nX-DSM-Token: {0}`r`nConnection: close`r`n`r`n" -f $app.Token)
            $wpRawOversize = Invoke-QaRawHttp -Port $app.Port -RequestText ("POST /api/wallpaper/custom HTTP/1.1`r`nHost: {0}`r`nX-DSM-Token: {1}`r`nContent-Length: 25165825`r`nConnection: close`r`n`r`n" -f $wpHost, $app.Token)
            $wpSecOk = ($wpRawNoToken -match '^HTTP/1\.1 401') -and ($wpRawBadHost -match '^HTTP/1\.1 403') -and ($wpRawOversize -match '^HTTP/1\.1 413')
            Assert-Qa -Name 'wallpaper_custom_requires_token_host_and_body_limit' -Condition $wpSecOk -Detail ("noToken=" + ($wpRawNoToken -match '^HTTP/1\.1 401') + " badHost=" + ($wpRawBadHost -match '^HTTP/1\.1 403') + " oversize=" + ($wpRawOversize -match '^HTTP/1\.1 413')) -Severity 'severe' -Category 'ui'

            $wpDel = Invoke-QaApi -App $app -Method 'DELETE' -Path '/api/wallpaper/custom'
            $wpRawGone = Invoke-QaRawHttp -Port $app.Port -RequestText ("GET /api/wallpaper/custom HTTP/1.1`r`nHost: {0}`r`nX-DSM-Token: {1}`r`nConnection: close`r`n`r`n" -f $wpHost, $app.Token)
            $wpDelOk = ($wpDel.ok -eq $true) -and ($wpDel.wallpaper.custom.available -eq $false) -and ($wpRawGone -match '^HTTP/1\.1 404')
            Assert-Qa -Name 'wallpaper_delete_removes_picture' -Condition $wpDelOk -Detail ("ok=" + $wpDel.ok + " available=" + $wpDel.wallpaper.custom.available + " gone404=" + ($wpRawGone -match '^HTTP/1\.1 404')) -Severity 'severe' -Category 'ui'

            # 10 h uptime unlock: 35999 s stays locked (1 s left), 36000 s unlocks
            # without the secret flag.
            [void](Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/wallpaper' -Body @{ reset = $true })
            $r1 = Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/wallpaper' -Body @{ used_seconds = 35999 }
            $r1s = Invoke-QaApi -App $app -Path '/api/wallpaper/status'
            $r2 = Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/wallpaper' -Body @{ used_seconds = 36000 }
            $hoursOk = ($r1s.wallpaper.unlocked -eq $false) -and ([int]$r1s.wallpaper.remaining_seconds -eq 1) -and ($r2.ok -eq $true) -and ($r2.wallpaper.unlocked -eq $true) -and ($r2.wallpaper.secret_unlocked -eq $false) -and ([int]$r2.wallpaper.remaining_seconds -eq 0)
            Assert-Qa -Name 'wallpaper_unlock_by_ten_hours_uptime' -Condition $hoursOk -Detail ("35999=" + $r1s.wallpaper.unlocked + "/" + $r1s.wallpaper.remaining_seconds + " 36000=" + $r2.wallpaper.unlocked + "/" + $r2.wallpaper.secret_unlocked) -Severity 'severe' -Category 'ui'

            if (Test-Path -LiteralPath $edge) {
                # Locked UI in Settings -> Appearance shows the 10 h progress and hint.
                [void](Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/wallpaper' -Body @{ reset = $true })
                $wpLockedPre = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const adv = document.querySelector('#ui-mode-switch [data-ui-mode="advanced"]'); if (adv) { adv.click(); await sleep(500); }
  const n = document.querySelector('#nav [data-nav="system"]'); if (n) n.click(); await sleep(700);
  const t = document.querySelector('#sys-tab-look'); if (t) t.click(); await sleep(800);
  res(1);
})
'@
                $wpLockedExpr = @'
JSON.stringify((function(){
  const b = document.querySelector('#screen-system [data-cwp-scope="sys"]');
  if (!b) return { block: false };
  return { active: (document.querySelector('.screen.is-active') || {}).id || '', block: true, state: b.querySelector('[data-cwp-state]').textContent, note: b.querySelector('[data-cwp-note]').textContent, lockHidden: b.querySelector('[data-cwp-lock]').hidden, controlsHidden: b.querySelector('[data-cwp-controls]').hidden, progress: b.querySelector('[data-cwp-progress]').getAttribute('aria-valuenow'), label: b.querySelector('[data-cwp-progress-label]').textContent };
})())
'@
                $wpl = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 4300 -PreExpression $wpLockedPre -Expression $wpLockedExpr).Value | ConvertFrom-Json
                $wplOk = ($wpl.active -eq 'screen-system') -and ($wpl.block -eq $true) -and ([string]$wpl.state -eq 'Заблокировано') -and ([string]$wpl.note -match '10 ч') -and ([string]$wpl.note -match 'О программе') -and ($wpl.lockHidden -eq $false) -and ($wpl.controlsHidden -eq $true) -and ([string]$wpl.progress -eq '0') -and ([string]$wpl.label -match 'из 10 ч')
                Assert-Qa -Name 'edge_cdp_0211_wallpaper_locked_ui_progress' -Condition $wplOk -Detail ("state=" + $wpl.state + " lock=" + $wpl.lockHidden + " controls=" + $wpl.controlsHidden + " progress=" + $wpl.progress + " label=" + $wpl.label + " note=" + ([string]$wpl.note).Length) -Severity 'severe' -Category 'ui'

                # Unlock, then the real UI upload (DataTransfer -> change event), toggle
                # off/on and remove, checking the live background layer and saved config.
                [void](Invoke-QaApi -App $app -Method 'POST' -Path '/api/wallpaper/unlock' -Body @{ code = 'secret' })
                $wpUiPre = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const adv = document.querySelector('#ui-mode-switch [data-ui-mode="advanced"]'); if (adv) { adv.click(); await sleep(500); }
  const n = document.querySelector('#nav [data-nav="system"]'); if (n) n.click(); await sleep(700);
  const t = document.querySelector('#sys-tab-look'); if (t) t.click(); await sleep(900);
  res(1);
})
'@
                $wpUiExpr = @'
(async function(){
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const q = s => document.querySelector(s);
  const out = {};
  const block = q('#screen-system [data-cwp-scope="sys"]');
  if (!block) return JSON.stringify({ err: 'no-block' });
  out.unlocked = { state: block.querySelector('[data-cwp-state]').textContent, lockHidden: block.querySelector('[data-cwp-lock]').hidden, controlsHidden: block.querySelector('[data-cwp-controls]').hidden };
  const input = block.querySelector('[data-cwp-file]');
  const svg = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 36"><rect width="64" height="36" fill="#2a6df0"/><circle cx="46" cy="18" r="12" fill="#ffb347"/></svg>';
  const dt = new DataTransfer();
  dt.items.add(new File([svg], 'ui-wallpaper.svg', { type: 'image/svg+xml' }));
  input.files = dt.files;
  input.dispatchEvent(new Event('change', { bubbles: true }));
  for (let i = 0; i < 40; i++) { await sleep(150); if (document.documentElement.dataset.customWallpaper === 'on' && q('#fx-wallpaper') && q('#fx-wallpaper').classList.contains('is-on')) break; }
  const fx = q('#fx-wallpaper');
  const toggle = block.querySelector('[data-cwp-toggle]');
  const preview = block.querySelector('[data-cwp-preview]');
  out.afterUpload = { state: block.querySelector('[data-cwp-state]').textContent, note: block.querySelector('[data-cwp-note]').textContent, msg: block.querySelector('[data-cwp-msg]').textContent, toggle: toggle.checked, preview: !preview.hidden, previewName: (block.querySelector('[data-cwp-preview-name]') || {}).textContent, custom: document.documentElement.dataset.customWallpaper, wpOn: fx ? fx.classList.contains('is-on') : false, kind: fx ? fx.dataset.wpKind : '', bg: fx ? fx.style.backgroundImage.slice(0, 5) : '' };
  const token = sessionStorage.getItem('dsm_token') || '';
  let boot = null;
  for (let i = 0; i < 30; i++) { boot = await (await fetch('/api/bootstrap', { headers: { 'X-DSM-Token': token }, cache: 'no-store', credentials: 'omit' })).json(); if (boot.config.app.ui_custom_wallpaper === true && boot.config.app.ui_steam_wallpaper === false) break; await sleep(150); }
  out.saved = { custom: boot.config.app.ui_custom_wallpaper, steam: boot.config.app.ui_steam_wallpaper, status: boot.wallpaper.custom.available, name: boot.wallpaper.custom.name };
  toggle.click(); await sleep(500);
  out.off = { custom: document.documentElement.dataset.customWallpaper, wpOn: q('#fx-wallpaper') ? q('#fx-wallpaper').classList.contains('is-on') : false, checked: toggle.checked };
  toggle.click(); await sleep(700);
  out.on = { custom: document.documentElement.dataset.customWallpaper, wpOn: q('#fx-wallpaper') ? q('#fx-wallpaper').classList.contains('is-on') : false, checked: toggle.checked };
  block.querySelector('[data-cwp-remove]').click();
  for (let i = 0; i < 30; i++) { await sleep(150); if (document.documentElement.dataset.customWallpaper === 'off' && block.querySelector('[data-cwp-preview]').hidden) break; }
  out.afterRemove = { note: block.querySelector('[data-cwp-note]').textContent, toggleDisabled: toggle.disabled, toggleChecked: toggle.checked, preview: !block.querySelector('[data-cwp-preview]').hidden, custom: document.documentElement.dataset.customWallpaper, wpOn: q('#fx-wallpaper') ? q('#fx-wallpaper').classList.contains('is-on') : false };
  return JSON.stringify(out);
})()
'@
                $wpu = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 4300 -PreExpression $wpUiPre -Expression $wpUiExpr).Value | ConvertFrom-Json
                $wpuUnlocked = ($wpu.unlocked.state -eq 'Разблокировано') -and ($wpu.unlocked.lockHidden -eq $true) -and ($wpu.unlocked.controlsHidden -eq $false)
                $wpuUpload = ($wpu.afterUpload.toggle -eq $true) -and ($wpu.afterUpload.preview -eq $true) -and ([string]$wpu.afterUpload.previewName -eq 'ui-wallpaper.svg') -and ([string]$wpu.afterUpload.custom -eq 'on') -and ($wpu.afterUpload.wpOn -eq $true) -and ([string]$wpu.afterUpload.kind -eq 'custom') -and ([string]$wpu.afterUpload.bg -eq 'url("') -and ([string]$wpu.afterUpload.note -match 'ui-wallpaper\.svg') -and ($wpu.saved.custom -eq $true) -and ($wpu.saved.steam -eq $false) -and ($wpu.saved.status -eq $true) -and ([string]$wpu.saved.name -eq 'ui-wallpaper.svg')
                $wpuToggle = ($wpu.off.custom -eq 'off') -and ($wpu.off.wpOn -eq $false) -and ($wpu.off.checked -eq $false) -and ($wpu.on.custom -eq 'on') -and ($wpu.on.wpOn -eq $true) -and ($wpu.on.checked -eq $true)
                $wpuRemove = ($wpu.afterRemove.preview -eq $false) -and ($wpu.afterRemove.toggleDisabled -eq $true) -and ($wpu.afterRemove.toggleChecked -eq $false) -and ([string]$wpu.afterRemove.custom -eq 'off') -and ($wpu.afterRemove.wpOn -eq $false)
                $wpuOk = ($null -eq $wpu.err) -and $wpuUnlocked -and $wpuUpload -and $wpuToggle -and $wpuRemove
                Assert-Qa -Name 'edge_cdp_0211_wallpaper_ui_unlock_upload_toggle_remove' -Condition $wpuOk -Detail ("unlocked=" + $wpuUnlocked + " upload=" + $wpuUpload + " toggle=" + $wpuToggle + " remove=" + $wpuRemove + " state=" + $wpu.afterUpload.state + " saved=" + $wpu.saved.custom + "/" + $wpu.saved.steam + " custom=" + $wpu.afterUpload.custom + "/" + $wpu.on.custom + " err=" + $wpu.err) -Severity 'severe' -Category 'ui'
            }
        } catch { Assert-Qa -Name 'wallpaper_api_block' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }
        # 0.2.15-beta.2 (Step 7): PS shell CDP scenarios (desktop/mobile, EN/RU,
        # boot+skip, suspend/resume, FPS governor, reduced-motion). Config restored.
        try {
            $psPreCfg = (Invoke-QaApi -App $app -Path '/api/bootstrap').config | ConvertTo-Json -Depth 12 | ConvertFrom-Json
            $psPreState = @{ variant = [string]$psPreCfg.app.ui_variant; mode = [string]$psPreCfg.app.ui_mode; lang = [string]$psPreCfg.app.ui_lang; theme = [string]$psPreCfg.app.ui_theme; onboarding = [string]$psPreCfg.app.onboarding }
            try {
                $psCfgOn = $psPreCfg | ConvertTo-Json -Depth 12 | ConvertFrom-Json
                $psCfgOn.app.ui_variant = 'playstation'
                $psCfgOn.app.ui_mode = 'simple'
                $psCfgOn.app.ui_lang = 'ru'
                $psCfgOn.app.ui_theme = 'dark'
                $psCfgOn.app.onboarding = 'done'
                [void](Invoke-QaApi -App $app -Method PUT -Path '/api/config' -Body $psCfgOn -TimeoutSec 20)
                $psWaitPre = @'
new Promise(async res => { const sleep = ms => new Promise(r => setTimeout(r, ms)); try { if (window.Skins && window.Skins.refresh) await window.Skins.refresh(); } catch (_) {} await sleep(3400); res(1); })
'@
                $psDeskExpr = @'
JSON.stringify((function(){
  const ps = window.PSShell && window.PSShell.__test ? window.PSShell.__test.state() : null;
  if (!ps) return { err: 'no PSShell' };
  const tiles = Array.from(document.querySelectorAll('#home-tiles [data-home-tile]'));
  const tile = tiles[0] || null;
  const tr = tile ? tile.getBoundingClientRect() : null;
  const hero = document.getElementById('home-hero');
  const tabs = tiles.map(t => t.getAttribute('tabindex')).join(',');
  return {
    bodyVariant: document.body.getAttribute('data-ui-variant'),
    variant: ps.variant, phase: ps.phase, tiles: ps.tileCount, tabs: tabs,
    tileH: tr ? Math.round(tr.height) : 0, tileW: tr ? Math.round(tr.width) : 0,
    hero: !!hero && hero.getBoundingClientRect().height > 40,
    widgets: !!document.getElementById('home-widgets'),
    hasVisualizer: ps.hasVisualizer, visFrames: ps.visFrames,
    homeHidden: ps.homeHidden,
    docScroll: document.documentElement.scrollWidth, innerW: window.innerWidth,
    activeScreen: (document.querySelector('.screen.is-active') || {}).id || '',
    tileTitle: (document.querySelector('#home-tiles .home-tile-title') || {}).textContent || '',
    perfAttr: document.body.getAttribute('data-perf-level'),
    bootCount: ps.bootCount, preset: ps.preset
  };
})())
'@
                $psDesk = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 2600 -PreExpression $psWaitPre -Expression $psDeskExpr).Value | ConvertFrom-Json
                $psDeskOk = ($null -eq $psDesk.err) -and ([string]$psDesk.bodyVariant -eq 'playstation') -and ([string]$psDesk.variant -eq 'playstation') -and ([string]$psDesk.phase -eq 'ready') -and ([int]$psDesk.tiles -eq 6) -and ([string]$psDesk.tabs -eq '0,-1,-1,-1,-1,-1') -and ([int]$psDesk.tileH -ge 44) -and ([int]$psDesk.tileW -ge 44) -and ($psDesk.hero -eq $true) -and ($psDesk.widgets -eq $true) -and ($psDesk.hasVisualizer -eq $true) -and ([int]$psDesk.visFrames -gt 0) -and ($psDesk.homeHidden -eq $false) -and ([int]$psDesk.docScroll -le ([int]$psDesk.innerW + 1)) -and ([string]$psDesk.activeScreen -eq 'screen-simple') -and ([string]$psDesk.tileTitle -eq 'Геймпад') -and ([int]$psDesk.bootCount -ge 1)
                $psNavExpr = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const app = window.DSMApp;
  const ps = window.PSShell;
  const out = {};
  try {
    const btn = document.querySelector('#home-tiles [data-home-tile="gamepad"]');
    if (btn) btn.click();
    await sleep(350);
    out.afterClick = { screen: app.state().screen, active: (document.querySelector('.screen.is-active') || {}).id || '' };
    app.go('simple', { keepScroll: true });
    await sleep(350);
    out.homeBack = !!document.getElementById('home-tiles') && !document.getElementById('ps-home').hidden;
    const en = document.querySelector('#hdr-lang-seg [data-lang="en"]'); if (en) en.click();
    await sleep(450);
    app.go('simple', { keepScroll: true });
    await sleep(350);
    out.tilesEn = Array.from(document.querySelectorAll('#home-tiles .home-tile-title')).map(e => e.textContent);
    const cyr = /[\u0400-\u04FF]/; const bad = [];
    document.querySelectorAll('#ps-home, .shell-overlay').forEach(root => {
      const w = document.createTreeWalker(root, NodeFilter.SHOW_TEXT); let n;
      while ((n = w.nextNode())) { const s = n.nodeValue || ''; if (cyr.test(s)) bad.push(s.trim().slice(0, 30)); }
    });
    out.bad = bad;
    const ru = document.querySelector('#hdr-lang-seg [data-lang="ru"]'); if (ru) ru.click();
    await sleep(350);
    ps.replayBoot({ bootMs: 2500, splashMs: 2500, forceTiming: true });
    await sleep(120);
    out.bootVisible = ps.__test.state().bootVisible;
    out.bootPreset = ps.__test.state().bootArtPreset;
    out.skip = ps.skipBoot();
    out.afterSkip = { phase: ps.__test.state().phase, visible: ps.__test.state().bootVisible };
    out.sleep = ps.sleep();
    await sleep(220);
    out.suspendedPhase = ps.__test.state().phase;
    out.wake = ps.wake();
    await sleep(340);
    out.afterResume = ps.__test.state().phase;
    const g0 = ps.__test.resetGovernor();
    ps.__test.simulateFrames(23, 60); const g1 = ps.__test.state().perfLevel;
    ps.__test.simulateFrames(30, 60); const g2 = ps.__test.state().perfLevel;
    ps.__test.simulateFrames(45, 60); const g3 = ps.__test.state().perfLevel;
    out.gov = { g0: g0, g1: g1, g2: g2, g3: g3, attr: document.body.getAttribute('data-perf-level') };
  } catch (e) { out.err = String(e && e.message || e); }
  res(JSON.stringify(out));
})
'@
                $psNav = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 2600 -PreExpression $psWaitPre -Expression $psNavExpr).Value | ConvertFrom-Json
                $psNavOk = ($null -eq $psNav.err) -and ([string]$psNav.afterClick.screen -eq 'gamepad') -and ([string]$psNav.afterClick.active -eq 'screen-gamepad') -and ($psNav.homeBack -eq $true) -and (@($psNav.tilesEn).Count -eq 6) -and ([string]$psNav.tilesEn[0] -eq 'Gamepad') -and ([string]$psNav.tilesEn[5] -eq 'System') -and (@($psNav.bad).Count -eq 0) -and ($psNav.bootVisible -eq $true) -and ($psNav.skip -eq $true) -and ([string]$psNav.afterSkip.phase -eq 'ready') -and ($psNav.afterSkip.visible -eq $false) -and ([string]$psNav.suspendedPhase -eq 'suspended') -and ([string]$psNav.afterResume -eq 'ready') -and ([int]$psNav.gov.g0 -eq 0) -and ([int]$psNav.gov.g1 -eq 1) -and ([int]$psNav.gov.g2 -eq 2) -and ([int]$psNav.gov.g3 -eq 3) -and ([string]$psNav.gov.attr -eq 'L3')
                Assert-Qa -Name 'edge_cdp_0215_ps_shell_home_tiles_widgets_navigation_governor' -Condition ($psDeskOk -and $psNavOk) -Detail ("desk=" + $psDeskOk + " nav=" + $psNavOk + " tiles=" + $psDesk.tiles + " vis=" + $psDesk.visFrames + " gov=" + $psNav.gov.g1 + "/" + $psNav.gov.g2 + "/" + $psNav.gov.g3 + " err=" + $psNav.err) -Severity 'severe' -Category 'ui'
                $psMobExpr = @'
JSON.stringify((function(){
  const tiles = document.getElementById('home-tiles');
  const cs = tiles ? getComputedStyle(tiles) : null;
  const tile = document.querySelector('.home-tile');
  const tr = tile ? tile.getBoundingClientRect() : null;
  return {
    innerW: window.innerWidth, scrollW: document.documentElement.scrollWidth, bodyW: document.body.scrollWidth,
    tilesClient: tiles ? tiles.clientWidth : 0, tilesScroll: tiles ? tiles.scrollWidth : 0,
    snap: cs ? cs.scrollSnapType : null, overflowX: cs ? cs.overflowX : null,
    tileH: tr ? Math.round(tr.height) : 0, tileW: tr ? Math.round(tr.width) : 0,
    phase: window.PSShell.__test.state().phase, tiles: window.PSShell.__test.state().tileCount
  };
})())
'@
                $psMob = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 390 -Height 844 -WaitMs 2600 -PreExpression $psWaitPre -Expression $psMobExpr).Value | ConvertFrom-Json
                $psMobOk = ([int]$psMob.innerW -eq 390) -and ([int]$psMob.scrollW -le 391) -and ([int]$psMob.bodyW -le 391) -and ([int]$psMob.tilesScroll -gt [int]$psMob.tilesClient) -and ([string]$psMob.snap -eq 'x mandatory') -and ([string]$psMob.overflowX -eq 'auto') -and ([int]$psMob.tileH -ge 44) -and ([int]$psMob.tileW -ge 44) -and ([int]$psMob.tiles -eq 6) -and ([string]$psMob.phase -eq 'ready')
                Assert-Qa -Name 'edge_cdp_0215_ps_shell_mobile_390_scroll_snap' -Condition $psMobOk -Detail ("innerW=" + $psMob.innerW + " scrollW=" + $psMob.scrollW + " snap=" + $psMob.snap + " tilesScroll=" + $psMob.tilesScroll + " client=" + $psMob.tilesClient + " tile=" + $psMob.tileW + "x" + $psMob.tileH) -Severity 'severe' -Category 'ui'
                $psRmExpr = @'
JSON.stringify((function(){
  const ps = window.PSShell;
  ps.replayBoot({});
  const s = ps.__test.state();
  const tile = document.querySelector('.home-tile');
  const cs = tile ? getComputedStyle(tile) : null;
  ps.skipBoot();
  return { reduced: s.reducedMotion, bootMs: s.bootDurationMs, splashMs: s.splashDurationMs, transition: cs ? cs.transitionDuration : null, anim: cs ? cs.animationName : null, tiles: s.tileCount, phase: ps.__test.state().phase };
})())
'@
                $psRm = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 2600 -PreExpression $psWaitPre -Media 'reduce' -Expression $psRmExpr).Value | ConvertFrom-Json
                $psRmOk = ($psRm.reduced -eq $true) -and ([int]$psRm.bootMs -eq 300) -and ([int]$psRm.splashMs -eq 300) -and ([string]$psRm.transition -eq '0s') -and ([string]$psRm.anim -eq 'none') -and ([int]$psRm.tiles -eq 6) -and ([string]$psRm.phase -eq 'ready')
                Assert-Qa -Name 'edge_cdp_0215_ps_shell_reduced_motion' -Condition $psRmOk -Detail ("reduced=" + $psRm.reduced + " boot=" + $psRm.bootMs + " splash=" + $psRm.splashMs + " transition=" + $psRm.transition + " anim=" + $psRm.anim) -Severity 'severe' -Category 'ui'
            } finally {
                try {
                    $psRestore = (Invoke-QaApi -App $app -Path '/api/bootstrap').config | ConvertTo-Json -Depth 12 | ConvertFrom-Json
                    $psRestore.app.ui_variant = [string]$psPreState.variant
                    $psRestore.app.ui_mode = [string]$psPreState.mode
                    $psRestore.app.ui_lang = [string]$psPreState.lang
                    $psRestore.app.ui_theme = [string]$psPreState.theme
                    $psRestore.app.onboarding = [string]$psPreState.onboarding
                    [void](Invoke-QaApi -App $app -Method PUT -Path '/api/config' -Body $psRestore -TimeoutSec 20)
                } catch {}
            }
        } catch {
            Assert-Qa -Name 'edge_cdp_0215_ps_shell_cdp_block' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui'
        }
        # 0.2.15-beta.3 (Step 8): schema v3 scene renders via trusted renderer
        # (WebGL2/WebGL1/Canvas2D fallback), reaction fire, reduced-motion static frame.
        try {
            [void](Invoke-QaApi -App $app -Method POST -Path '/api/skins/activate' -Body @{ id = 'liquid-glass' } -TimeoutSec 20)
            try {
                $v3Pre = @'
new Promise(async res => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  for (let i = 0; i < 60; i++) {
    let st = null;
    try { st = window.Skins && window.Skins.__test ? window.Skins.__test.state() : null; } catch (_) {}
    if (st && st.activeId === 'liquid-glass' && st.rendererState && (st.rendererState.drawCalls > 0 || st.rendererState.frames > 0)) break;
    await sleep(150);
  }
  await sleep(500);
  res(1);
})
'@
                $v3Expr = @'
JSON.stringify((function(){
  const st = window.Skins && window.Skins.__test ? window.Skins.__test.state() : null;
  if (!st) return { err: 'no skins' };
  const rs = st.rendererState || {};
  const cv = document.querySelector('#skin-stage .skin-scene-canvas');
  const rect = cv ? cv.getBoundingClientRect() : null;
  let fired = false;
  try { window.Skins.fire('tile-open', {}); fired = true; } catch (_) {}
  return {
    activeId: st.activeId, renderer: st.renderer, schema: st.schemaVersion, source: st.sourceSchema,
    sceneMounted: !!st.sceneMounted, rendererError: String(st.rendererError || ''), layers: (st.layers || []).length,
    backend: String(rs.backend || ''), supported: !!rs.supported, contextLost: !!rs.contextLost,
    sceneNodes: Number(rs.sceneNodes || 0), drawCalls: Number(rs.drawCalls || 0), frames: Number(rs.frames || 0),
    frameMsAvg: Number(rs.frameMsAvg || 0), reduced: !!rs.reducedMotion, staticFrame: !!rs.staticFrame,
    canvasW: cv ? cv.width : 0, canvasH: cv ? cv.height : 0,
    rectW: rect ? Math.round(rect.width) : 0, rectH: rect ? Math.round(rect.height) : 0,
    stageKids: document.getElementById('skin-stage') ? document.getElementById('skin-stage').children.length : 0,
    fired: fired, accent: getComputedStyle(document.documentElement).getPropertyValue('--skin-accent').trim()
  };
})())
'@
                $v3R = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 3400 -PreExpression $v3Pre -Expression $v3Expr).Value | ConvertFrom-Json
                $v3CdpOk = ($null -eq $v3R.err) -and ([string]$v3R.activeId -eq 'liquid-glass') -and ([string]$v3R.renderer -eq 'vector3d') -and ([int]$v3R.schema -eq 3) -and ([int]$v3R.source -eq 3) -and ($v3R.sceneMounted -eq $true) -and (@('webgl2', 'webgl1', 'canvas2d') -contains [string]$v3R.backend) -and ($v3R.contextLost -eq $false) -and ([int]$v3R.sceneNodes -eq 8) -and ([int]$v3R.drawCalls -gt 0) -and ([int]$v3R.frames -gt 0) -and ([int]$v3R.canvasW -gt 0) -and ([int]$v3R.canvasH -gt 0) -and ([int]$v3R.rectW -gt 100) -and ([int]$v3R.stageKids -ge 1) -and ([string]$v3R.accent -eq '#7BD8F5') -and ($v3R.fired -eq $true)
                Assert-Qa -Name 'edge_cdp_0215_skins_v3_scene_renderer_webgl_fallback' -Condition $v3CdpOk -Detail ("active=" + $v3R.activeId + " renderer=" + $v3R.renderer + " backend=" + $v3R.backend + " nodes=" + $v3R.sceneNodes + " draws=" + $v3R.drawCalls + " frames=" + $v3R.frames + " err=" + $v3R.rendererError) -Severity 'severe' -Category 'ui'
                $v3Rm = (Invoke-EdgeCdp -Edge $edge -Url $app.Url -Width 1440 -Height 900 -WaitMs 3400 -PreExpression $v3Pre -Media 'reduce' -Expression $v3Expr).Value | ConvertFrom-Json
                $v3RmOk = ($null -eq $v3Rm.err) -and ([string]$v3Rm.activeId -eq 'liquid-glass') -and ([string]$v3Rm.renderer -eq 'vector3d') -and ($v3Rm.sceneMounted -eq $true) -and ($v3Rm.reduced -eq $true) -and ($v3Rm.staticFrame -eq $true) -and ([int]$v3Rm.sceneNodes -eq 8) -and ([int]$v3Rm.canvasW -gt 0) -and ([int]$v3Rm.drawCalls -gt 0)
                Assert-Qa -Name 'edge_cdp_0215_skins_v3_scene_reduced_motion_static' -Condition $v3RmOk -Detail ("reduced=" + $v3Rm.reduced + " static=" + $v3Rm.staticFrame + " backend=" + $v3Rm.backend + " draws=" + $v3Rm.drawCalls + " frames=" + $v3Rm.frames) -Severity 'severe' -Category 'ui'
            } finally {
                try { [void](Invoke-QaApi -App $app -Method POST -Path '/api/skins/activate' -Body @{ id = 'default' } -TimeoutSec 20) } catch {}
            }
        } catch {
            Assert-Qa -Name 'edge_cdp_0215_skins_v3_scene_cdp_block' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui'
        }
        # 0.2.10-rc1: DELETE the external measurement; stats stay, recommendation returns to "insufficient".
        try {
            $batClr = Invoke-QaApi -App $app -Method 'DELETE' -Path '/api/battery/measurement'
            $batClrOk = ($batClr.ok -eq $true) -and ($null -eq $batClr.battery.measurement) -and ([string]$batClr.battery.recommendation.level -eq 'insufficient')
            Assert-Qa -Name 'battery_measurement_cleared' -Condition $batClrOk -Detail ("rec=" + $batClr.battery.recommendation.level) -Severity 'severe' -Category 'ui'
        } catch { Assert-Qa -Name 'battery_measurement_cleared' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }
        # 0.2.10-rc2: external measurement history (schema v2) with fallback on DELETE.
        try {
            $h1 = Invoke-QaApi -App $app -Method 'POST' -Path '/api/battery/measurement' -Body @{ residual_percent = 82; method = 'QA history'; note = 'first' }
            $h2 = Invoke-QaApi -App $app -Method 'POST' -Path '/api/battery/measurement' -Body @{ residual_percent = 78.5; method = 'QA history'; note = 'second' }
            $hOk1 = ($h1.ok -eq $true) -and ($h2.ok -eq $true) -and ([int]$h2.battery.measurements_count -eq 2) -and ([double]$h2.battery.measurement.residual_percent -eq 78.5)
            Assert-Qa -Name 'battery_measurement_history_append' -Condition $hOk1 -Detail ("count=" + $h2.battery.measurements_count) -Severity 'severe' -Category 'ui'
            $hist2 = Invoke-QaApi -App $app -Path '/api/battery/history'
            $hist2Ok = ($hist2.ok -eq $true) -and ([int]$hist2.history.count -eq 2) -and ([double]$hist2.history.measurements[0].residual_percent -eq 78.5) -and ([double]$hist2.history.measurements[1].residual_percent -eq 82) -and ($null -ne $h2.battery.trend) -and ([math]::Abs([double]$h2.battery.trend.delta + 3.5) -lt 0.01) -and ([string]$h2.battery.trend.direction -eq 'down')
            Assert-Qa -Name 'battery_history_newest_first_and_trend' -Condition $hist2Ok -Detail ("count=" + $hist2.history.count + " trend=" + ($h2.battery.trend | ConvertTo-Json -Compress)) -Severity 'severe' -Category 'ui'
            $hDel1 = Invoke-QaApi -App $app -Method 'DELETE' -Path '/api/battery/measurement'
            $fallbackOk = ($hDel1.ok -eq $true) -and ([int]$hDel1.battery.measurements_count -eq 1) -and ([double]$hDel1.battery.measurement.residual_percent -eq 82) -and ([string]$hDel1.battery.recommendation.level -eq 'monitor') -and ([string]$hDel1.battery.residual_status -eq 'external')
            Assert-Qa -Name 'battery_measurement_history_fallback_to_previous' -Condition $fallbackOk -Detail ("count=" + $hDel1.battery.measurements_count + " rec=" + $hDel1.battery.recommendation.level) -Severity 'severe' -Category 'ui'
            $hDel2 = Invoke-QaApi -App $app -Method 'DELETE' -Path '/api/battery/measurement'
            $emptyOk = ($hDel2.ok -eq $true) -and ($null -eq $hDel2.battery.measurement) -and ([int]$hDel2.battery.measurements_count -eq 0) -and ([string]$hDel2.battery.recommendation.level -eq 'insufficient') -and ([string]$hDel2.battery.residual_status -eq 'not_measured')
            Assert-Qa -Name 'battery_measurement_history_cleared' -Condition $emptyOk -Detail ("count=" + $hDel2.battery.measurements_count + " status=" + $hDel2.battery.residual_status) -Severity 'severe' -Category 'ui'
            $histEmpty = Invoke-QaApi -App $app -Path '/api/battery/history'
            Assert-Qa -Name 'battery_history_empty_after_clear' -Condition ($histEmpty.ok -eq $true -and [int]$histEmpty.history.count -eq 0) -Detail ("count=" + $histEmpty.history.count) -Severity 'moderate' -Category 'ui'
        } catch { Assert-Qa -Name 'battery_measurement_history_append' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui' }
        # Restore update state after synthetic-release checks.
        try { [void](Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/updates' -Body @{ clear = $true }) } catch {}
    }
} catch {
    Assert-Qa -Name 'web_ui_suite_exception' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui'
} finally {
    Stop-QaApp $app.Proc
    Remove-QaTemp $app.DataDir
}
[void](Save-QaReport -Path $OutFile)
