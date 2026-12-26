# Draws meta/banner.png (256x128): the app name on white paper with halftone blobs in red
# ink, for the HOME Menu banner.
Add-Type -AssemblyName System.Drawing
$S = 4; $W = 256 * $S; $H = 128 * $S
$big = New-Object System.Drawing.Bitmap $W, $H
$g = [System.Drawing.Graphics]::FromImage($big)
$g.SmoothingMode = 'AntiAlias'; $g.TextRenderingHint = 'AntiAliasGridFit'
$g.Clear([System.Drawing.Color]::White)
$ink = [System.Drawing.Color]::FromArgb(0xD4, 0x00, 0x0F)
$brush = New-Object System.Drawing.SolidBrush $ink
$step = 7 * $S
$blobs = @(@(0.16, 0.30, 0.30), @(0.86, 0.72, 0.36), @(0.70, 0.12, 0.16))
for ($y = $step / 2; $y -lt $H; $y += $step) {
  for ($x = $step / 2; $x -lt $W; $x += $step) {
    $f = 0
    foreach ($b in $blobs) { $dx = $x - $b[0] * $W; $dy = $y - $b[1] * $H; $r = $b[2] * $H; $f += $r * $r / ($dx * $dx + $dy * $dy + 1) }
    if ($f -gt 0.55) {
      $t = [Math]::Min(1, ($f - 0.55) / 0.95); $rad = $step * 0.40 * $t * $t * (3 - 2 * $t)
      if ($rad -gt 1) { $g.FillEllipse($brush, [float]($x - $rad), [float]($y - $rad), [float]($rad * 2), [float]($rad * 2)) }
    }
  }
}
$font = New-Object System.Drawing.Font 'Arial', (22 * $S), ([System.Drawing.FontStyle]::Bold), ([System.Drawing.GraphicsUnit]::Pixel)
$small = New-Object System.Drawing.Font 'Arial', (10 * $S), ([System.Drawing.FontStyle]::Regular), ([System.Drawing.GraphicsUnit]::Pixel)
$fmt = New-Object System.Drawing.StringFormat; $fmt.Alignment = 'Center'
$size = $g.MeasureString('Matrix Chat', $font)
$bw = $size.Width + 24 * $S; $bh = 50 * $S; $bx = ($W - $bw) / 2; $by = ($H - $bh) / 2
$g.FillRectangle([System.Drawing.Brushes]::White, $bx, $by, $bw, $bh)
$g.DrawRectangle((New-Object System.Drawing.Pen $ink, (1.5 * $S)), $bx, $by, $bw, $bh)
$g.DrawString('Matrix Chat', $font, $brush, ($W / 2), ($by + 5 * $S), $fmt)
$g.DrawString('for 3DS', $small, $brush, ($W / 2), ($by + 32 * $S), $fmt)
$out = New-Object System.Drawing.Bitmap 256, 128
$g2 = [System.Drawing.Graphics]::FromImage($out)
$g2.InterpolationMode = 'HighQualityBicubic'
$g2.DrawImage($big, 0, 0, 256, 128)
$out.Save("$PSScriptRoot\..\meta\banner.png", [System.Drawing.Imaging.ImageFormat]::Png)
