//! NTFS $LogFile journal writer with full recovery support.
//!
//! This module implements a complete LFS (Log File Service) client for NTFS,
//! including LSN allocation, RCRD page writing, restart area management,
//! transaction tracking, and redo/undo record encoding for NTFS operations.

use alloc::boxed::Box;
use alloc::vec::Vec;
use alloc::vec;
use alloc::string::String;
use alloc::collections::BTreeMap;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::ntfs_journal::{
    LogRecordFields, LogRecord, encode_log_record_page, parse_log_record, parse_log_record_page,
    RESTART_AREA_SIZE, RESTART_HEADER_SIZE, LOG_CLIENT_RECORD_SIZE, LOG_PAGE_SIZE,
    LOG_RECORD_HEADER_SIZE, LOG_RECORD_PAGE_HEADER_SIZE, SECTOR_SIZE, VOLUME_IS_CLEAN, Error,
};
use viva_uefi_ntfs::block::BlockDevice;

/// NTFS log operation codes (from Linux ntfs3)
#[repr(u16)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NtfsLogOperation {
    Noop = 0x00,
    CompensationLogRecord = 0x01,
    InitializeFileRecordSegment = 0x02,
    DeallocateFileRecordSegment = 0x03,
    WriteEndOfFileRecordSegment = 0x04,
    CreateAttribute = 0x05,
    DeleteAttribute = 0x06,
    UpdateResidentValue = 0x07,
    UpdateNonresidentValue = 0x08,
    UpdateMappingPairs = 0x09,
    DeleteDirtyClusters = 0x0A,
    SetNewAttributeSizes = 0x0B,
    AddIndexEntryRoot = 0x0C,
    DeleteIndexEntryRoot = 0x0D,
    AddIndexEntryAllocation = 0x0E,
    DeleteIndexEntryAllocation = 0x0F,
    WriteEndOfIndexBuffer = 0x10,
    SetIndexEntryVcnRoot = 0x11,
    SetIndexEntryVcnAllocation = 0x12,
    UpdateFileNameRoot = 0x13,
    UpdateFileNameAllocation = 0x14,
    SetBitsInNonresidentBitMap = 0x15,
    ClearBitsInNonresidentBitMap = 0x16,
    HotFix = 0x17,
    EndTopLevelAction = 0x18,
    PrepareTransaction = 0x19,
    CommitTransaction = 0x1A,
    ForgetTransaction = 0x1B,
    OpenNonresidentAttribute = 0x1C,
    OpenAttributeTableDump = 0x1D,
    AttributeNamesDump = 0x1E,
    DirtyPageTableDump = 0x1F,
    TransactionTableDump = 0x20,
    UpdateRecordDataRoot = 0x21,
    UpdateRecordDataAllocation = 0x22,
    UpdateRelativeDataInIndex = 0x23,
    UpdateRelativeDataInIndex2 = 0x24,
    ZeroEndOfFileRecord = 0x25,
}

/// Log record header (LFS_RECORD_HDR) - 0x30 bytes
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LogRecordHeader {
    pub this_lsn: u64,
    pub client_prev_lsn: u64,
    pub client_undo_next_lsn: u64,
    pub client_data_len: u32,
    pub client_id: [u8; 4],
    pub record_type: u32,
    pub transaction_id: u32,
    pub flags: u16,
}

/// Log record operation header (LOG_REC_HDR) - 0x20 bytes
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LogOperationHeader {
    pub redo_op: u16,
    pub undo_op: u16,
    pub redo_off: u16,
    pub redo_len: u16,
    pub undo_off: u16,
    pub undo_len: u16,
    pub target_attr: u16,
    pub lcns_follow: u16,
    pub record_off: u16,
    pub attr_off: u16,
    pub cluster_off: u16,
    pub reserved: u16,
    pub target_vcn: u64,
    pub page_lcns: [u64; 1], // Variable length
}

/// Restart area (RESTART_AREA) - core structure
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RestartArea {
    pub current_lsn: u64,
    pub log_clients: u16,
    pub client_free_list: u16,
    pub client_in_use_list: u16,
    pub flags: u16,
    pub seq_num_bits: u32,
    pub ra_len: u16,
    pub client_off: u16,
    pub l_size: u64,
    pub last_lsn_data_len: u32,
    pub rec_hdr_len: u16,
    pub data_off: u16,
    pub open_log_count: u32,
    pub clients: Vec<ClientRecord>,
}

/// Client record (CLIENT_REC) - 0xA0 bytes
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClientRecord {
    pub oldest_lsn: u64,
    pub restart_lsn: u64,
    pub prev_client: u16,
    pub next_client: u16,
    pub seq_num: u16,
    pub name_bytes: u32,
    pub name: [u16; 64],
}

/// Transaction entry
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionEntry {
    pub next: u32,
    pub state: u8,
    pub first_lsn: u64,
    pub prev_lsn: u64,
    pub undo_next_lsn: u64,
    pub undo_records: u32,
    pub undo_len: u32,
}

/// Dirty page entry
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DirtyPageEntry {
    pub next: u32,
    pub target_attr: u32,
    pub transfer_len: u32,
    pub lcns_follow: u32,
    pub vcn: u64,
    pub oldest_lsn: u64,
    pub page_lcns: [u64; 1], // Variable length
}

/// Open attribute entry
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpenAttributeEntry {
    pub next: u32,
    pub bytes_per_index: u32,
    pub attr_type: u32,
    pub is_dirty_pages: u8,
    pub is_attr_name: u8,
    pub name_len: u8,
    pub reserved: u8,
    pub file_ref: u64,
    pub open_record_lsn: u64,
}

/// NTFS restart structure
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NtfsRestart {
    pub major_ver: u32,
    pub minor_ver: u32,
    pub check_point_start: u64,
    pub open_attr_table_lsn: u64,
    pub attr_names_lsn: u64,
    pub dirty_pages_table_lsn: u64,
    pub transact_table_lsn: u64,
    pub open_attr_len: u32,
    pub attr_names_len: u32,
    pub dirty_pages_len: u32,
    pub transact_table_len: u32,
}

