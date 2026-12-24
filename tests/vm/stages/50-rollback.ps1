Set-QaSuite 'vm-rollback'

# Failed app update rollback: a detached helper backs up the installed files,
# msiexec fails on a corrupt MSI, the helper restores the old files with
# SHA-256 verification, relaunches the app and records the rollback.
try {
    # The old app must not be running (in a real update the parent exits first).
    Get-Process -Name 'DualSenseMouse' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 700
    $rbDir = Join-Path $appData 'updates\app-rollback-test'
    New-Item -ItemType Directory -Force -Path $rbDir | Out-Null
    $rbHelper = Join-Path $rbDir 'dsm-update-helper.exe'
    Copy-Item -LiteralPath $appExe -Destination $rbHelper -Force
    $badMsi = Join-Path $rbDir 'bad-9.9.9.msi'
    [IO.File]::WriteAllBytes($badMsi, [Text.Encoding]::ASCII.GetBytes('not a valid msi package'))
    $badHash = (Get-FileHash -LiteralPath $badMsi -Algorithm SHA256).Hash.ToLowerInvariant()
    $badSize = (Get-Item -LiteralPath $badMsi).Length
    $dp = Start-Process -FilePath "$env:WINDIR\System32\cmd.exe" -ArgumentList @('/c', 'exit', '0') -PassThru -WindowStyle Hidden
    [void]$dp.WaitForExit(5000)
    $job = [ordered]@{
        schema = 1; msi = $badMsi; sha256 = $badHash; size = [int64]$badSize
        parent_pid = $dp.Id; open_ui = $false; autostart = $false; tray = $true
        from_version = '0.2.10-beta-rc2'; target_version = '9.9.9'
    }
    $jobPath = Join-Path $rbDir 'update-job.json'
    [IO.File]::WriteAllText($jobPath, ($job | ConvertTo-Json -Compress), [Text.UTF8Encoding]::new($false))
    $beforeHash = (Get-FileHash -LiteralPath (Join-Path $installDir 'DualSenseMouse.exe') -Algorithm SHA256).Hash.ToLowerInvariant()
    $hp = Start-Process -FilePath $rbHelper -ArgumentList @('--apply-update', ('"' + $jobPath + '"')) -PassThru -WindowStyle Hidden
    $rbExited = $hp.WaitForExit(45000)
    if (-not $rbExited) { try { $hp.Kill() } catch {} }
    $rbCode = if ($rbExited) { $hp.ExitCode } else { -999 }
    Assert 'rollback_helper_exits_nonzero' ($rbExited -and $rbCode -ne 0) ("exited=" + $rbExited + " code=" + $rbCode) 'severe'
    $afterHash = (Get-FileHash -LiteralPath (Join-Path $installDir 'DualSenseMouse.exe') -Algorithm SHA256).Hash.ToLowerInvariant()
    Assert 'rollback_installed_files_unchanged' ($afterHash -eq $beforeHash) '' 'severe'
    $resultPath = Join-Path $appData 'updates\last-update-result.json'
    $res = $null
    if (Test-Path -LiteralPath $resultPath) {
        try { $res = Get-Content -LiteralPath $resultPath -Raw -Encoding UTF8 | ConvertFrom-Json } catch {}
    }
    $resOk = ($null -ne $res -and [string]$res.module -eq 'app' -and $res.ok -eq $false -and $res.rolled_back -eq $true -and [string]$res.from_version -eq '0.2.10-beta-rc2' -and [string]$res.to_version -eq '9.9.9')
    $resDetail = if ($res) { "ok=" + $res.ok + " rolled_back=" + $res.rolled_back + " from=" + $res.from_version + " to=" + $res.to_version } else { 'no result file' }
    Assert 'rollback_result_written' $resOk $resDetail 'severe'
    Assert 'rollback_transaction_cleared' (-not (Test-Path -LiteralPath (Join-Path $appData 'updates\update-state.json'))) '' 'severe'
    $helperLog = Join-Path $appData 'updates\helper.log'
    $logText = if (Test-Path -LiteralPath $helperLog) { Get-Content -LiteralPath $helperLog -Raw } else { '' }
    Assert 'rollback_helper_log_has_reason' ($logText -match 'msiexec exit' -and $logText -match 'rollback restore OK') '' 'moderate'
    $rbLeft = @(Get-ChildItem -LiteralPath (Join-Path $appData 'updates\rollback') -Directory -ErrorAction SilentlyContinue)
    Assert 'rollback_backup_cleaned' ($rbLeft.Count -eq 0) ("dirs=" + $rbLeft.Count) 'moderate'
    $relaunched = $false
    for ($i = 0; $i -lt 20; $i++) {
        Start-Sleep -Milliseconds 250
        if (@(Get-Process -Name 'DualSenseMouse' -ErrorAction SilentlyContinue).Count -ge 1) { $relaunched = $true; break }
    }
    Assert 'rollback_old_app_relaunched' $relaunched '' 'moderate'
} catch {
    Assert 'rollback_helper_smoke_exception' $false ($_.Exception.Message) 'severe'
}
