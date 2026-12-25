# Shared QA helpers: structured results, 5-level bug severity and JSON reports.
# Severity scale: low, average, moderate, severe, critical (need patch immediately).
# Critical means: cursor/input blocked or a hung process that prevents using the PC.

$script:QaSuite = 'unknown'
$script:QaStarted = Get-Date
$script:QaResults = New-Object System.Collections.ArrayList

function Get-QaSeverityScore([string]$Severity) {
    switch ($Severity) {
        'low' { return 1 }
        'average' { return 2 }
        'moderate' { return 3 }
        'severe' { return 4 }
        'critical' { return 5 }
        default { return 3 }
    }
}

function Format-QaDetail([string]$Text) {
    if ($null -eq $Text) { return '' }
    $one = ($Text -replace '[\r\n\t]+', ' ' -replace '\|', '/').Trim()
    if ($one.Length -gt 320) { $one = $one.Substring(0, 317) + '...' }
    return $one
}

function Set-QaSuite([string]$Name) {
    $script:QaSuite = $Name
    $script:QaStarted = Get-Date
    $script:QaResults = New-Object System.Collections.ArrayList
}

function Add-QaResult {
    param(
        [Parameter(Mandatory = $true)][string]$Name,
        [Parameter(Mandatory = $true)][bool]$Ok,
        [string]$Severity = 'moderate',
        [string]$Detail = '',
        [string]$Category = 'general'
    )
    $sev = $Severity.ToLowerInvariant()
    if (@('low','average','moderate','severe','critical') -notcontains $sev) { $sev = 'moderate' }
    $d = Format-QaDetail $Detail
    $status = if ($Ok) { 'pass' } else { 'fail' }
    [void]$script:QaResults.Add([ordered]@{
        name = $Name
        status = $status
        severity = $sev
        severity_score = (Get-QaSeverityScore $sev)
        need_patch_immediately = ($Ok -eq $false -and $sev -eq 'critical')
        category = $Category
        detail = $d
    })
    if ($Ok) {
        Write-Host ("PASS {0} {1}" -f $Name, $d)
    } else {
        $mark = if ($sev -eq 'critical') { ' [CRITICAL - need patch immediately]' } else { " [$sev]" }
        Write-Host ("FAIL{0} {1} {2}" -f $mark, $Name, $d)
    }
    return $Ok
}

function Assert-Qa {
    param(
        [Parameter(Mandatory = $true)][string]$Name,
        [Parameter(Mandatory = $true)][bool]$Condition,
        [string]$Detail = '',
        [string]$Severity = 'moderate',
        [string]$Category = 'general'
    )
    return (Add-QaResult -Name $Name -Ok $Condition -Severity $Severity -Detail $Detail -Category $Category)
}

function Save-QaReport {
    param([Parameter(Mandatory = $true)][string]$Path)
    $dir = Split-Path -Parent $Path
    if ($dir -and -not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
    $pass = @($script:QaResults | Where-Object { $_.status -eq 'pass' }).Count
    $fail = @($script:QaResults | Where-Object { $_.status -eq 'fail' }).Count
    $crit = @($script:QaResults | Where-Object { $_.status -eq 'fail' -and $_.severity -eq 'critical' }).Count
    $report = [ordered]@{
        suite = $script:QaSuite
        started_utc = $script:QaStarted.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
        duration_ms = [int]((Get-Date) - $script:QaStarted).TotalMilliseconds
        counts = [ordered]@{ pass = $pass; fail = $fail; critical_fail = $crit; total = $pass + $fail }
        results = @($script:QaResults)
    }
    $json = $report | ConvertTo-Json -Depth 8
    [IO.File]::WriteAllText($Path, $json, (New-Object System.Text.UTF8Encoding($false)))
    Write-Host ("QA_SUMMARY suite={0} pass={1} fail={2} critical={3}" -f $script:QaSuite, $pass, $fail, $crit)
    if ($crit -gt 0) { Write-Host ("CRITICAL: need patch immediately ({0})" -f $crit) }
    return $report
}

function Get-FreeTcpPort {
    $l = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, 0)
    $l.Start()
    $port = $l.LocalEndpoint.Port
    $l.Stop()
    return $port
}

function Stop-QaApp([System.Diagnostics.Process]$Proc) {
    if ($null -eq $Proc) { return }
    try {
        if (-not $Proc.HasExited) {
            Stop-Process -Id $Proc.Id -Force -ErrorAction SilentlyContinue
            try { [void]$Proc.WaitForExit(5000) } catch {}
        }
    } catch {}
}

function Remove-QaTemp([string]$Path) {
    if ($Path -and (Test-Path -LiteralPath $Path)) {
        for ($i = 0; $i -lt 5; $i++) {
            try { Remove-Item -LiteralPath $Path -Recurse -Force -ErrorAction Stop; break } catch { Start-Sleep -Milliseconds 250 }
        }
    }
}