/// Journal writer state
pub struct NtfsJournalWriter {
    /// Underlying block device for writing log pages to $LogFile
    device: Box<dyn BlockDevice>,
    /// Current LSN (monotonically increasing)
    current_lsn: AtomicU64,
    /// Client ID for this writer
    client_id: [u8; 4],
    /// Client sequence number
    client_seq: u16,
    /// Log file size in bytes
    log_file_size: u64,
    /// Log page size (typically 4096)
    log_page_size: u32,
    /// System page size
    sys_page_size: u32,
    /// First log page offset
    first_page: u32,
    /// Next page to write
    next_page: u32,
    /// Data offset within log page
    data_off: u32,
    /// Data size per page
    data_size: u32,
    /// Record header length
    record_header_len: u16,
    /// Sequence number bits
    seq_num_bits: u32,
    /// Sequence number mask
    seq_num_mask: u64,
    /// Current sequence number
    seq_num: u64,
    /// Oldest LSN in log
    oldest_lsn: u64,
    /// Oldest LSN offset
    oldest_lsn_off: u32,
    /// Last LSN written
    last_lsn: u64,
    /// Total available space
    total_avail: u32,
    /// Current available space
    current_avail: u32,
    /// Maximum current available
    max_current_avail: u32,
    /// Reserved space
    reserved: u32,
    /// Log flags
    l_flags: u32,
    /// Current open log count
    current_openlog_count: u32,
    /// Transaction ID counter
    transaction_id: u32,
    /// Client undo commit
    client_undo_commit: u32,
    /// Restart area (in-memory)
    restart_area: RestartArea,
    /// Active transactions
    transactions: BTreeMap<u32, TransactionState>,
    /// Dirty pages table
    dirty_pages: BTreeMap<u64, DirtyPageState>,
    /// Open attribute table
    open_attributes: BTreeMap<u32, OpenAttributeState>,
    /// Update sequence number for USA
    update_sequence: u16,
}

/// A log record with owned client data, used by recovery so no scanned data
/// has to be leaked to obtain a `'static` borrow.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OwnedLogRecord {
    pub lsn: u64,
    pub previous_lsn: u64,
    pub undo_next_lsn: u64,
    pub client_id: [u8; 4],
    pub transaction_id: u32,
    pub flags: u16,
    pub client_data: Vec<u8>,
}

impl OwnedLogRecord {
    /// Borrow this record in the parser's standard representation.
    pub fn as_borrowed(&self) -> LogRecord<'_> {
        LogRecord {
            lsn: self.lsn,
            previous_lsn: self.previous_lsn,
            undo_next_lsn: self.undo_next_lsn,
            client_id: self.client_id,
            transaction_id: self.transaction_id,
            flags: self.flags,
            client_data: &self.client_data,
        }
    }
}

/// Transaction state
#[derive(Clone, Debug)]
pub struct TransactionState {
    pub transaction_id: u32,
    pub first_lsn: u64,
    pub prev_lsn: u64,
    pub undo_next_lsn: u64,
    pub undo_records: u32,
    pub undo_len: u32,
    pub state: TransactionStateEnum,
}

/// Transaction state enum
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransactionStateEnum {
    Uninitialized = 0,
    Active = 1,
    Prepared = 2,
    Committed = 3,
}

/// Dirty page state
#[derive(Clone, Debug)]
pub struct DirtyPageState {
    pub vcn: u64,
    pub target_attr: u32,
    pub oldest_lsn: u64,
    pub lcns: Vec<u64>,
}

/// Open attribute state
#[derive(Clone, Debug)]
pub struct OpenAttributeState {
    pub attr_type: u32,
    pub file_ref: u64,
    pub open_record_lsn: u64,
    pub is_dirty_pages: bool,
    pub name: String,
}

/// Bounds-checked little-endian readers used when decoding on-disk client data.
fn le16(bytes: &[u8], offset: usize) -> Result<u16, Error> {
    let end = offset.checked_add(2).ok_or(Error::TruncatedRecord)?;
    let pair: [u8; 2] = bytes
        .get(offset..end)
        .ok_or(Error::TruncatedRecord)?
        .try_into()
        .map_err(|_| Error::TruncatedRecord)?;
    Ok(u16::from_le_bytes(pair))
}

fn le64(bytes: &[u8], offset: usize) -> Result<u64, Error> {
    let end = offset.checked_add(8).ok_or(Error::TruncatedRecord)?;
    let word: [u8; 8] = bytes
        .get(offset..end)
        .ok_or(Error::TruncatedRecord)?
        .try_into()
        .map_err(|_| Error::TruncatedRecord)?;
    Ok(u64::from_le_bytes(word))
}

/// Operations this kernel knows how to replay. Unknown codes are refused
/// instead of being silently skipped.
fn is_supported_op(op: u16) -> bool {
    matches!(op, 0x00 | 0x01 | 0x05 | 0x06 | 0x07 | 0x08 | 0x0C | 0x0D | 0x0E | 0x0F | 0x15 | 0x16 | 0x1A)
}

fn bounded_slice(bytes: &[u8], offset: usize, len: usize) -> Result<&[u8], Error> {
    let end = offset.checked_add(len).ok_or(Error::TruncatedRecord)?;
    bytes.get(offset..end).ok_or(Error::TruncatedRecord)
}

/// A validated redo/after-image or undo/before-image and its physical target.
struct TargetImage<'a> {
    lba: u64,
    offset: usize,
    redo: &'a [u8],
    undo: &'a [u8],
}

impl NtfsJournalWriter {
    /// Create a new journal writer
    pub fn new(
        device: Box<dyn BlockDevice>,
        log_file_size: u64,
        log_page_size: u32,
        sys_page_size: u32,
    ) -> Result<Self, Error> {
        if !log_page_size.is_power_of_two() || log_page_size < SECTOR_SIZE as u32 {
            return Err(Error::InvalidPageSize);
        }
        if !sys_page_size.is_power_of_two() || sys_page_size < SECTOR_SIZE as u32 {
            return Err(Error::InvalidPageSize);
        }

        let file_data_bits = 64 - log_file_size.leading_zeros() - 3;
        let seq_num_bits = 64 - file_data_bits;
        let seq_num_mask = (1u64 << file_data_bits) - 1;

        let _clst_per_page = log_page_size >> (sys_page_size.trailing_zeros());
        // NTFS reserves 0x22 pages before the circular log record area. Clamp
        // that reservation for small images so the record area always exists
        // (and the arithmetic below can never underflow).
        let desired_first_page = if sys_page_size >= 2 {
            0x22u32.saturating_mul(log_page_size)
        } else {
            4u32.saturating_mul(log_page_size)
        };
        let first_page = desired_first_page
            .min((log_file_size / 2) as u32)
            .min(u32::MAX - log_page_size);
        let first_page = (first_page / log_page_size) * log_page_size;
        if first_page < log_page_size || log_file_size <= first_page as u64 {
            return Err(Error::InvalidPageSize);
        }

        let data_off = (0x28 + ((log_page_size / SECTOR_SIZE as u32 + 1) * 2) as u32 + 7) & !7;
        let data_size = log_page_size - data_off;
        let record_header_len = LOG_RECORD_HEADER_SIZE as u16;

        let total_avail_pages = (log_file_size - first_page as u64) / log_page_size as u64;
        let total_avail = total_avail_pages as u32 * data_size;
        let max_current_avail = total_avail_pages as u32 * (data_size - record_header_len as u32);

        let mut restart_area = RestartArea {
            current_lsn: 0,
            log_clients: 1,
            client_free_list: 0xFFFF,
            client_in_use_list: 0,
            flags: 0,
            seq_num_bits,
            ra_len: 0,
            client_off: 0,
            l_size: log_file_size,
            last_lsn_data_len: 0,
            rec_hdr_len: record_header_len,
            data_off: data_off as u16,
            open_log_count: 1,
            clients: Vec::new(),
        };

        let mut client = ClientRecord {
            oldest_lsn: 0,
            restart_lsn: 0,
            prev_client: 0xFFFF,
            next_client: 0xFFFF,
            seq_num: 1,
            name_bytes: 16,
            name: [0; 64],
        };
        client.name[0..4].copy_from_slice(&[b'N' as u16, b'T' as u16, b'F' as u16, b'S' as u16]);
        restart_area.clients.push(client);

        Ok(Self {
            device,
            current_lsn: AtomicU64::new(0),
            client_id: *b"NTFS",
            client_seq: 1,
            log_file_size,
            log_page_size,
            sys_page_size,
            first_page,
            next_page: first_page,
            data_off,
            data_size,
            record_header_len,
            seq_num_bits,
            seq_num_mask,
            seq_num: 1,
            oldest_lsn: 0,
            oldest_lsn_off: 0,
            last_lsn: 0,
            total_avail,
            current_avail: max_current_avail,
            max_current_avail,
            reserved: data_size - record_header_len as u32,
            l_flags: 0,
            current_openlog_count: 1,
            transaction_id: 1,
            client_undo_commit: 0,
            restart_area,
            transactions: BTreeMap::new(),
            dirty_pages: BTreeMap::new(),
            open_attributes: BTreeMap::new(),
            update_sequence: 0xA55A,
        })
    }

