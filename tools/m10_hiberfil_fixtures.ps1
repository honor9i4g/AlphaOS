# Four minimal hiberfil.sys fixtures, following rust-fs-ntfs PR #496:
# write hiberfil.new then rename into place. RUN AS ADMIN.
#   hibr      lowercase pre-Windows-8 signature -> must refuse
#   HIBR      uppercase Windows 8+ signature    -> must refuse
#   short     file < 4 KiB header               -> must refuse
#   zeros     full 4 KiB zero header            -> clean, must mount
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$clean = Join-Path $repo 'm10_windows.vhd'
$dp = Join-Path $env:TEMP 'm10_hiber_fixture.txt'

function New-HiberVhd($name, [byte[]]$header, [int]$size) {
    $vhd = Join-Path $repo "m10_hiber_$name.vhd"
    Copy-Item $clean $vhd -Force

    @"
select vdisk file="$vhd"
attach vdisk
exit
"@ | Set-Content $dp
    diskpart /s $dp | Out-Null
    Start-Sleep -Seconds 1

    $vol = Get-Volume | Where-Object {
        $_.FileSystemLabel -eq 'ALPHAOS' -and [string]::IsNullOrEmpty($_.DriveLetter)
    } | Select-Object -First 1
    if (-not $vol) { throw "ALPHAOS volume not found for $name" }
    $part = Get-Partition | Where-Object { $_.AccessPaths -contains $vol.UniqueId } | Select-Object -First 1
    if (-not $part) { throw "partition not found for $name" }
    Set-Partition -InputObject $part -NewDriveLetter Z
    Start-Sleep -Milliseconds 500

    $data = New-Object byte[] $size
    if ($header) { [Array]::Copy($header, 0, $data, 0, $header.Length) }
    [IO.File]::WriteAllBytes('Z:\hiberfil.new', $data)
    Move-Item 'Z:\hiberfil.new' 'Z:\hiberfil.sys' -Force

    mountvol Z: /d
    @"
select vdisk file="$vhd"
detach vdisk
exit
"@ | Set-Content $dp
    diskpart /s $dp | Out-Null
    Write-Host "created m10_hiber_$name.vhd"
}

New-HiberVhd 'hibr'  ([Text.Encoding]::ASCII.GetBytes('hibr')) 4096
New-HiberVhd 'HIBR'  ([Text.Encoding]::ASCII.GetBytes('HIBR')) 4096
New-HiberVhd 'short' ([Text.Encoding]::ASCII.GetBytes('HIBR')) 16
New-HiberVhd 'zeros' $null 4096
