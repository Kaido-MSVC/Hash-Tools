#Requires -Version 7.0
<#
  建置 Hash Tools 的 Windows x64 MSI。
  - EXE 與文件直接取自已發布的 Portable ZIP，並以 SHA-256 核對。
  - 不編譯任何自訂動作；僅使用 WiX 7.0.1 與 WixToolset.UI.wixext 7.0.1。
  - 產物輸出到尚未存在的資料夾，不覆寫既有候選或 Portable ZIP。
  - 授權條文資料夾由 -LicensesDir 指定，未指定時讀取環境變數 HASHTOOLS_LICENSES_DIR。
#>
[CmdletBinding()]
param(
    [ValidatePattern('^\d+\.\d+\.\d+$')]
    [string]$Version = '0.4.0',
    [string]$LicensesDir = $env:HASHTOOLS_LICENSES_DIR,
    [string]$OutputDirectory = (Join-Path $PSScriptRoot ('../dist/_local/msi-test-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))),
    [string]$PortablePath = (Join-Path $PSScriptRoot "../dist/v$Version/Hash-Tools-$Version-x64-Portable.zip"),
    # 預設值為 dist/v0.3.0 定版 ZIP 與其 EXE 的 SHA-256。重新產生 ZIP 後必須同步更新。
    [string]$PortableHash = 'd67e6d66d33a46a054c4ea3f991ef3e9a758db84b552db525c7c9a46bd2f6f8d',
    [string]$ExeHash = '0eb36d8183cb80098e6456ae1438459fb24665a17764467d4bd7608113c50f8d'
)

$ErrorActionPreference = 'Stop'
if (!$LicensesDir) {
    throw '未指定授權條文資料夾。請使用 -LicensesDir，或設定環境變數 HASHTOOLS_LICENSES_DIR。'
}
$wixLicensePath = Join-Path $LicensesDir 'MS-RL.txt'
if (!(Test-Path -LiteralPath $wixLicensePath -PathType Leaf)) {
    throw "找不到授權條文：$wixLicensePath"
}
$root = Split-Path -Parent $PSScriptRoot
$installerSource = Join-Path $root 'installer/v0.4.0'
$portableName = Split-Path -Leaf $PortablePath
$portable = $PortablePath
$msiName = "Hash-Tools-$Version-x64.msi"
$wixVersion = '7.0.1'
# ICE38：主程式元件改以檔案作為 KeyPath，讓維護模式可由 Windows Installer 註冊取得安裝位置。
# 本套件為 perUser 且不使用漫遊設定檔目錄，其餘元件仍以 HKCU 為 KeyPath。
$suppressedIces = @('ICE38')

function Assert-Hash([string]$Path, [string]$Expected) {
    if ((Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ne $Expected) {
        throw "SHA-256 不符：$Path"
    }
}

function Invoke-Validate([string]$Msi) {
    $iceArgs = foreach ($ice in $suppressedIces) { '-sice'; $ice }
    & wix msi validate @iceArgs $Msi
    if ($LASTEXITCODE -ne 0) {
        throw "ICE 驗證失敗：$Msi"
    }
}

function Set-InstallerElevation([string]$Msi) {
    # WiX 4 以後的 perUser 套件會在 Word Count 設定「不需提升權限」位元 (8)。
    # 清除此位元後維持 ALLUSERS 未設定，由 Windows Installer 以標準 UAC 提升交易。
    # v0.1.0 未提升權限。升級中途失敗時，復原動作無法寫回舊版產品登錄（錯誤 1401、1406），
    # 之後的移除與重新安裝也會失敗，因此保留提升。
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $database = $installer.OpenDatabase($Msi, 1)
    $summary = $database.SummaryInformation(1)
    $flags = [int]$summary.Property(15)
    if ($flags -ne 10) {
        throw "預期 WiX 產生的 x64 perUser 套件摘要值為 10，實際值為 $flags。"
    }
    $null = $summary.GetType().InvokeMember('Property', 'SetProperty', $null, $summary, @(15, 2))
    $summary.Persist()
    $database.Commit()
    $null = [Runtime.InteropServices.Marshal]::FinalReleaseComObject($summary)
    $null = [Runtime.InteropServices.Marshal]::FinalReleaseComObject($database)

    $database = $installer.OpenDatabase($Msi, 0)
    $summary = $database.SummaryInformation(0)
    if ([int]$summary.Property(15) -ne 2) {
        throw 'MSI 提升權限宣告寫入後驗證失敗。'
    }
    $view = $database.OpenView('SELECT `Property` FROM `Property` WHERE `Property` = ''ALLUSERS'' OR `Property` = ''MSIINSTALLPERUSER''')
    $view.Execute()
    if ($null -ne $view.Fetch()) {
        throw 'MSI 含有會改變 perUser 安裝範圍的屬性。'
    }
    $view.Close()
    foreach ($comObject in @($view, $summary, $database, $installer)) {
        $null = [Runtime.InteropServices.Marshal]::FinalReleaseComObject($comObject)
    }
}

Assert-Hash $portable $portableHash
if ((& wix --version) -notmatch ('^' + [regex]::Escape($wixVersion) + '(\+|$)') -or $LASTEXITCODE -ne 0) {
    throw "需要 WiX $wixVersion。"
}
$extensions = & wix extension list --global
if ($LASTEXITCODE -ne 0 -or $extensions -notcontains "WixToolset.UI.wixext $wixVersion") {
    throw "需要全域 WixToolset.UI.wixext $wixVersion。"
}

$output = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
if (Test-Path -LiteralPath $output) {
    throw "輸出資料夾已存在：$output。請改用另一個輸出資料夾。"
}

$work = Join-Path $root ('target/msi-package-' + (Get-Date -Format 'yyyyMMdd-HHmmss-fff'))
$stage = Join-Path $work 'payload'
$null = New-Item -ItemType Directory -Path (Join-Path $stage 'licenses') -Force
$payload = @(
    'HashTools.exe', 'README.md', 'LICENSE', 'CHANGELOG.md',
    'licenses/components.tsv', 'licenses/THIRD-PARTY-LICENSES.txt'
)
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [IO.Compression.ZipFile]::OpenRead($portable)
try {
    foreach ($relativePath in $payload) {
        $entry = $zip.GetEntry("Hash-Tools/$relativePath")
        if ($null -eq $entry) {
            throw "正式 ZIP 缺少預期項目：$relativePath"
        }
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $stage $relativePath))
    }
}
finally {
    $zip.Dispose()
}
Assert-Hash (Join-Path $stage 'HashTools.exe') $exeHash
Assert-Hash (Join-Path $stage 'LICENSE') (Get-FileHash -LiteralPath (Join-Path $root 'LICENSE')).Hash

# 應用程式清冊沿用正式 ZIP，僅將 WiX 項目更新為實際使用的 7.0.1。
$wixSource = "https://github.com/wixtoolset/wix/tree/v$wixVersion"
$inventoryPath = Join-Path $stage 'licenses/components.tsv'
$inventory = [IO.File]::ReadAllText($inventoryPath)
$wixRow = "WiX standard MSI UI`t$wixVersion`tMSI only`tMS-RL`t$wixSource`tMS-RL.txt"
$wixRowPattern = '(?m)^WiX standard MSI UI\t[^\r\n]*'
if ([regex]::Matches($inventory, $wixRowPattern).Count -ne 1) {
    throw '正式 ZIP 的 WiX 授權清冊格式有異，請先確認來源。'
}
[IO.File]::WriteAllText($inventoryPath, [regex]::Replace($inventory, $wixRowPattern, $wixRow))

$noticesPath = Join-Path $stage 'licenses/THIRD-PARTY-LICENSES.txt'
$notices = [IO.File]::ReadAllText($noticesPath)
$oldSection = 'WiX 7.0.0 standard MSI UI | Copyright (c) .NET Foundation and contributors.'
$sectionOffset = $notices.IndexOf($oldSection, [StringComparison]::Ordinal)
if ($sectionOffset -lt 0) {
    throw '正式 ZIP 缺少 WiX 授權聲明。'
}
$wixLicense = [IO.File]::ReadAllText($wixLicensePath)
$wixNotice = "WiX $wixVersion standard MSI UI | Copyright (c) .NET Foundation and contributors."
[IO.File]::WriteAllText($noticesPath, $notices.Substring(0, $sectionOffset) +
    "$wixNotice`n$('=' * 72)`nSource code: $wixSource`n`n$wixLicense`n")
Copy-Item -LiteralPath (Join-Path $root 'THIRD-PARTY-NOTICES.md') -Destination $stage

$rtf = Join-Path $work 'LICENSE.rtf'
$license = [IO.File]::ReadAllText((Join-Path $stage 'LICENSE'))
$rtfText = $license.Replace('\', '\\').Replace('{', '\{').Replace('}', '\}').
    Replace("`r", '').Replace("`n", '\par ')
[IO.File]::WriteAllText($rtf, '{\rtf1\ansi\fs20 ' + $rtfText + '}', [Text.Encoding]::ASCII)

$builtMsi = Join-Path $work $msiName
$wixArgs = @(
    'build', '-arch', 'x64', '-ext', "WixToolset.UI.wixext/$wixVersion", '-culture', 'en-US',
    '-loc', (Join-Path $installerSource 'en-US.wxl'),
    '-d', "StageDir=$stage", '-d', "AppVersion=$Version", '-d', "LicenseRtf=$rtf",
    '-d', "IconPath=$(Join-Path $root 'assets/hash-tools.ico')",
    '-pdbtype', 'none', '-out', $builtMsi, (Join-Path $installerSource 'hash-tools.wxs')
)
& wix @wixArgs
if ($LASTEXITCODE -ne 0) {
    throw 'WiX 建置失敗。'
}
Invoke-Validate $builtMsi

# 以管理安裝解出 MSI 實際內容，核對 EXE 與 Portable ZIP 位元組相同。不寫入安裝登錄。
$extract = Join-Path $work 'admin-extract'
$adminLog = Join-Path $work 'admin-extract.log'
$process = Start-Process -FilePath msiexec.exe -Wait -PassThru -ArgumentList @(
    '/a', "`"$builtMsi`"", '/qn', "TARGETDIR=`"$extract`"", '/l*v', "`"$adminLog`"")
if ($process.ExitCode -ne 0) {
    throw "管理安裝解出失敗（$($process.ExitCode)），請見 $adminLog"
}
$extractedExe = Get-ChildItem -LiteralPath $extract -Recurse -Filter 'HashTools.exe' -File
if (@($extractedExe).Count -ne 1) {
    throw 'MSI 內的 HashTools.exe 數量不是 1。'
}
Assert-Hash $extractedExe.FullName $exeHash

Set-InstallerElevation $builtMsi
Invoke-Validate $builtMsi
Assert-Hash $portable $portableHash

$null = New-Item -ItemType Directory -Path $output
$msi = Join-Path $output $msiName
[IO.File]::Copy($builtMsi, $msi)
$msiHash = (Get-FileHash -LiteralPath $msi -Algorithm SHA256).Hash.ToLowerInvariant()
$lines = @("$portableHash *$portableName", "$msiHash *$msiName")
$checksums = Join-Path $output 'SHA256SUMS.candidate.txt'
[IO.File]::WriteAllText($checksums, ($lines -join "`n") + "`n", [Text.Encoding]::ASCII)
Write-Output $msi
Write-Output "SHA-256 $msiHash"
