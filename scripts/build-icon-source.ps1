[CmdletBinding()]
param(
    [string]$OutPath = ""
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing

if ([string]::IsNullOrWhiteSpace($OutPath)) {
    $OutPath = Join-Path $PSScriptRoot "..\assets\icon-source.png"
}

$outDir = Split-Path -Parent $OutPath
if (-not [string]::IsNullOrWhiteSpace($outDir) -and -not (Test-Path $outDir)) {
    New-Item -ItemType Directory -Force -Path $outDir | Out-Null
}

function New-RoundedRectPath {
    param(
        [float]$X,
        [float]$Y,
        [float]$Width,
        [float]$Height,
        [float]$TopRadius,
        [float]$BottomRadius
    )
    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    $dTop = $TopRadius * 2.0
    $dBot = $BottomRadius * 2.0

    if ($TopRadius -gt 0) {
        $path.AddArc($X, $Y, $dTop, $dTop, 180, 90)
        $path.AddArc($X + $Width - $dTop, $Y, $dTop, $dTop, 270, 90)
    } else {
        $path.AddLine($X, $Y, $X + $Width, $Y)
    }

    if ($BottomRadius -gt 0) {
        $path.AddArc($X + $Width - $dBot, $Y + $Height - $dBot, $dBot, $dBot, 0, 90)
        $path.AddArc($X, $Y + $Height - $dBot, $dBot, $dBot, 90, 90)
    } else {
        $path.AddLine($X + $Width, $Y + $Height, $X, $Y + $Height)
    }

    $path.CloseFigure()
    return $path
}

$size = 1024
$bmp = New-Object System.Drawing.Bitmap($size, $size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
$g = [System.Drawing.Graphics]::FromImage($bmp)

try {
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)

    # Rounded squircle (~22% corner radius)
    $margin = 32.0
    $boxSize = $size - ($margin * 2.0) # 960
    $squircleRadius = [float][Math]::Round($boxSize * 0.22) # 211px (~22%)

    $squircleRect = New-Object System.Drawing.RectangleF($margin, $margin, $boxSize, $boxSize)
    $squirclePath = New-RoundedRectPath -X $margin -Y $margin -Width $boxSize -Height $boxSize -TopRadius $squircleRadius -BottomRadius $squircleRadius

    # Dark charcoal fill (#14171C -> #1C2128)
    $bgTop = [System.Drawing.Color]::FromArgb(255, 0x14, 0x17, 0x1C)
    $bgBot = [System.Drawing.Color]::FromArgb(255, 0x1C, 0x21, 0x28)
    $bgBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
        [System.Drawing.PointF]::new(512.0, $margin),
        [System.Drawing.PointF]::new(512.0, $margin + $boxSize),
        $bgTop,
        $bgBot
    )
    $g.FillPath($bgBrush, $squirclePath)
    $bgBrush.Dispose()

    # Neutral metallic inner rim (#4B5563 -> #2B313A)
    $rimInset = 7.0
    $rimPath = New-RoundedRectPath `
        -X ($margin + $rimInset) `
        -Y ($margin + $rimInset) `
        -Width ($boxSize - ($rimInset * 2.0)) `
        -Height ($boxSize - ($rimInset * 2.0)) `
        -TopRadius ($squircleRadius - $rimInset) `
        -BottomRadius ($squircleRadius - $rimInset)

    $rimTop = [System.Drawing.Color]::FromArgb(255, 0x4B, 0x55, 0x63)
    $rimBot = [System.Drawing.Color]::FromArgb(255, 0x2B, 0x31, 0x3A)
    $rimBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
        [System.Drawing.PointF]::new(512.0, $margin),
        [System.Drawing.PointF]::new(512.0, $margin + $boxSize),
        $rimTop,
        $rimBot
    )
    $rimPen = New-Object System.Drawing.Pen($rimBrush, 14.0)
    $g.DrawPath($rimPen, $rimPath)
    $rimPen.Dispose()
    $rimBrush.Dispose()
    $rimPath.Dispose()
    $squirclePath.Dispose()

    # Foreground mark: Violet Purple (#8B5CF6 / #A78BFA) bold geometric data grid
    # Proportioned for crisp 16x16 legibility (576x516 centered on 1024x1024)
    $gridLeft = 224.0
    $gridTop = 254.0
    $gridWidth = 576.0
    $headerHeight = 124.0
    $gap = 36.0
    $colWidth = ($gridWidth - ($gap * 2.0)) / 3.0  # 168px
    $rowHeight = 160.0

    $violetLight = [System.Drawing.Color]::FromArgb(255, 0xA7, 0x8B, 0xFA) # #A78BFA
    $violetMid   = [System.Drawing.Color]::FromArgb(255, 0x8B, 0x5C, 0xF6) # #8B5CF6
    $violetDeep  = [System.Drawing.Color]::FromArgb(255, 0x7C, 0x3A, 0xED) # #7C3AED
    $sheenColor  = [System.Drawing.Color]::FromArgb(72, 0xED, 0xE9, 0xFE)

    # 1. Solid header bar
    $headerPath = New-RoundedRectPath -X $gridLeft -Y $gridTop -Width $gridWidth -Height $headerHeight -TopRadius 34.0 -BottomRadius 14.0
    $headerBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
        [System.Drawing.PointF]::new($gridLeft, $gridTop),
        [System.Drawing.PointF]::new($gridLeft + $gridWidth, $gridTop + $headerHeight),
        $violetLight,
        $violetMid
    )
    $g.FillPath($headerBrush, $headerPath)
    $headerBrush.Dispose()

    # Subtle top highlight inside header bar
    $headerSpecPath = New-RoundedRectPath -X ($gridLeft + 4.0) -Y ($gridTop + 4.0) -Width ($gridWidth - 8.0) -Height 18.0 -TopRadius 28.0 -BottomRadius 6.0
    $specBrush = New-Object System.Drawing.SolidBrush($sheenColor)
    $g.SetClip($headerPath)
    $g.FillPath($specBrush, $headerSpecPath)
    $g.ResetClip()
    $specBrush.Dispose()
    $headerSpecPath.Dispose()
    $headerPath.Dispose()

    # 2. Data cell grid (2 rows x 3 columns)
    $row1Top = $gridTop + $headerHeight + $gap
    $row2Top = $row1Top + $rowHeight + $gap

    $rows = @(
        @{ Y = $row1Top; C1 = $violetLight; C2 = $violetMid; BotCorner = 18.0 },
        @{ Y = $row2Top; C1 = $violetMid;   C2 = $violetDeep; BotCorner = 28.0 }
    )

    foreach ($rIdx in 0..1) {
        $row = $rows[$rIdx]
        for ($cIdx = 0; $cIdx -lt 3; $cIdx++) {
            $cx = $gridLeft + ($cIdx * ($colWidth + $gap))
            $cy = [float]$row.Y
            $botLeft = if ($rIdx -eq 1 -and $cIdx -eq 0) { 30.0 } else { 18.0 }
            $botRight = if ($rIdx -eq 1 -and $cIdx -eq 2) { 30.0 } else { 18.0 }
            $bRadius = [float][Math]::Max($botLeft, $botRight)
            $cellPath = New-RoundedRectPath -X $cx -Y $cy -Width $colWidth -Height $rowHeight -TopRadius 18.0 -BottomRadius $bRadius

            $cellBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
                [System.Drawing.PointF]::new($cx, $cy),
                [System.Drawing.PointF]::new($cx + $colWidth, $cy + $rowHeight),
                $row.C1,
                $row.C2
            )
            $g.FillPath($cellBrush, $cellPath)
            $cellBrush.Dispose()
            $cellPath.Dispose()
        }
    }

    $bmp.Save($OutPath, [System.Drawing.Imaging.ImageFormat]::Png)
    Write-Output "Generated $OutPath (${size}x${size})"
} finally {
    $g.Dispose()
    $bmp.Dispose()
}
