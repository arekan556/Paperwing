#Requires -Version 5.1
<#
.SYNOPSIS
Test a packaged Edge host against a disposable filesystem and in-memory registry.
.EXAMPLE
.\qa\edge_registration.ps1 -WorkDirectory .\dist\qa -AppExe .\dist\Paperwing\Paperwing.exe
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$WorkDirectory,
    [Parameter(Mandatory)][string]$AppExe
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

class PaperwingFakeRegistry {
    [hashtable]$Entries = @{}
    [string]$DenyCreate
    [object] OpenSubKey([string]$path) { return $this.Entries[$path] }
    [object] OpenSubKey([string]$path, [bool]$writable) { return $this.OpenSubKey($path) }
    [object] CreateSubKey([string]$path) {
        if ($path -eq $this.DenyCreate) { throw 'Simulated registry write error' }
        if (!$this.Entries.ContainsKey($path)) { $this.Entries[$path] = [PaperwingFakeKey]::new() }
        return $this.Entries[$path]
    }
    [void] DeleteSubKey([string]$path, [bool]$throwIfMissing) { $this.Entries.Remove($path) }
}

class PaperwingFakeKey {
    [int]$SubKeyCount = 0
    [int]$ValueCount = 0
    [object]$Value
    [object]$Kind = [Microsoft.Win32.RegistryValueKind]::String
    [object] GetValue([string]$n) { return $this.Value }
    [object] GetValue([string]$n, [object]$fallback, [object]$opts) { return $this.Value }
    [object] GetValueKind([string]$n) { return $this.Kind }
    [void] SetValue([string]$n, [object]$data, [object]$kind) {
        $this.Value = $data
        $this.Kind = $kind
        $this.ValueCount = 1
    }
    [void] DeleteValue([string]$n) { $this.Value = $null; $this.ValueCount = 0 }
    [void] Dispose() {}
}

function Assert-PaperwingTest([bool]$Pass, [string]$Reason) {
    if (!$Pass) { throw $Reason }
}
function Assert-PaperwingRejected([scriptblock]$Action, [string]$Pattern) {
    try { & $Action }
    catch {
        if ($_.Exception.Message -notmatch $Pattern) { throw }
        return
    }
    throw "Operation should have failed with $Pattern"
}
function Write-Fixture([string]$File, [string]$Text) {
    [IO.File]::WriteAllText($File, $Text, [Text.UTF8Encoding]::new($false))
}

$repo = Split-Path -Parent $PSScriptRoot
$parent = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($WorkDirectory)
$dir = Join-Path $parent ('paperwing-registration-' + [guid]::NewGuid().ToString('N'))
$fixture = Join-Path $dir 'repo'
$target = Join-Path $dir 'target'
$app = Join-Path $target 'release\paperwing.exe'
$store = 'pnmlkjihgfedcbaapnmlkjihgfedcbaa'
$unpacked = 'ibmcjdmkoiibgppmlaojiffhajnemknk'
$one = "chrome-extension://$unpacked/"
$two = "chrome-extension://$store/"
$utf8 = [Text.UTF8Encoding]::new($false)
$null = [IO.Directory]::CreateDirectory((Split-Path -Parent $app))
$null = [IO.Directory]::CreateDirectory((Join-Path $fixture 'assets'))
$null = [IO.Directory]::CreateDirectory((Join-Path $fixture 'browser'))
Copy-Item -LiteralPath $AppExe -Destination $app
foreach ($f in @('Cargo.toml','LICENSE','PORTABLE.md','THIRD-PARTY-NOTICES.txt','package-windows.ps1',
        'browser\README.md','browser\register.ps1','browser\unregister.ps1','assets\update-key.bin')) {
    Copy-Item -LiteralPath (Join-Path $repo $f) -Destination (Join-Path $fixture $f)
}
Copy-Item -LiteralPath (Join-Path $repo 'browser\extension') -Destination (Join-Path $fixture 'browser\extension') -Recurse
$idFile = Join-Path $fixture 'browser\edge-store-id.txt'
$builder = Join-Path $fixture 'package-windows.ps1'
$original = Join-Path $fixture 'browser\register.ps1'
function New-FixtureBundle([string]$Name,[string]$Id) {
    Write-Fixture $idFile $Id
    $out = Join-Path $dir $Name
    $bundle = & $builder -SkipBuild -OutputDirectory $out
    $all = @(Get-ChildItem -LiteralPath $bundle -File -Recurse)
    $sums = [IO.File]::ReadAllLines((Join-Path $bundle 'SHA256SUMS'))
    Assert-PaperwingTest ($all.Count -eq 21 -and $sums.Length -eq 20) 'Unexpected package contents'
    foreach ($line in $sums) {
        $hash, $path = $line -split '  ', 2
        Assert-PaperwingTest ((Get-FileHash -LiteralPath (Join-Path $bundle $path)).Hash -eq $hash) "Checksum mismatch for $path"
    }
    return $bundle
}

