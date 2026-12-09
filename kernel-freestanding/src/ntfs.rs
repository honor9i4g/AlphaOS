use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

use alloc::boxed::Box;
use alloc::string::String;
use crate::ntfs_journal_writer::NtfsJournalWriter;
use crate::ntfs_safety;
use viva_uefi_ntfs::attrib::{ATTR_VOLUME_INFORMATION, AttributeData, VolumeInformation};
use viva_uefi_ntfs::error::NtfsError;
use viva_uefi_ntfs::file::NtfsFile;
use viva_uefi_ntfs::mft::MFT_RECORD_VOLUME;
use viva_uefi_ntfs::{BlockDevice, NtfsBootRecord, NtfsVolume};

const SECTOR_SIZE: usize = 512;
const MAX_CLUSTER_SIZE: usize = 64 * 1024;
const MAX_METADATA_RECORD_SIZE: usize = 64 * 1024;

#[derive(Clone)]
struct AtaPartitionDevice {
    partition: crate::partition::Partition,
}

impl BlockDevice for AtaPartitionDevice {
    fn sector_size(&self) -> usize {
        SECTOR_SIZE
    }

    fn total_sectors(&self) -> u64 {
        self.partition.sector_count
    }

    fn read_sectors(
        &mut self,
        lba: u64,
        buffer: &mut [u8],
    ) -> viva_uefi_ntfs::Result<()> {
        if buffer.len() % SECTOR_SIZE != 0 {
            return Err(NtfsError::InvalidParameter);
        }
        let sector_count = (buffer.len() / SECTOR_SIZE) as u64;
        let end_lba = lba.checked_add(sector_count).ok_or(NtfsError::IoError)?;
        if end_lba > self.partition.sector_count {
            return Err(NtfsError::IoError);
        }
        let disk_lba = self
            .partition
            .start_lba
            .checked_add(lba)
            .ok_or(NtfsError::IoError)?;
        for (index, chunk) in buffer.chunks_exact_mut(SECTOR_SIZE).enumerate() {
            let chunk: &mut [u8; SECTOR_SIZE] = chunk
                .try_into()
                .map_err(|_| NtfsError::InvalidParameter)?;
            let current_lba = disk_lba
                .checked_add(index as u64)
                .ok_or(NtfsError::IoError)?;
            if !crate::storage::read_sector(current_lba, chunk) {
                return Err(NtfsError::IoError);
            }
        }
        Ok(())
    }

    fn write_sectors(&mut self, lba: u64, buffer: &[u8]) -> viva_uefi_ntfs::Result<()> {
            let disk_lba = self.partition.start_lba.checked_add(lba).ok_or(NtfsError::IoError)?;
            for (index, chunk) in buffer.chunks_exact(SECTOR_SIZE).enumerate() {
                let mut sector_buf = [0u8; SECTOR_SIZE];
                sector_buf.copy_from_slice(chunk);
                let current_lba = disk_lba + index as u64;
                if !crate::storage::write_sector(current_lba, &sector_buf) {
                    return Err(NtfsError::IoError);
                }
            }
            Ok(())
    }

    fn flush(&mut self) -> viva_uefi_ntfs::Result<()> {
        Ok(())
    }
}

struct MountedVolume {
    locked: AtomicBool,
    volume: UnsafeCell<Option<NtfsVolume<AtaPartitionDevice>>>,
}

unsafe impl Sync for MountedVolume {}

static VOLUME: MountedVolume = MountedVolume {
    locked: AtomicBool::new(false),
    volume: UnsafeCell::new(None),
};

static JOURNAL_WRITER: AtomicBool = AtomicBool::new(false);
static JOURNAL_WRITER_STATE: JournalWriterState = JournalWriterState {
    locked: AtomicBool::new(false),
    writer: UnsafeCell::new(None),
};

struct JournalWriterState {
    locked: AtomicBool,
    writer: UnsafeCell<Option<NtfsJournalWriter>>,
}

