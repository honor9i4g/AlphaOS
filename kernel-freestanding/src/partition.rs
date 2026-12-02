const SECTOR_SIZE: usize = 512;
const GPT_ENTRY_LIMIT: u32 = 4096;
const GPT_ENTRY_SIZE_LIMIT: u32 = 4096;
const GPT_ENTRY_BYTES_LIMIT: u64 = 16 * 1024 * 1024;
const GPT_BASIC_DATA_GUID: [u8; 16] = [
    0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0x39, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Partition {
    pub start_lba: u64,
    pub sector_count: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    ReadFailure,
    InvalidTable,
    InvalidPartitionBounds,
}

pub fn find_ntfs_partition<F>(
    disk_sectors: u64,
    mut read_sector: F,
) -> Result<Option<Partition>, Error>
where
    F: FnMut(u64, &mut [u8; SECTOR_SIZE]) -> bool,
{
    if disk_sectors == 0 {
        return Err(Error::InvalidPartitionBounds);
    }

    let mut mbr = [0u8; SECTOR_SIZE];
    if !read_sector(0, &mut mbr) {
        return Err(Error::ReadFailure);
    }

    if is_ntfs_boot_sector(&mbr, disk_sectors) {
        return Ok(Some(Partition {
            start_lba: 0,
            sector_count: read_u64(&mbr, 0x28),
        }));
    }
    if mbr[510..512] != [0x55, 0xAA] {
        return Ok(None);
    }

    let mut protective_gpt = false;
    for index in 0..4 {
        let entry = &mbr[446 + index * 16..446 + (index + 1) * 16];
        let partition_type = entry[4];
        if partition_type == 0 {
            continue;
        }

        let start_lba = u64::from(read_u32(entry, 8));
        let sector_count = u64::from(read_u32(entry, 12));
        if partition_type == 0xEE {
            protective_gpt = true;
            continue;
        }
        if partition_type != 0x07 {
            continue;
        }
        validate_partition_bounds(start_lba, sector_count, disk_sectors)?;
        let mut boot_sector = [0u8; SECTOR_SIZE];
        if !read_sector(start_lba, &mut boot_sector) {
            return Err(Error::ReadFailure);
        }
        if is_ntfs_boot_sector(&boot_sector, sector_count) {
            return Ok(Some(Partition {
                start_lba,
                sector_count,
            }));
        }
    }

    if protective_gpt {
        return find_gpt_ntfs_partition(disk_sectors, &mut read_sector);
    }
    Ok(None)
}

fn find_gpt_ntfs_partition<F>(
    disk_sectors: u64,
    read_sector: &mut F,
) -> Result<Option<Partition>, Error>
where
    F: FnMut(u64, &mut [u8; SECTOR_SIZE]) -> bool,
{
    let mut header = [0u8; SECTOR_SIZE];
    if !read_sector(1, &mut header) {
        return Err(Error::ReadFailure);
    }
    if &header[..8] != b"EFI PART" {
        return Err(Error::InvalidTable);
    }

    let header_size = read_u32(&header, 12) as usize;
    let expected_header_crc = read_u32(&header, 16);
    let current_lba = read_u64(&header, 24);
    let backup_lba = read_u64(&header, 32);
    let first_usable_lba = read_u64(&header, 40);
    let last_usable_lba = read_u64(&header, 48);
    let entries_lba = read_u64(&header, 72);
    let entry_count = read_u32(&header, 80);
    let entry_size = read_u32(&header, 84);
    let expected_entries_crc = read_u32(&header, 88);

    if !(92..=SECTOR_SIZE).contains(&header_size)
        || current_lba != 1
        || backup_lba >= disk_sectors
        || backup_lba == current_lba
        || first_usable_lba > last_usable_lba
        || last_usable_lba >= disk_sectors
        || entry_count == 0
        || entry_count > GPT_ENTRY_LIMIT
        || entry_size < 128
        || entry_size > GPT_ENTRY_SIZE_LIMIT
        || entry_size % 8 != 0
    {
        return Err(Error::InvalidTable);
    }
    let entries_bytes = u64::from(entry_count)
        .checked_mul(u64::from(entry_size))
        .ok_or(Error::InvalidTable)?;
    if entries_bytes > GPT_ENTRY_BYTES_LIMIT {
        return Err(Error::InvalidTable);
    }
    let entry_sectors = entries_bytes
        .checked_add((SECTOR_SIZE - 1) as u64)
        .ok_or(Error::InvalidTable)?
        / SECTOR_SIZE as u64;
    let entries_end = entries_lba
        .checked_add(entry_sectors)
        .ok_or(Error::InvalidTable)?;
    if entries_lba < 2 || entries_end > first_usable_lba || entries_end > disk_sectors {
        return Err(Error::InvalidTable);
    }

    let mut header_for_crc = header;
    header_for_crc[16..20].fill(0);
    if crc32(&header_for_crc[..header_size]) != expected_header_crc {
        return Err(Error::InvalidTable);
    }
    if crc32_gpt_entries(entries_lba, entries_bytes, read_sector)? != expected_entries_crc {
        return Err(Error::InvalidTable);
    }

    for index in 0..entry_count {
        let entry_offset = u64::from(index) * u64::from(entry_size);
        let mut entry = [0u8; 48];
        read_gpt_entry_prefix(entries_lba, entry_offset, &mut entry, read_sector)?;
        if entry[..16] != GPT_BASIC_DATA_GUID {
            continue;
        }

        let start_lba = read_u64(&entry, 32);
        let end_lba = read_u64(&entry, 40);
        let sector_count = end_lba
            .checked_sub(start_lba)
            .and_then(|length| length.checked_add(1))
            .ok_or(Error::InvalidPartitionBounds)?;
        validate_partition_bounds(start_lba, sector_count, disk_sectors)?;
        if start_lba < first_usable_lba || end_lba > last_usable_lba {
            return Err(Error::InvalidPartitionBounds);
        }

        let mut boot_sector = [0u8; SECTOR_SIZE];
        if !read_sector(start_lba, &mut boot_sector) {
            return Err(Error::ReadFailure);
        }
        if is_ntfs_boot_sector(&boot_sector, sector_count) {
            return Ok(Some(Partition {
                start_lba,
                sector_count,
            }));
        }
    }

    Ok(None)
}

fn read_gpt_entry_prefix<F>(
    entries_lba: u64,
    byte_offset: u64,
    output: &mut [u8; 48],
    read_sector: &mut F,
) -> Result<(), Error>
where
    F: FnMut(u64, &mut [u8; SECTOR_SIZE]) -> bool,
{
    let lba = entries_lba
        .checked_add(byte_offset / SECTOR_SIZE as u64)
        .ok_or(Error::InvalidTable)?;
    let offset = (byte_offset % SECTOR_SIZE as u64) as usize;
    let mut sector = [0u8; SECTOR_SIZE];
    if !read_sector(lba, &mut sector) {
        return Err(Error::ReadFailure);
    }

    let first_length = core::cmp::min(output.len(), SECTOR_SIZE - offset);
    output[..first_length].copy_from_slice(&sector[offset..offset + first_length]);
    if first_length < output.len() {
        let remaining_length = output.len() - first_length;
        let next_lba = lba.checked_add(1).ok_or(Error::InvalidTable)?;
        if !read_sector(next_lba, &mut sector) {
            return Err(Error::ReadFailure);
        }
        output[first_length..].copy_from_slice(&sector[..remaining_length]);
    }
    Ok(())
}

fn crc32_gpt_entries<F>(
    entries_lba: u64,
    entries_bytes: u64,
    read_sector: &mut F,
) -> Result<u32, Error>
where
    F: FnMut(u64, &mut [u8; SECTOR_SIZE]) -> bool,
{
    let mut crc = !0u32;
    let mut consumed = 0u64;
    let mut sector = [0u8; SECTOR_SIZE];
    while consumed < entries_bytes {
        let lba = entries_lba
            .checked_add(consumed / SECTOR_SIZE as u64)
            .ok_or(Error::InvalidTable)?;
        if !read_sector(lba, &mut sector) {
            return Err(Error::ReadFailure);
        }
        let length = core::cmp::min(SECTOR_SIZE as u64, entries_bytes - consumed) as usize;
        crc = crc32_update(crc, &sector[..length]);
        consumed += length as u64;
    }
    Ok(!crc)
}

fn validate_partition_bounds(
    start_lba: u64,
    sector_count: u64,
    disk_sectors: u64,
) -> Result<(), Error> {
    let end_lba = start_lba
        .checked_add(sector_count)
        .ok_or(Error::InvalidPartitionBounds)?;
    if sector_count == 0 || end_lba > disk_sectors {
        return Err(Error::InvalidPartitionBounds);
    }
    Ok(())
}

fn is_ntfs_boot_sector(sector: &[u8; SECTOR_SIZE], partition_sectors: u64) -> bool {
    if &sector[3..11] != b"NTFS    "
        || read_u16(sector, 11) as usize != SECTOR_SIZE
        || sector[13] == 0
        || !sector[13].is_power_of_two()
        || sector[13] > 128
        || sector[510..512] != [0x55, 0xAA]
    {
        return false;
    }
    let volume_sectors = read_u64(sector, 0x28);
    volume_sectors != 0 && volume_sectors <= partition_sectors
}

fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
        bytes[offset + 4],
        bytes[offset + 5],
        bytes[offset + 6],
        bytes[offset + 7],
    ])
}

fn crc32(bytes: &[u8]) -> u32 {
    !crc32_update(!0u32, bytes)
}

fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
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
    crc
}
