Set-QaSuite 'vm-reporter'

$rep0 = Invoke-Api 'GET' '/api/reports'
Assert 'reporter_token_and_dev_endpoint_detected' ($rep0.token_configured -eq $true -and $rep0.dev_endpoint -eq $true -and $rep0.pending -eq 0) ("token=" + $rep0.token_configured + " dev=" + $rep0.dev_endpoint) 'moderate'

$desc = 'Синтетическая ошибка QA; путь C:\Users\Test\secret.txt и токен ghp_abcdefghijklmnopqrstuvwxyz0123456789ABCD не должны попасть в отчёт.'
$payload = @{ kind = 'error'; severity = 'moderate'; title = 'QA smoke: проверка отчёта'; description = $desc }
$q1 = Invoke-Api 'POST' '/api/dev/report' $payload
Assert 'dev_report_enqueued' ($q1.ok -eq $true -and $q1.pending -ge 1) ("pending=" + $q1.pending) 'moderate'
$sent = Wait-ApiUntil { $r = Invoke-Api 'GET' '/api/reports'; if ($r.sent -ge 1 -and $r.pending -eq 0) { $r } else { $null } } 20
Assert 'reporter_sent_to_endpoint' ($null -ne $sent -and [string]$sent.last_issue_url -match '127\.0\.0\.1/mock/issues/1') ("sent=" + $(if ($sent) { $sent.sent } else { 0 })) 'severe'

for ($i = 0; $i -lt 40 -and -not (Test-Path -LiteralPath $script:mockReqFile); $i++) { Start-Sleep -Milliseconds 150 }
Assert 'mock_received_http_request' (Test-Path -LiteralPath $script:mockReqFile) '' 'severe'
if (Test-Path -LiteralPath $script:mockReqFile) {
    $rawReq = [Text.Encoding]::UTF8.GetString([IO.File]::ReadAllBytes($script:mockReqFile))
    $hasPost = $rawReq -match '^POST\s+/repos/Just4kL/dualsense-mouse/issues\s+HTTP/1\.1'
    $hasAuth = $rawReq -match '(?im)^Authorization:\s*Bearer\s+qa-secret-token'
    Assert 'request_is_github_issue_post' ($hasPost -and $hasAuth) '' 'severe'
    $idx = $rawReq.IndexOf("`r`n`r`n")
    $bodyRaw = if ($idx -ge 0) { $rawReq.Substring($idx + 4) } else { '' }
    $issue = $null
    try { $issue = $bodyRaw | ConvertFrom-Json } catch {}
    Assert 'issue_payload_json' ($null -ne $issue -and $issue.title -and $issue.body) '' 'severe'
    if ($issue) {
        $title = [string]$issue.title; $body = [string]$issue.body
        $today = [DateTime]::UtcNow.ToString('yyyy-MM-dd')
        Assert 'issue_title_has_module_version_date' ($title -match '\[auto-report\]' -and $title -match 'app' -and $title.Contains('0.2.10-beta-rc1') -and $title.Contains($today)) $title 'moderate'
        Assert 'issue_body_has_description_and_snapshot' ([bool]($body -match 'Синтетическая ошибка QA') -and [bool]($body -match 'Последний слепок') -and [bool]($body -match 'dsm-reporter')) ("body_len=" + $body.Length) 'moderate'
        $privacyOk = ($body -match '<path>') -and ($body -match '<redacted>') -and (-not ($body -match 'secret\.txt')) -and (-not ($body -match 'ghp_')) -and (-not ($body -match 'qa-secret-token'))
        Assert 'report_redacts_paths_and_tokens' $privacyOk '' 'severe'
    }
}

# Duplicate within 24h is suppressed locally (no second HTTP call).
[void](Invoke-Api 'POST' '/api/dev/report' $payload)
$dup = Wait-ApiUntil { $r = Invoke-Api 'GET' '/api/reports'; if ($r.duplicates -ge 1 -and $r.pending -eq 0) { $r } else { $null } } 10
Start-Sleep -Milliseconds 1200
$after = Invoke-Api 'GET' '/api/reports'
Assert 'reporter_dedupes_repeated_event' ($null -ne $dup -and $after.sent -eq 1) ("duplicates=" + $after.duplicates + " sent=" + $after.sent) 'moderate'
