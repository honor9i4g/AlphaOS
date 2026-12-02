pub const HIBERFIL_HEADER_SIZE: u64 = 4096;

pub fn hiberfil_indicates_hibernation(
    file_size: u64,
    header_bytes_read: usize,
    signature: &[u8; 4],
) -> bool {
    file_size < HIBERFIL_HEADER_SIZE
        || header_bytes_read < HIBERFIL_HEADER_SIZE as usize
        || signature == b"hibr"
        || signature == b"HIBR"
}
