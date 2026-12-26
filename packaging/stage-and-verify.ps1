<#
.SYNOPSIS
  Verifies Windows packaging parity against `hybrid-player/electron-builder.json`
  and stages `win-unpacked` resources (`mpv`, `ffmpeg`, `assets`) for `cargo-packager` / NSIS.

.DESCRIPTION
  Checks:
  1. Metadata parity (`appId`, `productName`, `version`, `nsis.*`) between
     `hybrid-player/electron-builder.json`, `hybrid-player/package.json`,
     `packaging/Packager.toml`, `packaging/bundle-manifest.json`, and `packaging/nsis/installer.nsh`.
  2. All 10 media file associations (`mp4, mkv, webm, avi, mov, mp3, flac, wav, ogg, m4a`).
  3. Presence and minimum byte sizes (`> 1024 B` matching `hybrid_core::binary_resolver::is_usable_file`)
     for `libmpv-2.dll`, `d3dcompiler_43.dll`, `ffmpeg.exe`, `yt-dlp.exe`, `mpv.exe`,
     plus all 6 fonts and 6 icons.
  4. Available Windows packaging tools (`cargo-packager`, `makensis.exe`, `wix`, `rcedit-x64.exe`, `signtool`).
  5. Optional `-Stage`: stages files into `-StagingDir` mirroring `resources/{mpv,ffmpeg,assets}`
     and verifies SHA-256 checksums of every staged file.
#>
[CmdletBinding()]
param(
    [switch]$Stage,
    [switch]$AllowMissingAppExe,
    [switch]$AllowMissingVendorBinaries,
    [string]$VendorDir = "",
    [string]$StagingDir = ""
)

$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
if ([string]::IsNullOrWhiteSpace($StagingDir)) {
    $StagingDir = Join-Path $PSScriptRoot "staging\win-unpacked"
}

$EbPath = Join-Path $RepoRoot "hybrid-player\electron-builder.json"
$PkgJsonPath = Join-Path $RepoRoot "hybrid-player\package.json"
$CargoTomlPath = Join-Path $RepoRoot "Cargo.toml"
$ManifestPath = Join-Path $PSScriptRoot "bundle-manifest.json"
$PackagerTomlPath = Join-Path $PSScriptRoot "Packager.toml"
$NsisHookPath = Join-Path $PSScriptRoot "nsis\installer.nsh"
$NsisMainPath = Join-Path $PSScriptRoot "nsis\hybrid-player.nsi"

foreach ($req in @($CargoTomlPath, $ManifestPath, $PackagerTomlPath, $NsisHookPath, $NsisMainPath)) {
    if (-not (Test-Path $req)) {
        throw "Required packaging file missing: $req"
    }
}

$hasLegacyOracle = (Test-Path $EbPath) -and (Test-Path $PkgJsonPath)
$eb = if ($hasLegacyOracle) { Get-Content $EbPath -Raw | ConvertFrom-Json } else { $null }
$pkg = if ($hasLegacyOracle) { Get-Content $PkgJsonPath -Raw | ConvertFrom-Json } else { $null }
$cargoToml = Get-Content $CargoTomlPath -Raw
$manifest = Get-Content $ManifestPath -Raw | ConvertFrom-Json
$toml = Get-Content $PackagerTomlPath -Raw
$nsh = Get-Content $NsisHookPath -Raw
$nsi = Get-Content $NsisMainPath -Raw

