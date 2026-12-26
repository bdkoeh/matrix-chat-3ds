# Runs the built package in the Azahar emulator, waits, saves a picture of the emulator
# window to -Out, then closes the emulator. Works even when the window is hidden behind others.
param([string]$Out = "$PSScriptRoot\..\build\emu.png", [int]$Wait = 8, [switch]$Keep,
      [string]$Package = "$PSScriptRoot\..\matrix-chat-3ds.3dsx")
if (-not $env:AZAHAR_DIR) { throw 'Set AZAHAR_DIR to the folder holding azahar.exe' }
$emu = Join-Path $env:AZAHAR_DIR 'azahar.exe'
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System; using System.Runtime.InteropServices;
public class EmuWin {
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint f);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  public struct RECT { public int L,T,R,B; } }
'@
[EmuWin]::SetProcessDPIAware() | Out-Null
Get-Process azahar -ErrorAction SilentlyContinue | Stop-Process
Start-Process $emu -ArgumentList ('"' + (Resolve-Path $Package) + '"')
Start-Sleep $Wait
$p = Get-Process azahar | Where-Object MainWindowHandle -ne 0 | Select-Object -First 1
$r = New-Object EmuWin+RECT; [EmuWin]::GetWindowRect($p.MainWindowHandle, [ref]$r) | Out-Null
$bmp = New-Object System.Drawing.Bitmap ($r.R-$r.L), ($r.B-$r.T)
$g = [System.Drawing.Graphics]::FromImage($bmp); $dc = $g.GetHdc()
[EmuWin]::PrintWindow($p.MainWindowHandle, $dc, 2) | Out-Null; $g.ReleaseHdc($dc)
# Crop to the two 3DS screens in the middle and shrink, so the picture is small.
$cw = [int]($bmp.Width * 0.34); $cx = [int](($bmp.Width - $cw) / 2); $cy = [int]($bmp.Height * 0.095); $ch = [int]($bmp.Height * 0.85)
$crop = $bmp.Clone((New-Object System.Drawing.Rectangle $cx,$cy,$cw,$ch), $bmp.PixelFormat)
New-Item -ItemType Directory -Force (Split-Path $Out) | Out-Null
$crop.Save($Out)
if (-not $Keep) { Get-Process azahar -ErrorAction SilentlyContinue | Stop-Process }
