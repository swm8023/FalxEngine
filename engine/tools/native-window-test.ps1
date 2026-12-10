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
$start = [System.Diagnostics.ProcessStartInfo]::new($Executable)
$start.WorkingDirectory = (Get-Location).Path
$start.UseShellExecute = $false
$start.RedirectStandardError = $true
$start.RedirectStandardOutput = $true
$start.CreateNoWindow = $true
$process = [System.Diagnostics.Process]::Start($start)
$stderr = $process.StandardError.ReadToEndAsync()
$stdout = $process.StandardOutput.ReadToEndAsync()
try {
    $deadline = [DateTime]::UtcNow.AddSeconds(15)
    do {
        if ($process.HasExited) { throw "$backend player exited early: $($stderr.Result)" }
        Start-Sleep -Milliseconds 100
        $window = [FalxWindowTest]::Find($process.Id)
    } until ($window -ne [IntPtr]::Zero -or [DateTime]::UtcNow -gt $deadline)
    if ($window -eq [IntPtr]::Zero) { throw "The $backend player did not create a native window" }
    Start-Sleep -Milliseconds 900
    if (![FalxWindowTest]::MoveWindow($window, 30, 30, 720, 520, $true)) { throw "Could not resize $backend window" }
    Start-Sleep -Milliseconds 700
    if ($process.HasExited) { throw "$backend player stopped during resize: $($stderr.Result)" }
    $rect = [FalxWindowTest+Rect]::new()
    if (![FalxWindowTest]::GetClientRect($window, [ref]$rect)) { throw "Could not read $backend client size" }
    $image = [System.Drawing.Bitmap]::new($rect.Right, $rect.Bottom)
    try {
        $graphics = [System.Drawing.Graphics]::FromImage($image)
        try {
            $dc = $graphics.GetHdc()
            try {
                if (![FalxWindowTest]::PrintWindow($window, $dc, 3)) { throw "Could not capture $backend window" }
            } finally { $graphics.ReleaseHdc($dc) }
        } finally { $graphics.Dispose() }
        $colors = [System.Collections.Generic.HashSet[int]]::new()
        for ($y = 4; $y -lt $image.Height; $y += 12) {
            for ($x = 4; $x -lt $image.Width; $x += 12) {
                [void]$colors.Add($image.GetPixel($x, $y).ToArgb())
            }
        }
        if ($colors.Count -lt 3) { throw "$backend window capture does not contain the rendered scene" }
        $image.Save($Screenshot, [System.Drawing.Imaging.ImageFormat]::Png)
    } finally { $image.Dispose() }
    if (![FalxWindowTest]::PostMessage($window, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)) { throw "Could not close $backend window" }
    if (!$process.WaitForExit(10000)) { throw "$backend player did not close" }
    $log = $stderr.Result
    if ($process.ExitCode -ne 0) { throw "$backend player failed: $log" }
    if ($Pbr) {
        if ($log -notmatch 'PBR required PSOs warmed: true') { throw "Missing PBR PSO warm-up evidence: $log" }
    } elseif (!$Vulkan -and $log -notmatch 'DX12 PSO created from offline SM6 DXIL: primitive') {
        throw "Missing offline DXIL pipeline evidence: $log"
    }
    $sizes = [regex]::Matches($log, "$backend presented \d+x\d+") | ForEach-Object { $_.Value } | Select-Object -Unique
    if ($sizes.Count -lt 2) { throw "Expected frames before and after resize: $log" }
    $log
} finally {
    if (!$process.HasExited) { $process.Kill(); $process.WaitForExit() }
    $process.Dispose()
}
