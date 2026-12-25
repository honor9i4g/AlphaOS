# AlphaOS

AlphaOS is an experimental x86-64 operating-system project written in Rust.
The repository keeps its original UEFI kernel and a separate freestanding
`x86_64-unknown-none` kernel prototype so the new boot/runtime path can evolve
without losing the existing QEMU-testable shell.

## Current status

- **QEMU is the only OS runtime.** WSL/Windows is only the build/test bench;
  the OS and its ACC terminal run inside one QEMU virtual machine.
- **Boot path**: custom UEFI boot manager → Limine → freestanding
  `x86_64-unknown-none` kernel. Kernel internals are hidden; only ACC graphics
  and text appear in the QEMU framebuffer.
- **Kernel**: 500-ID custom syscall ABI (version 1.4), private address spaces,
  timer preemption, user-fault isolation, ring-3 ELF64 loader, init/launcher,
  cooperative kernel threads, channel IPC/semaphores, heap/page lifecycle,
  FPU/SIMD state, SMP (Limine MP), pointer/path/handle security hardening,
  e1000 polling driver, and an in-kernel ACC terminal (PS/2 keyboard + IRQ1).
- **Storage (M10, complete on verified paths)**: NTFS root with ATA PIO, AHCI
  and NVMe, WAL-backed writes, `$LogFile` redo/undo, bad-sector remapping,
  reboot persistence, and a kernel-enforced immutable system subtree at
  `/msd/alphaOS/Root`.
- **ACC terminal (M15)**: a freestanding **C** `.alphx` userspace app
  (`apps/acc/acc.c`) running in ring 3, loaded at boot from the protected
  `/msd/alphaOS/Root/acc.alphx`. It owns the font, framebuffer layout, prompt,
  line editing, wrapping, scrolling, Up/Down scrollback, and keyboard decoding;
  the kernel provides only framebuffer/FS/auth syscalls and draws nothing.
- **Milestones**: M0–M13 are complete and QEMU-verified. M14 (stable GUI
  desktop) is specified below and not yet implemented.
- **Still outstanding**: a GUI desktop/window manager (M14), userspace
  libc/SDK/toolchain and third-party apps, TCP/IP/TLS in the kernel, broad
  hardware support, and full Win32 emulation (deliberately out of scope).
  Do not use this kernel for daily storage or valuable NTFS disks.

## Freestanding syscall ABI

The freestanding kernel defines **506** syscall IDs (`0-505`) in
[kernel-freestanding/syscall-abi](kernel-freestanding/syscall-abi) as the
planned kernel/application interface (ABI version 1.5). IDs 500–505 are the
`AccFbInfo`, `AccFbFill`, `AccFbBlit`, `AccAuth`, `AccPassChange` and
`AccCommand` services used by the C `.alphx` ACC terminal app. IDs are sequential and
stable; each ID has name/category/argument metadata. This is the ABI table size,
not a claim that 500 complete OS services are implemented: many handlers are
minimal stubs or return defined errors such as `ENOTSUP`.

Core areas covered by the ABI include process/control, file/FD, memory,
time/system info, device/input/framebuffer, IPC/sync, networking-style handles,
and app/OS extension slots intended for future runtime growth.

Test the syscall ABI:

```powershell
cargo test --manifest-path .\kernel-freestanding\syscall-abi\Cargo.toml --target x86_64-pc-windows-msvc
```

## Freestanding M1 app-execution foundations

The freestanding kernel prototype now includes initial M1 execution-path work:

- **ELF64 loader**: validates ELF headers and program-table bounds, segment file
  and memory ranges, page alignment/overlap, executable entry-point membership,
  and writable-executable segment policy before mapping `PT_LOAD` segments from
  RAMFS. Segment write/execute permissions are reflected in page-table entries;
  non-executable pages use NX when supported. A four-page user stack is mapped,
  and syscall buffer checks validate present user mappings and write permission
  for kernel-to-user buffers. Invalid images return `ENOEXEC`; out-of-range
  segments return `EFAULT`.
- **Physical frames**: builds a free-page list from Limine-reported usable
  memory, zeroes frames on allocation, returns an unused frame if an ELF page
  cannot be mapped, and reports total/allocated/available frame bytes. Virtual
  heap allocations can be unmapped and their data frames and empty page-table
  pages reclaimed; failed multi-page allocations roll back earlier mappings.
  A boot-time self-test verifies two-page access, rejects duplicate and
  unaligned frees, checks address reuse, and confirms the allocator returns to
  its original free-frame count.
- **Kernel resume/run loop**: runs user processes on a dedicated kernel resume
  stack; `sys_exit` resumes the kernel loop instead of halting.
- **Process syscall groundwork**: process table, ELF loading, and
  spawn/exec/wait handlers exist, along with a minimal init and launcher
  described under M6. The address-space, cooperative scheduler, and
  timer-preemption milestones are described under M3 and M4 below.

Boot-test ELF programs (`/sbin/init`, `/bin/hello`, `/bin/ipc-test`,
`/bin/memory-test`) are kernel-resident in RAMFS; no third-party demo apps are
bundled.

## M2 exception and interrupt foundations

The freestanding kernel installs vector-specific CPU exception stubs with
correct error-code stack handling. Fatal exceptions report the vector, error
code, instruction pointer, code segment, flags, and CR2 to the framebuffer and
QEMU debug port, then halt. The double-fault gate uses a dedicated IST stack.
The remapped PIC enables a 100 Hz PIT timer and the initialized PS/2 keyboard;
IRQ counters confirm both interrupt paths, and the kernel idle loop waits with
interrupts enabled. QEMU verification reached the kernel console, observed
timer and keyboard IRQ activity, and injected an NMI to verify fatal exception
reporting.

## M3 private address spaces and cooperative scheduling (complete)

