use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};


use alloc::boxed::Box;
use alloc::string::String;
use crate::ntfs_journal_writer::NtfsJournalWriter;
use crate::ntfs_wal as wal;
use crate::ntfs_safety;
use viva_uefi_ntfs::attrib::{ATTR_VOLUME_INFORMATION, AttributeData, VolumeInformation};
use viva_uefi_ntfs::error::NtfsError;
use viva_uefi_ntfs::file::NtfsFile;
use viva_uefi_ntfs::mft::MFT_RECORD_VOLUME;
use viva_uefi_ntfs::{BlockDevice, NtfsBootRecord, NtfsVolume};


const SECTOR_SIZE: usize = 512;
const MAX_CLUSTER_SIZE: usize = 64 * 1024;
const MAX_METADATA_RECORD_SIZE: usize = 64 * 1024;

/// Protected system subtree on the main storage device (MSD). Everything at
/// or below this path is immutable to userspace; only the kernel may seed it.
pub const MSD_ROOT: &str = "/msd/alphaOS/Root";
fn protected_path(path: &str) -> bool {
    // NTFS path lookup is case-insensitive, so the guard must be too: a
    // differently-cased spelling (e.g. /msd/alphaos/root) must not bypass it.
    const PREFIX: &[u8] = b"/msd/alphaos/root";
    let bytes = path.as_bytes();
    if bytes.len() < PREFIX.len() {
        return false;
    }
    let prefix_matches = bytes[..PREFIX.len()]
        .iter()
        .zip(PREFIX.iter())
        .all(|(a, b)| a.eq_ignore_ascii_case(b));
    prefix_matches && (bytes.len() == PREFIX.len() || bytes[PREFIX.len()] == b'/')
}

/// Kernel-only bypass used once to seed the protected system subtree.
static MSD_SEEDING: AtomicBool = AtomicBool::new(false);
fn mutation_guard(path: &str) -> viva_uefi_ntfs::Result<()> {
    if protected_path(path) && !MSD_SEEDING.load(Ordering::Acquire) {
        return Err(NtfsError::ReadOnly);
    }
    Ok(())
}

// WAL region lives in unallocated space immediately after the NTFS volume.
// The location is derived from the discovered partition at mount time; a
// Windows partition typically starts at LBA 2048, so a fixed LBA would overlap
// the volume and corrupt it.
const WAL_SECTOR_COUNT: u64 = 16 * 1024;
static WAL_START_LBA: AtomicU64 = AtomicU64::new(0);

fn configure_wal_region(partition: &crate::partition::Partition) -> Result<(), MountError> {
    let volume_end = partition.start_lba.checked_add(partition.sector_count)
        .ok_or(MountError::Ntfs(NtfsError::IoError))?;
    let disk_sectors = crate::storage::total_disk_sectors();
    if disk_sectors == 0 {
        return Err(MountError::Ntfs(NtfsError::IoError));
    }
    let remaining = disk_sectors.saturating_sub(volume_end);
    if remaining < WAL_SECTOR_COUNT {
        crate::debug_write("M10 WAL: insufficient unallocated tail space\n");
        return Err(MountError::Ntfs(NtfsError::IoError));
    }
    crate::debug_write("M10 WAL region: start=");
    crate::debug_write_decimal(volume_end);
    crate::debug_write(" disk_sectors=");
    crate::debug_write_decimal(disk_sectors);
    crate::debug_write("\n");
    // Any unallocated sectors after the WAL are the spare pool for bad-sector
    // remapping (the first four sectors of that pool hold the remap table).
    let spare_base = volume_end + WAL_SECTOR_COUNT;
    let spare_count = disk_sectors.saturating_sub(spare_base);
    crate::bad_sectors::init(spare_base, spare_count);
    WAL_START_LBA.store(volume_end, Ordering::Release);
    Ok(())
}

