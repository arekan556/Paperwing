#Requires -Version 5.1
<#
.SYNOPSIS
Build a local, signed Windows release. Never uploads or registers anything.
.EXAMPLE
.\prepare-release.ps1 -OutputDirectory .\dist\v1.0 -FeedUrl https://updates.example.org/manifest.json
.EXAMPLE
.\prepare-release.ps1 -Fresh .\dist\v1.0.1 -Base .\old\PeregrineFalcon -Notes 'Resume fixes'
.EXAMPLE
.\prepare-release.ps1 -Fresh .\dist\cdn -FeedUrl 'https://updates.example.org/manifest.json' -FullUrl 'https://cdn.example.org/{file}'
#>
[CmdletBinding()]
param(
    [Alias('Fresh','Output')][string]$OutputDirectory,
    [string]$Base,
    [string]$FeedUrl,
    [string]$FullUrl,
    [string]$Notes,
    [ValidateRange(1,180)][int]$Days = 90,
    [string]$KeyPath = (Join-Path $env:LOCALAPPDATA 'PeregrineFalconPublisher\release-v1.dpapi'),
    [switch]$SkipBuild,
    [string]$AppExe,
    [string]$ToolExe
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
    throw 'The release signing tool requires Windows DPAPI.'
}

function Resolve-PfReleasePath([string]$Name) {
    if ($Name -match '^[\\/]{2}') { throw 'Choose local files and a local output directory.' }
    $path = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Name)
    if ($path -notmatch '^[a-z]:\\' -or
        [IO.DriveInfo]::new([IO.Path]::GetPathRoot($path)).DriveType -eq [IO.DriveType]::Network) {
        throw 'Choose local files and a local output directory. Network paths are not supported.'
    }
    $path
}

function Invoke-PfReleaseTool([string]$File, [string[]]$Parameters) {
    & $File @Parameters | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "Release command failed ($LASTEXITCODE) at $File." }
}