Each process receives a private PML4 root while retaining the kernel mappings
needed for syscall and interrupt entry. ELF segments, stacks, and heaps occupy
private user page tables. Failed loads and exited processes reclaim their owned
user frames and page-table pages. The cooperative round-robin scheduler saves
user register state on `yield`, resumes yielded processes, and supports process
exit and blocking `wait`/child wake-up. Process ID and parent ID queries use the
process table.

At boot, two synthetic ring-3 tasks each verify private data mappings, preserve
a register across two yields, and exit. QEMU reports
`M3 scheduler yield/restore: PASS` only after both tasks complete successfully.
The scheduler is cooperative: a process must yield, exit, or block before
another process runs in the M3 implementation. Timer preemption is added in
M4 below. User-fault isolation is added in M5 below; an init process and a
userspace launcher are added in M6 below.

## M4 timer-driven process preemption (complete)

The 100 Hz PIT now preempts ring-3 processes when another process is runnable.
The timer interrupt captures the user general-purpose registers and hardware
saved instruction pointer, flags, and stack pointer; the scheduler saves that
context and returns to its round-robin run loop. Resumption restores the
registers and returns to the interrupted user instruction. Timer interrupts
with no competing runnable process, and interrupts taken in kernel mode, return
normally without switching tasks. FPU/SIMD state and SMP are outside M4's
scope; M11 adds user/kernel-thread FPU/SIMD state and cross-core SMP below.

The QEMU boot self-test runs two user tasks that spin without yielding, verify
their register state after timer-driven switches, and exit. It reports
`M4 timer preemption: PASS` only after observing multiple preemptions and both
tasks completing successfully. This milestone does not add kernel threads, an
init process, or a userspace launcher.

## M5 user-fault isolation (complete)

Exceptions raised from ring-3 processes are isolated to the faulting process:
the kernel records an exit status of `0x100 + vector`, marks that process
exited, and resumes the kernel run loop so it can clean up the address space
and schedule another process. NMI, double fault, machine check, unexpected
interrupts, and exceptions without a recognized current user process remain
fatal. Fault reporting includes the process ID, vector, error code, instruction
pointer, and CR2.

The QEMU boot self-test triggers a page fault in one user process, verifies its
fault exit status, and then verifies a sibling process can exit successfully.
It reports `M5 user fault isolation: PASS` only when both outcomes are
successful and exactly one user fault was handled. Cooperative kernel-thread
foundations are added in M7, SMP in M11, and the ACC interactive terminal
starts at boot; preemptive user-managed thread scheduling remains unfinished.

## M6 init process and userspace launcher (complete)

RAMFS now provides a minimal `/sbin/init` ELF and a `/bin/hello` ELF. The
kernel starts init as a ring-3 process after the M3 M5 boot self-tests. Init
uses the process `spawn` syscall to launch `/bin/hello`, waits for the child,
checks its exit status, and exits. The child exercises the console-write
syscall and exits successfully. QEMU reports `M6 init launcher: PASS` only
after init and the launched child complete successfully.

This is a minimal boot-time launcher, not a general userspace distribution.
M10 adds the persistent NTFS root filesystem; userspace libc/SDK support and
third-party app loading remain future work.

## M7 process lifecycle and cooperative kernel threads (complete)

The init test launches eight short-lived children that each exit with status 7,
waits for and validates every child status and PID, then launches `/bin/hello`.
This verifies nonzero exit-status propagation, child reaping, and continued
spawning without exhausting the fixed process table.

The kernel also has a small internal cooperative kernel-thread foundation:
threads receive dedicated stacks, preserve callee-saved registers across
context switches, and yield back to a scheduler loop. Two test workers each
yield repeatedly and complete. QEMU reports `M7 process lifecycle: PASS` and
`M7 kernel threads: PASS` after these checks succeed.

M7 kernel threads are cooperative and internal to the kernel; there is no
user-facing thread API or timer preemption for kernel threads. FPU/SIMD context
for kernel threads and cross-core SMP scheduling are added in M11 below.

## M8 IPC and synchronization primitives (complete)

Channel pairs now have connected endpoints: sending through one endpoint queues
data for the peer to receive. Empty receives return `EAGAIN` while the peer is
open and EOF after the peer closes; sends after peer closure return `EPIPE`.
The boot userspace test also verifies semaphore create, post, wait/try-wait, and
destroy behavior.

The QEMU-launched `/bin/ipc-test` checks empty receive, message round-trip,
peer-close errors, and semaphore state transitions. It reports
`M8 IPC and sync: PASS` only after all checks succeed. This is a minimal
single-machine IPC foundation: blocking waits, cross-process handle transfer,
and a complete synchronization/thread API are not implemented.

## M9 virtual-memory lifecycle (verified)

Heap allocations are tracked by owning process. `HeapFree` validates the
allocation and optional size, releases its mapped pages, and rejects invalid or
duplicate frees. Remaining heap mappings and bookkeeping are reclaimed when a
process exits. User mappings can be unmapped and released; `VirtualProtect`
returns `ENOTSUP` until page-level protection changes are implemented.

The QEMU-launched `/bin/memory-test` checks zero-filled heap pages, allocation
reuse, invalid/double frees, map/unmap behavior, unsupported protection changes,
and allocation limits. It also runs 33 consecutive processes that each leave
one heap allocation behind, checking that process exit reclaims memory and
allocation bookkeeping. QEMU reports `M9 virtual memory: PASS` only when these
checks succeed. This does not yet provide demand paging, guard pages, or
per-mapping protection controls.

## M10 NTFS root filesystem (complete)

