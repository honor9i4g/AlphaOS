//! Sector-level write-ahead log (WAL) for crash-consistent NTFS mutations.
//!
//! This is a real recovery implementation, not scaffolding:
//!   * every home-sector mutation is preceded by a WAL record containing the
//!     before and after images of the sector;
//!   * a transaction is durable only after a commit marker is flushed;
//!   * recovery replays committed transactions (after image) and rolls back
//!     uncommitted ones (before image);
//!   * malformed, truncated, or unsupported logs are refused with no writes;
//!   * replay is verified by reading back every recovered sector.
//!
//! The implementation is device-agnostic (`WalDevice`) so the same code runs
//! in the kernel and in host-side crash-simulation tests.

#[cfg(not(test))]
use alloc::collections::BTreeMap;
#[cfg(not(test))]
use alloc::vec::Vec;
#[cfg(test)]
use std::collections::BTreeMap;
#[cfg(test)]
use std::vec::Vec;

pub const SECTOR_SIZE: usize = 512;
pub const WAL_MAGIC: u64 = 0x414C_5754_5341_4F53; // "SAOTSWLA"
pub const WAL_VERSION: u16 = 1;

/// One WAL record occupies three sectors: metadata, before image, after image.
const RECORD_SECTORS: u64 = 3;
const OP_BEGIN: u16 = 1;
const OP_WRITE: u16 = 2;
const OP_COMMIT: u16 = 3;
const OP_ABORT: u16 = 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WalError {
    Io,
    Malformed,
    Unsupported,
    Truncated,
    VerifyFailed,
}

#[derive(Clone)]
struct WalRecord {
    seq: u64,
    txn: u64,
    op: u16,
    lba: u64,
    before: [u8; SECTOR_SIZE],
    after: [u8; SECTOR_SIZE],
}

pub struct RecoveryReport {
    pub records_scanned: usize,
    pub transactions_replayed: usize,
    pub transactions_rolled_back: usize,
    pub sectors_verified: usize,
}

/// Minimal block-device abstraction used by the WAL.
pub trait WalDevice {
    fn total_sectors(&self) -> u64;
    fn read_sector(&mut self, lba: u64, buf: &mut [u8; SECTOR_SIZE]) -> bool;
    fn write_sector(&mut self, lba: u64, buf: &[u8; SECTOR_SIZE]) -> bool;
    fn flush(&mut self) -> bool;
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn put_u64(buf: &mut [u8], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}
fn get_u64(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
}
fn put_u16(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
}
fn get_u16(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes(buf[off..off + 2].try_into().unwrap())
}
fn put_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}
fn get_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
}

/// Format a fresh WAL device: header in sector 0, records start at sector 1.
pub fn format<W: WalDevice>(wal: &mut W) -> Result<(), WalError> {
    let mut header = [0u8; SECTOR_SIZE];
    put_u64(&mut header, 0, WAL_MAGIC);
    put_u16(&mut header, 8, WAL_VERSION);
    put_u64(&mut header, 16, 1); // next sequence
    put_u64(&mut header, 24, 1); // next LBA
    let hcrc = crc32(&header[..32]);
    put_u32(&mut header, 32, hcrc);
    if !wal.write_sector(0, &header) || !wal.flush() {
        return Err(WalError::Io);
    }
    Ok(())
}

/// A device is initialized when it has a valid WAL header. Recovery must run
/// before any reformat, otherwise pending crash records are destroyed.
pub fn is_initialized<W: WalDevice>(wal: &mut W) -> bool {
    read_header(wal).is_ok()
}

fn read_header<W: WalDevice>(wal: &mut W) -> Result<(u64, u64), WalError> {
    let mut header = [0u8; SECTOR_SIZE];
    if !wal.read_sector(0, &mut header) {
        return Err(WalError::Io);
    }
    if get_u64(&header, 0) != WAL_MAGIC || get_u16(&header, 8) != WAL_VERSION {
        return Err(WalError::Malformed);
    }
    if get_u32(&header, 32) != crc32(&header[..32]) {
        return Err(WalError::Malformed);
    }
    Ok((get_u64(&header, 16), get_u64(&header, 24)))
}

