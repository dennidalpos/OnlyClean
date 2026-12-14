#Requires -Version 7
<#
.SYNOPSIS
  Builds the release binaries and the OnlyClean MSI into .\artifacts.
.EXAMPLE
  pwsh scripts\build-msi.ps1
#>
[CmdletBinding()]
param(
    [switch]$SkipCargo
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Push-Location $root
try {
    $version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value
    if (-not $version) { throw 'versione non trovata in Cargo.toml' }

    if (-not $SkipCargo) {
        cargo build --release --locked -p onlyclean-cli -p onlyclean-service -p onlyclean-tray
        if ($LASTEXITCODE) { throw 'cargo build non riuscito' }
    }

    dotnet tool restore | Out-Null
    if ($LASTEXITCODE) { throw 'dotnet tool restore non riuscito' }
    # Extensions are cached in .wix\ (ignored by git).
    if (-not (Test-Path .wix\extensions\WixToolset.Util.wixext\5.0.2)) {
        dotnet wix extension add WixToolset.Util.wixext/5.0.2
        if ($LASTEXITCODE) { throw 'estensione WiX Util non installata' }
    }
    if (-not (Test-Path .wix\extensions\WixToolset.UI.wixext\5.0.2)) {
        dotnet wix extension add WixToolset.UI.wixext/5.0.2
        if ($LASTEXITCODE) { throw 'estensione WiX UI non installata' }
    }

    # License.rtf for the WixUI license page, generated from LICENSE so the
    # repository keeps a single copy of the text.
    $rtfBody = (Get-Content LICENSE -Raw) -replace '\r', '' -replace '\\', '\\' -replace '\{', '\{' -replace '\}', '\}' -replace '\n', "\par`n"
    $rtf = "{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0\fswiss Segoe UI;}}\f0\fs18 $rtfBody}"
    New-Item -ItemType Directory -Force .wix | Out-Null
    Set-Content .wix\License.rtf $rtf -Encoding ascii -NoNewline

    New-Item -ItemType Directory -Force artifacts | Out-Null
    $msi = "artifacts\OnlyClean-$version-x64.msi"
    dotnet wix build installer\OnlyClean.wxs `
        -arch x64 `
        -ext WixToolset.Util.wixext `
        -ext WixToolset.UI.wixext `
        -d "LicenseRtf=$root\.wix\License.rtf" `
        -d "LicenseTxt=$root\LICENSE" `
        -d "Version=$version" `
        -d "BinDir=$root\target\release" `
        -culture en-US `
        -o $msi
    if ($LASTEXITCODE) { throw 'wix build non riuscito' }
    Remove-Item "artifacts\OnlyClean-$version-x64.wixpdb" -ErrorAction SilentlyContinue
    $size = [math]::Round((Get-Item $msi).Length / 1MB, 2)
    Write-Host "MSI: $msi ($size MB)"
}
finally {
    Pop-Location
}
