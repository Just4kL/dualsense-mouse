$ErrorActionPreference = 'Continue'
# First-logon script (from autounattend): copy CD bundle to C:\Test, schedule stage2, reboot.
$log = 'C:\dsm-app-stage1.log'
function Add-Log([string]$msg) {
    try { Add-Content -LiteralPath $log -Value ("[" + (Get-Date -Format 'HH:mm:ss') + "] " + $msg) -Encoding ASCII } catch {}
}
try { Remove-Item -LiteralPath $log -Force -ErrorAction SilentlyContinue } catch {}
try {
    $src = $PSScriptRoot
    $dst = 'C:\Test'
    if (Test-Path -LiteralPath $dst) { Remove-Item -LiteralPath $dst -Recurse -Force -ErrorAction SilentlyContinue }
    Copy-Item -LiteralPath $src -Destination $dst -Recurse -Force -ErrorAction Stop
    Add-Log ("copied " + $src + " -> " + $dst)
    $runOnce = 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File C:\Test\stage2.ps1'
    Set-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\RunOnce' -Name 'DsmAppTest' -Value $runOnce -Type String -Force -ErrorAction Stop
    Add-Log ("RunOnce set: " + $runOnce)
} catch {
    Add-Log ("stage1 ERROR: " + $_.Exception.Message)
}
Add-Log 'rebooting'
& "$env:WINDIR\System32\shutdown.exe" /r /t 5 /f
