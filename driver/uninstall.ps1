#Requires -RunAsAdministrator
<#
  Удаляет устройство ROOT\DSMVMOUSE и пакет драйвера виртуальной мыши DSM из
  хранилища драйверов. Приложение продолжит работать через SendInput.
#>
$ErrorActionPreference = 'Continue'
$removedDevice = $false
$devs = Get-PnpDevice -ErrorAction SilentlyContinue | Where-Object { $_.HardwareID -contains 'ROOT\DSMVMOUSE' }
foreach ($d in $devs) {
    Write-Host "Удаляем устройство $($d.InstanceId)"
    & pnputil.exe /remove-device $d.InstanceId | Out-Null
    $removedDevice = $true
}

# Находим опубликованное имя нашего пакета (oemNN.inf) и удаляем его.
$out = (& pnputil.exe /enum-drivers | Out-String)
$blocks = $out -split "(`r?`n){2,}"
$removedPackage = $false
foreach ($b in $blocks) {
    if ($b -match 'dsmvmouse\.inf' -and $b -match '(oem\d+\.inf)') {
        $pub = $Matches[1]
        Write-Host "Удаляем пакет драйвера $pub"
        & pnputil.exe /delete-driver $pub /uninstall /force | Out-Null
        $removedPackage = $true
    }
}
if (-not $removedDevice -and -not $removedPackage) {
    Write-Host 'Драйвер DSM не найден: удалять нечего.'
} else {
    Write-Host 'Готово. DualSense Mouse автоматически вернётся к SendInput.' -ForegroundColor Green
}
