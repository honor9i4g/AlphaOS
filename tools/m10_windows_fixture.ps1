# M10 Windows-created NTFS fixture workflow — RUN AS ADMINISTRATOR.
# Creates a disposable VHD formatted by Windows itself, never a host data volume.
# The 100 MiB NTFS partition leaves an 8 MiB tail for AlphaOS's WAL region.
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$vhd = Join-Path $repo 'm10_windows.vhd'
$dpCreate = Join-Path $env:TEMP 'm10_create.txt'
$dpDetach = Join-Path $env:TEMP 'm10_detach.txt'

@"
create vdisk file="$vhd" maximum=110 type=fixed
select vdisk file="$vhd"
attach vdisk
create partition primary size=100
format fs=ntfs quick label=ALPHAOS
assign letter=Z
exit
"@ | Set-Content $dpCreate
diskpart /s $dpCreate

New-Item -ItemType Directory -Force 'Z:\sbin' | Out-Null
"hello from Windows-formatted NTFS`n" | Set-Content 'Z:\test_read.txt' -Encoding ascii

@"
select vdisk file="$vhd"
detach vdisk
exit
"@ | Set-Content $dpDetach
diskpart /s $dpDetach
Write-Host "Created $vhd (Windows-formatted NTFS, 100 MiB partition + tail)."

# Reattach and validate with Windows' own NTFS checker.
$dpAttach = Join-Path $env:TEMP 'm10_attach.txt'
@"
select vdisk file="$vhd"
attach vdisk
exit
"@ | Set-Content $dpAttach
diskpart /s $dpAttach
Write-Host "=== chkdsk $vhd ==="
chkdsk Z: /f 2>&1 | Tee-Object (Join-Path $repo 'm10_chkdsk.log')
# Dismount cleanly so Windows clears VOLUME_MOUNTED (0x80); a plain detach
# leaves the volume flagged mounted and AlphaOS correctly refuses it.
mountvol Z: /d
@"
select vdisk file="$vhd"
detach vdisk
exit
"@ | Set-Content $dpDetach
diskpart /s $dpDetach

Write-Host "Boot it in QEMU as the second IDE disk:"
Write-Host "  -drive file=$vhd,format=vpc,if=ide,index=1,media=disk"