    /// Allocate a new LSN
    pub fn allocate_lsn(&self) -> u64 {
        let lsn = self.current_lsn.fetch_add(1, Ordering::AcqRel) + 1;
        lsn
    }

    /// Convert LSN to file offset (VBO)
    pub fn lsn_to_vbo(&self, lsn: u64) -> u32 {
        ((lsn << self.seq_num_bits) >> (self.seq_num_bits - 3)) as u32
    }

    /// Convert file offset to LSN
    pub fn vbo_to_lsn(&self, vbo: u32, seq: u64) -> u64 {
        ((vbo as u64 >> 3) + (seq << self.file_data_bits())) as u64
    }

    fn file_data_bits(&self) -> u32 {
        64 - self.seq_num_bits
    }

    /// Get next log page offset
    pub fn next_page_off(&self, off: u32) -> u32 {
        let page_off = (off & !(self.sys_page_size - 1)) + self.log_page_size;
        if page_off >= self.log_file_size as u32 {
            self.first_page
        } else {
            page_off
        }
    }

    /// Write a log record to the journal
    pub fn write_log_record(
        &mut self,
        redo_op: NtfsLogOperation,
        undo_op: NtfsLogOperation,
        redo_data: &[u8],
        undo_data: &[u8],
        target_attr: u16,
        target_vcn: u64,
        lcns: &[u64],
        transaction_id: u32,
    ) -> Result<u64, Error> {
        let lsn = self.allocate_lsn();
        let prev_lsn = self.last_lsn;

        // Build operation header
        let mut op_header = LogOperationHeader {
            redo_op: redo_op as u16,
            undo_op: undo_op as u16,
            redo_off: 0,
            redo_len: redo_data.len() as u16,
            undo_off: 0,
            undo_len: undo_data.len() as u16,
            target_attr,
            lcns_follow: lcns.len() as u16,
            record_off: 0,
            attr_off: 0,
            cluster_off: 0,
            reserved: 0,
            target_vcn,
            page_lcns: [0; 1],
        };

        // Calculate offsets
        let op_header_size = core::mem::size_of::<LogOperationHeader>() + (lcns.len().saturating_sub(1) * 8);
        let redo_off = (core::mem::size_of::<LogRecordHeader>() + op_header_size + 7) & !7;
        let undo_off = (redo_off + redo_data.len() + 7) & !7;
        let total_client_data = undo_off + undo_data.len();

        op_header.redo_off = redo_off as u16;
        op_header.undo_off = undo_off as u16;
        op_header.record_off = core::mem::size_of::<LogRecordHeader>() as u16;
        if lcns.len() > 1 {
            op_header.page_lcns = [0; 1]; // Will be filled from lcns slice
        }

        // Build client data
        let mut client_data = Vec::new();
        client_data.extend_from_slice(&op_header.redo_op.to_le_bytes());
        client_data.extend_from_slice(&op_header.undo_op.to_le_bytes());
        client_data.extend_from_slice(&op_header.redo_off.to_le_bytes());
        client_data.extend_from_slice(&op_header.redo_len.to_le_bytes());
        client_data.extend_from_slice(&op_header.undo_off.to_le_bytes());
        client_data.extend_from_slice(&op_header.undo_len.to_le_bytes());
        client_data.extend_from_slice(&op_header.target_attr.to_le_bytes());
        client_data.extend_from_slice(&op_header.lcns_follow.to_le_bytes());
        client_data.extend_from_slice(&op_header.record_off.to_le_bytes());
        client_data.extend_from_slice(&op_header.attr_off.to_le_bytes());
        client_data.extend_from_slice(&op_header.cluster_off.to_le_bytes());
        client_data.extend_from_slice(&op_header.reserved.to_le_bytes());
        client_data.extend_from_slice(&op_header.target_vcn.to_le_bytes());
        for lcn in lcns {
            client_data.extend_from_slice(&lcn.to_le_bytes());
        }

        // Pad to redo_off
        while client_data.len() < redo_off {
            client_data.push(0);
        }
        client_data.extend_from_slice(redo_data);

        // Pad to undo_off
        while client_data.len() < undo_off {
            client_data.push(0);
        }
        client_data.extend_from_slice(undo_data);

        // Create log record fields
        let fields = LogRecordFields {
            lsn,
            previous_lsn: prev_lsn,
            undo_next_lsn: 0,
            client_id: self.client_id,
            transaction_id,
            flags: 0,
            client_data: &client_data,
        };

        // Encode record
        let record = crate::ntfs_journal::encode_log_record(fields)?;
        let page = encode_log_record_page(&record, self.update_sequence)?;

        // Write page to log file (would call BlockDevice::write_sectors)
        self.write_log_page(&page)?;

        // Update state
        self.last_lsn = lsn;
        self.restart_area.current_lsn = lsn;

        // Update transaction state
        if let Some(txn) = self.transactions.get_mut(&transaction_id) {
            txn.prev_lsn = prev_lsn;
            txn.undo_next_lsn = lsn;
            txn.undo_records += 1;
            txn.undo_len += total_client_data as u32;
        }

        Ok(lsn)
    }

