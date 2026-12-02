use core::arch::asm;
use core::sync::atomic::{AtomicU8, AtomicU64, Ordering};

const ATA_DATA: u16 = 0x1F0;
const ATA_SECTOR_COUNT: u16 = 0x1F2;
const ATA_LBA_LOW: u16 = 0x1F3;
const ATA_LBA_MID: u16 = 0x1F4;
const ATA_LBA_HIGH: u16 = 0x1F5;
const ATA_DRIVE: u16 = 0x1F6;
const ATA_STATUS_COMMAND: u16 = 0x1F7;
const ATA_ALT_STATUS: u16 = 0x3F6;
const ATA_PRIMARY_MASTER: u8 = 0x00;
const ATA_PRIMARY_SLAVE: u8 = 0x10;
const ATA_STATUS_ERROR: u8 = 1;
const ATA_STATUS_DEVICE_FAULT: u8 = 1 << 5;
const ATA_STATUS_DATA_REQUEST: u8 = 1 << 3;
const ATA_STATUS_BUSY: u8 = 1 << 7;
const ATA_WAIT_LIMIT: usize = 1_000_000;

const DEVICE_UNKNOWN: u8 = 0;
const DEVICE_READY: u8 = 1;
const DEVICE_ABSENT: u8 = 2;

static DEVICE_STATE: AtomicU8 = AtomicU8::new(DEVICE_UNKNOWN);
static DEVICE_SECTORS: AtomicU64 = AtomicU64::new(0);
static DEVICE_DRIVE: AtomicU8 = AtomicU8::new(ATA_PRIMARY_MASTER);

pub fn initialize() -> Option<u64> {
    match DEVICE_STATE.load(Ordering::Acquire) {
        DEVICE_READY => return Some(DEVICE_SECTORS.load(Ordering::Relaxed)),
        DEVICE_ABSENT => return None,
        _ => {}
    }

    let mut device = None;
    for drive in [ATA_PRIMARY_MASTER, ATA_PRIMARY_SLAVE] {
        if let Some(sectors) = unsafe { identify_drive(drive) }.filter(|&sectors| sectors != 0) {
            device = Some((drive, sectors));
            break;
        }
    }
    if let Some((drive, sectors)) = device {
        DEVICE_DRIVE.store(drive, Ordering::Relaxed);
        DEVICE_SECTORS.store(sectors, Ordering::Relaxed);
        DEVICE_STATE.store(DEVICE_READY, Ordering::Release);
        Some(sectors)
    } else {
        DEVICE_STATE.store(DEVICE_ABSENT, Ordering::Release);
        None
    }
}

pub fn read_sector(lba: u64, buffer: &mut [u8; 512]) -> bool {
    let Some(sectors) = initialize() else {
        return false;
    };
    let Ok(lba) = u32::try_from(lba) else {
        return false;
    };
    if lba >= (1 << 28) || u64::from(lba) >= sectors {
        return false;
    }

    unsafe {
        select_lba(lba, DEVICE_DRIVE.load(Ordering::Relaxed));
        if !wait_ready(false) {
            return false;
        }
        write_register(ATA_SECTOR_COUNT, 1);
        write_register(ATA_LBA_LOW, lba as u8);
        write_register(ATA_LBA_MID, (lba >> 8) as u8);
        write_register(ATA_LBA_HIGH, (lba >> 16) as u8);
        write_register(ATA_STATUS_COMMAND, 0x20);
        if !wait_ready(true) {
            return false;
        }
        for pair in buffer.chunks_exact_mut(2) {
            let word = read_word(ATA_DATA).to_le_bytes();
            pair.copy_from_slice(&word);
        }
    }
    true
}

