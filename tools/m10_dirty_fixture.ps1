# Creates a Windows-marked dirty NTFS fixture from the clean VHD. RUN AS ADMIN.
# This sets the real NTFS dirty bit with fsutil; AlphaOS must refuse the mount.
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$clean = Join-Path $repo 'm10_windows.vhd'
$dirty = Join-Path $repo 'm10_dirty.vhd'
$dp = Join-Path $env:TEMP 'm10_dirty_fixture.txt'

Copy-Item $clean $dirty -Force
@"
select vdisk file="$dirty"
attach vdisk
exit
"@ | Set-Content $dp
diskpart /s $dp

@"
list volume
exit
"@ | Set-Content $dp
$vol = (diskpart /s $dp | Select-String 'ALPHAOS' | Select-Object -First 1)
if (-not $vol) { throw 'ALPHAOS volume not found after attach' }
$num = ($vol.Line -replace '\s+',' ').Split(' ')[1]
@"
select volume $num
assign letter=Z
exit
"@ | Set-Content $dp
diskpart /s $dp

fsutil dirty set Z:
fsutil dirty query Z:
mountvol Z: /d
@"
select vdisk file="$dirty"
detach vdisk
exit
"@ | Set-Content $dp
diskpart /s $dp

Write-Host "Created $dirty with a genuine Windows dirty bit."
