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

# Keep the existing host ID, extension origin and shared manifest directory.
$hostName = 'app.peregrine_falcon.bridge'
$extensionId = 'ibmcjdmkoiibgppmlaojiffhajnemknk'
$origin = 'chrome-extension://' + $extensionId + '/'
$exe = [IO.Path]::GetFullPath((Join-Path (Split-Path -Parent $PSScriptRoot) 'Paperwing.exe'))
$manifestDir = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'PeregrineFalcon\NativeMessaging'
$manifest = Join-Path $manifestDir ($hostName + '.json')
$targets = [ordered]@{
    Chrome = 'Software\Google\Chrome\NativeMessagingHosts\' + $hostName
    Edge = 'Software\Microsoft\Edge\NativeMessagingHosts\' + $hostName
}
$names = if ($Browser -eq 'Both') { @('Chrome','Edge') } else { @($Browser) }

function Get-PaperwingRegistration([string]$KeyName) {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($KeyName)
    if ($null -eq $key) { return $null }
    try { return $key.GetValue('', $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames) }
    finally { $key.Dispose() }
}

# Only manage our own manifest and the default values that reference it.
$existing = Test-Path -LiteralPath $manifest -PathType Leaf
if ($existing) {
    $prior = Get-Content -LiteralPath $manifest -Encoding UTF8 -Raw | ConvertFrom-Json
    if ($prior.name -cne $hostName -or $prior.path -ne $exe -or $prior.type -cne 'stdio' -or
        @($prior.allowed_origins).Count -ne 1 -or $prior.allowed_origins[0] -cne $origin) {
        throw 'Bridge manifest belongs to another installation. Unregister that copy first.'
    }
}
foreach ($name in $names) {
    $previous = Get-PaperwingRegistration $targets[$name]
    if ($null -ne $previous -and $previous -ne $manifest) {
        throw "Another registration already exists for $name. No changes made."
    }
}

if (-not $Remove) {
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
        throw 'Extract the complete Windows package first. Paperwing.exe must be next to the browser directory.'
    }
    $extension = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'extension\manifest.json') -Encoding UTF8 -Raw | ConvertFrom-Json
    $digest = [Security.Cryptography.SHA256]::Create()
    try { $bytes = $digest.ComputeHash([Convert]::FromBase64String($extension.key)) }
    finally { $digest.Dispose() }
    $actualId = -join @(foreach ($byte in $bytes[0..15]) {
        [char](97 + ($byte -shr 4))
        [char](97 + ($byte -band 15))
    })
    if ($actualId -cne $extensionId) { throw 'Unexpected extension ID. Nothing was registered.' }

    if ($PSCmdlet.ShouldProcess("$exe ($Browser, current user)", 'Register native messaging host')) {
        if (-not $existing) {
            $json = [ordered]@{
                name = $hostName
                description = 'Paperwing desktop link bridge'
                path = $exe
                type = 'stdio'
                allowed_origins = @($origin)
            } | ConvertTo-Json
            $null = [IO.Directory]::CreateDirectory($manifestDir)
            $file = [IO.File]::Open($manifest, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write)
            try {
                $encoded = [Text.UTF8Encoding]::new($false).GetBytes($json)
                $file.Write($encoded, 0, $encoded.Length)
            } finally { $file.Dispose() }
        }
        foreach ($name in $names) {
            $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($targets[$name])
            try { $key.SetValue('', $manifest, [Microsoft.Win32.RegistryValueKind]::String) }
            finally { $key.Dispose() }
            Write-Output "Registered for $name. Load the unpacked browser\extension directory in that browser."
        }
    }
    return
}

if ($PSCmdlet.ShouldProcess("$exe ($Browser, current user)", 'Remove native messaging host registration')) {
    foreach ($name in $names) {
        $path = $targets[$name]
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($path, $true)
        if ($null -eq $key) { continue }
        $empty = $false
        try {
            if ($key.GetValue('') -eq $manifest) {
                $key.DeleteValue('')
                $empty = $key.ValueCount -eq 0 -and $key.SubKeyCount -eq 0
            }
        } finally { $key.Dispose() }
        if ($empty) { [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKey($path, $false) }
    }
    $inUse = @($targets.Values | Where-Object { (Get-PaperwingRegistration $_) -eq $manifest })
    if ($existing -and $inUse.Count -eq 0) { Remove-Item -LiteralPath $manifest }
    Write-Output "Finished removing the $Browser registration. Unload the extension in your browser if it is no longer needed."
}