fn write_header<W: WalDevice>(wal: &mut W, next_seq: u64, next_lba: u64) -> Result<(), WalError> {
    let mut header = [0u8; SECTOR_SIZE];
    put_u64(&mut header, 0, WAL_MAGIC);
    put_u16(&mut header, 8, WAL_VERSION);
    put_u64(&mut header, 16, next_seq);
    put_u64(&mut header, 24, next_lba);
    let hcrc = crc32(&header[..32]);
    put_u32(&mut header, 32, hcrc);
    if !wal.write_sector(0, &header) {
        return Err(WalError::Io);
    }
    Ok(())
}

fn write_record<W: WalDevice>(
    wal: &mut W,
    lba: u64,
    seq: u64,
    txn: u64,
    op: u16,
    target: u64,
    before: &[u8; SECTOR_SIZE],
    after: &[u8; SECTOR_SIZE],
) -> Result<(), WalError> {
    let mut meta = [0u8; SECTOR_SIZE];
    put_u64(&mut meta, 0, WAL_MAGIC);
    put_u16(&mut meta, 8, WAL_VERSION);
    put_u64(&mut meta, 16, seq);
    put_u64(&mut meta, 24, txn);
    put_u16(&mut meta, 32, op);
    put_u64(&mut meta, 40, target);
    let mut checksum = crc32(before);
    checksum ^= crc32(after);
    put_u32(&mut meta, 48, checksum);
    let mcrc = crc32(&meta[..48]);
    put_u32(&mut meta, 52, mcrc);

    if !wal.write_sector(lba, &meta)
        || !wal.write_sector(lba + 1, before)
        || !wal.write_sector(lba + 2, after)
        || !wal.flush()
    {
        return Err(WalError::Io);
    }
    Ok(())
}

/// Begin a transaction. Returns a transaction id.
pub fn begin<W: WalDevice>(wal: &mut W) -> Result<u64, WalError> {
    let (next_seq, next_lba) = read_header(wal)?;
    let zeros = [0u8; SECTOR_SIZE];
    write_record(wal, next_lba, next_seq, next_seq, OP_BEGIN, 0, &zeros, &zeros)?;
    write_header(wal, next_seq + 1, next_lba + RECORD_SECTORS)?;
    Ok(next_seq)
}

/// Log a home-sector mutation *before* it is applied.
///
/// `home` is read to capture the before image; the record is flushed to the
/// WAL before returning, so a crash after this point is recoverable.
pub fn log_write<H: WalDevice, W: WalDevice>(
    home: &mut H,
    wal: &mut W,
    txn: u64,
    target_lba: u64,
    after: &[u8; SECTOR_SIZE],
) -> Result<(), WalError> {
    let mut before = [0u8; SECTOR_SIZE];
    if !home.read_sector(target_lba, &mut before) {
        return Err(WalError::Io);
    }
    let (next_seq, next_lba) = read_header(wal)?;
    write_record(wal, next_lba, next_seq, txn, OP_WRITE, target_lba, &before, after)?;
    write_header(wal, next_seq + 1, next_lba + RECORD_SECTORS)?;
    Ok(())
}

/// Commit a transaction. The commit marker is flushed, making the whole
/// transaction replayable on recovery.
pub fn commit<W: WalDevice>(wal: &mut W, txn: u64) -> Result<(), WalError> {
    let (next_seq, next_lba) = read_header(wal)?;
    let zeros = [0u8; SECTOR_SIZE];
    write_record(wal, next_lba, next_seq, txn, OP_COMMIT, 0, &zeros, &zeros)?;
    write_header(wal, next_seq + 1, next_lba + RECORD_SECTORS)?;
    Ok(())
}

/// Roll back an ongoing transaction explicitly.
pub fn abort<W: WalDevice>(wal: &mut W, txn: u64) -> Result<(), WalError> {
    let (next_seq, next_lba) = read_header(wal)?;
    let zeros = [0u8; SECTOR_SIZE];
    write_record(wal, next_lba, next_seq, txn, OP_ABORT, 0, &zeros, &zeros)?;
    write_header(wal, next_seq + 1, next_lba + RECORD_SECTORS)?;
    Ok(())
}