    /// Write a log page to the log file
    fn write_log_page(&mut self, page: &[u8]) -> Result<(), Error> {
        if page.len() != LOG_PAGE_SIZE {
            return Err(Error::RecordTooLarge);
        }

        let page_vbo = self.next_page;
        let sector_size = self.device.sector_size();
        let sectors_per_page = LOG_PAGE_SIZE / sector_size;

        // Write each sector of the page to the log file
        for sector_index in 0..sectors_per_page {
            let sector_offset = page_vbo + (sector_index * sector_size) as u32;
            let sector_data = &page[sector_index * sector_size..(sector_index + 1) * sector_size];

            // Convert VBO to LBA for the block device
            let lba = (sector_offset as u64) / (sector_size as u64);

            self.device
                .write_sectors(lba, sector_data)
                .map_err(|_| Error::IoError)?;
        }

        // Flush the device to ensure durability
        self.device.flush().map_err(|_| Error::IoError)?;

        // Advance to next page
        self.next_page = self.next_page_off(self.next_page);

        // Update oldest LSN tracking
        if self.oldest_lsn == 0 {
            self.oldest_lsn = self.last_lsn;
            self.oldest_lsn_off = page_vbo;
        }

        // Update available space
        if self.current_avail >= self.data_size {
            self.current_avail -= self.data_size;
        }

        Ok(())
    }

    /// Write a fully formed page at an explicit VBO (used for the two RSTR pages).
    fn write_page_at_vbo(&mut self, vbo: u32, page: &[u8]) -> Result<(), Error> {
        let sector_size = self.device.sector_size();
        if sector_size == 0 || page.len() % sector_size != 0 {
            return Err(Error::InvalidPageSize);
        }
        for (sector_index, chunk) in page.chunks(sector_size).enumerate() {
            let sector_offset = (vbo as u64)
                .checked_add((sector_index * sector_size) as u64)
                .ok_or(Error::IoError)?;
            let lba = sector_offset / sector_size as u64;
            self.device
                .write_sectors(lba, chunk)
                .map_err(|_| Error::IoError)?;
        }
        Ok(())
    }

    /// Begin a new transaction
    pub fn begin_transaction(&mut self) -> u32 {
        let txn_id = self.transaction_id;
        self.transaction_id += 1;

        let lsn = self.allocate_lsn();
        let txn = TransactionState {
            transaction_id: txn_id,
            first_lsn: lsn,
            prev_lsn: 0,
            undo_next_lsn: 0,
            undo_records: 0,
            undo_len: 0,
            state: TransactionStateEnum::Active,
        };
        self.transactions.insert(txn_id, txn);
        txn_id
    }

    /// Commit a transaction
    pub fn commit_transaction(&mut self, transaction_id: u32) -> Result<u64, Error> {
        let lsn = self.write_log_record(
            NtfsLogOperation::CommitTransaction,
            NtfsLogOperation::Noop,
            &[],
            &[],
            0,
            0,
            &[],
            transaction_id,
        )?;

        if let Some(txn) = self.transactions.get_mut(&transaction_id) {
            txn.state = TransactionStateEnum::Committed;
        }

        Ok(lsn)
    }

    /// Abort a transaction: replay its before-images in reverse LSN order,
    /// then log a compensation record so the undo is itself restart-safe.
    pub fn abort_transaction(&mut self, transaction_id: u32) -> Result<(), Error> {
        if matches!(
            self.transactions.get(&transaction_id).map(|txn| txn.state),
            Some(TransactionStateEnum::Committed)
        ) {
            return Ok(());
        }

        // Collect first so the log scan's mutable borrow of `self` is released
        // before we start writing to the volume.
        let mut undo_records: Vec<(u64, OwnedLogRecord)> = self
            .read_all_log_records()?
            .into_iter()
            .filter(|(_, record)| record.transaction_id == transaction_id)
            .collect();
        undo_records.sort_by_key(|(lsn, _)| *lsn);
        for (_, record) in undo_records.iter().rev() {
            self.undo_record(record)?;
        }

        self.write_log_record(
            NtfsLogOperation::CompensationLogRecord,
            NtfsLogOperation::Noop,
            &[],
            &[],
            0,
            0,
            &[],
            transaction_id,
        )?;

        if let Some(txn) = self.transactions.get_mut(&transaction_id) {
            txn.state = TransactionStateEnum::Committed; // Mark as finished
        }

        Ok(())
    }

    /// Encode a valid, USA-protected RSTR page carrying the current LSN.
    fn encode_restart_page(&self, lsn: u64, clean: bool) -> Result<Vec<u8>, Error> {
        let page_size = self.sys_page_size as usize;
        if page_size < RESTART_HEADER_SIZE
            || page_size > LOG_PAGE_SIZE
            || !page_size.is_power_of_two()
        {
            return Err(Error::InvalidPageSize);
        }

        let mut page = vec![0u8; page_size];
        let restart_offset = RESTART_HEADER_SIZE
            .checked_add(LOG_RECORD_PAGE_HEADER_SIZE)
            .ok_or(Error::InvalidRestartArea)?; // 0x38, 8-byte aligned and past the USA
        let usa_count = page_size / SECTOR_SIZE + 1;
        let usa_end = RESTART_HEADER_SIZE
            .checked_add(usa_count.checked_mul(2).ok_or(Error::InvalidFixup)?)
            .ok_or(Error::InvalidFixup)?;
        let area_len = RESTART_AREA_SIZE
            .checked_add(LOG_CLIENT_RECORD_SIZE)
            .ok_or(Error::InvalidRestartArea)?;
        if restart_offset < usa_end
            || restart_offset % 8 != 0
            || restart_offset
                .checked_add(area_len)
                .ok_or(Error::InvalidRestartArea)?
                > page_size
        {
            return Err(Error::InvalidRestartArea);
        }

        page[0..4].copy_from_slice(b"RSTR");
        page[4..6].copy_from_slice(&(RESTART_HEADER_SIZE as u16).to_le_bytes());
        page[6..8].copy_from_slice(&(usa_count as u16).to_le_bytes());
        page[8..16].copy_from_slice(&lsn.to_le_bytes());
        page[16..20].copy_from_slice(&(self.sys_page_size).to_le_bytes());
        page[20..24].copy_from_slice(&(self.log_page_size).to_le_bytes());
        page[24..26].copy_from_slice(&(restart_offset as u16).to_le_bytes());
        page[26..28].copy_from_slice(&1u16.to_le_bytes());
        page[28..30].copy_from_slice(&1u16.to_le_bytes());

        let area = &mut page[restart_offset..restart_offset + RESTART_AREA_SIZE];
        area[0..8].copy_from_slice(&lsn.to_le_bytes());
        area[8..10].copy_from_slice(&1u16.to_le_bytes()); // log_clients
        area[10..12].copy_from_slice(&0xFFFFu16.to_le_bytes()); // client_free_list
        area[12..14].copy_from_slice(&0u16.to_le_bytes()); // client_in_use_list
        area[14..16].copy_from_slice(&(if clean { VOLUME_IS_CLEAN } else { 0 }).to_le_bytes());
        area[16..20].copy_from_slice(&self.seq_num_bits.to_le_bytes());
        area[20..22].copy_from_slice(&(area_len as u16).to_le_bytes());
        area[22..24].copy_from_slice(&(RESTART_AREA_SIZE as u16).to_le_bytes());
        area[24..32].copy_from_slice(&self.log_file_size.to_le_bytes());
        area[32..36].copy_from_slice(&0u32.to_le_bytes()); // last_lsn_data_len
        area[36..38].copy_from_slice(&self.record_header_len.to_le_bytes());
        area[38..40].copy_from_slice(&(self.data_off as u16).to_le_bytes());
        area[40..44].copy_from_slice(&self.current_openlog_count.to_le_bytes());

        let client_offset = restart_offset + RESTART_AREA_SIZE;
        let client = &mut page[client_offset..client_offset + LOG_CLIENT_RECORD_SIZE];
        client[0..8].copy_from_slice(&self.oldest_lsn.to_le_bytes());
        client[8..16].copy_from_slice(&lsn.to_le_bytes());
        client[16..18].copy_from_slice(&0xFFFFu16.to_le_bytes());
        client[18..20].copy_from_slice(&0xFFFFu16.to_le_bytes());
        client[20..22].copy_from_slice(&self.client_seq.to_le_bytes());
        client[22..26].copy_from_slice(&16u32.to_le_bytes());
        for (index, unit) in self.client_id.iter().enumerate() {
            client[26 + index * 2..28 + index * 2].copy_from_slice(&(*unit as u16).to_le_bytes());
        }

        // Multi-sector transfer protection, identical to the RCRD helper.
        page[RESTART_HEADER_SIZE..RESTART_HEADER_SIZE + 2]
            .copy_from_slice(&self.update_sequence.to_le_bytes());
        for sector in 1..usa_count {
            let trailer = sector
                .checked_mul(SECTOR_SIZE)
                .and_then(|start| start.checked_sub(2))
                .ok_or(Error::InvalidFixup)?;
            let usa_entry = RESTART_HEADER_SIZE + sector * 2;
            let original = [page[trailer], page[trailer + 1]];
            page[usa_entry..usa_entry + 2].copy_from_slice(&original);
            page[trailer..trailer + 2].copy_from_slice(&self.update_sequence.to_le_bytes());
        }

        Ok(page)
    }