The kernel probes storage through ATA PIO (primary IDE master/slave), AHCI,
and NVMe, and detects NTFS candidates on raw volumes and MBR/GPT partitions;
GPT header and partition-array checksums and partition bounds are validated.
A clean NTFS volume is mounted read-write and exposes metadata, directory,
file-read/write, and ELF-loading paths. When NTFS is mounted, normal file and
executable lookups use NTFS and missing paths do not fall through to
`FS_FILES`; embedded boot-test programs remain kernel-resident. Relative opens
and `stat` paths resolve against the current directory, and `FileReadAll`
streams through a bounded 4 KiB buffer. NTFS ELF files are read in chunks with
fallible allocation; `$Bitmap` is materialized eagerly by the NTFS crate, so
mount bounds it against half the real heap and refuses oversized volumes with
`VolumeTooLarge`.

Dirty and hibernated volumes are refused before writes are enabled: nonzero
`$VOLUME_INFORMATION` flags are rejected except for the benign `0x0080` bit
that Windows sets on clean volumes, and a root `hiberfil.sys` whose first
4 KiB is incomplete or whose header starts with `hibr`/`HIBR` is refused.
These are header/flag checks, not full Windows hibernation-content parsing.

Mutations are now WAL-backed and enabled only after a clean mount and
successful recovery. With the volume mounted the kernel supports create,
write, append, rename, truncate, delete, mkdir and rmdir; these are routed to
NTFS (never RAMFS). A sector-level write-ahead log records before/after images
and flushes before each home write. Mount recovery was fixed so an initialized
log is replayed/rolled back **before** any reformat; malformed, truncated or
unsupported logs refuse the mount with no writes. ATA and AHCI flush barriers
are implemented.

Verified in QEMU on a disposable `ntfs-3g` image (two consecutive boots on the
same image):

```
M10 NTFS create/write/append/rename/truncate/delete: PASS
M10 NTFS hibernated volume refusal: PASS
M10 NTFS reboot persistence: PASS           (boot 2)
M10 MSD root protection: PASS
```

The hibernation fixture is created through the kernel write path
(`/hiberfil.sys` with a `HIBR` header) and the mount is then required to refuse
it. Host-side crash-consistency tests (`ntfs_wal_validation.rs`) pass at every
simulated crash point.

A genuine Windows-created VHD (`tools/m10_windows_fixture.ps1`, `chkdsk` clean)
was booted in QEMU: mount, WAL-backed writes, hibernation refusal and two-boot
persistence all pass. A Windows volume with a real `fsutil dirty set` bit
(`tools/m10_dirty_fixture.ps1`) is refused (`flags=385`). Windows sets a benign
`0x0080` bit even on a clean formatted volume; only that bit is allowed, while
dirty/log-resize/upgrade/USN/chkdsk flags are still refused. The NTFS host tests
are now part of CI.

The heap is now reserved from the Limine memory map as one contiguous 64 MiB
region (the 8 MiB BSS array is only a fallback). `$Bitmap` is still materialized
eagerly by the NTFS crate, but mount now bounds its size against half the real
heap and refuses oversized volumes with `VolumeTooLarge` rather than aborting.

`$LogFile` redo/undo is now implemented in `ntfs_journal_writer.rs` (verified
by 18 host tests): records apply before/after images with read-back checks,
undo runs in reverse LSN order, and checkpoint writes a clean RSTR page. A
block-level bad-sector remapper (`bad_sectors.rs`) retires failed sectors to a
reserved spare pool and transparently redirects later reads; it has host tests.

Hibernation detection is verified with four minimal `hiberfil.sys` fixtures
built with the `hiberfil.new` ? rename workflow from rust-fs-ntfs PR #496
(`tools/m10_hiberfil_fixtures.ps1`) using a `hiberfil.new` → rename workflow:
lowercase `hibr`, uppercase `HIBR`, a file
shorter than the 4 KiB header, and a 4 KiB zero header. QEMU results:
`hibr`/`HIBR`/`short` are refused, `zeros` mounts clean. A full-content XPress
hiberfil image is not required for header detection.

NVMe is implemented and working: the driver probes PCI, enables the
controller, creates admin/I/O queue pairs, identifies a 512-byte namespace,
and routes reads/writes/flush through NVMe when it is the selected device.
QEMU with `-device nvme` boots NTFS from an NVMe namespace and passes the
create/write/rename/truncate/delete, hibernation-refusal and two-boot
persistence tests. The fixes were CC `IOCQES` at bit 20 (not 24), Identify
Namespace `CNS=0`, and the correct `flbas` byte offset.

M10 is complete on the verified paths: IDE PIO, AHCI, and NVMe; read-only and
WAL-backed writes; Windows-formatted and dirty/hibernated fixtures; the
protected `/msd/alphaOS/Root` system subtree; and host-side
crash/journal/bitmap/bad-sector tests. `chkdsk`, space/count queries and
unsupported metadata operations return explicit errors rather than
RAMFS-derived values. This is an experimental kernel — do **not** use it for
daily storage or modify valuable NTFS disks.

The protected system tree lives on the main storage device at
`/msd/alphaOS/Root` (`msd:` is the fixed device name). The kernel seeds it once
at boot with `system.mf`, then rejects every userspace mutation under it with
`EROFS` — case-insensitively, so alternate spellings cannot bypass the guard.
The ACC command `msd` shows the protected path, and the boot self-test reports
`M10 MSD root protection: PASS`.

The current ATA PIO driver expects legacy IDE ports; use QEMU's `pc` machine
model (`-machine pc`) for primary-channel disk testing. Use one QEMU VM as the
only OS runtime; WSL is only the host build/test bench. For interactive use
omit the serial (`-serial none`) so ACC stays in the framebuffer; for headless
tests bind serial to `127.0.0.1` only (`-serial tcp:127.0.0.1:1235,server`),
never `0.0.0.0` and never expose the QEMU monitor remotely.

Run the host-side partition validation tests from the repository root:

```powershell
rustc --edition=2024 --test .\kernel-freestanding\tests\partition_validation.rs -o .\kernel-freestanding\target\partition-validation.exe
.\kernel-freestanding\target\partition-validation.exe
rustc --edition=2024 --test .\kernel-freestanding\tests\ntfs_safety.rs -o .\kernel-freestanding\target\ntfs-safety.exe
.\kernel-freestanding\target\ntfs-safety.exe
```

