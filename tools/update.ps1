# AlphaOS updater — fetches the private update manifest, verifies every delta
# with sha256, stages the files, and records what was applied in updates.json.
# Usage: .\tools\update.ps1 -Server <url> [-Apply] [-Manifest <url>]
#   -Server   base URL of the update server (no default; supplied by the user).
#   -Apply    copies staged files into the repo esp/ staging tree.
param(
    [string]$Server,
    [string]$Manifest,
    [switch]$Apply
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
if (-not $Server -and -not $Manifest) {
    throw 'no update server configured; pass -Server <url> or -Manifest <url>'
}
$manifestUrl = if ($Manifest) { $Manifest } else { "$Server/latest.json" }
$stage = Join-Path $repo '_update_stage'
$history = Join-Path $repo 'updates.json'
$tmp = Join-Path $repo '_update_tmp'
New-Item -ItemType Directory -Force $stage,$tmp | Out-Null

Write-Host "Fetching $manifestUrl"
$manifest = Invoke-RestMethod -Uri $manifestUrl -TimeoutSec 30
if (-not ($manifest -is [pscustomobject]) -or -not $manifest.PSObject.Properties['version'] -or
    -not $manifest.PSObject.Properties['updates']) {
    throw "no valid update manifest published at $manifestUrl (server returned a non-manifest response)"
}
Write-Host "Update version: $($manifest.version)"

if ($manifest.updates.Count -eq 0) {
    throw 'manifest has no updates'
}

$applied = @()
foreach ($u in $manifest.updates) {
    if (-not $u.file -or -not $u.sha256) { throw 'malformed manifest entry' }
    $name = [IO.Path]::GetFileName($u.file)
    $url = $u.url
    if (-not $url -or $url -eq '...') {
        if (-not $Server) { throw "no download URL for $($u.file) and no -Server configured" }
        $url = "$Server/deltas/$name-$($manifest.version)"
    }
    $dest = Join-Path $stage $name
    Write-Host "  $($u.file) <- $url"
    Invoke-WebRequest -Uri $url -OutFile $dest -TimeoutSec 60
    $hash = (Get-FileHash -Algorithm SHA256 $dest).Hash.ToLowerInvariant()
    if ($hash -ne $u.sha256.ToLowerInvariant()) {
        Remove-Item $dest -Force
        throw "sha256 mismatch for $($u.file)"
    }
    $applied += [pscustomobject]@{
        file = $u.file
        sha256 = $hash
        staged = $dest
    }
}

# Record history so we can see exactly which updates have been applied.
$record = [pscustomobject]@{
    version = $manifest.version
    applied_at = (Get-Date -Format o)
    reboot = [bool]$manifest.reboot
    files = $applied
}
$historyData = @()
if (Test-Path $history) {
    $historyData = @(Get-Content $history -Raw | ConvertFrom-Json)
}
$historyData += $record
$historyData | ConvertTo-Json -Depth 6 | Set-Content $history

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