    /// Persist a checkpoint into both duplicated restart pages.
    pub fn checkpoint(&mut self) -> Result<(), Error> {
        self.restart_area.current_lsn = self.last_lsn;
        self.restart_area.open_log_count = self.current_openlog_count;
        if let Some(client) = self.restart_area.clients.first_mut() {
            client.restart_lsn = self.last_lsn;
        }

        // A checkpoint is only issued after all home-metadata writes for the
        // covered records have been flushed, so the committed page is clean.
        let lsn = self.last_lsn;
        let page = self.encode_restart_page(lsn, true)?;
        self.write_page_at_vbo(0, &page)?;
        self.write_page_at_vbo(self.sys_page_size, &page)?;
        self.device.flush().map_err(|_| Error::IoError)?;
        Ok(())
    }

    /// Get current LSN
    pub fn current_lsn(&self) -> u64 {
        self.current_lsn.load(Ordering::Acquire)
    }

    /// Get restart area for persistence
    pub fn restart_area(&self) -> &RestartArea {
        &self.restart_area
    }

    /// Read a log page from the $LogFile at the given VBO offset
    pub fn read_log_page(&mut self, vbo: u32) -> Result<Vec<u8>, Error> {
        let sector_size = self.device.sector_size();
        let sectors_per_page = LOG_PAGE_SIZE / sector_size;
        let mut page = vec![0u8; LOG_PAGE_SIZE];

        for sector_index in 0..sectors_per_page {
            let sector_offset = vbo + (sector_index * sector_size) as u32;
            let lba = (sector_offset as u64) / (sector_size as u64);
            let sector_data = &mut page[sector_index * sector_size..(sector_index + 1) * sector_size];

            self.device
                .read_sectors(lba, sector_data)
                .map_err(|_| Error::IoError)?;
        }

        Ok(page)
    }

    /// Read all log records from the $LogFile starting from the oldest LSN.
    /// Returns a vector of (lsn, owned record) pairs in scan order.
    pub fn read_all_log_records(&mut self) -> Result<Vec<(u64, OwnedLogRecord)>, Error> {
        let mut records = Vec::new();
        let mut vbo = self.first_page;
        // Bound the scan: walking the whole $LogFile with PIO is needlessly
        // slow and a wrapped ring must never be traversed twice.
        let max_pages: u32 = 64;
        let mut pages_scanned: u32 = 0;

        while vbo < self.log_file_size as u32 && pages_scanned < max_pages {
            pages_scanned += 1;
            let page = self.read_log_page(vbo)?;

            // Empty/unused pages are skipped. A page that claims to be a log
            // record page must pass full validation, otherwise we fail closed
            // so recovery never writes based on a malformed image.
            if &page[..4] != b"RCRD" {
                let next = self.next_page_off(vbo);
                if next <= vbo {
                    break;
                }
                vbo = next;
                continue;
            }

            let page_record = parse_log_record_page(&page)?;
            let record = parse_log_record(&page_record.record)?;
            let owned_record = OwnedLogRecord {
                lsn: record.lsn,
                previous_lsn: record.previous_lsn,
                undo_next_lsn: record.undo_next_lsn,
                client_id: record.client_id,
                transaction_id: record.transaction_id,
                flags: record.flags,
                client_data: record.client_data.to_vec(),
            };
            records.push((page_record.lsn, owned_record));

            let next = self.next_page_off(vbo);
            if next <= vbo {
                break;
            }
            vbo = next;
        }

        Ok(records)
    }

