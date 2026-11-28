# Which keyboard does a keystroke come from?
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools/win_key_raw.ps1 [seconds] [log]
#
# Registers for raw keyboard input (RIDEV_INPUTSINK, so it works without focus)
# and logs every key down together with the *device interface path* it came from
# plus the VKey and the scan code:
#
#   13:59:39.633 vk=0x59 scan=0x15 device=\\?\HID#{00001812-...}&COL01#9&899EFED&0&0000#{...}
#
# That distinguishes the choc36 (HID\VID_1209... for USB or HID#{00001812-...}
# for HID-over-GATT) from the laptop's own keyboard (ACPI\...), which
# GetAsyncKeyState cannot do.  Read-only: it registers an input sink and writes a
# log file, nothing else.

param([int]$Seconds = 900, [string]$Log = "")

if (-not $Log) { $Log = Join-Path (Split-Path -Parent $PSScriptRoot) "tools\rawkeys.log" }

$source = @'
using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public static class RawWatch
{
    const int WM_INPUT = 0x00FF;
    const int WM_QUIT = 0x0012;
    const int RIDEV_INPUTSINK = 0x00000100;
    const int RID_INPUT = 0x10000003;
    const int RIDI_DEVICENAME = 0x20000007;
    const int RIM_TYPEKEYBOARD = 1;

    [StructLayout(LayoutKind.Sequential)]
    struct RAWINPUTDEVICE { public ushort UsagePage; public ushort Usage; public uint Flags; public IntPtr Target; }
    [StructLayout(LayoutKind.Sequential)]
    struct RAWINPUTHEADER { public uint Type; public uint Size; public IntPtr Device; public IntPtr WParam; }
    [StructLayout(LayoutKind.Sequential)]
    struct RAWKEYBOARD { public ushort MakeCode; public ushort Flags; public ushort Reserved; public ushort VKey; public uint Message; public uint ExtraInformation; }

    [DllImport("user32.dll", SetLastError = true)] static extern IntPtr CreateWindowExW(uint ex, string cls, string name, uint style, int x, int y, int w, int h, IntPtr parent, IntPtr menu, IntPtr inst, IntPtr param);
    [DllImport("user32.dll")] static extern IntPtr DefWindowProcW(IntPtr h, uint msg, IntPtr wp, IntPtr lp);
    [DllImport("user32.dll")] static extern bool RegisterClassW(ref WNDCLASS wc);
    [DllImport("user32.dll")] static extern bool RegisterRawInputDevices(RAWINPUTDEVICE[] d, uint n, uint size);
    [DllImport("user32.dll")] static extern uint GetRawInputData(IntPtr raw, uint cmd, IntPtr data, ref uint size, uint headerSize);
    [DllImport("user32.dll")] static extern uint GetRawInputDeviceInfoW(IntPtr dev, uint cmd, IntPtr data, ref uint size);
    [DllImport("user32.dll")] static extern bool PeekMessageW(out MSG msg, IntPtr hwnd, uint min, uint max, uint remove);
    [DllImport("user32.dll")] static extern bool TranslateMessage(ref MSG msg);
    [DllImport("user32.dll")] static extern IntPtr DispatchMessageW(ref MSG msg);
    [DllImport("user32.dll")] static extern bool WaitMessage();
    [DllImport("user32.dll")] static extern bool DestroyWindow(IntPtr h);

    [StructLayout(LayoutKind.Sequential)]
    struct MSG { public IntPtr hwnd; public uint message; public IntPtr wParam; public IntPtr lParam; public uint time; public int x; public int y; public uint lPrivate; }
    [StructLayout(LayoutKind.Sequential)]
    struct WNDCLASS { public uint style; public IntPtr lpfnWndProc; public int cbClsExtra; public int cbWndExtra; public IntPtr hInstance; public IntPtr hIcon; public IntPtr hCursor; public IntPtr hbrBackground; public string lpszMenuName; public string lpszClassName; }

    static StreamWriter log;
    static IntPtr hwnd;
    static int seconds;

    static string DeviceName(IntPtr dev)
    {
        uint size = 0;
        GetRawInputDeviceInfoW(dev, RIDI_DEVICENAME, IntPtr.Zero, ref size);
        if (size == 0) return "(unknown)";
        IntPtr buf = Marshal.AllocHGlobal((int)size * 2 + 2);
        try
        {
            if (GetRawInputDeviceInfoW(dev, RIDI_DEVICENAME, buf, ref size) > 0)
                return Marshal.PtrToStringUni(buf) ?? "(unknown)";
            return "(unknown)";
        }
        finally { Marshal.FreeHGlobal(buf); }
    }

    delegate IntPtr WndProc(IntPtr h, uint msg, IntPtr wp, IntPtr lp);

    static IntPtr Proc(IntPtr h, uint msg, IntPtr wp, IntPtr lp)
    {
        if (msg == WM_INPUT)
        {
            uint size = 0;
            GetRawInputData(lp, RID_INPUT, IntPtr.Zero, ref size, (uint)Marshal.SizeOf(typeof(RAWINPUTHEADER)));
            IntPtr buf = Marshal.AllocHGlobal((int)size + 64);
            try
            {
                if (GetRawInputData(lp, RID_INPUT, buf, ref size, (uint)Marshal.SizeOf(typeof(RAWINPUTHEADER))) == size)
                {
                    RAWINPUTHEADER hdr = Marshal.PtrToStructure<RAWINPUTHEADER>(buf);
                    if (hdr.Type == RIM_TYPEKEYBOARD)
                    {
                        // RAWKEYBOARD follows the header (already 8-byte aligned).
                        RAWKEYBOARD kb = Marshal.PtrToStructure<RAWKEYBOARD>(IntPtr.Add(buf, Marshal.SizeOf(typeof(RAWINPUTHEADER))));
                        if (kb.VKey != 0xFF) // 0xFF marks a fake key from another keyboard
                        {
                            log.WriteLine("{0:HH:mm:ss.fff} vk=0x{1:x2} scan=0x{2:x2} device={3}",
                                DateTime.Now, kb.VKey, kb.MakeCode, DeviceName(hdr.Device));
                            log.Flush();
                        }
                    }
                }
            }
            finally { Marshal.FreeHGlobal(buf); }
        }
        return DefWindowProcW(h, msg, wp, lp);
    }

    static WndProc proc = Proc;

    public static void Start(string path, int secs, out string error)
    {
        error = null;
        seconds = secs;
        log = new StreamWriter(path, false);
        log.WriteLine("# rawkeys: {0} s from {1:HH:mm:ss}", secs, DateTime.Now);
        log.Flush();

        WNDCLASS wc = new WNDCLASS();
        wc.lpfnWndProc = Marshal.GetFunctionPointerForDelegate(proc);
        wc.lpszClassName = "choc36RawWatch";
        if (!RegisterClassW(ref wc)) { error = "RegisterClass failed: " + Marshal.GetLastWin32Error(); return; }

        hwnd = CreateWindowExW(0, "choc36RawWatch", "choc36RawWatch", 0, 0, 0, 0, 0, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero);
        if (hwnd == IntPtr.Zero) { error = "CreateWindowEx failed: " + Marshal.GetLastWin32Error(); return; }

        RAWINPUTDEVICE[] devs = new RAWINPUTDEVICE[1];
        devs[0].UsagePage = 1;      // generic desktop
        devs[0].Usage = 6;          // keyboard
        devs[0].Flags = RIDEV_INPUTSINK;
        devs[0].Target = hwnd;
        if (!RegisterRawInputDevices(devs, 1, (uint)Marshal.SizeOf(typeof(RAWINPUTDEVICE))))
        {
            error = "RegisterRawInputDevices failed: " + Marshal.GetLastWin32Error();
            return;
        }

        DateTime deadline = DateTime.Now.AddSeconds(secs);
        MSG msg;
        while (DateTime.Now < deadline)
        {
            if (PeekMessageW(out msg, IntPtr.Zero, 0, 0, 1))
            {
                if (msg.message == WM_QUIT) break;
                TranslateMessage(ref msg);
                DispatchMessageW(ref msg);
            }
            else
            {
                WaitMessage();
            }
        }
        DestroyWindow(hwnd);
        log.WriteLine("# rawkeys: done");
        log.Close();
    }
}
'@

Add-Type -TypeDefinition $source -Language CSharp | Out-Null

$err = ""
[RawWatch]::Start($Log, $Seconds, [ref]$err) | Out-Null
if ($err) { "error: $err" | Add-Content -Path $Log }