$oldTarget = $env:CARGO_TARGET_DIR
try {
    $env:CARGO_TARGET_DIR = $target
    $single = New-FixtureBundle 'local' ''
    $script = Join-Path $single 'browser\register.ps1'
    Assert-PaperwingTest ((Get-FileHash $script).Hash -eq (Get-FileHash $original).Hash) 'Empty ID changed script bytes'
    Assert-PaperwingRejected { New-FixtureBundle 'bad' ($store.ToUpperInvariant()) } 'Edge.*ID'
    Assert-PaperwingRejected { New-FixtureBundle 'extra' "$store $unpacked" } 'Edge.*ID'
    Assert-PaperwingRejected { New-FixtureBundle 'stale' $store } 'Edge.*ID'
    $same = New-FixtureBundle 'same' $unpacked
    # The fixture binary is never run. Simulate a build containing this synthetic ID.
    $stream = [IO.File]::Open($app, [IO.FileMode]::Append, [IO.FileAccess]::Write)
    try { $stream.Write($utf8.GetBytes($store), 0, 32) } finally { $stream.Dispose() }
    $dual = New-FixtureBundle 'dual' (" $store" + [Environment]::NewLine)
} finally {
    $env:CARGO_TARGET_DIR = $oldTarget
}

$testAppData = Join-Path $dir 'isolated-profile'
$testRegistry = [PaperwingFakeRegistry]::new()
$hostName = 'app.peregrine_falcon.bridge'
$file = Join-Path $testAppData "PeregrineFalcon\NativeMessaging\$hostName.json"
$edge = "Software\Microsoft\Edge\NativeMessagingHosts\$hostName"
$chrome = "Software\Google\Chrome\NativeMessagingHosts\$hostName"

function New-RegistrationFixture([string]$Name,[string]$Bundle) {
    $text = [IO.File]::ReadAllText((Join-Path $Bundle 'browser\register.ps1'))
    $text = $text.Replace('[Microsoft.Win32.Registry]::CurrentUser','$testRegistry')
    $text = $text.Replace("[Environment]::GetFolderPath('LocalApplicationData')",'$testAppData')
    if (!$text.Contains('$testRegistry') -or !$text.Contains('$testAppData') -or
        $text -match '(?i)(Win32\.Registry\]|HKCU:|HKLM:|GetFolderPath|:LOCALAPPDATA|Registry::)') {
        throw 'Unmocked system access in registration script'
    }
    $local = Join-Path $dual "browser\$Name.ps1"
    Write-Fixture $local $text
    return $local
}

