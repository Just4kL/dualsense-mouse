# Headless Microsoft Edge + Chrome DevTools Protocol helper for host QA:
# emulates an exact viewport (390x844 mobile or 1440x900 desktop), evaluates a
# JS expression after the page settles and optionally captures a PNG screenshot.
# No Python/Node dependency (PowerShell + .NET ClientWebSocket only).

function Send-CdpCommand($State, [string]$Method, $Params) {
    if ($null -eq $Params) { $Params = @{} }
    $State.NextId = [int]$State.NextId + 1
    $id = $State.NextId
    $msg = @{ id = $id; method = $Method; params = $Params } | ConvertTo-Json -Compress -Depth 12
    $bytes = [Text.Encoding]::UTF8.GetBytes($msg)
    $seg = [System.ArraySegment[byte]]::new($bytes)
    $State.Ws.SendAsync($seg, [System.Net.WebSockets.WebSocketMessageType]::Text, $true, [System.Threading.CancellationToken]::None).Wait()
    $deadline = (Get-Date).AddSeconds(30)
    $buf = New-Object byte[] 131072
    while ((Get-Date) -lt $deadline) {
        $ms = New-Object System.IO.MemoryStream
        do {
            $seg = [System.ArraySegment[byte]]::new($buf)
            $cts = New-Object System.Threading.CancellationTokenSource 30000
            $res = $State.Ws.ReceiveAsync($seg, $cts.Token).GetAwaiter().GetResult()
            if ($res.MessageType -eq [System.Net.WebSockets.WebSocketMessageType]::Close) { throw 'Edge CDP websocket closed' }
            $ms.Write($buf, 0, $res.Count)
        } while (-not $res.EndOfMessage)
        $json = [Text.Encoding]::UTF8.GetString($ms.ToArray()) | ConvertFrom-Json
        if ($null -ne $json.id -and [int]$json.id -eq $id) {
            if ($json.PSObject.Properties.Name -contains 'error') { throw ("CDP " + $Method + ": " + ($json.error | ConvertTo-Json -Compress)) }
            return $json.result
        }
    }
    throw ("CDP timeout waiting for " + $Method)
}

