#Requires -RunAsAdministrator
<#
  Устанавливает пакет драйвера виртуальной мыши DSM (UMDF 2 + VHF).
  Требуется собранный и подписанный пакет: dsmvmouse.inf, dsmvmouse.dll,
  dsmvmouse.cat (см. driver/README.md). Готовый пакет лежит в
  driver/vmouse/x64/Release и dist/dsmvmouse-1.0.0.zip (подписан тестовым
  сертификатом разработчика).
#>
param(
    [string]$PackageDir = '',
    [string]$DevCon = ''
)
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path

function Find-PackageDir([string]$explicit) {
    $candidates = @()
    if ($explicit) { $candidates += $explicit }
    $candidates += @(
        (Join-Path $here 'vmouse\x64\Release'),
        (Join-Path $here 'vmouse\Release'),
        (Join-Path $here 'vmouse\build\x64\Release'),
        (Join-Path $here 'vmouse\out'),
        (Join-Path $here 'out')
    )
    foreach ($c in $candidates) {
        if ($c -and (Test-Path (Join-Path $c 'dsmvmouse.inf')) -and (Test-Path (Join-Path $c 'dsmvmouse.dll'))) {
            return (Resolve-Path $c).Path
        }
    }
    return $null
}

$pkg = Find-PackageDir $PackageDir
if (-not $pkg) {
    throw 'Не найден пакет драйвера (dsmvmouse.inf + dsmvmouse.dll). Соберите драйвер по driver/README.md и укажите -PackageDir <папка>.'
}
$inf = Join-Path $pkg 'dsmvmouse.inf'
$dll = Join-Path $pkg 'dsmvmouse.dll'
$cat = Join-Path $pkg 'dsmvmouse.cat'
Write-Host "Пакет драйвера: $pkg"
if (-not (Test-Path $cat)) {
    Write-Warning 'dsmvmouse.cat не найден: Windows не установит неподписанный пакет. Сгенерируйте каталог (Inf2Cat) и подпишите пакет (signtool). Для разработки можно включить тестовый режим: bcdedit /set testsigning on и перезагрузка (Secure Boot выключен).'
    return
}

# 1) Добавляем пакет в хранилище драйверов.
& pnputil.exe /add-driver $inf /install
if ($LASTEXITCODE -ne 0) {
    throw "pnputil /add-driver завершился с кодом $LASTEXITCODE. Проверьте подпись пакета (тестовый режим или attestation-подпись)."
}

# 2) Создаём root-устройство ROOT\DSMVMOUSE через devcon из WDK.
$dev = Get-PnpDevice -PresentOnly -ErrorAction SilentlyContinue |
    Where-Object { $_.HardwareID -contains 'ROOT\DSMVMOUSE' } | Select-Object -First 1
if (-not $dev) {
    if (-not $DevCon) {
        $cmd = Get-Command devcon.exe -ErrorAction SilentlyContinue
        if ($cmd) { $DevCon = $cmd.Source }
        if (-not $DevCon) {
            foreach ($k in @('C:\Program Files (x86)\Windows Kits\10\Tools\x64', 'C:\Program Files (x86)\Windows Kits\10\Tools')) {
                $cand = Join-Path $k 'devcon.exe'
                if (Test-Path $cand) { $DevCon = $cand; break }
            }
        }
    }
    if (-not $DevCon -or -not (Test-Path $DevCon)) {
        throw 'Для создания root-устройства нужен devcon.exe из WDK. Укажите -DevCon <путь> или выполните вручную: devcon install dsmvmouse.inf ROOT\DSMVMOUSE'
    }
    & $DevCon install $inf 'ROOT\DSMVMOUSE'
    if ($LASTEXITCODE -ne 0) { throw "devcon install завершился с кодом $LASTEXITCODE" }
}

Start-Sleep -Seconds 1
$dev = Get-PnpDevice -PresentOnly -ErrorAction SilentlyContinue |
    Where-Object { $_.HardwareID -contains 'ROOT\DSMVMOUSE' } | Select-Object -First 1
if ($dev -and $dev.Status -ne 'OK') {
    try {
        Disable-PnpDevice -InstanceId $dev.InstanceId -Confirm:$false -ErrorAction SilentlyContinue | Out-Null
        Enable-PnpDevice -InstanceId $dev.InstanceId -Confirm:$false -ErrorAction SilentlyContinue | Out-Null
    } catch { }
}
Write-Host 'Готово. Запустите DualSense Mouse: в карточке «Драйвер мыши» появится статус «Мышь работает через драйвер».' -ForegroundColor Green
Write-Host 'Если устройство не запустилось — проверьте подпись драйвера и перезагрузите Windows.'
