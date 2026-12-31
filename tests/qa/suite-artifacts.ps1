param(
    [Parameter(Mandatory = $true)][string]$OutFile,
    [string]$RepoRoot = (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)),
    [string]$Version = ''
)
. (Join-Path $PSScriptRoot 'common.ps1')
Set-QaSuite 'artifacts'
$repo = (Resolve-Path $RepoRoot).Path
$dist = Join-Path $repo 'dist'
if (-not $Version) {
    $cargo = Get-Content (Join-Path $repo 'Cargo.toml') -Raw -Encoding UTF8
    if ($cargo -match '(?m)^\s*version\s*=\s*"([^"]+)"') { $Version = $Matches[1] }
}
$msiName = "DualSenseMouse-$Version-x64.msi"
$portableName = "DualSenseMouse-$Version-win64.zip"
$required = @(
    'DualSenseMouse.exe', 'DualSenseMouse.exe.sig', 'dsm-security.exe', 'dsm-security.sig',
    $msiName, $portableName,
    'update-manifest.json', 'update-manifest.json.sig', 'SHA256SUMS.txt'
)
# Every extension package in dist\extensions must contain its manifest and entry exe.
$extDirs = @(Get-ChildItem -LiteralPath (Join-Path $dist 'extensions') -Directory -ErrorAction SilentlyContinue | Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName 'extension.json') -PathType Leaf } | Sort-Object Name)
foreach ($ed in $extDirs) {
    $em = Get-Content -LiteralPath (Join-Path $ed.FullName 'extension.json') -Raw -Encoding UTF8 | ConvertFrom-Json
    $entry = [string]$em.entry
    if ($entry) { $required += ("extensions\" + $ed.Name + "\" + $entry) }
    $required += ("extensions\" + $ed.Name + "\extension.json")
}
foreach ($rel in $required) {
    $p = Join-Path $dist $rel
    Assert-Qa -Name ("artifact_exists_" + ($rel -replace '[\\\.]', '_')) -Condition (Test-Path -LiteralPath $p) -Detail $rel -Severity 'severe' -Category 'artifacts'
}

# Manifest matches files on disk; modules are manifest-driven (app, any
# extension listed in dist\extensions; hid-driver is optional and excluded from app releases).
$manifestPath = Join-Path $dist 'update-manifest.json'
if (Test-Path -LiteralPath $manifestPath) {
    try {
        $m = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
        $modIds = @($m.modules.PSObject.Properties.Name)
        $appOk = ($m.modules.app.version -eq $Version) -and (Test-Path -LiteralPath (Join-Path $dist $m.modules.app.asset))
        Assert-Qa -Name 'manifest_app_version_and_asset' -Condition $appOk -Detail ("app=" + $m.modules.app.version) -Severity 'severe' -Category 'artifacts'
        Assert-Qa -Name 'manifest_modules_include_extensions' -Condition (($modIds -contains 'swipe-keypad') -and ($modIds -contains 'stt')) -Detail ($modIds -join ',') -Severity 'severe' -Category 'artifacts'
        foreach ($id in $modIds) {
            $mod = $m.modules.$id
            $asset = Join-Path $dist ([string]$mod.asset)
            if (Test-Path -LiteralPath $asset) {
                $h = (Get-FileHash -LiteralPath $asset -Algorithm SHA256).Hash.ToLowerInvariant()
                $size = (Get-Item -LiteralPath $asset).Length
                Assert-Qa -Name ("manifest_hash_size_" + $id) -Condition (($h -eq ([string]$mod.sha256).ToLowerInvariant()) -and ($size -eq [long]$mod.size)) -Detail ("size=" + $size) -Severity 'severe' -Category 'artifacts'
            } else {
                Assert-Qa -Name ("manifest_hash_size_" + $id) -Condition $false -Detail 'asset missing' -Severity 'severe' -Category 'artifacts'
            }
            if ($id -notin @('app', 'hid-driver')) {
                $emPath = Join-Path $repo ("extensions\" + $id + "\extension.json")
                $emVer = ''
                if (Test-Path -LiteralPath $emPath) {
                    $em = Get-Content -LiteralPath $emPath -Raw -Encoding UTF8 | ConvertFrom-Json
                    $emVer = [string]$em.version
                }
                $ok = ($emVer -eq [string]$mod.version) -and ([string]$mod.asset -eq ($id + '-' + $emVer + '.zip')) -and (Test-Path -LiteralPath $asset)
                Assert-Qa -Name ("manifest_extension_" + ($id -replace '-', '_')) -Condition $ok -Detail ("$id=" + $mod.version + " local=" + $emVer) -Severity 'severe' -Category 'artifacts'
            }
        }
        # SHA256SUMS must mention every module asset plus manifest/sig.
        $sumsText = if (Test-Path -LiteralPath (Join-Path $dist 'SHA256SUMS.txt')) { Get-Content -LiteralPath (Join-Path $dist 'SHA256SUMS.txt') -Raw } else { '' }
        $missingSums = @()
        foreach ($id in $modIds) {
            $an = [string]$m.modules.$id.asset
            if ($an -and $sumsText -notmatch [regex]::Escape($an)) { $missingSums += $an }
        }
        foreach ($n in @('update-manifest.json', 'update-manifest.json.sig')) {
            if ($sumsText -notmatch [regex]::Escape($n)) { $missingSums += $n }
        }
        Assert-Qa -Name 'sha256sums_lists_all_modules' -Condition ($missingSums.Count -eq 0) -Detail ($missingSums -join ', ') -Severity 'severe' -Category 'artifacts'
    } catch {
        Assert-Qa -Name 'manifest_parse' -Condition $false -Detail $_.Exception.Message -Severity 'severe' -Category 'artifacts'
    }
}

# SHA256SUMS covers every line; extensions/ and signatures must verify separately.
$sumsPath = Join-Path $dist 'SHA256SUMS.txt'
if (Test-Path -LiteralPath $sumsPath) {
    $bad = @()
    foreach ($line in (Get-Content -LiteralPath $sumsPath)) {
        if ($line -match '^([0-9a-fA-F]{64})\s+(.+)$') {
            $expected = $Matches[1].ToLowerInvariant(); $name = $Matches[2].Trim()
            $p = Join-Path $dist $name
            if (-not (Test-Path -LiteralPath $p)) { $bad += "$name:missing"; continue }
            $got = (Get-FileHash -LiteralPath $p -Algorithm SHA256).Hash.ToLowerInvariant()
            if ($got -ne $expected) { $bad += "$name:hash" }
        }
    }
    Assert-Qa -Name 'sha256sums_verify' -Condition ($bad.Count -eq 0) -Detail ($bad -join ', ') -Severity 'severe' -Category 'artifacts'
}

# Release binaries carry valid pinned RSA-PSS signatures (ignored release smoke test).
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH" }
$sigOut = & cargo test --manifest-path (Join-Path $repo 'Cargo.toml') release_artifacts_signatures_verify -- --ignored 2>&1 | Out-String
$sigOk = ($LASTEXITCODE -eq 0) -and ($sigOut -cnotmatch '(?m)test result: FAILED')
Assert-Qa -Name 'release_binary_signatures_verify' -Condition $sigOk -Detail ("exit=" + $LASTEXITCODE) -Severity 'severe' -Category 'artifacts'

$msi = Join-Path $dist $msiName
if (Test-Path -LiteralPath $msi) {
    $h = (Get-FileHash -LiteralPath $msi -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Host ("MSI_SHA256 {0}" -f $h)
    Add-QaResult -Name 'msi_sha256_recorded' -Ok $true -Severity 'low' -Detail $h -Category 'artifacts' | Out-Null
}

# RC9.2: the MSI must carry the upgrade dialog (old version, new version, full
# replaced-files list, user-data preservation note), the upgrade properties,
# the version registry rows and the same-version Major Upgrade rule.
if (Test-Path -LiteralPath $msi) {
    $details = @()
    $ok = $false
    try {
        $wi = New-Object -ComObject WindowsInstaller.Installer
        $db = $wi.OpenDatabase($msi, 0)
        function Get-MsiRows([string]$Sql, [int]$Cols) {
            $v = $db.OpenView($Sql)
            [void]$v.Execute()
            $rows = @()
            while ($true) {
                $r = $v.Fetch()
                if ($null -eq $r) { break }
                $c = @(); for ($i = 1; $i -le $Cols; $i++) { try { $c += [string]$r.StringData($i) } catch { $c += '' } }
                $rows += ,$c
            }
            [void]$v.Close()
            return $rows
        }
        $props = @{}; foreach ($row in @(Get-MsiRows 'SELECT Property, Value FROM Property' 2)) { $props[[string]$row[0]] = [string]$row[1] }
        $upg = @(Get-MsiRows 'SELECT UpgradeCode, VersionMax, ActionProperty FROM Upgrade' 3)
        # Same-version Major Upgrade rule: VersionMax tracks the numeric
        # ProductVersion of the build (was hardcoded to 0.2.10 in rc9.2).
        $msiProdVer = ($Version -split '-')[0]
        $upgSame = @($upg | Where-Object { $_[0] -eq '{8E4B7C2A-5D3F-4A6E-9C1B-2F7A0D6E4B91}' -and $_[1] -eq $msiProdVer -and $_[2] -eq 'WIX_UPGRADE_DETECTED' }).Count -ge 1
        $ctrl = @(Get-MsiRows "SELECT Control, Text FROM Control WHERE Dialog_='UpgradeDlg'" 2)
        $dlgText = (@($ctrl | ForEach-Object { [string]$_[1] }) -join "`n")
        $payload = @('DualSenseMouse.exe', 'DualSenseMouse.exe.sig', 'dsm-security.exe', 'dsm-security.sig')
        $missingFiles = @($payload | Where-Object { $dlgText.IndexOf($_, [System.StringComparison]::OrdinalIgnoreCase) -lt 0 })
        $ev = @(Get-MsiRows 'SELECT Dialog_, Control_, Event, Argument, Condition FROM ControlEvent' 5)
        $hasNext = @($ev | Where-Object { $_[0] -eq 'OptionsDlg' -and $_[1] -eq 'Next' -and $_[2] -eq 'NewDialog' -and $_[3] -eq 'UpgradeDlg' -and $_[4] -match 'WIX_UPGRADE_DETECTED' }).Count -ge 1
        $hasInstall = @($ev | Where-Object { $_[0] -eq 'UpgradeDlg' -and $_[1] -eq 'Install' -and $_[2] -eq 'EndDialog' -and $_[3] -eq 'Return' }).Count -ge 1
        $hasBack = @($ev | Where-Object { $_[0] -eq 'VerifyReadyDlg' -and $_[1] -eq 'Back' -and $_[3] -eq 'UpgradeDlg' -and $_[4] -match 'WIX_UPGRADE_DETECTED' }).Count -ge 1
        $reg = @{}; foreach ($row in @(Get-MsiRows 'SELECT Name, Value FROM Registry WHERE Name=''Version'' OR Name=''PreviousVersion'' OR Name=''ProductVersion''' 2)) { $reg[[string]$row[0]] = [string]$row[1] }
        $regOk = ($reg['Version'] -eq '[NEW_VERSION_FULL]') -and ($reg['PreviousVersion'] -eq '[UPGRADE_FROM]') -and ($reg['ProductVersion'] -eq '[ProductVersion]')
        $dlgOk = ($ctrl.Count -ge 11) -and ($missingFiles.Count -eq 0) -and ($dlgText -match '\[OLD_FULL_VERSION\]') -and ($dlgText -match '\[OLD_VER_NUM\]') -and ($dlgText -match '\[NEW_VERSION_FULL\]') -and ($dlgText -match '%LOCALAPPDATA%\\DualSenseMouse') -and ($dlgText -match 'Пользовательские данные не удаляются')
        $ok = ($props['NEW_VERSION_FULL'] -eq $Version) -and ($props['TRAYSTART'] -eq '1') -and ($props['AUTOSTART'] -eq '1') -and $upgSame -and $dlgOk -and $hasNext -and $hasInstall -and $hasBack -and $regOk
        $details += ("new=" + $props['NEW_VERSION_FULL'] + " sameUpgrade=" + $upgSame + " controls=" + $ctrl.Count + " missingFiles=" + ($missingFiles -join ',') + " events=" + $hasNext + "/" + $hasInstall + "/" + $hasBack + " reg=" + $regOk)
    } catch {
        $details += ("error=" + $_.Exception.Message)
    }
    Assert-Qa -Name 'rc92_msi_upgrade_dialog_and_metadata' -Condition $ok -Detail ($details -join '; ') -Severity 'severe' -Category 'artifacts'
}

# RC9.3: multi-size application ICO + embedded exe icon and version resource.
$exePath = Join-Path $dist 'DualSenseMouse.exe'
$icoPath = Join-Path $repo 'installer\assets\dsm.ico'
$icoOk = $false
$exeResOk = $false
$icoDetail = ''
if (Test-Path -LiteralPath $icoPath) {
    $ib = [IO.File]::ReadAllBytes($icoPath)
    if ($ib.Length -ge 22) {
        $count = [int]$ib[4] + ([int]$ib[5] -shl 8)
        $sizes = @()
        for ($i = 0; $i -lt $count; $i++) {
            $e = 6 + 16 * $i
            if ($e + 16 -le $ib.Length) { $sizes += $(if ($ib[$e] -eq 0) { 256 } else { [int]$ib[$e] }) }
        }
        $icoOk = ($count -eq 9) -and ($sizes -contains 16) -and ($sizes -contains 32) -and ($sizes -contains 48) -and ($sizes -contains 256) -and ($ib.Length -gt 50000) -and ($ib.Length -lt 90000)
        $icoDetail = "ico=$($ib.Length)B/$count sizes=$($sizes -join ',')"
    }
}
if (Test-Path -LiteralPath $exePath) {
    $vi = $null
    try {
        $vi = (Get-Item -LiteralPath $exePath).VersionInfo
        Add-Type -AssemblyName System.Drawing
        $ei = [System.Drawing.Icon]::ExtractAssociatedIcon($exePath)
        $exeResOk = ([string]$vi.FileDescription -eq 'Just4Sense Mouse') -and ([string]$vi.ProductName -eq 'Just4Sense Mouse') -and ([string]$vi.CompanyName -match 'Just4') -and ([string]$vi.ProductVersion -eq $Version) -and ($null -ne $ei) -and ($ei.Width -ge 32)
        if ($ei) { $ei.Dispose() }
    } catch { $exeResOk = $false }
    $icoDetail += (" exeRes=" + $exeResOk + " ver=" + $(if ($vi) { [string]$vi.ProductVersion } else { '' }))
}
Assert-Qa -Name 'rc93_app_icon_multisize_and_exe_resources' -Condition ($icoOk -and $exeResOk) -Detail $icoDetail -Severity 'severe' -Category 'artifacts'

$msiScript = Get-Content (Join-Path $repo 'installer\build-msi.ps1') -Raw -Encoding UTF8
$wxsText = Get-Content (Join-Path $repo 'installer\DualSenseMouse.wxs') -Raw -Encoding UTF8
$noDoom = ($msiScript -notmatch 'doom\.exe|doom1\.wad') -and ($wxsText -notmatch 'doom\.exe|doom1\.wad')
Assert-Qa -Name 'installer_excludes_doom_from_payload' -Condition $noDoom -Detail ("msiNoDoom=" + ($msiScript -notmatch 'doom\.exe|doom1\.wad') + " wxsNoDoom=" + ($wxsText -notmatch 'doom\.exe|doom1\.wad')) -Severity 'severe' -Category 'artifacts'

[void](Save-QaReport -Path $OutFile)