/// Raw disk-backed WAL device using the region beyond the NTFS volume.
struct WalDiskDevice;
impl wal::WalDevice for WalDiskDevice {
    fn total_sectors(&self) -> u64 { WAL_SECTOR_COUNT }
    fn read_sector(&mut self, lba: u64, buf: &mut [u8; SECTOR_SIZE]) -> bool {
        if lba >= WAL_SECTOR_COUNT { return false; }
        crate::storage::read_sector(WAL_START_LBA.load(Ordering::Acquire) + lba, buf)
    }
    fn write_sector(&mut self, lba: u64, buf: &[u8; SECTOR_SIZE]) -> bool {
        if lba >= WAL_SECTOR_COUNT { return false; }
        crate::storage::write_sector(WAL_START_LBA.load(Ordering::Acquire) + lba, buf)
    }
    fn flush(&mut self) -> bool { crate::storage::flush_cache() }
}

/// Current WAL transaction id (0 = none). Set by wal_begin, cleared by commit.
static WAL_TXN: AtomicU64 = AtomicU64::new(0);
/// True only after a clean mount with WAL recovery completed. All mutation
/// syscalls/CLI commands must consult this before touching the volume.
static NTFS_WRITABLE: AtomicBool = AtomicBool::new(false);

pub fn is_writable() -> bool { NTFS_WRITABLE.load(Ordering::Acquire) }

fn wal_device() -> WalDiskDevice { WalDiskDevice }

/// Format the WAL region if it is not yet initialized, then run recovery.
/// Called once at mount time, before any mutations are allowed.
fn wal_initialize_and_recover(home: &mut AtaPartitionDevice) -> Result<(), MountError> {
    let mut log = wal_device();
    // Only format a device with no usable WAL header. Formatting an initialized
    // log destroys pending crash records, so recovery must run first.
    if !wal::is_initialized(&mut log) {
        crate::debug_write("M10 WAL: no valid header, formatting fresh log\n");
        if let Err(e) = wal::format(&mut log) {
            crate::debug_write("M10 WAL: fresh format failed\n");
            return Err(MountError::WalRecovery(e));
        }
    }
    match wal::recover(home, &mut log) {
        Ok(report) => {
            crate::debug_write("M10 WAL recovery: scanned=");
            crate::debug_write_decimal(report.records_scanned as u64);
            crate::debug_write(" replayed=");
            crate::debug_write_decimal(report.transactions_replayed as u64);
            crate::debug_write(" rolled_back=");
            crate::debug_write_decimal(report.transactions_rolled_back as u64);
            crate::debug_write(" verified=");
            crate::debug_write_decimal(report.sectors_verified as u64);
            crate::debug_write("\n");
            Ok(())
        }
        // Fail closed: a malformed/truncated/unsupported journal must never
        // be followed by mutations to the home volume.
        Err(e) => {
            crate::debug_write("M10 WAL recovery refused: unsafe journal state\n");
            Err(MountError::WalRecovery(e))
        }
    }
}

fn wal_begin() -> Result<u64, MountError> {
    let mut log = wal_device();
    wal::begin(&mut log).map_err(|_| MountError::Ntfs(NtfsError::IoError))
}

fn wal_commit(txn: u64) -> Result<(), MountError> {
    let mut log = wal_device();
    wal::commit(&mut log, txn).map_err(|_| MountError::Ntfs(NtfsError::IoError))
}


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
        for (index, chunk) in buffer.chunks_exact(SECTOR_SIZE).enumerate() {
            let mut sector_buf = [0u8; SECTOR_SIZE];
            sector_buf.copy_from_slice(chunk);
            journaled_write(self, lba + index as u64, &sector_buf)?;
        }
        Ok(())
    }


    fn flush(&mut self) -> viva_uefi_ntfs::Result<()> {
        if crate::storage::flush_cache() { Ok(()) } else { Err(NtfsError::IoError) }
    }
}

