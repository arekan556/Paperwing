#Requires -Version 5.1
<#
.SYNOPSIS
Register this copy of Paperwing as the current user's native messaging host.
.EXAMPLE
.\register.ps1 -Browser Both -WhatIf
#>
[CmdletBinding(SupportsShouldProcess)]
param(
    [ValidateSet('Chrome', 'Edge', 'Both')]
    [string]$Browser = 'Both',
    [switch]$Remove
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
    throw 'The desktop bridge registration script is for Windows only.'
}

# The packager fills this declaration after checking the compiled desktop ID.
# Never take an additional origin from arguments, the registry or a local file.
$edgeStoreId = ''
$extensionId = 'ibmcjdmkoiibgppmlaojiffhajnemknk'
$hostName = 'app.peregrine_falcon.bridge'
$origins = @("chrome-extension://$extensionId/")
if ($edgeStoreId) {
    if ($edgeStoreId -cnotmatch '\A[a-p]{32}\z') { throw 'Invalid packaged Edge store ID.' }
    if ($edgeStoreId -cne $extensionId) { $origins += "chrome-extension://$edgeStoreId/" }
}
$exe = [IO.Path]::GetFullPath((Join-Path (Split-Path -Parent $PSScriptRoot) 'Paperwing.exe'))
$manifestDir = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'PeregrineFalcon\NativeMessaging'
$manifest = Join-Path $manifestDir ($hostName + '.json')
$lockPath = Join-Path $manifestDir 'registration.lock'
$registry = [Microsoft.Win32.Registry]::CurrentUser
$targets = [ordered]@{
    Chrome = 'Software\Google\Chrome\NativeMessagingHosts\' + $hostName
    Edge = 'Software\Microsoft\Edge\NativeMessagingHosts\' + $hostName
}
$names = if ($Browser -eq 'Both') { @('Chrome','Edge') } else { @($Browser) }

