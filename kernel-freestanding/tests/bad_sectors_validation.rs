#[path = "../src/bad_sectors.rs"]
mod bad_sectors;

#[test]
fn translate_returns_original_lba_before_remap() {
    bad_sectors::init(1000, 100);
    assert_eq!(bad_sectors::translate(42), 42);
}

#[test]
fn retired_lba_maps_to_a_spare_and_survives_other_lbas() {
    bad_sectors::init(1000, 100);
    let spare = bad_sectors::retire(42).expect("spare should be available");
    assert!(spare >= 1000 && spare < 1100 - 4);
    assert_eq!(bad_sectors::translate(42), spare);
    assert_eq!(bad_sectors::translate(43), 43);
    assert_eq!(bad_sectors::remap_count(), 1);
}

#[test]
fn spare_region_is_exhausted_safely() {
    bad_sectors::init(1000, 8); // 8 sectors, 4 reserved for the table => 4 spares
    for lba in 10..14 {
        assert!(bad_sectors::retire(lba).is_some());
    }
    assert!(bad_sectors::retire(99).is_none());
    assert_eq!(bad_sectors::remap_count(), 4);
}
