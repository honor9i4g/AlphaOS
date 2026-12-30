//! Kernel-side services for the C-compiled `.alphx` ACC terminal app.
//!
//! The kernel owns hardware (framebuffer, PS/2 input) and protected NTFS
//! storage; the ring-3 `acc.alphx` app owns all terminal UI: font, layout,
//! line editing, wrapping, scrolling, and scrollback. No kernel text or
//! graphics are drawn on its own — the kernel only blits pixels requested by
//! the app and executes authenticated command strings.

use alphaos_syscall_abi as syscall;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AccFbInfo {
    pub width: u64,
    pub height: u64,
    pub pitch: u64,
    pub red_size: u32,
    pub red_shift: u32,
    pub green_size: u32,
    pub green_shift: u32,
    pub blue_size: u32,
    pub blue_shift: u32,
}

fn framebuffer_params(
) -> Option<(*mut u8, usize, usize, usize, crate::PixelFormat)> {
    let response = crate::FRAMEBUFFER_REQUEST.get_response()?;
    let fb = response.framebuffers().next()?;
    let format = crate::PixelFormat {
        red_size: fb.red_mask_size(),
        red_shift: fb.red_mask_shift(),
        green_size: fb.green_mask_size(),
        green_shift: fb.green_mask_shift(),
        blue_size: fb.blue_mask_size(),
        blue_shift: fb.blue_mask_shift(),
    };
    Some((
        fb.addr(),
        fb.width() as usize,
        fb.height() as usize,
        fb.pitch() as usize,
        format,
    ))
}

pub fn sc_acc_fb_info(arg0: u64) -> syscall::SyscallResult {
    let Some((_, width, height, pitch, format)) = framebuffer_params() else {
        return crate::syscall_error(syscall::ENODEV);
    };
    let info = AccFbInfo {
        width: width as u64,
        height: height as u64,
        pitch: pitch as u64,
        red_size: u32::from(format.red_size),
        red_shift: u32::from(format.red_shift),
        green_size: u32::from(format.green_size),
        green_shift: u32::from(format.green_shift),
        blue_size: u32::from(format.blue_size),
        blue_shift: u32::from(format.blue_shift),
    };
    let bytes = unsafe {
        core::slice::from_raw_parts(
            core::ptr::addr_of!(info).cast::<u8>(),
            core::mem::size_of::<AccFbInfo>(),
        )
    };
    static mut FB_LOG: bool = false;
    unsafe {
        if !FB_LOG {
            FB_LOG = true;
            crate::debug_write(&alloc::format!(
                "M14 fb {}x{} pitch={} r={}/{} g={}/{} b={}/{}\n",
                info.width, info.height, info.pitch,
                info.red_size, info.red_shift,
                info.green_size, info.green_shift,
                info.blue_size, info.blue_shift
            ));
        }
    }
    match crate::sc_copy_to_user(arg0, core::mem::size_of::<AccFbInfo>() as u64, bytes) {
        Ok(_) => syscall::SyscallResult::success(0),
        Err(e) => crate::syscall_error(e),
    }
}

pub fn sc_acc_fb_fill(x: u64, y: u64, w: u64, h: u64, rgb: u64) -> syscall::SyscallResult {
    let Some((address, width, height, pitch, format)) = framebuffer_params() else {
        return crate::syscall_error(syscall::ENODEV);
    };
    let (x, y) = (x as usize, y as usize);
    let (w, h) = (w as usize, h as usize);
    if x.saturating_add(w) > width || y.saturating_add(h) > height {
        return crate::syscall_error(syscall::EINVAL);
    }
    let red = ((rgb >> 16) & 0xFF) as u8;
    let green = ((rgb >> 8) & 0xFF) as u8;
    let blue = (rgb & 0xFF) as u8;
    let rgbx = format.red_size == 8 && format.green_size == 8 && format.blue_size == 8
        && format.red_shift == 16 && format.green_shift == 8 && format.blue_shift == 0;
    let bgrx = format.red_size == 8 && format.green_size == 8 && format.blue_size == 8
        && format.red_shift == 0 && format.green_shift == 8 && format.blue_shift == 16;
    if rgbx || bgrx {
        let color = if rgbx {
            u32::from(red) << 16 | u32::from(green) << 8 | u32::from(blue)
        } else {
            u32::from(blue) << 16 | u32::from(green) << 8 | u32::from(red)
        };
        for py in y..y.saturating_add(h) {
            for px in x..x.saturating_add(w) {
                unsafe {
                    address
                        .add(py * pitch + px * 4)
                        .cast::<u32>()
                        .write_volatile(color);
                }
            }
        }
    } else {
        for py in y..y.saturating_add(h) {
            for px in x..x.saturating_add(w) {
                crate::write_pixel(address, width, height, pitch, format, px, py, red, green, blue);
            }
        }
    }
    GFX_FILLS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    syscall::SyscallResult::success(0)
}

