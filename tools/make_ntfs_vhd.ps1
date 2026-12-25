# Builds alphaos-ntfs.img: a 192 MB MBR disk with a 32 MB active FAT ESP
# (bootloader, kernel, Limine, ACC) and a 108 MB NTFS root partition.
# The spare tail after the NTFS volume is reserved for the WAL.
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
truncate -s 192M `$W/disk.raw
printf 'label: dos\n2048,65536,0x0c,*\n67584,221184,0x07\n' | sfdisk `$W/disk.raw >/dev/null 2>&1
mformat -i `"`$W/disk.raw@@1048576`" -F -v ESP ::
mmd -i `"`$W/disk.raw@@1048576`" ::/EFI ::/EFI/BOOT ::/boot
mcopy -i `"`$W/disk.raw@@1048576`" -s `"`$W/esp/`"* ::/
dd if=/mnt/c/Users/ITO-ICI-2/Downloads/AlphaOS/test_ntfs.img of=`$W/disk.raw bs=512 seek=67584 conv=notrunc status=none
echo IMAGE_READY
"@
Set-Content "$work\make.sh" $mk
# M16: stage the complete OS tree into the protected NTFS system root first.
& "$PSScriptRoot\stage_ntfs_root.ps1"

$mkUnix = (wsl -e wslpath -u "$work\make.sh").Trim()
wsl -e sh $mkUnix
Copy-Item "$work\disk.raw" "$repo\alphaos-ntfs.img" -Force
Write-Host "created $repo\alphaos-ntfs.img"
