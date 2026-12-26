# Draws icon.png (48x48): two merged halftone blobs in red ink on white paper, square ink
# border. Same dot maths as the app's background.
Add-Type -AssemblyName System.Drawing
$S = 8; $N = 48 * $S
$big = New-Object System.Drawing.Bitmap $N, $N
$g = [System.Drawing.Graphics]::FromImage($big)
$g.SmoothingMode = 'AntiAlias'
$g.Clear([System.Drawing.Color]::White)
$ink = [System.Drawing.Color]::FromArgb(0xD4, 0x00, 0x0F)
$brush = New-Object System.Drawing.SolidBrush $ink
$step = 6 * $S
$blobs = @(@(0.36, 0.40, 0.30), @(0.68, 0.66, 0.22))
for ($y = $step / 2; $y -lt $N; $y += $step) {
  for ($x = $step / 2; $x -lt $N; $x += $step) {
    $f = 0
    foreach ($b in $blobs) { $dx = $x - $b[0] * $N; $dy = $y - $b[1] * $N; $r = $b[2] * $N; $f += $r * $r / ($dx * $dx + $dy * $dy + 1) }
    if ($f -gt 0.55) {
      $t = [Math]::Min(1, ($f - 0.55) / 0.95); $rad = $step * 0.44 * $t * $t * (3 - 2 * $t)
      if ($rad -gt 1) { $g.FillEllipse($brush, [float]($x - $rad), [float]($y - $rad), [float]($rad * 2), [float]($rad * 2)) }
    }
  }
}
$pen = New-Object System.Drawing.Pen $ink, (4 * $S)
$g.DrawRectangle($pen, 0, 0, $N - 1, $N - 1)
$small = New-Object System.Drawing.Bitmap 48, 48
$g2 = [System.Drawing.Graphics]::FromImage($small)
$g2.InterpolationMode = 'HighQualityBicubic'
$g2.DrawImage($big, 0, 0, 48, 48)
$small.Save("$PSScriptRoot\..\icon.png", [System.Drawing.Imaging.ImageFormat]::Png)
