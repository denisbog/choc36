param([string]$Path = "C:\Users\denis\AppData\Local\Temp\raw.bin", [int]$Seconds = 60)
$sp = New-Object System.IO.Ports.SerialPort 'COM11',115200
$sp.ReadTimeout = 500
$sp.DtrEnable = $true
$sp.Open()
$fs = [System.IO.File]::Create($Path)
$buf = New-Object byte[] 4096
$deadline = (Get-Date).AddSeconds($Seconds)
while ((Get-Date) -lt $deadline) {
    try { $n = $sp.Read($buf, 0, $buf.Length); if ($n -gt 0) { $fs.Write($buf, 0, $n); $fs.Flush() } } catch {}
}
$fs.Close(); $sp.Close()
"captured $((Get-Item $Path).Length) bytes"