## M11 CPU state and SMP (complete)

The kernel initializes x87/SSE support and keeps an aligned FXSAVE state image
per user process. State is saved and restored across system calls, user
exceptions, and timer preemption; newly started processes receive the default
x87/MXCSR state. A QEMU boot test checks separate x87 and XMM0 values while
two user processes are timer-preempted and reports
`M11 FPU/SIMD state: PASS` when both values survive.

SMP uses Limine's MP protocol: each application processor is started with its
own 64 KiB stack, initializes its own CR0/CR4/FPU state, and identifies its
core through a per-core GS-base slot (a single global would be overwritten by
every AP). A shared runnable kernel-thread queue, guarded by a spinlock, is
scheduled cooperatively by all cores; each context switch saves and restores
that thread's FXSAVE image. Threads carry unique x87/XMM state and increment
a counter across yields, so the BSP can verify every thread completed on some
core with its FPU state intact. `tools/m11_verify.ps1` runs this with four
vCPUs; repeated QEMU boots report `M11 SMP: PASS` with no failures. This
assumes x86-64 with SSE/FXSAVE and the Limine MP request; x2APIC is not
required.

Kernel threads now also have their own aligned FXSAVE state, initialized from
the default x87/MXCSR state and saved/restored on every kernel-thread context
switch (including scheduler-to-thread and thread-to-scheduler paths). A QEMU
boot test runs two kernel threads with distinct x87 and XMM0 values, forces
switches between them, and reports `M11 kernel-thread FPU/SIMD: PASS` only when
each thread recovers its own values. Cross-core scheduling uses a shared
runnable queue with per-core GS-based identity and per-thread FPU state.

Run the focused ELF validation tests from the repository root:

```powershell
rustc --edition=2024 --test .\kernel-freestanding\tests\elf_validation.rs -o .\kernel-freestanding\target\elf-validation.exe
.\kernel-freestanding\target\elf-validation.exe
```

## M12 security hardening (complete)

Threat model: an untrusted ring-3 process using the syscall ABI and ACC serial
channel to read or write kernel memory, forge handles, escape path authority,
corrupt allocator/page-table state, or exhaust resources.

Implemented hardening:
- Overflow-safe user range validation (`security::checked_range`) replaces raw
  pointer arithmetic in the syscall buffer checks; out-of-range and wrapped
  lengths return `EFAULT`/`EINVAL`.
- Handle decoding validates kind and slot before table access
  (`security::decode_handle`); close paths reject forged handles.
- File handles carry an owner PID and are usable only by that process
  (`security::owner_allows`); owner 0 remains shared/kernel-owned.
- Path normalization rejects NUL bytes, traversal, empty components and
  oversized paths, and resolves relative paths against the current directory.
- Diagnostics remain constant strings; security results are reported through
  the kernel/debug path rather than exposing user-controlled data.
- The ACC serial console requires `auth <token>` before any command is accepted
  (default token `alphaos-dev`, change before sharing). QEMU serial must bind
  to loopback only; see `SECURITY.md` and `tools/acc_auth_check.ps1`.

`tests/security_validation.rs` covers overflow, bounds, forged handles,
ownership, traversal and length limits (7 tests). The kernel self-test reports
`M12 security: PASS` in QEMU.

## Bootable NTFS disk image

`tools/make_ntfs_vhd.ps1` builds `alphaos-ntfs.img`: an MBR disk with an active
FAT ESP (bootloader, kernel, Limine) and an NTFS root partition, plus a WAL tail.
Boot it as the only disk:

Interactive (GUI terminal, no serial console):

Place `alphaos-ntfs.img`, `ovmf-code.fd` (copy of QEMU's
`edk2-x86_64-code.fd`) and `ovmf-vars.fd` in one folder with **no spaces** in
its path, then run this single line (no quotes needed — works in PowerShell,
cmd and other shells):

```powershell
qemu-system-x86_64.exe -machine pc -smp 4 -m 512 -drive if=pflash,format=raw,readonly=on,file=C:\Users\ITO-ICI-2\Downloads\ovmf-code.fd -drive if=pflash,format=raw,file=C:\Users\ITO-ICI-2\Downloads\ovmf-vars.fd -drive file=C:\Users\ITO-ICI-2\Downloads\alphaos-ntfs.img,format=raw,if=ide,index=0,media=disk -serial none
```

Wait for `ACC>` (~90 seconds), click inside the QEMU window to give it keyboard
focus, then `auth alphaos-dev` (or your stored password) to unlock.

Headless test variant (loopback serial only, never `0.0.0.0`):

```powershell
qemu-system-x86_64.exe -machine pc -smp 4 -m 512 -display none -drive if=pflash,format=raw,readonly=on,file=C:\Users\ITO-ICI-2\Downloads\ovmf-code.fd -drive if=pflash,format=raw,file=C:\Users\ITO-ICI-2\Downloads\ovmf-vars.fd -drive file=C:\Users\ITO-ICI-2\Downloads\alphaos-ntfs.img,format=raw,if=ide,index=0,media=disk -serial tcp:127.0.0.1:1235,server
```

Verified from this single image: NTFS mount, WAL write/read, hibernation
refusal, two-boot persistence, and protected `/msd/alphaOS/Root` enforcement.

## PE inspection (read-only)

`tools/pe_inspect.ps1 <file>` prints PE metadata — headers, section table,
imported DLLs and export names — without extracting or embedding any code.
Proprietary binaries such as `ntoskrnl.exe` are gitignored and must not be added
to this repository. AlphaOS does not implement the Windows NT syscall ABI; its
506 ABI IDs are its own interface.