/// Copy a user RGBA32 pixel rectangle into the framebuffer. The C app renders
/// its own glyphs and cursor into a user buffer and blits it in one syscall.
pub fn sc_acc_fb_blit(
    ptr: u64,
    x: u64,
    y: u64,
    w: u64,
    h: u64,
) -> syscall::SyscallResult {
    let Some((address, width, height, pitch, format)) = framebuffer_params() else {
        return crate::syscall_error(syscall::ENODEV);
    };
    let (x, y, w, h) = (x as usize, y as usize, w as usize, h as usize);
    if x.saturating_add(w) > width || y.saturating_add(h) > height {
        return crate::syscall_error(syscall::EINVAL);
    }
    let Some(byte_len) = w.checked_mul(h).and_then(|n| n.checked_mul(4)) else {
        return crate::syscall_error(syscall::EINVAL);
    };
    // Bound by the actual framebuffer size reported by firmware, not a fixed MiB cap.
    let Some(fb_bytes) = height.checked_mul(pitch) else {
        return crate::syscall_error(syscall::EINVAL);
    };
    if byte_len > fb_bytes {
        return crate::syscall_error(syscall::EINVAL);
    }
    let pixels = match crate::sc_read_user(ptr, byte_len as u64) {
        Ok(p) => p,
        Err(e) => return crate::syscall_error(e),
    };
    // Fast path: 32bpp 8:8:8 RGBX or BGRX (QEMU GOP and VMware SVGA).
    let rgbx = format.red_size == 8 && format.green_size == 8 && format.blue_size == 8
        && format.red_shift == 16 && format.green_shift == 8 && format.blue_shift == 0;
    let bgrx = format.red_size == 8 && format.green_size == 8 && format.blue_size == 8
        && format.red_shift == 0 && format.green_shift == 8 && format.blue_shift == 16;
    // User buffer is RGBA byte order. RGBX framebuffer needs R in the high
    // byte (swap R/B); BGRX framebuffer accepts the bytes directly.
    if bgrx {
        let row_bytes = w * 4;
        for row in 0..h {
            let dst = unsafe { address.add((y + row) * pitch + x * 4) };
            let src = &pixels[row * row_bytes..(row + 1) * row_bytes];
            unsafe { core::ptr::copy_nonoverlapping(src.as_ptr(), dst, row_bytes); }
        }
    } else if rgbx {
        for row in 0..h {
            for col in 0..w {
                let i = (row * w + col) * 4;
                let pixel = u32::from(pixels[i]) << 16
                    | u32::from(pixels[i + 1]) << 8
                    | u32::from(pixels[i + 2]);
                unsafe {
                    address
                        .add((y + row) * pitch + (x + col) * 4)
                        .cast::<u32>()
                        .write_volatile(pixel);
                }
            }
        }
    } else {
        for row in 0..h {
            for col in 0..w {
                let i = (row * w + col) * 4;
                crate::write_pixel(
                    address,
                    width,
                    height,
                    pitch,
                    format,
                    x + col,
                    y + row,
                    pixels[i],
                    pixels[i + 1],
                    pixels[i + 2],
                );
            }
        }
    }
    GFX_BLITS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    syscall::SyscallResult::success(0)
}

fn read_line(ptr: u64, len: u64) -> Result<alloc::string::String, u64> {
    let bytes = crate::sc_read_user(ptr, len)?;
    let text = core::str::from_utf8(bytes).map_err(|_| syscall::EINVAL)?;
    Ok(alloc::string::String::from(
        text.trim_matches(|c: char| c.is_whitespace() || c == '\0'),
    ))
}

pub fn sc_acc_auth(ptr: u64, len: u64) -> syscall::SyscallResult {
    if len > 1024 {
        return crate::syscall_error(syscall::EINVAL);
    }
    match read_line(ptr, len) {
        Ok(line) => syscall::SyscallResult::success(u64::from(crate::alpha_cmd::acc_auth(&line))),
        Err(e) => crate::syscall_error(e),
    }
}

pub fn sc_acc_pass_change(ptr: u64, len: u64) -> syscall::SyscallResult {
    if len > 1024 {
        return crate::syscall_error(syscall::EINVAL);
    }
    match read_line(ptr, len) {
        Ok(line) => syscall::SyscallResult::success(u64::from(crate::alpha_cmd::acc_change(&line))),
        Err(e) => crate::syscall_error(e),
    }
}