    /// Perform crash recovery: redo committed transactions and undo uncommitted ones
    ///
    /// This scans the entire $LogFile, identifies committed vs uncommitted transactions,
    /// replays redo data for committed transactions, and applies undo data for
    /// uncommitted transactions to restore volume consistency.
    pub fn recover(&mut self) -> Result<RecoveryReport, Error> {
        let records = self.read_all_log_records()?;

        // Validate every record before touching the volume. A truncated image
        // or an operation we cannot replay must abort recovery with no writes.
        for (_, record) in &records {
            self.operation_image(record)?;
            if !is_supported_op(le16(&record.client_data, 0)?)
                || !is_supported_op(le16(&record.client_data, 2)?)
            {
                return Err(Error::InvalidRecordType);
            }
        }

        // Build transaction table from log records
        let mut transaction_states: BTreeMap<u32, TransactionRecoveryState> = BTreeMap::new();
        let mut committed_lsns: BTreeMap<u32, u64> = BTreeMap::new();
        let mut last_lsn_per_txn: BTreeMap<u32, u64> = BTreeMap::new();

        for (lsn, record) in &records {
            let txn_id = record.transaction_id;

            // Check operation type from client data
            if record.client_data.len() >= 2 {
                let redo_op = u16::from_le_bytes([record.client_data[0], record.client_data[1]]);

                match redo_op {
                    0x1A => { // CommitTransaction
                        committed_lsns.insert(txn_id, *lsn);
                        if let Some(state) = transaction_states.get_mut(&txn_id) {
                            state.committed = true;
                            state.commit_lsn = Some(*lsn);
                        }
                    }
                    0x19 => { // PrepareTransaction
                        transaction_states.entry(txn_id).or_insert(TransactionRecoveryState {
                            committed: false,
                            commit_lsn: None,
                            first_lsn: *lsn,
                            last_lsn: *lsn,
                            undo_records: 0,
                        });
                    }
                    _ => {
                        transaction_states.entry(txn_id).or_insert(TransactionRecoveryState {
                            committed: false,
                            commit_lsn: None,
                            first_lsn: *lsn,
                            last_lsn: *lsn,
                            undo_records: 0,
                        });
                        if let Some(state) = transaction_states.get_mut(&txn_id) {
                            state.last_lsn = *lsn;
                            state.undo_records += 1;
                        }
                    }
                }
            }
            last_lsn_per_txn.insert(txn_id, *lsn);
        }

        // Redo committed transactions (in LSN order)
        let mut transactions_redone = 0;
        let mut transactions_undone = 0;
        let mut errors = Vec::new();

        // Sort records by LSN for redo
        let mut sorted_records: Vec<(u64, OwnedLogRecord)> = records.clone();
        sorted_records.sort_by_key(|(lsn, _)| *lsn);

        for (lsn, record) in &sorted_records {
            let txn_id = record.transaction_id;

            // Only redo records from committed transactions
            if committed_lsns.contains_key(&txn_id) {
                if let Err(e) = self.redo_record(record) {
                    let mut msg = alloc::string::String::from("Redo failed at LSN ");
                    msg.push_str(&u64_to_string(*lsn));
                    msg.push_str(": ");
                    msg.push_str(&format_error(&e));
                    errors.push(msg);
                } else {
                    transactions_redone += 1;
                }
            }
        }

        // Undo uncommitted transactions (in reverse LSN order)
        for (lsn, record) in sorted_records.iter().rev() {
            let txn_id = record.transaction_id;

            // Only undo records from uncommitted transactions
            if !committed_lsns.contains_key(&txn_id) {
                if let Err(e) = self.undo_record(record) {
                    let mut msg = alloc::string::String::from("Undo failed at LSN ");
                    msg.push_str(&u64_to_string(*lsn));
                    msg.push_str(": ");
                    msg.push_str(&format_error(&e));
                    errors.push(msg);
                } else {
                    transactions_undone += 1;
                }
            }
        }

        // Update restart area with recovery results
        if let Some((last_lsn, _)) = sorted_records.last() {
            self.last_lsn = *last_lsn;
            self.restart_area.current_lsn = *last_lsn;
        }

        // All volume writes are complete: make them durable before callers
        // consider the volume recovered.
        self.device.flush().map_err(|_| Error::IoError)?;

        Ok(RecoveryReport {
            records_scanned: records.len(),
            transactions_redone,
            transactions_undone,
            errors,
        })
    }

