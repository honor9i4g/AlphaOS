# M16 groundwork: stage the complete AlphaOS boot/runtime tree inside the
# protected NTFS system root (/alphaOS/Root => /msd/alphaOS/Root in AlphaOS).
# Uses ntfs-3g in WSL to write the raw NTFS partition image test_ntfs.img.
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$ntfs = "$repo\test_ntfs.img"
$kernel = "$repo\kernel-freestanding\target\x86_64-unknown-none\release\alphaos-kernel-freestanding"
$gui1 = "$repo\apps\gui1\gui1.alphx"
$acc = "$repo\apps\acc\acc.alphx"
$limine = "$repo\esp\limine.conf"

foreach ($f in @($ntfs, $kernel, $gui1, $acc, $limine)) {
    if (-not (Test-Path $f)) { throw "missing: $f" }
}

$ntfsUnix = (wsl -e wslpath -u $ntfs).Trim()
$kernelUnix = (wsl -e wslpath -u $kernel).Trim()
$gui1Unix = (wsl -e wslpath -u $gui1).Trim()
$accUnix = (wsl -e wslpath -u $acc).Trim()
$limineUnix = (wsl -e wslpath -u $limine).Trim()

$sh = @"
set -e
MNT=/tmp/aos_ntfs_stage
mkdir -p `$MNT
fusermount -u `$MNT 2>/dev/null || true
ntfs-3g '$ntfsUnix' `$MNT
mkdir -p `$MNT/alphaOS/Root/boot `$MNT/alphaOS/Root/system `$MNT/alphaOS/Root/apps `$MNT/alphaOS/Root/System32
cp '$kernelUnix' `$MNT/alphaOS/Root/boot/alphaos-kernel
cp '$gui1Unix' `$MNT/alphaOS/Root/gui1.alphx
cp '$gui1Unix' `$MNT/alphaOS/Root/system/gui1.alphx
cp '$accUnix' `$MNT/alphaOS/Root/acc.alphx
cp '$accUnix' `$MNT/alphaOS/Root/apps/acc.alphx
cp '$gui1Unix' `$MNT/alphaOS/Root/System32/gui1.alphx
cp '$accUnix' `$MNT/alphaOS/Root/System32/acc.alphx
cp '$limineUnix' `$MNT/alphaOS/Root/system/limine.conf
cat > `$MNT/alphaOS/Root/system.mf <<'EOF'
AlphaOS MSD root (M16 staging)
kernel: /msd/alphaOS/Root/boot/alphaos-kernel
bootloader: EFI/BOOT/BOOTX64.EFI
gui: /msd/alphaOS/Root/gui1.alphx (C .alphx GUI1 subsystem)
acc: /msd/alphaOS/Root/acc.alphx (C .alphx ACC terminal)
config: /msd/alphaOS/Root/system/limine.conf
EOF
fusermount -u `$MNT
echo NTFS_ROOT_STAGED
"@
$shPath = Join-Path $env:TEMP 'alphaos_stage_ntfs.sh'
Set-Content $shPath $sh -NoNewline
$shUnix = (wsl -e wslpath -u $shPath).Trim()
wsl -e sh $shUnix
if ($LASTEXITCODE -ne 0) { throw 'NTFS root staging failed' }
