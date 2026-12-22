param(
    [Parameter(Mandatory = $true)][string]$OutFile,
    [string]$RepoRoot = (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)),
    [string]$Exe = ''
)
. (Join-Path $PSScriptRoot 'common.ps1')
Set-QaSuite 'reporter-smoke'
$repo = (Resolve-Path $RepoRoot).Path
if (-not $Exe) { $Exe = Join-Path $repo 'dist\DualSenseMouse.exe' }
$version = ''
$cargo = Get-Content (Join-Path $repo 'Cargo.toml') -Raw -Encoding UTF8
if ($cargo -match '(?m)^\s*version\s*=\s*"([^"]+)"') { $version = $Matches[1] }

$port = Get-FreeTcpPort
$jobData = Join-Path $env:TEMP ("dsm-qa-reporter-" + [Guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force -Path $jobData | Out-Null
$reqFile = Join-Path $jobData 'request.bin'
$job = Start-Job -ArgumentList $port, $reqFile -ScriptBlock {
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
Start-Sleep -Milliseconds 900

$app = $null
try {
    $endpoint = "http://127.0.0.1:$port/repos/Just4kL/dualsense-mouse/issues"
    $app = Start-QaApp -Exe $Exe -Tag 'reporter' -ReporterEndpoint $endpoint -ReporterToken 'qa-secret-token'
    Assert-Qa -Name 'app_started_http_url' -Condition ($app.Port -gt 0) -Detail ("port=" + $app.Port) -Severity 'severe' -Category 'reporter'
    if ($app.Port -gt 0) {
        $boot = Wait-QaUntil -TimeoutSec 15 -Condition { $b = Invoke-QaApi -App $app -Path '/api/bootstrap'; if ($b.version) { $b } else { $null } }
        $rep0 = Invoke-QaApi -App $app -Path '/api/reports'
        Assert-Qa -Name 'reporter_config_detected' -Condition ($rep0.token_configured -eq $true -and $rep0.dev_endpoint -eq $true) -Detail ("token=" + $rep0.token_configured + " dev=" + $rep0.dev_endpoint) -Severity 'moderate' -Category 'reporter'

        $desc = 'Синтетическая ошибка QA; путь C:\Users\Test\secret.txt и токен ghp_abcdefghijklmnopqrstuvwxyz0123456789ABCD не должны попасть в отчёт.'
        $payload = @{ kind = 'error'; severity = 'moderate'; title = 'QA smoke: проверка отчёта'; description = $desc }
        $q1 = Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/report' -Body $payload
        Assert-Qa -Name 'dev_report_enqueued' -Condition ($q1.ok -eq $true -and $q1.pending -ge 1) -Detail ("pending=" + $q1.pending) -Severity 'moderate' -Category 'reporter'

        $sent = Wait-QaUntil -TimeoutSec 20 -Condition { $r = Invoke-QaApi -App $app -Path '/api/reports'; if ($r.sent -ge 1 -and $r.pending -eq 0) { $r } else { $null } }
        Assert-Qa -Name 'reporter_sent_to_endpoint' -Condition ($null -ne $sent -and [string]$sent.last_issue_url -match '127\.0\.0\.1/mock/issues/1') -Detail ("sent=" + $(if ($sent) { $sent.sent } else { 0 }) + " pending=" + $(if ($sent) { $sent.pending } else { '?' })) -Severity 'severe' -Category 'reporter'

        # Wait for mock job to persist the captured HTTP request.
        for ($i = 0; $i -lt 40 -and -not (Test-Path -LiteralPath $reqFile); $i++) { Start-Sleep -Milliseconds 150 }
        Assert-Qa -Name 'mock_received_http_request' -Condition (Test-Path -LiteralPath $reqFile) -Detail '' -Severity 'severe' -Category 'reporter'
        if (Test-Path -LiteralPath $reqFile) {
            $raw = [Text.Encoding]::UTF8.GetString([IO.File]::ReadAllBytes($reqFile))
            $hasPost = $raw -match '^POST\s+/repos/Just4kL/dualsense-mouse/issues\s+HTTP/1\.1'
            $hasAuth = $raw -match '(?im)^Authorization:\s*Bearer\s+qa-secret-token'
            Assert-Qa -Name 'request_is_github_issue_post' -Condition ($hasPost -and $hasAuth) -Detail '' -Severity 'severe' -Category 'reporter'
            $idx = $raw.IndexOf("`r`n`r`n")
            $bodyRaw = if ($idx -ge 0) { $raw.Substring($idx + 4) } else { '' }
            $issue = $null
            try { $issue = $bodyRaw | ConvertFrom-Json } catch {}
            Assert-Qa -Name 'issue_payload_json' -Condition ($null -ne $issue -and $issue.title -and $issue.body) -Detail '' -Severity 'severe' -Category 'reporter'
            if ($issue) {
                $title = [string]$issue.title; $body = [string]$issue.body
                $today = (Get-Date).ToUniversalTime().ToString('yyyy-MM-dd')
                Assert-Qa -Name 'issue_title_has_module_version_date' -Condition ($title -match '\[auto-report\]' -and $title -match 'app' -and $title.Contains($version) -and $title.Contains($today)) -Detail $title -Severity 'moderate' -Category 'reporter'
                $c1 = [bool]($body -match 'Синтетическая ошибка QA'); $c2 = [bool]($body -match 'Последний слепок'); $c3 = [bool]($body -match 'dsm-reporter')
                Assert-Qa -Name 'issue_body_has_description_and_snapshot' -Condition ($c1 -and $c2 -and $c3) -Detail ("len=" + $body.Length) -Severity 'moderate' -Category 'reporter'
                $privacyOk = ($body -match '<path>') -and ($body -match '<redacted>') -and (-not ($body -match 'secret\.txt')) -and (-not ($body -match 'ghp_')) -and (-not ($body -match 'qa-secret-token')) -and (-not ($raw -match 'qa-secret-token.*\r?\n.*qa-secret-token'))
                Assert-Qa -Name 'report_redacts_paths_and_tokens' -Condition $privacyOk -Detail '' -Severity 'severe' -Category 'reporter'
            }
        }

        # Duplicate within 24h is suppressed locally (no second HTTP call).
        [void](Invoke-QaApi -App $app -Method 'POST' -Path '/api/dev/report' -Body $payload)
        $dup = Wait-QaUntil -TimeoutSec 10 -Condition { $r = Invoke-QaApi -App $app -Path '/api/reports'; if ($r.duplicates -ge 1 -and $r.pending -eq 0) { $r } else { $null } }
        Start-Sleep -Milliseconds 1200
        $after = Invoke-QaApi -App $app -Path '/api/reports'
        Assert-Qa -Name 'reporter_dedupes_repeated_event' -Condition ($null -ne $dup -and $after.sent -eq 1) -Detail ("duplicates=" + $after.duplicates + " sent=" + $after.sent) -Severity 'moderate' -Category 'reporter'
    }
} catch {
    Assert-Qa -Name 'reporter_suite_exception' -Condition $false -Detail ($_.Exception.Message) -Severity 'severe' -Category 'reporter'
} finally {
    Stop-QaApp $app.Proc
    Remove-QaTemp $app.DataDir
    Remove-Item -LiteralPath $jobData -Recurse -Force -ErrorAction SilentlyContinue
    Stop-Job -Job $job -ErrorAction SilentlyContinue
    Remove-Job -Job $job -Force -ErrorAction SilentlyContinue
}

# No-token fallback: report stays queued (no network/no data loss).
$app2 = $null
try {
    $app2 = Start-QaApp -Exe $Exe -Tag 'reporter-notoken'
    if ($app2.Port -gt 0) {
        [void](Wait-QaUntil -TimeoutSec 15 -Condition { $b = Invoke-QaApi -App $app2 -Path '/api/bootstrap'; if ($b.version) { $b } else { $null } })
        $r0 = Invoke-QaApi -App $app2 -Path '/api/reports'
        Assert-Qa -Name 'no_token_mode_detected' -Condition ($r0.token_configured -eq $false) -Detail '' -Severity 'moderate' -Category 'reporter'
        $q = Invoke-QaApi -App $app2 -Method 'POST' -Path '/api/dev/report' -Body @{ kind = 'error'; severity = 'low'; title = 'QA no-token queue'; description = 'queued locally' }
        $queued = Wait-QaUntil -TimeoutSec 6 -Condition { $r = Invoke-QaApi -App $app2 -Path '/api/reports'; if ($r.pending -ge 1 -and $r.sent -eq 0) { $r } else { $null } }
        Assert-Qa -Name 'report_queued_without_token' -Condition ($null -ne $queued -and $queued.pending -ge 1) -Detail ("pending=" + $(if ($queued) { $queued.pending } else { 0 })) -Severity 'moderate' -Category 'reporter'
    }
} catch {
    Assert-Qa -Name 'reporter_no_token_suite_exception' -Condition $false -Detail ($_.Exception.Message) -Severity 'moderate' -Category 'reporter'
} finally {
    Stop-QaApp $app2.Proc
    Remove-QaTemp $app2.DataDir
}

[void](Save-QaReport -Path $OutFile)