pub fn write_sector(lba: u64, buffer: &[u8; 512]) -> bool {
    let Some(sectors) = initialize() else {
        return false;
    };
    let Ok(lba) = u32::try_from(lba) else {
        return false;
    };
    if lba >= (1 << 28) || u64::from(lba) >= sectors {
        return false;
    }

    unsafe {
        select_lba(lba, DEVICE_DRIVE.load(Ordering::Relaxed));
        if !wait_ready(false) {
            return false;
        }
        write_register(ATA_SECTOR_COUNT, 1);
        write_register(ATA_LBA_LOW, lba as u8);
        write_register(ATA_LBA_MID, (lba >> 8) as u8);
        write_register(ATA_LBA_HIGH, (lba >> 16) as u8);
        write_register(ATA_STATUS_COMMAND, 0x30);
        if !wait_ready(true) {
            return false;
        }
        for pair in buffer.chunks_exact(2) {
            write_word(ATA_DATA, u16::from_le_bytes([pair[0], pair[1]]));
        }
        if !wait_ready(false) {
            return false;
        }
        write_register(ATA_STATUS_COMMAND, 0xE7);
        wait_ready(false)
    }
}

pub fn find_ntfs_partition() -> Result<Option<crate::partition::Partition>, crate::partition::Error>
{
    let sectors = initialize().ok_or(crate::partition::Error::ReadFailure)?;
    crate::partition::find_ntfs_partition(sectors, read_sector)
}

unsafe fn identify_drive(drive: u8) -> Option<u64> {
    unsafe {
        write_register(ATA_DRIVE, 0xA0 | drive);
        delay_400ns();
        write_register(ATA_SECTOR_COUNT, 0);
        write_register(ATA_LBA_LOW, 0);
        write_register(ATA_LBA_MID, 0);
        write_register(ATA_LBA_HIGH, 0);
        write_register(ATA_STATUS_COMMAND, 0xEC);

        let initial_status = read_register(ATA_STATUS_COMMAND);
        if initial_status == 0 || initial_status == 0xFF {
            return None;
        }
        if !wait_ready(true) || read_register(ATA_LBA_MID) != 0 || read_register(ATA_LBA_HIGH) != 0
        {
            return None;
        }

        let mut sectors_low = 0u16;
        let mut sectors_high = 0u16;
        for index in 0..256 {
            let word = read_word(ATA_DATA);
            if index == 60 {
                sectors_low = word;
            } else if index == 61 {
                sectors_high = word;
            }
        }
        Some(u64::from(sectors_low) | (u64::from(sectors_high) << 16))
    }
}

unsafe fn select_lba(lba: u32, drive: u8) {
    unsafe {
        write_register(
            ATA_DRIVE,
            0xE0 | drive | ((lba >> 24) as u8 & 0x0F),
        );
        delay_400ns();
    }
}

unsafe fn wait_ready(require_data: bool) -> bool {
    for _ in 0..ATA_WAIT_LIMIT {
        let status = unsafe { read_register(ATA_STATUS_COMMAND) };
        if status == 0 || status == 0xFF {
            return false;
        }
        if status & ATA_STATUS_BUSY == 0 {
            if status & (ATA_STATUS_ERROR | ATA_STATUS_DEVICE_FAULT) != 0 {
                return false;
            }
            if !require_data || status & ATA_STATUS_DATA_REQUEST != 0 {
                return true;
            }
        }
    }
    false
}

unsafe fn delay_400ns() {
    for _ in 0..4 {
        let _ = unsafe { read_register(ATA_ALT_STATUS) };
    }
}

unsafe fn read_register(port: u16) -> u8 {
    let value: u8;
    unsafe {
        asm!(
            "in al, dx",
            in("dx") port,
            out("al") value,
            options(nomem, nostack, preserves_flags)
        );
    }
    value
}

unsafe fn write_register(port: u16, value: u8) {
    unsafe {
        asm!(
            "out dx, al",
            in("dx") port,
            in("al") value,
            options(nomem, nostack, preserves_flags)
        );
    }
}

unsafe fn read_word(port: u16) -> u16 {
    let value: u16;
    unsafe {
        asm!(
            "in ax, dx",
            in("dx") port,
            out("ax") value,
            options(nomem, nostack, preserves_flags)
        );
    }
    value
}

unsafe fn write_word(port: u16, value: u16) {
    unsafe {
        asm!(
            "out dx, ax",
            in("dx") port,
            in("ax") value,
            options(nomem, nostack, preserves_flags)
        );
    }
}
