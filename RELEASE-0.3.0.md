# AlphaOS v0.3.0 — validated development release

This is a development release of the freestanding path, not a general-purpose
OS. Only the configurations below were tested; no broader hardware or userland
claim is made.

## Release matrix

| Area | Verified configuration |
|---|---|
| Boot | UEFI/OVMF → Limine → `x86_64-unknown-none` freestanding ELF, `-machine pc` |
| Firmware | QEMU `edk2-x86_64-code.fd` + repo `ovmf-vars.fd` |
| Storage | ATA PIO (primary channel), AHCI, NVMe (`-device nvme`) |
| NTFS | disposable `ntfs-3g` image; Windows-created VHD; dirty/hiberfil fixtures |
| Console | text-only ACC over serial; token-gated; loopback bind only |

## Builds

```
cargo clean && cargo build --release --target x86_64-unknown-uefi -p alphaos-bootloader
cd kernel-freestanding && cargo clean && cargo build --release --target x86_64-unknown-none
```

Both clean builds succeeded.

## Tests (exact results)

Run `tools/m13_release_check.ps1` for the full matrix and `tools/acc_auth_check.ps1`
for the console gate. Results written to `m13_results.txt`:

```
clean UEFI build: True
clean freestanding build: True
ESP staged: True
host test partition_validation : True      (5 passed)
host test ntfs_safety : True               (3 passed)
host test ntfs_wal_validation : True       (4 passed)
host test ntfs_journal : True              (18 passed)
host test ntfs_image_validation : True     (3 passed)
host test elf_validation : True            (12 passed)
host test bad_sectors_validation : True    (3 passed)
host test security_validation : True       (7 passed)
host suite: True
IDE NTFS writes: True
M12 self-test: True
IDE reboot persistence (boot 2): True
NVMe NTFS mount: True
NVMe writes: True
M11 SMP 4 vCPU: True
ACC auth check: True                       (tools/acc_auth_check.ps1)
```

## Known limitations and untested environments

- No interactive userspace shell, libc/SDK, package manager, or third-party
  application ecosystem in the freestanding path.
- No graphics, broad input, or power management.
- NTFS writes are WAL-backed and crash-tested, but this is not a general
  read/write NTFS implementation; use only disposable images.
- Real Windows-hibernated volume content was not available; only minimal
  `hiberfil.sys` header fixtures were tested.
- QEMU serial must bind to `127.0.0.1`, never `0.0.0.0`; the default ACC token
  is for local development only.
- M11 SMP was repeated 10/10 times without failure on this host; other hosts
  and firmware versions are untested.