impl wal::WalDevice for AtaPartitionDevice {
    fn total_sectors(&self) -> u64 { self.partition.sector_count }
    fn read_sector(&mut self, lba: u64, buf: &mut [u8; SECTOR_SIZE]) -> bool {
        let disk_lba = match self.partition.start_lba.checked_add(lba) {
            Some(v) => v,
            None => return false,
        };
        crate::storage::read_sector(disk_lba, buf)
    }
    fn write_sector(&mut self, lba: u64, buf: &[u8; SECTOR_SIZE]) -> bool {
        let disk_lba = match self.partition.start_lba.checked_add(lba) {
            Some(v) => v,
            None => return false,
        };
        crate::storage::write_sector(disk_lba, buf)
    }
    fn flush(&mut self) -> bool { crate::storage::flush_cache() }
}

/// Journaled sector write: log before/after to WAL, flush, then write home.
fn journaled_write(
    home: &mut AtaPartitionDevice,
    lba: u64,
    buf: &[u8; SECTOR_SIZE],
) -> viva_uefi_ntfs::Result<()> {
    let txn = WAL_TXN.load(Ordering::Acquire);
    if txn != 0 {
        let mut log = wal_device();
        wal::log_write(home, &mut log, txn, lba, buf)
            .map_err(|_| NtfsError::IoError)?;
    }
    wal::WalDevice::write_sector(home, lba, buf);
    Ok(())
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
    WalRecovery(wal::WalError),
    Ntfs(NtfsError),
}