`syscall-abi/src/wincompat.rs` is a **custom-named compatibility surface**:
`AosOpen`, `AosRead`, `AosFileWrite`, `AosHeapAlloc`, `AosExit`, etc. map to the
existing AlphaOS IDs. It is for programs compiled against these names — it does
not emulate Win32/ntdll, and arbitrary Windows EXEs still cannot run.

## M13 release stability (complete)

Supported/verified matrix (this host, not a general hardware claim):

| Item | Verified configuration |
|---|---|
| Boot path | UEFI/OVMF → Limine → `x86_64-unknown-none` freestanding ELF |
| Firmware | QEMU `edk2-x86_64-code.fd` + `ovmf-vars.fd`, `-machine pc` |
| Storage | ATA PIO (primary channel), AHCI, NVMe (`-device nvme`) |
| NTFS images | disposable `ntfs-3g` image; Windows-created VHD; dirty and `hiberfil.sys` fixtures |
| Expected output | `M10 NTFS ...: PASS`, `M10 MSD root protection: PASS`, `M11 SMP: PASS`, `M12 security: PASS` on serial |
| Unsupported | GUI desktop/window manager (M14), third-party apps, broad hardware, real Windows hibernation content, network-exposed serial |

`tools/m13_release_check.ps1` performs clean UEFI + freestanding builds, runs
all host test suites, and boots the documented QEMU matrix; results are written
to `m13_results.txt`. `tools/acc_auth_check.ps1` verifies the ACC serial
console requires `auth <token>` before accepting commands. Bind QEMU serial to
`127.0.0.1`, never `0.0.0.0` (see `SECURITY.md`). Exact results and limitations
are in `RELEASE-0.3.0.md`; `m13_results.txt` is generated by the check script.

## M14 stable GUI desktop (M14.1–M14.4 implemented)

Status: **in progress** — M14.1 (PS/2 mouse + pointer), M14.2 (double-buffered
theme/display core, no flicker), M14.3 (movable/minimizable/maximizable windows
and panels), and M14.4 (bottom taskbar with Start menu, Apps/running-quitable
menu, uptime clock, File Manager, Task Manager, auth-gated ACC terminal window)
are implemented in `apps/gui1/gui1.c` (`gui1.alphx`), launched in ring 3 at boot.
The kernel has **no graphics logic** — only raw framebuffer/input syscalls
(`AccFb*`, `Gfx*`). M14.5 (GUI app IPC runtime) and M14.6 (stress/soak harness)
remain.

The original M14 specification below is kept for reference.

M14 turns the current ACC framebuffer terminal into a stable, interactive
graphical desktop that runs entirely inside the QEMU VM. It builds only on
AlphaOS's own kernel, syscalls, `.alphx` app format, and NTFS root; no Windows,
Linux, or third-party GUI code is imported.

### Baseline (what exists at M13)

- UEFI/OVMF → Limine → freestanding `x86_64-unknown-none` kernel.
- Limine framebuffer (32bpp RGB, 1280x800 in the test VM) is owned exclusively
  by the C `.alphx` ACC app: custom 8x8-derived 16x16 scaled font, green panel
  frame, bright `ACC>` prompt, single-line input, horizontal wrap, vertical
  scrolling, and 256-line Up/Down scrollback.
- PS/2 keyboard on IRQ1 with full scancode decoder (Shift, Caps Lock, Backspace,
  Enter, punctuation, F1–F12). PS/2 mouse is **not** implemented yet.
- NTFS root with WAL, protected immutable system subtree `/msd/alphaOS/Root`
  (`EROFS` on userspace mutation), `.alphx` userspace apps, `ars` loader,
  channel IPC, and timer-preempted processes.
- No window manager, compositor, mouse cursor, desktop shell, or GUI apps.

### Goal

A stable GUI desktop in QEMU with pointer + keyboard input, a window manager
with clipping and z-order, a desktop shell (panel, clock, app launcher, icons),
the ACC terminal as an auth-gated GUI window, and `.alphx` GUI apps that can
crash and restart without taking down the kernel.

### Architecture

```text
+--------------------------------------------------------------+
| GUI apps (.alphx via ars)   [ACC terminal window]  [Panel]    |
+--------------------------------------------------------------+
| Desktop shell / window manager (userspace or minimal ring-0)  |
|  - event routing (keyboard focus, mouse hit-test, drag/resize)|
|  - window list, z-order, decorations, clipping rectangles    |
+--------------------------------------------------------------+
| Display/compositor core                                      |
|  - double-buffered framebuffer, dirty-rect blit, no flicker  |
|  - bitmap font + rect/line primitives                        |
+--------------------------------------------------------------+
| Input drivers: PS/2 keyboard (IRQ1) + PS/2 mouse (IRQ12)     |
+--------------------------------------------------------------+
| Kernel: NTFS/WAL, protected /msd/alphaOS/Root, scheduler,    |
|         channel IPC, syscalls (framebuffer region, events)   |
+--------------------------------------------------------------+
```

All kernel internals stay hidden from the desktop surface; no kernel debug
text is drawn into the framebuffer. The auth gate (`ACC>` / `auth <token>`)
remains mandatory for the terminal window.

### Phases and deliverables

| Phase | Name | Scope |
|---|---|---|
| M14.1 | Pointer & input routing | PS/2 mouse (IRQ12), relative/absolute cursor, visible cursor sprite, button state, focus routing to active window |
| M14.2 | Display core | Double-buffered framebuffer, dirty-rect compositor, rect/line/blit/font primitives, verified 1024x768 and 1280x800 |
| M14.3 | Window manager | Window create/close/move/resize/minimize/maximize, title bars, z-order, focus, strict clipping, bounds validation |
| M14.4 | Desktop shell | Wallpaper, top/bottom panel with clock and launcher, app icons, ACC terminal GUI window with auth gate, system dialogs |
| M14.5 | App runtime & fault isolation | `.alphx` GUI apps via `ars`, framebuffer/window syscalls, input event channels, app crash → close window only, no kernel panic |
| M14.6 | Stability & release | Stress + soak tests, screenshot regression fixtures, `tools/m14_gui_check.ps1`, saved bootable image, updated matrix |

