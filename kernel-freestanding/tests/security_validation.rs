#[path = "../src/security.rs"]
mod security;
use security::*;

#[test]
fn checked_range_rejects_overflow() {
    assert_eq!(checked_range(u64::MAX - 4, 16, 0x4000_0000, u64::MAX), None);
}

#[test]
fn checked_range_rejects_out_of_bounds() {
    assert_eq!(checked_range(0x1000, 0x100, 0x4000_0000, 0x8000_0000), None);
    assert_eq!(checked_range(0x4000_0000, 0x1000, 0x4000_0000, 0x4000_1000), Some(0x4000_1000));
}

#[test]
fn decode_handle_rejects_forged_values() {
    assert_eq!(decode_handle(make(HK_FILE, 3), 15), Some((HK_FILE, 3)));
    assert_eq!(decode_handle(make(HK_FILE, 16), 15), None);
    assert_eq!(decode_handle(make(0x99, 1), 15), None);
}
fn make(kind: u32, slot: u32) -> u64 { ((kind as u64) << 32) | slot as u64 }

#[test]
fn owner_check_allows_shared_and_matching_only() {
    assert!(owner_allows(0, 7));
    assert!(owner_allows(7, 7));
    assert!(!owner_allows(8, 7));
}

#[test]
fn normalize_path_rejects_traversal() {
    assert!(normalize_path(b"/../../etc/passwd", b"/home/user").is_none());
    assert!(normalize_path(b"a/../../b", b"/home/user").is_none());
    assert!(normalize_path(b"a\0b", b"/").is_none());
}

#[test]
fn normalize_path_resolves_relative_against_cwd() {
    let (out, len) = normalize_path(b"apps/test.c", b"/home/user").unwrap();
    assert_eq!(&out[..len], b"/home/user/apps/test.c");
}

#[test]
fn normalize_path_bounds_output() {
    let long = [b'a'; 300];
    assert!(normalize_path(&long, b"/").is_none());
}
