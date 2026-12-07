<#
.SYNOPSIS
    Generates Studio Dark geometric NexusBridge icons for Windows (PNG + multi-size ICO) and Android (mipmap PNGs).
#>
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing

$RepoRoot = Split-Path -Parent $PSScriptRoot

function Draw-NexusIcon([int]$Size, [bool]$RoundMask = $false) {
    $bmp = New-Object System.Drawing.Bitmap $Size, $Size, ([System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)

    $s = [float]$Size
    $bgColor = [System.Drawing.Color]::FromArgb(255, 11, 15, 23)      # #0B0F17
    $borderColor = [System.Drawing.Color]::FromArgb(255, 35, 48, 68)  # #233044
    $iceBlue = [System.Drawing.Color]::FromArgb(255, 56, 189, 248)    # #38BDF8
    $white = [System.Drawing.Color]::FromArgb(255, 248, 250, 252)     # #F8FAFC

    $pad = $s * 0.04
    $w = $s - ($pad * 2)
    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    if ($RoundMask) {
        $path.AddEllipse($pad, $pad, $w, $w)
    } else {
        $r = $s * 0.22
        $d = $r * 2
        $path.AddArc($pad, $pad, $d, $d, 180, 90)
        $path.AddArc($pad + $w - $d, $pad, $d, $d, 270, 90)
        $path.AddArc($pad + $w - $d, $pad + $w - $d, $d, $d, 0, 90)
        $path.AddArc($pad, $pad + $w - $d, $d, $d, 90, 90)
        $path.CloseFigure()
    }

    $bgBrush = New-Object System.Drawing.SolidBrush $bgColor
    $g.FillPath($bgBrush, $path)

    $borderW = [Math]::Max(1.0, $s * 0.03)
    $borderPen = New-Object System.Drawing.Pen $borderColor, $borderW
    $g.DrawPath($borderPen, $path)

    # Geometric dual-node interlocking bridge mark
    $strokeW = [Math]::Max(1.5, $s * 0.085)
    $bluePen = New-Object System.Drawing.Pen $iceBlue, $strokeW
    $bluePen.StartCap = [System.Drawing.Drawing2D.LineCap]::Round
    $bluePen.EndCap = [System.Drawing.Drawing2D.LineCap]::Round

    $whitePen = New-Object System.Drawing.Pen $white, $strokeW
    $whitePen.StartCap = [System.Drawing.Drawing2D.LineCap]::Round
    $whitePen.EndCap = [System.Drawing.Drawing2D.LineCap]::Round

    # Two parallel interlocking bridge rails
    $g.DrawLine($bluePen, $s * 0.30, $s * 0.36, $s * 0.70, $s * 0.36)
    $g.DrawLine($whitePen, $s * 0.30, $s * 0.64, $s * 0.70, $s * 0.64)
    # Cross-link bridge strut
    $g.DrawLine($bluePen, $s * 0.36, $s * 0.62, $s * 0.64, $s * 0.38)

    # Left & Right terminal nodes
    $nodeR = $s * 0.13
    $innerR = $s * 0.055
    $whiteBrush = New-Object System.Drawing.SolidBrush $white
    $blueBrush = New-Object System.Drawing.SolidBrush $iceBlue

    # Left node (White ring with dark core)
    $lx = $s * 0.28; $ly = $s * 0.50
    $g.FillEllipse($whiteBrush, $lx - $nodeR, $ly - $nodeR, $nodeR * 2, $nodeR * 2)
    $g.FillEllipse($bgBrush, $lx - $innerR, $ly - $innerR, $innerR * 2, $innerR * 2)

    # Right node (Ice-blue ring with dark core)
    $rx = $s * 0.72; $ry = $s * 0.50
    $g.FillEllipse($blueBrush, $rx - $nodeR, $ry - $nodeR, $nodeR * 2, $nodeR * 2)
    $g.FillEllipse($bgBrush, $rx - $innerR, $ry - $innerR, $innerR * 2, $innerR * 2)

    $bluePen.Dispose(); $whitePen.Dispose(); $borderPen.Dispose()
    $bgBrush.Dispose(); $whiteBrush.Dispose(); $blueBrush.Dispose()
    $path.Dispose(); $g.Dispose()
    return $bmp
}

function Write-MultiSizeIco([string]$OutPath, [int[]]$Sizes) {
    $msList = New-Object System.Collections.Generic.List[byte[]]
    foreach ($sz in $Sizes) {
        $bmp = Draw-NexusIcon $sz $false
        $ms = New-Object System.IO.MemoryStream
        $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
        $msList.Add($ms.ToArray())
        $ms.Dispose()
        $bmp.Dispose()
    }

    $fs = [System.IO.File]::Create($OutPath)
    $bw = New-Object System.IO.BinaryWriter $fs
    # ICONDIR header: reserved(2)=0, type(2)=1, count(2)
    $bw.Write([uint16]0)
    $bw.Write([uint16]1)
    $bw.Write([uint16]$Sizes.Length)

    $offset = 6 + (16 * $Sizes.Length)
    for ($i = 0; $i -lt $Sizes.Length; $i++) {
        $sz = $Sizes[$i]
        $data = $msList[$i]
        $dimByte = if ($sz -ge 256) { [byte]0 } else { [byte]$sz }
        $bw.Write($dimByte)                 # width
        $bw.Write($dimByte)                 # height
        $bw.Write([byte]0)                  # color count
        $bw.Write([byte]0)                  # reserved
        $bw.Write([uint16]1)                # planes
        $bw.Write([uint16]32)               # bpp
        $bw.Write([uint32]$data.Length)     # bytes in res
        $bw.Write([uint32]$offset)          # image offset
        $offset += $data.Length
    }
    foreach ($data in $msList) {
        $bw.Write($data)
    }
    $bw.Flush()
    $bw.Close()
    $fs.Close()
}

# 1. Windows Icons
$WinIcons = Join-Path $RepoRoot "apps\win-ui\src-tauri\icons"
New-Item -ItemType Directory -Force -Path $WinIcons | Out-Null

foreach ($pair in @(
    @{ Name = "32x32.png"; Size = 32 },
    @{ Name = "128x128.png"; Size = 128 },
    @{ Name = "128x128@2x.png"; Size = 256 },
    @{ Name = "icon.png"; Size = 512 }
)) {
    $bmp = Draw-NexusIcon $pair.Size $false
    $bmp.Save((Join-Path $WinIcons $pair.Name), [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
}
Write-MultiSizeIco (Join-Path $WinIcons "icon.ico") @(16, 32, 48, 64, 128, 256)
Write-Host "Generated Windows Studio Dark icons in $WinIcons"

# 2. Android Mipmap Fallback PNGs
$ResDir = Join-Path $RepoRoot "apps\android\app\src\main\res"
foreach ($density in @(
    @{ Dir = "mipmap-mdpi"; Size = 48 },
    @{ Dir = "mipmap-hdpi"; Size = 72 },
    @{ Dir = "mipmap-xhdpi"; Size = 96 },
    @{ Dir = "mipmap-xxhdpi"; Size = 144 },
    @{ Dir = "mipmap-xxxhdpi"; Size = 192 }
)) {
    $dir = Join-Path $ResDir $density.Dir
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $bmpSq = Draw-NexusIcon $density.Size $false
    $bmpSq.Save((Join-Path $dir "ic_launcher.png"), [System.Drawing.Imaging.ImageFormat]::Png)
    $bmpSq.Dispose()

    $bmpRd = Draw-NexusIcon $density.Size $true
    $bmpRd.Save((Join-Path $dir "ic_launcher_round.png"), [System.Drawing.Imaging.ImageFormat]::Png)
    $bmpRd.Dispose()
}
Write-Host "Generated Android mipmap PNG icons in $ResDir"
