# Converts a compiled executable into a .alphx userspace app.
# Flat binaries are wrapped directly. ELF64 / PE files are flattened with
# objcopy in WSL first. Note: Windows PE APIs are not available in the kernel,
# so a PE binary will only run if it is freestanding and uses no Win32 calls.
param(
    [Parameter(Mandatory = $true)][string]$Source,
    [Parameter(Mandatory = $true)][string]$Output,
    [string]$Entry = '0x400000'
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$tmp = Join-Path $env:TEMP 'alphaos-exe2alphx'
New-Item -ItemType Directory -Force $tmp | Out-Null
$bin = Join-Path $tmp 'flat.bin'
$inUnix = (wsl -e wslpath -u $Source).Trim()
$binUnix = (wsl -e wslpath -u $bin).Trim()

$sig = [IO.File]::ReadAllBytes($Source)[0..1]
if ($sig -eq @(0x7F, 0x45)) {
    wsl -e sh -c "objcopy -O binary $inUnix $binUnix"
    if ($LASTEXITCODE -ne 0) { throw 'ELF flatten failed (install binutils in WSL)' }
} elseif ($sig -eq @(0x4D, 0x5A)) {
    wsl -e sh -c "objcopy -I pei-x86-64 -O binary $inUnix $binUnix"
    if ($LASTEXITCODE -ne 0) { throw 'PE flatten failed; use a flat binary or axb instead' }
} else {
    Copy-Item $Source $bin -Force
}

$size = (Get-Item $bin).Length
$base = [Convert]::ToUInt64($Entry, 16)
$stream = [IO.File]::Create($Output)
try {
    $header = New-Object byte[] 64
    [Array]::Copy([Text.Encoding]::ASCII.GetBytes('ALPHX'), 0, $header, 0, 5)
    $header[5] = 0; $header[6] = 0; $header[7] = 0
    $header[8] = 1; $header[9] = 0; $header[10] = 0; $header[11] = 0
    [Array]::Copy([BitConverter]::GetBytes($base), 0, $header, 16, 8)
    [Array]::Copy([BitConverter]::GetBytes($base), 0, $header, 24, 8)
    [Array]::Copy([BitConverter]::GetBytes([uint64]$size), 0, $header, 32, 8)
    $stream.Write($header, 0, 64)
    $data = [IO.File]::ReadAllBytes($bin)
    $stream.Write($data, 0, $data.Length)
} finally { $stream.Dispose() }
Write-Host "exe2alphx: $Output ($size bytes, entry=0x$($base.ToString('X')))"
