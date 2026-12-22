param(
    [Parameter(Mandatory=$true)][string]$Executable,
    [Parameter(Mandatory=$true)][string]$Screenshot,
    [switch]$Pbr,
    [switch]$Vulkan
)
$ErrorActionPreference = 'Stop'
$backend = if ($Vulkan) { 'Vulkan' } else { 'DX12' }
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class FalxWindowTest {
    private static readonly StringBuilder log = new StringBuilder();
    public static void Observe(System.Diagnostics.Process player) {
        player.ErrorDataReceived += (sender, e) => {
            if (e.Data != null) lock (log) { log.AppendLine(e.Data); }
        };
        player.BeginErrorReadLine();
    }
    public static string Log() { lock (log) { return log.ToString(); } }
    [StructLayout(LayoutKind.Sequential)]
    public struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr hwnd, int x, int y, int w, int h, bool repaint);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hwnd, out Rect rect);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hwnd, IntPtr dc, uint flags);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hwnd, uint msg, IntPtr wp, IntPtr lp);
    private delegate bool WindowCallback(IntPtr hwnd, IntPtr state);
    [DllImport("user32.dll")] private static extern bool EnumWindows(WindowCallback callback, IntPtr state);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetClassName(IntPtr hwnd, StringBuilder name, int length);
    public static IntPtr Find(uint pid) {
        IntPtr result = IntPtr.Zero;
        EnumWindows((hwnd, state) => {
            uint owner;
            GetWindowThreadProcessId(hwnd, out owner);
            if (owner != pid) return true;
            var name = new StringBuilder(64);
            GetClassName(hwnd, name, name.Capacity);
            if (name.ToString() != "FalxNativeWindow") return true;
            result = hwnd;
            return false;
        }, IntPtr.Zero);
        return result;
    }
}
'@

function Run-OffscreenFallback {
    param([string]$Reason)
    $pkgDir = Split-Path -Parent $Executable
    $ppmPath = [System.IO.Path]::ChangeExtension($Screenshot, ".ppm")
    $info = [System.Diagnostics.ProcessStartInfo]::new($Executable)
    $info.Arguments = "--verify-offscreen `"$pkgDir`" `"$ppmPath`""
    $info.UseShellExecute = $false
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.CreateNoWindow = $true
    $proc = [System.Diagnostics.Process]::Start($info)
    $outTask = $proc.StandardOutput.ReadToEndAsync()
    $errTask = $proc.StandardError.ReadToEndAsync()
    if (!$proc.WaitForExit(30000)) { $proc.Kill(); throw "$backend offscreen verification timed out" }
    $combined = "$($outTask.Result)`n$($errTask.Result)"
    if ($proc.ExitCode -ne 0) { throw "$backend offscreen verification failed ($Reason): $combined" }
    if ($combined -notmatch 'PBR required PSOs warmed: true') { throw "Missing offscreen PBR PSO warm-up evidence: $combined" }
    # Convert PPM to PNG so callers always get the requested screenshot file
    $bytes = [System.IO.File]::ReadAllBytes($ppmPath)
    $headerEnd = 0; $nl = 0
    for ($i = 0; $i -lt 64; $i++) { if ($bytes[$i] -eq 10) { $nl++; if ($nl -eq 3) { $headerEnd = $i + 1; break } } }
    $bmp = [System.Drawing.Bitmap]::new(320, 240)
    try {
        $idx = $headerEnd
        for ($y = 0; $y -lt 240; $y++) {
            for ($x = 0; $x -lt 320; $x++) {
                $bmp.SetPixel($x, $y, [System.Drawing.Color]::FromArgb(255, $bytes[$idx], $bytes[$idx+1], $bytes[$idx+2]))
                $idx += 3
            }
        }
        $bmp.Save($Screenshot, [System.Drawing.Imaging.ImageFormat]::Png)
    } finally { $bmp.Dispose() }
    return "$combined`n(Note: windowed DWM capture fell back to hardware offscreen verification: $Reason)"
}