function Resolve-VendorBinaryPath {
    param([pscustomobject]$BinEntry)
    $candidates = [System.Collections.Generic.List[string]]::new()
    if (-not [string]::IsNullOrWhiteSpace($VendorDir)) {
        $candidates.Add((Join-Path $VendorDir $BinEntry.source))
        $candidates.Add((Join-Path $VendorDir (Split-Path $BinEntry.source -Leaf)))
    }
    $candidates.Add((Join-Path $RepoRoot ("vendor\" + $BinEntry.source)))
    $candidates.Add((Join-Path $PSScriptRoot ("vendor\" + $BinEntry.source)))
    if ($BinEntry.PSObject.Properties['legacySource'] -and -not [string]::IsNullOrWhiteSpace($BinEntry.legacySource)) {
        $candidates.Add((Join-Path $RepoRoot $BinEntry.legacySource))
    }
    foreach ($c in $candidates) {
        if (Test-Path -LiteralPath $c -PathType Leaf) {
            return $c
        }
    }
    return $candidates[0]
}

$failures = [System.Collections.Generic.List[string]]::new()
$stagingPathForSafety = [System.IO.Path]::GetFullPath($StagingDir)
$packagingPathForSafety = [System.IO.Path]::GetFullPath($PSScriptRoot)
$stagingRootForSafety = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot "staging"))
$stagingRootTrimmed = $stagingRootForSafety.TrimEnd('\', '/')
$sep = [System.IO.Path]::DirectorySeparatorChar
if ($stagingPathForSafety -eq $packagingPathForSafety -or
    $stagingPathForSafety -eq [System.IO.Path]::GetFullPath($RepoRoot) -or
    $stagingPathForSafety -eq [System.IO.Path]::GetPathRoot($stagingPathForSafety) -or
    -not $stagingPathForSafety.StartsWith($stagingRootTrimmed + $sep, [System.StringComparison]::OrdinalIgnoreCase)) {
    throw "Refusing unsafe staging directory (must be strictly under $stagingRootForSafety): $stagingPathForSafety"
}
# Reject reparse points (symlinks/junctions) at the staging root or anywhere on
# the existing prefix of the requested staging path so recursive deletion cannot
# be redirected outside the staging tree.
$existingProbe = $stagingRootTrimmed
if (Test-Path -LiteralPath $existingProbe) {
    $probeItem = Get-Item -LiteralPath $existingProbe -Force
    if ($probeItem.Attributes -band [System.IO.FileAttributes]::ReparsePoint) {
        throw "Refusing staging directory with reparse point at $existingProbe"
    }
}
$relativeStaging = $stagingPathForSafety.Substring($stagingRootTrimmed.Length).TrimStart('\', '/')
foreach ($segment in ($relativeStaging -split '[\\/]+' | Where-Object { $_ })) {
    $existingProbe = Join-Path $existingProbe $segment
    if (-not (Test-Path -LiteralPath $existingProbe)) { break }
    $probeItem = Get-Item -LiteralPath $existingProbe -Force
    if ($probeItem.Attributes -band [System.IO.FileAttributes]::ReparsePoint) {
        throw "Refusing staging directory with reparse point at $existingProbe"
    }
}

function Assert-Check {
    param([bool]$Condition, [string]$Message)
    if ($Condition) {
        Write-Host "[PASS] $Message"
    } else {
        Write-Host "[FAIL] $Message" -ForegroundColor Red
        $failures.Add($Message) | Out-Null
    }
}

# 1. Core metadata parity (self-contained on clean clones; cross-checks legacy Electron oracle when present)
$expectedVersion = $manifest.version
Assert-Check ($manifest.appId -eq "com.hybridplayer.app") "bundle-manifest.json appId == com.hybridplayer.app"
Assert-Check ($manifest.productName -eq "Hybrid Player") "bundle-manifest.json productName == Hybrid Player"
Assert-Check ($toml -match 'identifier\s*=\s*"com\.hybridplayer\.app"') "Packager.toml identifier == com.hybridplayer.app"
Assert-Check ($nsh -match 'HYBRID_APP_ID\s+"com\.hybridplayer\.app"') "installer.nsh HYBRID_APP_ID == com.hybridplayer.app"
Assert-Check ($nsh -match 'HYBRID_PRODUCT_NAME\s+"' + [regex]::Escape($manifest.productName) + '"') "installer.nsh product name matches bundle-manifest.json"
Assert-Check ($toml -match 'product-name\s*=\s*"Hybrid Player"') "Packager.toml product-name == Hybrid Player"
Assert-Check ($cargoToml -match ('(?ms)\[workspace\.package\][^\[]*version\s*=\s*"' + [regex]::Escape($expectedVersion) + '"')) "Root Cargo.toml [workspace.package] version == $expectedVersion"
Assert-Check ($toml -match ('version\s*=\s*"' + [regex]::Escape($expectedVersion) + '"')) "Packager.toml version == $expectedVersion"
Assert-Check ($nsh -match 'HYBRID_VERSION\s+"' + [regex]::Escape($expectedVersion) + '"') "installer.nsh HYBRID_VERSION == $expectedVersion"

if ($hasLegacyOracle) {
    Assert-Check ($eb.appId -eq $manifest.appId) "electron-builder.json appId matches bundle-manifest.json"
    Assert-Check ($eb.productName -eq $manifest.productName) "electron-builder.json productName matches bundle-manifest.json"
    Assert-Check ($pkg.version -eq $manifest.version) "package.json version matches bundle-manifest.json ($expectedVersion)"
    Assert-Check ($manifest.nsis.oneClick -eq $eb.nsis.oneClick) "NSIS oneClick == $($eb.nsis.oneClick)"
    Assert-Check ($manifest.nsis.allowToChangeInstallationDirectory -eq $eb.nsis.allowToChangeInstallationDirectory) "NSIS allowToChangeInstallationDirectory == $($eb.nsis.allowToChangeInstallationDirectory)"
    Assert-Check ($manifest.nsis.createDesktopShortcut -eq $eb.nsis.createDesktopShortcut) "NSIS createDesktopShortcut == $($eb.nsis.createDesktopShortcut)"
    Assert-Check ($manifest.nsis.createStartMenuShortcut -eq $eb.nsis.createStartMenuShortcut) "NSIS createStartMenuShortcut == $($eb.nsis.createStartMenuShortcut)"
} else {
    Write-Host "[INFO] Legacy hybrid-player/ oracle not present (clean clone); verifying tracked Rust manifests directly."
    Assert-Check ($manifest.nsis.oneClick -eq $false) "NSIS oneClick == false"
    Assert-Check ($manifest.nsis.allowToChangeInstallationDirectory -eq $true) "NSIS allowToChangeInstallationDirectory == true"
    Assert-Check ($manifest.nsis.createDesktopShortcut -eq $true) "NSIS createDesktopShortcut == true"
    Assert-Check ($manifest.nsis.createStartMenuShortcut -eq $true) "NSIS createStartMenuShortcut == true"
}

# 3. File associations parity (all 10 extensions across manifests + installer hooks)
$mfExts = @($manifest.fileAssociations | ForEach-Object { $_.ext })
Assert-Check ($mfExts.Count -eq 10) "bundle-manifest.json defines 10 file associations ($($mfExts -join ', '))"
if ($hasLegacyOracle) {
    $ebExts = @($eb.fileAssociations | ForEach-Object { $_.ext })
    Assert-Check (($ebExts -join ',') -eq ($mfExts -join ',')) "bundle-manifest.json fileAssociations match electron-builder.json 1:1"
}

foreach ($assoc in $manifest.fileAssociations) {
    $ext = $assoc.ext
    $name = $assoc.name
    $inToml = $toml -match ('extensions\s*=\s*\["' + [regex]::Escape($ext) + '"\]')
    $inNshReg = $nsh -match ('HYBRID_REGISTER_EXT\s+"' + [regex]::Escape($ext) + '"\s+"' + [regex]::Escape($name) + '"')
    $inNshUnreg = $nsh -match ('HYBRID_UNREGISTER_EXT\s+"' + [regex]::Escape($ext) + '"')
    Assert-Check ($inToml -and $inNshReg -and $inNshUnreg) "Association .$ext ($name) present in Packager.toml + installer.nsh register/unregister"
}

# 4. Required DLLs / EXEs / Assets check
foreach ($bin in $manifest.binaries) {
    $srcPath = Resolve-VendorBinaryPath $bin
    $exists = Test-Path $srcPath
    if ($exists) {
        $len = (Get-Item $srcPath).Length
        $sizeOk = $len -ge [int64]$bin.minBytes
        Assert-Check $sizeOk "Binary $($bin.source) exists ($len bytes >= $($bin.minBytes))"
    } elseif ($bin.required -and -not $AllowMissingVendorBinaries) {
        Assert-Check $false "Required vendor binary missing (pass -VendorDir <dir> or -AllowMissingVendorBinaries): $($bin.source)"
    } elseif ($bin.required) {
        Write-Host "[INFO] Vendor binary absent (-AllowMissingVendorBinaries): $($bin.source)"
    } else {
        Write-Host "[SKIP] Optional binary absent: $($bin.source)"
    }
}

foreach ($assetRel in $manifest.assets) {
    $assetPath = Join-Path $RepoRoot $assetRel
    $exists = Test-Path $assetPath
    $len = if ($exists) { (Get-Item $assetPath).Length } else { 0 }
    Assert-Check ($exists -and $len -gt 0) "Asset $assetRel present ($len bytes)"
}

# Also check Packager.toml binary name parity and `{ src, target = "resources/..." }` resource mappings
Assert-Check ($toml -match 'path\s*=\s*"staging/win-unpacked/Hybrid Player\.exe"') "Packager.toml main binary path aligns with Hybrid Player.exe"
Assert-Check ($nsh -match '\$INSTDIR\\Hybrid Player\.exe') "installer.nsh launches/registers Hybrid Player.exe"
Assert-Check (($nsi -match '(?ms)Function \.onInit\s+SetRegView 64') -and ($nsi -match '(?ms)Function un\.onInit\s+SetRegView 64')) "hybrid-player.nsi sets 64-bit registry view (SetRegView 64) in .onInit and un.onInit"
foreach ($targetRel in @(
    "resources/mpv/libmpv-2.dll",
    "resources/mpv/d3dcompiler_43.dll",
    "resources/mpv/yt-dlp.exe",
    "resources/ffmpeg/ffmpeg.exe",
    "resources/assets/fonts",
    "resources/mpv/mpv.exe",
    "resources/assets/icons"
)) {
    $hasMapping = $toml -match ('target\s*=\s*"' + [regex]::Escape($targetRel) + '"')
    Assert-Check $hasMapping "Packager.toml maps resource target '$targetRel'"
}
Assert-Check ($toml -match [regex]::Escape("icon.ico")) "Packager.toml includes icon 'icon.ico'"

# 5. App binary check (optional pre-Phase 5)
$appExePath = Join-Path $RepoRoot $manifest.sourceBinary
$hasAppExe = Test-Path $appExePath
if ($hasAppExe) {
    Write-Host "[PASS] Built desktop binary present: $appExePath"
} elseif ($AllowMissingAppExe) {
    Write-Host "[INFO] Desktop binary not yet built (expected pre-Phase 5): $appExePath"
} else {
    Assert-Check $false "Desktop binary missing (build hybrid-app first or pass -AllowMissingAppExe): $appExePath"
}

# 6. Tool availability report
Write-Host ""
Write-Host "--- Windows Packaging Tool Probe ---"
$ebNsis = Get-ChildItem "$env:LOCALAPPDATA\electron-builder\Cache\nsis" -Recurse -Filter "makensis.exe" -ErrorAction SilentlyContinue | Select-Object -First 1
$ebRcedit = Get-ChildItem "$env:LOCALAPPDATA\electron-builder\Cache\winCodeSign" -Recurse -Filter "rcedit-x64.exe" -ErrorAction SilentlyContinue | Select-Object -First 1

$toolProbe = @(
    @{ Name = "cargo-packager"; Path = (Get-Command "cargo-packager" -ErrorAction SilentlyContinue).Source },
    @{ Name = "makensis (PATH)"; Path = (Get-Command "makensis" -ErrorAction SilentlyContinue).Source },
    @{ Name = "makensis (electron-builder cache)"; Path = if ($ebNsis) { $ebNsis.FullName } else { $null } },
    @{ Name = "rcedit-x64 (electron-builder cache)"; Path = if ($ebRcedit) { $ebRcedit.FullName } else { $null } },
    @{ Name = "wix"; Path = (Get-Command "wix" -ErrorAction SilentlyContinue).Source },
    @{ Name = "candle"; Path = (Get-Command "candle" -ErrorAction SilentlyContinue).Source },
    @{ Name = "light"; Path = (Get-Command "light" -ErrorAction SilentlyContinue).Source },
    @{ Name = "signtool"; Path = (Get-Command "signtool" -ErrorAction SilentlyContinue).Source }
)
foreach ($t in $toolProbe) {
    $status = if ($t.Path) { $t.Path } else { "<not installed>" }
    Write-Host ("  {0,-36} : {1}" -f $t.Name, $status)
}

# 7. Optional Staging + SHA-256 parity verification
if ($Stage) {
    Write-Host ""
    Write-Host "--- Staging win-unpacked layout to $StagingDir ---"
    if (Test-Path $StagingDir) {
        Remove-Item $StagingDir -Recurse -Force
    }
    New-Item -ItemType Directory -Path $StagingDir -Force | Out-Null

    if ($hasAppExe) {
        $stagedAppExe = Join-Path $StagingDir $manifest.binaryName
        Copy-Item $appExePath $stagedAppExe -Force
        $appSrcHash = (Get-FileHash $appExePath -Algorithm SHA256).Hash
        $appDstHash = (Get-FileHash $stagedAppExe -Algorithm SHA256).Hash
        Assert-Check ($appSrcHash -eq $appDstHash) "Staged $($manifest.binaryName) SHA-256 verified"
    }

    foreach ($bin in $manifest.binaries) {
        $srcPath = Resolve-VendorBinaryPath $bin
        if (-not (Test-Path $srcPath)) { continue }
        $dstPath = Join-Path $StagingDir $bin.dest
        New-Item -ItemType Directory -Path (Split-Path $dstPath -Parent) -Force | Out-Null
        Copy-Item $srcPath $dstPath -Force
        $srcHash = (Get-FileHash $srcPath -Algorithm SHA256).Hash
        $dstHash = (Get-FileHash $dstPath -Algorithm SHA256).Hash
        Assert-Check ($srcHash -eq $dstHash) "Staged $($bin.dest) SHA-256 verified"
    }

    foreach ($assetRel in $manifest.assets) {
        $srcPath = Join-Path $RepoRoot $assetRel
        $subRel = "resources/" + ($assetRel -replace '^hybrid-player[/\\]', '')
        $dstPath = Join-Path $StagingDir $subRel
        New-Item -ItemType Directory -Path (Split-Path $dstPath -Parent) -Force | Out-Null
        Copy-Item $srcPath $dstPath -Force
        $srcHash = (Get-FileHash $srcPath -Algorithm SHA256).Hash
        $dstHash = (Get-FileHash $dstPath -Algorithm SHA256).Hash
        Assert-Check ($srcHash -eq $dstHash) "Staged $subRel SHA-256 verified"
    }

    # Verify packaged resource folder tree matches `hybrid_core::binary_resolver` expectations
    if (-not $AllowMissingVendorBinaries) {
        Assert-Check (Test-Path (Join-Path $StagingDir "resources\mpv\libmpv-2.dll")) "Staged layout contains resources/mpv/libmpv-2.dll"
        Assert-Check (Test-Path (Join-Path $StagingDir "resources\mpv\d3dcompiler_43.dll")) "Staged layout contains resources/mpv/d3dcompiler_43.dll"
        Assert-Check (Test-Path (Join-Path $StagingDir "resources\mpv\yt-dlp.exe")) "Staged layout contains resources/mpv/yt-dlp.exe"
        Assert-Check (Test-Path (Join-Path $StagingDir "resources\mpv\mpv.exe")) "Staged layout contains resources/mpv/mpv.exe"
        Assert-Check (Test-Path (Join-Path $StagingDir "resources\ffmpeg\ffmpeg.exe")) "Staged layout contains resources/ffmpeg/ffmpeg.exe"
    }
    Assert-Check ((Get-ChildItem (Join-Path $StagingDir "resources\assets\fonts") -File).Count -eq 6) "Staged layout contains all 6 font files"
    Assert-Check ((Get-ChildItem (Join-Path $StagingDir "resources\assets\icons") -File).Count -eq 6) "Staged layout contains all 6 icon files"
}

Write-Host ""
if ($failures.Count -gt 0) {
    Write-Host "Packaging verification FAILED ($($failures.Count) failures)." -ForegroundColor Red
    exit 1
}

Write-Host "Packaging verification PASSED (0 failures)." -ForegroundColor Green
exit 0
