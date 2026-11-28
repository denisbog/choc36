# Wrap a raw firmware binary in a UF2 image for the nRF52 UF2 bootloader.
#
#   powershell -File tools/uf2.ps1 firmware.bin firmware.uf2 [-Base 0x27000]
#
# The PowerShell twin of `tools/uf2.py`, for hosts without python3 (the Adafruit /
# Seeed bootloader wants 512-byte blocks: 256 bytes of payload for the nRF52840
# family 0xADA52840 at 0x27000).  Same block layout, same magic numbers.

param(
    [Parameter(Mandatory = $true)][string]$InputFile,
    [Parameter(Mandatory = $true)][string]$OutputFile,
    [string]$Base = "0x27000"
)

$MAGIC_START0 = [uint32]::Parse("0A324655", [System.Globalization.NumberStyles]::HexNumber)
$MAGIC_START1 = [uint32]::Parse("9E5D5157", [System.Globalization.NumberStyles]::HexNumber)
$MAGIC_END = [uint32]::Parse("0AB16F30", [System.Globalization.NumberStyles]::HexNumber)
$FLAG_FAMILY_ID_PRESENT = [uint32]0x00002000
$FAMILY_NRF52840 = [uint32]::Parse("ADA52840", [System.Globalization.NumberStyles]::HexNumber)
$PAYLOAD = 256
$BLOCK = 512

$baseAddr = [Convert]::ToUInt32($Base, 16)
$data = [System.IO.File]::ReadAllBytes((Resolve-Path $InputFile))
if ($data.Length -eq 0) { Write-Error "$InputFile is empty"; exit 1 }

$count = [math]::Ceiling($data.Length / $PAYLOAD)
$fs = [System.IO.File]::Create($OutputFile)
$bw = New-Object System.IO.BinaryWriter($fs)

for ($i = 0; $i -lt $count; $i++) {
    $chunk = New-Object byte[] $PAYLOAD
    $n = [Math]::Min($PAYLOAD, $data.Length - $i * $PAYLOAD)
    [Array]::Copy($data, $i * $PAYLOAD, $chunk, 0, $n)

    $bw.Write($MAGIC_START0)
    $bw.Write($MAGIC_START1)
    $bw.Write($FLAG_FAMILY_ID_PRESENT)
    $bw.Write([uint32]($baseAddr + $i * $PAYLOAD))
    $bw.Write([uint32]$PAYLOAD)
    $bw.Write([uint32]$i)
    $bw.Write([uint32]$count)
    $bw.Write($FAMILY_NRF52840)
    $bw.Write($chunk)
    $bw.Write((New-Object byte[] ($BLOCK - 4 - 32 - $PAYLOAD))) # padding
    $bw.Write($MAGIC_END)
}
$bw.Close()

$size = (Get-Item $OutputFile).Length
if ($size -ne $count * $BLOCK) { Write-Error "bad UF2 size: $size"; exit 1 }
"uf2 ok: $count blocks, $($count * $PAYLOAD) bytes at $Base -> $OutputFile"
