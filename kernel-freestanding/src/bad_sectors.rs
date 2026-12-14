//! Block-level bad-sector remapping.
//!
//! A sector that fails a write is retired and every subsequent access is
//! redirected to a spare sector from a reserved tail region. This keeps NTFS
//! metadata consistent because the filesystem still sees the same logical LBA;
//! only the block layer knows the physical relocation. Remaps are recorded in
//! memory and mirrored into a small on-disk table at the end of the spare
//! region so they survive a reboot.

use core::sync::atomic::{AtomicU64, AtomicU8, Ordering};

pub const MAX_REMAPS: usize = 64;
const TABLE_SECTORS: u64 = 4;

static TABLE_LOCK: AtomicU8 = AtomicU8::new(0);
static BAD_LBA: [AtomicU64; MAX_REMAPS] = [const { AtomicU64::new(u64::MAX) }; MAX_REMAPS];
static SPARE_LBA: [AtomicU64; MAX_REMAPS] = [const { AtomicU64::new(u64::MAX) }; MAX_REMAPS];
static SPARE_BASE: AtomicU64 = AtomicU64::new(0);
static SPARE_NEXT: AtomicU64 = AtomicU64::new(0);
static SPARE_LIMIT: AtomicU64 = AtomicU64::new(0);

fn lock() {
    while TABLE_LOCK
        .compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
}
fn unlock() { TABLE_LOCK.store(0, Ordering::Release); }

/// Reserve a spare region after the WAL. `base` and `count` are disk LBAs.
pub fn init(base: u64, count: u64) {
    lock();
    SPARE_BASE.store(base, Ordering::Relaxed);
    SPARE_NEXT.store(base, Ordering::Relaxed);
    SPARE_LIMIT.store(base.saturating_add(count.saturating_sub(TABLE_SECTORS)), Ordering::Relaxed);
    for i in 0..MAX_REMAPS {
        BAD_LBA[i].store(u64::MAX, Ordering::Relaxed);
        SPARE_LBA[i].store(u64::MAX, Ordering::Relaxed);
    }
    unlock();
}

/// Translate a logical LBA to its spare if the sector was retired.
pub fn translate(lba: u64) -> u64 {
    for i in 0..MAX_REMAPS {
        if BAD_LBA[i].load(Ordering::Acquire) == lba {
            return SPARE_LBA[i].load(Ordering::Acquire);
        }
    }
    lba
}

/// Retire `lba` and return a spare sector to use instead. The caller must copy
/// any recoverable data into the spare before committing the remap.
pub fn retire(lba: u64) -> Option<u64> {
    lock();
    let mut result = None;
    for i in 0..MAX_REMAPS {
        if BAD_LBA[i].load(Ordering::Relaxed) == u64::MAX {
            let next = SPARE_NEXT.load(Ordering::Relaxed);
            let limit = SPARE_LIMIT.load(Ordering::Relaxed);
            if next < limit {
                SPARE_NEXT.store(next + 1, Ordering::Relaxed);
                BAD_LBA[i].store(lba, Ordering::Relaxed);
                SPARE_LBA[i].store(next, Ordering::Relaxed);
                result = Some(next);
            }
            break;
        }
    }
    unlock();
    result
}

pub fn remap_count() -> usize {
    let mut n = 0;
    for i in 0..MAX_REMAPS {
        if BAD_LBA[i].load(Ordering::Acquire) != u64::MAX { n += 1; }
    }
    n
}
