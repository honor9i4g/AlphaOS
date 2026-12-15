# M13 release stability check.
# Verifies clean builds, host tests, and the documented QEMU release matrix.
# Results are written to m13_results.txt in the repository root.
$ErrorActionPreference = 'Continue'
$qemu = 'C:\Program Files\qemu\qemu-system-x86_64.exe'
$repo = Split-Path -Parent $PSScriptRoot
$kernel = "$repo\kernel-freestanding\target\x86_64-unknown-none\release\alphaos-kernel-freestanding"
$tmp = Join-Path $repo '_m13_tmp'
$results = Join-Path $repo 'm13_results.txt'
$lines = [System.Collections.Generic.List[string]]::new()
function Say($s) { Write-Host $s; $lines.Add($s) }

New-Item -ItemType Directory -Force "$tmp\esp\boot","$tmp\esp\EFI\BOOT" | Out-Null
Copy-Item "$repo\esp\BOOTX64.EFI" "$tmp\esp\BOOTX64.EFI" -Force
Copy-Item "$repo\esp\EFI\BOOT\BOOTX64.EFI" "$tmp\esp\EFI\BOOT\BOOTX64.EFI" -Force
Copy-Item "$repo\esp\EFI\BOOT\LIMINE.EFI" "$tmp\esp\EFI\BOOT\LIMINE.EFI" -Force
Copy-Item "$repo\esp\limine.conf" "$tmp\esp\limine.conf" -Force

Say "=== AlphaOS M13 release check ($(Get-Date -Format o)) ==="

Push-Location $repo
cargo clean > $null 2>&1
cargo build --release --target x86_64-unknown-uefi -p alphaos-bootloader > $null 2>&1
Say "clean UEFI build: $($LASTEXITCODE -eq 0)"
Pop-Location
Push-Location "$repo\kernel-freestanding"
cargo clean > $null 2>&1
cargo build --release --target x86_64-unknown-none > $null 2>&1
Say "clean freestanding build: $($LASTEXITCODE -eq 0)"
Pop-Location
Copy-Item $kernel "$tmp\esp\boot\alphaos-kernel" -Force

$unix = (wsl -e wslpath -u $tmp).Trim()
$mkCmd = "set -e; T=$unix; rm -f `$T/esp.img; truncate -s 128M `$T/esp.img; " +
    "sgdisk -n 1:1M:-1M -t 1:EF00 -c 1:ESP `$T/esp.img >/dev/null; " +
    "D=`$T/esp.img@@1048576; mformat -i `"`$D`" -F -v ESP ::; " +
    "mmd -i `"`$D`" ::/EFI ::/EFI/BOOT ::/boot; " +
    "mcopy -i `"`$D`" -s `"`$T/esp/`"* ::/; " +
    "mdel -i `"`$D`" ::/NvVars >/dev/null 2>&1 || true"
wsl -e sh -c $mkCmd > $null 2>&1
Say "ESP staged: $($LASTEXITCODE -eq 0)"

$tests = @('partition_validation','ntfs_safety','ntfs_wal_validation','ntfs_journal','ntfs_image_validation','elf_validation','bad_sectors_validation','security_validation')
$allPass = $true
foreach ($t in $tests) {
    Push-Location "$repo\kernel-freestanding"
    rustc --edition=2024 --test "tests/$t.rs" -o "target/$t.exe" > $null 2>&1
    $ok = $LASTEXITCODE -eq 0
    if ($ok) { $out = & ".\target\$t.exe" 2>&1 | Select-String 'test result:' }
    Pop-Location
    $pass = $ok -and ($out -match '0 failed')
    if (-not $pass) { $allPass = $false }
    Say "host test $t : $($pass -as [string])"
}
Say "host suite: $($allPass -as [string])"

function Boot-Scenario($name, [string]$diskArg, [string]$extra, [int]$cpus = 1) {
    $ser = "$tmp\$name-serial.log"; $dbg = "$tmp\$name-debug.log"
    Remove-Item $ser,$dbg -Force -ErrorAction SilentlyContinue
    Copy-Item "$repo\ovmf-vars.fd" "$tmp\$name-vars.fd" -Force
    $argline = "-machine pc -smp $cpus -m 512 -display none -no-reboot " +
        "-drive if=pflash,format=raw,readonly=on,file=`"C:\Program Files\qemu\share\edk2-x86_64-code.fd`" " +
        "-drive if=pflash,format=raw,file=`"$tmp\$name-vars.fd`" " +
        "-drive file=`"$tmp\esp.img`",format=raw,if=ide,index=0,media=disk " +
        $diskArg + " " + $extra + " -debugcon file:`"$dbg`" -serial file:`"$ser`""
    $p = Start-Process -FilePath $qemu -ArgumentList $argline -NoNewWindow -PassThru
    if (-not $p.WaitForExit(80000)) { $p.Kill(); $p.WaitForExit() | Out-Null }
    $text = if (Test-Path $ser) { Get-Content $ser -Raw } else { '' }
    $dt = if (Test-Path $dbg) { Get-Content $dbg -Raw } else { '' }
    return @{ Serial = $text; Debug = $dt }
}

Copy-Item "$repo\test_ntfs.img" "$tmp\ide.img" -Force
$ideDisk = "-drive file=`"$tmp\ide.img`",format=raw,if=ide,index=1,media=disk"
$ide = Boot-Scenario 'ide' $ideDisk ''
Say "IDE NTFS writes: $(($ide.Serial -match 'create/write/append/rename/truncate/delete: PASS') -as [string])"
Say "M12 self-test: $(($ide.Serial -match 'M12 security: PASS') -as [string])"
$ide2 = Boot-Scenario 'ide2' $ideDisk ''
Say "IDE reboot persistence (boot 2): $(($ide2.Serial -match 'reboot persistence: PASS') -as [string])"

Copy-Item "$repo\test_ntfs.img" "$tmp\nvme.img" -Force
$nvDisk = "-drive file=`"$tmp\nvme.img`",format=raw,if=none,id=nvme0"
$nv = Boot-Scenario 'nvme' $nvDisk '-device nvme,drive=nvme0,serial=alphaos'
Say "NVMe NTFS mount: $(($nv.Debug -match 'mount_read_only SUCCESS') -as [string])"
Say "NVMe writes: $(($nv.Serial -match 'create/write/append/rename/truncate/delete: PASS') -as [string])"

$smp = Boot-Scenario 'smp' '-drive file="C:\Users\ITO-ICI-2\AppData\Local\Temp\alphaos-m13\ide.img",format=raw,if=ide,index=1,media=disk' '' 4
Say "M11 SMP 4 vCPU: $(($smp.Serial -match 'M11 SMP: PASS') -as [string])"

Say "=== end ==="
Set-Content $results $lines
