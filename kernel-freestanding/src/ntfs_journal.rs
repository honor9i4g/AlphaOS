//! Fail-closed parser for NTFS `$LogFile` restart pages.
//!
//! This module deliberately stops at restart-area validation.  It is the
//! first prerequisite for recovery, not a recovery implementation: callers
//! must never treat a successfully parsed page as permission to write.  Redo
//! and undo record parsing is still required before mutations can be enabled.

use alloc::vec::Vec;

pub const SECTOR_SIZE: usize = 512;
pub const LOG_PAGE_SIZE: usize = 4096;
pub const RESTART_HEADER_SIZE: usize = 32;
pub const RESTART_AREA_SIZE: usize = 48;
pub const LOG_CLIENT_RECORD_SIZE: usize = 0xa0;
pub const LOG_RECORD_HEADER_SIZE: usize = 0x30;
pub const LOG_RECORD_PAGE_HEADER_SIZE: usize = 0x28;
pub const LOG_RECORD_PAGE_DATA_OFFSET: usize = 0x40;
pub const LOG_RECORD_PAGE_END: u32 = 1;
pub const LOG_RECORD_MULTI_PAGE: u16 = 1;
pub const LFS_CLIENT_RECORD: u32 = 1;
pub const VOLUME_IS_CLEAN: u16 = 0x0002;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Truncated,
    InvalidSignature,
    UnsupportedVersion,
    InvalidPageSize,
    InvalidFixup,
    InvalidRestartArea,
    UnsupportedJournalState,
    InvalidRecordType,
    TruncatedRecord,
    RecordTooLarge,
    AllocationFailed,
    InvalidRecordPage,
    IoError,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RestartPage {
    pub current_lsn: u64,
    pub system_page_size: usize,
    pub log_page_size: usize,
    pub volume_is_clean: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LogRecordFields<'a> {
    pub lsn: u64,
    pub previous_lsn: u64,
    pub undo_next_lsn: u64,
    pub client_id: [u8; 4],
    pub transaction_id: u32,
    pub flags: u16,
    pub client_data: &'a [u8],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LogRecord<'a> {
    pub lsn: u64,
    pub previous_lsn: u64,
    pub undo_next_lsn: u64,
    pub client_id: [u8; 4],
    pub transaction_id: u32,
    pub flags: u16,
    pub client_data: &'a [u8],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LogRecordPage {
    pub lsn: u64,
    pub record: Vec<u8>,
}

fn le16(bytes: &[u8], offset: usize) -> Result<u16, Error> {
    let end = offset.checked_add(2).ok_or(Error::Truncated)?;
    let pair: [u8; 2] = bytes
        .get(offset..end)
        .ok_or(Error::Truncated)?
        .try_into()
        .map_err(|_| Error::Truncated)?;
    Ok(u16::from_le_bytes(pair))
}

fn le32(bytes: &[u8], offset: usize) -> Result<u32, Error> {
    let end = offset.checked_add(4).ok_or(Error::Truncated)?;
    let word: [u8; 4] = bytes
        .get(offset..end)
        .ok_or(Error::Truncated)?
        .try_into()
        .map_err(|_| Error::Truncated)?;
    Ok(u32::from_le_bytes(word))
}

fn le64(bytes: &[u8], offset: usize) -> Result<u64, Error> {
    let end = offset.checked_add(8).ok_or(Error::Truncated)?;
    let word: [u8; 8] = bytes
        .get(offset..end)
        .ok_or(Error::Truncated)?
        .try_into()
        .map_err(|_| Error::Truncated)?;
    Ok(u64::from_le_bytes(word))
}

fn valid_page_size(size: usize) -> bool {
    size >= SECTOR_SIZE && size <= 64 * 1024 && size.is_power_of_two()
}

/// Encodes one LFS client-record header and its opaque client data.
///
/// The returned bytes are not a complete `$LogFile` page. The caller must
/// still assign valid LSNs, update restart/checkpoint state, pack the record
/// into a protected `RCRD` page, persist tail copies in the required order,
/// and flush the log before writing home metadata.
pub fn encode_log_record(fields: LogRecordFields<'_>) -> Result<Vec<u8>, Error> {
    let data_len = u32::try_from(fields.client_data.len()).map_err(|_| Error::RecordTooLarge)?;
    let total_len = LOG_RECORD_HEADER_SIZE
        .checked_add(fields.client_data.len())
        .ok_or(Error::RecordTooLarge)?;
    let mut record = Vec::new();
    record
        .try_reserve_exact(total_len)
        .map_err(|_| Error::AllocationFailed)?;
    record.resize(total_len, 0);

    record[0..8].copy_from_slice(&fields.lsn.to_le_bytes());
    record[8..16].copy_from_slice(&fields.previous_lsn.to_le_bytes());
    record[16..24].copy_from_slice(&fields.undo_next_lsn.to_le_bytes());
    record[24..28].copy_from_slice(&data_len.to_le_bytes());
    record[28..32].copy_from_slice(&fields.client_id);
    record[32..36].copy_from_slice(&LFS_CLIENT_RECORD.to_le_bytes());
    record[36..40].copy_from_slice(&fields.transaction_id.to_le_bytes());
    record[40..42].copy_from_slice(&fields.flags.to_le_bytes());
    record[LOG_RECORD_HEADER_SIZE..].copy_from_slice(fields.client_data);
    Ok(record)
}

/// Parses an LFS client-record header and borrows its client data.
///
/// Bytes after the client-data length are ignored because the containing
/// `RCRD` page owns record alignment and may hold further records.
pub fn parse_log_record(bytes: &[u8]) -> Result<LogRecord<'_>, Error> {
    if bytes.len() < LOG_RECORD_HEADER_SIZE {
        return Err(Error::TruncatedRecord);
    }
    if le32(bytes, 32)? != LFS_CLIENT_RECORD {
        return Err(Error::InvalidRecordType);
    }
    let data_len = usize::try_from(le32(bytes, 24)?).map_err(|_| Error::RecordTooLarge)?;
    let data_end = LOG_RECORD_HEADER_SIZE
        .checked_add(data_len)
        .ok_or(Error::RecordTooLarge)?;
    let client_data = bytes
        .get(LOG_RECORD_HEADER_SIZE..data_end)
        .ok_or(Error::TruncatedRecord)?;
    let client_id: [u8; 4] = bytes[28..32]
        .try_into()
        .map_err(|_| Error::TruncatedRecord)?;
    Ok(LogRecord {
        lsn: le64(bytes, 0)?,
        previous_lsn: le64(bytes, 8)?,
        undo_next_lsn: le64(bytes, 16)?,
        client_id,
        transaction_id: le32(bytes, 36)?,
        flags: le16(bytes, 40)?,
        client_data,
    })
}

