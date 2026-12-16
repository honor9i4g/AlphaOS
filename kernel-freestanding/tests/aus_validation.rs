extern crate alloc;

#[path = "../src/aus.rs"]
mod aus;
#[path = "../src/sha256.rs"]
mod sha256;
use sha256::{hex, sha256};

#[test]
fn sha256_known_vectors() {
    let empty = sha256(b"");
    assert_eq!(&hex(&empty), b"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    let abc = sha256(b"abc");
    assert_eq!(&hex(&abc), b"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
}

#[test]
fn aus_parses_directives() {
    let text = "# comment\nSERVER https://alphaos-update.pages.dev\nMANIFEST /latest.json\nFILE /bin/sh ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\nREBOOT true\n";
    let script = aus::Script::parse(text).unwrap();
    assert_eq!(script.count, 4);
}

#[test]
fn aus_parses_chunked_parts() {
    let h = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let text = alloc::format!("PART /boot/kernel 0 {}\nPART /boot/kernel 1 {}\n", h, h);
    let script = aus::Script::parse(&text).unwrap();
    assert_eq!(script.count, 2);
}

#[test]
fn aus_rejects_malformed_input() {
    assert!(aus::Script::parse("UNKNOWN x").is_err());
    assert!(aus::Script::parse("FILE /bin/sh short").is_err());
    assert!(aus::Script::parse("REBOOT maybe").is_err());
    assert!(aus::Script::parse("   ").is_err());
}
