# Windows GDI+ encoder for physics-screenshots.mjs (pwsh 7.5 or newer). Input is a JSON
# document on stdin containing the viewport crop and compressed compositor frames.
using namespace System.IO
using namespace System.Drawing
using namespace System.Drawing.Imaging

param([Parameter(Mandatory)][string] $OutputPath)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Add-Type -AssemblyName System.Drawing.Common

function Read-ViewportFrame($Data, $Clip) {
    $stream = [MemoryStream]::new([Convert]::FromBase64String($Data), $false)
    $source = $null
    try {
        $source = [Bitmap]::new($stream)
        $left = [Math]::Ceiling($Clip.left * $source.Width)
        $top = [Math]::Ceiling($Clip.top * $source.Height)
        $width = [Math]::Floor($Clip.right * $source.Width) - $left
        $height = [Math]::Floor($Clip.bottom * $source.Height) - $top
        if ($width -le 0 -or $height -le 0) { throw 'Empty viewport crop' }
        return $source.Clone([Rectangle]::new($left, $top, $width, $height), [PixelFormat]::Format32bppArgb)
    } finally {
        if ($source) { $source.Dispose() }
        $stream.Dispose()
    }
}

$movie = [Console]::In.ReadToEnd() | ConvertFrom-Json -AsHashtable
if ($movie.frames.Count -lt 2) { throw 'Missing Play frames' }
# A frame on the ramp has all the scene colours, even if the first swap is
# still loading. A shared palette prevents the stationary background flashing.
$sample = Read-ViewportFrame $movie.frames[[Math]::Floor($movie.frames.Count / 3)].data $movie.clip
try {
    $size = $sample.Size
    $palette = [ColorPalette]::CreateOptimalPalette(256, $false, $sample)
    if ($palette.Entries.Count -lt 8) { throw 'No scene colours in captured viewport' }
} finally {
    $sample.Dispose()
}
$gif = [MemoryStream]::new()
try {
    foreach ($frame in $movie.frames) {
        $image = Read-ViewportFrame $frame.data $movie.clip
        $buffer = [MemoryStream]::new()
        try {
            if ($size -ne $image.Size) { throw 'Viewport changed size during Play' }
            # Solid palette matching keeps the flat stage free of dither noise.
            $image.ConvertFormat([PixelFormat]::Format8bppIndexed, [DitherType]::Solid,
                [PaletteType]::Custom, $palette, 0)
            $image.Save($buffer, [ImageFormat]::Gif)
            $bytes = $buffer.ToArray()
        } finally {
            $image.Dispose()
            $buffer.Dispose()
        }

        # Keep the compressed image blocks and add GIF89a playback controls.
        $offset = 13
        if ($bytes[10] -band 0x80) { $offset += 3 * (2 -shl ($bytes[10] -band 7)) }
        if ($bytes[$offset] -ne 0x2C -or $bytes[-1] -ne 0x3B) { throw 'Unexpected GIF layout' }
        if ($gif.Length -eq 0) {
            $gif.Write($bytes, 0, $offset)
            $loop = [byte[]](0x21, 0xFF, 11) + [Text.Encoding]::ASCII.GetBytes('NETSCAPE2.0') +
                [byte[]](3, 1, 0, 0, 0)
            $gif.Write($loop, 0, $loop.Length)
        }
        $delay = [uint16]$frame.delay
        $control = [byte[]](0x21, 0xF9, 4, 4, ($delay -band 255), ($delay -shr 8), 0, 0)
        $gif.Write($control, 0, $control.Length)
        $gif.Write($bytes, $offset, $bytes.Length - $offset - 1)
    }
    $gif.WriteByte(0x3B)
    [File]::WriteAllBytes($OutputPath, $gif.ToArray())
} finally {
    $gif.Dispose()
}
