# Splits a local update file into <=25 MiB pieces and prints the manifest
# entry to paste into AlphaOS-Update/latest.json.
# Usage: .\tools\split-update.ps1 -File <path> -Target /boot/kernel -Version 1.2.0
param(
    [Parameter(Mandatory = $true)][string]$File,
    [Parameter(Mandatory = $true)][string]$Target,
    [Parameter(Mandatory = $true)][string]$Version,
    [string]$Server = 'https://alphaos-update.pages.dev'
)
$ErrorActionPreference = 'Stop'
$maxPart = 25 * 1024 * 1024
$bytes = [IO.File]::ReadAllBytes($File)
$entry = [ordered]@{
    file = $Target
    sha256 = (Get-FileHash -Algorithm SHA256 $File).Hash.ToLowerInvariant()
}
if ($bytes.Length -le $maxPart) {
    $entry.url = "$Server/deltas/$( [IO.Path]::GetFileName($File) )-$Version"
} else {
    $parts = @()
    $offset = 0
    $index = 0
    while ($offset -lt $bytes.Length) {
        $len = [Math]::Min($maxPart, $bytes.Length - $offset)
        $piece = New-Object byte[] $len
        [Array]::Copy($bytes, $offset, $piece, 0, $len)
        $piecePath = "$File.part$index"
        [IO.File]::WriteAllBytes($piecePath, $piece)
        $parts += [ordered]@{
            url = "$Server/deltas/$( [IO.Path]::GetFileName($File) )-$Version.part$index"
            sha256 = (Get-FileHash -Algorithm SHA256 $piecePath).Hash.ToLowerInvariant()
            length = $len
        }
        Write-Host "wrote $piecePath ($len bytes)"
        $offset += $len
        $index++
    }
    $entry.parts = $parts
}
$entry | ConvertTo-Json -Depth 6
