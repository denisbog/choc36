# Capture the firmware log across a cold boot: ask the half to reset over its
# CDC port, then read the raw defmt stream and decode it.
#
#   powershell -File tools/win_capture_reset.ps1 -Port COM11 -Elf path\to\choc36-fw [-Raw raw.bin] [-Seconds 15]
#
# One process owns the port, because the firmware takes "RESET" on that same
# interface and a second open would be refused.

param(
    [string]$Port = "COM11",
    [Parameter(Mandatory = $true)][string]$Elf,
    [string]$Raw = "$env:TEMP\choc36-boot.bin",
    [int]$Seconds = 15
)

function Open-Port($name) {
    $sp = New-Object System.IO.Ports.SerialPort $name, 115200
    $sp.ReadTimeout = 500
    $sp.DtrEnable = $true
    $sp.Open()
    return $sp
}

"asking $Port to reset"
$sp = Open-Port $Port
Start-Sleep -Milliseconds 300
$sp.Write('RESET')
Start-Sleep -Milliseconds 500
try { $sp.Close() } catch {}

Start-Sleep -Seconds 2
"re-opening $Port and capturing $Seconds s"
$sp = Open-Port $Port
$fs = [System.IO.File]::Create($Raw)
$buf = New-Object byte[] 4096
$deadline = (Get-Date).AddSeconds($Seconds)
while ((Get-Date) -lt $deadline) {
    try {
        $n = $sp.Read($buf, 0, $buf.Length)
        if ($n -gt 0) { $fs.Write($buf, 0, $n); $fs.Flush() }
    } catch {}
}
$fs.Close(); $sp.Close()
"captured $((Get-Item $Raw).Length) bytes -> $Raw"
Get-Content -Encoding Byte -ReadCount 0 -Path $Raw | & "$env:USERPROFILE.cargobindefmt-print.exe" -e $Elf stdin
