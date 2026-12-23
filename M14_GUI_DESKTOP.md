# M14 — Stable GUI Desktop (planned)

Status: **specification / planned** — not yet implemented.

M14 turns the current ACC framebuffer terminal into a stable, interactive
graphical desktop that runs entirely inside the QEMU VM. It builds only on
AlphaOS's own kernel, syscalls, `.alphx` app format, and NTFS root; no Windows,
Linux, or third-party GUI code is imported.

## Baseline (what exists at M13)

- UEFI/OVMF → Limine → freestanding `x86_64-unknown-none` kernel.
- Limine framebuffer (32bpp RGB, 1280x800 in the test VM) is owned exclusively
  by the ACC terminal: custom 8x8-derived 16x16 scaled font, green panel frame,
  bright `ACC>` prompt, single-line input, horizontal wrap, vertical scrolling,
  and 256-line Up/Down scrollback.
- PS/2 keyboard on IRQ1 with full scancode decoder (Shift, Caps Lock, Backspace,
  Enter, punctuation, F1–F12). PS/2 mouse is **not** implemented yet.
- NTFS root with WAL, protected immutable system subtree `/msd/alphaOS/Root`
  (`EROFS` on userspace mutation), `.alphx` userspace apps, `ars` loader,
  channel IPC, and timer-preempted processes.
- No window manager, compositor, mouse cursor, desktop shell, or GUI apps.

## Goal

A stable GUI desktop in QEMU with pointer + keyboard input, a window manager
with clipping and z-order, a desktop shell (panel, clock, app launcher, icons),
the ACC terminal as an auth-gated GUI window, and `.alphx` GUI apps that can
crash and restart without taking down the kernel.

## Architecture

```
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

## Phases and deliverables

| Phase | Name | Scope |
|---|---|---|
| M14.1 | Pointer & input routing | PS/2 mouse (IRQ12), relative/absolute cursor, visible cursor sprite, button state, focus routing to active window |
| M14.2 | Display core | Double-buffered framebuffer, dirty-rect compositor, rect/line/blit/font primitives, verified 1024x768 and 1280x800 |
| M14.3 | Window manager | Window create/close/move/resize/minimize/maximize, title bars, z-order, focus, strict clipping, bounds validation |
| M14.4 | Desktop shell | Wallpaper, top/bottom panel with clock and launcher, app icons, ACC terminal GUI window with auth gate, system dialogs |
| M14.5 | App runtime & fault isolation | `.alphx` GUI apps via `ars`, framebuffer/window syscalls, input event channels, app crash → close window only, no kernel panic |
| M14.6 | Stability & release | Stress + soak tests, screenshot regression fixtures, `tools/m14_gui_check.ps1`, saved bootable image, updated matrix |

## Acceptance criteria (pass/fail)

1. **Pointer**: mouse moves inside the QEMU window, cursor is visible, clicks
   and drags register reliably, no stuck buttons, no cursor drift at edges.
2. **Keyboard**: typing reaches only the focused window; F1–F12 and Auth gate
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

## Verification harness (`tools/m14_gui_check.ps1`, planned)

- Boot `alphaos-ntfs.img` with OVMF + Limine, `-smp 4 -m 512`, serial bound to
  `127.0.0.1` only, QEMU monitor on `127.0.0.1`.
- Inject keyboard (`sendkey`) and mouse (`mouse_move`, `mouse_button`) events,
  capture framebuffer via `screendump`, compare against expected fixtures.
- Run window churn loop, auth gate check, protected-root write attempt, and
  soak timer; write results to `m14_results.txt`.

## Non-goals

- Win32/ntdll/registry emulation or running arbitrary Windows EXEs.
- Network-exposed serial/monitor (always `127.0.0.1`).
- Multi-monitor, GPU acceleration, or hardware outside the QEMU test matrix.
- Replacing the protected `/msd/alphaOS/Root` immutability rule.
