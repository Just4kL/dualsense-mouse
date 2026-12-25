param(
    [Parameter(Mandatory = $true)][string]$OutFile,
    [string]$RepoRoot = (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)),
    [string]$Exe = ''
)
. (Join-Path $PSScriptRoot 'common.ps1')
Set-QaSuite 'buttons-smoke'
$repo = (Resolve-Path $RepoRoot).Path
if (-not $Exe) { $Exe = Join-Path $repo 'dist\DualSenseMouse.exe' }

$app = Start-QaApp -Exe $Exe -Tag 'buttons'
try {
    Assert-Qa -Name 'app_started_http_url' -Condition ($app.Port -gt 0) -Detail ("port=" + $app.Port) -Severity 'severe' -Category 'buttons'
    if ($app.Port -gt 0) {
        $boot = Wait-QaUntil -TimeoutSec 15 -Condition { $b = Invoke-QaApi -App $app -Path '/api/bootstrap'; if ($b.version) { $b } else { $null } }
        Assert-Qa -Name 'bootstrap_available' -Condition ($null -ne $boot) -Detail '' -Severity 'severe' -Category 'buttons'
        if ($boot) {
            # Pause/resume is the most important user control: if resume does not
            # restore input the cursor stays blocked (critical by QA scale).
            [void](Invoke-QaApi -App $app -Method 'POST' -Path '/api/enabled' -Body @{ enabled = $false })
            $paused = Wait-QaUntil -TimeoutSec 4 -Condition { $d = Invoke-QaApi -App $app -Path '/api/live'; if ($d.display.enabled -eq $false) { $d } else { $null } }
            Assert-Qa -Name 'pause_input_control' -Condition ($null -ne $paused) -Detail 'enabled=false applied' -Severity 'critical' -Category 'buttons'
            [void](Invoke-QaApi -App $app -Method 'POST' -Path '/api/enabled' -Body @{ enabled = $true })
            $resumed = Wait-QaUntil -TimeoutSec 4 -Condition { $d = Invoke-QaApi -App $app -Path '/api/live'; if ($d.display.enabled -eq $true) { $d } else { $null } }
            Assert-Qa -Name 'resume_input_control' -Condition ($null -ne $resumed) -Detail 'enabled=true restored' -Severity 'critical' -Category 'buttons'

            # Profile selection control.
            $other = @($boot.config.profiles | Where-Object { $_.id -ne 'desktop' -and $_.enabled -ne $false } | Select-Object -First 1)
            if ($other.Count -gt 0) {
                $pid0 = [string]$other[0].id
                # The watcher clears a manual pin when the cursor/foreground target
                # changes (by design). On a busy host that can happen while polling,
                # so re-apply the selection until the live state reflects it (5 s).
                $sel = Wait-QaUntil -TimeoutSec 5 -StepMs 60 -Condition {
                    [void](Invoke-QaApi -App $app -Method 'POST' -Path '/api/profile/active' -Body @{ id = $pid0 })
                    Start-Sleep -Milliseconds 90
                    $d = Invoke-QaApi -App $app -Path '/api/live'
                    if ([string]$d.display.active_profile -eq $pid0 -and $d.display.manual -eq $true) { $d } else { $null }
                }
                Assert-Qa -Name 'profile_select_control' -Condition ($null -ne $sel) -Detail ("profile=" + $pid0) -Severity 'moderate' -Category 'buttons'
                [void](Invoke-QaApi -App $app -Method 'POST' -Path '/api/profile/active' -Body @{ id = $null })
                $auto = Wait-QaUntil -TimeoutSec 5 -Condition { $d = Invoke-QaApi -App $app -Path '/api/live'; if ($d.display.manual -eq $false) { $d } else { $null } }
                Assert-Qa -Name 'profile_auto_control' -Condition ($null -ne $auto) -Detail 'manual=false restored' -Severity 'moderate' -Category 'buttons'
            }

            # Anti-cheat safety control via dev hook: must latch and clear.
            [void](Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/anticheat' -Body @{ name = 'EasyAntiCheat'; active = $true; source = 'qa' })
            $acOn = Wait-QaUntil -TimeoutSec 6 -Condition { $d = Invoke-QaApi -App $app -Path '/api/live'; if ($d.display.anti_cheat.active -eq $true) { $d } else { $null } }
            Assert-Qa -Name 'anticheat_detected_latches' -Condition ($null -ne $acOn) -Detail '' -Severity 'severe' -Category 'buttons'
            [void](Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/anticheat' -Body @{ active = $false })
            # The safety switch deliberately holds CLEAR_HOLD_MS=10s and needs
            # 3 clean scans (2s cadence), so allow up to 25s for release.
            $acOff = Wait-QaUntil -TimeoutSec 25 -Condition { $d = Invoke-QaApi -App $app -Path '/api/live'; if ($d.display.anti_cheat.active -eq $false) { $d } else { $null } }
            Assert-Qa -Name 'anticheat_clear_restores_input' -Condition ($null -ne $acOff) -Detail '' -Severity 'critical' -Category 'buttons'
        }

        # Thread watchdog: a stale heartbeat means a hung thread (critical).
        Start-Sleep -Seconds 2
        $rep = Invoke-QaApi -App $app -Path '/api/reports'
        $w = $rep.watchdog
        $ages = @($w.main_age_ms, $w.engine_age_ms, $w.hid_age_ms, $w.watcher_age_ms, $w.ext_host_age_ms)
        $maxAge = ($ages | Measure-Object -Maximum).Maximum
        Assert-Qa -Name 'watchdog_threads_responsive' -Condition ($maxAge -lt 3000 -and $w.running -eq $true) -Detail ("max_age_ms=" + $maxAge) -Severity 'critical' -Category 'buttons'
        $alive = -not $app.Proc.HasExited
        Assert-Qa -Name 'app_process_alive_after_controls' -Condition $alive -Detail ("pid=" + $app.Proc.Id) -Severity 'critical' -Category 'buttons'
    }
} catch {
    Assert-Qa -Name 'buttons_suite_exception' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'buttons'
} finally {
    Stop-QaApp $app.Proc
    Remove-QaTemp $app.DataDir
}
[void](Save-QaReport -Path $OutFile)
