extern crate alloc;
// The kernel module imports `viva_uefi_ntfs::block::BlockDevice`. Alias this
// test crate so the same source can be exercised on the host without linking
// the freestanding dependency.
extern crate self as viva_uefi_ntfs;

#[path = "../src/ntfs_journal.rs"]
mod ntfs_journal;

pub mod block {
    use alloc::vec;
    use alloc::vec::Vec;

    pub trait BlockDevice {
        fn sector_size(&self) -> usize;
        fn total_sectors(&self) -> u64;
        fn read_sectors(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), ()>;
        fn write_sectors(&mut self, lba: u64, buf: &[u8]) -> Result<(), ()>;
        fn flush(&mut self) -> Result<(), ()>;
    }

    #[derive(Clone)]
    pub struct MemBlockDevice {
        data: Vec<u8>,
        sector_size: usize,
    }

    impl MemBlockDevice {
        pub fn new(total_bytes: usize, sector_size: usize) -> Self {
            let aligned = (total_bytes + sector_size - 1) / sector_size * sector_size;
            Self {
                data: vec![0u8; aligned],
                sector_size,
            }
        }

        pub fn as_slice(&self) -> &[u8] {
            &self.data
        }
    }

    impl BlockDevice for MemBlockDevice {
        fn sector_size(&self) -> usize {
            self.sector_size
        }

        fn total_sectors(&self) -> u64 {
            (self.data.len() / self.sector_size) as u64
        }

        fn read_sectors(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
            let start = (lba as usize)
                .checked_mul(self.sector_size)
                .ok_or(())?;
            let end = start.checked_add(buf.len()).ok_or(())?;
            if buf.len() % self.sector_size != 0 || end > self.data.len() {
                return Err(());
            }
            buf.copy_from_slice(&self.data[start..end]);
            Ok(())
        }

        fn write_sectors(&mut self, lba: u64, buf: &[u8]) -> Result<(), ()> {
            let start = (lba as usize)
                .checked_mul(self.sector_size)
                .ok_or(())?;
            let end = start.checked_add(buf.len()).ok_or(())?;
            if buf.len() % self.sector_size != 0 || end > self.data.len() {
                return Err(());
            }
            self.data[start..end].copy_from_slice(buf);
            Ok(())
        }

        fn flush(&mut self) -> Result<(), ()> {
            Ok(())
        }
    }
}

#[path = "../src/ntfs_journal_writer.rs"]
mod ntfs_journal_writer;

const PAGE: usize = 4096;

fn restart_page(lsn: u64, clean: bool) -> [u8; PAGE] {
    let mut page = [0u8; PAGE];
    page[..4].copy_from_slice(b"RSTR");
    page[4..6].copy_from_slice(&(32u16).to_le_bytes());
    page[6..8].copy_from_slice(&(9u16).to_le_bytes());
    page[16..20].copy_from_slice(&(PAGE as u32).to_le_bytes());
    page[20..24].copy_from_slice(&(PAGE as u32).to_le_bytes());
    page[24..26].copy_from_slice(&(56u16).to_le_bytes());
    page[26..28].copy_from_slice(&(1u16).to_le_bytes());
    page[28..30].copy_from_slice(&(1u16).to_le_bytes());
    page[56..64].copy_from_slice(&lsn.to_le_bytes());
    page[64..66].copy_from_slice(&(1u16).to_le_bytes());
    page[70..72].copy_from_slice(&(if clean { 2u16 } else { 0u16 }).to_le_bytes());
    page[76..78].copy_from_slice(&(48u16 + 0xa0u16).to_le_bytes());
    page[78..80].copy_from_slice(&(48u16).to_le_bytes());
    page[32..34].copy_from_slice(&(0xA55Au16).to_le_bytes());
    for sector in 1..9 {
        let trailer = sector * 512 - 2;
        page[trailer..trailer + 2].copy_from_slice(&(0xA55Au16).to_le_bytes());
    }
    page
}

#[test]
fn accepts_a_clean_restart_page() {
    let page = restart_page(42, true);
    let parsed = ntfs_journal::parse_restart_page(&page).unwrap();
    assert_eq!(parsed.current_lsn, 42);
    assert!(parsed.volume_is_clean);
}

#[test]
fn rejects_a_broken_update_sequence_array() {
    let mut page = restart_page(1, true);
    page[510] = 0;
    assert_eq!(
        ntfs_journal::parse_restart_page(&page),
        Err(ntfs_journal::Error::InvalidFixup)
    );
}

#[test]
fn rejects_dirty_journals_until_replay_exists() {
    let first = restart_page(1, true);
    let second = restart_page(2, false);
    let mut log = [0u8; PAGE * 2];
    log[..PAGE].copy_from_slice(&first);
    log[PAGE..].copy_from_slice(&second);
    assert_eq!(
        ntfs_journal::select_clean_restart_page(&log),
        Err(ntfs_journal::Error::UnsupportedJournalState)
    );
}