pub fn mount_read_only() -> Result<(), MountError> {
    NTFS_WRITABLE.store(false, Ordering::Release);
    crate::debug_write("M10 NTFS: mount_read_only ENTER\n");

    let partition = crate::storage::find_ntfs_partition()
        .map_err(|_| {
            crate::debug_write("M10 NTFS: find_ntfs_partition() returned Err\n");
            MountError::PartitionScan
        })?
        .ok_or({
            crate::debug_write("M10 NTFS: find_ntfs_partition() returned None\n");
            MountError::NoNtfsPartition
        })?;

    crate::debug_write("M10 NTFS: partition found\n");

    configure_wal_region(&partition)?;

    let mut device = AtaPartitionDevice { partition };

    let mut boot_sector = [0; SECTOR_SIZE];
    device
        .read_sectors(0, &mut boot_sector)
        .map_err(|e| {
            crate::debug_write("M10 NTFS: read_sectors(0) failed\n");
            MountError::Ntfs(e)
        })?;

    crate::debug_write("M10 NTFS: boot sector read OK\n");

    if !valid_boot_record_encoding(&boot_sector) {
        crate::debug_write("M10 NTFS: valid_boot_record_encoding FAILED\n");
        return Err(MountError::Ntfs(NtfsError::InvalidBootSector));
    }

    crate::debug_write("M10 NTFS: valid_boot_record_encoding OK\n");

    let boot_record = NtfsBootRecord::parse(&boot_sector).map_err(|e| {
        crate::debug_write("M10 NTFS: NtfsBootRecord::parse FAILED\n");
        MountError::Ntfs(e)
    })?;

    crate::debug_write("M10 NTFS: NtfsBootRecord::parse OK\n");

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
        crate::debug_write("M10 NTFS: boot_record validation FAILED\n");
        return Err(MountError::Ntfs(NtfsError::InvalidBootSector));
    }

    crate::debug_write("M10 NTFS: boot_record validation OK\n");

    // The NTFS crate materializes $Bitmap in one allocation at mount. Bound it
    // against the real heap reservation (half the heap) so oversized volumes
    // fail safely with VolumeTooLarge instead of aborting on allocation.
    let total_clusters =
        boot_record.total_sectors / u64::from(boot_record.sectors_per_cluster);
    let bitmap_bytes = total_clusters.checked_add(7).and_then(|v| v.checked_div(8));
    let heap_budget = if unsafe { crate::KERNEL_HEAP_PHYS } != 0 {
        crate::KERNEL_HEAP_DYNAMIC_SIZE / 2
    } else {
        crate::KERNEL_HEAP_SIZE as u64 / 2
    };
    if bitmap_bytes.map_or(true, |bytes| bytes > heap_budget) {
        crate::debug_write("M10 NTFS volume exceeds bitmap budget; refusing\n");
        return Err(MountError::VolumeTooLarge);
    }

    // Recover any uncommitted/crashed mutations from the WAL before mounting.
    wal_initialize_and_recover(&mut device)?;

    crate::debug_write("M10 NTFS: calling NtfsVolume::mount\n");

    let mut volume = NtfsVolume::mount(device)
        .map_err(|e| {
            crate::debug_write("M10 NTFS: NtfsVolume::mount FAILED\n");
            MountError::Ntfs(e)
        })?;

    crate::debug_write("M10 NTFS: NtfsVolume::mount OK\n");

    crate::debug_write("M10 NTFS: reading MFT volume record\n");

    let volume_record = volume
        .read_mft_record(MFT_RECORD_VOLUME)
        .map_err(|e| {
            crate::debug_write("M10 NTFS: read_mft_record(VOLUME) FAILED\n");
            MountError::Ntfs(e)
        })?;

    crate::debug_write("M10 NTFS: read_mft_record OK\n");

    crate::debug_write("M10 NTFS: finding ATTR_VOLUME_INFORMATION\n");

    let volume_info_attr = volume_record
        .find_attribute(ATTR_VOLUME_INFORMATION, "")
        .ok_or({
            crate::debug_write("M10 NTFS: ATTR_VOLUME_INFORMATION not found\n");
            MountError::Ntfs(NtfsError::InvalidAttribute)
        })?;

    crate::debug_write("M10 NTFS: found ATTR_VOLUME_INFORMATION\n");

    let AttributeData::Resident(volume_info_bytes) = &volume_info_attr.data else {
        crate::debug_write("M10 NTFS: ATTR_VOLUME_INFORMATION is non-resident\n");
        return Err(MountError::Ntfs(NtfsError::InvalidAttribute));
    };

    crate::debug_write("M10 NTFS: ATTR_VOLUME_INFORMATION is resident\n");

    let volume_info =
        VolumeInformation::parse(volume_info_bytes).map_err(|e| {
            crate::debug_write("M10 NTFS: VolumeInformation::parse FAILED\n");
            MountError::Ntfs(e)
        })?;

    crate::debug_write("M10 NTFS: VolumeInformation::parse OK\n");

    // Windows sets 0x0080 on a freshly formatted, chkdsk-clean volume; it is
    // not one of the documented unsafe flags. All other bits (dirty, resize
    // log, upgrade, USN deletion, object-id repair, chkdsk-modified) still
    // refuse the mount.
    const ALLOWED_FLAGS: u16 = 0x0080;
    if volume_info.flags & !ALLOWED_FLAGS != 0 {
        crate::debug_write("M10 NTFS: UnsafeVolumeFlags detected (flags=");
        crate::debug_write_decimal(volume_info.flags as u64);
        crate::debug_write(")\n");
        return Err(MountError::UnsafeVolumeFlags);
    }

    crate::debug_write("M10 NTFS: volume flags OK (clean)\n");

    crate::debug_write("M10 NTFS: checking hiberfil.sys\n");

    if hiberfil_indicates_hibernation(&mut volume).map_err(|e| {
        crate::debug_write("M10 NTFS: hiberfil check FAILED\n");
        MountError::HibernationCheckFailed(e)
    })? {
        crate::debug_write("M10 NTFS: HibernatedVolume detected\n");
        return Err(MountError::HibernatedVolume);
    }

    crate::debug_write("M10 NTFS: hiberfil check OK\n");

    crate::debug_write("M10 NTFS: acquiring volume lock\n");

    let interrupt_flags = acquire_volume_lock();
    let current = unsafe { &mut *VOLUME.volume.get() };
    if current.is_some() {
        crate::debug_write("M10 NTFS: volume already mounted, returning Ok\n");
        release_volume_lock(interrupt_flags);
        return Ok(());
    }

    *current = Some(volume);
    release_volume_lock(interrupt_flags);

    crate::debug_write("M10 NTFS: mount_read_only SUCCESS\n");
    Ok(())
}


