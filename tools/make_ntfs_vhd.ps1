# Builds alphaos-ntfs.vhd: GPT disk with a FAT ESP (bootloader + kernel + ACC)
# and an NTFS data partition as the AlphaOS root filesystem.
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$work = Join-Path $repo '_vhd_tmp'
$kernel = "$repo\kernel-freestanding\target\x86_64-unknown-none\release\alphaos-kernel-freestanding"
$unix = (wsl -e wslpath -u $work).Trim()
New-Item -ItemType Directory -Force "$work\esp\boot","$work\esp\EFI\BOOT" | Out-Null
Copy-Item "$repo\esp\BOOTX64.EFI" "$work\esp\BOOTX64.EFI" -Force
Copy-Item "$repo\esp\EFI\BOOT\BOOTX64.EFI" "$work\esp\EFI\BOOT\BOOTX64.EFI" -Force
Copy-Item "$repo\esp\EFI\BOOT\LIMINE.EFI" "$work\esp\EFI\BOOT\LIMINE.EFI" -Force
Copy-Item "$repo\esp\limine.conf" "$work\esp\limine.conf" -Force
Copy-Item $kernel "$work\esp\boot\alphaos-kernel" -Force

$mk = @"
set -e
W=$unix
rm -f `$W/disk.raw
truncate -s 512M `$W/disk.raw
sgdisk -o -n 1:2048:206847 -t 1:EF00 -c 1:ESP `$W/disk.raw >/dev/null
sgdisk -n 2:206848:0 -t 2:EBD0A0A2-B9E5-4433-87C0-68B6B72699C7 -c 2:ALPHAOS `$W/disk.raw >/dev/null
mformat -i `"`$W/disk.raw@@1048576`" -F -v ESP ::
mmd -i `"`$W/disk.raw@@1048576`" ::/EFI ::/EFI/BOOT ::/boot
mcopy -i `"`$W/disk.raw@@1048576`" -s `"`$W/esp/`"* ::/
dd if=/mnt/c/Users/ITO-ICI-2/Downloads/AlphaOS/test_ntfs.img of=`$W/disk.raw bs=512 seek=206848 conv=notrunc status=none
echo VHD_READY
"@
Set-Content "$work\make.sh" $mk
$mkUnix = (wsl -e wslpath -u "$work\make.sh").Trim()
wsl -e sh $mkUnix

& 'C:\Program Files\qemu\qemu-img.exe' convert -f raw -O vpc "$work\disk.raw" "$repo\alphaos-ntfs.vhd"
Write-Host "created $repo\alphaos-ntfs.vhd"
