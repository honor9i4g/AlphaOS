# Boots QEMU with a virtual e1000 Ethernet card and checks the link comes up.
$ErrorActionPreference = 'Continue'
$qemu = 'C:\Program Files\qemu\qemu-system-x86_64.exe'
$repo = Split-Path -Parent $PSScriptRoot
$kernel = "$repo\kernel-freestanding\target\x86_64-unknown-none\release\alphaos-kernel-freestanding"
$tmp = Join-Path $repo '_net_tmp'
$unix = (wsl -e wslpath -u $tmp).Trim()
New-Item -ItemType Directory -Force "$tmp\esp\boot","$tmp\esp\EFI\BOOT" | Out-Null
Copy-Item "$repo\esp\BOOTX64.EFI" "$tmp\esp\BOOTX64.EFI" -Force
Copy-Item "$repo\esp\EFI\BOOT\BOOTX64.EFI" "$tmp\esp\EFI\BOOT\BOOTX64.EFI" -Force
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
mdel -i `"`$D`" ::/NvVars >/dev/null 2>&1 || true
"@
Set-Content "$tmp\make_esp.sh" $mk
$mkUnix = (wsl -e wslpath -u "$tmp\make_esp.sh").Trim()
wsl -e sh $mkUnix > $null 2>&1

$dbg = "$tmp\debug.log"
Remove-Item $dbg -Force -ErrorAction SilentlyContinue
Copy-Item "$repo\ovmf-vars.fd" "$tmp\ovmf.fd" -Force
$argline = "-machine pc -m 512 -display none -no-reboot " +
    "-drive if=pflash,format=raw,readonly=on,file=`"C:\Program Files\qemu\share\edk2-x86_64-code.fd`" " +
    "-drive if=pflash,format=raw,file=`"$tmp\ovmf.fd`" " +
    "-drive file=`"$tmp\esp.img`",format=raw,if=ide,index=0,media=disk " +
    "-device e1000,netdev=net0 -netdev user,id=net0 " +
    "-debugcon file:`"$dbg`" -serial none"
$p = Start-Process -FilePath $qemu -ArgumentList $argline -NoNewWindow -PassThru
if (-not $p.WaitForExit(80000)) { $p.Kill(); $p.WaitForExit() | Out-Null }
$text = if (Test-Path $dbg) { Get-Content $dbg -Raw } else { '' }
$found = $text -match 'M12 NET: e1000 found'
$link = $text -match 'M12 NET: link=2'
Write-Host "e1000 detected: $($found -as [string])"
Write-Host "link up: $($link -as [string])"
if (-not ($found -and $link)) { exit 1 }
