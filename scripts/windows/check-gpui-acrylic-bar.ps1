# Read-only: inspect only the GPUI bar in the specified Nex process. No capture,
# injected input, shell registration, setting changes or window titles.
[CmdletBinding()]
param([Parameter(Mandatory)][int]$NexProcessId, [ValidateRange(1,60)][int]$TimeoutSeconds = 12)
$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'A Windows desktop is required.' }
if ((Get-Process -Id $NexProcessId).ProcessName -ne 'NexUIProcess') { throw 'Specify the NexUIProcess PID.' }
if (-not ('NexAcrylicReadback' -as [type])) {
    Add-Type @'
using System;
using System.Runtime.InteropServices;

public static class NexAcrylicReadback {
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int l,t,r,b; }
    [DllImport("user32", CharSet=CharSet.Unicode)] static extern IntPtr FindWindowEx(IntPtr parent,IntPtr after,string cls,string title);
    [DllImport("user32", CharSet=CharSet.Unicode)] static extern IntPtr GetProp(IntPtr h,string key);
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr h,out int pid);
    [DllImport("user32")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32")] static extern uint GetDpiForWindow(IntPtr h);
    [DllImport("user32")] static extern bool GetClientRect(IntPtr h,out Rect r);
    [DllImport("user32")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr ctx);
    [DllImport("dwmapi")] static extern int DwmGetWindowAttribute(IntPtr h,uint key,out int value,uint size);
    public static string Read(int pid) {
        var before = SetThreadDpiAwarenessContext(new IntPtr(-4));
        if(before==IntPtr.Zero) throw new InvalidOperationException("Per-monitor DPI unavailable");
        try {
            var h=IntPtr.Zero; string found=null;
            while((h=FindWindowEx(IntPtr.Zero,h,"Zed::Window",null))!=IntPtr.Zero) {
                int owner,cloaked,material; Rect r;
                if(GetWindowThreadProcessId(h,out owner)==0 || owner!=pid || !IsWindowVisible(h)
                   || GetProp(h,"NexBarGen")==IntPtr.Zero || DwmGetWindowAttribute(h,14,out cloaked,4)<0 || cloaked!=0) continue;
                if(found!=null) throw new InvalidOperationException("More than one live native strip");
                if(DwmGetWindowAttribute(h,38,out material,4)<0 || material!=3 || !GetClientRect(h,out r)) return null;
                int dpi=(int)GetDpiForWindow(h), expected=(30*dpi+48)/96;
                if(dpi<=0 || r.b-r.t!=expected || r.r<=r.l) throw new InvalidOperationException("Unexpected acrylic client bounds/DPI");
                found=String.Format("Verified live strip: {0}x{1}px at {2} DPI, DWM transient backdrop. This does not measure visual blur.", r.r-r.l,r.b-r.t,dpi);
            }
            return found;
        } finally { SetThreadDpiAwarenessContext(before); }
    }
}
'@
}
$until = [DateTime]::UtcNow.AddSeconds($TimeoutSeconds)
do {
    $result = [NexAcrylicReadback]::Read($NexProcessId)
    if ($result) { Write-Output $result; return }
    Start-Sleep -Milliseconds 200
} while ([DateTime]::UtcNow -lt $until)
throw 'No visible GPUI bar with the expected backdrop. Check flags, saved material, and Windows transparency settings.'
