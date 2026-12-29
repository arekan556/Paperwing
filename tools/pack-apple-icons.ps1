#Requires -Version 5.1
# Compile the project's existing transparent logo into iOS asset catalogs.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Add-Type -AssemblyName System.Drawing
$root = Split-Path -Parent $PSScriptRoot
$catalog = Join-Path $root 'mobile/apple/App/Assets.xcassets'
$mark = Join-Path $catalog 'Paperwing.imageset'
$icon = Join-Path $catalog 'AppIcon.appiconset'
$source = Join-Path $root 'assets/paperwing.png'
foreach ($d in @($catalog, $mark, $icon)) {
    $null = [IO.Directory]::CreateDirectory($d)
    if ((Get-Item -LiteralPath $d).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw "Refusing an asset directory link at $d"
    }
}
$utf8 = [Text.UTF8Encoding]::new($false)
[IO.File]::WriteAllText((Join-Path $catalog 'Contents.json'), '{"info":{"author":"xcode","version":1}}', $utf8)
[IO.File]::WriteAllText((Join-Path $mark 'Contents.json'), '{"images":[{"idiom":"universal","filename":"Paperwing.png","scale":"1x"}],"info":{"author":"xcode","version":1}}', $utf8)
[IO.File]::WriteAllText((Join-Path $icon 'Contents.json'), '{"images":[{"idiom":"universal","platform":"ios","size":"1024x1024","filename":"AppIcon.png"}],"info":{"author":"xcode","version":1}}', $utf8)
[IO.File]::Copy((Join-Path $root 'assets/app.png'), (Join-Path $mark 'Paperwing.png'), $true)
$master = [Drawing.Bitmap]::FromFile($source)
try {
    $appIcon = [Drawing.Bitmap]::new(1024, 1024, [Drawing.Imaging.PixelFormat]::Format24bppRgb)
    try {
        $paint = [Drawing.Graphics]::FromImage($appIcon)
        try {
            $paint.Clear([Drawing.Color]::FromArgb(238, 246, 255))
            $paint.InterpolationMode = [Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
            $paint.DrawImage($master, [Drawing.Rectangle]::new(84, 84, 856, 856))
        } finally {
            $paint.Dispose()
        }
        $appIcon.Save((Join-Path $icon 'AppIcon.png'), [Drawing.Imaging.ImageFormat]::Png)
    } finally {
        $appIcon.Dispose()
    }
} finally {
    $master.Dispose()
}