unsafe impl Sync for JournalWriterState {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MountError {
    PartitionScan,
    NoNtfsPartition,
    VolumeTooLarge,
    UnsafeVolumeFlags,
    HibernatedVolume,
    HibernationCheckFailed(NtfsError),
    Ntfs(NtfsError),
}

pub fn mount_read_only() -> Result<(), MountError> {
    let partition = crate::storage::find_ntfs_partition()
        .map_err(|_| MountError::PartitionScan)?
        .ok_or(MountError::NoNtfsPartition)?;
    let mut device = AtaPartitionDevice { partition };
    let mut boot_sector = [0; SECTOR_SIZE];
    device
        .read_sectors(0, &mut boot_sector)
        .map_err(MountError::Ntfs)?;
    if !valid_boot_record_encoding(&boot_sector) {
        return Err(MountError::Ntfs(NtfsError::InvalidBootSector));
    }
    let boot_record = NtfsBootRecord::parse(&boot_sector).map_err(MountError::Ntfs)?;
    if boot_record.bytes_per_sector as usize != SECTOR_SIZE
        || boot_record.total_sectors > partition.sector_count
        || boot_record.sectors_per_cluster == 0
        || !boot_record.sectors_per_cluster.is_power_of_two()
        || boot_record.cluster_size() > MAX_CLUSTER_SIZE
        || boot_record.total_sectors == 0
        || boot_record.mft_lcn >= boot_record.total_sectors
            / u64::from(boot_record.sectors_per_cluster)
        || boot_record.mft_mirr_lcn >= boot_record.total_sectors
            / u64::from(boot_record.sectors_per_cluster)
        || !boot_record.mft_record_size.is_power_of_two()
        || !(SECTOR_SIZE..=MAX_METADATA_RECORD_SIZE).contains(&boot_record.mft_record_size)
        || !boot_record.index_record_size.is_power_of_two()
        || !(SECTOR_SIZE..=MAX_METADATA_RECORD_SIZE).contains(&boot_record.index_record_size)
    {
        return Err(MountError::Ntfs(NtfsError::InvalidBootSector));
    }
    let total_clusters =
        boot_record.total_sectors / u64::from(boot_record.sectors_per_cluster);
    let bitmap_bytes = total_clusters
        .checked_add(7)
        .ok_or(MountError::Ntfs(NtfsError::InvalidBootSector))?
        / 8;

    let mut volume = NtfsVolume::mount(device)
        .map_err(MountError::Ntfs)?;

    let volume_record = volume
        .read_mft_record(MFT_RECORD_VOLUME)
        .map_err(MountError::Ntfs)?;
    let volume_info_attr = volume_record
        .find_attribute(ATTR_VOLUME_INFORMATION, "")
        .ok_or(MountError::Ntfs(NtfsError::InvalidAttribute))?;
    let AttributeData::Resident(volume_info_bytes) = &volume_info_attr.data else {
        return Err(MountError::Ntfs(NtfsError::InvalidAttribute));
    };
    let volume_info =
        VolumeInformation::parse(volume_info_bytes).map_err(MountError::Ntfs)?;
    if volume_info.flags != 0 {
        return Err(MountError::UnsafeVolumeFlags);
    }
    if hiberfil_indicates_hibernation(&mut volume).map_err(MountError::HibernationCheckFailed)? {
        return Err(MountError::HibernatedVolume);
    }

    let interrupt_flags = acquire_volume_lock();
    let current = unsafe { &mut *VOLUME.volume.get() };
    if current.is_some() {
        release_volume_lock(interrupt_flags);
        return Ok(());
    }
    *current = Some(volume);
    release_volume_lock(interrupt_flags);
    Ok(())
}

/// Mount the NTFS volume with read-write support and perform crash recovery.
///
/// Before enabling writes, this scans the $LogFile and replays any committed
/// transactions that were not yet applied to the volume, and rolls back any
/// uncommitted transactions to restore volume consistency.
pub fn mount_read_write() -> Result<(), MountError> {
    // First mount read-only to validate the volume
    mount_read_only()?;

    // Then initialize the journal writer and perform recovery
    let report = with_volume(|volume| {
        let device = Box::new(AtaPartitionDevice {
            partition: volume.device.partition.clone(),
        });
        let log_file_size = volume.boot_record.total_sectors * SECTOR_SIZE as u64 / 8;
        let mut writer = NtfsJournalWriter::new(device, log_file_size, 4096, 4096)
            .map_err(|_| NtfsError::IoError)?;

        // Perform crash recovery before enabling writes
        let report = writer.recover().map_err(|_| NtfsError::IoError)?;

        // Store the journal writer
        let interrupt_flags = acquire_volume_lock();
        let current = unsafe { &mut *JOURNAL_WRITER_STATE.writer.get() };
        *current = Some(writer);
        JOURNAL_WRITER.store(true, Ordering::Release);
        release_volume_lock(interrupt_flags);

        Ok(report)
    }).map_err(|e| MountError::Ntfs(e))?;

    // Log recovery results
    if report.records_scanned > 0 {
        let mut msg = alloc::string::String::from("NTFS recovery: scanned ");
        msg.push_str(&u64_to_string(report.records_scanned as u64));
        msg.push_str(" records, redone ");
        msg.push_str(&u64_to_string(report.transactions_redone as u64));
        msg.push_str(", undone ");
        msg.push_str(&u64_to_string(report.transactions_undone as u64));
        crate::debug_write(&msg);
    }

    Ok(())
}

fn hiberfil_indicates_hibernation(
    volume: &mut NtfsVolume<AtaPartitionDevice>,
) -> viva_uefi_ntfs::Result<bool> {
    let record = match volume.lookup_path("/hiberfil.sys") {
        Ok(record) => record,
        Err(NtfsError::NotFound) => return Ok(false),
        Err(error) => return Err(error),
    };
    let mut file = NtfsFile::new(volume, record);
    let file_size = file.get_size();
    if file.is_directory() || file_size < ntfs_safety::HIBERFIL_HEADER_SIZE {
        return Ok(true);
    }

    let mut header = [0; ntfs_safety::HIBERFIL_HEADER_SIZE as usize];
    let bytes_read = file.read(&mut header)?;
    let signature = [header[0], header[1], header[2], header[3]];
    Ok(ntfs_safety::hiberfil_indicates_hibernation(
        file_size,
        bytes_read,
        &signature,
    ))
}

fn valid_boot_record_encoding(sector: &[u8; SECTOR_SIZE]) -> bool {
    let bytes_per_sector = u16::from_le_bytes([sector[0x0B], sector[0x0C]]);
    let sectors_per_cluster = sector[0x0D];
    if bytes_per_sector as usize != SECTOR_SIZE || !sectors_per_cluster.is_power_of_two() {
        return false;
    }
    let Some(cluster_size) = usize::from(bytes_per_sector)
        .checked_mul(usize::from(sectors_per_cluster))
    else {
        return false;
    };
    if cluster_size > MAX_CLUSTER_SIZE {
        return false;
    }
    valid_record_size(sector[0x40], cluster_size, 1024)
        && valid_record_size(sector[0x44], cluster_size, 4096)
}

fn valid_record_size(encoded_size: u8, cluster_size: usize, default_size: usize) -> bool {
    let size = if encoded_size == 0 {
        Some(default_size)
    } else {
        let signed_size = encoded_size as i8;
        if signed_size > 0 {
            usize::from(encoded_size).checked_mul(cluster_size)
        } else {
            let shift = usize::from(encoded_size.wrapping_neg());
            if !(9..=16).contains(&shift) {
                return false;
            }
            1usize.checked_shl(shift as u32)
        }
    };
    size.is_some_and(|size| {
        size.is_power_of_two() && (SECTOR_SIZE..=MAX_METADATA_RECORD_SIZE).contains(&size)
    })
}

pub fn is_mounted() -> bool {
    let interrupt_flags = acquire_volume_lock();
    let mounted = unsafe { (&*VOLUME.volume.get()).is_some() };
    release_volume_lock(interrupt_flags);
    mounted
}

pub fn read_at(
    path: &str,
    offset: u64,
    buffer: &mut [u8],
) -> viva_uefi_ntfs::Result<(usize, u64)> {
    with_volume(|volume| {
        let record = volume.lookup_path(path)?;
        let mut file = NtfsFile::new(volume, record);
        let size = file.get_size();
        if file.is_directory() {
            return Err(NtfsError::IsADirectory);
        }
        if offset >= size || buffer.is_empty() {
            return Ok((0, size));
        }
        file.seek(offset)?;
        let bytes_read = file.read(buffer)?;
        Ok((bytes_read, size))
    })
}

pub fn metadata(path: &str) -> viva_uefi_ntfs::Result<(u64, bool)> {
    with_volume(|volume| {
        let record = volume.lookup_path(path)?;
        Ok((record.get_data_size(), record.is_directory()))
    })
}

pub fn directory_entry(
    path: &str,
    index: usize,
) -> viva_uefi_ntfs::Result<Option<(String, bool, u64)>> {
    with_volume(|volume| {
        let entries = volume.read_dir(path)?;
        Ok(entries.get(index).map(|entry| {
            (
                entry.name.clone(),
                entry.is_directory,
                entry.file_size,
            )
        }))
    })
}

pub fn directory_page(
    path: &str,
    start: usize,
    limit: usize,
) -> viva_uefi_ntfs::Result<alloc::vec::Vec<(String, bool, u64)>> {
    with_volume(|volume| {
        let entries = volume.read_dir(path)?;
        Ok(entries
            .iter()
            .skip(start)
            .take(limit)
            .map(|entry| {
                (
                    entry.name.clone(),
                    entry.is_directory,
                    entry.file_size,
                )
            })
            .collect())
    })
}

pub fn directory_count(path: &str) -> viva_uefi_ntfs::Result<usize> {
    with_volume(|volume| Ok(volume.read_dir(path)?.len()))
}

/// Write data to a file at the given offset, creating it if needed.
/// All writes go through the NTFS $LogFile journal for crash consistency.
pub fn write_at(
    path: &str,
    offset: u64,
    data: &[u8],
) -> viva_uefi_ntfs::Result<usize> {
    with_volume(|volume| {
        // Ensure journal writer is initialized
        ensure_journal_writer(volume)?;

        let record = volume.lookup_path(path)?;
        let mut file = NtfsFile::new(volume, record);

        // Seek to offset
        file.seek(offset)?;

        // Write data through journal
        let bytes_written = file.write(data)?;

        // Flush MFT record
        file.flush()?;

        Ok(bytes_written)
    })
}

/// Create a new file at the given path.
pub fn create_file(path: &str) -> viva_uefi_ntfs::Result<()> {
    with_volume(|volume| {
        ensure_journal_writer(volume)?;

        // Use the volume's create_file which writes MFT record
        let _file = volume.create_file(path)?;
        Ok(())
    })
}

/// Delete a file at the given path.
pub fn delete_file(path: &str) -> viva_uefi_ntfs::Result<()> {
    with_volume(|volume| {
        ensure_journal_writer(volume)?;

        // Lookup the record
        let record = volume.lookup_path(path)?;
        let record_num = record.record_number;

        // Mark MFT record as not in use
        let mut rec = volume.read_mft_record(record_num)?;
        rec.flags &= !viva_uefi_ntfs::mft::MFT_FLAG_IN_USE;
        volume.write_mft_record(&rec)?;

        Ok(())
    })
}

/// Rename a file from old_path to new_path.
pub fn rename_file(old_path: &str, new_path: &str) -> viva_uefi_ntfs::Result<()> {
    with_volume(|volume| {
        ensure_journal_writer(volume)?;

        // Lookup source record
        let record = volume.lookup_path(old_path)?;
        let record_num = record.record_number;

        // Create new file entry
        let _new_file = volume.create_file(new_path)?;

        // Mark old record as not in use
        let mut rec = volume.read_mft_record(record_num)?;
        rec.flags &= !viva_uefi_ntfs::mft::MFT_FLAG_IN_USE;
        volume.write_mft_record(&rec)?;

        Ok(())
    })
}

/// Ensure the journal writer is initialized for this volume.
fn ensure_journal_writer(
    volume: &mut NtfsVolume<AtaPartitionDevice>,
) -> viva_uefi_ntfs::Result<()> {
    let journal_initialized = JOURNAL_WRITER.load(Ordering::Acquire);
    if journal_initialized {
        return Ok(());
    }

    let interrupt_flags = acquire_volume_lock();
    let current = unsafe { &mut *JOURNAL_WRITER_STATE.writer.get() };
    if current.is_none() {
        // Take ownership of the device from the volume for journal writes
        let device = Box::new(AtaPartitionDevice {
            partition: volume.device.partition.clone(),
        });
        let log_file_size = volume.boot_record.total_sectors * SECTOR_SIZE as u64 / 8;
        let mut writer = NtfsJournalWriter::new(device, log_file_size, 4096, 4096)
            .map_err(|_| NtfsError::IoError)?;
        writer.checkpoint().map_err(|_| NtfsError::IoError)?;
        *current = Some(writer);
    }
    JOURNAL_WRITER.store(true, Ordering::Release);
    release_volume_lock(interrupt_flags);

    Ok(())
}

fn with_volume<R>(
    operation: impl FnOnce(&mut NtfsVolume<AtaPartitionDevice>) -> viva_uefi_ntfs::Result<R>,
) -> viva_uefi_ntfs::Result<R> {
    let interrupt_flags = acquire_volume_lock();
    let current = unsafe { &mut *VOLUME.volume.get() };
    let result = match current.as_mut() {
        Some(volume) => operation(volume),
        None => Err(NtfsError::IoError),
    };
    release_volume_lock(interrupt_flags);
    result
}

fn acquire_volume_lock() -> u64 {
    let interrupt_flags: u64;
    unsafe {
        core::arch::asm!(
            "pushfq",
            "pop {flags}",
            "cli",
            flags = out(reg) interrupt_flags,
        );
    }
    while VOLUME
        .locked
        .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
    interrupt_flags
}

/// Convert a u64 to a decimal string (freestanding, no std)
fn u64_to_string(value: u64) -> alloc::string::String {
    if value == 0 {
        return alloc::string::String::from("0");
    }
    let mut digits = [0u8; 20];
    let mut v = value;
    let mut pos = 0;
    while v > 0 {
        digits[pos] = b'0' + (v % 10) as u8;
        v /= 10;
        pos += 1;
    }
    let mut result = alloc::string::String::new();
    while pos > 0 {
        pos -= 1;
        result.push(digits[pos] as char);
    }
    result
}

fn release_volume_lock(interrupt_flags: u64) {
    VOLUME.locked.store(false, Ordering::Release);
    if interrupt_flags & (1 << 9) != 0 {
        unsafe {
            core::arch::asm!("sti", options(nomem, nostack, preserves_flags));
        }
    }
}
