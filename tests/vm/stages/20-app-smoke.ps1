Set-QaSuite 'vm-app-buttons'

# Local mock GitHub Issues endpoint for the error-reporter smoke (offline VM).
$mockPort = 47831
$mockDir = Join-Path $testDir 'mock-reporter'
New-Item -ItemType Directory -Force -Path $mockDir | Out-Null
$script:mockReqFile = Join-Path $mockDir 'request.bin'
Remove-Item -LiteralPath $script:mockReqFile -ErrorAction SilentlyContinue
$script:mockJob = Start-Job -ArgumentList $mockPort, $script:mockReqFile -ScriptBlock {
    param($Port, $Out)
    $listener = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, $Port)
    $listener.Start()
    try {
        $client = $listener.AcceptTcpClient()
        $client.ReceiveTimeout = 8000
        $stream = $client.GetStream()
        $ms = New-Object System.IO.MemoryStream
        $buf = New-Object byte[] 4096
        $headerEnd = -1; $contentLen = 0
        while ($true) {
            $n = $stream.Read($buf, 0, $buf.Length)
            if ($n -le 0) { break }
            $ms.Write($buf, 0, $n)
            $arr = $ms.ToArray()
            if ($headerEnd -lt 0) {
                $text = [Text.Encoding]::ASCII.GetString($arr)
                $idx = $text.IndexOf("`r`n`r`n")
                if ($idx -ge 0) {
                    $headerEnd = $idx + 4
                    if ($text -match '(?im)^Content-Length:\s*(\d+)') { $contentLen = [int]$Matches[1] }
                }
            }
            if ($headerEnd -ge 0 -and $arr.Length -ge ($headerEnd + $contentLen)) { break }
        }
        [IO.File]::WriteAllBytes($Out, $ms.ToArray())
        $body = '{"html_url":"http://127.0.0.1/mock/issues/1","number":1}'
        $resp = "HTTP/1.1 201 Created`r`nContent-Type: application/json`r`nContent-Length: $($body.Length)`r`nConnection: close`r`n`r`n$body"
        $bytes = [Text.Encoding]::UTF8.GetBytes($resp)
        $stream.Write($bytes, 0, $bytes.Length)
        $stream.Flush()
        $client.Close()
    } catch {
        [IO.File]::WriteAllText(($Out + '.err'), $_.Exception.Message)
    } finally {
        $listener.Stop()
    }
}
Start-Sleep -Milliseconds 1000