pub fn sc_acc_command(
    cmd_ptr: u64,
    cmd_len: u64,
    out_ptr: u64,
    out_cap: u64,
) -> syscall::SyscallResult {
    if cmd_len > 4096 || out_cap > 65536 {
        return crate::syscall_error(syscall::EINVAL);
    }
    let line = match read_line(cmd_ptr, cmd_len) {
        Ok(l) => l,
        Err(e) => return crate::syscall_error(e),
    };
    let result = crate::alpha_cmd::dispatch(&line);
    let text = match result {
        Ok(out) => out,
        Err(e) => alloc::format!("ERR: {}", e),
    };
    match crate::sc_copy_to_user(out_ptr, out_cap, text.as_bytes()) {
        Ok(n) => syscall::SyscallResult::success(n),
        Err(e) => crate::syscall_error(e),
    }
}

// ---- M14 kernel graphics/pointer stats -----------------------------------
static GFX_FILLS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static GFX_BLITS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static GFX_PRESENTS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static GFX_CURSOR_X: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static GFX_CURSOR_Y: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static GFX_CURSOR_VISIBLE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

#[repr(C)]
struct GfxStats {
    width: u64,
    height: u64,
    pitch: u64,
    fills: u64,
    blits: u64,
    presents: u64,
    mouse_packets: u64,
    mouse_irqs: u64,
    key_irqs: u64,
    cursor_x: u64,
    cursor_y: u64,
    cursor_visible: u64,
}

#[repr(C)]
struct GfxMouseInfo {
    ready: u64,
    packets: u64,
    buttons: u64,
    irqs: u64,
}

fn copy_struct<T>(dst: u64, value: &T) -> syscall::SyscallResult {
    let bytes = unsafe {
        core::slice::from_raw_parts(
            core::ptr::addr_of!(*value).cast::<u8>(),
            core::mem::size_of::<T>(),
        )
    };
    match crate::sc_copy_to_user(dst, core::mem::size_of::<T>() as u64, bytes) {
        Ok(_) => syscall::SyscallResult::success(0),
        Err(e) => crate::syscall_error(e),
    }
}

pub fn sc_gfx_present(ptr: u64, x: u64, y: u64, w: u64, h: u64) -> syscall::SyscallResult {
    let res = sc_acc_fb_blit(ptr, x, y, w, h);
    if res.value == 0 && res.error == 0 {
        GFX_PRESENTS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    }
    res
}

pub fn sc_gfx_stats(ptr: u64) -> syscall::SyscallResult {
    use core::sync::atomic::Ordering;
    let (_, width, height, pitch, _) = match framebuffer_params() {
        Some(p) => p,
        None => return crate::syscall_error(syscall::ENODEV),
    };
    let stats = GfxStats {
        width: width as u64,
        height: height as u64,
        pitch: pitch as u64,
        fills: GFX_FILLS.load(Ordering::Relaxed),
        blits: GFX_BLITS.load(Ordering::Relaxed),
        presents: GFX_PRESENTS.load(Ordering::Relaxed),
        mouse_packets: crate::ps2_mouse::MOUSE_PACKETS.load(Ordering::Relaxed),
        mouse_irqs: crate::interrupts::mouse_irq_count(),
        key_irqs: crate::interrupts::keyboard_irq_count(),
        cursor_x: GFX_CURSOR_X.load(Ordering::Relaxed),
        cursor_y: GFX_CURSOR_Y.load(Ordering::Relaxed),
        cursor_visible: GFX_CURSOR_VISIBLE.load(Ordering::Relaxed),
    };
    copy_struct(ptr, &stats)
}

pub fn sc_gfx_mouse_info(ptr: u64) -> syscall::SyscallResult {
    use core::sync::atomic::Ordering;
    let info = GfxMouseInfo {
        ready: u64::from(crate::ps2_mouse::is_ready()),
        packets: crate::ps2_mouse::MOUSE_PACKETS.load(Ordering::Relaxed),
        buttons: u64::from(crate::ps2_mouse::MOUSE_BUTTONS.load(Ordering::Relaxed)),
        irqs: crate::interrupts::mouse_irq_count(),
    };
    copy_struct(ptr, &info)
}

pub fn sc_gfx_set_cursor(x: u64, y: u64, visible: u64) -> syscall::SyscallResult {
    use core::sync::atomic::Ordering;
    GFX_CURSOR_X.store(x, Ordering::Relaxed);
    GFX_CURSOR_Y.store(y, Ordering::Relaxed);
    GFX_CURSOR_VISIBLE.store(visible, Ordering::Relaxed);
    syscall::SyscallResult::success(0)
}
