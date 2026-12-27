param([string]$Picture='window',[int]$Delay=450,[Parameter(Mandatory)][int]$AppID,[Parameter(Mandatory)][string]$OutputFolder)
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class PeregrineGuiTest {
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left,Top,Right,Bottom; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out Rect rect);
    [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr hwnd, int attribute, out Rect bounds, int size);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hwnd, IntPtr dc, uint flags);
    [DllImport("user32.dll")] public static extern int GetDpiForWindow(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
}
'@
$null=[PeregrineGuiTest]::SetThreadDpiAwarenessContext(-4)
$p=Get-Process -Id $AppID
if($p.MainWindowTitle -ne 'Peregrine Falcon'){throw 'Unexpected test window'}
$h=$p.MainWindowHandle
$rect=[PeregrineGuiTest+Rect]::new()
$null=[PeregrineGuiTest]::GetWindowRect($h,[ref]$rect)
$w=$rect.Right-$rect.Left; $height=$rect.Bottom-$rect.Top
"window $w x $height @ $([PeregrineGuiTest]::GetDpiForWindow($h))"
Start-Sleep -Milliseconds $Delay
$bitmap=[Drawing.Bitmap]::new($w,$height)
$graphics=[Drawing.Graphics]::FromImage($bitmap)
$dc=$graphics.GetHdc()
try {if(![PeregrineGuiTest]::PrintWindow($h,$dc,2)){throw 'Failed PrintWindow'}} finally {$graphics.ReleaseHdc($dc);$graphics.Dispose()}
$frame=[PeregrineGuiTest+Rect]::new()
if([PeregrineGuiTest]::DwmGetWindowAttribute($h,9,[ref]$frame,16) -eq 0 -and $frame.Left -ge $rect.Left -and $frame.Top -ge $rect.Top -and $frame.Right -le $rect.Right -and $frame.Bottom -le $rect.Bottom){
    $bounds=[Drawing.Rectangle]::new($frame.Left-$rect.Left,$frame.Top-$rect.Top,$frame.Right-$frame.Left,$frame.Bottom-$frame.Top)
    $content=$bitmap.Clone($bounds,$bitmap.PixelFormat)
    $content.Save("$OutputFolder/$Picture.png",[Drawing.Imaging.ImageFormat]::Png)
    $content.Dispose()
}else{$bitmap.Save("$OutputFolder/$Picture.png",[Drawing.Imaging.ImageFormat]::Png)}
$bitmap.Dispose()

