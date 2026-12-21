# Read-only PE metadata inspector. Prints headers, section table, imported DLLs
# and exported names. Does NOT extract, copy, or emit any executable code.
param([Parameter(Mandatory = $true)][string]$Source)
$ErrorActionPreference = 'Stop'
$b = [IO.File]::ReadAllBytes($Source)
if ($b.Length -lt 0x40 -or $b[0] -ne 0x4D -or $b[1] -ne 0x5A) { throw 'not a PE/MZ file' }
$e = [BitConverter]::ToInt32($b, 0x3C)
if ($e + 24 -gt $b.Length -or [Text.Encoding]::ASCII.GetString($b, $e, 4) -ne "PE`0`0") { throw 'bad PE signature' }
$machine = [BitConverter]::ToUInt16($b, $e + 4)
$sections = [BitConverter]::ToUInt16($b, $e + 6)
$optSize = [BitConverter]::ToUInt16($b, $e + 20)
$opt = $e + 24
$magic = [BitConverter]::ToUInt16($b, $opt)
$entry = if ($magic -eq 0x20B) { [BitConverter]::ToUInt32($b, $opt + 16) } else { [BitConverter]::ToUInt32($b, $opt + 16) }
$imageBase = if ($magic -eq 0x20B) { [BitConverter]::ToUInt64($b, $opt + 24) } else { [BitConverter]::ToUInt32($b, $opt + 28) }
$subsystem = [BitConverter]::ToUInt16($b, $opt + 68)

function RvaToOffset([uint32]$rva) {
    for ($i = 0; $i -lt $sections; $i++) {
        $s = $opt + $optSize + $i * 40
        $va = [BitConverter]::ToUInt32($b, $s + 12)
        $vs = [BitConverter]::ToUInt32($b, $s + 8)
        $raw = [BitConverter]::ToUInt32($b, $s + 20)
        if ($rva -ge $va -and $rva -lt ($va + [Math]::Max($vs, 1))) {
            return [int]($raw + ($rva - $va))
        }
    }
    return -1
}
function ReadCString([int]$offset) {
    if ($offset -lt 0 -or $offset -ge $b.Length) { return '' }
    $end = $offset
    while ($end -lt $b.Length -and $b[$end] -ne 0) { $end++ }
    return [Text.Encoding]::ASCII.GetString($b, $offset, $end - $offset)
}

Write-Host "file: $Source"
Write-Host ("machine=0x{0:X4} sections={1} entry=0x{2:X} imageBase=0x{3:X} subsystem={4}" -f $machine, $sections, $entry, $imageBase, $subsystem)
Write-Host 'sections:'
for ($i = 0; $i -lt $sections; $i++) {
    $s = $opt + $optSize + $i * 40
    $name = ReadCString $s
    $vs = [BitConverter]::ToUInt32($b, $s + 8)
    $va = [BitConverter]::ToUInt32($b, $s + 12)
    $raw = [BitConverter]::ToUInt32($b, $s + 16)
    Write-Host ("  {0,-8} vsize={1:X8} rva={2:X8} raw={3:X8}" -f $name, $vs, $va, $raw)
}
$dirOffset = if ($magic -eq 0x20B) { $opt + 112 } else { $opt + 96 }
$importRva = [BitConverter]::ToUInt32($b, $dirOffset + 8)
$exportRva = [BitConverter]::ToUInt32($b, $dirOffset)
if ($importRva -ne 0) {
    $io = RvaToOffset $importRva
    Write-Host 'imported DLLs:'
    $n = 0
    while ($io + 20 -le $b.Length -and $n -lt 64) {
        $nameRva = [BitConverter]::ToUInt32($b, $io + 12)
        if ($nameRva -eq 0) { break }
        $dll = ReadCString (RvaToOffset $nameRva)
        if ($dll) { Write-Host "  $dll" }
        $io += 20; $n++
    }
}
if ($exportRva -ne 0) {
    $xo = RvaToOffset $exportRva
    $count = [BitConverter]::ToUInt32($b, $xo + 20)
    $namesRva = [BitConverter]::ToUInt32($b, $xo + 32)
    Write-Host "exports: $count"
    if ($namesRva -ne 0) {
        $no = RvaToOffset $namesRva
        for ($i = 0; $i -lt [Math]::Min($count, 20); $i++) {
            $nr = [BitConverter]::ToUInt32($b, $no + $i * 4)
            $name = ReadCString (RvaToOffset $nr)
            if ($name) { Write-Host "  $name" }
        }
    }
}
Write-Host 'metadata only: no code was extracted'