function Get-PaperwingRegistration([string]$KeyName, $OpenKey = $null) {
    $key = $OpenKey
    if ($null -eq $key) { $key = $registry.OpenSubKey($KeyName) }
    if ($null -eq $key) { return $null }
    try {
        $value = $key.GetValue('', $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        if ($null -ne $value -and ($value -isnot [string] -or
                $key.GetValueKind('') -ne [Microsoft.Win32.RegistryValueKind]::String)) {
            throw 'Unexpected native host registry value.'
        }
        return $value
    } finally { if ($null -eq $OpenKey) { $key.Dispose() } }
}

# Return true only for a change we can roll back. Verify the current value
# using the same handle that will be used to write it.
function Set-PaperwingRegistration([string]$KeyName, [bool]$Install) {
    $key = if ($Install) { $registry.CreateSubKey($KeyName) } else { $registry.OpenSubKey($KeyName, $true) }
    if ($null -eq $key) { return $false }
    $prune = $false
    try {
        $value = Get-PaperwingRegistration $KeyName $key
        if ($null -ne $value -and ![StringComparer]::OrdinalIgnoreCase.Equals($value, $manifest)) {
            throw 'Another registration already exists.'
        }
        if (($null -ne $value) -eq $Install) { return $false }
        if ($Install) {
            $key.SetValue('', $manifest, [Microsoft.Win32.RegistryValueKind]::String)
        } else {
            $key.DeleteValue('')
            $prune = $key.ValueCount -eq 0 -and $key.SubKeyCount -eq 0
        }
    } finally { $key.Dispose() }
    if ($prune) {
        try { $registry.DeleteSubKey($KeyName, $false) }
        catch { Write-Warning 'Registration was removed but its empty key could not be pruned.' }
    }
    return $true
}

function Get-PaperwingManifestState {
    foreach ($p in @((Split-Path -Parent $manifestDir), $manifestDir, $manifest, $lockPath)) {
        if ((Test-Path -LiteralPath $p) -and
            (Get-Item -LiteralPath $p -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw 'Unexpected link in native messaging manifest path.'
        }
    }
    foreach ($name in $names) {
        $previous = Get-PaperwingRegistration $targets[$name]
        if ($null -ne $previous -and ![StringComparer]::OrdinalIgnoreCase.Equals($previous, $manifest)) {
            throw "Another registration already exists for $name. No changes made."
        }
    }
    if (!(Test-Path -LiteralPath $manifest)) { return 'Missing' }
    $file = Get-Item -LiteralPath $manifest -Force
    if ($file.PSIsContainer -or $file.Length -gt 64KB) { throw 'Unexpected native host manifest.' }
    $prior = [IO.File]::ReadAllText($manifest) | ConvertFrom-Json
    $fields = @('name','description','path','type','allowed_origins')
    if ($null -eq $prior -or @($prior.PSObject.Properties).Count -ne $fields.Count -or
        @($prior.PSObject.Properties.Name | Where-Object { $_ -cnotin $fields }).Count -gt 0 -or
        $prior.name -isnot [string] -or ![StringComparer]::Ordinal.Equals($prior.name, $hostName) -or
        $prior.path -isnot [string] -or ![StringComparer]::OrdinalIgnoreCase.Equals($prior.path, $exe) -or
        $prior.type -isnot [string] -or ![StringComparer]::Ordinal.Equals($prior.type, 'stdio') -or
        $prior.description -isnot [string] -or $prior.allowed_origins -isnot [array] -or
        $prior.allowed_origins.Count -lt 1 -or $prior.allowed_origins.Count -gt $origins.Count) {
        throw 'Native host manifest is invalid or belongs to another installation.'
    }
    for ($i = 0; $i -lt $prior.allowed_origins.Count; $i++) {
        if ($prior.allowed_origins[$i] -isnot [string] -or
            ![StringComparer]::Ordinal.Equals($prior.allowed_origins[$i], $origins[$i])) {
            throw 'Native host manifest contains an unknown extension origin.'
        }
    }
    if ($prior.allowed_origins.Count -lt $origins.Count) { return 'LocalOnly' }
    return 'Registered'
}

function Write-PaperwingManifest([string]$PriorState) {
    $json = [ordered]@{
        name = $hostName
        description = 'Paperwing desktop link bridge'
        path = $exe
        type = 'stdio'
        allowed_origins = $origins
    } | ConvertTo-Json
    $tmp = Join-Path $manifestDir ([IO.Path]::GetRandomFileName())
    $file = [IO.File]::Open($tmp, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write)
    try {
        try {
            $encoded = [Text.UTF8Encoding]::new($false).GetBytes($json)
            $file.Write($encoded, 0, $encoded.Length)
            $file.Flush($true)
        } finally { $file.Dispose() }
        if ((Get-PaperwingManifestState) -ne $PriorState) { throw 'Native host manifest changed.' }
        if ($PriorState -eq 'Missing') {
            [IO.File]::Move($tmp, $manifest)
        } else {
            $backup = $tmp + '.bak'
            [IO.File]::Replace($tmp, $manifest, $backup)
            [IO.File]::Delete($backup)
        }
    } finally { [IO.File]::Delete($tmp) }
}

function Remove-PaperwingUnusedManifest {
    foreach ($target in $targets.Values) {
        if ([StringComparer]::OrdinalIgnoreCase.Equals((Get-PaperwingRegistration $target), $manifest)) { return }
    }
    if ((Get-PaperwingManifestState) -ne 'Missing') { Remove-Item -LiteralPath $manifest }
}

$null = Get-PaperwingManifestState
if (!$Remove) {
    if (!(Test-Path -LiteralPath $exe -PathType Leaf)) {
        throw 'Extract the complete Windows package first. Paperwing.exe must be next to the browser directory.'
    }
    # A store-installed Edge extension does not need a local unpacked copy.
    if (!$edgeStoreId -or $Browser -ne 'Edge') {
        $extension = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'extension\manifest.json') -Encoding UTF8 -Raw | ConvertFrom-Json
        $digest = [Security.Cryptography.SHA256]::Create()
        try { $bytes = $digest.ComputeHash([Convert]::FromBase64String($extension.key)) }
        finally { $digest.Dispose() }
        $actualId = -join @(foreach ($byte in $bytes[0..15]) {
            [char](97 + ($byte -shr 4))
            [char](97 + ($byte -band 15))
        })
        if ($actualId -cne $extensionId) { throw 'Unexpected extension ID. Nothing was registered.' }
    }
}

$action = if ($Remove) { 'Remove native messaging host registration' } else { 'Register native messaging host' }
if (!$PSCmdlet.ShouldProcess("$exe ($Browser, current user)", $action)) { return }
# Serialize with the desktop app. Repeat ownership checks after taking its lock.
$null = [IO.Directory]::CreateDirectory($manifestDir)
$lock = [IO.File]::Open($lockPath, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
try {
    $state = Get-PaperwingManifestState
    $changed = @()
    try {
        if (!$Remove -and $state -eq 'Missing') { Write-PaperwingManifest $state }
        foreach ($name in $names) {
            if (Set-PaperwingRegistration $targets[$name] (!$Remove)) { $changed += $name }
        }
        if ($Remove) {
            Remove-PaperwingUnusedManifest
        } elseif ($state -eq 'LocalOnly' -and $Browser -ne 'Chrome') {
            # Keep the original trust list until the Edge key is confirmed.
            Write-PaperwingManifest $state
        }
    } catch {
        foreach ($name in $changed) {
            $null = Set-PaperwingRegistration $targets[$name] ([bool]$Remove)
        }
        if ($state -eq 'Missing' -and !$Remove) { Remove-PaperwingUnusedManifest }
        throw
    }
} finally { $lock.Dispose() }

if ($Remove) {
    Write-Output "Finished removing the $Browser registration. Unload the extension in your browser if it is no longer needed."
} else {
    foreach ($name in $names) {
        if ($name -eq 'Edge' -and $edgeStoreId) {
            Write-Output 'Registered for Edge. Open the Paperwing extension and check the connection.'
        } else {
            Write-Output "Registered for $name. Load the unpacked browser\extension directory in that browser."
        }
    }
}