/// Encodes one complete client record in a USA-protected 4 KiB `RCRD` page.
///
/// This builds an in-memory page only. It does not allocate an LSN, update the
/// restart area, append to `$LogFile`, or make home-metadata writes safe.
pub fn encode_log_record_page(record: &[u8], update_sequence: u16) -> Result<Vec<u8>, Error> {
    let parsed = parse_log_record(record)?;
    if parsed.flags & LOG_RECORD_MULTI_PAGE != 0 {
        return Err(Error::InvalidRecordPage);
    }
    let record_len = LOG_RECORD_HEADER_SIZE
        .checked_add(parsed.client_data.len())
        .ok_or(Error::RecordTooLarge)?;
    if record_len != record.len() {
        return Err(Error::InvalidRecordPage);
    }

    let aligned_record_len = record_len.checked_add(7).ok_or(Error::RecordTooLarge)? & !7;
    let next_record_offset = LOG_RECORD_PAGE_DATA_OFFSET
        .checked_add(aligned_record_len)
        .ok_or(Error::RecordTooLarge)?;
    if next_record_offset > LOG_PAGE_SIZE || next_record_offset > usize::from(u16::MAX) {
        return Err(Error::RecordTooLarge);
    }

    let usa_count = LOG_PAGE_SIZE / SECTOR_SIZE + 1;
    let usa_end = LOG_RECORD_PAGE_HEADER_SIZE
        .checked_add(usa_count.checked_mul(2).ok_or(Error::InvalidFixup)?)
        .ok_or(Error::InvalidFixup)?;
    if usa_end > LOG_RECORD_PAGE_DATA_OFFSET {
        return Err(Error::InvalidFixup);
    }

    let mut page = Vec::new();
    page.try_reserve_exact(LOG_PAGE_SIZE)
        .map_err(|_| Error::AllocationFailed)?;
    page.resize(LOG_PAGE_SIZE, 0);

    page[0..4].copy_from_slice(b"RCRD");
    page[4..6].copy_from_slice(&(LOG_RECORD_PAGE_HEADER_SIZE as u16).to_le_bytes());
    page[6..8].copy_from_slice(&(usa_count as u16).to_le_bytes());
    page[8..16].copy_from_slice(&parsed.lsn.to_le_bytes());
    page[16..20].copy_from_slice(&LOG_RECORD_PAGE_END.to_le_bytes());
    page[20..22].copy_from_slice(&1u16.to_le_bytes());
    page[22..24].copy_from_slice(&1u16.to_le_bytes());
    page[24..26].copy_from_slice(&(next_record_offset as u16).to_le_bytes());
    page[32..40].copy_from_slice(&parsed.lsn.to_le_bytes());
    page[LOG_RECORD_PAGE_DATA_OFFSET..LOG_RECORD_PAGE_DATA_OFFSET + record_len]
        .copy_from_slice(record);

    page[LOG_RECORD_PAGE_HEADER_SIZE..LOG_RECORD_PAGE_HEADER_SIZE + 2]
        .copy_from_slice(&update_sequence.to_le_bytes());
    for sector in 1..usa_count {
        let trailer = sector
            .checked_mul(SECTOR_SIZE)
            .and_then(|start| start.checked_sub(2))
            .ok_or(Error::InvalidFixup)?;
        let usa_entry = LOG_RECORD_PAGE_HEADER_SIZE + sector * 2;
        let original = [page[trailer], page[trailer + 1]];
        page[usa_entry..usa_entry + 2].copy_from_slice(&original);
        page[trailer..trailer + 2].copy_from_slice(&update_sequence.to_le_bytes());
    }

    Ok(page)
}

