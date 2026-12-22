#Requires -Version 7.0
<#
.SYNOPSIS
  建置 Hash Tools 的 Portable ZIP、MSI 與 SHA256SUMS.txt。
.DESCRIPTION
  產物輸出到 dist/v<版本>-rc-<時間>，不覆寫既有檔案。需要 Rust、Python、WiX 7.0.1 與 WixToolset.UI.wixext 7.0.1。
.PARAMETER Version
  發行版本，必須與 Cargo.toml 相同。
.PARAMETER LicensesDir
  存放 SPDX 授權條文（例如 MIT.txt、Apache-2.0.txt、MS-RL.txt）的資料夾。未指定時讀取環境變數 HASHTOOLS_LICENSES_DIR。
.EXAMPLE
  pwsh -File scripts/package.ps1 -LicensesDir <授權條文資料夾>
#>
param(
    [ValidatePattern('^\d+\.\d+\.\d+$')]
    [string]$Version = '0.4.0',
    [string]$LicensesDir = $env:HASHTOOLS_LICENSES_DIR
)

$ErrorActionPreference = 'Stop'
if (!$LicensesDir) {
    throw '未指定授權條文資料夾。請使用 -LicensesDir，或設定環境變數 HASHTOOLS_LICENSES_DIR。'
}
if (!(Test-Path -LiteralPath $LicensesDir -PathType Container)) {
    throw "找不到授權條文資料夾：$LicensesDir"
}
$LicensesDir = (Resolve-Path -LiteralPath $LicensesDir).ProviderPath
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    $manifest = Get-Content -Raw -LiteralPath (Join-Path $root 'Cargo.toml')
    $versionLine = '^version\s*=\s*"{0}"\s*$' -f [regex]::Escape($Version)
    if ($manifest -notmatch "(?m)$versionLine") {
        throw '發行套件版本必須與 Cargo.toml 相同。'
    }

    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path ([Environment]::GetFolderPath('UserProfile')) '.cargo' }
    $toolchain = & rustc --print sysroot
    if ($LASTEXITCODE -ne 0) { throw '找不到 Rust 工具鏈。' }
    $rustFlags = @('-C', 'target-feature=+crt-static')
    foreach ($mapping in @(@($root, '/hash-tools'), @($cargoHome, '/cargo'), @($toolchain, '/rust-toolchain'))) {
        $prefix = [IO.Path]::GetFullPath($mapping[0])
        $rustFlags += "--remap-path-prefix=$prefix=$($mapping[1])"
        $rustFlags += "--remap-path-prefix=$($prefix.Replace('\', '/'))=$($mapping[1])"
    }
    $targetDir = Join-Path $root 'target\distribution'
    $savedRustFlags = $env:CARGO_ENCODED_RUSTFLAGS
    try {
        $env:CARGO_ENCODED_RUSTFLAGS = $rustFlags -join [char]31
        & cargo build --offline --locked --release --target-dir $targetDir
        if ($LASTEXITCODE -ne 0) { throw 'Release 建置失敗。' }
    }
    finally {
        $env:CARGO_ENCODED_RUSTFLAGS = $savedRustFlags
    }

    $stamp = Get-Date -Format 'yyyyMMdd-HHmmss-fff'
    $package = Join-Path $root "dist\v$Version-rc-$stamp"
    $stage = Join-Path $package 'Hash-Tools'
    $licenses = Join-Path $stage 'licenses'
    $null = New-Item -ItemType Directory -Path $licenses
    $files = @('README.md', 'LICENSE', 'CHANGELOG.md', 'THIRD-PARTY-NOTICES.md')
    Copy-Item -LiteralPath $files -Destination $stage
    Copy-Item -LiteralPath (Join-Path $targetDir 'release\hash-tools.exe') -Destination (Join-Path $stage 'HashTools.exe')

    & python (Join-Path $PSScriptRoot 'licenses.py') $licenses --licenses-dir $LicensesDir
    if ($LASTEXITCODE -ne 0) { throw '授權聲明彙整失敗。' }

    $zip = Join-Path $package "Hash-Tools-$Version-x64-Portable.zip"
    Compress-Archive -LiteralPath $stage -DestinationPath $zip -CompressionLevel Optimal
    $exe = Join-Path $stage 'HashTools.exe'
    $zipHash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
    $exeHash = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash.ToLowerInvariant()

    $msiOutput = Join-Path $package 'msi'
    & (Join-Path $PSScriptRoot 'package-msi.ps1') -Version $Version -LicensesDir $LicensesDir -OutputDirectory $msiOutput -PortablePath $zip -PortableHash $zipHash -ExeHash $exeHash | Write-Host
    $msi = Join-Path $package "Hash-Tools-$Version-x64.msi"
    Move-Item -LiteralPath (Join-Path $msiOutput "Hash-Tools-$Version-x64.msi") -Destination $msi
    Remove-Item -LiteralPath $msiOutput -Recurse

    $sums = foreach ($artifact in @($exe, $msi, $zip)) {
        $hash = (Get-FileHash -LiteralPath $artifact -Algorithm SHA256).Hash.ToLowerInvariant()
        $relative = [IO.Path]::GetRelativePath($package, $artifact).Replace('\', '/')
        '{0} *{1}' -f $hash, $relative
    }
    $lf = [string][char]10
    [IO.File]::WriteAllText((Join-Path $package 'SHA256SUMS.txt'), ($sums -join $lf) + $lf, [Text.Encoding]::ASCII)
    Write-Output $package
}
finally {
    Pop-Location
}
