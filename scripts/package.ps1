param(
    [ValidatePattern('^\d+\.\d+\.\d+$')]
    [string]$Version = '0.1.0'
)

$ErrorActionPreference = 'Stop'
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

    & python (Join-Path $PSScriptRoot 'licenses.py') $licenses
    if ($LASTEXITCODE -ne 0) { throw '授權聲明彙整失敗。' }

    $guardDir = Join-Path $targetDir 'installer'
    $null = New-Item -ItemType Directory -Path $guardDir -Force
    $rtf = Join-Path $guardDir 'installer-license.rtf'
    $text = [IO.File]::ReadAllText((Join-Path $root 'LICENSE'))
    $rtfContent = $text.Replace('\', '\\').Replace('{', '\{').Replace('}', '\}').Replace([string][char]13, '').Replace([string][char]10, '\par ')
    [IO.File]::WriteAllText($rtf, '{\rtf1\ansi\fs20 ' + $rtfContent + '}', [Text.Encoding]::ASCII)

    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    $vcvars = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -find 'VC\Auxiliary\Build\vcvars64.bat' | Select-Object -First 1
    if (!$vcvars) { throw '找不到 MSVC x64 工具鏈。' }
    $guardSource = Join-Path $root 'installer\check-destination.c'
    $guard = Join-Path $guardDir 'check-destination.dll'
    Push-Location $guardDir
    try {
        $buildGuard = 'call "{0}" && cl /nologo /utf-8 /W4 /WX /O2 /MT /LD "{1}" msi.lib advapi32.lib /link /OUT:"{2}"' -f $vcvars, $guardSource, $guard
        & cmd.exe /d /c $buildGuard | Write-Host
        if ($LASTEXITCODE -ne 0) { throw 'MSI 安裝位置檢查元件建置失敗。' }
    }
    finally {
        Pop-Location
    }

    $msi = Join-Path $package "Hash-Tools-$Version-x64.msi"
    $wixArgs = @(
        'build', '-arch', 'x64', '-ext', 'WixToolset.UI.wixext', '-culture', 'zh-TW',
        '-d', "StageDir=$stage", '-d', "AppVersion=$Version", '-d', "LicenseRtf=$rtf",
        '-d', "IconPath=$(Join-Path $root 'assets\hash-tools.ico')",
        '-d', "DestinationGuard=$guard",
        '-pdbtype', 'none', '-out', $msi, (Join-Path $root 'installer\hash-tools.wxs')
    )
    & wix @wixArgs
    if ($LASTEXITCODE -ne 0) { throw 'MSI 建置失敗。' }

    $zip = Join-Path $package "Hash-Tools-$Version-x64-Portable.zip"
    Compress-Archive -LiteralPath $stage -DestinationPath $zip -CompressionLevel Optimal
    $exe = Join-Path $stage 'HashTools.exe'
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
