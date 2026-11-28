# Flash one half over USB, on Windows, with no button press.
#
#   powershell -File tools/flash.ps1 -Half right                  # dist/choc36-right-<mode>.uf2
#   powershell -File tools/flash.ps1 -Half left -Image dist/foo.uf2
#
# The PowerShell twin of `tools/flash.sh`, for hosts without the Linux tooling:
#
#   1. find the half's CDC port by the *serial* the firmware reports
#      (`choc36-left-…` / `choc36-right-…`), so having both halves plugged in
#      cannot flash the wrong one
#   2. `DFU` over that port: the firmware writes GPREGRET and resets
#   3. wait for the bootloader volume (`XIAO-SENSE`), copy the image, wait for it
#      to vanish (the bootloader re-enumerates as soon as the last block lands)
#   4. wait for the application to come back on USB
#
# Build the image first (`./build.sh` on Linux, or cargo + tools/uf2.ps1 here).

param(
    [Parameter(Mandatory = $true)][ValidateSet('left', 'right')][string]$Half,
    [string]$Image = "",
    [string]$Port = ""
)

$ErrorActionPreference = 'Stop'

function Say($msg) { Write-Host "==> $msg" }

if (-not $Image) { $Image = Join-Path $PSScriptRoot "..\dist\choc36-$Half-ble.uf2" }
if (-not (Test-Path $Image)) { throw "no such image: $Image (build it first)" }
$Image = (Resolve-Path $Image).Path
Say "image: $Image ($([math]::Round((Get-Item $Image).Length / 1kb)) kB)"

# ---- 1. the half's CDC port, matched by the serial the firmware reports
function Find-HalfPort($half) {
    foreach ($dev in (Get-PnpDevice -Class Ports -PresentOnly -ErrorAction SilentlyContinue)) {
        if ($dev.InstanceId -notlike '*VID_1209*') { continue }
        $parent = (Get-PnpDeviceProperty -InstanceId $dev.InstanceId -KeyName 'DEVPKEY_Device_Parent' -ErrorAction SilentlyContinue).Data
        if ($parent -and $parent -like "*CHOC36-$($half.ToUpper())-*") {
            if ($dev.FriendlyName -match '\((COM\d+)\)') { return $Matches[1] }
        }
    }
    return $null
}

if (-not $Port) {
    $Port = Find-HalfPort $Half
    if (-not $Port) { throw "no choc36-$Half serial port found (half unplugged, or firmware without the USB reset)" }
}
Say "port: $Port"

# ---- 2. ask for the bootloader
$sp = New-Object System.IO.Ports.SerialPort $Port, 115200
$sp.DtrEnable = $true
$sp.Open()
Start-Sleep -Milliseconds 300
$sp.Write('DFU')
Start-Sleep -Milliseconds 500
try { $sp.Close() } catch {}

# ---- 3. copy onto the XIAO-SENSE volume
$vol = $null
for ($i = 0; $i -lt 40 -and -not $vol; $i++) {
    Start-Sleep -Milliseconds 500
    $vol = Get-Volume | Where-Object { $_.FileSystemLabel -in @('XIAO-SENSE', 'NRF52BOOT') } | Select-Object -First 1
}
if (-not $vol) { throw "no bootloader volume appeared (double-tap the reset button and re-run with -Image)" }
Say "bootloader: $($vol.FileSystemLabel) $($vol.DriveLetter):"

$dest = "$($vol.DriveLetter):\$(Split-Path $Image -Leaf)"
Copy-Item $Image $dest -Force
Say "copied $(Split-Path $Image -Leaf)"

for ($i = 0; $i -lt 240; $i++) {
    Start-Sleep -Milliseconds 500
    if (-not (Get-Volume -DriveLetter $vol.DriveLetter -ErrorAction SilentlyContinue)) { break }
}
Say "bootloader took the image, waiting for the application"

# ---- 4. is the half back?
for ($i = 0; $i -lt 60; $i++) {
    Start-Sleep -Seconds 1
    $back = Find-HalfPort $Half
    if ($back) {
        Say "up again on $back"
        exit 0
    }
}
throw "the image was written but choc36-$Half did not come back (it may be in DFU: flash again)"