# Start the dist exe in dry-run/tray mode with a temp data dir and dev hooks.
# Returns a hashtable: Proc, DataDir, UrlFile, Port, Token, BaseUrl, Headers.
function Start-QaApp {
    param(
        [Parameter(Mandatory = $true)][string]$Exe,
        [string]$Tag = 'smoke',
        [string]$ReporterEndpoint = '',
        [string]$ReporterToken = ''
    )
    $dataDir = Join-Path $env:TEMP ("dsm-qa-{0}-{1}" -f $Tag, [Guid]::NewGuid().ToString('N').Substring(0, 8))
    New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
    $urlFile = Join-Path $dataDir 'url.txt'
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Exe
    $psi.Arguments = '--dry-run --tray --no-shortcuts --no-browser'
    $psi.WorkingDirectory = Split-Path -Parent $Exe
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.EnvironmentVariables['DUALSENSE_MOUSE_DATA'] = $dataDir
    $psi.EnvironmentVariables['DUALSENSE_MOUSE_CONFIG'] = (Join-Path $dataDir 'config.json')
    $psi.EnvironmentVariables['DSM_TEST_HOOKS'] = '1'
    $psi.EnvironmentVariables['DSM_TEST_URL_FILE'] = $urlFile
    # Synthetic local-Steam root (created by the suite when needed): keeps the
    # wallpaper QA deterministic and independent of Steam on the build host.
    $psi.EnvironmentVariables['DSM_STEAM_ROOT'] = (Join-Path $dataDir 'steam-fixture')
    if ($ReporterEndpoint) { $psi.EnvironmentVariables['DSM_REPORTER_ENDPOINT'] = $ReporterEndpoint }
    if ($ReporterToken) { $psi.EnvironmentVariables['DSM_REPORTER_TOKEN'] = $ReporterToken }
    $proc = [System.Diagnostics.Process]::Start($psi)
    $urlLine = ''
    for ($i = 0; $i -lt 120; $i++) {
        Start-Sleep -Milliseconds 200
        if ($proc.HasExited) { break }
        if (Test-Path -LiteralPath $urlFile) {
            $urlLine = (Get-Content -LiteralPath $urlFile -Raw -ErrorAction SilentlyContinue).Trim()
            if ($urlLine) { break }
        }
    }
    $port = 0; $token = ''
    if ($urlLine -match '^http://127\.0\.0\.1:(\d+)/#t=([0-9a-f]{64})$') {
        $port = [int]$Matches[1]; $token = $Matches[2]
    }
    return @{
        Proc = $proc
        DataDir = $dataDir
        UrlFile = $urlFile
        Url = $urlLine
        Port = $port
        Token = $token
        BaseUrl = 'http://127.0.0.1:' + $port
        Headers = @{ 'X-DSM-Token' = $token }
        Exe = $Exe
    }
}

function Invoke-QaApi {
    param($App, [string]$Method = 'GET', [string]$Path = '/api/bootstrap', $Body = $null, [int]$TimeoutSec = 20)
    $params = @{ Method = $Method; Uri = ($App.BaseUrl + $Path); Headers = $App.Headers; TimeoutSec = $TimeoutSec }
    if ($null -ne $Body) {
        $jsonText = if ($Body -is [string]) { $Body } else { $Body | ConvertTo-Json -Compress -Depth 12 }
        $params.ContentType = 'application/json; charset=utf-8'
        # Windows PowerShell 5.1 sends string bodies as Latin-1; send UTF-8 bytes
        # so Russian report descriptions/config names are not turned into '?'.
        $params.Body = [Text.Encoding]::UTF8.GetBytes($jsonText)
    }
    return Invoke-RestMethod @params
}

function Wait-QaUntil {
    param([scriptblock]$Condition, [int]$TimeoutSec = 15, [int]$StepMs = 250)
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    while ((Get-Date) -lt $deadline) {
        try { $v = & $Condition; if ($v) { return $v } } catch {}
        Start-Sleep -Milliseconds $StepMs
    }
    return $null
}

# Build a tiny synthetic local Steam root: recent play timestamp, appmanifest
# name and a >8 KB library_hero.png cover generated in memory (no external art).
function New-QaSteamFixture {
    param(
        [Parameter(Mandatory = $true)][string]$Root,
        [string]$AppId = '4162040',
        [string]$Name = 'QA Wallpaper'
    )
    $ud = Join-Path $Root 'userdata\1\config'
    $cache = Join-Path $Root ("appcache\librarycache\{0}\qa" -f $AppId)
    $sapp = Join-Path $Root 'steamapps'
    New-Item -ItemType Directory -Force -Path $ud, $cache, $sapp | Out-Null
    $ts = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds() - 3600
    $vdf = @"
"UserLocalConfigStore"
{
	"Software"
	{
		"Valve"
		{
			"Steam"
			{
				"apps"
				{
					"$AppId"
					{
						"LastPlayed"		"$ts"
					}
				}
			}
		}
	}
}
"@
    [IO.File]::WriteAllText((Join-Path $ud 'localconfig.vdf'), $vdf, [Text.UTF8Encoding]::new($false))
    $acf = @"
"AppState"
{
	"appid"		"$AppId"
	"name"		"$Name"
}
"@
    [IO.File]::WriteAllText((Join-Path $sapp ("appmanifest_{0}.acf" -f $AppId)), $acf, [Text.UTF8Encoding]::new($false))
    Add-Type -AssemblyName System.Drawing
    $bmp = New-Object System.Drawing.Bitmap 480, 270
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    try {
        $rect = New-Object System.Drawing.Rectangle 0, 0, 480, 270
        $brush = New-Object System.Drawing.Drawing2D.LinearGradientBrush $rect, ([System.Drawing.Color]::FromArgb(255, 38, 84, 168)), ([System.Drawing.Color]::FromArgb(255, 232, 152, 66)), 35.0
        $g.FillRectangle($brush, $rect)
        $brush.Dispose()
        $pen = New-Object System.Drawing.Pen ([System.Drawing.Color]::FromArgb(180, 255, 255, 255)), 3
        for ($i = 0; $i -lt 36; $i++) {
            $x = ($i * 53) % 480; $y = ($i * 37) % 270
            $g.DrawEllipse($pen, $x, $y, 24 + ($i % 5) * 9, 24 + ($i % 5) * 9)
        }
        $pen.Dispose()
        $art = Join-Path $cache 'library_hero.png'
        $bmp.Save($art, [System.Drawing.Imaging.ImageFormat]::Png)
    } finally {
        $g.Dispose(); $bmp.Dispose()
    }
    return $art
}
