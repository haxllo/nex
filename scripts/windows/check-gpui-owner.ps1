# Read-only interactive smoke check. Start the GPUI-only build with compact mode
# enabled and the launcher closed. No keys, clicks or focus changes are injected.
param([ValidateRange(1,120)][int]$TimeoutSeconds = 20)
$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'This check requires a Windows desktop.' }
if (-not ('NexOwnerProbe' -as [type])) {
    Add-Type @'
using System;
using System.Diagnostics;
using System.Runtime.InteropServices;
public static class NexOwnerProbe {
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int l,t,r,b; }
    [StructLayout(LayoutKind.Sequential)] struct Gui {
        public int cb, flags; public IntPtr active, focus, capture, owner, move, caret; public Rect rect;
    }
    [StructLayout(LayoutKind.Sequential)] struct Monitor { public int cb; public Rect bounds, work; public int flags; }
    [DllImport("user32", CharSet=CharSet.Unicode)] static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string cls, string title);
    [DllImport("user32")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr h, out int pid);
    [DllImport("user32")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32")] static extern bool GetGUIThreadInfo(uint tid, ref Gui gui);
    [DllImport("user32")] static extern bool GetClientRect(IntPtr h, out Rect rect);
    [DllImport("user32")] static extern uint GetDpiForWindow(IntPtr h);
    [DllImport("user32")] static extern IntPtr MonitorFromWindow(IntPtr h, uint flags);
    [DllImport("user32")] static extern bool GetMonitorInfo(IntPtr h, ref Monitor m);
    [DllImport("user32")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    // width, height, DPI, keyboard ownership, work width. Never read window
    // titles, search text or keystrokes, including from other applications.
    public static int[] Read() {
        IntPtr old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            IntPtr h = IntPtr.Zero;
            int[] visible = null;
            while ((h = FindWindowEx(IntPtr.Zero, h, "Zed::Window", null)) != IntPtr.Zero) {
                if (!IsWindowVisible(h)) continue;
                int pid; uint tid = GetWindowThreadProcessId(h, out pid);
                try { using (var p = Process.GetProcessById(pid)) {
                    if (!p.ProcessName.Equals("NexUIProcess", StringComparison.OrdinalIgnoreCase)) continue;
                } } catch (ArgumentException) { continue; }
                Rect r; var g = new Gui {cb = Marshal.SizeOf(typeof(Gui))};
                var m = new Monitor {cb = Marshal.SizeOf(typeof(Monitor))};
                if (!GetClientRect(h, out r) || !GetGUIThreadInfo(tid, ref g) ||
                    !GetMonitorInfo(MonitorFromWindow(h, 2), ref m)) continue;
                int focused = GetForegroundWindow() == h && g.active == h && g.focus == h ? 1 : 0;
                // Dock and AppBar share the same GPUI class and process. A
                // visible, nonactivating strip is not the keyboard owner.
                visible = new [] {r.r-r.l, r.b-r.t, (int)GetDpiForWindow(h), focused, m.work.r-m.work.l};
                if (focused != 0) break;
            }
            return visible;
        } finally { if (old != IntPtr.Zero) SetThreadDpiAwarenessContext(old); }
    }
}
'@
}
Write-Host 'Open the compact launcher with your normal hotkey. Without clicking, wait one second, then type a known app name.'
$until = [DateTime]::UtcNow.AddSeconds($TimeoutSeconds)
do {
    $sample = [NexOwnerProbe]::Read()
    if ($sample -and $sample[3]) { break }
    Start-Sleep -Milliseconds 40
} while ([DateTime]::UtcNow -lt $until)
if (!$sample) { throw 'No visible native Nex launcher found.' }
if (!$sample[3]) { throw 'Native Nex windows are visible but none owns keyboard focus.' }
$dpi = $sample[2]
$width = [Math]::Min([int][Math]::Round(760 * $dpi / 96), $sample[4])
$height = [int][Math]::Round(60 * $dpi / 96)
if ($sample[0] -ne $width -or $sample[1] -ne $height) {
    throw "Compact client is $($sample[0])x$($sample[1])px; expected ${width}x${height}px at $dpi DPI."
}
Write-Host "PASS: compact client ${width}x${height}px and keyboard focus. Type a known app name now."
$until = [DateTime]::UtcNow.AddSeconds($TimeoutSeconds)
do {
    $sample = [NexOwnerProbe]::Read()
    if ($sample -and $sample[3] -and $sample[1] -gt $height) {
        Write-Host 'PASS: native launcher expanded while retaining keyboard focus. Confirm the expected app appears.'; return
    }
    Start-Sleep -Milliseconds 40
} while ([DateTime]::UtcNow -lt $until)
throw 'No focused expansion after typing. Confirm the query is visible and the app is indexed.'
