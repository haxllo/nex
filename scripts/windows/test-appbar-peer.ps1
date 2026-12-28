# Temporary primary-monitor top AppBar for the two-bar test. No elevation, registry
# edits, taskbar changes or access to other windows. Run in a separate PowerShell.
$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'This fixture needs a Windows desktop with Explorer.' }
if (-not ('NexAppBarPeer' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;

public static class NexAppBarPeer {
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int L,T,R,B; }
    [StructLayout(LayoutKind.Sequential)] struct Bar {
        public int size; public IntPtr h; public uint callback,edge; public Rect rect; public IntPtr param;
    }
    [StructLayout(LayoutKind.Sequential)] struct Msg {
        public IntPtr h; public uint id; public UIntPtr w; public IntPtr l; public uint time; public int x,y; public uint extra;
    }
    delegate IntPtr Proc(IntPtr h, uint msg, UIntPtr w, IntPtr l);
    [StructLayout(LayoutKind.Sequential,CharSet=CharSet.Unicode)] struct Class {
        public uint style; public Proc proc; public int clsExtra,wndExtra;
        public IntPtr instance,icon,cursor,brush; public string menu,name;
    }
    [DllImport("shell32")] static extern UIntPtr SHAppBarMessage(uint message, ref Bar data);
    [DllImport("kernel32",CharSet=CharSet.Unicode)] static extern IntPtr GetModuleHandle(string name);
    [DllImport("user32",CharSet=CharSet.Unicode,SetLastError=true)] static extern ushort RegisterClass(ref Class c);
    [DllImport("user32",CharSet=CharSet.Unicode)] static extern bool UnregisterClass(string name, IntPtr instance);
    [DllImport("user32",CharSet=CharSet.Unicode,SetLastError=true)] static extern IntPtr CreateWindowEx(
        uint ex,string cls,string title,uint style,int x,int y,int w,int h,IntPtr parent,IntPtr menu,IntPtr instance,IntPtr param);
    [DllImport("user32",CharSet=CharSet.Unicode)] static extern IntPtr DefWindowProc(IntPtr h,uint msg,UIntPtr w,IntPtr l);
    [DllImport("user32",CharSet=CharSet.Unicode)] static extern bool PostMessage(IntPtr h,uint m,UIntPtr w,IntPtr l);
    [DllImport("user32",CharSet=CharSet.Unicode,SetLastError=true)] static extern int GetMessage(out Msg msg,IntPtr filter,uint lo,uint hi);
    [DllImport("user32",CharSet=CharSet.Unicode)] static extern IntPtr DispatchMessage(ref Msg msg);
    [DllImport("user32")] static extern bool DestroyWindow(IntPtr h);
    [DllImport("user32")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr ctx);
    [DllImport("user32")] static extern uint GetDpiForWindow(IntPtr h);
    [DllImport("user32")] static extern int GetSystemMetrics(int metric);
    [DllImport("user32",SetLastError=true)] static extern bool SetWindowPos(IntPtr h,IntPtr after,int x,int y,int w,int height,uint flags);
    [DllImport("user32",SetLastError=true)] static extern UIntPtr SetTimer(IntPtr h,UIntPtr id,uint ms,IntPtr proc);

    const uint callback=0x8001, reflow=0x8002, stop=0x8003;
    static readonly Proc handler=WindowProc;
    static bool pending; static int dip;
    static IntPtr WindowProc(IntPtr h,uint m,UIntPtr w,IntPtr l) {
        if (m==0x202 || (m==callback && w.ToUInt64()==1)) { // left up or ABN_POSCHANGED
            if (m==0x202) dip=dip==24 ? 48 : 24;
            if (!pending) pending=PostMessage(h,reflow,UIntPtr.Zero,IntPtr.Zero);
            return IntPtr.Zero;
        }
        if (m==0x205 || m==0x10 || m==0x113) { // right up, WM_CLOSE or expiry
            PostMessage(h,stop,UIntPtr.Zero,IntPtr.Zero); return IntPtr.Zero;
        }
        return DefWindowProc(h,m,w,l);
    }
    public static void Run() {
        // Pump only a dedicated fixture thread; never consume the caller's UI messages.
        Exception failure=null;
        var t=new System.Threading.Thread(delegate() { try { RunWindow(); } catch(Exception e) { failure=e; } });
        t.Start(); t.Join(); if(failure!=null) throw failure;
    }
    static void RunWindow() {
        var before=SetThreadDpiAwarenessContext(new IntPtr(-4));
        if(before==IntPtr.Zero) throw new InvalidOperationException("Per-monitor DPI awareness unavailable.");
        var cls=new Class { name="NexAppBarTest"+Guid.NewGuid().ToString("N"), instance=GetModuleHandle(null),
                            brush=new IntPtr(14), proc=handler }; // COLOR_HIGHLIGHT + 1
        var b=new Bar {size=Marshal.SizeOf(typeof(Bar)), edge=1, callback=callback};
        bool registered=false, classReady=false; Rect? previous=null;
        try {
            classReady=RegisterClass(ref cls)!=0; if(!classReady) throw new Win32Exception();
            b.h=CreateWindowEx(0x08000088,cls.name,"Temporary AppBar",0x80000000,0,0,1,1,
                IntPtr.Zero,IntPtr.Zero,cls.instance,IntPtr.Zero);
            if(b.h==IntPtr.Zero) throw new Win32Exception();
            registered=SHAppBarMessage(0,ref b)!=UIntPtr.Zero;
            if(!registered) throw new InvalidOperationException("Explorer refused the temporary AppBar.");
            if(SetTimer(b.h,new UIntPtr(1),300000,IntPtr.Zero)==UIntPtr.Zero) throw new Win32Exception();
            pending=true; dip=24;
            for (;;) {
                if(pending) {
                    pending=false;
                    int height=(int)((dip*GetDpiForWindow(b.h)+48)/96);
                    b.rect=new Rect {R=GetSystemMetrics(0),B=height}; // primary monitor at (0,0)
                    SHAppBarMessage(2,ref b); b.rect.B=b.rect.T+height;
                    if(!previous.HasValue || !previous.Value.Equals(b.rect)) {
                        previous=b.rect; SHAppBarMessage(3,ref b); var r=b.rect;
                        if(!SetWindowPos(b.h,new IntPtr(-1),r.L,r.T,r.R-r.L,r.B-r.T,0x50)) throw new Win32Exception();
                    }
                }
                Msg m; int read=GetMessage(out m,IntPtr.Zero,0,0);
                if(read<0) throw new Win32Exception();
                if(read==0 || (m.h==b.h && m.id==stop)) break;
                if(m.id!=reflow) DispatchMessage(ref m);
            }
        } finally {
            if(registered) SHAppBarMessage(1,ref b);
            if(b.h!=IntPtr.Zero) DestroyWindow(b.h);
            if(classReady) UnregisterClass(cls.name,cls.instance);
            SetThreadDpiAwarenessContext(before);
        }
    }
}
'@
}
Write-Host 'Temporary highlight-colored top strip: left-click to toggle 24/48 DIP; right-click to release. Exits automatically after five minutes.'
[NexAppBarPeer]::Run()