### Acceptance criteria (pass/fail)

1. **Pointer**: mouse moves inside the QEMU window, cursor is visible, clicks
   and drags register reliably, no stuck buttons, no cursor drift at edges.
2. **Keyboard**: typing reaches only the focused window; F1–F12 and auth gate
   still work in the ACC terminal window.
3. **Window operations**: create, move, resize, minimize, restore, and close
   at least 100 consecutive windows with no corruption, stale pixels, or panic.
4. **Compositing**: no flicker during redraw; closing or moving a window
   restores what was behind it; no wrap-around overwrites of the panel/header.
5. **Isolation**: a crashing `.alphx` GUI app closes only its own window;
   kernel and desktop keep running; `/msd/alphaOS/Root` still rejects writes
   with `EROFS` (`M10 MSD root protection: PASS`).
6. **Soak**: 30 minutes of continuous redraw, timer ticks, and window churn
   with no memory growth, freeze, or visual artifacts.
7. **Regression**: `M10 NTFS ...: PASS`, `M10 MSD root protection: PASS`,
   `M11 SMP: PASS`, `M12 security: PASS` on serial; all M13 checks pass.
8. **Runtime discipline**: QEMU-only; no Windows/Win32 code, no
   `ntoskrnl.exe`, no broad-hardware claims beyond the verified QEMU matrix.

### Verification harness (`tools/m14_gui_check.ps1`, planned)

- Boot `alphaos-ntfs.img` with OVMF + Limine, `-smp 4 -m 512`, serial bound to
  `127.0.0.1` only, QEMU monitor on `127.0.0.1`.
- Inject keyboard (`sendkey`) and mouse (`mouse_move`, `mouse_button`) events,
  capture framebuffer via `screendump`, compare against expected fixtures.
- Run window churn loop, auth gate check, protected-root write attempt, and
  soak timer; write results to `m14_results.txt`.

### Non-goals

- Win32/ntdll/registry emulation or running arbitrary Windows EXEs.
- Network-exposed serial/monitor (always `127.0.0.1`).
- Multi-monitor, GPU acceleration, or hardware outside the QEMU test matrix.
- Replacing the protected `/msd/alphaOS/Root` immutability rule.

## M15 C `.alphx` ACC terminal (complete)

The ACC terminal is a freestanding **C** userspace app (`apps/acc/acc.c`,
built by `tools/build_acc_alphx.ps1`) packaged as ALPHX v2 (`acc.alphx`:
64-byte header + ELF64 payload), launched by the kernel in ring 3 at boot from
protected `/msd/alphaOS/Root/acc.alphx` (embedded fallback for emergency boot).
The kernel draws no text or graphics itself; it serves six syscalls
(`AccFbInfo`, `AccFbFill`, `AccFbBlit`, `AccAuth`, `AccPassChange`,
`AccCommand`; ABI 1.5, 506 IDs). The C app owns the font, framebuffer layout,
prompt, line editing, wrap, scrolling, 256-line Up/Down scrollback, keyboard
decoding, F1–F12, auth gate, and 500 custom AlphaOS command names
(`apps/acc/cmdnames.h`). Verified in QEMU: `auth`, `echo`, `help`, `mount`,
protected-root `EROFS`, Up/Down scrolling, and M10–M12 self-tests all pass.

## M16 whole OS on NTFS (in progress)

Status: **in progress** — M16.2/M16.3 groundwork done: `tools/stage_ntfs_root.ps1`
stages the kernel (`/msd/alphaOS/Root/boot/alphaos-kernel`), `gui1.alphx`,
`acc.alphx`, `limine.conf`, `system.mf` and AlphaOS's own `System32` folder
into the protected NTFS system root, and the kernel loads `gui1.alphx` from
NTFS at boot. **M16.1 note**: stock Limine only reads FAT/ISO9660, so booting
the kernel directly from a FAT-free NTFS disk requires a from-scratch
NTFS-reading UEFI boot stage (planned, not yet implemented).

File Manager shortcuts: `sys` (AlphaOS System32), `win` (`/Windows/System32`),
`lnx` (`/linux`). These let the user copy and browse their own Windows/Linux
files on the NTFS disk; **no Microsoft or Linux binaries are shipped**, and
browsing/storage does not execute Windows EXEs, Linux ELF apps, or Windows/Linux
kernel drivers inside AlphaOS — those require their own OS/ABI subsystems (out
of scope).

### User-supplied Windows / Linux dual-boot

The UEFI boot manager already has a **Windows Boot Manager (optional)** entry
that chainloads `\EFI\Microsoft\Boot\bootmgfw.efi`. If the user copies their own
Windows installation (the `Windows` folder plus `EFI\Microsoft\Boot\bootmgfw.efi`
and BCD) onto the disk, choosing option 2 boots Windows itself in QEMU — no
Microsoft binaries are included in this repository. A user-supplied Linux
kernel/initramfs can similarly be chainloaded via a Limine `protocol: linux`
entry. This is dual-booting, not Windows/Linux app execution inside AlphaOS.

The original M16 specification below is kept for reference.

### Goal

Make the **entire AlphaOS runtime** live on and boot from an NTFS-formatted
drive: no FAT ESP, no separate `esp/` staging partition. Kernel, boot chain,
ACC `.alphx` terminal, configuration, and system apps are seeded once into the
protected `/msd/alphaOS/Root` tree and are immutable to userspace thereafter.

### Baseline (at M15)

- `alphaos-ntfs.img` is an MBR disk with a 32 MB active FAT ESP
  (`BOOTX64.EFI`, `LIMINE.EFI`, `limine.conf`, `boot/alphaos-kernel`) plus a
  108 MB NTFS root partition and a WAL tail.
