#Requires -Version 5.1
# Convert the approved, transparent square PNG to the Windows and MV3 icon sizes.
[CmdletBinding()]
param([string]$OutputDirectory = (Split-Path -Parent $PSScriptRoot))
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$root = Split-Path -Parent $PSScriptRoot
$master = [Drawing.Bitmap]::FromFile((Join-Path $root 'assets/paperwing.png'))
$assets = Join-Path $OutputDirectory 'assets'
$icons = Join-Path $OutputDirectory 'browser/extension/icons'
$null = [IO.Directory]::CreateDirectory($assets)
$null = [IO.Directory]::CreateDirectory($icons)
try {
    if ($master.Width -ne $master.Height -or $master.Width -lt 256) {
        throw 'Expected a square PNG of at least 256 pixels'
    }
    $sizes = @(16,20,24,32,40,48,64,96,128,256)
    $ico = [IO.MemoryStream]::new()
    $writer = [IO.BinaryWriter]::new($ico)
    try {
        $writer.Write([uint16]0)
        $writer.Write([uint16]1)
        $writer.Write([uint16]$sizes.Count)
        $offset = 6 + 16 * $sizes.Count
        $contents = @{}
        foreach ($n in $sizes) {
            $dst = [Drawing.Bitmap]::new($n, $n, [Drawing.Imaging.PixelFormat]::Format32bppArgb)
            $graphics = [Drawing.Graphics]::FromImage($dst)
            $png = [IO.MemoryStream]::new()
            try {
                $graphics.CompositingMode = [Drawing.Drawing2D.CompositingMode]::SourceCopy
                $graphics.CompositingQuality = [Drawing.Drawing2D.CompositingQuality]::HighQuality
                $graphics.InterpolationMode = [Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
                $graphics.PixelOffsetMode = [Drawing.Drawing2D.PixelOffsetMode]::HighQuality
                $graphics.DrawImage($master, 0, 0, $n, $n)
                $dst.Save($png, [Drawing.Imaging.ImageFormat]::Png)
                $bytes = $png.ToArray()
                $contents[$n] = $bytes
            } finally {
                $graphics.Dispose()
                $dst.Dispose()
                $png.Dispose()
            }
            # ICO encodes a dimension of 256 as zero.
            $writer.Write([byte]($n % 256))
            $writer.Write([byte]($n % 256))
            $writer.Write([uint16]0)
            $writer.Write([uint16]1)
            $writer.Write([uint16]32)
            $writer.Write([uint32]$bytes.Length)
            $writer.Write([uint32]$offset)
            $offset += $bytes.Length
            if ($n -in @(16,32,48,128)) {
                [IO.File]::WriteAllBytes((Join-Path $icons "$n.png"), $bytes)
            }
            if ($n -eq 128) {
                [IO.File]::WriteAllBytes((Join-Path $assets 'app.png'), $bytes)
            }
        }
        foreach ($n in $sizes) { $writer.Write([byte[]]$contents[$n]) }
        $writer.Flush()
        [IO.File]::WriteAllBytes((Join-Path $assets 'app.ico'), $ico.ToArray())
    } finally {
        $writer.Dispose()
        $ico.Dispose()
    }
} finally {
    $master.Dispose()
}