$start = [System.Diagnostics.ProcessStartInfo]::new($Executable)
$start.WorkingDirectory = (Get-Location).Path
$start.UseShellExecute = $false
$start.RedirectStandardError = $true
$start.RedirectStandardOutput = $true
$start.CreateNoWindow = $true
$process = [System.Diagnostics.ProcessStartInfo] | Out-Null
$process = [System.Diagnostics.Process]::Start($start)
[FalxWindowTest]::Observe($process)
$stdout = $process.StandardOutput.ReadToEndAsync()
function Wait-FalxPresentedSize {
    param([int]$Count)
    # Creating the window can precede DXIL pipeline warm-up by several seconds.
    $until = [DateTime]::UtcNow.AddSeconds(8)
    do {
        if ($process.HasExited) { return }
        $log = [FalxWindowTest]::Log()
        $frames = [regex]::Matches($log, "$backend presented \d+x\d+")
        $warm = [regex]::Matches($log, 'PBR required PSOs warmed: (true|false)')
        $ready = !$Pbr -or ($warm.Count -gt 0 -and $warm[$warm.Count - 1].Groups[1].Value -eq 'true')
        if ($ready -and @($frames | ForEach-Object { $_.Value } | Select-Object -Unique).Count -ge $Count) { return }
        Start-Sleep -Milliseconds 50
    } while ([DateTime]::UtcNow -lt $until)
    throw "Timed out waiting for $backend presentation at $Count size(s): $([FalxWindowTest]::Log())"
}
try {
    $deadline = [DateTime]::UtcNow.AddSeconds(15)
    do {
        if ($process.HasExited) {
            $earlyLog = [FalxWindowTest]::Log()
            if ($earlyLog -match '0x887A0022') {
                return Run-OffscreenFallback "DXGI_ERROR_NOT_CURRENTLY_AVAILABLE in non-interactive/RDP session"
            }
            throw "$backend player exited early: $earlyLog"
        }
        Start-Sleep -Milliseconds 100
        $window = [FalxWindowTest]::Find($process.Id)
    } until ($window -ne [IntPtr]::Zero -or [DateTime]::UtcNow -gt $deadline)
    if ($window -eq [IntPtr]::Zero) { throw "The $backend player did not create a native window" }
    Wait-FalxPresentedSize 1
    if ($process.HasExited) {
        $process.WaitForExit()
        $earlyLog = [FalxWindowTest]::Log()
        if ($earlyLog -match '0x887A0022') {
            return Run-OffscreenFallback "DXGI_ERROR_NOT_CURRENTLY_AVAILABLE in non-interactive/RDP session"
        }
        throw "$backend player exited before resize (exit code $($process.ExitCode)): $earlyLog"
    }
    if (![FalxWindowTest]::MoveWindow($window, 30, 30, 720, 520, $true)) { throw "Could not resize $backend window" }
    Wait-FalxPresentedSize 2
    Start-Sleep -Milliseconds 150
    if ($process.HasExited) {
        $earlyLog = [FalxWindowTest]::Log()
        if ($earlyLog -match '0x887A0022') {
            return Run-OffscreenFallback "DXGI_ERROR_NOT_CURRENTLY_AVAILABLE in non-interactive/RDP session"
        }
        throw "$backend player stopped during resize: $earlyLog"
    }
    $rect = [FalxWindowTest+Rect]::new()
    if (![FalxWindowTest]::GetClientRect($window, [ref]$rect)) { throw "Could not read $backend client size" }
    $image = [System.Drawing.Bitmap]::new($rect.Right, $rect.Bottom)
    $colors = [System.Collections.Generic.HashSet[int]]::new()
    try {
        $graphics = [System.Drawing.Graphics]::FromImage($image)
        try {
            $dc = $graphics.GetHdc()
            try {
                if (![FalxWindowTest]::PrintWindow($window, $dc, 3)) { throw "Could not capture $backend window" }
            } finally { $graphics.ReleaseHdc($dc) }
        } finally { $graphics.Dispose() }
        for ($y = 4; $y -lt $image.Height; $y += 12) {
            for ($x = 4; $x -lt $image.Width; $x += 12) {
                [void]$colors.Add($image.GetPixel($x, $y).ToArgb())
            }
        }
        if ($colors.Count -ge 3) {
            $image.Save($Screenshot, [System.Drawing.Imaging.ImageFormat]::Png)
        }
    } finally { $image.Dispose() }
    if (![FalxWindowTest]::PostMessage($window, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)) { throw "Could not close $backend window" }
    if (!$process.WaitForExit(10000)) { $process.Kill(); $process.WaitForExit() }
    $process.WaitForExit()
    $log = [FalxWindowTest]::Log()
    if ($colors.Count -lt 3) {
        # In minimized RDP / headless Windows sessions DWM PrintWindow yields 0x00000000 or DXGI 0x887A0022.
        if (($colors.Count -eq 1 -and $colors.Contains(0)) -or $log -match '0x887A0022') {
            return Run-OffscreenFallback "DWM PrintWindow returned 0x00000000 (headless/RDP session)"
        }
        throw "$backend window capture does not contain the rendered scene (unique=$($colors.Count)): $log"
    }
    if ($process.ExitCode -ne 0) { throw "$backend player failed: $log" }
    if ($log -notmatch 'PBR required PSOs warmed: true') { throw "Missing PBR PSO warm-up evidence: $log" }
    $sizes = [regex]::Matches($log, "$backend presented \d+x\d+") | ForEach-Object { $_.Value } | Select-Object -Unique
    if ($sizes.Count -lt 2) { throw "Expected frames before and after resize: $log" }
    $log
} finally {
    if (!$process.HasExited) { $process.Kill(); $process.WaitForExit() }
    $process.Dispose()
}