function Get-PfReleaseHash([string]$File) {
    (Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash.ToLowerInvariant()
}

function New-PfReleaseZip([string]$File, [string]$Root, [string[]]$Names, [string]$Prefix = '') {
    # A fixed allowlist and forward slashes keep the browser ZIP portable.
    $zip = [IO.Compression.ZipFile]::Open($File, [IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($name in $Names) {
            $source = Join-Path $Root $name
            $null = [IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
                $zip, $source, "$Prefix$name", [IO.Compression.CompressionLevel]::Optimal)
        }
    } finally { $zip.Dispose() }
    $zip = [IO.Compression.ZipFile]::OpenRead($File)
    try {
        if ($zip.Entries.Count -ne $Names.Count) { throw "Wrong ZIP entry count for $File." }
        foreach ($name in $Names) {
            $stream = $zip.GetEntry("$Prefix$name").Open()
            try { $actual = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash }
            finally { $stream.Dispose() }
            if ($actual -ne (Get-PfReleaseHash (Join-Path $Root $name))) { throw "ZIP verification failed for $name." }
        }
    } finally { $zip.Dispose() }
}

function Resolve-PfReleaseUrl([string]$Text, [switch]$Full) {
    $uri = $null
    if (!$Text.StartsWith('https://') -or $Text -match '[\s\\?#@{}\p{Cc}]|%(?![0-9a-f]{2})' -or
        [Text.Encoding]::UTF8.GetByteCount($Text) -gt 2048 -or
        [uri]::UnescapeDataString($Text) -match '[\\{}\p{Cc}]' -or
        ![uri]::TryCreate($Text, [UriKind]::Absolute, [ref]$uri) -or
        !$uri.IsWellFormedOriginalString() -or !$uri.Host -or $uri.UserInfo -or
        $uri.AbsolutePath.EndsWith('/') -or $uri.Port -eq 0) {
        throw 'Use an absolute HTTPS file URL without credentials, query or fragment.'
    }
    if ($Full -and $uri.AbsolutePath -notmatch '/[^/]+\.pff$') {
        throw 'The full update URL must end in a .pff filename or {file}.'
    }
    $uri
}

if (($SkipBuild -and (!$AppExe -or !$ToolExe)) -or (!$SkipBuild -and ($AppExe -or $ToolExe))) {
    throw 'Use -SkipBuild, -AppExe and -ToolExe together.'
}
$feed = if ($FeedUrl) { Resolve-PfReleaseUrl $FeedUrl }
if ($FullUrl) {
    if ($FullUrl.Contains('{file}') -and ($FullUrl -cnotmatch '^https://[^/]+/.*\{file\}' -or
        ([regex]::Matches($FullUrl, '\{file\}')).Count -ne 1)) {
        throw 'Use one {file} placeholder in the full update URL path.'
    }
    # Validate the final length before building. The tool replaces {file} with
    # the actual content-addressed filename only after encoding the image.
    $null = Resolve-PfReleaseUrl ($FullUrl.Replace('{file}', ('pf-' + ('0' * 64) + '.pff'))) -Full
}
$manifest = Join-Path $PSScriptRoot 'Cargo.toml'
$package = [regex]::Match([IO.File]::ReadAllText($manifest), '(?ms)^\[package\]\s*(.*?)(?=^\[|\z)').Groups[1].Value
$version = [regex]::Match($package, '(?m)^version\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+[0-9a-zA-Z.+-]*)"').Groups[1].Value
if (!$version) { throw 'Missing [package].version in Cargo.toml.' }
if (!$OutputDirectory) { $OutputDirectory = Join-Path $PSScriptRoot "dist\v$version-windows-x64" }
$destination = (Resolve-PfReleasePath $OutputDirectory).TrimEnd('\','/')
if (!$destination -or (Test-Path -LiteralPath $destination)) { throw 'Choose a fresh output directory that does not exist.' }
$parent = [IO.Path]::GetDirectoryName($destination)
if (!$parent) { throw 'Expected a local output directory.' }

$publicKey = Join-Path $PSScriptRoot 'assets\update-key.bin'
$privateKey = Resolve-PfReleasePath $KeyPath
if (![IO.File]::Exists($privateKey) -or ![IO.File]::Exists($publicKey)) {
    throw 'Missing signing key or assets\update-key.bin. Restore the original pair. For a new project only, initialize it explicitly as described in docs\RELEASING.md.'
}
if ((Get-Item -LiteralPath $publicKey).Length -ne 32) { throw 'Expected a raw 32-byte Ed25519 public key.' }
if ($Base) {
    $Base = Resolve-PfReleasePath $Base
    if (![IO.File]::Exists((Join-Path $Base 'Peregrine Falcon.exe'))) {
        throw 'Use the extracted old PeregrineFalcon directory as -Base.'
    }
}

$oldTarget = $env:CARGO_TARGET_DIR
$oldFeed = $env:PEREGRINE_UPDATE_URL
$oldFull = $env:PEREGRINE_FULL_UPDATE_URL
$work = $null
$token = '.pf-release-' + [guid]::NewGuid().ToString('N')
try {
    if ($SkipBuild) {
        $app = Resolve-PfReleasePath $AppExe
        $tool = Resolve-PfReleasePath $ToolExe
        if (![IO.File]::Exists($app) -or ![IO.File]::Exists($tool)) { throw 'Both prebuilt executables must exist.' }
    } else {
        $target = if ($oldTarget) { Resolve-PfReleasePath $oldTarget } else { Join-Path $PSScriptRoot 'target' }
        $build = @('build','--locked','--offline','--release','--manifest-path',$manifest,'--target-dir',$target)
        $app = Join-Path $target 'release\peregrine-falcon.exe'
        $tool = Join-Path $target 'release\pf-release.exe'
        $env:PEREGRINE_UPDATE_URL = if ($FeedUrl) { $FeedUrl } else { $null }
        $env:PEREGRINE_FULL_UPDATE_URL = if ($FullUrl) { $FullUrl } else { $null }
        Invoke-PfReleaseTool 'cargo' ($build + @('--bin','pf-release','--features','release-tools'))
    }
    Invoke-PfReleaseTool $tool @('verify-key',$privateKey,$publicKey)
    if (!$SkipBuild) { Invoke-PfReleaseTool 'cargo' ($build + @('--bin','peregrine-falcon')) }
    $info = [Diagnostics.FileVersionInfo]::GetVersionInfo($app)
    if ($info.ProductName -cne 'Peregrine Falcon' -or $info.ProductVersion -cne $version) {
        throw "Expected Peregrine Falcon $version. Rebuild the app from this checkout."
    }

    # Use the existing packaging script in an isolated build layout, even for
    # a caller-provided executable. Keep intermediate contents out of the feed.
    if (![IO.Directory]::Exists($parent)) { $null = [IO.Directory]::CreateDirectory($parent) }
    $work = (New-Item -ItemType Directory -Path (Join-Path $parent $token)).FullName
    $env:CARGO_TARGET_DIR = $work
    $null = [IO.Directory]::CreateDirectory((Join-Path $work 'release'))
    [IO.File]::Copy($app, (Join-Path $work 'release\peregrine-falcon.exe'), $false)
    $bundle = & (Join-Path $PSScriptRoot 'package-windows.ps1') -OutputDirectory $work -Profile release -SkipBuild
    $extension = Join-Path $bundle 'browser\extension'
    $extensionFiles = @('manifest.json','background.js','common.js','capture.js','observer.js','overlay.js',
        'popup.html','popup.css','popup.js','icons/16.png','icons/32.png','icons/48.png','icons/128.png')
    $desktopFiles = @('Peregrine Falcon.exe','PORTABLE.md','LICENSE','SHA256SUMS','browser/README.md',
        'browser/register.ps1','browser/unregister.ps1') + @($extensionFiles | ForEach-Object { "browser/extension/$_" })
    if ([IO.File]::Exists((Join-Path $bundle 'THIRD-PARTY-NOTICES.txt'))) { $desktopFiles += 'THIRD-PARTY-NOTICES.txt' }
    foreach ($file in Get-ChildItem -LiteralPath $bundle -Force -Recurse -File) {
        $relative = $file.FullName.Substring($bundle.Length+1).Replace('\','/')
        if ($relative -cnotin $desktopFiles) { throw "Unrecognized file in bundle: $relative." }
    }
    $mv3 = [IO.File]::ReadAllText((Join-Path $extension 'manifest.json')) | ConvertFrom-Json
    if ($mv3.manifest_version -ne 3 -or $mv3.version -notmatch '^\d+(\.\d+){0,3}$') { throw 'Invalid extension manifest.' }
    if ('webRequest' -cin $mv3.permissions -or $mv3.PSObject.Properties['host_permissions'] -or
        'webRequest' -cnotin $mv3.optional_permissions -or $mv3.optional_host_permissions.Count -ne 2 -or
        'http://*/*' -cnotin $mv3.optional_host_permissions -or 'https://*/*' -cnotin $mv3.optional_host_permissions) {
        throw 'Expected optional webRequest and optional HTTP/HTTPS site permissions.'
    }
    $digest = [Security.Cryptography.SHA256]::Create()
    try { $bytes = $digest.ComputeHash([Convert]::FromBase64String($mv3.key)) }
    finally { $digest.Dispose() }
    $extensionId = -join @(foreach ($byte in $bytes[0..15]) {
        [char](97 + ($byte -shr 4))
        [char](97 + ($byte -band 15))
    })
    if ($extensionId -cne 'ibmcjdmkoiibgppmlaojiffhajnemknk') { throw 'Unexpected unpacked extension ID.' }

    $ready = Join-Path $work 'publish'
    $make = @('make','--key',$privateKey,'--public',$publicKey,'--target',$bundle,'--output',$ready,
        '--version',$version,'--days',"$Days")
    if ($Base) { $make += @('--base',$Base) }
    if ($FeedUrl) { $make += @('--feed-url',$FeedUrl) }
    if ($FullUrl) { $make += @('--full-url',$FullUrl) }
    if ($Notes) { $make += @('--notes',$Notes) }
    Invoke-PfReleaseTool $tool $make

    # The tool verifies the signature and reconstructs every offered download.
    # Read back the files to catch I/O errors and argument quoting mistakes.
    $envelope = [IO.File]::ReadAllText((Join-Path $ready 'manifest.json')) | ConvertFrom-Json
    $signed = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($envelope.payload)) | ConvertFrom-Json
    if ($signed.version -cne $version -or $signed.notes -cne $Notes) {
        throw 'Signed version or notes differ from the input. For embedded double quotes, use PowerShell 7.3 or newer.'
    }
    # A prebuilt publisher with an older allowlist can omit scripts from the
    # signed PFI1 image even when both ZIPs contain them. Check every record's
    # contribution to its size (6-byte header and 32-byte trailing digest).
    $imageSize = 6 + 32
    foreach ($name in $desktopFiles) {
        if ($name -ceq 'SHA256SUMS') { continue }
        $imageSize += 6 + [Text.Encoding]::UTF8.GetByteCount($name) + (Get-Item -LiteralPath (Join-Path $bundle $name)).Length
    }
    if ($signed.image_size -ne $imageSize) {
        throw 'Signed image size differs from the portable bundle. Rebuild pf-release.'
    }
    $signedFull = $signed.PSObject.Properties['full_url']
    if ($FullUrl -or $FeedUrl) {
        $expectedFull = if ($FullUrl) {
            Resolve-PfReleaseUrl ($FullUrl.Replace('{file}', $signed.full.name)) -Full
        } else {
            [uri]::new($feed, [string]$signed.full.name)
        }
        if (!$signedFull -or (Resolve-PfReleaseUrl $signedFull.Value -Full) -ne $expectedFull) {
            throw 'Signed full update URL differs from the requested address. Rebuild pf-release.'
        }
    } elseif ($null -ne $signedFull) {
        throw 'Unexpected full update URL for an offline release.'
    }
    $artifacts = @($signed.full)
    if ($null -ne $signed.delta) { $artifacts += $signed.delta.artifact }
    foreach ($entry in $artifacts) {
        if ($entry.name -cnotmatch '^pf-[a-f0-9]{64}\.pf[fd]$') { throw 'Unexpected update filename.' }
        $path = Join-Path $ready $entry.name
        if ((Get-Item -LiteralPath $path).Length -ne $entry.size -or (Get-PfReleaseHash $path) -cne $entry.sha256) {
            throw "Failed to read back $path."
        }
    }
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $displayVersion = $version -creplace '^(\d+\.\d+)\.0$', '$1'
    $extensionVersion = $mv3.version -creplace '^(\d+\.\d+)\.0$', '$1'
    $desktopZip = "Peregrine-Falcon-$displayVersion-windows-x64.zip"
    $extensionZip = "Peregrine-Falcon-Extension-$extensionVersion.zip"
    New-PfReleaseZip (Join-Path $ready $desktopZip) $bundle $desktopFiles 'PeregrineFalcon/'
    New-PfReleaseZip (Join-Path $ready $extensionZip) $extension $extensionFiles
    $expected = @('manifest.json',$desktopZip,$extensionZip) + @($artifacts | ForEach-Object { $_.name })
    $files = @(Get-ChildItem -LiteralPath $ready -Force)
    if ($files.Count -ne $expected.Count) { throw 'Unexpected files in the release directory.' }
    $sums = foreach ($file in $files | Sort-Object Name) {
        if ($file.PSIsContainer -or $file.Name -cnotin $expected) { throw 'Unexpected release entry.' }
        "$(Get-PfReleaseHash $file.FullName)  $($file.Name)"
    }
    [IO.File]::WriteAllLines((Join-Path $ready 'SHA256SUMS'), [string[]]$sums, [Text.UTF8Encoding]::new($false))
    if ([IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($ready)) -ne $work -or
        [IO.Path]::GetFullPath($destination) -ne (Join-Path $parent ([IO.Path]::GetFileName($destination)))) {
        throw 'Unexpected staging or destination path.'
    }
    [IO.Directory]::Move($ready, $destination)
    Write-Output $destination
} finally {
    $env:CARGO_TARGET_DIR = $oldTarget
    $env:PEREGRINE_UPDATE_URL = $oldFeed
    $env:PEREGRINE_FULL_UPDATE_URL = $oldFull
    if ($work -and (Test-Path -LiteralPath $work)) {
        $item = Get-Item -LiteralPath $work -Force
        if ($item.FullName -eq (Join-Path $parent $token) -and !($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            Remove-Item -LiteralPath $item.FullName -Recurse -Force
        }
    }
}