# The stage-10 upgrade test temporarily creates HKCU\...\Run (AUTOSTART=1)
# while the logon shell is still processing startup entries; the shell can
# auto-start the installed app after stage 10's cleanup and hold the global
# single-instance mutex (the test instance would then just open the browser
# UI of the auto-started instance and never write DSM_TEST_URL_FILE). Stop any
# such instance right before launching our own.
Get-Process -Name 'DualSenseMouse' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 900
$appData = Join-Path $testDir 'appdata'
$urlFile = Join-Path $testDir 'url.txt'
Remove-Item -LiteralPath $urlFile -ErrorAction SilentlyContinue
$env:DUALSENSE_MOUSE_DATA = $appData
$env:DUALSENSE_MOUSE_EXTENSIONS = Join-Path $testDir 'extensions'
$env:DSM_TEST_HOOKS = '1'
$env:DSM_TEST_URL_FILE = $urlFile
$env:DSM_REPORTER_ENDPOINT = "http://127.0.0.1:$mockPort/repos/Just4kL/dualsense-mouse/issues"
$env:DSM_REPORTER_TOKEN = 'qa-secret-token'
$app = Start-Process -FilePath $appExe -ArgumentList '--tray', '--no-shortcuts' -WorkingDirectory $installDir -PassThru
$urlLine = ''
for ($i = 0; $i -lt 100; $i++) {
    Start-Sleep -Milliseconds 200
    if (Test-Path -LiteralPath $urlFile) {
        $urlLine = (Get-Content -LiteralPath $urlFile -Raw).Trim()
        if ($urlLine) { break }
    }
}
Assert 'app_started_http_url' ($urlLine -match '^http://127\.0\.0\.1:(\d+)/#t=([0-9a-f]{64})$') 'url with ephemeral token captured' 'severe'
$appPort = 0; $appToken = ''
if ($urlLine -match '^http://127\.0\.0\.1:(\d+)/#t=([0-9a-f]{64})$') { $appPort = [int]$Matches[1]; $appToken = $Matches[2] }
$baseUrl = 'http://127.0.0.1:' + $appPort
$headers = @{ 'X-DSM-Token' = $appToken }
$boot = $null
for ($i = 0; $i -lt 60; $i++) {
    try { $boot = Invoke-Api 'GET' '/api/bootstrap'; if ($boot) { break } } catch { Start-Sleep -Milliseconds 250 }
}
Assert 'app_bootstrap' ($null -ne $boot) '' 'severe'
if ($boot) {
    Assert 'app_version_matches_manifest' ([string]$boot.version -eq $version) ("version=" + $boot.version + " expected=" + $version) 'severe'
    Assert 'app_version_label_beta' ([string]$boot.version_label -eq 'Бета') ("label=" + $boot.version_label) 'moderate'
    $ext = @($boot.extensions | Where-Object { $_.id -eq 'swipe-keypad' })
    Assert 'extension_swipe_discovered' ($ext.Count -eq 1 -and $ext[0].valid -eq $true -and $ext[0].enabled -eq $false -and $ext[0].version -eq $swipeExtVersion) '' 'severe'
    $sttExt = @($boot.extensions | Where-Object { $_.id -eq 'stt' })
    Assert 'extension_stt_discovered' ($sttExt.Count -eq 1 -and $sttExt[0].valid -eq $true -and $sttExt[0].enabled -eq $false -and $sttExt[0].version -eq $sttExtVersion -and (@($sttExt[0].capabilities) -contains 'input.observe')) '' 'severe'
    $sttMod = @($boot.updates.modules | Where-Object { $_.id -eq 'stt' })
    $sttTitleOk = if ($sttExtName) { $sttMod.Count -eq 1 -and [string]$sttMod[0].title -eq $sttExtName } else { $sttMod.Count -eq 1 -and [string]$sttMod[0].title }
    Assert 'updates_include_stt_module' $sttTitleOk ("title=" + $(if ($sttMod.Count -gt 0) { [string]$sttMod[0].title } else { 'missing' })) 'severe'
    Assert 'updates_pin_optional_by_default' ($boot.updates.security.pin_required -eq $false) ("sec=" + $boot.updates.security.pin_required) 'severe'
    Assert 'auto_update_default_off' ($boot.config.app.auto_update -eq $false -and $boot.updates.auto_update -eq $false) ("config=" + $boot.config.app.auto_update + " updates=" + $boot.updates.auto_update) 'severe'
    Assert 'update_pin_required_default_off' ($boot.config.app.update_pin_required -eq $false) ("value=" + $boot.config.app.update_pin_required) 'severe'
    Assert 'updates_queue_empty_initially' ([int]$boot.updates.queued -eq 0) ("queued=" + $boot.updates.queued) 'moderate'
    Assert 'battery_health_defaults_in_vm' ($null -ne $boot.battery_health -and $boot.battery_health.supported -eq $true -and [string]$boot.battery_health.residual_status -eq 'not_measured' -and [int]$boot.battery_health.measurements_count -eq 0 -and [string]$boot.battery_health.recommendation.level -eq 'insufficient' -and [double]$boot.battery_health.stats.cycles_estimate -eq 0) '' 'moderate'
    Assert 'ui_effects_default_auto_in_vm' ([string]$boot.config.app.ui_effects -eq 'auto') ("value=" + $boot.config.app.ui_effects) 'moderate'
    Assert 'ui_effect_theme_default_auto_in_vm' ([string]$boot.config.app.ui_effect_theme -eq 'auto') ("value=" + $boot.config.app.ui_effect_theme) 'moderate'
    Assert 'ui_steam_wallpaper_default_off_in_vm' ($boot.config.app.ui_steam_wallpaper -eq $false) ("value=" + $boot.config.app.ui_steam_wallpaper) 'moderate'
    Assert 'rc97_clock_palette_default_auto_in_vm' ([string]$boot.config.app.clock_palette -eq 'auto') ("value=" + $boot.config.app.clock_palette) 'moderate'
    try {
        $steamOffVm = Invoke-Api 'GET' '/api/steam/recent'
        Assert 'steam_recent_disabled_in_vm' ($steamOffVm.ok -eq $true -and $steamOffVm.steam.enabled -eq $false -and $null -eq $steamOffVm.steam.wallpaper) ("enabled=" + $steamOffVm.steam.enabled) 'moderate'
        $batHistVm = Invoke-Api 'GET' '/api/battery/history'
        Assert 'battery_history_endpoint_in_vm' ($batHistVm.ok -eq $true -and $null -ne $batHistVm.history -and ($boot.battery_health.PSObject.Properties.Name -contains 'reminder') -and ($boot.battery_health.PSObject.Properties.Name -contains 'trend')) ("count=" + $batHistVm.history.count) 'moderate'
    } catch { Assert 'rc4_vm_api_checks' $false ($_.Exception.Message) 'moderate' }
    Assert 'license_status_defaults_in_vm' ($null -ne $boot.license -and $boot.license.gating_enabled -eq $false -and [string]$boot.license.source -eq 'none' -and $boot.license.active -eq $false) '' 'moderate'
    Assert 'hide_pin_from_capture_default_off' ($boot.config.app.hide_pin_from_capture -eq $false -and $boot.updates.hide_pin_from_capture -eq $false) ("config=" + $boot.config.app.hide_pin_from_capture + " updates=" + $boot.updates.hide_pin_from_capture) 'moderate'
    Assert 'updates_pin_not_configured_initially' ($boot.updates.security.pin_configured -eq $false) '' 'moderate'
    Assert 'gamepad_feedback_default_auto' ([string]$boot.config.app.gamepad_feedback -eq 'auto') ("value=" + $boot.config.app.gamepad_feedback) 'moderate'
    Assert 'energy_saver_default_on' ($boot.config.app.energy_saver -eq $true) ("value=" + $boot.config.app.energy_saver) 'moderate'
    Assert 'game_haptics_default_off' ($boot.config.app.game_haptics.enabled -eq $false -and [int]$boot.config.app.game_haptics.port -eq 5300 -and $boot.config.app.game_haptics.rumble -eq $true -and $boot.config.app.game_haptics.triggers -eq $true -and $boot.config.app.game_haptics.gear_pulse -eq $true) ("gh=" + ($boot.config.app.game_haptics | ConvertTo-Json -Compress)) 'moderate'
    Assert 'gyro_aim_default_off' ($boot.config.base.gyro_enabled -eq $false) ("value=" + $boot.config.base.gyro_enabled) 'severe'
    Assert 'gyro_default_activation_safe_l3' ([string]$boot.config.base.gyro_activation -eq 'l3') ("value=" + $boot.config.base.gyro_activation) 'moderate'
    Assert 'bootstrap_reports_status' ($null -ne $boot.reports -and $boot.reports.token_configured -eq $true) '' 'moderate'
    Assert 'display_controller_fields' ($boot.display.PSObject.Properties.Name -contains 'controller_name' -and $boot.display.PSObject.Properties.Name -contains 'controller_kind') ("name=" + $boot.display.controller_name) 'moderate'
    try {
        $cfg = $boot.config
        $cfg.app.gamepad_feedback = 'off'
        $cfg.app.auto_update = $false
        $cfg.app.energy_saver = $false
        $cfg.app.game_haptics.enabled = $true
        $cfg.app.game_haptics.port = 5312
        $cfg.app.game_haptics.rumble = $false
        $cfg.app.game_haptics.triggers = $true
        $cfg.app.game_haptics.gear_pulse = $false
        $cfg.base.gyro_enabled = $true
        $cfg.base.gyro_activation = 'l2'
        $cfg.base.gyro_sensitivity = 15.5
        $desk = @($cfg.profiles | Where-Object { $_.id -eq 'desktop' })[0]
        if ($desk) {
            $desk | Add-Member -NotePropertyName gyro -NotePropertyValue @{ gyro_enabled = $true; gyro_activation = 'always'; gyro_sensitivity = 24.0 } -Force
        }
        [void](Invoke-Api 'PUT' '/api/config' $cfg)
        $boot2 = Invoke-Api 'GET' '/api/bootstrap'
        Assert 'gamepad_feedback_roundtrip_off' ([string]$boot2.config.app.gamepad_feedback -eq 'off') ("value=" + $boot2.config.app.gamepad_feedback) 'moderate'
        $ghVm = $boot2.config.app.game_haptics
        Assert 'energy_and_game_haptics_roundtrip' ($boot2.config.app.energy_saver -eq $false -and $null -ne $ghVm -and $ghVm.enabled -eq $true -and [int]$ghVm.port -eq 5312 -and $ghVm.rumble -eq $false -and $ghVm.triggers -eq $true -and $ghVm.gear_pulse -eq $false) ("energy=" + $boot2.config.app.energy_saver + " gh=" + ($ghVm | ConvertTo-Json -Compress)) 'severe'
        Assert 'gyro_config_roundtrip' ($boot2.config.base.gyro_enabled -eq $true -and [string]$boot2.config.base.gyro_activation -eq 'l2' -and [math]::Abs([double]$boot2.config.base.gyro_sensitivity - 15.5) -lt 0.01) '' 'moderate'
        $desk2 = @($boot2.config.profiles | Where-Object { $_.id -eq 'desktop' })[0]
        Assert 'profile_gyro_override_roundtrip' ($null -ne $desk2 -and $null -ne $desk2.gyro -and $desk2.gyro.gyro_enabled -eq $true -and [string]$desk2.gyro.gyro_activation -eq 'always' -and [math]::Abs([double]$desk2.gyro.gyro_sensitivity - 24.0) -lt 0.01) '' 'moderate'
        $cfg = $boot2.config
        $cfg.app.gamepad_feedback = 'auto'
        $cfg.app.energy_saver = $true
        $cfg.app.game_haptics.enabled = $false
        $cfg.app.game_haptics.port = 5300
        $cfg.app.game_haptics.rumble = $true
        $cfg.app.game_haptics.triggers = $true
        $cfg.app.game_haptics.gear_pulse = $true
        $cfg.base.gyro_enabled = $false
        $cfg.base.gyro_activation = 'l3'
        $cfg.base.gyro_sensitivity = 12.0
        $desk3 = @($cfg.profiles | Where-Object { $_.id -eq 'desktop' })[0]
        if ($desk3 -and ($desk3.PSObject.Properties.Name -contains 'gyro')) { $desk3.PSObject.Properties.Remove('gyro') }
        [void](Invoke-Api 'PUT' '/api/config' $cfg)
    } catch { Assert 'config_roundtrip_error' $false ($_.Exception.Message) 'moderate' }
    try {
        $live = Invoke-Api 'GET' '/api/live'
        Assert 'live_payload_has_motion_field' ($live.live.PSObject.Properties.Name -contains 'motion') '' 'moderate'
        Assert 'live_payload_has_aim_field' ($live.live.PSObject.Properties.Name -contains 'aim') '' 'moderate'
        Assert 'live_aim_has_direction_fields' ($live.live.aim.PSObject.Properties.Name -contains 'vx_dps' -and $live.live.aim.PSObject.Properties.Name -contains 'vy_dps') '' 'moderate'
        $eLive = $live.live.energy
        Assert 'live_energy_fields_and_thresholds' ($null -ne $eLive -and $eLive.enabled -eq $true -and $eLive.PSObject.Properties.Name -contains 'level' -and $eLive.PSObject.Properties.Name -contains 'idle_secs' -and @($eLive.thresholds).Count -eq 3 -and [int]$eLive.thresholds[0] -eq 60 -and [int]$eLive.thresholds[1] -eq 300 -and [int]$eLive.thresholds[2] -eq 1800) ("energy=" + ($eLive | ConvertTo-Json -Compress)) 'severe'
        $gLive = $live.live.game_haptics
        Assert 'live_game_haptics_fields' ($null -ne $gLive -and $gLive.PSObject.Properties.Name -contains 'active' -and $gLive.PSObject.Properties.Name -contains 'packets' -and $gLive.PSObject.Properties.Name -contains 'listening' -and $gLive.PSObject.Properties.Name -contains 'gear') ("gh=" + ($gLive | ConvertTo-Json -Compress)) 'severe'
    } catch { Assert 'live_payload_has_motion_field' $false ($_.Exception.Message) 'moderate' }
    try {
        # Synthetic Forza Horizon Data Out packet drives live.game_haptics in the VM.
        $cfgGh = (Invoke-Api 'GET' '/api/bootstrap').config
        $cfgGh.app.game_haptics.enabled = $true
        $cfgGh.app.game_haptics.port = 5392
        $cfgGh.app.game_haptics.rumble = $true
        $cfgGh.app.game_haptics.triggers = $true
        $cfgGh.app.game_haptics.gear_pulse = $true
        [void](Invoke-Api 'PUT' '/api/config' $cfgGh)
        $ghListen = $null
        for ($i = 0; $i -lt 30; $i++) {
            $lv = Invoke-Api 'GET' '/api/live'
            if ($lv.live.game_haptics.enabled -eq $true -and $lv.live.game_haptics.listening -eq $true -and [int]$lv.live.game_haptics.port -eq 5392) { $ghListen = $lv; break }
            Start-Sleep -Milliseconds 150
        }
        Assert 'game_haptics_listens_in_vm' ($null -ne $ghListen) '' 'severe'
        $pkt = New-Object byte[] 324
        [BitConverter]::GetBytes([int]1).CopyTo($pkt, 0)
        [BitConverter]::GetBytes([single]8000.0).CopyTo($pkt, 8)
        [BitConverter]::GetBytes([single]900.0).CopyTo($pkt, 12)
        [BitConverter]::GetBytes([single]6000.0).CopyTo($pkt, 16)
        [BitConverter]::GetBytes([single]30.0).CopyTo($pkt, 244 + 12)
        [BitConverter]::GetBytes([single]60000.0).CopyTo($pkt, 244 + 32)
        $pkt[244 + 71] = 200; $pkt[244 + 72] = 20; $pkt[244 + 75] = 3
        $udp = New-Object System.Net.Sockets.UdpClient
        try { for ($i = 0; $i -lt 18; $i++) { [void]$udp.Send($pkt, $pkt.Length, '127.0.0.1', 5392); Start-Sleep -Milliseconds 45 } } finally { $udp.Close() }
        $lvGh = Invoke-Api 'GET' '/api/live'
        $ghV = $lvGh.live.game_haptics
        Assert 'forza_udp_telemetry_drives_game_haptics' ($ghV.enabled -eq $true -and [int]$ghV.packets -ge 15 -and $ghV.active -eq $true -and [math]::Abs([double]$ghV.speed_kmh - 108.0) -lt 1.5 -and [int]$ghV.gear -eq 3 -and [int]$ghV.rpm -ge 5900 -and ([int]$ghV.rumble_left -gt 0 -or [int]$ghV.rumble_right -gt 0)) ("gh=" + ($ghV | ConvertTo-Json -Compress)) 'severe'
        $cfgGhOff = (Invoke-Api 'GET' '/api/bootstrap').config
        $cfgGhOff.app.game_haptics.enabled = $false
        $cfgGhOff.app.game_haptics.port = 5300
        [void](Invoke-Api 'PUT' '/api/config' $cfgGhOff)
    } catch { Assert 'game_haptics_vm_exception' $false ($_.Exception.Message) 'severe' }
    try {
        [void](Invoke-Api 'POST' '/api/extensions/toggle' @{ id = 'swipe-keypad'; enabled = $true })
        $extRun = Wait-ApiUntil { $d = Invoke-Api 'GET' '/api/extensions'; $e = @($d.extensions | Where-Object { $_.id -eq 'swipe-keypad' }); if ($e.Count -eq 1 -and $e[0].valid -eq $true -and $e[0].running -eq $true -and $null -eq $e[0].error) { $d } else { $null } } 12
        Assert 'extension_swipe_runs_api2' ($null -ne $extRun) '' 'severe'
        [void](Invoke-Api 'POST' '/api/dev/pad' @{ ttl_ms = 4000; gyro = @(111, -222, 333); accel = @(-444, 555, -666); sensor_timestamp = 123456789 })
        $motionLive = Wait-ApiUntil { $d = Invoke-Api 'GET' '/api/live'; $m = $d.live.motion; if ($m -and $m.gyro[0] -eq 111 -and $m.gyro[1] -eq -222 -and $m.gyro[2] -eq 333 -and $m.accel[0] -eq -444 -and $m.timestamp -eq 123456789) { $d } else { $null } } 6
        Assert 'dev_pad_gyro_motion_in_live' ($null -ne $motionLive) '' 'moderate'
        Start-Sleep -Milliseconds 700
        $extAfter = Invoke-Api 'GET' '/api/extensions'
        $e2 = @($extAfter.extensions | Where-Object { $_.id -eq 'swipe-keypad' })
        Assert 'extension_alive_with_gyro_data' ($e2.Count -eq 1 -and $e2[0].running -eq $true -and $null -eq $e2[0].error -and -not $app.HasExited) '' 'severe'
        [void](Invoke-Api 'POST' '/api/dev/pad' @{ clear = $true })
        [void](Invoke-Api 'POST' '/api/extensions/toggle' @{ id = 'swipe-keypad'; enabled = $false })
    } catch { Assert 'extension_gyro_smoke_exception' $false ($_.Exception.Message) 'moderate' }
    try {
        $sttExe = Join-Path $testDir 'extensions\stt\stt.exe'
        $sttSelf = & $sttExe --selftest 2>&1 | Out-String
        Assert 'stt_selftest_in_vm' ($LASTEXITCODE -eq 0 -and $sttSelf -match 'STT SELFTEST PASS' -and $sttSelf -match ('version=' + [regex]::Escape($sttExtVersion)) -and $sttSelf -match 'tinyasr') $sttSelf.Trim() 'severe'
        $sttVer = & $sttExe --version 2>&1 | Out-String
        Assert 'stt_version_matches_manifest_in_vm' ($LASTEXITCODE -eq 0 -and $sttVer -match ('Voice Input \(STT\) ' + [regex]::Escape($sttExtVersion) + ' ')) $sttVer.Trim() 'severe'
        $vmRouteDir = Join-Path $testDir 'stt-route-data'
        New-Item -ItemType Directory -Force -Path (Join-Path $vmRouteDir 'stt') | Out-Null
        $vmRouteCfg = @{
            language = 'en'; voice_mode = 'auto'; dry_run = $false; shell_enabled = $false; volume_step = 10
            app_aliases = @{ tanki = 'tanki.exe' }
            custom_commands = @(
                @{ phrases = @('run cleanup'); type = 'powershell'; target = 'Write-Output test' },
                @{ phrases = @('run hidden'); type = 'cmd'; target = 'echo hi'; confirm = $false }
            )
        } | ConvertTo-Json -Depth 6
        [IO.File]::WriteAllText((Join-Path $vmRouteDir 'stt\config.json'), $vmRouteCfg, (New-Object System.Text.UTF8Encoding($false)))
        $vmVol = (& $sttExe --route-command 'Jarvis, volume up' --data-dir $vmRouteDir 2>&1 | Out-String) | ConvertFrom-Json
        Assert 'stt_route_volume_dry_run_in_vm' ($vmVol.dry_run -eq $true -and $vmVol.outcomes[0].kind -eq 'done' -and [string]$vmVol.outcomes[0].subtitle -match 'Volume up 10%') ($vmVol | ConvertTo-Json -Compress -Depth 6) 'severe'
        $vmNoWake = (& $sttExe --route-command 'volume up' --data-dir $vmRouteDir 2>&1 | Out-String) | ConvertFrom-Json
        Assert 'stt_route_no_wake_default_in_vm' ($vmNoWake.dry_run -eq $true -and $vmNoWake.outcomes[0].kind -eq 'done' -and [string]$vmNoWake.outcomes[0].subtitle -match 'Volume up 10%') ($vmNoWake | ConvertTo-Json -Compress -Depth 6) 'severe'
        $vmRouteCfgStrict = Get-Content (Join-Path $vmRouteDir 'stt\config.json') -Raw -Encoding UTF8 | ConvertFrom-Json
        $vmRouteCfgStrict | Add-Member -NotePropertyName wake_word_required -NotePropertyValue $true -Force
        [IO.File]::WriteAllText((Join-Path $vmRouteDir 'stt\config.json'), ($vmRouteCfgStrict | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
        $vmWake = (& $sttExe --route-command 'volume up' --data-dir $vmRouteDir 2>&1 | Out-String) | ConvertFrom-Json
        Assert 'stt_route_wake_guard_when_required_in_vm' ($vmWake.outcomes[0].kind -eq 'hint' -and [string]$vmWake.outcomes[0].subtitle -match 'Jarvis') ($vmWake | ConvertTo-Json -Compress -Depth 6) 'severe'
        $vmRouteCfgStrict.wake_word_required = $false
        [IO.File]::WriteAllText((Join-Path $vmRouteDir 'stt\config.json'), ($vmRouteCfgStrict | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
        $vmAlias = (& $sttExe --route-command 'Jarvis, launch tanki' --data-dir $vmRouteDir 2>&1 | Out-String) | ConvertFrom-Json
        Assert 'stt_route_app_alias_in_vm' ($vmAlias.outcomes[0].kind -eq 'done' -and [string]$vmAlias.outcomes[0].subtitle -match 'tanki') ($vmAlias | ConvertTo-Json -Compress -Depth 6) 'severe'
        $vmShellOff = (& $sttExe --route-command 'Jarvis, run cleanup' --data-dir $vmRouteDir 2>&1 | Out-String) | ConvertFrom-Json
        Assert 'stt_route_shell_off_in_vm' ($vmShellOff.outcomes[0].kind -eq 'error' -and [string]$vmShellOff.outcomes[0].title -match 'disabled') ($vmShellOff | ConvertTo-Json -Compress -Depth 6) 'severe'
        $vmRouteCfgOn = Get-Content (Join-Path $vmRouteDir 'stt\config.json') -Raw -Encoding UTF8 | ConvertFrom-Json
        $vmRouteCfgOn.shell_enabled = $true; $vmRouteCfgOn.dry_run = $true
        [IO.File]::WriteAllText((Join-Path $vmRouteDir 'stt\config.json'), ($vmRouteCfgOn | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
        $vmShellOn = (& $sttExe --route-command 'Jarvis, run cleanup' --route-confirm --data-dir $vmRouteDir 2>&1 | Out-String) | ConvertFrom-Json
        Assert 'stt_route_shell_confirm_in_vm' ((@($vmShellOn.outcomes)[0].kind -eq 'prompt') -and (@($vmShellOn.outcomes)[1].kind -eq 'done') -and ([string]@($vmShellOn.outcomes)[1].subtitle -match 'PowerShell') -and $vmShellOn.dry_run -eq $true) ($vmShellOn | ConvertTo-Json -Compress -Depth 6) 'severe'
        $vmShellHidden = (& $sttExe --route-command 'Jarvis, run hidden' --route-confirm --data-dir $vmRouteDir 2>&1 | Out-String) | ConvertFrom-Json
        $vmHiddenOk = (@($vmShellHidden.outcomes).Count -eq 2 -and @($vmShellHidden.outcomes)[0].kind -eq 'prompt' -and @($vmShellHidden.outcomes)[1].kind -eq 'done' -and [string]@($vmShellHidden.outcomes)[1].subtitle -match 'cmd')
        Assert 'stt_route_shell_confirm_not_bypassable_in_vm' $vmHiddenOk ($vmShellHidden | ConvertTo-Json -Compress -Depth 6) 'severe'
        $vmNight = (& $sttExe --route-command 'Jarvis, alarm at 12 am' --data-dir $vmRouteDir 2>&1 | Out-String) | ConvertFrom-Json
        Assert 'stt_route_alarm_midnight_in_vm' ($vmNight.outcomes[0].kind -eq 'done' -and [string]$vmNight.outcomes[0].subtitle -match '00:00') ($vmNight | ConvertTo-Json -Compress -Depth 6) 'severe'
        $vmBadTime = (& $sttExe --route-command 'Jarvis, alarm at 7 90' --data-dir $vmRouteDir 2>&1 | Out-String) | ConvertFrom-Json
        Assert 'stt_route_alarm_invalid_minutes_in_vm' ($vmBadTime.outcomes[0].kind -eq 'error' -and [string]$vmBadTime.outcomes[0].title -match 'Invalid value') ($vmBadTime | ConvertTo-Json -Compress -Depth 6) 'severe'
        $sttMic = & $sttExe --mic-test 250 2>&1 | Out-String
        $sttMicCode = $LASTEXITCODE
        Assert 'stt_mic_absent_clean_error' (($sttMicCode -eq 0 -and $sttMic -match 'MIC OK:') -or ($sttMicCode -eq 5 -and $sttMic -match 'MIC ERROR')) ("exit=" + $sttMicCode + " out=" + $sttMic.Trim()) 'moderate'
        $sttCfg0 = Invoke-Api 'GET' '/api/stt/config'
        Assert 'stt_api_config_defaults_in_vm' ($sttCfg0.ok -eq $true -and [string]$sttCfg0.config.language -eq 'auto' -and [string]$sttCfg0.config.voice_mode -eq 'auto' -and [string]$sttCfg0.config.wake_word -eq 'jarvis' -and $sttCfg0.config.wake_word_required -eq $false -and $sttCfg0.config.shell_enabled -eq $false) ($sttCfg0.config | ConvertTo-Json -Compress) 'severe'
        $sttPut1 = Invoke-Api 'PUT' '/api/stt/config' @{ language = 'en'; voice_mode = 'commands'; wake_word_required = $true; dry_run = $true; shell_enabled = $true; volume_step = 25 }
        Assert 'stt_api_config_roundtrip_in_vm' ($sttPut1.ok -eq $true -and [string]$sttPut1.config.language -eq 'en' -and [string]$sttPut1.config.voice_mode -eq 'commands' -and $sttPut1.config.wake_word_required -eq $true -and $sttPut1.config.dry_run -eq $true -and $sttPut1.config.shell_enabled -eq $true -and [int]$sttPut1.config.volume_step -eq 25) ($sttPut1.config | ConvertTo-Json -Compress) 'severe'
        [void](Invoke-Api 'POST' '/api/extensions/toggle' @{ id = 'stt'; enabled = $true })
        $sttRun = Wait-ApiUntil { $d = Invoke-Api 'GET' '/api/extensions'; $x = @($d.extensions | Where-Object { $_.id -eq 'stt' }); if ($x.Count -eq 1 -and $x[0].valid -eq $true -and $x[0].running -eq $true -and $null -eq $x[0].error) { $d } else { $null } } 12
        Assert 'extension_stt_runs_in_vm' ($null -ne $sttRun) '' 'severe'
        Start-Sleep -Milliseconds 500
        $sttAfter = Invoke-Api 'GET' '/api/extensions'
        $sx = @($sttAfter.extensions | Where-Object { $_.id -eq 'stt' })
        Assert 'extension_stt_alive_without_mic' ($sx.Count -eq 1 -and $sx[0].running -eq $true -and -not $app.HasExited) '' 'severe'
        $sttPut2 = Invoke-Api 'PUT' '/api/stt/config' @{ language = 'ru'; voice_mode = 'auto'; wake_word_required = $false; dry_run = $false; shell_enabled = $false; volume_step = 10 }
        Assert 'stt_api_config_restart_in_vm' ($sttPut2.ok -eq $true -and $sttPut2.restarted -eq $true -and [string]$sttPut2.config.language -eq 'ru' -and [string]$sttPut2.config.voice_mode -eq 'auto' -and $sttPut2.config.wake_word_required -eq $false) ("restarted=" + $sttPut2.restarted + " cfg=" + ($sttPut2.config | ConvertTo-Json -Compress)) 'severe'
        $sttRun2 = Wait-ApiUntil { $d = Invoke-Api 'GET' '/api/extensions'; $z = @($d.extensions | Where-Object { $_.id -eq 'stt' }); if ($z.Count -eq 1 -and $z[0].running -eq $true -and $null -eq $z[0].error) { $d } else { $null } } 15
        Assert 'extension_stt_running_after_config_restart_in_vm' ($null -ne $sttRun2 -and -not $app.HasExited) '' 'severe'
        Assert 'extension_stt_observes_input_readonly' ($sx.Count -eq 1 -and (@($sx[0].capabilities) -contains 'input.observe') -and (@($sx[0].capabilities) -notcontains 'input.capture')) ("caps=" + (@($sx[0].capabilities) -join ',')) 'severe'
        [void](Invoke-Api 'POST' '/api/extensions/toggle' @{ id = 'stt'; enabled = $false })
    } catch { Assert 'extension_stt_smoke_exception' $false ($_.Exception.Message) 'moderate' }
}

# Pause/resume buttons via API (dry input already off in tray? enabled flag still toggles).
try {
    [void](Invoke-Api 'POST' '/api/enabled' @{ enabled = $false })
    $paused = Wait-ApiUntil { $d = Invoke-Api 'GET' '/api/live'; if ($d.display.enabled -eq $false) { $d } else { $null } } 6
    Assert 'pause_input_control' ($null -ne $paused) '' 'critical'
    [void](Invoke-Api 'POST' '/api/enabled' @{ enabled = $true })
    $resumed = Wait-ApiUntil { $d = Invoke-Api 'GET' '/api/live'; if ($d.display.enabled -eq $true) { $d } else { $null } } 6
    Assert 'resume_input_control' ($null -ne $resumed) '' 'critical'
} catch { Assert 'pause_resume_exception' $false ($_.Exception.Message) 'critical' }

# Anti-cheat safety switch: latch and clear (clear hold is 10s + 3 scans).
try {
    [void](Invoke-Api 'POST' '/api/dev/anticheat' @{ name = 'EasyAntiCheat'; active = $true; source = 'qa' })
    $acOn = Wait-ApiUntil { $d = Invoke-Api 'GET' '/api/live'; if ($d.display.anti_cheat.active -eq $true) { $d } else { $null } } 8
    Assert 'anticheat_detected_latches' ($null -ne $acOn) '' 'severe'
    [void](Invoke-Api 'POST' '/api/dev/anticheat' @{ active = $false })
    $acOff = Wait-ApiUntil { $d = Invoke-Api 'GET' '/api/live'; if ($d.display.anti_cheat.active -eq $false) { $d } else { $null } } 25
    Assert 'anticheat_clear_restores_input' ($null -ne $acOff) '' 'critical'
} catch { Assert 'anticheat_smoke_exception' $false ($_.Exception.Message) 'critical' }

# Watchdog: all critical threads must keep beating (critical hang if stale).
Start-Sleep -Seconds 2
try {
    $rep = Invoke-Api 'GET' '/api/reports'
    $w = $rep.watchdog
    $ages = @($w.main_age_ms, $w.engine_age_ms, $w.hid_age_ms, $w.watcher_age_ms, $w.ext_host_age_ms)
    $maxAge = ($ages | Measure-Object -Maximum).Maximum
    Assert 'watchdog_threads_responsive' ($maxAge -lt 3000 -and $w.running -eq $true) ("max_age_ms=" + $maxAge) 'critical'
    Assert 'app_process_alive_after_controls' (-not $app.HasExited) ("pid=" + $app.Id) 'critical'
} catch { Assert 'watchdog_smoke_exception' $false ($_.Exception.Message) 'critical' }