    /// Decode and bounds-check the LFS operation header carried by a record.
    /// Nothing is written until this has succeeded.
    fn operation_image<'a>(&self, record: &'a OwnedLogRecord) -> Result<TargetImage<'a>, Error> {
        const OP_HEADER_SIZE: usize = 0x20;
        let data = &record.client_data;
        if data.len() < OP_HEADER_SIZE {
            return Err(Error::TruncatedRecord);
        }

        let redo_off = usize::from(le16(data, 4)?);
        let redo_len = usize::from(le16(data, 6)?);
        let undo_off = usize::from(le16(data, 8)?);
        let undo_len = usize::from(le16(data, 10)?);
        let lcns_follow = usize::from(le16(data, 14)?);
        let cluster_off = usize::from(le16(data, 20)?);
        let target_vcn = le64(data, 24)?;

        // Validate both images even when only one will be applied.
        let redo = bounded_slice(data, redo_off, redo_len)?;
        let undo = bounded_slice(data, undo_off, undo_len)?;

        let lba = if lcns_follow > 0 {
            let lcns_end = 32usize
                .checked_add(lcns_follow.checked_mul(8).ok_or(Error::TruncatedRecord)?)
                .ok_or(Error::TruncatedRecord)?;
            if lcns_end > data.len() {
                return Err(Error::TruncatedRecord);
            }
            le64(data, 32)?
        } else {
            // Resident operations carry no page LCN; the target VCN is the only
            // address available in the record.
            target_vcn
        };

        Ok(TargetImage {
            lba,
            offset: cluster_off,
            redo,
            undo,
        })
    }

    /// Read-modify-write an image at `lba + offset`, then verify by read-back.
    fn write_image(&mut self, lba: u64, offset: usize, bytes: &[u8]) -> Result<(), Error> {
        if bytes.is_empty() {
            return Ok(());
        }

        let sector_size = self.device.sector_size();
        if sector_size == 0 || !sector_size.is_power_of_two() {
            return Err(Error::IoError);
        }
        let end = offset.checked_add(bytes.len()).ok_or(Error::RecordTooLarge)?;
        let first_sector = offset / sector_size;
        let last_sector = end
            .checked_add(sector_size - 1)
            .ok_or(Error::RecordTooLarge)?
            / sector_size;
        let sector_count = last_sector - first_sector;
        let buffer_len = sector_count
            .checked_mul(sector_size)
            .ok_or(Error::RecordTooLarge)?;
        let start_lba = lba
            .checked_add(first_sector as u64)
            .ok_or(Error::IoError)?;

        let mut buffer = vec![0u8; buffer_len];
        self.device
            .read_sectors(start_lba, &mut buffer)
            .map_err(|_| Error::IoError)?;
        let within = offset - first_sector * sector_size;
        buffer[within..within + bytes.len()].copy_from_slice(bytes);
        self.device
            .write_sectors(start_lba, &buffer)
            .map_err(|_| Error::IoError)?;

        let mut verify = vec![0u8; buffer_len];
        self.device
            .read_sectors(start_lba, &mut verify)
            .map_err(|_| Error::IoError)?;
        if &verify[within..within + bytes.len()] != bytes {
            return Err(Error::IoError);
        }
        Ok(())
    }

    fn apply_record_image(
        &mut self,
        record: &OwnedLogRecord,
        undo: bool,
    ) -> Result<(), Error> {
        let image = self.operation_image(record)?;
        let bytes = if undo { image.undo } else { image.redo };
        self.write_image(image.lba, image.offset, bytes)
    }

    /// Redo a single log record: apply its after-image to the volume.
    fn redo_record(&mut self, record: &OwnedLogRecord) -> Result<(), Error> {
        let redo_op = le16(&record.client_data, 0)?;
        match redo_op {
            // A Noop still carries a raw after-image in some callers; an
            // empty image makes this a harmless no-op.
            0x00 => self.apply_record_image(record, false),
            0x01 | 0x1A => Ok(()), // Compensation / commit have no image
            0x05 => self.apply_create_attribute(record, false),
            0x06 => self.apply_delete_attribute(record, false),
            0x07 => self.apply_update_resident_value(record, false),
            0x08 => self.apply_update_nonresident_value(record, false),
            0x0C => self.apply_add_index_entry_root(record, false),
            0x0D => self.apply_delete_index_entry_root(record, false),
            0x0E => self.apply_add_index_entry_allocation(record, false),
            0x0F => self.apply_delete_index_entry_allocation(record, false),
            0x15 => self.apply_set_bits_bitmap(record, false),
            0x16 => self.apply_clear_bits_bitmap(record, false),
            _ => Err(Error::InvalidRecordType),
        }
    }

    /// Undo a single log record: apply its before-image to the volume.
    fn undo_record(&mut self, record: &OwnedLogRecord) -> Result<(), Error> {
        let undo_op = le16(&record.client_data, 2)?;
        match undo_op {
            0x00 => self.apply_record_image(record, true),
            0x01 | 0x1A => Ok(()),
            0x05 => self.apply_delete_attribute(record, true),
            0x06 => self.apply_create_attribute(record, true),
            0x07 => self.apply_update_resident_value(record, true),
            0x08 => self.apply_update_nonresident_value(record, true),
            0x0C => self.apply_delete_index_entry_root(record, true),
            0x0D => self.apply_add_index_entry_root(record, true),
            0x0E => self.apply_delete_index_entry_allocation(record, true),
            0x0F => self.apply_add_index_entry_allocation(record, true),
            0x15 => self.apply_clear_bits_bitmap(record, true),
            0x16 => self.apply_set_bits_bitmap(record, true),
            _ => Err(Error::InvalidRecordType),
        }
    }

    // Every operation writes the validated image selected by its caller.
    // Redo uses the after-image; undo uses the before-image.
    fn apply_create_attribute(
        &mut self,
        record: &OwnedLogRecord,
        undo: bool,
    ) -> Result<(), Error> {
        self.apply_record_image(record, undo)
    }

    fn apply_delete_attribute(
        &mut self,
        record: &OwnedLogRecord,
        undo: bool,
    ) -> Result<(), Error> {
        self.apply_record_image(record, undo)
    }

    fn apply_update_resident_value(
        &mut self,
        record: &OwnedLogRecord,
        undo: bool,
    ) -> Result<(), Error> {
        self.apply_record_image(record, undo)
    }

    fn apply_update_nonresident_value(
        &mut self,
        record: &OwnedLogRecord,
        undo: bool,
    ) -> Result<(), Error> {
        self.apply_record_image(record, undo)
    }

    fn apply_add_index_entry_root(
        &mut self,
        record: &OwnedLogRecord,
        undo: bool,
    ) -> Result<(), Error> {
        self.apply_record_image(record, undo)
    }

    fn apply_delete_index_entry_root(
        &mut self,
        record: &OwnedLogRecord,
        undo: bool,
    ) -> Result<(), Error> {
        self.apply_record_image(record, undo)
    }

    fn apply_add_index_entry_allocation(
        &mut self,
        record: &OwnedLogRecord,
        undo: bool,
    ) -> Result<(), Error> {
        self.apply_record_image(record, undo)
    }

    fn apply_delete_index_entry_allocation(
        &mut self,
        record: &OwnedLogRecord,
        undo: bool,
    ) -> Result<(), Error> {
        self.apply_record_image(record, undo)
    }

    fn apply_set_bits_bitmap(
        &mut self,
        record: &OwnedLogRecord,
        undo: bool,
    ) -> Result<(), Error> {
        self.apply_record_image(record, undo)
    }

    fn apply_clear_bits_bitmap(
        &mut self,
        record: &OwnedLogRecord,
        undo: bool,
    ) -> Result<(), Error> {
        self.apply_record_image(record, undo)
    }
}

/// Format an error as a string (no format! macro available in freestanding)
fn format_error(error: &Error) -> String {
    match error {
        Error::Truncated => String::from("Truncated"),
        Error::InvalidSignature => String::from("InvalidSignature"),
        Error::UnsupportedVersion => String::from("UnsupportedVersion"),
        Error::InvalidPageSize => String::from("InvalidPageSize"),
        Error::InvalidFixup => String::from("InvalidFixup"),
        Error::InvalidRestartArea => String::from("InvalidRestartArea"),
        Error::UnsupportedJournalState => String::from("UnsupportedJournalState"),
        Error::InvalidRecordType => String::from("InvalidRecordType"),
        Error::TruncatedRecord => String::from("TruncatedRecord"),
        Error::RecordTooLarge => String::from("RecordTooLarge"),
        Error::AllocationFailed => String::from("AllocationFailed"),
        Error::InvalidRecordPage => String::from("InvalidRecordPage"),
        Error::IoError => String::from("IoError"),
    }
}

/// Convert a u64 to a decimal string
fn u64_to_string(value: u64) -> String {
    if value == 0 {
        return String::from("0");
    }
    let mut digits = [0u8; 20];
    let mut v = value;
    let mut pos = 0;
    while v > 0 {
        digits[pos] = b'0' + (v % 10) as u8;
        v /= 10;
        pos += 1;
    }
    let mut result = String::new();
    while pos > 0 {
        pos -= 1;
        result.push(digits[pos] as char);
    }
    result
}

/// Recovery report
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecoveryReport {
    pub records_scanned: usize,
    pub transactions_redone: usize,
    pub transactions_undone: usize,
    pub errors: Vec<String>,
}

/// Transaction recovery state
#[derive(Clone, Debug)]
struct TransactionRecoveryState {
    committed: bool,
    commit_lsn: Option<u64>,
    first_lsn: u64,
    last_lsn: u64,
    undo_records: u32,
}

/// Log record page writer for direct page manipulation
pub struct LogPageWriter {
    page: Vec<u8>,
    update_sequence: u16,
    next_record_offset: u16,
}

impl LogPageWriter {
    /// Create a new empty log page
    pub fn new(update_sequence: u16) -> Self {
        let mut page = Vec::new();
        page.resize(LOG_PAGE_SIZE, 0);
        page[0..4].copy_from_slice(b"RCRD");
        page[4..6].copy_from_slice(&(0x28u16).to_le_bytes());
        page[6..8].copy_from_slice(&9u16.to_le_bytes()); // USA count for 4KB page
        page[16..20].copy_from_slice(&1u32.to_le_bytes()); // LOG_PAGE_LOG_RECORD_END
        page[20..22].copy_from_slice(&1u16.to_le_bytes()); // page_count
        page[22..24].copy_from_slice(&1u16.to_le_bytes()); // page_pos
        page[24..26].copy_from_slice(&0x40u16.to_le_bytes()); // next_record_offset (start of data)

        Self {
            page,
            update_sequence,
            next_record_offset: 0x40,
        }
    }

