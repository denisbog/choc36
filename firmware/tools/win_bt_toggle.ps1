# Turn the Bluetooth radio off and on again (no admin: this is the same switch as
# the Settings toggle), to force a BLE reconnect so the firmware logs the whole
# connect sequence -- including whether the host writes the HID CCCD.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools/win_bt_toggle.ps1 [off-seconds]

param([int]$OffSeconds = 6)

Add-Type -AssemblyName System.Runtime.WindowsRuntime
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {
    $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and
    $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'
})[0]

function Await($op, $type) {
    $task = $asTaskGeneric.MakeGenericMethod($type).Invoke($null, @($op))
    $task.Wait(30000) | Out-Null
    $task.Result
}

$null = [Windows.Devices.Radios.Radio, Windows.Devices.Radios, ContentType = WindowsRuntime]
$null = [Windows.Devices.Radios.RadioState, Windows.Devices.Radios, ContentType = WindowsRuntime]

$radios = Await ([Windows.Devices.Radios.Radio]::GetRadiosAsync()) ([System.Collections.Generic.IReadOnlyList[Windows.Devices.Radios.Radio]])
$bt = $radios | Where-Object { $_.Kind -eq [Windows.Devices.Radios.RadioKind]::Bluetooth }
if (-not $bt) { "no Bluetooth radio found"; exit 1 }
"radio: $($bt.Name)  state=$($bt.State)"

$off = Await ($bt.SetStateAsync([Windows.Devices.Radios.RadioState]::Off)) ([Windows.Devices.Radios.RadioAccessStatus])
"off:   $off"
Start-Sleep -Seconds $OffSeconds
$on = Await ($bt.SetStateAsync([Windows.Devices.Radios.RadioState]::On)) ([Windows.Devices.Radios.RadioAccessStatus])
"on:    $on"
