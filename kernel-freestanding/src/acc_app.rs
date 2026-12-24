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
    for py in y..y.saturating_add(h) {
        for px in x..x.saturating_add(w) {
            crate::write_pixel(address, width, height, pitch, format, px, py, red, green, blue);
        }
    }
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
    if byte_len > 2 * 1024 * 1024 {
        return crate::syscall_error(syscall::EINVAL);
    }
    let pixels = match crate::sc_read_user(ptr, byte_len as u64) {
        Ok(p) => p,
        Err(e) => return crate::syscall_error(e),
    };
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
    let result = match crate::aos_catalog::dispatch(&line) {
        Some(custom) => custom,
        None => crate::alpha_cmd::dispatch(&line),
    };
    let text = match result {
        Ok(out) => out,
        Err(e) => alloc::format!("ERR: {}", e),
    };
    match crate::sc_copy_to_user(out_ptr, out_cap, text.as_bytes()) {
        Ok(n) => syscall::SyscallResult::success(n),
        Err(e) => crate::syscall_error(e),
    }
}