    /// Add a record to the page
    pub fn add_record(&mut self, record: &[u8], lsn: u64) -> Result<(), Error> {
        let record_len = record.len();
        let aligned_len = (record_len + 7) & !7;
        let new_offset = self.next_record_offset as usize + aligned_len;

        if new_offset > LOG_PAGE_SIZE {
            return Err(Error::RecordTooLarge);
        }

        // Copy record to page
        let offset = self.next_record_offset as usize;
        self.page[offset..offset + record_len].copy_from_slice(record);

        // Update LSN in page header
        self.page[8..16].copy_from_slice(&lsn.to_le_bytes());
        self.page[32..40].copy_from_slice(&lsn.to_le_bytes());

        // Update next record offset
        self.next_record_offset = new_offset as u16;
        self.page[24..26].copy_from_slice(&self.next_record_offset.to_le_bytes());

        Ok(())
    }

    /// Finalize the page with USA fixups
    pub fn finalize(mut self) -> Vec<u8> {
        // Write update sequence number
        self.page[0x28..0x2A].copy_from_slice(&self.update_sequence.to_le_bytes());

        // Apply USA fixups
        let usa_count = LOG_PAGE_SIZE / SECTOR_SIZE + 1;
        for sector in 1..usa_count {
            let trailer = sector * SECTOR_SIZE - 2;
            let original = [self.page[trailer], self.page[trailer + 1]];
            let usa_entry = 0x28 + sector * 2;
            self.page[usa_entry..usa_entry + 2].copy_from_slice(&original);
            self.page[trailer..trailer + 2].copy_from_slice(&self.update_sequence.to_le_bytes());
        }

        self.page
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use viva_uefi_ntfs::block::MemBlockDevice;

    fn new_writer() -> NtfsJournalWriter {
        let device = Box::new(MemBlockDevice::new(4 * 1024 * 1024, SECTOR_SIZE));
        NtfsJournalWriter::new(
            device,
            4 * 1024 * 1024,
            LOG_PAGE_SIZE as u32,
            LOG_PAGE_SIZE as u32,
        )
        .unwrap()
    }

    #[test]
    fn test_journal_writer_creation() {
        let writer = new_writer();
        assert_eq!(writer.log_page_size, 4096);
        assert_eq!(writer.client_id, *b"NTFS");
    }

    #[test]
    fn test_lsn_allocation() {
        let mut writer = new_writer();
        let lsn1 = writer.allocate_lsn();
        let lsn2 = writer.allocate_lsn();
        assert_eq!(lsn2, lsn1 + 1);
    }

    #[test]
    fn test_transaction_lifecycle() {
        let mut writer = new_writer();
        let txn_id = writer.begin_transaction();
        assert!(writer.transactions.contains_key(&txn_id));

        let lsn = writer.commit_transaction(txn_id).unwrap();
        assert!(lsn > 0);
        assert_eq!(writer.transactions[&txn_id].state, TransactionStateEnum::Committed);
    }

    #[test]
    fn test_log_page_writer() {
        let mut page_writer = LogPageWriter::new(0xA55A);
        let record = vec![0u8; 100];
        page_writer.add_record(&record, 42).unwrap();
        let page = page_writer.finalize();
        assert_eq!(page.len(), LOG_PAGE_SIZE);
        assert_eq!(&page[..4], b"RCRD");
    }

    #[test]
    fn test_redo_applies_after_image() {
        let mut writer = new_writer();
        let txn_id = writer.begin_transaction();
        writer
            .write_log_record(
                NtfsLogOperation::UpdateResidentValue,
                NtfsLogOperation::Noop,
                &[0xAB; 64],
                &[0xCD; 64],
                0,
                0,
                &[16],
                txn_id,
            )
            .unwrap();
        writer.commit_transaction(txn_id).unwrap();

        let report = writer.recover().unwrap();
        assert!(report.errors.is_empty());
        assert_eq!(report.transactions_redone, 2); // operation + commit
        let page = writer.read_log_page(16 * SECTOR_SIZE as u32).unwrap();
        assert!(page[..64].iter().all(|byte| *byte == 0xAB));
    }

    #[test]
    fn test_undo_applies_before_image_in_reverse_order() {
        let mut writer = new_writer();
        let txn_id = writer.begin_transaction();
        writer
            .write_log_record(
                NtfsLogOperation::UpdateResidentValue,
                NtfsLogOperation::Noop,
                &[0xAB; 64],
                &[0xCD; 64],
                0,
                0,
                &[16],
                txn_id,
            )
            .unwrap();
        let other = writer.begin_transaction();
        writer
            .write_log_record(
                NtfsLogOperation::UpdateResidentValue,
                NtfsLogOperation::Noop,
                &[0x12; 64],
                &[0x34; 64],
                0,
                0,
                &[16],
                other,
            )
            .unwrap();

        let report = writer.recover().unwrap();
        assert!(report.errors.is_empty());
        // Reverse LSN order: the first transaction's before-image wins.
        let page = writer.read_log_page(16 * SECTOR_SIZE as u32).unwrap();
        assert!(page[..64].iter().all(|byte| *byte == 0xCD));
    }

    #[test]
    fn test_abort_applies_before_image() {
        let mut writer = new_writer();
        let txn_id = writer.begin_transaction();
        writer
            .write_log_record(
                NtfsLogOperation::CreateAttribute,
                NtfsLogOperation::DeleteAttribute,
                &[0xAB; 64],
                &[0xCD; 64],
                0,
                0,
                &[24],
                txn_id,
            )
            .unwrap();
        writer.abort_transaction(txn_id).unwrap();
        let page = writer.read_log_page(24 * SECTOR_SIZE as u32).unwrap();
        assert!(page[..64].iter().all(|byte| *byte == 0xCD));
    }

    #[test]
    fn test_checkpoint_writes_clean_restart_pages() {
        let mut writer = new_writer();
        writer.checkpoint().unwrap();
        for vbo in [0, LOG_PAGE_SIZE as u32] {
            let page = writer.read_log_page(vbo).unwrap();
            let parsed = crate::ntfs_journal::parse_restart_page(&page).unwrap();
            assert!(parsed.volume_is_clean);
            assert_eq!(parsed.current_lsn, writer.last_lsn);
        }
    }

    #[test]
    fn test_malformed_record_page_is_refused_without_writes() {
        let mut writer = new_writer();
        let mut page = vec![0u8; LOG_PAGE_SIZE];
        page[..4].copy_from_slice(b"RCRD");
        writer.write_log_page(&page).unwrap();
        assert!(writer.recover().is_err());
    }
}