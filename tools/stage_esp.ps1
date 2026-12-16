# Stages a bootable ESP image at esp.img in the AlphaOS folder.
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$kernel = "$repo\kernel-freestanding\target\x86_64-unknown-none\release\alphaos-kernel-freestanding"
$stage = Join-Path $repo '_stage_esp'
$unixStage = (wsl -e wslpath -u $stage).Trim()
$unixImg = (wsl -e wslpath -u (Join-Path $repo 'esp.img')).Trim()

Remove-Item $stage -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force "$stage\boot","$stage\EFI\BOOT" | Out-Null
Copy-Item "$repo\esp\*" $stage -Recurse -Force
Remove-Item "$stage\NvVars" -Force -ErrorAction SilentlyContinue
Copy-Item $kernel "$stage\boot\alphaos-kernel" -Force

$mk = @"
set -e
S=$unixStage
I=$unixImg
rm -f `$I
truncate -s 128M `$I
sgdisk -n 1:1M:-1M -t 1:EF00 -c 1:ESP `$I >/dev/null
D=`$I@@1048576
mformat -i `"`$D`" -F -v ESP ::
mmd -i `"`$D`" ::/EFI ::/EFI/BOOT ::/boot
mcopy -i `"`$D`" -s `"`$S/`"* ::/
mdel -i `"`$D`" ::/NvVars >/dev/null 2>&1 || true
echo ESP_READY
"@
Set-Content "$repo\_stage_esp.sh" $mk
$mkUnix = (wsl -e wslpath -u "$repo\_stage_esp.sh").Trim()
wsl -e sh $mkUnix
