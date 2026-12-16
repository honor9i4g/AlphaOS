# AlphaOS updater — fetches the update manifest, verifies every download with
# sha256, reassembles chunked updates, stages the files, and records what was
# applied in updates.json.
# Usage: .\tools\update.ps1 [-Server <url>] [-Apply] [-Manifest <url>]
#   -Server    base URL (default: https://alphaos-update.pages.dev)
#   -Apply     copy staged files into the repo esp/ staging tree.
#   -Manifest  full manifest URL override.
param(
    [string]$Server = 'https://alphaos-update.pages.dev',
    [string]$Manifest,
    [switch]$Apply
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$maxPart = 25 * 1024 * 1024
$manifestUrl = if ($Manifest) { $Manifest } else { "$Server/latest.json" }
$stage = Join-Path $repo '_update_stage'
$history = Join-Path $repo 'updates.json'
$tmp = Join-Path $repo '_update_tmp'
New-Item -ItemType Directory -Force $stage,$tmp | Out-Null

Write-Host "Fetching $manifestUrl"
$manifest = Invoke-RestMethod -Uri $manifestUrl -TimeoutSec 30
if (-not ($manifest -is [pscustomobject]) -or -not $manifest.PSObject.Properties['version'] -or
    -not $manifest.PSObject.Properties['updates']) {
    throw "no valid update manifest published at $manifestUrl"
}
Write-Host "Update version: $($manifest.version) (max part 25 MiB)"
if ($manifest.updates.Count -eq 0) { throw 'manifest has no updates' }

function Get-VerifiedPart([string]$url, [string]$expected, [string]$path) {
    Invoke-WebRequest -Uri $url -OutFile $path -TimeoutSec 120
    $size = (Get-Item $path).Length
    if ($size -gt $maxPart) { throw "part exceeds 25 MiB cap: $url ($size bytes)" }
    $hash = (Get-FileHash -Algorithm SHA256 $path).Hash.ToLowerInvariant()
    if ($hash -ne $expected.ToLowerInvariant()) {
        Remove-Item $path -Force
        throw "sha256 mismatch for $url"
    }
    return $size
}

$applied = @()
$ausLines = [System.Collections.Generic.List[string]]::new()
$ausLines.Add('# AlphaOS Update Script')
$ausLines.Add("SERVER $Server")
$ausLines.Add('MANIFEST /latest.json')
foreach ($u in $manifest.updates) {
    if (-not $u.file -or -not $u.sha256) { throw "malformed manifest entry for $($u.file)" }
    $name = [IO.Path]::GetFileName($u.file)
    $dest = Join-Path $stage $name
    $partsCount = 0

    if ($u.PSObject.Properties['parts'] -and $u.parts.Count -gt 0) {
        # Chunked update: download each piece, verify it, then reassemble in
        # manifest order and verify the assembled hash before staging.
        $partFiles = @()
        foreach ($p in $u.parts) {
            $partFile = Join-Path $stage "$name.part$($partsCount)"
            $null = Get-VerifiedPart $p.url $p.sha256 $partFile
            $partFiles += $partFile
            $partsCount++
        }
        $stream = [IO.File]::Create($dest)
        try {
            foreach ($partFile in $partFiles) {
                $bytes = [IO.File]::ReadAllBytes($partFile)
                $stream.Write($bytes, 0, $bytes.Length)
            }
        } finally { $stream.Dispose() }
        foreach ($partFile in $partFiles) { Remove-Item $partFile -Force }
        $hash = (Get-FileHash -Algorithm SHA256 $dest).Hash.ToLowerInvariant()
        if ($hash -ne $u.sha256.ToLowerInvariant()) {
            Remove-Item $dest -Force
            throw "assembled sha256 mismatch for $($u.file)"
        }
        Write-Host "  $($u.file): $partsCount parts reassembled ($hash)"
        for ($i = 0; $i -lt $u.parts.Count; $i++) {
            $ausLines.Add("PART $($u.file) $i $($u.parts[$i].sha256.ToLowerInvariant())")
        }
    } else {
        $url = $u.url
        if (-not $url -or $url -eq '...') { $url = "$Server/deltas/$name-$($manifest.version)" }
        $null = Get-VerifiedPart $url $u.sha256 $dest
        Write-Host "  $($u.file): verified ($((Get-Item $dest).Length) bytes)"
    }
    $ausLines.Add("FILE $($u.file) $($u.sha256.ToLowerInvariant())")

    $applied += [pscustomobject]@{
        file = $u.file
        sha256 = $u.sha256.ToLowerInvariant()
        parts = $partsCount
        staged = $dest
    }
}

$ausLines.Add("REBOOT $([bool]$manifest.reboot)")
$ausFile = Join-Path $stage 'update.aus'
$ausLines | Set-Content $ausFile
Write-Host "wrote $ausFile"

$record = [pscustomobject]@{
    version = $manifest.version
    applied_at = (Get-Date -Format o)
    server = $Server
    reboot = [bool]$manifest.reboot
    files = $applied
}
$historyData = @()
if (Test-Path $history) { $historyData = @(Get-Content $history -Raw | ConvertFrom-Json) }
$historyData += $record
$historyData | ConvertTo-Json -Depth 8 | Set-Content $history

if ($Apply) {
    foreach ($u in $applied) {
        $rel = $u.file.TrimStart('/')
        $target = Join-Path $repo "esp\$rel"
        New-Item -ItemType Directory -Force (Split-Path $target) | Out-Null
        Copy-Item $u.staged $target -Force
        Write-Host "applied $($u.file) -> $target"
    }
} else {
    Write-Host "Staged only. Re-run with -Apply to copy files into esp/."
}
if ($manifest.reboot) { Write-Host "Manifest requests reboot after applying." }
Write-Host "Recorded in $history"
