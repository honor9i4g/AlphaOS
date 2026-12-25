//! `.alphx` userspace app format (ALPHX v2: 64-byte header + ELF64 payload).
//!
//! v1 wrapped a flat binary with a fixed entry address. v2 carries a complete
//! freestanding ELF64 image so the kernel's existing validated ELF loader maps
//! `PT_LOAD` segments into a private ring-3 address space.

use alphaos_syscall_abi as syscall;

pub const ALPHX_HEADER_SIZE: usize = 64;
pub const ALPHX_MAGIC: &[u8; 5] = b"ALPHX";
pub const ALPHX_VERSION: u32 = 2;
/// Embedded C ACC terminal app, built by tools/build_acc_alphx.ps1.
pub const ACC_ALPHX: &[u8] = include_bytes!("../../apps/acc/acc.alphx");
/// Embedded C GUI1 desktop subsystem, built by tools/build_gui1.ps1.
pub const GUI1_ALPHX: &[u8] = include_bytes!("../../apps/gui1/gui1.alphx");

pub fn payload(image: &[u8]) -> Result<&[u8], u64> {
    if image.len() < ALPHX_HEADER_SIZE {
        return Err(syscall::ENOEXEC);
    }
    if &image[..5] != ALPHX_MAGIC {
        return Err(syscall::ENOEXEC);
    }
    let version = u32::from_le_bytes([
        image[8], image[9], image[10], image[11],
    ]);
    if version != ALPHX_VERSION {
        return Err(syscall::ENOEXEC);
    }
    let len = u64::from_le_bytes([
        image[32], image[33], image[34], image[35],
        image[36], image[37], image[38], image[39],
    ]) as usize;
    let end = ALPHX_HEADER_SIZE.checked_add(len).ok_or(syscall::ENOEXEC)?;
    if end > image.len() || len < 64 {
        return Err(syscall::ENOEXEC);
    }
    Ok(&image[ALPHX_HEADER_SIZE..end])
}
