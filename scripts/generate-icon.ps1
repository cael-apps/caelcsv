[CmdletBinding()]
param(
    [string]$SourcePng = "",
    [string]$OutDir = "",
    [switch]$EmitLinuxPng
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing

if ([string]::IsNullOrWhiteSpace($SourcePng)) {
    $SourcePng = Join-Path $PSScriptRoot "..\assets\icon-source.png"
}
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $PSScriptRoot "..\assets"
}

if (-not (Test-Path $SourcePng)) {
    throw "Missing source icon PNG: $SourcePng"
}

if (-not (Test-Path $OutDir)) {
    New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
}

$resolvedSource = (Resolve-Path $SourcePng).Path
$resolvedOut = (Resolve-Path $OutDir).Path

$srcImg = New-Object System.Drawing.Bitmap($resolvedSource)
try {
    if ($srcImg.Width -ne $srcImg.Height) {
        Write-Warning "Source icon is not square ($($srcImg.Width)x$($srcImg.Height)); output will be stretched to square frames."
    }
    if ($srcImg.Width -lt 512 -or $srcImg.Height -lt 512) {
        Write-Warning "Source icon is smaller than the recommended 512x512 minimum ($($srcImg.Width)x$($srcImg.Height))."
    }

    function New-ResizedFrame {
        param([int]$Size)

        $bmp = New-Object System.Drawing.Bitmap($Size, $Size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
        $g = [System.Drawing.Graphics]::FromImage($bmp)
        $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
        $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
        $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
        $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
        $g.Clear([System.Drawing.Color]::Transparent)
        $g.DrawImage($srcImg, 0, 0, $Size, $Size)

        $ms = New-Object System.IO.MemoryStream
        $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
        $pngBytes = $ms.ToArray()
        $ms.Dispose()

        $rgbaBytes = $null
        if ($Size -eq 64) {
            $rect = New-Object System.Drawing.Rectangle(0, 0, $Size, $Size)
            $bmpData = $bmp.LockBits($rect, [System.Drawing.Imaging.ImageLockMode]::ReadOnly, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
            try {
                $total = $Size * $Size * 4
                $bgra = New-Object byte[] $total
                [System.Runtime.InteropServices.Marshal]::Copy($bmpData.Scan0, $bgra, 0, $total)
                $rgbaBytes = New-Object byte[] $total
                for ($i = 0; $i -lt $total; $i += 4) {
                    $rgbaBytes[$i]     = $bgra[$i + 2] # R
                    $rgbaBytes[$i + 1] = $bgra[$i + 1] # G
                    $rgbaBytes[$i + 2] = $bgra[$i]     # B
                    $rgbaBytes[$i + 3] = $bgra[$i + 3] # A
                }
            } finally {
                $bmp.UnlockBits($bmpData)
            }
        }

        $g.Dispose()
        $bmp.Dispose()
        return @{ Png = $pngBytes; Rgba = $rgbaBytes }
    }

    $icoSizes = @(16, 24, 32, 48, 64, 256)
    $frames = @()
    $rgba64 = $null
    foreach ($s in $icoSizes) {
        $res = New-ResizedFrame -Size $s
        $frames += ,$res.Png
        if ($s -eq 64) {
            $rgba64 = $res.Rgba
        }
    }

    $icoPath = Join-Path $resolvedOut "icon.ico"
    $fs = [System.IO.File]::Create($icoPath)
    $bw = New-Object System.IO.BinaryWriter($fs)
    try {
        # ICONDIR header: reserved(0), type(1=icon), count
        $bw.Write([uint16]0)
        $bw.Write([uint16]1)
        $bw.Write([uint16]$icoSizes.Count)

        $offset = 6 + 16 * $icoSizes.Count
        for ($i = 0; $i -lt $icoSizes.Count; $i++) {
            $sz = $icoSizes[$i]
            $data = $frames[$i]
            $dimByte = if ($sz -ge 256) { [byte]0 } else { [byte]$sz }
            $bw.Write($dimByte)            # width
            $bw.Write($dimByte)            # height
            $bw.Write([byte]0)             # color count
            $bw.Write([byte]0)             # reserved
            $bw.Write([uint16]1)           # planes
            $bw.Write([uint16]32)          # bpp
            $bw.Write([uint32]$data.Length)
            $bw.Write([uint32]$offset)
            $offset += $data.Length
        }
        foreach ($data in $frames) {
            $bw.Write($data)
        }
    } finally {
        $bw.Dispose()
        $fs.Dispose()
    }

    $rgbaPath = Join-Path $resolvedOut "icon_64.rgba"
    [System.IO.File]::WriteAllBytes($rgbaPath, $rgba64)
    Write-Output "Generated $icoPath and $rgbaPath ($($rgba64.Length) bytes)"

    if ($EmitLinuxPng) {
        $linuxSizes = @(512, 256, 128)
        foreach ($ls in $linuxSizes) {
            if ($srcImg.Width -ge $ls -and $srcImg.Height -ge $ls) {
                $pngRes = New-ResizedFrame -Size $ls
                $pngPath = Join-Path $resolvedOut "icon-$ls.png"
                [System.IO.File]::WriteAllBytes($pngPath, $pngRes.Png)
                Write-Output "Generated $pngPath (${ls}x${ls})"
            } else {
                Write-Warning "Skipping icon-$ls.png to avoid upscaling ($($srcImg.Width)x$($srcImg.Height) < ${ls}x${ls})."
            }
        }
    }
} finally {
    $srcImg.Dispose()
}
