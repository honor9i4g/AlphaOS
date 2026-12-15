# Repeatable M11 verification: builds the kernel, stages a disposable ESP image,
# boots QEMU with 4 vCPUs, and checks the FPU/SIMD and SMP self-test lines.
# Requires WSL with mtools + sgdisk (for ESP image staging). Usage: m11_verify.ps1 [runs]
param([int]$runs = 3)
$ErrorActionPreference = 'Stop'
$qemu = 'C:\Program Files\qemu\qemu-system-x86_64.exe'
$repo = Split-Path -Parent $PSScriptRoot
$kernel = "$repo\kernel-freestanding\target\x86_64-unknown-none\release\alphaos-kernel-freestanding"
$tmp = Join-Path $env:TEMP 'alphaos-m11-verify'
$unix = (wsl -e wslpath -u $tmp).Trim()

Push-Location "$repo\kernel-freestanding"
cargo build --release --target x86_64-unknown-none
if ($LASTEXITCODE -ne 0) { throw 'kernel build failed' }
Pop-Location

New-Item -ItemType Directory -Force "$tmp\esp\boot","$tmp\esp\EFI\BOOT" | Out-Null
Copy-Item "$repo\esp\EFI\BOOT\LIMINE.EFI" "$tmp\esp\EFI\BOOT\LIMINE.EFI" -Force
Copy-Item "$repo\esp\limine.conf" "$tmp\esp\limine.conf" -Force
Copy-Item $kernel "$tmp\esp\boot\alphaos-kernel" -Force

$mk = @"
set -e
T=$unix
rm -f `$T/esp.img
truncate -s 128M `$T/esp.img
sgdisk -n 1:1M:-1M -t 1:EF00 -c 1:ESP `$T/esp.img >/dev/null
D=`$T/esp.img@@1048576
mformat -i `"`$D`" -F -v ESP ::
mmd -i `"`$D`" ::/EFI ::/EFI/BOOT ::/boot
mcopy -i `"`$D`" -s `"`$T/esp/`"* ::/
"@
Set-Content "$tmp\make_esp.sh" $mk
wsl -e sh "$unix/make_esp.sh"

$pass = 0
for ($run = 1; $run -le $runs; $run++) {
    $ser = "$tmp\serial-$run.log"; $dbg = "$tmp\debug-$run.log"
    Remove-Item $ser,$dbg -Force -ErrorAction SilentlyContinue
    Copy-Item "$repo\ovmf-vars.fd" "$tmp\ovmf-$run.fd" -Force
    $argline = "-machine pc -smp 4 -m 512 -display none -no-reboot " +
        "-drive if=pflash,format=raw,readonly=on,file=`"C:\Program Files\qemu\share\edk2-x86_64-code.fd`" " +
        "-drive if=pflash,format=raw,file=`"$tmp\ovmf-$run.fd`" " +
        "-drive file=`"$tmp\esp.img`",format=raw,if=ide,index=0,media=disk " +
        "-debugcon file:`"$dbg`" -serial file:`"$ser`""
    $p = Start-Process -FilePath $qemu -ArgumentList $argline -NoNewWindow -PassThru
    if (-not $p.WaitForExit(75000)) { $p.Kill(); $p.WaitForExit() | Out-Null }
    $text = if (Test-Path $ser) { Get-Content $ser -Raw } else { '' }
    $smp = $text -match 'M11 SMP: PASS'
    $fpu = $text -match 'M11 FPU/SIMD state: PASS'
    Write-Host "run ${run}: SMP=$smp userFPU=$fpu"
    if ($smp -and $fpu) { $pass++ }
}
Write-Host "M11: $pass/$runs runs passed"
if ($pass -ne $runs) { exit 1 }
