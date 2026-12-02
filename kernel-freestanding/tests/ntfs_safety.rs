#[path = "../src/ntfs_safety.rs"]
mod ntfs_safety;

#[test]
fn refuses_hibernation_signatures() {
    for signature in [*b"hibr", *b"HIBR"] {
        assert!(ntfs_safety::hiberfil_indicates_hibernation(
            ntfs_safety::HIBERFIL_HEADER_SIZE,
            ntfs_safety::HIBERFIL_HEADER_SIZE as usize,
            &signature,
        ));
    }
}

#[test]
fn refuses_incomplete_hibernation_headers() {
    let signature = *b"NOPE";
    assert!(ntfs_safety::hiberfil_indicates_hibernation(
        ntfs_safety::HIBERFIL_HEADER_SIZE - 1,
        ntfs_safety::HIBERFIL_HEADER_SIZE as usize,
        &signature,
    ));
    assert!(ntfs_safety::hiberfil_indicates_hibernation(
        ntfs_safety::HIBERFIL_HEADER_SIZE,
        ntfs_safety::HIBERFIL_HEADER_SIZE as usize - 1,
        &signature,
    ));
}

#[test]
fn accepts_a_complete_non_hibernated_header() {
    let signature = *b"NOPE";
    assert!(!ntfs_safety::hiberfil_indicates_hibernation(
        ntfs_safety::HIBERFIL_HEADER_SIZE,
        ntfs_safety::HIBERFIL_HEADER_SIZE as usize,
        &signature,
    ));
}
