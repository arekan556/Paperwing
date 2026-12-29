#Requires -Version 5.1
<#
.SYNOPSIS
Build and package the standalone Paperwing executable for Windows x64.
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

# Both Cargo binaries inherit the same version resource. Only the desktop
# application embeds this checkout's update key. This catches packaging mistakes,
# while the release tool separately verifies signed artifacts and the key pair.
function Test-PaperwingEmbeddedBytes([IO.Stream]$Stream, [byte[]]$Key) {
    if ($Key.Length -ne 32) { return $false }
    # Latin-1 maps every byte to a distinct character for ordinal search on PS 5.1.
    $encoding = [Text.Encoding]::GetEncoding(28591)
    $needle = $encoding.GetString($Key)
    $buffer = [byte[]]::new(1MB)
    $tail = ''
    $Stream.Position = 0
    while (($count = $Stream.Read($buffer, 0, $buffer.Length)) -gt 0) {
        $chunk = $tail + $encoding.GetString($buffer, 0, $count)
        if ($chunk.IndexOf($needle, [StringComparison]::Ordinal) -ge 0) { return $true }
        $tail = $chunk.Substring([Math]::Max(0, $chunk.Length - $Key.Length + 1))
    }
    return $false
}

$destination = Join-Path $OutputDirectory 'Paperwing'
if (Test-Path -LiteralPath $destination) {
    throw "Choose a fresh output directory. The bundle already exists at $destination"
}

$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $PSScriptRoot 'target' }
$configuration = if ($Profile -eq 'dev') { 'debug' } else { 'release' }
$app = Join-Path $target "$configuration\paperwing.exe"
$repo = $PSScriptRoot
$manifest = Join-Path $PSScriptRoot 'Cargo.toml'
$utf8 = [Text.UTF8Encoding]::new($false, $true)
# Read the same source as the desktop bridge. Do not ship a mutable ID file.
$idFile = Join-Path $repo 'browser/edge-store-id.txt'
$storeId = $utf8.GetString([IO.File]::ReadAllBytes($idFile)).Trim()
if ($storeId.Length -gt 0 -and $storeId -cnotmatch '\A[a-p]{32}\z') {
    throw 'Invalid Edge store ID. Expect 32 lowercase letters a-p or an empty file.'
}

if (-not $SkipBuild) {
    & cargo build --locked --manifest-path $manifest --target-dir $target --profile $Profile --bin paperwing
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
    $public = [IO.File]::ReadAllBytes((Join-Path $PSScriptRoot 'assets/update-key.bin'))
    if (!(Test-PaperwingEmbeddedBytes $reader.BaseStream $public)) {
        throw "Expected the Paperwing desktop app built with the current public key at $app."
    }
    if ($storeId -and !(Test-PaperwingEmbeddedBytes $reader.BaseStream $utf8.GetBytes($storeId))) {
        throw 'The desktop app does not contain the configured Edge store ID. Rebuild it first.'
    }
} finally {
    $reader.Dispose()
}

# A prebuilt executable may be stale or just renamed. Check the PE resources
# against the package that owns this checkout, including when using -SkipBuild.
$package = [regex]::Match([IO.File]::ReadAllText($manifest), '(?ms)^\[package\]\s*(.*?)(?=^\[|\z)').Groups[1].Value
$version = [regex]::Match($package, '(?m)^version\s*=\s*"([^"]+)"').Groups[1].Value
$info = [Diagnostics.FileVersionInfo]::GetVersionInfo((Get-Item -LiteralPath $app).FullName)
if (!$version -or $info.ProductName -cne 'Paperwing' -or $info.OriginalFilename -cne 'Paperwing.exe' -or
    $info.ProductVersion -cne $version) {
    throw "Expected Paperwing $version. Rebuild the app from this checkout."
}
$files = [ordered]@{
    'Paperwing.exe' = $app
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
$extension = [IO.File]::ReadAllText($files['browser/extension/manifest.json']) | ConvertFrom-Json
if ($extension.name -cne 'Paperwing') { throw 'Expected the Paperwing browser extension.' }
$notices = Join-Path $PSScriptRoot 'THIRD-PARTY-NOTICES.txt'
if(Test-Path -LiteralPath $notices){$files['THIRD-PARTY-NOTICES.txt']=$notices}
$registration = 'browser/register.ps1'
$scriptText = $utf8.GetString([IO.File]::ReadAllBytes($files[$registration]))
$marker = "`$edgeStoreId = ''"
if (!$scriptText.Contains($marker) -or
    $scriptText.IndexOf($marker, [StringComparison]::Ordinal) -ne $scriptText.LastIndexOf($marker, [StringComparison]::Ordinal)) {
    throw 'Missing or ambiguous Edge store ID declaration in browser/register.ps1.'
}
$bundle = New-Item -ItemType Directory -Path $destination
$checksums = foreach ($entry in $files.GetEnumerator()) {
    $path = Join-Path $bundle.FullName $entry.Key
    [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($path)) | Out-Null
    if ($entry.Key -eq $registration -and $storeId) {
        $content = $utf8.GetBytes($scriptText.Replace($marker, "`$edgeStoreId = '$storeId'"))
        $stream = [IO.MemoryStream]::new($content)
        try { $expected = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash }
        finally { $stream.Dispose() }
        [IO.File]::WriteAllBytes($path, $content)
    } else {
        $expected = (Get-FileHash -LiteralPath $entry.Value -Algorithm SHA256).Hash
        Copy-Item -LiteralPath $entry.Value -Destination $path
    }
    $digest = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash
    if ($digest -ne $expected) {
        throw "Copy verification failed for $path."
    }
    "$($digest.ToLowerInvariant())  $($entry.Key)"
}
# Keep non-ASCII filenames intact while avoiding a BOM before the first digest.
[IO.File]::WriteAllLines((Join-Path $bundle.FullName 'SHA256SUMS'), [string[]] $checksums, [Text.UTF8Encoding]::new($false))
Write-Output $bundle.FullName

