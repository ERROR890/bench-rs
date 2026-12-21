param([string]$Dir, [string]$Out)
Add-Type -AssemblyName System.Drawing
$files = (Get-ChildItem $Dir -Filter *.png -ErrorAction SilentlyContinue | Sort-Object Name)
if (-not $files.Count) { "sheet: no screenshots in $Dir"; return }
$cols = 6; $tw = 320; $th = 180; $rows = [math]::Ceiling($files.Count / $cols)
$sheet = New-Object Drawing.Bitmap ($cols * $tw), ($rows * ($th + 16))
$g = [Drawing.Graphics]::FromImage($sheet); $g.Clear([Drawing.Color]::Black)
$font = New-Object Drawing.Font 'Arial', 9
for ($i = 0; $i -lt $files.Count; $i++) {
    $img = [Drawing.Image]::FromFile($files[$i].FullName)
    $x = ($i % $cols) * $tw; $y = [math]::Floor($i / $cols) * ($th + 16)
    $g.DrawImage($img, $x, $y + 16, $tw, $th); $g.DrawString($files[$i].BaseName, $font, [Drawing.Brushes]::White, $x + 2, $y + 1); $img.Dispose()
}
$sheet.Save($Out, [Drawing.Imaging.ImageFormat]::Png); $g.Dispose(); $sheet.Dispose()
