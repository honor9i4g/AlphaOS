use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

const SECTOR_SIZE: usize = 512;
const IMG_PATH: &str = "../test_ntfs.img";

struct DiskImage {
    file: File,
}

impl DiskImage {
    fn open() -> std::io::Result<Self> {
        let file = File::open(IMG_PATH)?;
        Ok(DiskImage { file })
    }

    fn read_sector(&mut self, lba: u64, sector: &mut [u8; SECTOR_SIZE]) -> bool {
        let offset = lba
            .checked_mul(SECTOR_SIZE as u64)
            .expect("LBA overflow");
        if self.file.seek(SeekFrom::Start(offset)).is_err() {
            return false;
        }
        self.file.read_exact(sector).is_ok()
    }
}

fn is_ntfs_boot_sector(sector: &[u8; SECTOR_SIZE], partition_sectors: u64) -> bool {
    if &sector[3..11] != b"NTFS    "
        || u16::from_le_bytes([sector[0x0B], sector[0x0C]]) as usize != SECTOR_SIZE
        || sector[13] == 0
        || !sector[13].is_power_of_two()
        || sector[13] > 128
        || sector[510..512] != [0x55, 0xAA]
    {
        return false;
    }
    let volume_sectors = u64::from_le_bytes([
        sector[0x28], sector[0x29], sector[0x2A], sector[0x2B],
        sector[0x2C], sector[0x2D], sector[0x2E], sector[0x2F],
    ]);
    volume_sectors != 0 && volume_sectors <= partition_sectors
}

#[test]
fn validates_real_ntfs_boot_sector() {
    let mut disk = DiskImage::open().expect("failed to open test_ntfs.img");
    let mut sector = [0u8; SECTOR_SIZE];
    assert!(disk.read_sector(0, &mut sector), "failed to read sector 0");

    assert!(
        is_ntfs_boot_sector(&sector, 100 * 1024 * 1024 / SECTOR_SIZE as u64),
        "sector 0 is not a valid NTFS boot sector"
    );
    assert_eq!(&sector[3..11], b"NTFS    ");
    assert_eq!(sector[510..512], [0x55, 0xAA]);
}

#[test]
fn detects_ntfs_partition_on_real_image() {
    let mut disk = DiskImage::open().expect("failed to open test_ntfs.img");
    let disk_sectors = 100 * 1024 * 1024 / SECTOR_SIZE as u64;

    let mut mbr = [0u8; SECTOR_SIZE];
    assert!(disk.read_sector(0, &mut mbr), "failed to read MBR");

    // Check if sector 0 is itself an NTFS boot sector (no partition table)
    if is_ntfs_boot_sector(&mbr, disk_sectors) {
        let volume_sectors = u64::from_le_bytes([
            mbr[0x28], mbr[0x29], mbr[0x2A], mbr[0x2B],
            mbr[0x2C], mbr[0x2D], mbr[0x2E], mbr[0x2F],
        ]);
        assert!(volume_sectors != 0);
        assert!(volume_sectors <= disk_sectors);
        return;
    }

    // Otherwise check MBR partition entries for NTFS (type 0x07)
    let mut found_ntfs = false;
    for index in 0..4 {
        let entry = &mbr[446 + index * 16..446 + (index + 1) * 16];
        let partition_type = entry[4];
        if partition_type == 0x07 {
            let start_lba = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as u64;
            let sector_count = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]) as u64;
            let mut boot_sector = [0u8; SECTOR_SIZE];
            assert!(
                disk.read_sector(start_lba, &mut boot_sector),
                "failed to read boot sector at LBA {start_lba}"
            );
            assert!(
                is_ntfs_boot_sector(&boot_sector, sector_count),
                "partition at LBA {start_lba} is not a valid NTFS volume"
            );
            found_ntfs = true;
        }
    }
    assert!(found_ntfs, "no NTFS partition found in test_ntfs.img");
}

#[test]
fn reads_ntfs_volume_metadata_from_real_image() {
    let mut disk = DiskImage::open().expect("failed to open test_ntfs.img");
    let mut sector = [0u8; SECTOR_SIZE];
    assert!(disk.read_sector(0, &mut sector), "failed to read sector 0");

    assert!(
        is_ntfs_boot_sector(&sector, 100 * 1024 * 1024 / SECTOR_SIZE as u64),
        "test_ntfs.img does not contain a valid NTFS boot sector"
    );

    let bytes_per_sector = u16::from_le_bytes([sector[0x0B], sector[0x0C]]) as usize;
    let sectors_per_cluster = sector[13] as usize;
    let cluster_size = bytes_per_sector * sectors_per_cluster;
    let total_sectors = u64::from_le_bytes([
        sector[0x28], sector[0x29], sector[0x2A], sector[0x2B],
        sector[0x2C], sector[0x2D], sector[0x2E], sector[0x2F],
    ]);
    let mft_lcn = u64::from_le_bytes([
        sector[0x30], sector[0x31], sector[0x32], sector[0x33],
        sector[0x34], sector[0x35], sector[0x36], sector[0x37],
    ]);
    let mft_mirr_lcn = u64::from_le_bytes([
        sector[0x38], sector[0x39], sector[0x3A], sector[0x3B],
        sector[0x3C], sector[0x3D], sector[0x3E], sector[0x3F],
    ]);

    assert_eq!(bytes_per_sector, 512);
    assert!(sectors_per_cluster.is_power_of_two());
    assert!(cluster_size <= 64 * 1024);
    assert!(total_sectors > 0);
    let sectors_per_cluster_u64 = sectors_per_cluster as u64;
    assert!(mft_lcn < total_sectors / sectors_per_cluster_u64);
    assert!(mft_mirr_lcn < total_sectors / sectors_per_cluster_u64);
}