#[test]
fn selects_the_newer_clean_restart_page() {
    let first = restart_page(1, true);
    let second = restart_page(2, true);
    let mut log = [0u8; PAGE * 2];
    log[..PAGE].copy_from_slice(&first);
    log[PAGE..].copy_from_slice(&second);
    assert_eq!(
        ntfs_journal::select_clean_restart_page(&log)
            .unwrap()
            .current_lsn,
        2
    );
}

#[test]
fn round_trips_a_client_transaction_record() {
    let client_data = [0x07, 0x00, 0x01, 0x02, 0x03];
    let fields = ntfs_journal::LogRecordFields {
        lsn: 0x1122_3344_5566_7788,
        previous_lsn: 0x0102_0304_0506_0708,
        undo_next_lsn: 0x8877_6655_4433_2211,
        client_id: *b"NTFS",
        transaction_id: 0x1234_5678,
        flags: 2,
        client_data: &client_data,
    };

    let encoded = ntfs_journal::encode_log_record(fields).unwrap();
    let parsed = ntfs_journal::parse_log_record(&encoded).unwrap();
    assert_eq!(parsed.lsn, fields.lsn);
    assert_eq!(parsed.previous_lsn, fields.previous_lsn);
    assert_eq!(parsed.undo_next_lsn, fields.undo_next_lsn);
    assert_eq!(parsed.client_id, fields.client_id);
    assert_eq!(parsed.transaction_id, fields.transaction_id);
    assert_eq!(parsed.flags, fields.flags);
    assert_eq!(parsed.client_data, client_data);
}

#[test]
fn rejects_truncated_transaction_records() {
    assert_eq!(
        ntfs_journal::parse_log_record(&[0; 0x2f]),
        Err(ntfs_journal::Error::TruncatedRecord)
    );

    let fields = ntfs_journal::LogRecordFields {
        lsn: 1,
        previous_lsn: 0,
        undo_next_lsn: 0,
        client_id: *b"NTFS",
        transaction_id: 1,
        flags: 0,
        client_data: &[1, 2, 3],
    };
    let mut encoded = ntfs_journal::encode_log_record(fields).unwrap();
    encoded.pop();
    assert_eq!(
        ntfs_journal::parse_log_record(&encoded),
        Err(ntfs_journal::Error::TruncatedRecord)
    );
}

#[test]
fn rejects_non_client_lfs_records() {
    let fields = ntfs_journal::LogRecordFields {
        lsn: 1,
        previous_lsn: 0,
        undo_next_lsn: 0,
        client_id: *b"NTFS",
        transaction_id: 1,
        flags: 0,
        client_data: &[],
    };
    let mut encoded = ntfs_journal::encode_log_record(fields).unwrap();
    encoded[32..36].copy_from_slice(&2u32.to_le_bytes());
    assert_eq!(
        ntfs_journal::parse_log_record(&encoded),
        Err(ntfs_journal::Error::InvalidRecordType)
    );
}

#[test]
fn round_trips_a_record_page_with_multi_sector_fixups() {
    let fields = ntfs_journal::LogRecordFields {
        lsn: 0x1234_5678,
        previous_lsn: 0x1122,
        undo_next_lsn: 0,
        client_id: *b"NTFS",
        transaction_id: 7,
        flags: 0,
        client_data: &[0xA5; 600],
    };
    let record = ntfs_journal::encode_log_record(fields).unwrap();
    let page = ntfs_journal::encode_log_record_page(&record, 0xA55A).unwrap();

    assert_eq!(&page[..4], b"RCRD");
    assert_eq!(
        ntfs_journal::parse_log_record_page(&page),
        Ok(ntfs_journal::LogRecordPage {
            lsn: fields.lsn,
            record,
        })
    );
}

#[test]
fn rejects_record_pages_with_bad_fixups_or_multiple_pages() {
    let fields = ntfs_journal::LogRecordFields {
        lsn: 1,
        previous_lsn: 0,
        undo_next_lsn: 0,
        client_id: *b"NTFS",
        transaction_id: 1,
        flags: 0,
        client_data: &[1, 2, 3],
    };
    let record = ntfs_journal::encode_log_record(fields).unwrap();
    let mut page = ntfs_journal::encode_log_record_page(&record, 0xA55A).unwrap();

    page[510] = 0;
    assert_eq!(
        ntfs_journal::parse_log_record_page(&page),
        Err(ntfs_journal::Error::InvalidFixup)
    );

    let mut page = ntfs_journal::encode_log_record_page(&record, 0xA55A).unwrap();
    page[20..22].copy_from_slice(&2u16.to_le_bytes());
    assert_eq!(
        ntfs_journal::parse_log_record_page(&page),
        Err(ntfs_journal::Error::InvalidRecordPage)
    );

    let multi_page_record =
        ntfs_journal::encode_log_record(ntfs_journal::LogRecordFields { flags: 1, ..fields })
            .unwrap();
    assert_eq!(
        ntfs_journal::encode_log_record_page(&multi_page_record, 0xA55A),
        Err(ntfs_journal::Error::InvalidRecordPage)
    );
}
