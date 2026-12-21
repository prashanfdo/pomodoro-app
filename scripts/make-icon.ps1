# Draws assets/app.ico: the design's progress ring on a dark rounded tile.
# Each size is drawn on its own (not scaled down), and the ICO stores them as PNGs.
# Run: pwsh scripts/make-icon.ps1
Add-Type -AssemblyName System.Drawing

$out = Join-Path $PSScriptRoot '..\assets\app.ico'
$sizes = 16, 20, 24, 32, 40, 48, 64, 128, 256

function Draw-Icon([int]$n) {
    $bmp = New-Object System.Drawing.Bitmap $n, $n, ([System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = 'AntiAlias'
    $g.Clear([System.Drawing.Color]::Transparent)

    # Dark tile with rounded corners (the window color).
    $r = [math]::Max(3, $n * 0.22)
    $tile = New-Object System.Drawing.Drawing2D.GraphicsPath
    $tile.AddArc(0, 0, 2 * $r, 2 * $r, 180, 90)
    $tile.AddArc($n - 2 * $r, 0, 2 * $r, 2 * $r, 270, 90)
    $tile.AddArc($n - 2 * $r, $n - 2 * $r, 2 * $r, 2 * $r, 0, 90)
    $tile.AddArc(0, $n - 2 * $r, 2 * $r, 2 * $r, 90, 90)
    $tile.CloseFigure()
    $g.FillPath((New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(0x14, 0x14, 0x16))), $tile)

    # Ring: thicker than the design's 3px so it reads at 16px.
    $w = [math]::Max(2, $n * 0.11)
    $pad = $n * 0.2
    $box = New-Object System.Drawing.RectangleF ($pad), ($pad), ($n - 2 * $pad), ($n - 2 * $pad)
    $track = New-Object System.Drawing.Pen ([System.Drawing.Color]::FromArgb(0x3a, 0x3a, 0x40)), $w
    $g.DrawEllipse($track, $box)
    $arc = New-Object System.Drawing.Pen ([System.Drawing.Color]::FromArgb(0xff, 0x5a, 0x4e)), $w
    $arc.StartCap = 'Round'; $arc.EndCap = 'Round'
    # Starts at 12 o'clock, runs clockwise three quarters of the way.
    $g.DrawArc($arc, $box, -90, 270)

    # Center dot in the accent color.
    $d = $n * 0.16
    $g.FillEllipse((New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(0xff, 0x5a, 0x4e))), ($n - $d) / 2, ($n - $d) / 2, $d, $d)

    $g.Dispose()
    $ms = New-Object System.IO.MemoryStream
    $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    , $ms.ToArray()
}

$pngs = foreach ($n in $sizes) { , (Draw-Icon $n) }

$fs = [System.IO.File]::Create($out)
$bw = New-Object System.IO.BinaryWriter $fs
$bw.Write([uint16]0); $bw.Write([uint16]1); $bw.Write([uint16]$sizes.Count)
$offset = 6 + 16 * $sizes.Count
for ($i = 0; $i -lt $sizes.Count; $i++) {
    $n = $sizes[$i]; $len = $pngs[$i].Length
    $bw.Write([byte]($n % 256)); $bw.Write([byte]($n % 256))  # 256 is stored as 0
    $bw.Write([byte]0); $bw.Write([byte]0)
    $bw.Write([uint16]1); $bw.Write([uint16]32)
    $bw.Write([uint32]$len); $bw.Write([uint32]$offset)
    $offset += $len
}
foreach ($p in $pngs) { $bw.Write($p) }
$bw.Close()
"wrote $out ($((Get-Item $out).Length) bytes)"