/// Mount the NTFS volume with read-write support and perform crash recovery.
///
/// Before enabling writes, this scans the $LogFile and replays any committed
/// transactions that were not yet applied to the volume, and rolls back any
/// uncommitted transactions to restore volume consistency.
pub fn mount_read_write() -> Result<(), MountError> {
    // Writes are enabled only because mutations are now journal-backed:
    // ntfs_wal logs before/after images and flushes before home writes, and
    // recovery is verified by host-side crash-simulation tests.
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


        // Store the journal writer.
        // NOTE: with_volume() already holds the volume lock here — calling
        // acquire_volume_lock() again would deadlock (self-spinning on the
        // same AtomicBool). The writer store is a simple pointer write, so
        // no extra locking is needed.
        let current = unsafe { &mut *JOURNAL_WRITER_STATE.writer.get() };
        *current = Some(writer);
        JOURNAL_WRITER.store(true, Ordering::Release);

        Ok(report)
    }).map_err(|e| MountError::Ntfs(e))?;


    // Log recovery results
    if report.records_scanned > 0 {
        let mut msg = alloc::string::String::from("NTFS recovery: scanned ");
        msg.push_str(&u64_to_string(report.records_scanned as u64));
        msg.push_str(", redone ");
        msg.push_str(&u64_to_string(report.transactions_redone as u64));
        msg.push_str(", undone ");
        msg.push_str(&u64_to_string(report.transactions_undone as u64));
        crate::debug_write(&msg);
    }

    NTFS_WRITABLE.store(true, Ordering::Release);
    crate::debug_write("M10 NTFS: WAL-backed writes enabled\n");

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
/// Mutations are wrapped in a WAL transaction: log/flush before home writes,
/// commit after. A crash leaves the volume recoverable to old or new state.
pub fn write_at(
    path: &str,
    offset: u64,
    data: &[u8],
) -> viva_uefi_ntfs::Result<usize> {
    mutation_guard(path)?;
    let txn = wal_begin().map_err(|_| NtfsError::IoError)?;
    WAL_TXN.store(txn, Ordering::Release);

    let result = with_volume(|volume| {
        let mut file = volume.open_file(path, true, true)?;
        file.seek(offset)?;
        let bytes_written = file.write(data)?;
        file.flush()?;
        Ok(bytes_written)
    });

    WAL_TXN.store(0, Ordering::Release);
    if result.is_ok() {
        wal_commit(txn).map_err(|_| NtfsError::IoError)?;
    }
    result
}


/// Create a new file at the given path (journaled).
pub fn create_file(path: &str) -> viva_uefi_ntfs::Result<()> {
    mutation_guard(path)?;
    let txn = wal_begin().map_err(|_| NtfsError::IoError)?;
    WAL_TXN.store(txn, Ordering::Release);
    let result = with_volume(|volume| {
        let _file = volume.create_file(path)?;
        Ok(())
    });
    WAL_TXN.store(0, Ordering::Release);
    if result.is_ok() {
        wal_commit(txn).map_err(|_| NtfsError::IoError)?;
    }
    result
}


/// Delete a file at the given path (journaled).
pub fn delete_file(path: &str) -> viva_uefi_ntfs::Result<()> {
    mutation_guard(path)?;
    let txn = wal_begin().map_err(|_| NtfsError::IoError)?;
    WAL_TXN.store(txn, Ordering::Release);
    let result = with_volume(|volume| volume.remove_file(path));
    WAL_TXN.store(0, Ordering::Release);
    if result.is_ok() {
        wal_commit(txn).map_err(|_| NtfsError::IoError)?;
    }
    result
}


