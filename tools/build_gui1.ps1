# Builds the freestanding C GUI1 subsystem as an ALPHX v2 userspace app.
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$src = Join-Path $repo 'apps\gui1'
$elf = Join-Path $src 'gui1.elf'
$out = Join-Path $src 'gui1.alphx'

python "$repo\tools\gen_cmdnames.py"
Copy-Item "$repo\apps\acc\font.h" "$src\font.h" -Force
Copy-Item "$repo\apps\acc\cmdnames.h" "$src\cmdnames.h" -Force

$srcUnix = (wsl -e wslpath -u "$src").Trim()
$elfUnix = (wsl -e wslpath -u "$elf").Trim()
$sh = "set -e`ncd `"$srcUnix`"`ngcc -std=c11 -O2 -mcmodel=large -ffreestanding -fno-stack-protector -fno-builtin -fno-pie -nostdlib -static -mno-red-zone -mgeneral-regs-only -Wall -Wextra -Wl,-T,linker.ld -Wl,-z,max-page-size=4096 -o `"$elfUnix`" gui1.c`n"
$shPath = Join-Path $env:TEMP 'alphaos_build_gui1.sh'
Set-Content $shPath $sh -NoNewline
$shUnix = (wsl -e wslpath -u $shPath).Trim()
wsl -e sh $shUnix
if ($LASTEXITCODE -ne 0) { throw 'C GUI1 build failed' }

$payload = [IO.File]::ReadAllBytes($elf)
if ($payload.Length -lt 64) { throw 'ELF payload too small' }
$stream = [IO.File]::Create($out)
try {
    $header = New-Object byte[] 64
    [Array]::Copy([Text.Encoding]::ASCII.GetBytes('ALPHX'), 0, $header, 0, 5)
    $header[6] = 2
    [Array]::Copy([BitConverter]::GetBytes([uint32]2), 0, $header, 8, 4)
    [Array]::Copy([BitConverter]::GetBytes([uint64]0x0000400000000000), 0, $header, 16, 8)
    [Array]::Copy([BitConverter]::GetBytes([uint64]$payload.Length), 0, $header, 32, 8)
    $stream.Write($header, 0, 64)
    $stream.Write($payload, 0, $payload.Length)
} finally { $stream.Dispose() }

if (Test-Path "$repo\kernel-freestanding\src\alphx.rs") {
    (Get-Item "$repo\kernel-freestanding\src\alphx.rs").LastWriteTime = Get-Date
}
Write-Host "build_gui1: $out ($($payload.Length) bytes ELF payload)"
