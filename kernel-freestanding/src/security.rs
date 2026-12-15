//! M12 security helpers: pure, host-testable validation primitives.
//!
//! The kernel path uses these to enforce the user/kernel boundary, path
//! authority, and handle ownership. They are deliberately dependency-free so
//! the same logic runs in QEMU and in host-side negative tests.

pub const MAX_PATH: usize = 128;
pub const MAX_HANDLE_SLOT: u32 = 0xFFFF;

pub const HK_PIPE_R: u32 = 0x10;
pub const HK_PIPE_W: u32 = 0x11;
pub const HK_CHANNEL: u32 = 0x20;
pub const HK_SOCKET: u32 = 0x30;
pub const HK_FILE: u32 = 0x40;

/// Overflow-safe user range check. Returns the exclusive end on success.
pub fn checked_range(address: u64, length: u64, low: u64, high: u64) -> Option<u64> {
    if length == 0 {
        return (address >= low && address <= high).then_some(address);
    }
    let end = address.checked_add(length)?;
    if address < low || end > high || end < address {
        return None;
    }
    Some(end)
}

/// Decode a handle into (kind, slot). Rejects out-of-range slots and unknown
/// kinds so a forged handle cannot index unrelated kernel tables.
pub fn decode_handle(handle: u64, max_slot: u32) -> Option<(u32, u32)> {
    let kind = (handle >> 32) as u32;
    let slot = (handle & 0xFFFF_FFFF) as u32;
    if slot > max_slot.min(MAX_HANDLE_SLOT) {
        return None;
    }
    if !matches!(kind, HK_PIPE_R | HK_PIPE_W | HK_CHANNEL | HK_SOCKET | HK_FILE) {
        return None;
    }
    Some((kind, slot))
}

/// Owner check: owner 0 is shared/kernel-owned; otherwise it must match the
/// calling process id.
pub fn owner_allows(owner: u64, caller: u64) -> bool {
    owner == 0 || owner == caller
}

/// Normalize an absolute-or-relative path into a bounded buffer. Rejects
/// traversal (`..`), NUL bytes, empty components, and paths that would
/// overflow the output. Returns the written length.
pub fn normalize_path(path: &[u8], cwd: &[u8]) -> Option<([u8; MAX_PATH], usize)> {
    if path.is_empty() || path.len() > 256 || cwd.len() > MAX_PATH {
        return None;
    }
    let mut joined = [0u8; 384];
    let mut jlen = 0usize;
    let base: &[u8] = if path.first() == Some(&b'/') { b"" } else { cwd };
    for &b in base.iter().chain(b"/".iter()).chain(path.iter()) {
        if jlen >= joined.len() {
            return None;
        }
        joined[jlen] = b;
        jlen += 1;
    }

    let mut parts: [[u8; 64]; 16] = [[0; 64]; 16];
    let mut lens = [0usize; 16];
    let mut count = 0usize;
    let mut i = 0usize;
    while i < jlen {
        while i < jlen && joined[i] == b'/' { i += 1; }
        if i >= jlen { break; }
        let start = i;
        while i < jlen && joined[i] != b'/' { i += 1; }
        let seg = &joined[start..i];
        if seg.is_empty() || seg.len() > 64 || seg.contains(&0) {
            return None;
        }
        if seg == b".." || seg == b"." {
            return None; // path traversal is never permitted
        }
        if count >= parts.len() {
            return None;
        }
        parts[count][..seg.len()].copy_from_slice(seg);
        lens[count] = seg.len();
        count += 1;
    }
    if count == 0 {
        return None;
    }

    let mut out = [0u8; MAX_PATH];
    let mut len = 0usize;
    for idx in 0..count {
        let need = lens[idx] + 1;
        if len + need > out.len() {
            return None;
        }
        out[len] = b'/';
        len += 1;
        out[len..len + lens[idx]].copy_from_slice(&parts[idx][..lens[idx]]);
        len += lens[idx];
    }
    Some((out, len))
}