/// Validates a single-record `RCRD` page and returns its deprotected record.
pub fn parse_log_record_page(page: &[u8]) -> Result<LogRecordPage, Error> {
    if page.len() != LOG_PAGE_SIZE || &page[..4] != b"RCRD" {
        return Err(Error::InvalidRecordPage);
    }

    let usa_offset = usize::from(le16(page, 4)?);
    let usa_count = usize::from(le16(page, 6)?);
    let expected_usa_count = LOG_PAGE_SIZE / SECTOR_SIZE + 1;
    let usa_end = usa_offset
        .checked_add(usa_count.checked_mul(2).ok_or(Error::InvalidFixup)?)
        .ok_or(Error::InvalidFixup)?;
    if usa_offset != LOG_RECORD_PAGE_HEADER_SIZE
        || usa_count != expected_usa_count
        || usa_end > LOG_RECORD_PAGE_DATA_OFFSET
    {
        return Err(Error::InvalidFixup);
    }

    let update_sequence = le16(page, usa_offset)?;
    let mut deprotected = Vec::new();
    deprotected
        .try_reserve_exact(page.len())
        .map_err(|_| Error::AllocationFailed)?;
    deprotected.extend_from_slice(page);
    for sector in 1..usa_count {
        let trailer = sector
            .checked_mul(SECTOR_SIZE)
            .and_then(|start| start.checked_sub(2))
            .ok_or(Error::InvalidFixup)?;
        if le16(page, trailer)? != update_sequence {
            return Err(Error::InvalidFixup);
        }
        let usa_entry = usa_offset + sector * 2;
        deprotected[trailer..trailer + 2].copy_from_slice(&page[usa_entry..usa_entry + 2]);
    }

    if le32(&deprotected, 16)? != LOG_RECORD_PAGE_END
        || le16(&deprotected, 20)? != 1
        || le16(&deprotected, 22)? != 1
    {
        return Err(Error::InvalidRecordPage);
    }
    let next_record_offset = usize::from(le16(&deprotected, 24)?);
    if next_record_offset < LOG_RECORD_PAGE_DATA_OFFSET
        || next_record_offset > LOG_PAGE_SIZE
        || next_record_offset % 8 != 0
    {
        return Err(Error::InvalidRecordPage);
    }

    let record_area = &deprotected[LOG_RECORD_PAGE_DATA_OFFSET..next_record_offset];
    let parsed = parse_log_record(record_area)?;
    if parsed.flags & LOG_RECORD_MULTI_PAGE != 0 {
        return Err(Error::InvalidRecordPage);
    }
    let record_len = LOG_RECORD_HEADER_SIZE
        .checked_add(parsed.client_data.len())
        .ok_or(Error::RecordTooLarge)?;
    let aligned_record_len = record_len.checked_add(7).ok_or(Error::RecordTooLarge)? & !7;
    if LOG_RECORD_PAGE_DATA_OFFSET + aligned_record_len != next_record_offset {
        return Err(Error::InvalidRecordPage);
    }
    let lsn = le64(&deprotected, 8)?;
    if parsed.lsn != lsn || le64(&deprotected, 32)? != lsn {
        return Err(Error::InvalidRecordPage);
    }

    let mut record = Vec::new();
    record
        .try_reserve_exact(record_len)
        .map_err(|_| Error::AllocationFailed)?;
    record.extend_from_slice(&record_area[..record_len]);
    Ok(LogRecordPage { lsn, record })
}

