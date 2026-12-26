<#
.SYNOPSIS
  Builds a production Windows x64 NSIS installer for the Rust desktop app.

.DESCRIPTION
  Builds hybrid-app in release mode, stages and verifies all native resources,
  then compiles packaging/nsis/hybrid-player.nsi. No installer is executed and no
  shortcuts, file associations, or registry entries are changed on the build host.

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File packaging/build-windows.ps1

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File packaging/build-windows.ps1 -SkipBuild
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [string]$MakeNsis = "",
    [string]$OutDir = "",
    [string]$VendorDir = "",
    [string]$SignCertSha1 = $env:SIGN_CERT_SHA1,
    [string]$TimestampUrl = "http://timestamp.digicert.com"
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$StageDir = Join-Path $PSScriptRoot "staging\win-unpacked"
$NsiScript = Join-Path $PSScriptRoot "nsis\hybrid-player.nsi"
$Manifest = Get-Content (Join-Path $PSScriptRoot "bundle-manifest.json") -Raw | ConvertFrom-Json

if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $PSScriptRoot "dist"
}
New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
$OutDir = (Resolve-Path $OutDir).Path
$OutputFile = Join-Path $OutDir "$($Manifest.productName)-$($Manifest.version)-x64-setup.exe"

if (-not $SkipBuild) {
    Push-Location $RepoRoot
    try {
        & cargo build --release -p hybrid-app
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
}

$stageArgs = @{ Stage = $true }
if (-not [string]::IsNullOrWhiteSpace($VendorDir)) {
    $stageArgs["VendorDir"] = $VendorDir
}
& (Join-Path $PSScriptRoot "stage-and-verify.ps1") @stageArgs
if ($LASTEXITCODE -ne 0) {
    throw "Staging verification failed with exit code $LASTEXITCODE"
}

function Invoke-AuthenticodeSign {
    param([string]$TargetFile)
    if ([string]::IsNullOrWhiteSpace($SignCertSha1)) {
        return
    }
    $signtool = (Get-Command "signtool.exe" -ErrorAction SilentlyContinue).Source
    if ([string]::IsNullOrWhiteSpace($signtool)) {
        throw "SIGN_CERT_SHA1 was provided, but signtool.exe was not found on PATH."
    }
    & $signtool sign /sha1 $SignCertSha1 /fd SHA256 /tr $TimestampUrl /td SHA256 /d "$($Manifest.productName)" $TargetFile
    if ($LASTEXITCODE -ne 0) {
        throw "signtool failed for $TargetFile (exit code $LASTEXITCODE)"
    }
    Write-Host "Signed:    $TargetFile"
}

Invoke-AuthenticodeSign (Join-Path $StageDir $Manifest.binaryName)

if ([string]::IsNullOrWhiteSpace($MakeNsis)) {
    $command = Get-Command "makensis.exe" -ErrorAction SilentlyContinue
    if ($command) {
        $MakeNsis = $command.Source
    } else {
        $cacheRoot = Join-Path $env:LOCALAPPDATA "electron-builder\Cache\nsis"
        $cached = Get-ChildItem $cacheRoot -Recurse -Filter "makensis.exe" -ErrorAction SilentlyContinue |
            Sort-Object FullName |
            Select-Object -First 1
        if ($cached) {
            $MakeNsis = $cached.FullName
        }
    }
}
if ([string]::IsNullOrWhiteSpace($MakeNsis) -or -not (Test-Path $MakeNsis -PathType Leaf)) {
    throw "makensis.exe was not found. Install NSIS 3.x or pass -MakeNsis <path-to-makensis.exe>."
}

# Pass native arguments cleanly for both PowerShell 7+ (Standard argument passing)
# and Windows PowerShell 5.1 (where embedded quotes are needed around spaces).
if ($PSVersionTable.PSVersion.Major -ge 7) {
    $arguments = @(
        "/V2",
        "/DHYBRID_STAGE_DIR=$StageDir",
        "/DHYBRID_OUTPUT_FILE=$OutputFile",
        $NsiScript
    )
} else {
    $arguments = @(
        "/V2",
        "`"/DHYBRID_STAGE_DIR=$StageDir`"",
        "`"/DHYBRID_OUTPUT_FILE=$OutputFile`"",
        "`"$NsiScript`""
    )
}
& $MakeNsis @arguments
if ($LASTEXITCODE -ne 0) {
    throw "makensis failed with exit code $LASTEXITCODE"
}
if (-not (Test-Path $OutputFile -PathType Leaf) -or (Get-Item $OutputFile).Length -le 0) {
    throw "NSIS did not produce a non-empty installer: $OutputFile"
}

Invoke-AuthenticodeSign $OutputFile

$hash = (Get-FileHash $OutputFile -Algorithm SHA256).Hash
Write-Host "Installer: $OutputFile"
Write-Host "SHA-256:  $hash"
if ([string]::IsNullOrWhiteSpace($SignCertSha1)) {
    Write-Warning "Installer is unsigned. Pass -SignCertSha1 <thumbprint> or set SIGN_CERT_SHA1 for Authenticode signing."
}
Write-Host "Build-only verification complete; installer was not executed."