- Kernel seeds `/msd/alphaOS/Root/system.mf` and `acc.alphx`; all userspace
  mutations under that tree return `EROFS` (case-insensitively).
- NTFS supports WAL-backed writes, recovery, `$LogFile` redo/undo,
  bad-sector remapping, and dirty/hibernated volume refusal.

### Phases and deliverables

| Phase | Name | Scope |
|---|---|---|
| M16.1 | NTFS boot chain | UEFI/Limine or minimal NTFS boot stub able to load the kernel directly from an NTFS partition (no FAT ESP) |
| M16.2 | System tree layout | Seed kernel, boot chain, `limine.conf`, `acc.alphx` and system apps under `/msd/alphaOS/Root/boot`, `/system`, `/apps` with `EROFS` protection |
| M16.3 | Kernel from NTFS | Boot loads kernel and ACC `.alphx` exclusively from NTFS; embedded fallback retained only for emergency recovery |
| M16.4 | `.alphx` app loader | Kernel `ars` loader installs/launches `.alphx` apps from the NTFS system root with integrity checks |
| M16.5 | Image builder | `tools/make_ntfs_only.ps1` builds a single-partition NTFS disk image verifiable with OVMF in QEMU |
| M16.6 | Acceptance & release | Boot/persistence/dirty/hiberfil/EROFS matrix, M10–M15 regression, 30-minute soak, saved `alphaos-ntfs.img` |

### Acceptance criteria (pass/fail)

1. QEMU/OVMF boots AlphaOS from a disk with **only** an NTFS partition (no FAT ESP).
2. `/msd/alphaOS/Root` contains the kernel, boot files, and `acc.alphx`; writes
   to any path under it return `ERR: EROFS: protected system path`.
3. `ACC>` appears with auth gate; `auth`, `help`, `echo`, `show`, `write` and
   Up/Down scrolling work from the NTFS-loaded C `.alphx` app.
4. Two consecutive boots on the same NTFS disk pass persistence, WAL recovery,
   dirty-volume refusal, and `hiberfil.sys` header refusal.
5. `M10 NTFS ...: PASS`, `M10 MSD root protection: PASS`, `M11 SMP: PASS`,
   `M12 security: PASS` and all M15 checks pass.
6. 30-minute soak with redraw, timer ticks, and file churn: no panic, freeze,
   or corruption.

### Non-goals

- Windows `bootmgr`/BCD/NTLDR compatibility, BitLocker, dynamic disks, or
  GPT-only firmware requirements beyond the verified QEMU matrix.
- Relaxing `/msd/alphaOS/Root` immutability or importing proprietary NTFS code.

## ACC terminal and utilities

ACC is a **C-compiled `.alphx` userspace app** (`apps/acc/acc.c`, built by
`tools/build_acc_alphx.ps1`), launched by the kernel in ring 3 at boot from
`/msd/alphaOS/Root/acc.alphx` (with an embedded copy for emergency boot without
NTFS). `.alphx` v2 is a 64-byte `ALPHX` header plus a freestanding ELF64
payload validated by the kernel's ELF loader (`kernel-freestanding/src/alphx.rs`).
The kernel never draws text or graphics itself — `kernel-freestanding/src/acc_app.rs`
only serves framebuffer fill/blit, auth, password change, and command dispatch
syscalls to the app.

ACC uses a custom 16x16 scaled glyph renderer with a green panel frame and a
bright `ACC>` prompt — the only graphics in the QEMU framebuffer.
`tools/exe2alphx.ps1` converts a flat binary, ELF64 or PE file into a `.alphx`
app (PE/ELF are flattened with objcopy; a PE still cannot use Win32 APIs).

The ACC terminal supports letters, digits, Shift, Caps Lock, Backspace, Enter,
hyphen and other punctuation. Typed characters stay on the current line, long
lines wrap, and a full screen scrolls instead of overwriting earlier output.
Use Up/Down to scroll back through the last 256 output lines; typing or running
a command returns to the live bottom. F1–F10 trigger `help`, `dir`, `wipe`,
`svc`, `tasks`, `probe`, `freespace`, `pass`, `meminfo`, `update`, `aliases`
(F11) and `sysinfo` (F12). Kernel status text is no longer drawn — only ACC
appears in the QEMU framebuffer.

The ACC prompt is `ACC>`. Authentication is `auth <your password>` (sudo-like):
the first successful auth on an NTFS-mounted system stores a SHA-256 hash of
the password in the hidden NTFS file `/.acc` (not listed by `dir`); later boots
verify against it. Change it with `pass <current> <new>` — the current password
is required. Without NTFS the fallback dev token `alphaos-dev` unlocks the
console for headless tests. No extra NTFS mount is needed: the file lives on the
same mounted NTFS root. Directory/file commands include `dir` (alias `dr`)
and `move` (alias `mov`, `move <source> <destination>`), which works for both
files and folders. The ACC terminal is the only graphics surface (framebuffer
text + PS/2 keyboard); kernel internals stay hidden and the console is locked by
auth. Custom utility commands: `sub`, `field`, `order`, `once`, `compare`,
`bind`, plus `fetch`, `pull`, `probe`, `secure`, `svc` and `pack` (status-only
where the kernel has no TCP/TLS or archive stack).

### 500 custom AlphaOS command names

The C `.alphx` ACC app (`apps/acc/cmdnames.h`, generated from
`tools/aos_commands.tsv`) recognizes 500 general AlphaOS custom command names
(e.g. `fs_ldc`, `tx_dfc`, `si_phs`). Names backed by an existing AlphaOS
handler forward to it; the rest return `ENOTSUP`. These are AlphaOS's own
command names — no Linux command names, shell, ABI, or utility code is used.

ACC commands: `reboot` performs a machine reset, `shutdown` powers off via the
QEMU/ACPI ports, and `update` reports the configured update server
`https://alphaos-update.pages.dev/latest.json` with a 25 MiB part cap.

