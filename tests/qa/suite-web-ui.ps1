param(
    [Parameter(Mandatory = $true)][string]$OutFile,
    [string]$RepoRoot = (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)),
    [string]$Exe = ''
)
. (Join-Path $PSScriptRoot 'common.ps1')
Set-QaSuite 'web-ui'
$repo = (Resolve-Path $RepoRoot).Path
if (-not $Exe) { $Exe = Join-Path $repo 'dist\DualSenseMouse.exe' }
$version = ''
$cargo = Get-Content (Join-Path $repo 'Cargo.toml') -Raw -Encoding UTF8
if ($cargo -match '(?m)^\s*version\s*=\s*"([^"]+)"') { $version = $Matches[1] }
$extVersion = ''
$extJson = Get-Content (Join-Path $repo 'extensions\swipe-keypad\extension.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$extVersion = [string]$extJson.version

$app = Start-QaApp -Exe $Exe -Tag 'webui'
try {
    Assert-Qa -Name 'app_started_http_url' -Condition ($app.Port -gt 0 -and $app.Token.Length -eq 64) -Detail ("port=" + $app.Port) -Severity 'severe' -Category 'ui'
    if ($app.Port -gt 0) {
        $boot = $null
        $boot = Wait-QaUntil -TimeoutSec 15 -Condition { $b = Invoke-QaApi -App $app -Path '/api/bootstrap'; if ($b.version) { $b } else { $null } }
        Assert-Qa -Name 'bootstrap_available' -Condition ($null -ne $boot) -Detail '' -Severity 'severe' -Category 'ui'
        if ($boot) {
            Assert-Qa -Name 'bootstrap_version' -Condition ([string]$boot.version -eq $version) -Detail ("version=" + $boot.version) -Severity 'severe' -Category 'ui'
            Assert-Qa -Name 'extension_swipe_discovered' -Condition (@($boot.extensions | Where-Object { $_.id -eq 'swipe-keypad' -and $_.valid -eq $true -and [string]$_.version -eq $extVersion }).Count -eq 1) -Detail ("ext=" + $extVersion) -Severity 'severe' -Category 'ui'
            Assert-Qa -Name 'updates_pin_required' -Condition ($boot.updates.security.pin_required -eq $true) -Detail '' -Severity 'severe' -Category 'ui'
            Assert-Qa -Name 'feedback_default_auto' -Condition ([string]$boot.config.app.gamepad_feedback -eq 'auto') -Detail ("value=" + $boot.config.app.gamepad_feedback) -Severity 'moderate' -Category 'ui'
            Assert-Qa -Name 'display_controller_fields' -Condition ([string]$boot.display.controller_name -eq 'DualSense' -and [string]$boot.display.controller_kind -eq 'dualsense') -Detail ("name=" + $boot.display.controller_name + " kind=" + $boot.display.controller_kind) -Severity 'moderate' -Category 'ui'
            Assert-Qa -Name 'bootstrap_reports_status' -Condition ($null -ne $boot.reports -and $boot.reports.PSObject.Properties.Name -contains 'pending') -Detail '' -Severity 'moderate' -Category 'ui'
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

        $live = Invoke-QaApi -App $app -Path '/api/live'
        Assert-Qa -Name 'live_payload_has_motion_field' -Condition ($live.live.PSObject.Properties.Name -contains 'motion') -Detail '' -Severity 'moderate' -Category 'ui'
        $aim = $live.live.aim
        Assert-Qa -Name 'live_aim_has_direction_fields' -Condition ($null -ne $aim -and $aim.PSObject.Properties.Name -contains 'vx_dps' -and $aim.PSObject.Properties.Name -contains 'vy_dps') -Detail '' -Severity 'moderate' -Category 'ui'

        # Config round-trip through the same PUT used by the UI.
        if ($boot) {
            $cfg = $boot.config
            $cfg.app.gamepad_feedback = 'off'
            $cfg.app.auto_update = $false
            $desk = @($cfg.profiles | Where-Object { $_.id -eq 'desktop' })[0]
            if ($desk) {
                $desk | Add-Member -NotePropertyName gyro -NotePropertyValue @{ gyro_enabled = $true; gyro_activation = 'always'; gyro_sensitivity = 24.0 } -Force
            }
            [void](Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $cfg)
            $boot2 = Invoke-QaApi -App $app -Path '/api/bootstrap'
            Assert-Qa -Name 'config_feedback_roundtrip_off' -Condition ([string]$boot2.config.app.gamepad_feedback -eq 'off') -Detail ("value=" + $boot2.config.app.gamepad_feedback) -Severity 'moderate' -Category 'ui'
            $desk2 = @($boot2.config.profiles | Where-Object { $_.id -eq 'desktop' })[0]
            $pgOk = ($null -ne $desk2 -and $null -ne $desk2.gyro -and $desk2.gyro.gyro_enabled -eq $true -and [string]$desk2.gyro.gyro_activation -eq 'always' -and [math]::Abs([double]$desk2.gyro.gyro_sensitivity - 24.0) -lt 0.01)
            Assert-Qa -Name 'profile_gyro_override_roundtrip' -Condition $pgOk -Detail ("profile_gyro=" + ($desk2.gyro | ConvertTo-Json -Compress)) -Severity 'moderate' -Category 'ui'
            $cfg2 = $boot2.config
            $cfg2.app.gamepad_feedback = 'auto'
            $desk3 = @($cfg2.profiles | Where-Object { $_.id -eq 'desktop' })[0]
            if ($desk3 -and ($desk3.PSObject.Properties.Name -contains 'gyro')) { $desk3.PSObject.Properties.Remove('gyro') }
            [void](Invoke-QaApi -App $app -Method 'PUT' -Path '/api/config' -Body $cfg2)
            $boot3 = Invoke-QaApi -App $app -Path '/api/bootstrap'
            Assert-Qa -Name 'config_feedback_roundtrip_auto' -Condition ([string]$boot3.config.app.gamepad_feedback -eq 'auto') -Detail ("value=" + $boot3.config.app.gamepad_feedback) -Severity 'moderate' -Category 'ui'
            $desk4 = @($boot3.config.profiles | Where-Object { $_.id -eq 'desktop' })[0]
            Assert-Qa -Name 'profile_gyro_override_can_be_cleared' -Condition ($null -ne $desk4 -and ($desk4.PSObject.Properties.Name -notcontains 'gyro')) -Detail '' -Severity 'moderate' -Category 'ui'
        }

        # Put the test profile into Simple mode with onboarding dismissed so the
        # headless browser renders the Simple screen (including the gyro card).
        if ($boot) {
            $b4 = Invoke-QaApi -App $app -Path '/api/bootstrap'
            $cfg4 = $b4.config
            $cfg4.app.onboarding = 'done'
            $cfg4.app.ui_mode = 'simple'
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
            $hasGyroCard = ($dom -match 'simple-gyro-card') -and ($dom -match 'gyro-verify') -and ($dom -match 'data-gyro-arrow') -and ($dom -match 'data-gyro-verify-hint')
            $gyroSafeSel = ($dom -match 'value="l3" selected') -or ($dom -match '<option value="l3"[^>]*selected')
            Assert-Qa -Name 'edge_simple_gyro_card_rendered' -Condition $hasGyroCard -Detail ("simple-gyro-card=" + ($dom -match 'simple-gyro-card') + " gyro-verify=" + ($dom -match 'gyro-verify') + " arrow=" + ($dom -match 'data-gyro-arrow')) -Severity 'severe' -Category 'ui'
            Assert-Qa -Name 'edge_gyro_safe_activation_selected' -Condition $gyroSafeSel -Detail '' -Severity 'moderate' -Category 'ui'
        } else {
            Add-QaResult -Name 'edge_headless_ui_rendered' -Ok $true -Severity 'low' -Detail 'Edge not installed; skipped browser DOM check' -Category 'ui' | Out-Null
        }
    }
} catch {
    Assert-Qa -Name 'web_ui_suite_exception' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'ui'
} finally {
    Stop-QaApp $app.Proc
    Remove-QaTemp $app.DataDir
}
[void](Save-QaReport -Path $OutFile)