$plain = New-RegistrationFixture 'local' $single
$duplicate = New-RegistrationFixture 'same' $same
$published = New-RegistrationFixture 'edge' $dual
function Assert-OriginList([string[]]$Expected) {
    $m = [IO.File]::ReadAllText($file) | ConvertFrom-Json
    Assert-PaperwingTest (($m.allowed_origins -is [array]) -and
        ($m.allowed_origins -join ',') -ceq ($Expected -join ',')) 'Unexpected host allowlist'
}
$null = & $plain -WhatIf
Assert-PaperwingTest (!(Test-Path $testAppData) -and !$testRegistry.Entries.Count) 'WhatIf created registration'
$testRegistry.DenyCreate = $edge
Assert-PaperwingRejected { & $published -Browser Both } 'Simulated registry write error'
Assert-PaperwingTest (!(Test-Path $file) -and !$testRegistry.Entries.Count) 'Partial registration after second browser failed'
$testRegistry.DenyCreate = ''
$null = & $plain -Browser Both
Assert-OriginList @($one)
$null = & $duplicate -Browser Edge
Assert-OriginList @($one)
$null = & $published -Browser Chrome
Assert-OriginList @($one)
$null = & $published -Browser Edge -WhatIf
Assert-OriginList @($one)
$initial = [IO.File]::ReadAllText($file)
$testRegistry.Entries[$edge].Value = 'other.json'
Assert-PaperwingRejected { & $published -Browser Edge } 'another registration'
Assert-OriginList @($one)
$testRegistry.Entries[$edge].Value = $file
$testRegistry.Entries[$edge].Kind = [Microsoft.Win32.RegistryValueKind]::ExpandString
Assert-PaperwingRejected { & $published -Browser Edge } 'registry value'
$testRegistry.Entries[$edge].Kind = [Microsoft.Win32.RegistryValueKind]::String
$null = & $plain -Browser Edge -Remove
$testRegistry.DenyCreate = $edge
Assert-PaperwingRejected { & $published -Browser Edge } 'Simulated registry write error'
Assert-OriginList @($one)
$testRegistry.DenyCreate = ''
$null = & $plain -Browser Edge
$lock = [IO.File]::Open((Join-Path (Split-Path $file) 'registration.lock'), 'OpenOrCreate','ReadWrite','None')
try { Assert-PaperwingRejected { & $published -Browser Edge } 'lock' }
finally { $lock.Dispose() }
Assert-OriginList @($one)
$null = & $published -Browser Edge
Assert-OriginList @($one,$two)
$null = & $published -Browser Both
Assert-OriginList @($one,$two)
Assert-PaperwingRejected { & $plain -Browser Both -Remove } 'manifest'
foreach ($change in @(
    @{path='wrong.exe'}, @{name='wrong.host'}, @{type='other'}, @{extra='unknown'},
    @{allowed_origins=@($two)}, @{allowed_origins=@($two,$one)}, @{allowed_origins=@($one,$one)},
    @{allowed_origins=@($one,$two,'chrome-extension://*/')}, @{allowed_origins=$one}
)) {
    $foreign = $initial | ConvertFrom-Json
    $foreign | Add-Member -NotePropertyMembers $change -Force
    Write-Fixture $file (ConvertTo-Json -InputObject $foreign)
    $before = (Get-FileHash -LiteralPath $file).Hash
    Assert-PaperwingRejected { & $published -Browser Edge } 'manifest'
    Assert-PaperwingRejected { & $published -Browser Both -Remove } 'manifest'
    Assert-PaperwingTest ((Get-FileHash -LiteralPath $file).Hash -eq $before -and
        $testRegistry.Entries.Count -eq 2) 'Changed unrelated registration'
}
Write-Fixture $file $initial
$null = & $published -Browser Edge -Remove
Assert-PaperwingTest ($testRegistry.Entries.Count -eq 1 -and $testRegistry.Entries[$chrome].Value -eq $file) 'Lost Chrome registration'
Assert-OriginList @($one)
$null = & $published -Browser Chrome -Remove
Assert-PaperwingTest (!(Test-Path $file) -and !$testRegistry.Entries.Count) 'Removal did not finish'
$extensions = Join-Path $dual 'browser\extension'
Rename-Item -LiteralPath $extensions -NewName 'hidden-extension'
$null = & $published -Browser Edge
Assert-OriginList @($one,$two)
Assert-PaperwingRejected { & $published -Browser Chrome } 'manifest.json|extension'
$null = & $published -Browser Edge -Remove -WhatIf
Assert-OriginList @($one,$two)
$null = & $published -Browser Edge -Remove
Assert-PaperwingTest (!(Test-Path $file) -and !$testRegistry.Entries.Count) 'Unexpected test registrations'
Assert-PaperwingTest (@(Get-ChildItem (Split-Path $file) -Force -File | Where-Object { $_.Name -ne 'registration.lock' }).Count -eq 0) 'Stray host temporary files'
Write-Output 'PASS Windows package, host migration, conflict protection and removal using an in-memory registry'