function Invoke-EdgeCdp {
    param(
        [Parameter(Mandatory = $true)][string]$Url,
        [string]$Expression = 'document.documentElement.scrollWidth',
        [int]$Width = 390,
        [int]$Height = 844,
        [int]$WaitMs = 3000,
        [string]$PreExpression = '',
        [string]$ScreenshotPath = '',
        [string]$Edge = '',
        [string]$Media = '',
        [switch]$NoSkipOnboarding
    )
    $ErrorActionPreference = 'Stop'
    if (-not $Edge) {
        $Edge = 'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe'
        if (-not (Test-Path -LiteralPath $Edge)) { $Edge = 'C:\Program Files\Microsoft\Edge\Application\msedge.exe' }
    }
    if (-not (Test-Path -LiteralPath $Edge)) { throw 'Microsoft Edge не найден' }
    $listener = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, 0)
    $listener.Start(); $port = $listener.LocalEndpoint.Port; $listener.Stop()
    $profile = Join-Path $env:TEMP ("dsm-edge-cdp-" + [Guid]::NewGuid().ToString('N').Substring(0, 8))
    $args = @('--headless=new', '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--disable-extensions', '--disable-sync',
        "--remote-debugging-port=$port", "--user-data-dir=$profile", '--window-size=800,600', 'about:blank')
    $proc = Start-Process -FilePath $Edge -ArgumentList $args -PassThru -WindowStyle Hidden
    $ws = $null
    try {
        $targets = $null
        for ($i = 0; $i -lt 80; $i++) {
            Start-Sleep -Milliseconds 200
            try {
                $targets = Invoke-RestMethod -Uri ("http://127.0.0.1:{0}/json" -f $port) -TimeoutSec 2
                if (@($targets | Where-Object { $_.type -eq 'page' -and $_.url -match '^http://127\.0\.0\.1' }).Count -gt 0) { break }
            } catch {}
            if ($proc.HasExited) { throw 'Edge завершился до подключения CDP' }
        }
        $page = @($targets | Where-Object { $_.type -eq 'page' -and $_.url -match '^http://127\.0\.0\.1' })[0]
        if (-not $page) { $page = @($targets | Where-Object { $_.type -eq 'page' -and $_.url -notmatch '^edge://' })[0] }
        if (-not $page) { throw 'Edge CDP: нет page-цели' }
        $ws = New-Object System.Net.WebSockets.ClientWebSocket
        $ws.ConnectAsync([Uri]$page.webSocketDebuggerUrl, [System.Threading.CancellationToken]::None).Wait()
        $state = @{ Ws = $ws; NextId = 0 }
        [void](Send-CdpCommand $state 'Runtime.enable' @{})
        [void](Send-CdpCommand $state 'Page.enable' @{})
        [void](Send-CdpCommand $state 'Emulation.setDeviceMetricsOverride' @{
            width = $Width; height = $Height; deviceScaleFactor = 1; mobile = ($Width -lt 600)
        })
        if ($Media) {
            [void](Send-CdpCommand $state 'Emulation.setEmulatedMedia' @{
                features = @(@{ name = 'prefers-reduced-motion'; value = $Media })
            })
        }
        [void](Send-CdpCommand $state 'Page.navigate' @{ url = $Url })
        Start-Sleep -Milliseconds $WaitMs
        # RC9.8: without live gamepad data the app shows the connect-gate over #app
        # (even for a finished onboarding). QA scenarios exercise the app surface, so
        # dismiss it through the same "set up without gamepad" button a user clicks
        # (the separate "Skip" button was removed from Step 1 in 0.2.11).
        if (-not $NoSkipOnboarding) {
            $skipOnboardingExpr = @'
(function(){
  var app = document.getElementById('app');
  var ob = document.getElementById('onboarding');
  var sec = document.getElementById('ob-secondary');
  if (app && app.hidden && ob && !ob.hidden && sec && !sec.hidden) { sec.click(); return 'skipped'; }
  return 'visible';
})()
'@
            [void](Send-CdpCommand $state 'Runtime.evaluate' @{ expression = $skipOnboardingExpr; returnByValue = $true })
            Start-Sleep -Milliseconds 350
        }
        if ($PreExpression) {
            [void](Send-CdpCommand $state 'Runtime.evaluate' @{
                expression = $PreExpression; returnByValue = $true; awaitPromise = $true
            })
            Start-Sleep -Milliseconds 700
        }
        $eval = Send-CdpCommand $state 'Runtime.evaluate' @{
            expression = $Expression; returnByValue = $true; awaitPromise = $true
        }
        if ($eval.PSObject.Properties.Name -contains 'exceptionDetails') {
            throw ("JS exception: " + ($eval.exceptionDetails | ConvertTo-Json -Compress -Depth 6))
        }
        $value = $null
        if ($eval.PSObject.Properties.Name -contains 'result') { $value = $eval.result.value }
        if ($ScreenshotPath) {
            $shot = Send-CdpCommand $state 'Page.captureScreenshot' @{ format = 'png'; fromSurface = $true; captureBeyondViewport = $false }
            $dir = Split-Path -Parent $ScreenshotPath
            if ($dir -and -not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
            [IO.File]::WriteAllBytes($ScreenshotPath, [Convert]::FromBase64String([string]$shot.data))
        }
        return [pscustomobject]@{ Value = $value; Screenshot = $ScreenshotPath }
    } finally {
        if ($ws) { try { $ws.Dispose() } catch {} }
        if ($proc -and -not $proc.HasExited) { try { $proc.Kill() } catch {} }
        Start-Sleep -Milliseconds 350
        if (Test-Path -LiteralPath $profile) {
            for ($i = 0; $i -lt 5; $i++) {
                try { Remove-Item -LiteralPath $profile -Recurse -Force -ErrorAction Stop; break } catch { Start-Sleep -Milliseconds 250 }
            }
        }
    }
}
