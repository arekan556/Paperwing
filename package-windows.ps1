#Requires -Version 5.1
<#
.SYNOPSIS
Build and package the standalone Peregrine Falcon executable for Windows x64.
.EXAMPLE
.\package-windows.ps1 -OutputDirectory .\dist
.EXAMPLE
.\package-windows.ps1 -SkipBuild -Profile dev -OutputDirectory .\test-dist
#>
[CmdletBinding()]
param(
    [string] $OutputDirectory = (Join-Path $PSScriptRoot 'dist'),
    [ValidateSet('dev', 'release')]
    [string] $Profile = 'release',
    [switch] $SkipBuild
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$destination = Join-Path $OutputDirectory 'PeregrineFalcon'
if (Test-Path -LiteralPath $destination) {
    throw "Choose a fresh output directory. The bundle already exists at $destination"
}

$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $PSScriptRoot 'target' }
$configuration = if ($Profile -eq 'dev') { 'debug' } else { 'release' }
$app = Join-Path $target "$configuration\peregrine-falcon.exe"
$repo = $PSScriptRoot

if (-not $SkipBuild) {
    $manifest = Join-Path $PSScriptRoot 'Cargo.toml'
    & cargo build --locked --manifest-path $manifest --target-dir $target --profile $Profile --bin peregrine-falcon
    if ($LASTEXITCODE -ne 0) { throw "Cargo build failed with exit code $LASTEXITCODE." }
}

if (-not (Test-Path -LiteralPath $app -PathType Leaf)) {
    throw "Could not find $app. Check CARGO_TARGET_DIR and the selected profile."
}
# Ensure a custom Cargo target directory has not supplied a different architecture.
$reader = [IO.BinaryReader]::new([IO.File]::OpenRead((Get-Item -LiteralPath $app).FullName))
try {
    $reader.BaseStream.Position = 0x3c
    $reader.BaseStream.Position = $reader.ReadUInt32()
    if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne 0x8664) {
        throw "Expected a Windows x64 application at $app."
    }
} finally {
    $reader.Dispose()
}

$files = [ordered]@{
    'Peregrine Falcon.exe' = $app
    'LICENSE' = Join-Path $repo 'LICENSE'
    'PORTABLE.md' = Join-Path $PSScriptRoot 'PORTABLE.md'
}
# Keep the order in sync with src/update/image.rs so an extracted update
# produces the same SHA256SUMS. Never ship local scripts or test fixtures.
$browserFiles = @(
    'browser/README.md',
    'browser/register.ps1',
    'browser/unregister.ps1',
    'browser/extension/background.js',
    'browser/extension/capture.js',
    'browser/extension/common.js',
    'browser/extension/manifest.json',
    'browser/extension/observer.js',
    'browser/extension/overlay.js',
    'browser/extension/popup.css',
    'browser/extension/popup.html',
    'browser/extension/popup.js',
    'browser/extension/icons/128.png',
    'browser/extension/icons/16.png',
    'browser/extension/icons/32.png',
    'browser/extension/icons/48.png'
)
foreach ($name in $browserFiles) {
    $path = Join-Path $PSScriptRoot $name
    if (!(Test-Path -LiteralPath $path -PathType Leaf) -or (Get-Item -LiteralPath $path).Length -eq 0) {
        throw "Missing or empty browser file: $name."
    }
    $files[$name] = $path
}
$notices = Join-Path $PSScriptRoot 'THIRD-PARTY-NOTICES.txt'
if(Test-Path -LiteralPath $notices){$files['THIRD-PARTY-NOTICES.txt']=$notices}
$bundle = New-Item -ItemType Directory -Path $destination
$checksums = foreach ($entry in $files.GetEnumerator()) {
    $path = Join-Path $bundle.FullName $entry.Key
    [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($path)) | Out-Null
    Copy-Item -LiteralPath $entry.Value -Destination $path
    $digest = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash
    if ($digest -ne (Get-FileHash -LiteralPath $entry.Value -Algorithm SHA256).Hash) {
        throw "Copy verification failed for $path."
    }
    "$($digest.ToLowerInvariant())  $($entry.Key)"
}
# Keep non-ASCII filenames intact while avoiding a BOM before the first digest.
[IO.File]::WriteAllLines((Join-Path $bundle.FullName 'SHA256SUMS'), [string[]] $checksums, [Text.UTF8Encoding]::new($false))
Write-Output $bundle.FullName

