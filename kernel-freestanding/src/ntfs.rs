use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

use alloc::string::String;
use viva_uefi_ntfs::attrib::{ATTR_VOLUME_INFORMATION, AttributeData, VolumeInformation};
use viva_uefi_ntfs::error::NtfsError;
use viva_uefi_ntfs::file::NtfsFile;
use viva_uefi_ntfs::mft::MFT_RECORD_VOLUME;
use viva_uefi_ntfs::{BlockDevice, NtfsBootRecord, NtfsVolume};

const SECTOR_SIZE: usize = 512;
const MAX_BITMAP_BYTES: u64 = 2 * 1024 * 1024;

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

    fn write_sectors(&mut self, _lba: u64, _buffer: &[u8]) -> viva_uefi_ntfs::Result<()> {
        Err(NtfsError::ReadOnly)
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MountError {
    PartitionScan,
    NoNtfsPartition,
    VolumeTooLarge,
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
    let boot_record = NtfsBootRecord::parse(&boot_sector).map_err(MountError::Ntfs)?;
    if boot_record.bytes_per_sector as usize != SECTOR_SIZE
        || boot_record.total_sectors > partition.sector_count
        || boot_record.sectors_per_cluster == 0
    {
        return Err(MountError::Ntfs(NtfsError::InvalidBootSector));
    }
    let total_clusters =
        boot_record.total_sectors / u64::from(boot_record.sectors_per_cluster);
    let bitmap_bytes = total_clusters
        .checked_add(7)
        .ok_or(MountError::Ntfs(NtfsError::InvalidBootSector))?
        / 8;
    if bitmap_bytes > MAX_BITMAP_BYTES {
        return Err(MountError::VolumeTooLarge);
    }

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
        return Err(MountError::Ntfs(NtfsError::ReadOnly));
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

fn release_volume_lock(interrupt_flags: u64) {
    VOLUME.locked.store(false, Ordering::Release);
    if interrupt_flags & (1 << 9) != 0 {
        unsafe {
            core::arch::asm!("sti", options(nomem, nostack, preserves_flags));
        }
    }
}
