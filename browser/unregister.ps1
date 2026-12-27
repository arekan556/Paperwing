#Requires -Version 5.1
[CmdletBinding(SupportsShouldProcess)]
param(
    [ValidateSet('Chrome', 'Edge', 'Both')]
    [string]$Browser = 'Both'
)
$ErrorActionPreference = 'Stop'
& (Join-Path $PSScriptRoot 'register.ps1') -Remove @PSBoundParameters
