# Watch for HID keyboard input arriving in the Windows session, for N seconds.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools/win_key_watch.ps1 [seconds]
#
# Polls GetAsyncKeyState (session-wide, driver-level: it is true for any keyboard
# Windows has, USB or HID-over-GATT) and logs every key down/up transition with a
# timestamp to keywatch.log next to this script.
#
# This answers one question only: does Windows' input stack see the keystrokes?
#   * transitions logged  -> the reports arrive and the OS turns them into keys;
#                            nothing typing means input routing, not the firmware
#   * nothing logged      -> Windows never receives a HID report: the firmware is
#                            not notifying (CCCD/muting) or the ATT link drops it

param([int]$Seconds = 300)

$out = Join-Path $PSScriptRoot "keywatch.log"
$ep = @'
using System;
using System.Runtime.InteropServices;
public static class Kbd {
    [DllImport("user32.dll")] public static extern short GetAsyncKeyState(int vKey);
    public static bool Down(int vk) { return (GetAsyncKeyState(vk) & 0x8000) != 0; }
}
'@
Add-Type -TypeDefinition $ep

$names = @{}
foreach ($c in [char]'A'..[char]'Z') { $names[[int]$c] = "$c" }
0..9 | ForEach-Object { $names[0x30 + $_] = "$_" }
$names[0x20] = "Space"
$names[0x0D] = "Enter"
$names[0x09] = "Tab"
$names[0x08] = "Backspace"
$names[0xA0] = "LShift"
$names[0x11] = "Ctrl"
$names[0x10] = "Shift"
$names[0x14] = "CapsLock"
$names[0x25] = "Left"

"# keywatch: $Seconds s from $(Get-Date -Format 'HH:mm:ss') -- type on the keyboard now" |
    Set-Content -Path $out
$state = @{}
$deadline = (Get-Date).AddSeconds($Seconds)
while ((Get-Date) -lt $deadline) {
    foreach ($vk in $names.Keys) {
        $d = [Kbd]::Down($vk)
        if ($d -ne $state[$vk]) {
            $state[$vk] = $d
            if ($d) {
                "$(Get-Date -Format 'HH:mm:ss.fff') down $($names[$vk])" | Add-Content -Path $out
            }
        }
    }
    Start-Sleep -Milliseconds 40
}
"# keywatch: done" | Add-Content -Path $out
