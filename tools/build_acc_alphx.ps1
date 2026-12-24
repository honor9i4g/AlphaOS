# Builds the freestanding C ACC terminal as an ALPHX v2 userspace app.
# ALPHX v2 = 64-byte header ("ALPHX", version=2, payload_len) + ELF64 payload.
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$src = Join-Path $repo 'apps\acc'
$elf = Join-Path $src 'acc.elf'
$out = Join-Path $src 'acc.alphx'

# Regenerate font.h and cmdnames.h BEFORE compiling acc.c.
python "$repo\tools\gen_cmdnames.py"

# Regenerate font.h from the Rust font table BEFORE compiling acc.c.
python -c "
import re
src = r'$repo\kernel-freestanding\src\font.rs'
dst = r'$src\font.h'
s = open(src, encoding='utf-8').read()
b = [int(x, 16) for x in re.findall(r'0x[0-9A-Fa-f]{2}', s[s.index('['):s.rindex(']')])]
lines = ['/* Generated from kernel-freestanding/src/font.rs. */', '#ifndef ACC_FONT_H', '#define ACC_FONT_H', 'static const unsigned char ACC_FONT8X8[760] = {']
for i in range(0, len(b), 8):
    lines.append('    ' + ', '.join('0x%02x' % x for x in b[i:i+8]) + ',')
lines += ['};', '#endif']
open(dst, 'w', encoding='utf-8').write(chr(10).join(lines) + chr(10))
"

$srcUnix = (wsl -e wslpath -u "$src").Trim()
$elfUnix = (wsl -e wslpath -u "$elf").Trim()
$sh = "set -e`ncd `"$srcUnix`"`ngcc -std=c11 -O2 -mcmodel=large -ffreestanding -fno-stack-protector -fno-builtin -fno-pie -nostdlib -static -mno-red-zone -mgeneral-regs-only -Wall -Wextra -Wl,-T,linker.ld -Wl,-z,max-page-size=4096 -o `"$elfUnix`" acc.c`n"
$shPath = Join-Path $env:TEMP 'alphaos_build_acc.sh'
Set-Content $shPath $sh -NoNewline
$shUnix = (wsl -e wslpath -u $shPath).Trim()
wsl -e sh $shUnix
if ($LASTEXITCODE -ne 0) { throw 'C ACC app build failed' }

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

# Touch alphx.rs so Cargo recompiles include_bytes! on the next kernel build.
if (Test-Path "$repo\kernel-freestanding\src\alphx.rs") {
    (Get-Item "$repo\kernel-freestanding\src\alphx.rs").LastWriteTime = Get-Date
}
Write-Host "build_acc_alphx: $out ($($payload.Length) bytes ELF payload)"
