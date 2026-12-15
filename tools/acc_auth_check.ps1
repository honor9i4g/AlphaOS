# Verifies the ACC serial console refuses commands until `auth <token>` is
# sent, and accepts them afterwards. Binds QEMU serial to loopback only.
$ErrorActionPreference = 'Stop'
$qemu = 'C:\Program Files\qemu\qemu-system-x86_64.exe'
$repo = Split-Path -Parent $PSScriptRoot
$kernel = "$repo\kernel-freestanding\target\x86_64-unknown-none\release\alphaos-kernel-freestanding"
$tmp = Join-Path $env:TEMP 'alphaos-acc-auth'
$unix = (wsl -e wslpath -u $tmp).Trim()
New-Item -ItemType Directory -Force "$tmp\esp\boot","$tmp\esp\EFI\BOOT" | Out-Null
Copy-Item "$repo\esp\BOOTX64.EFI" "$tmp\esp\BOOTX64.EFI" -Force
Copy-Item "$repo\esp\EFI\BOOT\BOOTX64.EFI" "$tmp\esp\EFI\BOOT\BOOTX64.EFI" -Force
Copy-Item "$repo\esp\EFI\BOOT\LIMINE.EFI" "$tmp\esp\EFI\BOOT\LIMINE.EFI" -Force
Copy-Item "$repo\esp\limine.conf" "$tmp\esp\limine.conf" -Force
Copy-Item $kernel "$tmp\esp\boot\alphaos-kernel" -Force
$mkCmd = "set -e; T=$unix; rm -f `$T/esp.img; truncate -s 128M `$T/esp.img; " +
    "sgdisk -n 1:1M:-1M -t 1:EF00 -c 1:ESP `$T/esp.img >/dev/null; " +
    "D=`$T/esp.img@@1048576; mformat -i `"`$D`" -F -v ESP ::; " +
    "mmd -i `"`$D`" ::/EFI ::/EFI/BOOT ::/boot; " +
    "mcopy -i `"`$D`" -s `"`$T/esp/`"* ::/; " +
    "mdel -i `"`$D`" ::/NvVars >/dev/null 2>&1 || true"
wsl -e sh -c $mkCmd > $null 2>&1
Copy-Item "$repo\ovmf-vars.fd" "$tmp\ovmf.fd" -Force
$dbg = "$tmp\debug.log"
$argline = "-machine pc -m 512 -display none -no-reboot " +
    "-drive if=pflash,format=raw,readonly=on,file=`"C:\Program Files\qemu\share\edk2-x86_64-code.fd`" " +
    "-drive if=pflash,format=raw,file=`"$tmp\ovmf.fd`" " +
    "-drive file=`"$tmp\esp.img`",format=raw,if=ide,index=0,media=disk " +
    "-serial tcp:127.0.0.1:1236,server,nowait -debugcon file:`"$dbg`""
$p = Start-Process -FilePath $qemu -ArgumentList $argline -NoNewWindow -PassThru
Start-Sleep -Seconds 50
try {
    $c = New-Object Net.Sockets.TcpClient('127.0.0.1',1236)
    $s = $c.GetStream(); $s.ReadTimeout = 1500
    function Read-Avail {
        $buf = New-Object byte[] 8192; $text = ''
        try { while ($s.DataAvailable) { $n = $s.Read($buf,0,$buf.Length); $text += [Text.Encoding]::ASCII.GetString($buf,0,$n) } } catch {}
        return $text
    }
    function Send-Line($line) {
        $b = [Text.Encoding]::ASCII.GetBytes("$line`n")
        $s.Write($b,0,$b.Length); $s.Flush()
        $out = ''
        for ($i = 0; $i -lt 6; $i++) {
            Start-Sleep -Milliseconds 400
            $out += Read-Avail
        }
        return $out
    }
    Start-Sleep -Milliseconds 500; Read-Avail | Out-Null
    $before = Send-Line 'help'
    $auth = Send-Line 'auth alphaos-dev'
    $after = Send-Line 'help'
    $upd = Send-Line 'update'
    Write-Host "  before: $($before.Substring(0,[Math]::Min(80,$before.Length)) -replace '[\r\n]+',' ')"
    Write-Host "  auth: $($auth.Substring(0,[Math]::Min(80,$auth.Length)) -replace '[\r\n]+',' ')"
    Write-Host "  after: $($after.Substring(0,[Math]::Min(80,$after.Length)) -replace '[\r\n]+',' ')"
    Write-Host "  update: $($upd -replace '[\r\n]+',' ')"
    $c.Close()
    $ok = ($before -match 'ACC locked') -and ($auth -match 'ACC authenticated') -and
          ($after -match 'ACC commands') -and ($upd -match 'no update server configured')
    Write-Host "ACC auth check: $($ok -as [string])"
    if (-not $ok) { exit 1 }
} catch { Write-Host "connect failed: $($_.Exception.Message)"; exit 1 }
finally { $p.Kill(); $p.WaitForExit() | Out-Null }