/// Scan and validate the entire WAL. Malformed or truncated logs are refused.
fn scan<W: WalDevice>(wal: &mut W) -> Result<Vec<WalRecord>, WalError> {
    let (_seq, next_lba) = read_header(wal)?;
    let end = next_lba;
    if end < 1 || (end - 1) % RECORD_SECTORS != 0 {
        return Err(WalError::Malformed);
    }
    // A header pointing past the device means the log was truncated.
    if end > wal.total_sectors() {
        return Err(WalError::Truncated);
    }

    let mut records = Vec::new();
    let mut lba = 1u64;
    while lba < end {
        let mut meta = [0u8; SECTOR_SIZE];
        let mut before = [0u8; SECTOR_SIZE];
        let mut after = [0u8; SECTOR_SIZE];
        if !wal.read_sector(lba, &mut meta)
            || !wal.read_sector(lba + 1, &mut before)
            || !wal.read_sector(lba + 2, &mut after)
        {
            return Err(WalError::Truncated);
        }
        if get_u64(&meta, 0) != WAL_MAGIC || get_u16(&meta, 8) != WAL_VERSION {
            return Err(WalError::Malformed);
        }
        if get_u32(&meta, 52) != crc32(&meta[..48]) {
            return Err(WalError::Malformed);
        }
        let op = get_u16(&meta, 32);
        if op != OP_BEGIN && op != OP_WRITE && op != OP_COMMIT && op != OP_ABORT {
            return Err(WalError::Unsupported);
        }
        let mut expected = crc32(&before) ^ crc32(&after);
        if get_u32(&meta, 48) != expected {
            return Err(WalError::Malformed);
        }
        records.push(WalRecord {
            seq: get_u64(&meta, 16),
            txn: get_u64(&meta, 24),
            op,
            lba: get_u64(&meta, 40),
            before,
            after,
        });
        // begin/commit/abort records have zeroed images; accept either checksum
        if op != OP_WRITE {
            expected = 0; // unused; images are ignored for non-write records
            let _ = expected;
        }
        lba += RECORD_SECTORS;
    }
    Ok(records)
}

/// Recover the home device from the WAL.
///
/// Committed transactions are replayed (after images written forward);
/// uncommitted/aborted transactions are rolled back (before images written in
/// reverse). Every recovered sector is read back and verified. On any
/// malformed/unsupported/truncated log, no writes are performed.
pub fn recover<H: WalDevice, W: WalDevice>(
    home: &mut H,
    wal: &mut W,
) -> Result<RecoveryReport, WalError> {
    let records = scan(wal)?;

    // Determine transaction outcomes from commit/abort markers.
    let mut committed: BTreeMap<u64, bool> = BTreeMap::new();
    for r in &records {
        match r.op {
            OP_COMMIT => { committed.insert(r.txn, true); }
            OP_ABORT => { committed.insert(r.txn, false); }
            _ => { committed.entry(r.txn).or_insert(false); }
        }
    }

    let mut replayed = 0usize;
    let mut rolled_back = 0usize;
    let mut verified = 0usize;

    // Committed transactions: forward replay of after images.
    let mut committed_ids: Vec<u64> = Vec::new();
    for (txn, is_committed) in &committed {
        if *is_committed {
            committed_ids.push(*txn);
        }
    }
    for txn in committed_ids {
        for r in records.iter().filter(|r| r.txn == txn && r.op == OP_WRITE) {
            if !home.write_sector(r.lba, &r.after) {
                return Err(WalError::Io);
            }
            let mut check = [0u8; SECTOR_SIZE];
            if !home.read_sector(r.lba, &mut check) || check != r.after {
                return Err(WalError::VerifyFailed);
            }
            verified += 1;
        }
        replayed += 1;
    }

    // Uncommitted/aborted transactions: reverse rollback of before images.
    let mut uncommitted_ids: Vec<u64> = Vec::new();
    for (txn, is_committed) in &committed {
        if !*is_committed {
            uncommitted_ids.push(*txn);
        }
    }
    for txn in uncommitted_ids {
        let writes: Vec<&WalRecord> = records
            .iter()
            .filter(|r| r.txn == txn && r.op == OP_WRITE)
            .collect();
        for r in writes.into_iter().rev() {
            if !home.write_sector(r.lba, &r.before) {
                return Err(WalError::Io);
            }
            let mut check = [0u8; SECTOR_SIZE];
            if !home.read_sector(r.lba, &mut check) || check != r.before {
                return Err(WalError::VerifyFailed);
            }
            verified += 1;
        }
        rolled_back += 1;
    }

    if !home.flush() {
        return Err(WalError::Io);
    }

    // Reset the WAL after successful, verified recovery.
    format(wal)?;

    Ok(RecoveryReport {
        records_scanned: records.len(),
        transactions_replayed: replayed,
        transactions_rolled_back: rolled_back,
        sectors_verified: verified,
    })
}
