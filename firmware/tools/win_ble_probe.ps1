# Read-only probe of a BLE HID keyboard from Windows.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools/win_ble_probe.ps1 [0xFFE405088FFF]
#
# Prints, for the given bonded device:
#   * ConnectionStatus (is the link actually up, or only "Paired"?)
#   * every GATT service/characteristic/descriptor of 0x1812 with its value
#   * the CCCD (0x2902) of each input report: 0x0001 = notifications on,
#     0x0002 = indications on, 0x0000/missing = the host never subscribed,
#     i.e. the firmware's notifications are silently dropped.
#
# Needs Windows PowerShell 5.1 (WinRT interop); read-only, it writes nothing.

param([string]$Address = "0xFFE405088FFF")

Add-Type -AssemblyName System.Runtime.WindowsRuntime
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {
    $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and
    $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'
})[0]

function Await($op, $type) {
    $task = $asTaskGeneric.MakeGenericMethod($type).Invoke($null, @($op))
    $task.Wait(20000) | Out-Null
    $task.Result
}

$null = [Windows.Devices.Bluetooth.BluetoothLEDevice, Windows.Devices.Bluetooth, ContentType = WindowsRuntime]
$null = [Windows.Devices.Bluetooth.GenericAttributeProfile.GattCharacteristic, Windows.Devices.Bluetooth, ContentType = WindowsRuntime]
$null = [Windows.Devices.Bluetooth.GenericAttributeProfile.GattDeviceService, Windows.Devices.Bluetooth, ContentType = WindowsRuntime]

$addr = [Convert]::ToUInt64($Address, 16)
$dev = Await ([Windows.Devices.Bluetooth.BluetoothLEDevice]::FromBluetoothAddressAsync($addr)) ([Windows.Devices.Bluetooth.BluetoothLEDevice])
if (-not $dev) { "device $Address not found (not paired?)"; exit 1 }

"name:             $($dev.Name)"
"connectionStatus: $($dev.ConnectionStatus)   (Connected = 1)"
if ($dev.ConnectionStatus -ne "Connected") {
    "the link is NOT up: Windows has the pairing but no connection, so the"
    "firmware is not sending anything and nothing can type.  Check the half:"
    "LED dark after 30 s = advertising; asleep after 2 min = press a key."
}

$svcResult = Await ($dev.GetGattServicesAsync([Windows.Devices.Bluetooth.BluetoothCacheMode]::Uncached)) ([Windows.Devices.Bluetooth.GenericAttributeProfile.GattDeviceServicesResult])
"services:         $($svcResult.Status)"
foreach ($svc in $svcResult.Services) {
    $uuid = $svc.Uuid
    $chResult = Await ($svc.GetCharacteristicsAsync([Windows.Devices.Bluetooth.BluetoothCacheMode]::Uncached)) ([Windows.Devices.Bluetooth.GenericAttributeProfile.GattCharacteristicsResult])
    foreach ($ch in $chResult.Characteristics) {
        "{0}  char {1}  props {2}" -f $uuid, $ch.Uuid, $ch.CharacteristicProperties
        $dResult = Await ($ch.GetDescriptorsAsync([Windows.Devices.Bluetooth.BluetoothCacheMode]::Uncached)) ([Windows.Devices.Bluetooth.GenericAttributeProfile.GattDescriptorsResult])
        foreach ($d in $dResult.Descriptors) {
            $v = "?"
            try {
                $r = Await ($d.ReadValueAsync([Windows.Devices.Bluetooth.BluetoothCacheMode]::Uncached)) ([Windows.Devices.Bluetooth.GenericAttributeProfile.GattReadResult])
                $v = ($r.Value | ForEach-Object { "{0:x2}" -f $_ }) -join " "
                $v = "0x$v  ($($r.Status))"
            } catch { $v = "read failed: $_" }
            "      desc {0} = {1}" -f $d.Uuid, $v
        }
    }
}
$dev.Dispose()