`tools/update.ps1` fetches that manifest, verifies every download with `sha256`,
stages parts and files under `_update_stage/`, and records what was applied in
`updates.json`. `tools/split-update.ps1` splits a file over 25 MiB into parts and
prints the manifest entry. The kernel also joins pieces itself: `update
<file.aus>` reads `<target>.partN` files in index order, verifies each part hash
and the assembled hash, then applies the result. Run with `-Apply` to copy
staged files into `esp/`. The site lives in
the sibling folder `../AlphaOS-Update/` and is deployed with:
`wrangler pages deploy --project-name alphaos-update --branch production`. The
freestanding kernel has no TCP/TLS stack, so transfer and reassembly run on the
host. The host tool writes an `.aus` (AlphaOS Update Script) file containing
`SERVER`, `MANIFEST`, `FILE`, `PART` and `REBOOT` directives. The ACC command
`update <file.aus>` parses it from NTFS and verifies any locally staged files
with the kernel's own SHA-256 implementation.

A minimal polling e1000 driver (`net.rs`) is present for QEMU virtual Ethernet;
`tools/net_check.ps1` boots a VM with `-device e1000` to check detection/link.
There is still no TCP/IP or TLS stack, so no HTTPS download happens in-kernel.

## UEFI shell/kernel features

- Custom UEFI text boot manager with timed, keyboard-selectable boot menu
- Separate UEFI boot manager and classic kernel images
- Framebuffer text using UEFI GOP and a built-in 8x8 bitmap font
- Basic keyboard-driven shell with Shift and Backspace support
- Built-in shell commands: `help`, `clear`, `info`, `version`, `uname`,
  `whoami`, `echo`, `uptime`, `time`, `ticks`, `calc`, `shutdown`, `restart`,
  `commands`
- GitHub Actions workflow that builds/ packages UEFI artifacts

## Requirements

- Rust toolchain with `rustup` and Cargo
- `x86_64-unknown-uefi` Rust target
- `x86_64-unknown-none` Rust target (for freestanding prototype)
- QEMU + OVMF for virtual-machine testing

Install targets once:

```sh
rustup target add x86_64-unknown-uefi
rustup target add x86_64-unknown-none
```

## Build

Build the UEFI boot manager:

```sh
cargo build --release --target x86_64-unknown-uefi -p alphaos-bootloader
```

Build the freestanding kernel prototype:

```powershell
Push-Location .\kernel-freestanding
cargo build --release --target x86_64-unknown-none
Pop-Location
```

The freestanding build produces:

```text
kernel-freestanding/target/x86_64-unknown-none/release/alphaos-kernel-freestanding
```

## Prepare the ESP / Run in QEMU

The firmware launches `EFI/BOOT/BOOTX64.EFI`. The bootloader expects the classic
kernel at `EFI/BOOT/ALPHAKRN.EFI` on the same ESP. Prepare the `esp` folder:

```powershell
New-Item -ItemType Directory -Force .\esp\EFI\BOOT | Out-Null
Copy-Item .\target\x86_64-unknown-uefi\release\AlphaOS-Bootloader.efi `
  .\esp\EFI\BOOT\BOOTX64.EFI -Force
```

To enable the freestanding Limine entry, also copy the Limine UEFI executable to
`esp/EFI/BOOT/LIMINE.EFI`, `kernel-freestanding/limine.conf` to
`esp/EFI/BOOT/limine.conf` and the ESP root as `limine.conf`, and the built
kernel ELF to `esp/boot/alphaos-kernel`.

Run an x86-64 QEMU machine with UEFI/OVMF firmware and attach the FAT-formatted
ESP as a bootable drive. Secure Boot must be disabled unless EFI images are
signed with keys trusted by firmware.

## Project layout

```text
bootloader/
  src/main.rs                 UEFI boot menu; Limine/Windows entries
kernel-freestanding/
  src/main.rs                 Freestanding kernel, ACC terminal, syscall dispatch
  src/alpha_cmd.rs            ACC command table, auth, password, .aus updates
  src/ntfs.rs                 NTFS mount, WAL mutations, protected MSD root
  src/ntfs_journal_writer.rs  $LogFile redo/undo
  src/storage.rs              ATA PIO primary-channel block-device driver
  src/ahci.rs, src/nvme.rs     AHCI and NVMe storage drivers
  src/smp.rs, src/interrupts.rs  SMP startup, IDT/PIC, timer and keyboard IRQs
  src/ps2.rs, src/keyboard.rs PS/2 controller and scancode decoder
  src/input.rs, src/font.rs   Input queue and 8x8 bitmap font
  src/security.rs             User-range, path, and handle validation
  src/sha256.rs, src/aus.rs    Update verification and .aus script parser
  src/net.rs                  Polling e1000 driver
  linker-x86_64.ld            x86-64 kernel ELF linker layout
  syscall-abi/                Shared syscall ABI IDs/metadata/tests
  limine.conf                 Limine boot entry
tools/                        Image, update, conversion, and verification scripts
esp/                          ESP staging folder
RELEASE-0.3.0.md              Release notes and verified matrix
```

## Versions

- 0.1.0 - Single EFI with kernel inside (no separate files)
- 0.2.0 - Cleaner/separate boot manager and kernel layout
- 0.3.0 - Freestanding Limine kernel, ACC terminal, NTFS root (M0–M13)

## License

AlphaOS is licensed under the GNU General Public License, version 3 (GPL-3.0).

## Acknowledgments

This project was developed with assistance from GitHub Copilot, Leo Brave AI, GrexLab's Nemotron 3.5 super VL from Nvidia, OpenRouter's Nemotron 3.5 super VL from Nvidia, Cloudflare GPT OSS from OpenAI, Groq's GPT OSS from OpenAI, qwen 3.8, Opencodes Hy 4 flash free from Tencent AI .
