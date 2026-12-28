param(
    [Parameter(Mandatory = $true)][string]$OutFile,
    [string]$RepoRoot = (Split-Path -Parent (Split-Path -Parent $PSScriptRoot))
)
. (Join-Path $PSScriptRoot 'common.ps1')
Set-QaSuite 'unit'
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
}
$repo = (Resolve-Path $RepoRoot).Path

function Run-CargoSuite([string]$Name, [string]$Manifest, [string[]]$ExtraArgs = @(), [string]$Severity = 'severe') {
    $argsList = @('test', '--manifest-path', $Manifest) + $ExtraArgs
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $output = & cargo @argsList 2>&1 | Out-String
    $code = $LASTEXITCODE
    $sw.Stop()
    $lines = @($output -split "`r?`n" | Where-Object { $_ -match '^test result:' })
    $summary = ($lines -join '; ')
    if (-not $summary) { $summary = "exit=$code" }
    $ok = ($code -eq 0) -and ($output -notmatch '(?m)^test result: FAILED')
    if (-not $ok) {
        $names = @($output -split "`r?`n" | Where-Object { $_ -match '^\s{4}\S+$' } | Select-Object -First 12 | ForEach-Object { $_.Trim() })
        if ($names.Count -gt 0) { $summary += '; failed: ' + ($names -join ', ') }
    }
    Add-QaResult -Name $Name -Ok $ok -Severity $Severity -Detail ("exit=$code; " + $summary + "; " + [int]$sw.Elapsed.TotalSeconds + "s") -Category 'unit'
}

Run-CargoSuite 'host_and_helper_unit_tests' (Join-Path $repo 'Cargo.toml')
Run-CargoSuite 'dsm_audio_unit_tests' (Join-Path $repo 'crates\dsm-audio\Cargo.toml') @('--locked')
Run-CargoSuite 'dsm_reporter_unit_tests' (Join-Path $repo 'crates\dsm-reporter\Cargo.toml')
Run-CargoSuite 'swipe_keypad_unit_tests_release' (Join-Path $repo 'extensions\swipe-keypad\Cargo.toml') @('--release')
Run-CargoSuite 'stt_unit_tests_release' (Join-Path $repo 'extensions\stt\Cargo.toml') @('--release')

[void](Save-QaReport -Path $OutFile)
