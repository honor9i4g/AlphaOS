# Builds alphaos-ntfs.img: a 192 MB MBR disk with a 32 MB active FAT ESP
# (bootloader, kernel, Limine, ACC) and a 108 MB NTFS root partition.
# The spare tail after the NTFS volume is reserved for the WAL.
# M16: stages the full OS tree into the protected NTFS system root first.
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$kernel = "$repo\kernel-freestanding\target\x86_64-unknown-none\release\alphaos-kernel-freestanding"

& "$PSScriptRoot\stage_ntfs_root.ps1"

$workUnix = '/tmp/aos_vhd_build'
$sh = @"
set -e
W=$workUnix
rm -rf `$W
mkdir -p `$W/esp/boot `$W/esp/EFI/BOOT
cp '/mnt/c/Users/ITO-ICI-2/Downloads/AlphaOS/esp/BOOTX64.EFI' `$W/esp/BOOTX64.EFI
cp '/mnt/c/Users/ITO-ICI-2/Downloads/AlphaOS/esp/EFI/BOOT/BOOTX64.EFI' `$W/esp/EFI/BOOT/BOOTX64.EFI
cp '/mnt/c/Users/ITO-ICI-2/Downloads/AlphaOS/esp/EFI/BOOT/LIMINE.EFI' `$W/esp/EFI/BOOT/LIMINE.EFI
cp '/mnt/c/Users/ITO-ICI-2/Downloads/AlphaOS/esp/limine.conf' `$W/esp/limine.conf
cp '/mnt/c/Users/ITO-ICI-2/Downloads/AlphaOS/kernel-freestanding/target/x86_64-unknown-none/release/alphaos-kernel-freestanding' `$W/esp/boot/alphaos-kernel
cp '/mnt/c/Users/ITO-ICI-2/Downloads/AlphaOS/test_ntfs.img' `$W/ntfs.part
truncate -s 192M `$W/disk.raw
printf 'label: dos\n2048,65536,0x0c,*\n67584,221184,0x07\n' | sfdisk `$W/disk.raw >/dev/null 2>&1
mformat -i `"`$W/disk.raw@@1048576`" -F -v ESP ::
mmd -i `"`$W/disk.raw@@1048576`" ::/EFI ::/EFI/BOOT ::/boot
mcopy -i `"`$W/disk.raw@@1048576`" -s `"`$W/esp/`"* ::/
dd if=`"`$W/ntfs.part`" of=`"`$W/disk.raw`" bs=512 seek=67584 conv=notrunc status=none
echo IMAGE_READY
"@
$shPath = Join-Path $env:TEMP 'alphaos_make_vhd.sh'
Set-Content $shPath $sh -NoNewline
$shUnix = (wsl -e wslpath -u $shPath).Trim()
wsl -e sh $shUnix
if ($LASTEXITCODE -ne 0) { throw 'VHD build failed' }
$diskWin = (wsl -e wslpath -w "$workUnix/disk.raw").Trim()
Copy-Item $diskWin "$repo\alphaos-ntfs.img" -Force