/// Rename a file from old_path to new_path (journaled).
/// Uses the backend rename so the $FILE_NAME attribute and both directory
/// indexes are updated (the old code created an empty file and lost data).
pub fn rename_file(old_path: &str, new_path: &str) -> viva_uefi_ntfs::Result<()> {
    mutation_guard(old_path)?;
    mutation_guard(new_path)?;
    let txn = wal_begin().map_err(|_| NtfsError::IoError)?;
    WAL_TXN.store(txn, Ordering::Release);
    let result = with_volume(|volume| volume.rename(old_path, new_path));
    WAL_TXN.store(0, Ordering::Release);
    if result.is_ok() {
        wal_commit(txn).map_err(|_| NtfsError::IoError)?;
    }
    result
}


/// Truncate a file to `size` bytes (journaled).
pub fn truncate_file(path: &str, size: u64) -> viva_uefi_ntfs::Result<()> {
    mutation_guard(path)?;
    let txn = wal_begin().map_err(|_| NtfsError::IoError)?;
    WAL_TXN.store(txn, Ordering::Release);
    let result = with_volume(|volume| {
        let record = volume.lookup_path(path)?;
        let mut file = NtfsFile::new(volume, record);
        file.truncate(size)?;
        file.flush()?;
        Ok(())
    });
    WAL_TXN.store(0, Ordering::Release);
    if result.is_ok() {
        wal_commit(txn).map_err(|_| NtfsError::IoError)?;
    }
    result
}


/// Create a directory (journaled).
pub fn create_dir(path: &str) -> viva_uefi_ntfs::Result<()> {
    mutation_guard(path)?;
    let txn = wal_begin().map_err(|_| NtfsError::IoError)?;
    WAL_TXN.store(txn, Ordering::Release);
    let result = with_volume(|volume| {
        let _dir = volume.create_dir(path)?;
        Ok(())
    });
    WAL_TXN.store(0, Ordering::Release);
    if result.is_ok() {
        wal_commit(txn).map_err(|_| NtfsError::IoError)?;
    }
    result
}


/// Remove a directory (journaled).
pub fn remove_dir(path: &str) -> viva_uefi_ntfs::Result<()> {
    mutation_guard(path)?;
    let txn = wal_begin().map_err(|_| NtfsError::IoError)?;
    WAL_TXN.store(txn, Ordering::Release);
    let result = with_volume(|volume| volume.remove_dir(path));
    WAL_TXN.store(0, Ordering::Release);
    if result.is_ok() {
        wal_commit(txn).map_err(|_| NtfsError::IoError)?;
    }
    result
}


/// Seed the protected MSD system tree once at boot. After this, userspace
/// mutations anywhere under `/msd/alphaOS/Root` are rejected with EROFS.
pub fn seed_msd_root() {
    if metadata(MSD_ROOT).is_ok() {
        return;
    }
    MSD_SEEDING.store(true, Ordering::Release);
    let _ = create_dir("/msd");
    let _ = create_dir("/msd/alphaOS");
    let _ = create_dir(MSD_ROOT);
    let manifest = b"AlphaOS MSD root\nkernel: /boot/alphaos-kernel\nbootloader: EFI/BOOT/BOOTX64.EFI\nacc: /msd/alphaOS/Root/acc.alphx (C .alphx userspace terminal)\n";
    let _ = write_at("/msd/alphaOS/Root/system.mf", 0, manifest);
    let _ = write_at("/msd/alphaOS/Root/acc.alphx", 0, crate::alphx::ACC_ALPHX);
    let _ = write_at("/msd/alphaOS/Root/gui1.alphx", 0, crate::alphx::GUI1_ALPHX);
    MSD_SEEDING.store(false, Ordering::Release);
}

/// Ensure the journal writer is initialized for this volume.
fn ensure_journal_writer(
    volume: &mut NtfsVolume<AtaPartitionDevice>,
) -> viva_uefi_ntfs::Result<()> {
    let journal_initialized = JOURNAL_WRITER.load(Ordering::Acquire);
    if journal_initialized {
        return Ok(());
    }


    // NOTE: called from inside with_volume(), which already holds the volume
    // lock. Do NOT call acquire_volume_lock() here — that would self-deadlock.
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
pub(crate) fn u64_to_string(value: u64) -> alloc::string::String {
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