/// Parses and validates one complete `RSTR` restart page.
///
/// `$LogFile` uses NTFS multi-sector transfer protection.  We verify its
/// update-sequence number at each sector boundary before consuming offsets
/// from disk.  `CHKD` pages and all journal versions other than 1.1 are
/// intentionally refused because this kernel cannot recover them yet.
pub fn parse_restart_page(page: &[u8]) -> Result<RestartPage, Error> {
    if page.len() < RESTART_HEADER_SIZE {
        return Err(Error::Truncated);
    }
    if &page[..4] != b"RSTR" {
        return Err(Error::InvalidSignature);
    }

    let system_page_size = usize::try_from(le32(page, 16)?).map_err(|_| Error::InvalidPageSize)?;
    let log_page_size = usize::try_from(le32(page, 20)?).map_err(|_| Error::InvalidPageSize)?;
    if !valid_page_size(system_page_size)
        || !valid_page_size(log_page_size)
        || page.len() < system_page_size
    {
        return Err(Error::InvalidPageSize);
    }
    if le16(page, 26)? != 1 || le16(page, 28)? != 1 {
        return Err(Error::UnsupportedVersion);
    }

    let usa_offset = usize::from(le16(page, 4)?);
    let usa_count = usize::from(le16(page, 6)?);
    let expected_usa_count = system_page_size / SECTOR_SIZE + 1;
    let usa_end = usa_offset
        .checked_add(usa_count.checked_mul(2).ok_or(Error::InvalidFixup)?)
        .ok_or(Error::InvalidFixup)?;
    if usa_offset < RESTART_HEADER_SIZE
        || usa_count != expected_usa_count
        || usa_end > system_page_size
    {
        return Err(Error::InvalidFixup);
    }
    let usn = le16(page, usa_offset)?;
    for sector in 1..usa_count {
        let trailer = sector
            .checked_mul(SECTOR_SIZE)
            .and_then(|start| start.checked_sub(2))
            .ok_or(Error::InvalidFixup)?;
        if le16(page, trailer)? != usn {
            return Err(Error::InvalidFixup);
        }
    }

    let restart_offset = usize::from(le16(page, 24)?);
    let restart_end = restart_offset
        .checked_add(RESTART_AREA_SIZE)
        .ok_or(Error::InvalidRestartArea)?;
    if restart_offset < usa_end || restart_offset % 8 != 0 || restart_end > system_page_size {
        return Err(Error::InvalidRestartArea);
    }
    let current_lsn = le64(page, restart_offset)?;
    let log_clients = usize::from(le16(page, restart_offset + 8)?);
    let flags = le16(page, restart_offset + 14)?;
    let restart_area_length = usize::from(le16(page, restart_offset + 20)?);
    let client_array_offset = usize::from(le16(page, restart_offset + 22)?);
    let minimum_area_length = client_array_offset
        .checked_add(
            log_clients
                .checked_mul(LOG_CLIENT_RECORD_SIZE)
                .ok_or(Error::InvalidRestartArea)?,
        )
        .ok_or(Error::InvalidRestartArea)?;
    if restart_area_length < RESTART_AREA_SIZE
        || restart_area_length < minimum_area_length
        || restart_offset
            .checked_add(restart_area_length)
            .ok_or(Error::InvalidRestartArea)?
            > system_page_size
    {
        return Err(Error::InvalidRestartArea);
    }

    Ok(RestartPage {
        current_lsn,
        system_page_size,
        log_page_size,
        volume_is_clean: flags & VOLUME_IS_CLEAN != 0,
    })
}

/// Returns the newest valid restart page from the two duplicated journal
/// pages.  A dirty page is deliberately reported as unsupported until redo/
/// undo record replay is implemented.
pub fn select_clean_restart_page(logfile: &[u8]) -> Result<RestartPage, Error> {
    let first = parse_restart_page(logfile)?;
    let second_offset = first.system_page_size;
    let second_end = second_offset
        .checked_add(first.system_page_size)
        .ok_or(Error::Truncated)?;
    let second = parse_restart_page(
        logfile
            .get(second_offset..second_end)
            .ok_or(Error::Truncated)?,
    );
    let newest = match second {
        Ok(page) if page.current_lsn > first.current_lsn => page,
        Ok(_) | Err(_) => first,
    };
    if newest.volume_is_clean {
        Ok(newest)
    } else {
        Err(Error::UnsupportedJournalState)
    }
}
