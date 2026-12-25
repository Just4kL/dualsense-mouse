$ErrorActionPreference = 'Continue'
# RC9.4: one-time preparation of the reusable fast-boot app-test base image.
# Runs at first logon from the Base ISO (as Test\stage1.ps1). Installs a
# persistent logon hook that picks up the Test ISO on every overlay boot,
# keeps autologon enabled, and powers the VM off so the disk can be reused as
# a qcow2 backing file (each QA run then uses a tiny overlay and boots in
# seconds instead of reinstalling Windows).
$log = 'C:\dsm-base-prepare.log'
try { Remove-Item -LiteralPath $log -Force -ErrorAction SilentlyContinue } catch {}
function BLog([string]$msg) {
    try { Add-Content -LiteralPath $log -Value ("[" + (Get-Date -Format 'HH:mm:ss') + "] " + $msg) -Encoding ASCII } catch {}
    try {
        $com = New-Object System.IO.Ports.SerialPort 'COM1',115200,'None',8,'One'
        $com.Open(); $com.WriteLine([regex]::Replace([string]$msg, '[^\x20-\x7E]', '?')); $com.Close()
    } catch {}
}
BLog ('BASE PREPARE START user=' + (whoami) + ' computer=' + $env:COMPUTERNAME)

try {
    # 1) Logon hook: on every boot, if a Test ISO with Test\stage1.ps1 is
    #    attached, copy its Test folder to C:\Test and start stage2 directly
    #    (no reboot needed). A lock file prevents a double start in one boot.
    $hook = @'
$ErrorActionPreference = 'SilentlyContinue'
$lock = 'C:\dsm-boot.lock'
if (Test-Path -LiteralPath $lock) { exit 0 }
$d = @('D','E','F','G','H','I') | Where-Object { Test-Path ($_ + ':\Test\stage1.ps1') } | Select-Object -First 1
if (-not $d) { exit 0 }
New-Item -ItemType File -Path $lock -Force | Out-Null
$dst = 'C:\Test'
if (Test-Path -LiteralPath $dst) { Remove-Item -LiteralPath $dst -Recurse -Force -ErrorAction SilentlyContinue }
Copy-Item -LiteralPath ($d + ':\Test') -Destination $dst -Recurse -Force -ErrorAction SilentlyContinue
if (Test-Path -LiteralPath (Join-Path $dst 'stage2.ps1')) {
    Start-Process -FilePath 'powershell.exe' -ArgumentList @('-NoProfile','-ExecutionPolicy','Bypass','-File',(Join-Path $dst 'stage2.ps1'))
}
'@
    [IO.File]::WriteAllText('C:\dsm-boot.ps1', $hook, (New-Object System.Text.UTF8Encoding($true)))
    Set-ItemProperty -Path 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'DsmBootHook' -Value 'powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File C:\dsm-boot.ps1' -Type String -Force
    BLog 'boot hook installed'

    # 2) Persistent autologon as Test (AutoLogonCount removed = no limit).
    $wl = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon'
    Set-ItemProperty -Path $wl -Name 'AutoAdminLogon' -Value '1' -Type String -Force
    Set-ItemProperty -Path $wl -Name 'DefaultUserName' -Value 'Test' -Type String -Force
    Set-ItemProperty -Path $wl -Name 'DefaultPassword' -Value 'TestPass123!' -Type String -Force
    Set-ItemProperty -Path $wl -Name 'DefaultDomainName' -Value $env:COMPUTERNAME -Type String -Force
    try { Remove-ItemProperty -Path $wl -Name 'AutoLogonCount' -Force -ErrorAction SilentlyContinue } catch {}
    try { Remove-ItemProperty -Path $wl -Name 'AutoLogonSID' -Force -ErrorAction SilentlyContinue } catch {}
    Set-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System' -Name 'EnableLUA' -Value 0 -Type DWord -Force
    # Do not show the lock screen / first-sign-in animation on fast boots.
    try {
        New-Item -Path 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\Personalization' -Force | Out-Null
        Set-ItemProperty -Path 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\Personalization' -Name 'NoLockScreen' -Value 1 -Type DWord -Force
    } catch {}
    BLog 'autologon configured'

    # 3) Clean leftovers from this first-logon run (Test ISO is not attached).
    if (Test-Path -LiteralPath 'C:\Test') { Remove-Item -LiteralPath 'C:\Test' -Recurse -Force -ErrorAction SilentlyContinue }
    Remove-Item -LiteralPath 'C:\dsm-boot.lock' -Force -ErrorAction SilentlyContinue
    BLog 'BASE PREPARE READY'
} catch {
    BLog ('BASE PREPARE ERROR: ' + $_.Exception.Message)
}
Start-Sleep -Seconds 2
& "$env:WINDIR\System32\shutdown.exe" /s /t 8 /f
