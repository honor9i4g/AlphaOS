#[path = "../src/partition.rs"]
mod partition;

const SECTOR_SIZE: usize = 512;
const BASIC_DATA_GUID: [u8; 16] = [
    0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0x39, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7,
];

fn ntfs_boot_sector(volume_sectors: u64) -> [u8; SECTOR_SIZE] {
    let mut sector = [0u8; SECTOR_SIZE];
    sector[3..11].copy_from_slice(b"NTFS    ");
    sector[11..13].copy_from_slice(&512u16.to_le_bytes());
    sector[13] = 8;
    sector[0x28..0x30].copy_from_slice(&volume_sectors.to_le_bytes());
    sector[510..512].copy_from_slice(&[0x55, 0xAA]);
    sector
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn gpt_disk() -> Vec<[u8; SECTOR_SIZE]> {
    let mut disk = vec![[0u8; SECTOR_SIZE]; 128];
    disk[34] = ntfs_boot_sector(67);

    let mut entries = [0u8; SECTOR_SIZE];
    entries[..16].copy_from_slice(&BASIC_DATA_GUID);
    entries[32..40].copy_from_slice(&34u64.to_le_bytes());
    entries[40..48].copy_from_slice(&100u64.to_le_bytes());
    let entries_crc = crc32(&entries);
    disk[2] = entries;

    disk[0][446 + 4] = 0xEE;
    disk[0][446 + 8..446 + 12].copy_from_slice(&1u32.to_le_bytes());
    disk[0][446 + 12..446 + 16].copy_from_slice(&127u32.to_le_bytes());
    disk[0][510..512].copy_from_slice(&[0x55, 0xAA]);

    let mut header = [0u8; SECTOR_SIZE];
    header[..8].copy_from_slice(b"EFI PART");
    header[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
    header[12..16].copy_from_slice(&92u32.to_le_bytes());
    header[24..32].copy_from_slice(&1u64.to_le_bytes());
    header[32..40].copy_from_slice(&127u64.to_le_bytes());
    header[40..48].copy_from_slice(&34u64.to_le_bytes());
    header[48..56].copy_from_slice(&126u64.to_le_bytes());
    header[72..80].copy_from_slice(&2u64.to_le_bytes());
    header[80..84].copy_from_slice(&4u32.to_le_bytes());
    header[84..88].copy_from_slice(&128u32.to_le_bytes());
    header[88..92].copy_from_slice(&entries_crc.to_le_bytes());
    let header_crc = crc32(&header[..92]);
    header[16..20].copy_from_slice(&header_crc.to_le_bytes());
    disk[1] = header;
    disk
}

fn gpt_disk_with_crossing_entry() -> Vec<[u8; SECTOR_SIZE]> {
    let mut disk = vec![[0u8; SECTOR_SIZE]; 128];
    disk[34] = ntfs_boot_sector(67);
    let mut entries = vec![0u8; 5 * 136];
    let entry_offset = 4 * 136;
    entries[entry_offset..entry_offset + 16].copy_from_slice(&BASIC_DATA_GUID);
    entries[entry_offset + 32..entry_offset + 40].copy_from_slice(&34u64.to_le_bytes());
    entries[entry_offset + 40..entry_offset + 48].copy_from_slice(&100u64.to_le_bytes());
    let entries_crc = crc32(&entries);
    for (index, chunk) in entries.chunks(SECTOR_SIZE).enumerate() {
        disk[2 + index][..chunk.len()].copy_from_slice(chunk);
    }

    disk[0][446 + 4] = 0xEE;
    disk[0][446 + 8..446 + 12].copy_from_slice(&1u32.to_le_bytes());
    disk[0][446 + 12..446 + 16].copy_from_slice(&127u32.to_le_bytes());
    disk[0][510..512].copy_from_slice(&[0x55, 0xAA]);

    let mut header = [0u8; SECTOR_SIZE];
    header[..8].copy_from_slice(b"EFI PART");
    header[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
    header[12..16].copy_from_slice(&92u32.to_le_bytes());
    header[24..32].copy_from_slice(&1u64.to_le_bytes());
    header[32..40].copy_from_slice(&127u64.to_le_bytes());
    header[40..48].copy_from_slice(&34u64.to_le_bytes());
    header[48..56].copy_from_slice(&126u64.to_le_bytes());
    header[72..80].copy_from_slice(&2u64.to_le_bytes());
    header[80..84].copy_from_slice(&5u32.to_le_bytes());
    header[84..88].copy_from_slice(&136u32.to_le_bytes());
    header[88..92].copy_from_slice(&entries_crc.to_le_bytes());
    let header_crc = crc32(&header[..92]);
    header[16..20].copy_from_slice(&header_crc.to_le_bytes());
    disk[1] = header;
    disk
}

#[test]
fn detects_a_raw_ntfs_volume_without_a_partition_table() {
    let mut disk = vec![[0u8; SECTOR_SIZE]; 128];
    disk[0] = ntfs_boot_sector(128);

    let partition = partition::find_ntfs_partition(128, |lba, sector| {
        *sector = disk[lba as usize];
        true
    })
    .unwrap()
    .unwrap();
    assert_eq!(partition.start_lba, 0);
    assert_eq!(partition.sector_count, 128);
}

#[test]
fn detects_ntfs_in_an_mbr_partition() {
    let mut disk = vec![[0u8; SECTOR_SIZE]; 128];
    disk[0][446 + 4] = 0x07;
    disk[0][446 + 8..446 + 12].copy_from_slice(&8u32.to_le_bytes());
    disk[0][446 + 12..446 + 16].copy_from_slice(&80u32.to_le_bytes());
    disk[0][510..512].copy_from_slice(&[0x55, 0xAA]);
    disk[8] = ntfs_boot_sector(80);

    let partition = partition::find_ntfs_partition(128, |lba, sector| {
        *sector = disk[lba as usize];
        true
    })
    .unwrap()
    .unwrap();
    assert_eq!(partition.start_lba, 8);
    assert_eq!(partition.sector_count, 80);
}

#[test]
fn validates_gpt_checksums_before_accepting_a_partition() {
    let mut disk = gpt_disk();
    let partition = partition::find_ntfs_partition(128, |lba, sector| {
        *sector = disk[lba as usize];
        true
    })
    .unwrap()
    .unwrap();
    assert_eq!(partition.start_lba, 34);
    assert_eq!(partition.sector_count, 67);

    disk[2][48] ^= 0x80;
    assert_eq!(
        partition::find_ntfs_partition(128, |lba, sector| {
            *sector = disk[lba as usize];
            true
        }),
        Err(partition::Error::InvalidTable)
    );
}

#[test]
fn reads_gpt_entries_that_cross_sector_boundaries() {
    let disk = gpt_disk_with_crossing_entry();
    let partition = partition::find_ntfs_partition(128, |lba, sector| {
        *sector = disk[lba as usize];
        true
    })
    .unwrap()
    .unwrap();
    assert_eq!(partition.start_lba, 34);
    assert_eq!(partition.sector_count, 67);
}

#[test]
fn rejects_mbr_partitions_outside_the_disk() {
    let mut disk = vec![[0u8; SECTOR_SIZE]; 128];
    disk[0][446 + 4] = 0x07;
    disk[0][446 + 8..446 + 12].copy_from_slice(&120u32.to_le_bytes());
    disk[0][446 + 12..446 + 16].copy_from_slice(&16u32.to_le_bytes());
    disk[0][510..512].copy_from_slice(&[0x55, 0xAA]);

    assert_eq!(
        partition::find_ntfs_partition(128, |lba, sector| {
            *sector = disk[lba as usize];
            true
        }),
        Err(partition::Error::InvalidPartitionBounds)
    );
}
