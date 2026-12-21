#![no_main]
#![no_std]

extern crate alloc;

mod font;
mod elf;
mod input;
mod interrupts;
mod keyboard;
mod partition;
mod ps2;
mod storage;
mod ntfs;
mod ntfs_journal;
mod ntfs_journal_writer;
mod ntfs_wal;
mod ntfs_safety;
mod serial;
mod smp;
mod bad_sectors;
mod security;
mod net;
mod sha256;
mod aus;

mod alpha_cmd;

use crate::ntfs::read_at;

use alphaos_syscall_abi as syscall;
use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU32, AtomicU64, Ordering};
use linked_list_allocator::LockedHeap;
use limine::BaseRevision;
use limine::framebuffer::MemoryModel;
use limine::memory_map::EntryType;
use limine::request::{
    FramebufferRequest, HhdmRequest, MemoryMapRequest, MpRequest, RequestsEndMarker,
    RequestsStartMarker,
};

#[derive(Clone, Copy)]
struct PixelFormat {
    red_size: u8,
    red_shift: u8,
    green_size: u8,
    green_shift: u8,
    blue_size: u8,
    blue_shift: u8,
}

struct Console {
    address: *mut u8,
    width: usize,
    height: usize,
    pitch: usize,
    pixel_format: PixelFormat,
    cursor_y: usize,
    cursor_x: usize,
}

const PAGE_SIZE: u64 = 4096;
const PAGE_ENTRY_OWNED: u64 = 1 << 9;
const USER_CODE_BASE: u64 = 0x0000_4000_0000_0000;
const USER_DATA_BASE: u64 = USER_CODE_BASE + PAGE_SIZE;
const USER_REGION_END: u64 = USER_CODE_BASE + 0x0100_0000;
const USER_STACK_BASE: u64 = USER_REGION_END;
const USER_STACK_TOP: u64 = USER_STACK_BASE + 4 * PAGE_SIZE;
const USER_ADDRESS_LIMIT: u64 = 0x0000_8000_0000_0000;
const USER_INPUT_TARGET: u64 = 1;
const USER_FAULT_EXIT_STATUS_BASE: u64 = 0x100;
pub(crate) const KERNEL_HEAP_SIZE: usize = 8 * 1024 * 1024;
pub(crate) const KERNEL_HEAP_DYNAMIC_SIZE: u64 = 64 * 1024 * 1024;

#[repr(C, align(4096))]
struct KernelHeap([u8; KERNEL_HEAP_SIZE]);

static mut KERNEL_HEAP: KernelHeap = KernelHeap([0; KERNEL_HEAP_SIZE]);
/// Physical address of a dynamically reserved contiguous heap region, if any.
pub(crate) static mut KERNEL_HEAP_PHYS: u64 = 0;

#[global_allocator]
static KERNEL_ALLOCATOR: LockedHeap = LockedHeap::empty();

#[repr(C, align(16))]
struct KernelSyscallStack([u8; 16 * 1024]);

static mut KERNEL_SYSCALL_STACK: KernelSyscallStack = KernelSyscallStack([0; 16 * 1024]);
#[repr(C, align(16))]
struct KernelResumeStack([u8; 16 * 1024]);
static mut KERNEL_RESUME_STACK: KernelResumeStack = KernelResumeStack([0; 16 * 1024]);
#[used]
#[unsafe(no_mangle)]
static mut KERNEL_RESUME_STACK_TOP: u64 = 0;
#[unsafe(no_mangle)]
static mut SYSCALL_KERNEL_STACK_TOP: u64 = 0;
#[used]
#[unsafe(no_mangle)]
static mut SYSCALL_USER_STACK: u64 = 0;
#[used]
#[unsafe(no_mangle)]
static mut SYSCALL_SAVED_RAX: u64 = 0;
#[used]
#[unsafe(no_mangle)]
static mut KERNEL_RESUME_RSP: u64 = 0;
#[used]
#[unsafe(no_mangle)]
static mut KERNEL_RESUME_CR3: u64 = 0;
#[used]
#[unsafe(no_mangle)]
static mut CURRENT_FPU_STATE_PTR: u64 = 0;
static mut SYSCALL_CONSOLE: *mut Console = core::ptr::null_mut();
static mut HHDM_OFFSET: u64 = 0;

/// Convert a physical address to its higher-half direct-map virtual address.
pub fn phys_to_virt(phys: u64) -> Option<u64> {
    let hhdm = unsafe { core::ptr::addr_of!(HHDM_OFFSET).read_volatile() };
    phys.checked_add(hhdm)
}

static PAGE_FREE_HEAD: AtomicU64 = AtomicU64::new(0);
static PAGE_TOTAL_COUNT: AtomicU64 = AtomicU64::new(0);
static PAGE_FREE_COUNT: AtomicU64 = AtomicU64::new(0);
static PAGE_ALLOCATOR_LOCK: AtomicU8 = AtomicU8::new(0);
static NX_ENABLED: AtomicU8 = AtomicU8::new(0);
static OPENED_DEVICE_IDS: AtomicU32 = AtomicU32::new(0);
static PROCESS_PRIORITY: AtomicI32 = AtomicI32::new(0);
static USER_HEAP_NEXT: AtomicU64 = AtomicU64::new(USER_STACK_TOP);

const HANDLE_KIND_PIPE_R: u32 = 0x10;
const HANDLE_KIND_PIPE_W: u32 = 0x11;
const HANDLE_KIND_CHANNEL: u32 = 0x20;
const HANDLE_KIND_SOCKET: u32 = 0x30;
const HANDLE_KIND_FILE: u32 = 0x40;
const MAX_PIPES: usize = 8;
const PIPE_BUF_SIZE: usize = 512;
const MAX_CHANNELS: usize = 8;
const CHANNEL_BUF_SIZE: usize = 512;
const MAX_SOCKETS: usize = 8;
const MAX_FS_FILES: usize = 64;
const MAX_FILE_SIZE: usize = 8192;
const MAX_OPEN_FILES: usize = 16;
const MAX_SPAWNED: usize = 8;
const MAX_KERNEL_THREADS: usize = 4;
const KERNEL_THREAD_STACK_SIZE: usize = 16 * 1024;
const MAX_HEAP_BLOCKS: usize = 32;
const MEMORY_TEST_RUN_COUNT: u64 = MAX_HEAP_BLOCKS as u64 + 1;
const STORAGE_RECORD_HEADER_SIZE: usize = 8;
const STORAGE_MAX_PAYLOAD_SIZE: usize =
    MAX_FS_FILES * (STORAGE_RECORD_HEADER_SIZE + 64 + MAX_FILE_SIZE);
const STORAGE_PAYLOAD_SECTORS: u64 = (STORAGE_MAX_PAYLOAD_SIZE as u64 + 511) / 512;
const STORAGE_SLOT_SECTORS: u64 = STORAGE_PAYLOAD_SECTORS + 1;
const STORAGE_REQUIRED_SECTORS: u64 = STORAGE_SLOT_SECTORS * 2;
const LEGACY_FS_FILES: usize = 16;
const LEGACY_FILE_SIZE: usize = 1024;
const LEGACY_RECORD_SIZE: usize = 8 + 64 + LEGACY_FILE_SIZE;
const LEGACY_PAYLOAD_SIZE: usize = LEGACY_FS_FILES * LEGACY_RECORD_SIZE;
const LEGACY_SLOT_SECTORS: u64 = (LEGACY_PAYLOAD_SIZE as u64 + 511) / 512 + 1;
const STORAGE_VOLUME_UNAVAILABLE: u8 = 0;
const STORAGE_VOLUME_FRESH: u8 = 1;
const STORAGE_VOLUME_MOUNTED: u8 = 2;
const STORAGE_VOLUME_CORRUPT: u8 = 3;
const STORAGE_VOLUME_TOO_SMALL: u8 = 4;

#[derive(Clone, Copy)]
struct PipeSlot {
    used: bool,
    read_open: bool,
    write_open: bool,
    head: usize,
    len: usize,
    buf: [u8; PIPE_BUF_SIZE],
}

impl PipeSlot {
    const fn empty() -> Self {
        Self {
            used: false,
            read_open: false,
            write_open: false,
            head: 0,
            len: 0,
            buf: [0; PIPE_BUF_SIZE],
        }
    }
}

#[derive(Clone, Copy)]
struct ChannelSlot {
    used: bool,
    peer: usize,
    head: usize,
    len: usize,
    buf: [u8; CHANNEL_BUF_SIZE],
}

impl ChannelSlot {
    const fn empty() -> Self {
        Self {
            used: false,
            peer: MAX_CHANNELS,
            head: 0,
            len: 0,
            buf: [0; CHANNEL_BUF_SIZE],
        }
    }
}

#[derive(Clone, Copy)]
struct SocketSlot {
    used: bool,
    domain: u32,
    socket_type: u32,
    protocol: u32,
    bound: bool,
    listening: bool,
    connected: bool,
}

impl SocketSlot {
    const fn empty() -> Self {
        Self {
            used: false,
            domain: 0,
            socket_type: 0,
            protocol: 0,
            bound: false,
            listening: false,
            connected: false,
        }
    }
}

static mut PIPES: [PipeSlot; MAX_PIPES] = [PipeSlot::empty(); MAX_PIPES];
static mut CHANNELS: [ChannelSlot; MAX_CHANNELS] = [ChannelSlot::empty(); MAX_CHANNELS];
static mut SOCKETS: [SocketSlot; MAX_SOCKETS] = [SocketSlot::empty(); MAX_SOCKETS];

#[derive(Clone, Copy)]
struct FsFile {
    used: bool,
    is_dir: bool,
    name: [u8; 64],
    name_len: usize,
    data: [u8; MAX_FILE_SIZE],
    size: usize,
}

impl FsFile {
    const fn empty() -> Self {
        Self {
            used: false,
            is_dir: false,
            name: [0; 64],
            name_len: 0,
            data: [0; MAX_FILE_SIZE],
            size: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct OpenFile {
    used: bool,
    fs_index: usize,
    offset: usize,
    flags: u32,
    is_ntfs: bool,
    path: [u8; 64],
    path_len: usize,
    owner_pid: u64,
}

impl OpenFile {
    const fn empty() -> Self {
        Self {
            used: false,
            fs_index: 0,
            offset: 0,
            flags: 0,
            is_ntfs: false,
            path: [0; 64],
            path_len: 0,
            owner_pid: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct HeapBlock {
    used: bool,
    busy: bool,
    owner_pid: u64,
    addr: u64,
    size: u64,
}

impl HeapBlock {
    const fn empty() -> Self {
        Self {
            used: false,
            busy: false,
            owner_pid: 0,
            addr: 0,
            size: 0,
        }
    }
}

#[derive(Clone, Copy)]
#[repr(C)]
struct UserContext {
    rax: u64,
    rbx: u64,
    rcx: u64,
    rdx: u64,
    rsi: u64,
    rdi: u64,
    rbp: u64,
    r8: u64,
    r9: u64,
    r10: u64,
    r11: u64,
    r12: u64,
    r13: u64,
    r14: u64,
    r15: u64,
    rsp: u64,
    rip: u64,
    rflags: u64,
}

impl UserContext {
    const fn empty() -> Self {
        Self {
            rax: 0,
            rbx: 0,
            rcx: 0,
            rdx: 0,
            rsi: 0,
            rdi: 0,
            rbp: 0,
            r8: 0,
            r9: 0,
            r10: 0,
            r11: 0,
            r12: 0,
            r13: 0,
            r14: 0,
            r15: 0,
            rsp: 0,
            rip: 0,
            rflags: 0,
        }
    }

    fn set_syscall_result(&mut self, value: u64, error: u64) {
        self.rax = value;
        self.rdx = error;
    }

    fn set_syscall_resume_state(&mut self) {
        self.rip = self.rcx;
        self.rflags = self.r11;
    }
}

#[repr(C, align(16))]
#[derive(Clone, Copy)]
pub(crate) struct FpuState([u8; 512]);

impl FpuState {
    pub(crate) const fn empty() -> Self {
        Self([0; 512])
    }
}

#[derive(Clone, Copy)]
enum BootSelfTest {
    CooperativeScheduler,
    TimerPreemption,
    FpuState,
    UserFaultIsolation,
}

#[derive(Clone, Copy)]
struct SpawnedProc {
    used: bool,
    pid: u64,
    parent_pid: u64,
    exited: bool,
    exit_code: u64,
    ready: bool,
    blocked: bool,
    entry: u64,
    address_space_root: u64,
    heap_next: u64,
    context: UserContext,
    context_valid: bool,
    scheduler_test: bool,
    preemption_test: bool,
    fpu_test: bool,
    user_fault_test: bool,
    fault_survivor_test: bool,
    init_process: bool,
    ipc_test_process: bool,
    memory_test_process: bool,
    storage_test_process: bool,
    wait_pid: u64,
    wait_status_ptr: u64,
    waited: bool,
}

impl SpawnedProc {
    const fn empty() -> Self {
        Self {
            used: false,
            pid: 0,
            parent_pid: 0,
            exited: false,
            exit_code: 0,
            ready: false,
            blocked: false,
            entry: 0,
            address_space_root: 0,
            heap_next: USER_STACK_TOP,
            context: UserContext::empty(),
            context_valid: false,
            scheduler_test: false,
            preemption_test: false,
            fpu_test: false,
            user_fault_test: false,
            fault_survivor_test: false,
            init_process: false,
            ipc_test_process: false,
            memory_test_process: false,
            storage_test_process: false,
            wait_pid: 0,
            wait_status_ptr: 0,
            waited: false,
        }
    }
}

#[derive(Clone, Copy)]
struct KernelThread {
    used: bool,
    ready: bool,
    exited: bool,
    saved_rsp: u64,
    entry: Option<extern "C" fn()>,
    fpu_state: FpuState,
}

impl KernelThread {
    const fn empty() -> Self {
        Self {
            used: false,
            ready: false,
            exited: false,
            saved_rsp: 0,
            entry: None,
            fpu_state: FpuState::empty(),
        }
    }
}

#[repr(C, align(16))]
struct KernelThreadStack([u8; KERNEL_THREAD_STACK_SIZE]);

static mut FS_FILES: [FsFile; MAX_FS_FILES] = [FsFile::empty(); MAX_FS_FILES];
static mut FS_INIT: bool = false;
static STORAGE_VOLUME_STATE: AtomicU8 = AtomicU8::new(STORAGE_VOLUME_UNAVAILABLE);
static STORAGE_ACTIVE_SLOT: AtomicU8 = AtomicU8::new(1);
static STORAGE_GENERATION: AtomicU64 = AtomicU64::new(0);
static mut OPEN_FILES: [OpenFile; MAX_OPEN_FILES] = [OpenFile::empty(); MAX_OPEN_FILES];
static mut HEAP_BLOCKS: [HeapBlock; MAX_HEAP_BLOCKS] = [HeapBlock::empty(); MAX_HEAP_BLOCKS];
static mut SPAWNED: [SpawnedProc; MAX_SPAWNED] = [SpawnedProc::empty(); MAX_SPAWNED];
static mut KERNEL_THREADS: [KernelThread; MAX_KERNEL_THREADS] =
    [KernelThread::empty(); MAX_KERNEL_THREADS];
static mut STORAGE_BUFFER: [u8; STORAGE_MAX_PAYLOAD_SIZE] = [0; STORAGE_MAX_PAYLOAD_SIZE];
static mut KERNEL_THREAD_STACKS: [KernelThreadStack; MAX_KERNEL_THREADS] =
    [const { KernelThreadStack([0; KERNEL_THREAD_STACK_SIZE]) }; MAX_KERNEL_THREADS];
static mut DEFAULT_FPU_STATE: FpuState = FpuState::empty();
static mut USER_FPU_STATES: [FpuState; MAX_SPAWNED] =
    [const { FpuState::empty() }; MAX_SPAWNED];
static mut KERNEL_THREAD_CURRENT: usize = usize::MAX;
static mut KERNEL_THREAD_SCHEDULER_RSP: u64 = 0;
static mut KERNEL_THREAD_SCHEDULER_FPU: FpuState = FpuState::empty();
static mut SCHEDULER_CURSOR: usize = MAX_SPAWNED - 1;
static NEXT_SPAWN_PID: AtomicU64 = AtomicU64::new(2);
static CURRENT_PID: AtomicU64 = AtomicU64::new(0);
static EXIT_STATUS: AtomicU64 = AtomicU64::new(0);
static EXITED: AtomicU8 = AtomicU8::new(0);
static SCHEDULER_TEST_SWITCHES: AtomicU64 = AtomicU64::new(0);
static SCHEDULER_TEST_EXITS: AtomicU64 = AtomicU64::new(0);
static SCHEDULER_TEST_FAILURES: AtomicU64 = AtomicU64::new(0);
static PREEMPTION_TEST_SWITCHES: AtomicU64 = AtomicU64::new(0);
static PREEMPTION_TEST_EXITS: AtomicU64 = AtomicU64::new(0);
static PREEMPTION_TEST_FAILURES: AtomicU64 = AtomicU64::new(0);
static FPU_TEST_SWITCHES: AtomicU64 = AtomicU64::new(0);
static FPU_TEST_EXITS: AtomicU64 = AtomicU64::new(0);
static FPU_TEST_FAILURES: AtomicU64 = AtomicU64::new(0);
static USER_FAULT_TEST_HANDLED: AtomicU64 = AtomicU64::new(0);
static USER_FAULT_TEST_EXITS: AtomicU64 = AtomicU64::new(0);
static USER_FAULT_TEST_FAILURES: AtomicU64 = AtomicU64::new(0);
static KERNEL_THREAD_TEST_A: AtomicU64 = AtomicU64::new(0);
static KERNEL_THREAD_TEST_B: AtomicU64 = AtomicU64::new(0);
#[used]
#[unsafe(no_mangle)]
static KERNEL_THREAD_FPU_TEST_A: AtomicU64 = AtomicU64::new(0);
#[used]
#[unsafe(no_mangle)]
static KERNEL_THREAD_FPU_TEST_B: AtomicU64 = AtomicU64::new(0);
#[used]
#[unsafe(no_mangle)]
static KERNEL_THREAD_FPU_TEST_FAILURES: AtomicU64 = AtomicU64::new(0);
static MEMORY_TEST_RUNS: AtomicU64 = AtomicU64::new(0);
static MEMORY_TEST_FAILURES: AtomicU64 = AtomicU64::new(0);

#[used]
#[unsafe(no_mangle)]
static mut SYSCALL_USER_CONTEXT: UserContext = UserContext::empty();

const MAX_ENV_VARS: usize = 16;
const MAX_ENV_KEY: usize = 32;
const MAX_ENV_VAL: usize = 128;
const MAX_TIMERS: usize = 8;
const MAX_EVENTS: usize = 16;
const MAX_PROC_NAME: usize = 32;
const KLOG_SIZE: usize = 1024;

#[derive(Clone, Copy)]
struct EnvVar { used: bool, key_len: usize, val_len: usize, key: [u8; MAX_ENV_KEY], val: [u8; MAX_ENV_VAL] }
impl EnvVar { const fn empty() -> Self { Self { used: false, key_len: 0, val_len: 0, key: [0; MAX_ENV_KEY], val: [0; MAX_ENV_VAL] } } }
#[derive(Clone, Copy)]
struct TimerSlot { used: bool, interval_ms: u64, start_tick: u64 }
impl TimerSlot { const fn empty() -> Self { Self { used: false, interval_ms: 0, start_tick: 0 } } }
#[derive(Clone, Copy)]
struct EventSlot { used: bool, signaled: bool }
impl EventSlot { const fn empty() -> Self { Self { used: false, signaled: false } } }

static mut CWD_BUF: [u8; 128] = [0; 128];
static mut CWD_LEN: usize = 1;
static mut ENV_VARS: [EnvVar; MAX_ENV_VARS] = [EnvVar::empty(); MAX_ENV_VARS];
static mut SYS_NAME: [u8; 32] = *b"AlphaOS\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
static mut SYS_NAME_LEN: usize = 7;
static mut CONSOLE_MODE: u64 = 0;
static mut TIMERS: [TimerSlot; MAX_TIMERS] = [TimerSlot::empty(); MAX_TIMERS];
static mut EVENTS: [EventSlot; MAX_EVENTS] = [EventSlot::empty(); MAX_EVENTS];
static mut KLOG: [u8; KLOG_SIZE] = [0; KLOG_SIZE];
static mut KLOG_LEN: usize = 0;
static mut RNG_STATE: u64 = 0x9E3779B97F4A7C15;
static mut BOOT_TSC: u64 = 0;
static mut PROC_NAMES: [[u8; MAX_PROC_NAME]; MAX_SPAWNED] = [[0; MAX_PROC_NAME]; MAX_SPAWNED];
static mut PROC_NAME_LENS: [usize; MAX_SPAWNED] = [0; MAX_SPAWNED];
static mut SC_UID: u32 = 0;
static mut SC_GID: u32 = 0;
static mut SC_LAST_ERROR: u64 = 0;
static mut SC_THREAD_PRIORITY: [i32; 32] = [0; 32];
static mut SC_MUTEXES: [u8; 64] = [0; 64]; // 0=free,1=unlocked,2=locked
static mut SC_SEMS: [i32; 64] = [0; 64];
static mut SC_SEMS_USED: [bool; 64] = [false; 64];
static mut SC_CONDVARS: [bool; 64] = [false; 64];
static mut SC_MSGQ: [[[u8; 256]; 8]; 16] = [[[0; 256]; 8]; 16];
static mut SC_MSGQ_LEN: [[usize; 8]; 16] = [[0; 8]; 16];
static mut SC_MSGQ_HEAD: [usize; 16] = [0; 16];
static mut SC_MSGQ_TAIL: [usize; 16] = [0; 16];
static mut SC_MSGQ_COUNT: [usize; 16] = [0; 16];
static mut SC_MSGQ_USED: [bool; 16] = [false; 16];
static mut SC_EVENTFD: [u64; 64] = [0; 64];
static mut SC_EVENTFD_USED: [bool; 64] = [false; 64];
static mut SC_SYMLINKS: [[u8; 128]; 32] = [[0; 128]; 32];
static mut SC_SYMLINK_TARGETS: [[u8; 128]; 32] = [[0; 128]; 32];
static mut SC_SYMLINK_LEN: [usize; 32] = [0; 32];
static mut SC_SYMLINK_TLEN: [usize; 32] = [0; 32];
static mut SC_SYMLINK_USED: [bool; 32] = [false; 32];
static mut SC_FILE_MODE: [u32; 128] = [0o644; 128];
static mut SC_ALARM_MS: u64 = 0;


fn sc_set_last_error(e: u64) { unsafe { *core::ptr::addr_of_mut!(SC_LAST_ERROR) = e; } }
fn sc_write_u32(ptr: u64, val: u32) -> Result<(), u64> { if ptr==0{return Ok(());} if let Err(e)=validate_user_buffer(ptr,4,true){return Err(e);} unsafe{core::ptr::write_unaligned(ptr as *mut u32,val);} Ok(()) }
fn sc_copy_to_user(dst: u64, dst_len: u64, src: &[u8]) -> Result<u64, u64> {
    let n = core::cmp::min(src.len(), dst_len as usize);
    if n==0 { return Ok(0); }
    if let Err(e)=validate_user_buffer(dst, n as u64, true){return Err(e);}
    unsafe { core::ptr::copy_nonoverlapping(src.as_ptr(), dst as *mut u8, n); }
    Ok(n as u64)
}
fn sc_copy_cstr_to_user(dst: u64, dst_len: u64, src: &[u8]) -> Result<u64, u64> {
    if dst_len==0 { return Ok(0); }
    let n = core::cmp::min(src.len(), (dst_len as usize).saturating_sub(1));
    if let Err(e)=validate_user_buffer(dst, (n+1) as u64, true){return Err(e);}
    unsafe { core::ptr::copy_nonoverlapping(src.as_ptr(), dst as *mut u8, n); *((dst as *mut u8).add(n)) = 0; }
    Ok(n as u64)
}
fn sc_read_user(buf: u64, len: u64) -> Result<&'static [u8], u64> {
    let n = len as usize;
    if n==0 { return Ok(&[]); }
    if let Err(e)=validate_user_buffer(buf, len, false){return Err(e);}
    Ok(unsafe{core::slice::from_raw_parts(buf as *const u8, n)})
}
fn sc_ticks_ms() -> u64 { unsafe { read_tsc().wrapping_sub(BOOT_TSC) / 1_000_000 } }



static KERNEL_LOCK: AtomicU8 = AtomicU8::new(0);

fn lock_kernel() {
    while KERNEL_LOCK
        .compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
}

fn unlock_kernel() {
    KERNEL_LOCK.store(0, Ordering::Release);
}

fn make_handle(kind: u32, slot: u32) -> u64 {
    (u64::from(kind) << 32) | u64::from(slot)
}

fn handle_kind(handle: u64) -> u32 {
    (handle >> 32) as u32
}

fn handle_slot(handle: u64) -> usize {
    (handle & u64::from(u32::MAX)) as usize
}

#[used]
#[unsafe(link_section = ".requests_start_marker")]
static REQUESTS_START_MARKER: RequestsStartMarker = RequestsStartMarker::new();

#[used]
#[unsafe(link_section = ".requests")]
static BASE_REVISION: BaseRevision = BaseRevision::new();

#[used]
#[unsafe(link_section = ".requests")]
static FRAMEBUFFER_REQUEST: FramebufferRequest = FramebufferRequest::new();

#[used]
#[unsafe(link_section = ".requests")]
static HHDM_REQUEST: HhdmRequest = HhdmRequest::new();
#[used]
#[unsafe(link_section = ".requests")]
static MP_REQUEST: MpRequest = MpRequest::new();

#[used]
#[unsafe(link_section = ".requests")]
static MEMORY_MAP_REQUEST: MemoryMapRequest = MemoryMapRequest::new();

#[used]
#[unsafe(link_section = ".requests_end_marker")]
static REQUESTS_END_MARKER: RequestsEndMarker = RequestsEndMarker::new();

global_asm!(
    ".global enter_user_mode",
    "enter_user_mode:",
    "cli",
    "mov rax, qword ptr [rip + CURRENT_FPU_STATE_PTR]",
    "test rax, rax",
    "jz .Lenter_user_fpu_ready",
    "fxrstor64 [rax]",
    ".Lenter_user_fpu_ready:",
    "mov ax, 0x1b",
    "mov ds, ax",
    "mov es, ax",
    "mov rax, rdi",
    "mov rbx, rsi",
    "push 0x1b",
    "push rbx",
    "push 0x202",
    "push 0x23",
    "push rax",
    "iretq",
    ".global run_user_with_resume",
    "run_user_with_resume:",
    "cli",
    "push rbx",
    "push rbp",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "mov qword ptr [rip + KERNEL_RESUME_RSP], rsp",
    "mov rax, cr3",
    "mov qword ptr [rip + KERNEL_RESUME_CR3], rax",
    "mov cr3, rdx",
    "mov ax, 0x1b",
    "mov ds, ax",
    "mov es, ax",
    "mov rax, qword ptr [rip + CURRENT_FPU_STATE_PTR]",
    "test rax, rax",
    "jz .Lrun_user_fpu_ready",
    "fxrstor64 [rax]",
    ".Lrun_user_fpu_ready:",
    "mov rax, rdi",
    "mov rbx, rsi",
    "push 0x1b",
    "push rbx",
    "push 0x202",
    "push 0x23",
    "push rax",
    "xor eax, eax",
    "xor ebx, ebx",
    "xor ecx, ecx",
    "xor edx, edx",
    "xor esi, esi",
    "xor edi, edi",
    "xor ebp, ebp",
    "xor r8d, r8d",
    "xor r9d, r9d",
    "xor r10d, r10d",
    "xor r11d, r11d",
    "xor r12d, r12d",
    "xor r13d, r13d",
    "xor r14d, r14d",
    "xor r15d, r15d",
    "iretq",
    ".global resume_user_with_context",
    "resume_user_with_context:",
    "cli",
    "push rbx",
    "push rbp",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "mov qword ptr [rip + KERNEL_RESUME_RSP], rsp",
    "mov rax, cr3",
    "mov qword ptr [rip + KERNEL_RESUME_CR3], rax",
    "mov cr3, rsi",
    "mov rax, qword ptr [rip + CURRENT_FPU_STATE_PTR]",
    "test rax, rax",
    "jz .Lresume_user_fpu_ready",
    "fxrstor64 [rax]",
    ".Lresume_user_fpu_ready:",
    "mov rbx, rdi",
    "push 0x1b",
    "push qword ptr [rbx + 120]",
    "push qword ptr [rbx + 136]",
    "push 0x23",
    "push qword ptr [rbx + 128]",
    "mov ax, 0x1b",
    "mov ds, ax",
    "mov es, ax",
    "mov rax, qword ptr [rbx]",
    "mov rcx, qword ptr [rbx + 16]",
    "mov rdx, qword ptr [rbx + 24]",
    "mov rsi, qword ptr [rbx + 32]",
    "mov rdi, qword ptr [rbx + 40]",
    "mov rbp, qword ptr [rbx + 48]",
    "mov r8, qword ptr [rbx + 56]",
    "mov r9, qword ptr [rbx + 64]",
    "mov r10, qword ptr [rbx + 72]",
    "mov r11, qword ptr [rbx + 80]",
    "mov r12, qword ptr [rbx + 88]",
    "mov r13, qword ptr [rbx + 96]",
    "mov r14, qword ptr [rbx + 104]",
    "mov r15, qword ptr [rbx + 112]",
    "mov rbx, qword ptr [rbx + 8]",
    "iretq",
    ".global start_kernel_on_resume_stack",
    "start_kernel_on_resume_stack:",
    "mov rsp, qword ptr [rip + KERNEL_RESUME_STACK_TOP]",
    "xor rbp, rbp",
    "call kernel_run_loop",
    "1: hlt",
    "jmp 1b",
    ".global kernel_exit_resume",
    "kernel_exit_resume:",
    "cli",
    "mov ax, 0x10",
    "mov ds, ax",
    "mov es, ax",
    "mov ss, ax",
    "mov rax, qword ptr [rip + KERNEL_RESUME_CR3]",
    "mov cr3, rax",
    "mov rsp, qword ptr [rip + KERNEL_RESUME_RSP]",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbp",
    "pop rbx",
    "ret",
    ".global syscall_entry",
    "syscall_entry:",
    "mov qword ptr [rip + SYSCALL_USER_STACK], rsp",
    "mov qword ptr [rip + SYSCALL_USER_CONTEXT], rax",
    "mov qword ptr [rip + SYSCALL_USER_CONTEXT + 8], rbx",
    "mov qword ptr [rip + SYSCALL_USER_CONTEXT + 16], rcx",
    "mov qword ptr [rip + SYSCALL_USER_CONTEXT + 24], rdx",
    "mov qword ptr [rip + SYSCALL_USER_CONTEXT + 32], rsi",
    "mov qword ptr [rip + SYSCALL_USER_CONTEXT + 40], rdi",
    "mov qword ptr [rip + SYSCALL_USER_CONTEXT + 48], rbp",
    "mov qword ptr [rip + SYSCALL_USER_CONTEXT + 56], r8",
    "mov qword ptr [rip + SYSCALL_USER_CONTEXT + 64], r9",
    "mov qword ptr [rip + SYSCALL_USER_CONTEXT + 72], r10",
    "mov qword ptr [rip + SYSCALL_USER_CONTEXT + 80], r11",
    "mov qword ptr [rip + SYSCALL_USER_CONTEXT + 88], r12",
    "mov qword ptr [rip + SYSCALL_USER_CONTEXT + 96], r13",
    "mov qword ptr [rip + SYSCALL_USER_CONTEXT + 104], r14",
    "mov qword ptr [rip + SYSCALL_USER_CONTEXT + 112], r15",
    "mov qword ptr [rip + SYSCALL_USER_CONTEXT + 120], rsp",
    "mov rax, qword ptr [rip + CURRENT_FPU_STATE_PTR]",
    "test rax, rax",
    "jz .Lsyscall_fpu_saved",
    "fxsave64 [rax]",
    ".Lsyscall_fpu_saved:",
    "mov rsp, qword ptr [rip + SYSCALL_KERNEL_STACK_TOP]",
    "mov rax, qword ptr [rip + SYSCALL_USER_CONTEXT]",
    "mov qword ptr [rip + SYSCALL_SAVED_RAX], rax",
    "mov ax, 0x10",
    "mov ds, ax",
    "mov es, ax",
    "mov ss, ax",
    "mov rax, qword ptr [rip + SYSCALL_SAVED_RAX]",
    "push r11",
    "push rcx",
    "push r9",
    "push r8",
    "push r10",
    "push rdx",
    "push rsi",
    "push rdi",
    "push rax",
    "push qword ptr [rsp + 48]",
    "mov rdi, qword ptr [rsp + 8]",
    "mov rsi, qword ptr [rsp + 16]",
    "mov rdx, qword ptr [rsp + 24]",
    "mov rcx, qword ptr [rsp + 32]",
    "mov r8, qword ptr [rsp + 40]",
    "mov r9, qword ptr [rsp + 48]",
    "call syscall_dispatch",
    "add rsp, 8",
    "mov qword ptr [rsp], rax",
    "mov qword ptr [rsp + 24], rdx",
    "mov rax, qword ptr [rip + CURRENT_FPU_STATE_PTR]",
    "test rax, rax",
    "jz .Lsyscall_fpu_restored",
    "fxrstor64 [rax]",
    ".Lsyscall_fpu_restored:",
    "pop rax",
    "pop rdi",
    "pop rsi",
    "pop rdx",
    "pop r10",
    "pop r8",
    "pop r9",
    "pop rcx",
    "pop r11",
    "push rax",
    "mov ax, 0x1b",
    "mov ds, ax",
    "mov es, ax",
    "pop rax",
    "mov rsp, qword ptr [rip + SYSCALL_USER_STACK]",
    "sysretq",
    ".section .usercode,\"ax\"",
    ".global user_test_start",
    "user_test_start:",
    "mov rax, 19",
    "syscall",
    "mov rax, 25",
    "xor rdi, rdi",
    "mov rsi, 0x0000400000001000",
    "mov rdx, 8",
    "syscall",
    "test rdx, rdx",
    "jnz 3f",
    "mov rax, 25",
    "mov rdi, 1",
    "mov rsi, 0x0000400000001000",
    "mov rdx, 24",
    "syscall",
    "test rdx, rdx",
    "jnz 3f",
    "mov rax, 25",
    "mov rdi, 2",
    "mov rsi, 0x0000400000001000",
    "mov rdx, 24",
    "syscall",
    "test rdx, rdx",
    "jnz 3f",
    "mov rax, 16",
    "syscall",
    "mov rax, 20",
    "mov rdi, 0x0000400000001000",
    "mov rsi, 2",
    "syscall",
    "cmp rax, 2",
    "jne 3f",
    "test rdx, rdx",
    "jnz 3f",
    "mov rsi, 0x0000400000001000",
    "cmp dword ptr [rsi], 1",
    "jne 3f",
    "cmp dword ptr [rsi + 16], 2",
    "jne 3f",
    "mov rax, 21",
    "mov rdi, 2",
    "mov rsi, 2",
    "syscall",
    "test rdx, rdx",
    "jnz 3f",
    "mov r12, rax",
    "mov rax, 21",
    "mov rdi, 1",
    "mov rsi, 1",
    "syscall",
    "test rdx, rdx",
    "jnz 3f",
    "mov r13, rax",
    "mov rsi, 0x0000400000001000",
    "mov byte ptr [rsi], 79",
    "mov byte ptr [rsi + 1], 75",
    "mov rax, 24",
    "mov rdi, r12",
    "mov rsi, 0x0000400000001000",
    "mov rdx, 2",
    "syscall",
    "cmp rax, 2",
    "jne 3f",
    "test rdx, rdx",
    "jnz 3f",
    "mov rax, 23",
    "mov rdi, r13",
    "mov rsi, 0x0000400000001000",
    "mov rdx, 16",
    "syscall",
    "cmp rax, 16",
    "jne 3f",
    "test rdx, rdx",
    "jnz 3f",
    "mov rsi, 0x0000400000001000",
    "cmp word ptr [rsi], 1",
    "jne 3f",
    "cmp dword ptr [rsi + 4], 2",
    "ja 3f",
    "mov rax, 4",
    "mov rdi, r13",
    "syscall",
    "test rdx, rdx",
    "jnz 3f",
    "mov rax, 4",
    "mov rdi, r12",
    "syscall",
    "test rdx, rdx",
    "jnz 3f",
    "mov rax, 24",
    "mov rdi, r12",
    "mov rsi, 0x0000400000001000",
    "mov rdx, 1",
    "syscall",
    "cmp rdx, 9",
    "jne 3f",
    "mov rax, 1",
    "mov rdi, 1",
    "mov rsi, 0x0000400000001000",
    "mov rdx, 2",
    "syscall",
    "2:",
    "mov rax, 2",
    "xor rdi, rdi",
    "mov rsi, 0x0000400000001000",
    "mov rdx, 1",
    "syscall",
    "test rdx, rdx",
    "jnz 2b",
    "mov rax, 1",
    "mov rdi, 1",
    "mov rsi, 0x0000400000001000",
    "mov rdx, 1",
    "syscall",
    "jmp 2b",
    "3:",
    "mov rsi, 0x0000400000001000",
    "mov byte ptr [rsi], 33",
    "mov rax, 1",
    "mov rdi, 1",
    "mov rsi, 0x0000400000001000",
    "mov rdx, 1",
    "syscall",
    "jmp 3b",
    ".global user_test_end",
    "user_test_end:",
    ".global scheduler_test_start",
    "scheduler_test_start:",
    "mov rsi, 0x0000400000001000",
    "cmp dword ptr [rsi], 0",
    "jne 4f",
    "mov dword ptr [rsi], 1",
    "mov r12, 0x13572468",
    "mov rax, 103",
    "syscall",
    "cmp r12, 0x13572468",
    "jne 4f",
    "cmp dword ptr [rsi], 1",
    "jne 4f",
    "mov dword ptr [rsi], 2",
    "mov rax, 103",
    "syscall",
    "cmp r12, 0x13572468",
    "jne 4f",
    "cmp dword ptr [rsi], 2",
    "jne 4f",
    "xor rdi, rdi",
    "jmp 5f",
    "4:",
    "mov rdi, 1",
    "5:",
    "xor rax, rax",
    "syscall",
    "6: jmp 6b",
    ".global scheduler_test_end",
    "scheduler_test_end:",
    ".global preemption_test_start",
    "preemption_test_start:",
    "mov r12, 0x13572468",
    "mov r13, 0x24681357",
    "mov r11, 0x35792468",
    "mov rcx, 0x05f5e100",
    "1: dec rcx",
    "jnz 1b",
    "cmp r12, 0x13572468",
    "jne 2f",
    "cmp r13, 0x24681357",
    "jne 2f",
    "cmp r11, 0x35792468",
    "jne 2f",
    "xor rdi, rdi",
    "jmp 3f",
    "2: mov rdi, 1",
    "3: xor rax, rax",
    "syscall",
    "4: jmp 4b",
    ".global preemption_test_end",
    "preemption_test_end:",
    ".global user_fault_test_start",
    "user_fault_test_start:",
    "mov rax, 0x0000400000200000",
    "mov byte ptr [rax], 0xaa",
    "mov rdi, 1",
    "xor rax, rax",
    "syscall",
    "5: jmp 5b",
    ".global user_fault_test_end",
    "user_fault_test_end:",
    ".global init_launcher_start",
    "init_launcher_start:",
    "mov r14, 8",
    "xor r15, r15",
    ".Linit_reap_loop:",
    "lea rdi, [rip + init_launcher_exit_path]",
    "mov esi, 15",
    "xor edx, edx",
    "xor ecx, ecx",
    "mov eax, 17",
    "syscall",
    "test rdx, rdx",
    "jnz 7f",
    "test rax, rax",
    "jz 7f",
    "cmp rax, r15",
    "je 7f",
    "mov r13, rax",
    "mov rdi, r13",
    "mov rsi, 0x0000400001003ff8",
    "xor edx, edx",
    "mov eax, 18",
    "syscall",
    "test rdx, rdx",
    "jnz 7f",
    "cmp rax, r13",
    "jne 7f",
    "cmp qword ptr [rsi], 7",
    "jne 7f",
    "mov r15, r13",
    "dec r14",
    "jnz .Linit_reap_loop",
    "lea rdi, [rip + init_launcher_program_path]",
    "mov esi, 10",
    "xor edx, edx",
    "xor ecx, ecx",
    "mov eax, 17",
    "syscall",
    "test rdx, rdx",
    "jnz 7f",
    "test rax, rax",
    "jz 7f",
    "mov r12, rax",
    "cmp r12, r15",
    "je 7f",
    "mov rdi, r12",
    "mov rsi, 0x0000400001003ff8",
    "xor edx, edx",
    "mov eax, 18",
    "syscall",
    "test rdx, rdx",
    "jnz 7f",
    "cmp rax, r12",
    "jne 7f",
    "cmp qword ptr [rsi], 0",
    "jne 7f",
    "xor edi, edi",
    "xor eax, eax",
    "syscall",
    "7: mov edi, 1",
    "xor eax, eax",
    "syscall",
    "8: jmp 8b",
    "init_launcher_exit_path: .ascii \"/bin/exit-seven\"",
    "init_launcher_program_path: .ascii \"/bin/hello\"",
    "init_launcher_program_path_end:",
    ".global init_launcher_end",
    "init_launcher_end:",
    ".global launcher_demo_start",
    "launcher_demo_start:",
    "lea rdi, [rip + launcher_demo_message]",
    "mov esi, 28",
    "mov eax, 191",
    "syscall",
    "test rdx, rdx",
    "jnz 9f",
    "xor edi, edi",
    "xor eax, eax",
    "syscall",
    "9: mov edi, 1",
    "xor eax, eax",
    "syscall",
    "10: jmp 10b",
    "launcher_demo_message: .ascii \"Hello from AlphaOS userspace\"",
    "launcher_demo_message_end:",
    ".byte 10",
    ".global launcher_demo_end",
    "launcher_demo_end:",
    ".global launcher_exit_seven_start",
    "launcher_exit_seven_start:",
    "mov edi, 7",
    "xor eax, eax",
    "syscall",
    "11: jmp 11b",
    ".global launcher_exit_seven_end",
    "launcher_exit_seven_end:",
    ".global ipc_test_start",
    "ipc_test_start:",
    "mov rdi, 0x0000400001003fe0",
    "xor esi, esi",
    "mov eax, 26",
    "syscall",
    "test rdx, rdx",
    "jnz .Lipc_test_fail",
    "mov r12, qword ptr [rdi]",
    "mov r13, qword ptr [rdi + 8]",
    "test r12, r12",
    "jz .Lipc_test_fail",
    "test r13, r13",
    "jz .Lipc_test_fail",
    "mov rdi, r13",
    "mov rsi, 0x0000400001003fd0",
    "mov edx, 4",
    "xor ecx, ecx",
    "mov eax, 28",
    "syscall",
    "cmp rdx, 11",
    "jne .Lipc_test_fail",
    "lea rsi, [rip + ipc_test_payload]",
    "mov rdi, r12",
    "mov edx, 4",
    "xor ecx, ecx",
    "mov eax, 27",
    "syscall",
    "test rdx, rdx",
    "jnz .Lipc_test_fail",
    "cmp rax, 4",
    "jne .Lipc_test_fail",
    "mov rdi, r13",
    "mov rsi, 0x0000400001003fd0",
    "mov edx, 4",
    "xor ecx, ecx",
    "mov eax, 28",
    "syscall",
    "test rdx, rdx",
    "jnz .Lipc_test_fail",
    "cmp rax, 4",
    "jne .Lipc_test_fail",
    "cmp dword ptr [rsi], 0x21435049",
    "jne .Lipc_test_fail",
    "mov rdi, r13",
    "mov eax, 29",
    "syscall",
    "test rdx, rdx",
    "jnz .Lipc_test_fail",
    "lea rsi, [rip + ipc_test_payload]",
    "mov rdi, r12",
    "mov edx, 4",
    "xor ecx, ecx",
    "mov eax, 27",
    "syscall",
    "cmp rdx, 32",
    "jne .Lipc_test_fail",
    "mov rdi, r12",
    "mov eax, 29",
    "syscall",
    "test rdx, rdx",
    "jnz .Lipc_test_fail",
    "xor edi, edi",
    "mov eax, 165",
    "syscall",
    "test rdx, rdx",
    "jnz .Lipc_test_fail",
    "mov r12, rax",
    "mov rdi, r12",
    "mov eax, 166",
    "syscall",
    "cmp rdx, 11",
    "jne .Lipc_test_fail",
    "mov rdi, r12",
    "mov eax, 167",
    "syscall",
    "test rdx, rdx",
    "jnz .Lipc_test_fail",
    "mov rdi, r12",
    "mov eax, 166",
    "syscall",
    "test rdx, rdx",
    "jnz .Lipc_test_fail",
    "mov rdi, r12",
    "mov eax, 168",
    "syscall",
    "test rdx, rdx",
    "jnz .Lipc_test_fail",
    "xor edi, edi",
    "xor eax, eax",
    "syscall",
    ".Lipc_test_fail:",
    "mov edi, 1",
    "xor eax, eax",
    "syscall",
    ".Lipc_test_hang: jmp .Lipc_test_hang",
    "ipc_test_payload: .ascii \"IPC!\"",
    ".global ipc_test_end",
    "ipc_test_end:",
    ".global memory_test_start",
    "memory_test_start:",
    "mov edi, 1000",
    "mov esi, 4096",
    "mov eax, 12",
    "syscall",
    "test rdx, rdx",
    "jnz .Lmemory_test_fail",
    "mov r12, rax",
    "test r12, r12",
    "jz .Lmemory_test_fail",
    "cmp qword ptr [r12], 0",
    "jne .Lmemory_test_fail",
    "mov dword ptr [r12], 0x5a5a1234",
    "cmp dword ptr [r12], 0x5a5a1234",
    "jne .Lmemory_test_fail",
    "mov rdi, r12",
    "mov esi, 1000",
    "mov eax, 13",
    "syscall",
    "test rdx, rdx",
    "jnz .Lmemory_test_fail",
    "mov rdi, r12",
    "mov esi, 1000",
    "mov eax, 13",
    "syscall",
    "cmp rdx, 22",
    "jne .Lmemory_test_fail",
    "mov edi, 1000",
    "mov esi, 4096",
    "mov eax, 12",
    "syscall",
    "test rdx, rdx",
    "jnz .Lmemory_test_fail",
    "cmp rax, r12",
    "jne .Lmemory_test_fail",
    "mov rdi, rax",
    "mov esi, 1000",
    "mov eax, 13",
    "syscall",
    "test rdx, rdx",
    "jnz .Lmemory_test_fail",
    "xor edi, edi",
    "mov esi, 4096",
    "xor edx, edx",
    "xor ecx, ecx",
    "xor r8d, r8d",
    "mov eax, 10",
    "syscall",
    "test rdx, rdx",
    "jnz .Lmemory_test_fail",
    "mov r12, rax",
    "mov rdi, r12",
    "mov esi, 4096",
    "mov edx, 1",
    "mov eax, 40",
    "syscall",
    "cmp rdx, 95",
    "jne .Lmemory_test_fail",
    "mov rdi, r12",
    "mov esi, 4096",
    "mov eax, 11",
    "syscall",
    "test rdx, rdx",
    "jnz .Lmemory_test_fail",
    "mov rdi, r12",
    "mov esi, 4096",
    "mov eax, 11",
    "syscall",
    "cmp rdx, 22",
    "jne .Lmemory_test_fail",
    "xor edi, edi",
    "mov rsi, 0x0000800000000000",
    "xor edx, edx",
    "mov eax, 38",
    "syscall",
    "cmp rdx, 12",
    "jne .Lmemory_test_fail",
    "mov rdi, 0x0000400000000000",
    "mov esi, 4096",
    "mov eax, 13",
    "syscall",
    "cmp rdx, 22",
    "jne .Lmemory_test_fail",
    "mov edi, 4096",
    "mov esi, 4096",
    "mov eax, 12",
    "syscall",
    "test rdx, rdx",
    "jnz .Lmemory_test_fail",
    "test rax, rax",
    "jz .Lmemory_test_fail",
    "xor edi, edi",
    "xor eax, eax",
    "syscall",
    ".Lmemory_test_fail:",
    "mov edi, 1",
    "xor eax, eax",
    "syscall",
    ".Lmemory_test_hang: jmp .Lmemory_test_hang",
    ".global memory_test_end",
    "memory_test_end:",
    ".global m10_storage_test_start",
    "m10_storage_test_start:",
    "sub rsp, 8192",
    "mov r15d, 21",
    "lea rdi, [rip + m10_storage_path]",
    "mov esi, 12",
    "mov edx, 1",
    "xor ecx, ecx",
    "mov eax, 3",
    "syscall",
    "cmp rdx, 2",
    "je .Lm10_storage_seed",
    "test rdx, rdx",
    "jnz .Lm10_storage_fail",
    "mov r12, rax",
    "mov r15d, 23",
    "mov rdi, r12",
    "mov rsi, rsp",
    "mov edx, 8192",
    "mov eax, 5",
    "syscall",
    "cmp rax, 8192",
    "jne .Lm10_storage_fail",
    "mov r15d, 24",
    "mov rbx, 0x45524f545330314d",
    "cmp qword ptr [rsp], rbx",
    "jne .Lm10_storage_fail",
    "xor r13d, r13d",
    ".Lm10_storage_verify_large_file:",
    "mov eax, r13d",
    "imul eax, eax, 37",
    "add eax, 11",
    "cmp byte ptr [rsp + r13 + 8], al",
    "jne .Lm10_storage_fail",
    "inc r13d",
    "cmp r13d, 8184",
    "jne .Lm10_storage_verify_large_file",
    "mov r15d, 25",
    "mov rdi, r12",
    "lea rsi, [rip + m10_storage_payload]",
    "mov edx, 8",
    "mov eax, 6",
    "syscall",
    "cmp rdx, 9",
    "jne .Lm10_storage_fail",
    "mov r15d, 26",
    "mov rdi, r12",
    "mov eax, 4",
    "syscall",
    "test rdx, rdx",
    "jnz .Lm10_storage_fail",
    "mov r15d, 27",
    "lea rdi, [rip + m10_entry_19]",
    "mov esi, 13",
    "mov edx, 1",
    "xor ecx, ecx",
    "mov eax, 3",
    "syscall",
    "test rdx, rdx",
    "jnz .Lm10_storage_fail",
    "mov r12, rax",
    "mov r15d, 32",
    "mov rdi, r12",
    "mov rsi, rsp",
    "mov edx, 8",
    "mov eax, 5",
    "syscall",
    "cmp rax, 8",
    "jne .Lm10_storage_fail",
    "mov rbx, 0x21454c494630314d",
    "cmp qword ptr [rsp], rbx",
    "jne .Lm10_storage_fail",
    "mov rdi, r12",
    "mov eax, 4",
    "syscall",
    "test rdx, rdx",
    "jnz .Lm10_storage_fail",
    "xor edi, edi",
    "xor eax, eax",
    "syscall",
    ".Lm10_storage_seed:",
    "mov r15d, 28",
    "lea rdi, [rip + m10_storage_path]",
    "mov esi, 12",
    "mov edx, 14",
    "xor ecx, ecx",
    "mov eax, 3",
    "syscall",
    "test rdx, rdx",
    "jnz .Lm10_storage_fail",
    "mov r12, rax",
    "mov r15d, 22",
    "mov rdi, r12",
    "mov rsi, rsp",
    "mov edx, 1",
    "mov eax, 5",
    "syscall",
    "cmp rdx, 9",
    "jne .Lm10_storage_fail",
    "mov rbx, 0x45524f545330314d",
    "mov qword ptr [rsp], rbx",
    "xor r13d, r13d",
    ".Lm10_storage_fill_large_file:",
    "mov eax, r13d",
    "imul eax, eax, 37",
    "add eax, 11",
    "mov byte ptr [rsp + r13 + 8], al",
    "inc r13d",
    "cmp r13d, 8184",
    "jne .Lm10_storage_fill_large_file",
    "mov r15d, 29",
    "mov rdi, r12",
    "mov rsi, rsp",
    "mov edx, 8192",
    "mov eax, 6",
    "syscall",
    "cmp rax, 8192",
    "je .Lm10_storage_write_succeeded",
    "test rdx, rdx",
    "jz .Lm10_storage_short_write",
    "mov edi, edx",
    "xor eax, eax",
    "syscall",
    ".Lm10_storage_short_write:",
    "mov edi, 31",
    "xor eax, eax",
    "syscall",
    ".Lm10_storage_write_succeeded:",
    "mov rbx, r12",
    "xor r14d, r14d",
    ".Lm10_storage_create_many_files:",
    "cld",
    "lea rsi, [rip + m10_entry_path]",
    "lea rdi, [rsp + 128]",
    "mov ecx, 13",
    "rep movsb",
    "mov eax, r14d",
    "xor edx, edx",
    "mov ecx, 10",
    "div ecx",
    "add al, 48",
    "add dl, 48",
    "mov byte ptr [rsp + 139], al",
    "mov byte ptr [rsp + 140], dl",
    "lea rdi, [rsp + 128]",
    "mov esi, 13",
    "mov edx, 14",
    "xor ecx, ecx",
    "mov eax, 3",
    "syscall",
    "test rdx, rdx",
    "jnz .Lm10_storage_fail",
    "mov r12, rax",
    "mov r15d, 33",
    "mov rdi, r12",
    "lea rsi, [rip + m10_entry_payload]",
    "mov edx, 8",
    "mov eax, 6",
    "syscall",
    "cmp rax, 8",
    "jne .Lm10_storage_fail",
    "mov rdi, r12",
    "mov eax, 4",
    "syscall",
    "test rdx, rdx",
    "jnz .Lm10_storage_fail",
    "inc r14d",
    "cmp r14d, 20",
    "jne .Lm10_storage_create_many_files",
    "mov r12, rbx",
    "mov r15d, 20",
    "mov rdi, r12",
    "mov eax, 216",
    "syscall",
    "test rdx, rdx",
    "jnz .Lm10_storage_flush_fail",
    "mov r15d, 30",
    "mov rdi, r12",
    "mov eax, 4",
    "syscall",
    "test rdx, rdx",
    "jnz .Lm10_storage_fail",
    "mov edi, 10",
    "xor eax, eax",
    "syscall",
    ".Lm10_storage_flush_fail:",
    "mov edi, 20",
    "xor eax, eax",
    "syscall",
    ".Lm10_storage_fail:",
    "mov edi, r15d",
    "xor eax, eax",
    "syscall",
    "6: jmp 6b",
    "m10_storage_path: .ascii \"/m10-persist\"",
    "m10_storage_payload: .ascii \"M10STORE\"",
    "m10_entry_path: .ascii \"/m10-entry-00\"",
    "m10_entry_19: .ascii \"/m10-entry-19\"",
    "m10_entry_payload: .ascii \"M10FILE!\"",
    ".global m10_storage_test_end",
    "m10_storage_test_end:",
    ".global m10_ntfs_root_test_start",
    "m10_ntfs_root_test_start:",
    "sub rsp, 64",
    "mov r15d, 45",
    "lea rdi, [rip + m10_ramfs_only_path]",
    "mov esi, 10",
    "mov edx, 1",
    "xor ecx, ecx",
    "mov eax, 3",
    "syscall",
    "test rdx, rdx",
    "jz .Lm10_ntfs_root_test_fail",
    "cmp rdx, 2",
    "jne .Lm10_ntfs_root_test_fail",
    "mov r15d, 46",
    "lea rdi, [rip + m10_ntfs_root_path]",
    "mov esi, 1",
    "mov edx, 1",
    "xor ecx, ecx",
    "mov eax, 3",
    "syscall",
    "test rdx, rdx",
    "jnz .Lm10_ntfs_root_test_fail",
    "mov r12, rax",
    "mov rdi, r12",
    "mov rsi, rsp",
    "mov eax, 42",
    "syscall",
    "test rdx, rdx",
    "jnz .Lm10_ntfs_root_test_fail",
    "cmp dword ptr [rsp + 8], 493",
    "jne .Lm10_ntfs_root_test_fail",
    "lea rdi, [rip + m10_ntfs_root_path]",
    "mov esi, 1",
    "mov eax, 231",
    "syscall",
    "test rdx, rdx",
    "jnz .Lm10_ntfs_root_test_fail",
    "test rax, rax",
    "jz .Lm10_ntfs_root_test_fail",
    "mov rdi, r12",
    "mov eax, 4",
    "syscall",
    "test rdx, rdx",
    "jnz .Lm10_ntfs_root_test_fail",
    "mov r15d, 47",
    "lea rdi, [rip + m10_ntfs_test_file_path]",
    "mov esi, 13",
    "mov eax, 200",
    "syscall",
    "test rdx, rdx",
    "jnz .Lm10_ntfs_root_test_fail",
    "test rax, rax",
    "jz .Lm10_ntfs_skip_file_test",
    "lea rdi, [rip + m10_ntfs_test_file_path]",
    "mov esi, 13",
    "mov edx, 1",
    "xor ecx, ecx",
    "mov eax, 3",
    "syscall",
    "test rdx, rdx",
    "jnz .Lm10_ntfs_root_test_fail",
    "mov r12, rax",
    "mov rdi, r12",
    "mov rsi, rsp",
    "mov eax, 42",
    "syscall",
    "test rdx, rdx",
    "jnz .Lm10_ntfs_root_test_fail",
    "cmp qword ptr [rsp], 31",
    "jne .Lm10_ntfs_root_test_fail",
    "cmp dword ptr [rsp + 8], 420",
    "jne .Lm10_ntfs_root_test_fail",
    "mov rdi, r12",
    "mov eax, 4",
    "syscall",
    "test rdx, rdx",
    "jnz .Lm10_ntfs_root_test_fail",
    "lea rdi, [rip + m10_ntfs_test_file_path]",
    "mov esi, 13",
    "lea rdx, [rsp + 16]",
    "mov r10d, 31",
    "mov eax, 226",
    "syscall",
    "test rdx, rdx",
    "jz .Lm10_ntfs_read_all_ok",
    "mov r15d, edx",
    "jmp .Lm10_ntfs_root_test_fail",
    ".Lm10_ntfs_read_all_ok:",
    "cmp rax, 31",
    "je .Lm10_ntfs_read_all_size_ok",
    "mov r15d, 49",
    "jmp .Lm10_ntfs_root_test_fail",
    ".Lm10_ntfs_read_all_size_ok:",
    "mov r15d, 48",
    "cmp dword ptr [rsp + 16], 0x5346544e",
    "jne .Lm10_ntfs_root_test_fail",
    "cmp dword ptr [rsp + 32], 0x46495245",
    "jne .Lm10_ntfs_root_test_fail",
    "cmp word ptr [rsp + 44], 0x4d45",
    "jne .Lm10_ntfs_root_test_fail",
    "cmp byte ptr [rsp + 46], 0x55",
    "jne .Lm10_ntfs_root_test_fail",
    ".Lm10_ntfs_skip_file_test:",
    "mov r15d, 45",
    "lea rdi, [rip + m10_readonly_create_path]",
    "mov esi, 19",
    "mov edx, 14",
    "xor ecx, ecx",
    "mov eax, 3",
    "syscall",
    "test rdx, rdx",
    "jz .Lm10_ntfs_root_test_fail",
    "cmp rdx, 30",
    "jne .Lm10_ntfs_root_test_fail",
    "mov edi, 44",
    "xor eax, eax",
    "syscall",
    ".Lm10_ntfs_root_test_fail:",
    "mov edi, r15d",
    "xor eax, eax",
    "syscall",
    "7: jmp 7b",
    "m10_ramfs_only_path: .ascii \"/proc/info\"",
    "m10_ntfs_root_path: .ascii \"/\"",
    "m10_ntfs_test_file_path: .ascii \"test_read.txt\"",
    "m10_readonly_create_path: .ascii \"/m10-readonly-probe\"",
    ".global m10_ntfs_root_test_end",
    "m10_ntfs_root_test_end:",
    ".global fpu_test_a_start",
    "fpu_test_a_start:",
    "sub rsp, 16",
    "mov rax, 0x1122334455667788",
    "movq xmm0, rax",
    "fld1",
    "mov ecx, 0x007fffff",
    ".Lfpu_test_a_spin:",
    "dec ecx",
    "jnz .Lfpu_test_a_spin",
    "movq rax, xmm0",
    "mov rbx, 0x1122334455667788",
    "cmp rax, rbx",
    "jne .Lfpu_test_a_xmm_fail",
    "fstp qword ptr [rsp]",
    "mov rax, qword ptr [rsp]",
    "mov rbx, 0x3ff0000000000000",
    "cmp rax, rbx",
    "jne .Lfpu_test_a_x87_fail",
    "add rsp, 16",
    "xor edi, edi",
    "xor eax, eax",
    "syscall",
    "jmp .Lfpu_test_a_hang",
    ".Lfpu_test_a_xmm_fail:",
    "add rsp, 16",
    "mov edi, 1",
    "xor eax, eax",
    "syscall",
    "jmp .Lfpu_test_a_hang",
    ".Lfpu_test_a_x87_fail:",
    "add rsp, 16",
    "mov edi, 2",
    "xor eax, eax",
    "syscall",
    ".Lfpu_test_a_hang: jmp .Lfpu_test_a_hang",
    ".global fpu_test_a_end",
    "fpu_test_a_end:",
    ".global fpu_test_b_start",
    "fpu_test_b_start:",
    "sub rsp, 16",
    "mov rax, 0x8877665544332211",
    "movq xmm0, rax",
    "fldz",
    "mov ecx, 0x007fffff",
    ".Lfpu_test_b_spin:",
    "dec ecx",
    "jnz .Lfpu_test_b_spin",
    "movq rax, xmm0",
    "mov rbx, 0x8877665544332211",
    "cmp rax, rbx",
    "jne .Lfpu_test_b_xmm_fail",
    "fstp qword ptr [rsp]",
    "cmp qword ptr [rsp], 0",
    "jne .Lfpu_test_b_x87_fail",
    "add rsp, 16",
    "xor edi, edi",
    "xor eax, eax",
    "syscall",
    "jmp .Lfpu_test_b_hang",
    ".Lfpu_test_b_xmm_fail:",
    "add rsp, 16",
    "mov edi, 3",
    "xor eax, eax",
    "syscall",
    "jmp .Lfpu_test_b_hang",
    ".Lfpu_test_b_x87_fail:",
    "add rsp, 16",
    "mov edi, 4",
    "xor eax, eax",
    "syscall",
    ".Lfpu_test_b_hang: jmp .Lfpu_test_b_hang",
    ".global fpu_test_b_end",
    "fpu_test_b_end:",
    ".global fault_survivor_test_start",
    "fault_survivor_test_start:",
    "xor rdi, rdi",
    "xor rax, rax",
    "syscall",
    "6: jmp 6b",
    ".global fault_survivor_test_end",
    "fault_survivor_test_end:",
    ".section .text,\"ax\"",
    ".global kernel_thread_context_switch",
    "kernel_thread_context_switch:",
    "push rbx",
    "push rbp",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "mov qword ptr [rsi], rsp",
    "fxsave64 [rdx]",
    "mov rsp, rdi",
    "fxrstor64 [rcx]",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbp",
    "pop rbx",
    "ret",
    ".global kernel_thread_fpu_test_a",
    "kernel_thread_fpu_test_a:",
    "sub rsp, 24",
    "mov rax, 0x1122334455667788",
    "movq xmm0, rax",
    "fld1",
    "call kernel_thread_yield",
    "movq rax, xmm0",
    "mov rbx, 0x1122334455667788",
    "cmp rax, rbx",
    "jne .Lkt_fpu_a_xmm_fail",
    "fstp qword ptr [rsp]",
    "mov rax, qword ptr [rsp]",
    "mov rbx, 0x3ff0000000000000",
    "cmp rax, rbx",
    "jne .Lkt_fpu_a_x87_fail",
    "add rsp, 24",
    "lock inc qword ptr [rip + KERNEL_THREAD_FPU_TEST_A]",
    "ret",
    ".Lkt_fpu_a_xmm_fail:",
    ".Lkt_fpu_a_x87_fail:",
    "add rsp, 24",
    "lock inc qword ptr [rip + KERNEL_THREAD_FPU_TEST_FAILURES]",
    "ret",
    ".global kernel_thread_fpu_test_b",
    "kernel_thread_fpu_test_b:",
    "sub rsp, 24",
    "mov rax, 0x8877665544332211",
    "movq xmm0, rax",
    "fldz",
    "call kernel_thread_yield",
    "movq rax, xmm0",
    "mov rbx, 0x8877665544332211",
    "cmp rax, rbx",
    "jne .Lkt_fpu_b_xmm_fail",
    "fstp qword ptr [rsp]",
    "cmp qword ptr [rsp], 0",
    "jne .Lkt_fpu_b_x87_fail",
    "add rsp, 24",
    "lock inc qword ptr [rip + KERNEL_THREAD_FPU_TEST_B]",
    "ret",
    ".Lkt_fpu_b_xmm_fail:",
    ".Lkt_fpu_b_x87_fail:",
    "add rsp, 24",
    "lock inc qword ptr [rip + KERNEL_THREAD_FPU_TEST_FAILURES]",
    "ret",
);

unsafe extern "C" {
    fn enter_user_mode(instruction_pointer: u64, stack_pointer: u64) -> !;
    fn run_user_with_resume(instruction_pointer: u64, stack_pointer: u64, address_space_root: u64);
    fn resume_user_with_context(context: *const UserContext, address_space_root: u64);
    fn kernel_exit_resume() -> !;
    pub(crate) fn kernel_thread_context_switch(
        next_rsp: u64,
        old_rsp: *mut u64,
        old_fpu: *mut FpuState,
        new_fpu: *const FpuState,
    );
    safe fn kernel_thread_fpu_test_a();
    safe fn kernel_thread_fpu_test_b();
    fn start_kernel_on_resume_stack() -> !;
    fn syscall_entry();
    static user_test_start: u8;
    static user_test_end: u8;
    static scheduler_test_start: u8;
    static scheduler_test_end: u8;
    static preemption_test_start: u8;
    static preemption_test_end: u8;
    static user_fault_test_start: u8;
    static user_fault_test_end: u8;
    static init_launcher_start: u8;
    static init_launcher_end: u8;
    static launcher_demo_start: u8;
    static launcher_demo_end: u8;
    static launcher_exit_seven_start: u8;
    static launcher_exit_seven_end: u8;
    static ipc_test_start: u8;
    static ipc_test_end: u8;
    static memory_test_start: u8;
    static memory_test_end: u8;
    static m10_storage_test_start: u8;
    static m10_storage_test_end: u8;
    static m10_ntfs_root_test_start: u8;
    static m10_ntfs_root_test_end: u8;
    static fpu_test_a_start: u8;
    static fpu_test_a_end: u8;
    static fpu_test_b_start: u8;
    static fpu_test_b_end: u8;
    static fault_survivor_test_start: u8;
    static fault_survivor_test_end: u8;
}



fn m12_self_test() {
    let ok = security::checked_range(u64::MAX - 4, 16, USER_CODE_BASE, USER_ADDRESS_LIMIT).is_none()
        && security::checked_range(0x1000, 0x100, USER_CODE_BASE, USER_ADDRESS_LIMIT).is_none()
        && security::checked_range(USER_CODE_BASE, 0x1000, USER_CODE_BASE, USER_ADDRESS_LIMIT).is_some()
        && security::decode_handle((0x40u64 << 32) | 0xFFFF_FFFF, MAX_OPEN_FILES as u32).is_none()
        && security::decode_handle((0x99u64 << 32) | 1, MAX_OPEN_FILES as u32).is_none()
        && security::decode_handle((0x40u64 << 32) | 1, MAX_OPEN_FILES as u32).is_some()
        && !security::owner_allows(8, 7)
        && security::owner_allows(0, 7)
        && security::normalize_path(b"/../../etc/passwd", b"/home/user").is_none()
        && security::normalize_path(b"apps/test.c", b"/home/user").is_some();
    serial::write(if ok { "M12 security: PASS\r\n" } else { "M12 security: FAIL\r\n" });
}

fn ntfs_write_self_test() {
    const SRC: &str = "/m10_write.txt";
    const DST: &str = "/m10_renamed.txt";
    let mut buf = [0u8; 32];

    let ok = crate::ntfs::create_file(SRC).is_ok()
        && crate::ntfs::write_at(SRC, 0, b"Hello NTFS!").is_ok()
        && crate::ntfs::read_at(SRC, 0, &mut buf)
            .map(|(n, _)| n == 11 && &buf[..n] == b"Hello NTFS!")
            .unwrap_or(false)
        && crate::ntfs::write_at(SRC, 11, b" appended").is_ok()
        && crate::ntfs::read_at(SRC, 0, &mut buf)
            .map(|(n, _)| n == 20 && &buf[..n] == b"Hello NTFS! appended")
            .unwrap_or(false)
        && crate::ntfs::rename_file(SRC, DST).is_ok()
        && crate::ntfs::read_at(DST, 0, &mut buf)
            .map(|(n, _)| n == 20 && &buf[..n] == b"Hello NTFS! appended")
            .unwrap_or(false)
        && crate::ntfs::truncate_file(DST, 5).is_ok()
        && crate::ntfs::metadata(DST).map(|(size, _)| size == 5).unwrap_or(false)
        && crate::ntfs::delete_file(DST).is_ok()
        && matches!(
            crate::ntfs::read_at(DST, 0, &mut buf),
            Err(viva_uefi_ntfs::NtfsError::NotFound)
        );

    if ok {
        serial::write("M10 NTFS create/write/append/rename/truncate/delete: PASS\r\n");
    } else {
        serial::write("M10 NTFS create/write/append/rename/truncate/delete: FAIL\r\n");
    }

    // Hibernation refusal: create a fabricated hiberfil.sys with a HIBR header
    // through the real write path, then require mount_read_only to refuse it.
    const HIBER: &str = "/hiberfil.sys";
    let mut hiber = [0u8; 4096];
    hiber[..4].copy_from_slice(b"HIBR");
    let fixture_ok = crate::ntfs::create_file(HIBER).is_ok()
        && crate::ntfs::write_at(HIBER, 0, &hiber).is_ok();
    if fixture_ok {
        let refused = matches!(
            crate::ntfs::mount_read_only(),
            Err(crate::ntfs::MountError::HibernatedVolume)
        );
        serial::write(if refused {
            "M10 NTFS hibernated volume refusal: PASS\r\n"
        } else {
            "M10 NTFS hibernated volume refusal: FAIL\r\n"
        });
        let _ = crate::ntfs::delete_file(HIBER);
        let _ = crate::ntfs::mount_read_write();
    } else {
        serial::write("M10 NTFS hibernated volume refusal: fixture failed\r\n");
    }

    // Reboot persistence marker: first boot writes it, later boots read it back.
    const MARK: &str = "/m10_persist.txt";
    let mut mbuf = [0u8; 16];
    match crate::ntfs::read_at(MARK, 0, &mut mbuf) {
        Ok((n, _)) if n == 7 && &mbuf[..n] == b"persist" => {
            serial::write("M10 NTFS reboot persistence: PASS\r\n");
        }
        _ => {
            let written = crate::ntfs::create_file(MARK).is_ok()
                && crate::ntfs::write_at(MARK, 0, b"persist").is_ok();
            serial::write(if written {
                "M10 NTFS reboot persistence: marker written\r\n"
            } else {
                "M10 NTFS reboot persistence: marker write FAILED\r\n"
            });
        }
    }

    // MSD protected root: userspace writes must be refused.
    let locked = crate::ntfs::write_at(
        "/msd/alphaOS/Root/system.mf",
        0,
        b"tamper",
    )
    .is_err();
    serial::write(if locked {
        "M10 MSD root protection: PASS\r\n"
    } else {
        "M10 MSD root protection: FAIL\r\n"
    });
}

static ACC_ROW: AtomicU64 = AtomicU64::new(0);
static ACC_COL: AtomicU64 = AtomicU64::new(0);
static ACC_FRAME: AtomicBool = AtomicBool::new(false);

const ACC_X: usize = 24;
const ACC_Y: usize = 28;
const ACC_LINE_H: usize = 20;
const ACC_CHAR_W: usize = 16;
const ACC_BG: (u8, u8, u8) = (0x10, 0x14, 0x1C);

// Scrollback: committed output lines are kept in a ring so Up/Down can review
// history without losing it when the screen fills.
const ACC_HIST_CAP: usize = 256;
const ACC_LINE_CAP: usize = 128;
static mut ACC_HISTORY: [[u8; ACC_LINE_CAP]; ACC_HIST_CAP] = [[0; ACC_LINE_CAP]; ACC_HIST_CAP];
static mut ACC_HIST_LEN: [usize; ACC_HIST_CAP] = [0; ACC_HIST_CAP];
static ACC_HIST_HEAD: AtomicU64 = AtomicU64::new(0);
static ACC_HIST_COUNT: AtomicU64 = AtomicU64::new(0);
static ACC_SCROLL: AtomicU64 = AtomicU64::new(0);
static mut ACC_CURLINE: [u8; ACC_LINE_CAP] = [0; ACC_LINE_CAP];
static mut ACC_CURLEN: usize = 0;

/// Custom 16x16 ACC font: scales the built-in 8x8 glyphs 2x and draws a panel
/// frame so the terminal looks distinct from kernel text.
fn acc_text_2x(
    address: *mut u8,
    width: usize,
    height: usize,
    pitch: usize,
    format: PixelFormat,
    x: usize,
    y: usize,
    text: &str,
    red: u8,
    green: u8,
    blue: u8,
) {
    for (index, byte) in text.bytes().enumerate() {
        if !(32..=126).contains(&byte) {
            continue;
        }
        let glyph = &font::FONT8X8[((byte - 32) as usize) * 8..((byte - 32) as usize) * 8 + 8];
        let origin = x.saturating_add(index.saturating_mul(16));
        for (row, bits) in glyph.iter().enumerate() {
            for column in 0..8 {
                if bits & (0x80 >> column) == 0 {
                    continue;
                }
                for dy in 0..2 {
                    for dx in 0..2 {
                        write_pixel(
                            address,
                            width,
                            height,
                            pitch,
                            format,
                            origin + column * 2 + dx,
                            y + row * 2 + dy,
                            red,
                            green,
                            blue,
                        );
                    }
                }
            }
        }
    }
}

fn acc_frame(console: &Console) {
    if ACC_FRAME.load(Ordering::Acquire) {
        return;
    }
    // Header band + separator in ACC green.
    for y in 4..12 {
        for x in 16..console.width.saturating_sub(16) {
            write_pixel(
                console.address,
                console.width,
                console.height,
                console.pitch,
                console.pixel_format,
                x,
                y,
                0x20,
                0x50,
                0x20,
            );
        }
    }
    for y in 18..20 {
        for x in 16..console.width.saturating_sub(16) {
            write_pixel(
                console.address,
                console.width,
                console.height,
                console.pitch,
                console.pixel_format,
                x,
                y,
                0x40,
                0xC0,
                0x40,
            );
        }
    }
    ACC_FRAME.store(true, Ordering::Release);
}

/// Size of the ACC text grid (rows x columns) below the header band.
fn acc_grid(console: &Console) -> (usize, usize) {
    let rows = console
        .height
        .saturating_sub(ACC_Y + 18)
        .saturating_div(ACC_LINE_H)
        .max(1);
    let cols = console
        .width
        .saturating_sub(ACC_X + 16)
        .saturating_div(ACC_CHAR_W)
        .max(1);
    (rows, cols)
}

fn acc_console() -> Option<&'static Console> {
    let ptr = unsafe { core::ptr::addr_of!(SYSCALL_CONSOLE).read_volatile() };
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { &*ptr })
    }
}

/// Erase one character cell (used by Backspace).
fn acc_clear_cell(console: &Console, col: usize, row: usize) {
    let x = ACC_X + col.saturating_mul(ACC_CHAR_W);
    let y = ACC_Y + row.saturating_mul(ACC_LINE_H);
    for dy in 0..ACC_LINE_H {
        for dx in 0..ACC_CHAR_W {
            write_pixel(
                console.address,
                console.width,
                console.height,
                console.pitch,
                console.pixel_format,
                x + dx,
                y + dy,
                ACC_BG.0,
                ACC_BG.1,
                ACC_BG.2,
            );
        }
    }
}

/// Scroll the ACC text area up one line and clear the bottom line. This keeps
/// history visible instead of wrapping back to row zero and overwriting it.
fn acc_scroll(console: &Console) {
    let (rows, _) = acc_grid(console);
    let top = ACC_Y;
    let bottom = ACC_Y + rows.saturating_mul(ACC_LINE_H);
    let shift = ACC_LINE_H;
    if bottom <= top + shift {
        return;
    }
    unsafe {
        for y in top..(bottom - shift) {
            let src = console.address.add((y + shift) * console.pitch);
            let dst = console.address.add(y * console.pitch);
            core::ptr::copy(src, dst, console.pitch);
        }
    }
    for y in (bottom - shift)..bottom {
        for x in 0..console.width {
            write_pixel(
                console.address,
                console.width,
                console.height,
                console.pitch,
                console.pixel_format,
                x,
                y,
                ACC_BG.0,
                ACC_BG.1,
                ACC_BG.2,
            );
        }
    }
}

// ---- scrollback history -------------------------------------------------
fn acc_hist_count() -> usize {
    ACC_HIST_COUNT.load(Ordering::Relaxed) as usize
}

fn acc_hist_push(line: &[u8]) {
    unsafe {
        let head = ACC_HIST_HEAD.load(Ordering::Relaxed) as usize;
        let n = line.len().min(ACC_LINE_CAP);
        ACC_HIST_LEN[head] = n;
        ACC_HISTORY[head][..n].copy_from_slice(&line[..n]);
        ACC_HIST_HEAD.store(((head + 1) % ACC_HIST_CAP) as u64, Ordering::Relaxed);
        let count = acc_hist_count();
        if count < ACC_HIST_CAP {
            ACC_HIST_COUNT.store((count + 1) as u64, Ordering::Relaxed);
        }
    }
}

/// `from_newest`: 0 = most recently committed line.
fn acc_hist_get(from_newest: usize) -> Option<(usize, [u8; ACC_LINE_CAP])> {
    let count = acc_hist_count();
    if from_newest >= count {
        return None;
    }
    let head = ACC_HIST_HEAD.load(Ordering::Relaxed) as usize;
    let index = (head + ACC_HIST_CAP - 1 - from_newest) % ACC_HIST_CAP;
    unsafe {
        let mut buf = [0u8; ACC_LINE_CAP];
        let len = ACC_HIST_LEN[index];
        buf[..len].copy_from_slice(&ACC_HISTORY[index][..len]);
        Some((len, buf))
    }
}

fn acc_curline_push(byte: u8) {
    unsafe {
        if ACC_CURLEN < ACC_LINE_CAP {
            ACC_CURLINE[ACC_CURLEN] = byte;
            ACC_CURLEN += 1;
        }
    }
}

fn acc_curline_commit() {
    unsafe {
        let len = ACC_CURLEN;
        acc_hist_push(&ACC_CURLINE[..len]);
        ACC_CURLEN = 0;
    }
}

fn acc_clear_row(console: &Console, row: usize) {
    let y0 = ACC_Y + row.saturating_mul(ACC_LINE_H);
    for y in y0..(y0 + ACC_LINE_H) {
        for x in 0..console.width {
            write_pixel(
                console.address,
                console.width,
                console.height,
                console.pitch,
                console.pixel_format,
                x,
                y,
                ACC_BG.0,
                ACC_BG.1,
                ACC_BG.2,
            );
        }
    }
}

fn acc_draw_hist_line(console: &Console, row: usize, from_newest: usize) {
    acc_clear_row(console, row);
    if let Some((len, buf)) = acc_hist_get(from_newest) {
        if len > 0 {
            let text = core::str::from_utf8(&buf[..len]).unwrap_or("");
            acc_text_2x(
                console.address,
                console.width,
                console.height,
                console.pitch,
                console.pixel_format,
                ACC_X,
                ACC_Y + row.saturating_mul(ACC_LINE_H),
                text,
                0x60,
                0xFF,
                0x60,
            );
        }
    }
}

fn acc_shift_down(console: &Console) {
    let (rows, _) = acc_grid(console);
    let top = ACC_Y;
    let bottom = ACC_Y + rows.saturating_mul(ACC_LINE_H);
    if bottom <= top + ACC_LINE_H {
        return;
    }
    unsafe {
        for y in (top..(bottom - ACC_LINE_H)).rev() {
            let src = console.address.add(y * console.pitch);
            let dst = console.address.add((y + ACC_LINE_H) * console.pitch);
            core::ptr::copy(src, dst, console.pitch);
        }
    }
}

fn acc_redraw_all(console: &Console) {
    let (rows, _) = acc_grid(console);
    let count = acc_hist_count();
    for row in 0..rows {
        acc_draw_hist_line(console, row, count.saturating_sub(rows - row));
    }
}

/// Return to the live bottom of the scrollback when new output arrives.
fn acc_ensure_live(console: &Console) {
    if ACC_SCROLL.load(Ordering::Relaxed) != 0 {
        ACC_SCROLL.store(0, Ordering::Relaxed);
        acc_redraw_all(console);
    }
}

/// Up arrow: show older output, shifting the framebuffer down one line.
pub fn acc_scroll_up() {
    let Some(console) = acc_console() else {
        return;
    };
    let (rows, _) = acc_grid(console);
    let count = acc_hist_count();
    if rows == 0 || count == 0 {
        return;
    }
    let scroll = ACC_SCROLL.load(Ordering::Relaxed) as usize;
    let max = count.saturating_sub(1).min(rows.saturating_sub(1));
    if scroll >= max {
        return;
    }
    let new_scroll = scroll + 1;
    ACC_SCROLL.store(new_scroll as u64, Ordering::Relaxed);
    acc_shift_down(console);
    let top_from_newest = count.saturating_sub(rows + new_scroll);
    acc_draw_hist_line(console, 0, top_from_newest);
}

/// Down arrow: move toward the live bottom, shifting the framebuffer up.
pub fn acc_scroll_down() {
    let Some(console) = acc_console() else {
        return;
    };
    let scroll = ACC_SCROLL.load(Ordering::Relaxed) as usize;
    if scroll == 0 {
        return;
    }
    let new_scroll = scroll - 1;
    ACC_SCROLL.store(new_scroll as u64, Ordering::Relaxed);
    let (rows, _) = acc_grid(console);
    unsafe {
        let top = ACC_Y;
        let bottom = ACC_Y + rows.saturating_mul(ACC_LINE_H);
        for y in top..(bottom.saturating_sub(ACC_LINE_H)) {
            let src = console.address.add((y + ACC_LINE_H) * console.pitch);
            let dst = console.address.add(y * console.pitch);
            core::ptr::copy(src, dst, console.pitch);
        }
    }
    let count = acc_hist_count();
    let bottom_from_newest = count.saturating_sub(1 + new_scroll);
    acc_draw_hist_line(console, rows.saturating_sub(1), bottom_from_newest);
}

fn acc_newline(console: &Console) {
    acc_curline_commit();
    let (rows, _) = acc_grid(console);
    let mut row = (ACC_ROW.load(Ordering::Relaxed) as usize).saturating_add(1);
    if row >= rows {
        acc_scroll(console);
        row = rows - 1;
    }
    ACC_ROW.store(row as u64, Ordering::Relaxed);
    ACC_COL.store(0, Ordering::Relaxed);
}

/// Place one printable character at the cursor and advance it. Long lines wrap
/// to the next row; a full screen scrolls instead of overwriting the header.
fn acc_putc(console: &Console, byte: u8) {
    let (_, cols) = acc_grid(console);
    let mut row = ACC_ROW.load(Ordering::Relaxed) as usize;
    let mut col = ACC_COL.load(Ordering::Relaxed) as usize;
    if col >= cols {
        acc_newline(console);
        row = ACC_ROW.load(Ordering::Relaxed) as usize;
        col = ACC_COL.load(Ordering::Relaxed) as usize;
    }
    acc_curline_push(byte);
    let glyph = core::str::from_utf8(core::slice::from_ref(&byte)).unwrap_or("?");
    acc_text_2x(
        console.address,
        console.width,
        console.height,
        console.pitch,
        console.pixel_format,
        ACC_X + col.saturating_mul(ACC_CHAR_W),
        ACC_Y + row.saturating_mul(ACC_LINE_H),
        glyph,
        0x60,
        0xFF,
        0x60,
    );
    ACC_COL.store((col + 1) as u64, Ordering::Relaxed);
}

/// ACC output is drawn in the QEMU framebuffer (and mirrored on serial). This
/// is the only graphics the kernel exposes; kernel internals stay hidden and
/// access is gated by the ACC auth token.
fn acc_draw(text: &str) {
    serial::write(text);
    let Some(console) = acc_console() else {
        return;
    };
    acc_frame(console);
    acc_ensure_live(console);
    for byte in text.bytes() {
        match byte {
            b'\n' => acc_newline(console),
            b'\r' => ACC_COL.store(0, Ordering::Relaxed),
            32..=126 => acc_putc(console, byte),
            _ => {}
        }
    }
}

fn acc_prompt() {
    serial::write("ACC> ");
    let Some(console) = acc_console() else {
        return;
    };
    acc_frame(console);
    acc_ensure_live(console);
    let (_, cols) = acc_grid(console);
    if ACC_COL.load(Ordering::Relaxed) as usize + 5 > cols {
        acc_newline(console);
    }
    let row = ACC_ROW.load(Ordering::Relaxed) as usize;
    let col = ACC_COL.load(Ordering::Relaxed) as usize;
    acc_text_2x(
        console.address,
        console.width,
        console.height,
        console.pitch,
        console.pixel_format,
        ACC_X + col.saturating_mul(ACC_CHAR_W),
        ACC_Y + row.saturating_mul(ACC_LINE_H),
        "ACC> ",
        0xFF,
        0xFF,
        0x80,
    );
    ACC_COL.store((col + 5) as u64, Ordering::Relaxed);
}

fn acc_backspace() {
    let Some(console) = acc_console() else {
        return;
    };
    let (_, cols) = acc_grid(console);
    let mut row = ACC_ROW.load(Ordering::Relaxed) as usize;
    let mut col = ACC_COL.load(Ordering::Relaxed) as usize;
    if col == 0 {
        if row == 0 {
            return;
        }
        row -= 1;
        col = cols.saturating_sub(1);
        ACC_ROW.store(row as u64, Ordering::Relaxed);
    }
    col -= 1;
    ACC_COL.store(col as u64, Ordering::Relaxed);
    acc_clear_cell(console, col, row);
}

fn acc_feed(byte: u8, line: &mut alloc::string::String, authenticated: &mut bool) {
    match byte {
        8 | 127 => {
            if line.pop().is_some() {
                acc_backspace();
            }
        }
        10 | 13 => {
            if let Some(console) = acc_console() {
                acc_newline(console);
            }
            if !line.is_empty() {
                if !*authenticated {
                    if crate::alpha_cmd::acc_auth(line) {
                        *authenticated = true;
                        acc_draw("ACC authenticated\r\n");
                    } else {
                        acc_draw("ACC locked: authentication failed\r\n");
                    }
                    line.clear();
                    acc_prompt();
                    return;
                }
                if line.starts_with("pass ") {
                    acc_draw(if crate::alpha_cmd::acc_change(line) {
                        "password changed\r\n"
                    } else {
                        "password change failed: current password incorrect\r\n"
                    });
                    line.clear();
                    acc_prompt();
                    return;
                }
                match crate::alpha_cmd::dispatch(line) {
                    Ok(out) => {
                        if !out.is_empty() {
                            acc_draw(&out);
                            acc_draw("\r\n");
                        }
                    }
                    Err(e) => {
                        acc_draw("ERR: ");
                        acc_draw(e);
                        acc_draw("\r\n");
                    }
                }
                line.clear();
            }
            acc_prompt();
        }
        32..=126 => {
            line.push(byte as char);
            acc_draw(&alloc::string::String::from(byte as char));
        }
        _ => {}
    }
}

#[unsafe(no_mangle)]
extern "C" fn kmain() -> ! {
    if !BASE_REVISION.is_supported() {
        halt();
    }
    if !initialize_page_allocator() {
        halt();
    }
    if !initialize_kernel_heap() {
        halt();
    }
    if !initialize_fpu_support() {
        halt();
    }
    if let Some(response) = MP_REQUEST.get_response() {
        crate::smp::start(response);
    }
    crate::net::init();
    if cpu_supports_nx() {
        let efer = unsafe { read_msr(0xC000_0080) } | (1 << 11);
        unsafe {
            write_msr(0xC000_0080, efer);
        }
        NX_ENABLED.store(1, Ordering::Release);
    }
    if !memory_mapping_self_test() {
        halt();
    }
    if !address_space_isolation_self_test() {
        halt();
    }

    let Some(response) = FRAMEBUFFER_REQUEST.get_response() else {
        halt();
    };
    let Some(framebuffer) = response.framebuffers().next() else {
        halt();
    };

    let width = framebuffer.width() as usize;
    let height = framebuffer.height() as usize;
    let pitch = framebuffer.pitch() as usize;
    let pixel_format = PixelFormat {
        red_size: framebuffer.red_mask_size(),
        red_shift: framebuffer.red_mask_shift(),
        green_size: framebuffer.green_mask_size(),
        green_shift: framebuffer.green_mask_shift(),
        blue_size: framebuffer.blue_mask_size(),
        blue_shift: framebuffer.blue_mask_shift(),
    };
    let valid_framebuffer = framebuffer.bpp() == 32
        && framebuffer.memory_model() == MemoryModel::RGB
        && width > 0
        && height > 0
        && pitch >= width.saturating_mul(4)
        && pitch % 4 == 0
        && (framebuffer.addr() as usize) % core::mem::align_of::<u32>() == 0
        && valid_mask(pixel_format.red_size, pixel_format.red_shift)
        && valid_mask(pixel_format.green_size, pixel_format.green_shift)
        && valid_mask(pixel_format.blue_size, pixel_format.blue_shift);
    if !valid_framebuffer {
        halt();
    }

    let address = framebuffer.addr();

    clear_screen(address, width, height, pitch, pixel_format);
    if syscall::SYSCALLS.len() != syscall::SYSCALL_COUNT
        || syscall::dispatch(syscall::SyscallId::GetAbiVersion as u64, [0; 6]).value != 0x0001_0004
    {
        halt();
    }

    let mut console = Console::new(address, width, height, pitch, pixel_format);
    unsafe {
        core::ptr::addr_of_mut!(SYSCALL_CONSOLE).write_volatile(&mut console);
        let stack_top = core::ptr::addr_of_mut!(KERNEL_SYSCALL_STACK.0)
            .cast::<u8>()
            .add(16 * 1024) as u64;
        core::ptr::addr_of_mut!(SYSCALL_KERNEL_STACK_TOP).write_volatile(stack_top);
        let resume_top = core::ptr::addr_of_mut!(KERNEL_RESUME_STACK.0)
            .cast::<u8>()
            .add(16 * 1024) as u64;
        core::ptr::addr_of_mut!(KERNEL_RESUME_STACK_TOP).write_volatile(resume_top);
        BOOT_TSC = read_tsc();
        CWD_BUF[0] = b'/';
        CWD_LEN = 1;
        RNG_STATE ^= read_tsc();
    }

    interrupts::initialize(
        kernel_exception_report,
        kernel_user_exception_report,
        scheduler_timer_preempt,
    );
    if !ps2::initialize() {
        draw_text(
            address,
            width,
            height,
            pitch,
            pixel_format,
            24,
            160,
            "PS/2 keyboard initialization failed",
            0xFF,
            0x40,
            0x40,
        );
        halt();
    }
    input::set_foreground_target(Some(USER_INPUT_TARGET));
    interrupts::enable_interrupts();

    // ACC starts automatically at boot. The terminal is ready on COM1 and in
    // the QEMU framebuffer while the remaining self-tests finish, and it is
    // always auth-gated.
    serial::init();
    acc_draw("\r\n=== AlphaOS ACC Terminal ===\r\n");
    acc_draw("Loading ACC - starting services...\r\n");
    acc_draw("ACC locked: send 'auth <token>' to unlock.\r\n");
    let mut line = alloc::string::String::new();
    let mut acc_authenticated = false;

    // M10 self-test: mount NTFS, then exercise WAL-backed write/read/delete.
    match crate::ntfs::mount_read_write() {
        Ok(()) => {
            crate::ntfs::seed_msd_root();
            ntfs_write_self_test();
        }
        Err(_) => serial::write("M10 NTFS mount failed\r\n"),
    }

    serial::write(if crate::smp::self_test() {
        "M11 SMP: PASS\r\n"
    } else {
        "M11 SMP: FAIL\r\n"
    });
    m12_self_test();

    // ACC input loop (started above, runs invisibly as the kernel's console).
    acc_prompt();
    loop {
        if let Some(b) = serial::try_get_byte() {
            acc_feed(b, &mut line, &mut acc_authenticated);
        }
        if let Some(event) = input::dequeue_for(USER_INPUT_TARGET) {
            // Up/Down scroll through ACC output history.
            if event.event_type == syscall::INPUT_EVENT_KEY
                && (event.value == syscall::KEY_EVENT_PRESS
                    || event.value == syscall::KEY_EVENT_REPEAT)
            {
                match event.code as u32 {
                    c if c == syscall::KeyCode::Up as u32 => {
                        acc_scroll_up();
                        continue;
                    }
                    c if c == syscall::KeyCode::Down as u32 => {
                        acc_scroll_down();
                        continue;
                    }
                    _ => {}
                }
            }
            // Function keys are ACC shortcuts (F1 help, F2 dir, F3 clear,
            // F4 services, F5 process list, F6 network, F7 filesystem info,
            // F8 password help, F9 memory, F10 update, F11 aliases, F12 sysinfo).
            if event.event_type == syscall::INPUT_EVENT_KEY
                && event.value == syscall::KEY_EVENT_PRESS
            {
                let shortcut = match event.code as u32 {
                    c if c == syscall::KeyCode::F1 as u32 => Some("help"),
                    c if c == syscall::KeyCode::F2 as u32 => Some("dir"),
                    c if c == syscall::KeyCode::F3 as u32 => Some("wipe"),
                    c if c == syscall::KeyCode::F4 as u32 => Some("svc"),
                    c if c == syscall::KeyCode::F5 as u32 => Some("tasks"),
                    c if c == syscall::KeyCode::F6 as u32 => Some("probe"),
                    c if c == syscall::KeyCode::F7 as u32 => Some("freespace"),
                    c if c == syscall::KeyCode::F8 as u32 => Some("pass"),
                    c if c == syscall::KeyCode::F9 as u32 => Some("meminfo"),
                    c if c == syscall::KeyCode::F10 as u32 => Some("update"),
                    c if c == syscall::KeyCode::F11 as u32 => Some("aliases"),
                    c if c == syscall::KeyCode::F12 as u32 => Some("sysinfo"),
                    _ => None,
                };
                if let Some(command) = shortcut {
                    if acc_authenticated {
                        match crate::alpha_cmd::dispatch(command) {
                            Ok(out) => acc_draw(&out),
                            Err(e) => { acc_draw("ERR: "); acc_draw(e); }
                        }
                        acc_draw("\r\nACC> ");
                    }
                    continue;
                }
            }
            if let Some(ch) = keyboard::event_to_ascii(&event) {
                acc_feed(ch, &mut line, &mut acc_authenticated);
            }
        }
    }
}

fn device_list(entries: u64, capacity: u64) -> syscall::SyscallResult {
    let devices = [
        syscall::DeviceInfo {
            id: syscall::DEVICE_KEYBOARD,
            kind: syscall::DEVICE_KIND_INPUT,
            capabilities: syscall::DEVICE_ACCESS_READ,
            reserved: 0,
        },
        syscall::DeviceInfo {
            id: syscall::DEVICE_FRAMEBUFFER,
            kind: syscall::DEVICE_KIND_DISPLAY,
            capabilities: syscall::DEVICE_ACCESS_WRITE,
            reserved: 0,
        },
    ];
    let Ok(capacity) = usize::try_from(capacity) else {
        return syscall_error(syscall::EINVAL);
    };
    let count = capacity.min(devices.len());
    let Some(bytes) = count.checked_mul(core::mem::size_of::<syscall::DeviceInfo>()) else {
        return syscall_error(syscall::EFAULT);
    };
    if bytes != 0 && !valid_user_range_access(entries, bytes, true) {
        return syscall_error(syscall::EFAULT);
    }

    for (index, device) in devices.iter().take(count).enumerate() {
        unsafe {
            core::ptr::copy_nonoverlapping(
                core::ptr::addr_of!(*device).cast::<u8>(),
                (entries as *mut u8).add(index * core::mem::size_of::<syscall::DeviceInfo>()),
                core::mem::size_of::<syscall::DeviceInfo>(),
            );
        }
    }
    syscall::SyscallResult {
        value: count as u64,
        error: 0,
    }
}

#[unsafe(no_mangle)]
extern "C" fn kernel_run_loop() {
    let mut timer_status_drawn = false;
    let mut keyboard_status_drawn = false;
    loop {
        let timer_irqs = interrupts::timer_irq_count();
        if !timer_status_drawn && timer_irqs > 0 {
            draw_irq_status("PIT timer IRQ0: active", 40);
            timer_status_drawn = true;
        }
        let keyboard_irqs = interrupts::keyboard_irq_count();
        if !keyboard_status_drawn && keyboard_irqs > 0 {
            draw_irq_status("PS/2 keyboard IRQ1: active", 56);
            keyboard_status_drawn = true;
        }
        let mut found: Option<(usize, SpawnedProc)> = None;
        lock_kernel();
        unsafe {
            let cursor = core::ptr::addr_of!(SCHEDULER_CURSOR).read_volatile();
            for offset in 1..=MAX_SPAWNED {
                let i = (cursor + offset) % MAX_SPAWNED;
                let p = *core::ptr::addr_of!(SPAWNED[i]);
                if p.used && p.ready && !p.exited {
                    found = Some((i, p));
                    (*core::ptr::addr_of_mut!(SPAWNED[i])).ready = false;
                    core::ptr::addr_of_mut!(SCHEDULER_CURSOR).write_volatile(i);
                    break;
                }
            }
        }
        unlock_kernel();

        if let Some((slot, process)) = found {
            CURRENT_PID.store(process.pid, Ordering::Relaxed);
            EXITED.store(0, Ordering::Relaxed);
            EXIT_STATUS.store(0, Ordering::Relaxed);
            USER_HEAP_NEXT.store(process.heap_next, Ordering::Release);
            if !process.context_valid {
                reset_user_fpu_state(slot);
            }
            select_user_fpu_state(slot);
            configure_syscall_entry();
            unsafe {
                if process.context_valid {
                    resume_user_with_context(&process.context, process.address_space_root);
                } else {
                    run_user_with_resume(
                        process.entry,
                        USER_STACK_TOP,
                        process.address_space_root,
                    );
                }
                CURRENT_FPU_STATE_PTR = 0;
            }
            let exit_code = EXIT_STATUS.load(Ordering::Relaxed);
            lock_kernel();
            let mut still_ready = false;
            let mut root_to_free = 0;
            let mut self_test_finished = false;
            let mut preemption_test_finished = false;
            let mut fpu_test_finished = false;
            let mut user_fault_test_finished = false;
            let mut fault_survivor_test_finished = false;
            let mut init_process_finished = false;
            let mut ipc_test_finished = false;
            let mut memory_test_finished = false;
            let mut storage_test_finished = false;
            unsafe {
                let proc = &mut *core::ptr::addr_of_mut!(SPAWNED[slot]);
                if proc.used && proc.pid == process.pid {
                    if proc.ready {
                        still_ready = true;
                    } else if !proc.blocked && !proc.exited {
                        proc.exited = true;
                        proc.exit_code = exit_code;
                    }
                    if proc.address_space_root != process.address_space_root {
                        root_to_free = process.address_space_root;
                    } else if proc.exited {
                        root_to_free = proc.address_space_root;
                        proc.address_space_root = 0;
                    } else {
                        proc.heap_next = USER_HEAP_NEXT.load(Ordering::Acquire);
                    }
                    if proc.exited && proc.parent_pid != 0 {
                        for parent_index in 0..MAX_SPAWNED {
                            let parent =
                                &mut *core::ptr::addr_of_mut!(SPAWNED[parent_index]);
                            if !parent.used
                                || parent.pid != proc.parent_pid
                                || !parent.blocked
                                || (parent.wait_pid != 0 && parent.wait_pid != proc.pid)
                            {
                                continue;
                            }
                            let mut context = parent.context;
                            let status_written = parent.wait_status_ptr == 0
                                || write_user_u64_in_root(
                                    parent.address_space_root,
                                    parent.wait_status_ptr,
                                    proc.exit_code,
                                );
                            if status_written {
                                context.set_syscall_result(proc.pid, 0);
                            } else {
                                context.set_syscall_result(0, syscall::EFAULT);
                            }
                            parent.context = context;
                            parent.context_valid = true;
                            parent.blocked = false;
                            parent.ready = true;
                            parent.wait_pid = 0;
                            parent.wait_status_ptr = 0;
                            proc.waited = true;
                            break;
                        }
                    }
                    if proc.scheduler_test && proc.exited {
                        proc.scheduler_test = false;
                        self_test_finished = true;
                    }
                    if proc.preemption_test && proc.exited {
                        proc.preemption_test = false;
                        preemption_test_finished = true;
                    }
                    if proc.fpu_test && proc.exited {
                        proc.fpu_test = false;
                        fpu_test_finished = true;
                    }
                    if proc.user_fault_test && proc.exited {
                        proc.user_fault_test = false;
                        user_fault_test_finished = true;
                    }
                    if proc.fault_survivor_test && proc.exited {
                        proc.fault_survivor_test = false;
                        fault_survivor_test_finished = true;
                    }
                    if proc.init_process && proc.exited {
                        proc.init_process = false;
                        init_process_finished = true;
                    }
                    if proc.ipc_test_process && proc.exited {
                        proc.ipc_test_process = false;
                        ipc_test_finished = true;
                    }
                    if proc.memory_test_process && proc.exited {
                        proc.memory_test_process = false;
                        memory_test_finished = true;
                    }
                    if proc.storage_test_process && proc.exited {
                        proc.storage_test_process = false;
                        storage_test_finished = true;
                    }
                }
            }
            if !still_ready {
                CURRENT_PID.store(0, Ordering::Relaxed);
            }
            unlock_kernel();
            if root_to_free != 0 && !unsafe { free_user_address_space(root_to_free) } {
                halt();
            }
            if root_to_free != 0 {
                clear_heap_blocks_for_process(process.pid);
            }
            if !self_test_finished {
                lock_kernel();
                unsafe {
                    let proc = &mut *core::ptr::addr_of_mut!(SPAWNED[slot]);
                    if proc.used
                        && proc.pid == process.pid
                        && proc.exited
                        && proc.waited
                    {
                        *proc = SpawnedProc::empty();
                        PROC_NAMES[slot] = [0; MAX_PROC_NAME];
                        PROC_NAME_LENS[slot] = 0;
                    }
                }
                unlock_kernel();
            }
            if self_test_finished {
                if exit_code != 0 {
                    SCHEDULER_TEST_FAILURES.fetch_add(1, Ordering::Relaxed);
                }
                unsafe {
                    lock_kernel();
                    (*core::ptr::addr_of_mut!(SPAWNED[slot])) = SpawnedProc::empty();
                    unlock_kernel();
                }
                let completed = SCHEDULER_TEST_EXITS.fetch_add(1, Ordering::AcqRel) + 1;
                if completed == 2 {
                    let passed = SCHEDULER_TEST_FAILURES.load(Ordering::Acquire) == 0
                        && SCHEDULER_TEST_SWITCHES.load(Ordering::Acquire) >= 4;
                    draw_scheduler_test_status(passed);
                    if !queue_boot_self_test(BootSelfTest::TimerPreemption) {
                        draw_preemption_test_status(false);
                    }
                }
            }
            if preemption_test_finished {
                if exit_code != 0 {
                    PREEMPTION_TEST_FAILURES.fetch_add(1, Ordering::Relaxed);
                }
                lock_kernel();
                unsafe {
                    let proc = &mut *core::ptr::addr_of_mut!(SPAWNED[slot]);
                    if proc.used && proc.pid == process.pid {
                        *proc = SpawnedProc::empty();
                        PROC_NAMES[slot] = [0; MAX_PROC_NAME];
                        PROC_NAME_LENS[slot] = 0;
                    }
                }
                unlock_kernel();
                let completed = PREEMPTION_TEST_EXITS.fetch_add(1, Ordering::AcqRel) + 1;
                if completed == 2 {
                    let passed = PREEMPTION_TEST_FAILURES.load(Ordering::Acquire) == 0
                        && PREEMPTION_TEST_SWITCHES.load(Ordering::Acquire) >= 2;
                    draw_preemption_test_status(passed);
                    if !queue_boot_self_test(BootSelfTest::FpuState) {
                        draw_fpu_state_status(false);
                    }
                }
            }
            if fpu_test_finished {
                debug_write("M11 FPU/SIMD task exit code: ");
                debug_write_decimal(exit_code);
                debug_write("\n");
                if exit_code != 0 {
                    FPU_TEST_FAILURES.fetch_add(1, Ordering::Relaxed);
                }
                lock_kernel();
                unsafe {
                    let proc = &mut *core::ptr::addr_of_mut!(SPAWNED[slot]);
                    if proc.used && proc.pid == process.pid {
                        *proc = SpawnedProc::empty();
                        PROC_NAMES[slot] = [0; MAX_PROC_NAME];
                        PROC_NAME_LENS[slot] = 0;
                    }
                }
                unlock_kernel();
                let completed = FPU_TEST_EXITS.fetch_add(1, Ordering::AcqRel) + 1;
                if completed == 2 {
                    let passed = FPU_TEST_FAILURES.load(Ordering::Acquire) == 0
                        && FPU_TEST_SWITCHES.load(Ordering::Acquire) >= 2;
                    draw_fpu_state_status(passed);
                    if !queue_boot_self_test(BootSelfTest::UserFaultIsolation) {
                        draw_user_fault_test_status(false);
                    }
                }
            }
            if user_fault_test_finished || fault_survivor_test_finished {
                if (user_fault_test_finished
                    && exit_code != USER_FAULT_EXIT_STATUS_BASE + 14)
                    || (fault_survivor_test_finished && exit_code != 0)
                {
                    USER_FAULT_TEST_FAILURES.fetch_add(1, Ordering::Relaxed);
                }
                lock_kernel();
                unsafe {
                    let proc = &mut *core::ptr::addr_of_mut!(SPAWNED[slot]);
                    if proc.used && proc.pid == process.pid {
                        *proc = SpawnedProc::empty();
                        PROC_NAMES[slot] = [0; MAX_PROC_NAME];
                        PROC_NAME_LENS[slot] = 0;
                    }
                }
                unlock_kernel();
                let completed = USER_FAULT_TEST_EXITS.fetch_add(1, Ordering::AcqRel) + 1;
                if completed == 2 {
                    let passed = USER_FAULT_TEST_FAILURES.load(Ordering::Acquire) == 0
                        && USER_FAULT_TEST_HANDLED.load(Ordering::Acquire) == 1;
                    draw_user_fault_test_status(passed);
                    if !queue_init_process() {
                        if ntfs::is_mounted() {
                            debug_write("M10 NTFS root: /sbin/init not found\n");
                            debug_write("M7 lifecycle test skipped; no NTFS init to launch\n");
                            draw_kernel_thread_status(run_kernel_thread_self_test());
                            draw_kernel_thread_fpu_status(run_kernel_thread_fpu_self_test());
                            if !queue_ipc_self_test() {
                                draw_ipc_test_status(false);
                            }
                        } else {
                            draw_init_launcher_status(false);
                        }
                    }
                }
            }
            if init_process_finished {
                lock_kernel();
                unsafe {
                    let proc = &mut *core::ptr::addr_of_mut!(SPAWNED[slot]);
                    if proc.used && proc.pid == process.pid {
                        *proc = SpawnedProc::empty();
                        PROC_NAMES[slot] = [0; MAX_PROC_NAME];
                        PROC_NAME_LENS[slot] = 0;
                    }
                }
                unlock_kernel();
                draw_init_launcher_status(exit_code == 0);
                draw_process_lifecycle_status(exit_code == 0);
                draw_kernel_thread_status(run_kernel_thread_self_test());
                draw_kernel_thread_fpu_status(run_kernel_thread_fpu_self_test());
                if !queue_ipc_self_test() {
                    draw_ipc_test_status(false);
                }
            }
            if ipc_test_finished {
                lock_kernel();
                unsafe {
                    let proc = &mut *core::ptr::addr_of_mut!(SPAWNED[slot]);
                    if proc.used && proc.pid == process.pid {
                        *proc = SpawnedProc::empty();
                        PROC_NAMES[slot] = [0; MAX_PROC_NAME];
                        PROC_NAME_LENS[slot] = 0;
                    }
                }
                unlock_kernel();
                draw_ipc_test_status(exit_code == 0);
                MEMORY_TEST_RUNS.store(0, Ordering::Relaxed);
                MEMORY_TEST_FAILURES.store(0, Ordering::Relaxed);
                if !queue_memory_self_test() {
                    draw_memory_test_status(false);
                }
            }
            if memory_test_finished {
                lock_kernel();
                unsafe {
                    let proc = &mut *core::ptr::addr_of_mut!(SPAWNED[slot]);
                    if proc.used && proc.pid == process.pid {
                        *proc = SpawnedProc::empty();
                        PROC_NAMES[slot] = [0; MAX_PROC_NAME];
                        PROC_NAME_LENS[slot] = 0;
                    }
                }
                unlock_kernel();
                if exit_code != 0 {
                    MEMORY_TEST_FAILURES.fetch_add(1, Ordering::Relaxed);
                }
                let completed = MEMORY_TEST_RUNS.fetch_add(1, Ordering::AcqRel) + 1;
                if completed < MEMORY_TEST_RUN_COUNT {
                    if !queue_memory_self_test() {
                        MEMORY_TEST_FAILURES.fetch_add(1, Ordering::Relaxed);
                        draw_memory_test_status(false);
                    }
                } else {
                    draw_memory_test_status(MEMORY_TEST_FAILURES.load(Ordering::Acquire) == 0);
                    start_storage_self_test();
                }
            }
            if storage_test_finished {
                lock_kernel();
                unsafe {
                    let proc = &mut *core::ptr::addr_of_mut!(SPAWNED[slot]);
                    if proc.used && proc.pid == process.pid {
                        *proc = SpawnedProc::empty();
                        PROC_NAMES[slot] = [0; MAX_PROC_NAME];
                        PROC_NAME_LENS[slot] = 0;
                    }
                }
                unlock_kernel();
                draw_storage_test_status(exit_code);
            }
        } else {
            interrupts::wait_for_interrupt();
        }
    }
}

fn draw_irq_status(text: &str, y: usize) {
    return; // kernel graphics hidden; ACC owns the framebuffer
    let console = unsafe { core::ptr::addr_of!(SYSCALL_CONSOLE).read_volatile() };
    if console.is_null() {
        return;
    }
    let console = unsafe { &*console };
    draw_text(
        console.address,
        console.width,
        console.height,
        console.pitch,
        console.pixel_format,
        Console::LEFT,
        y,
        text,
        0x40,
        0xFF,
        0x80,
    );
}

fn draw_scheduler_test_status(passed: bool) {
    return; // kernel graphics hidden; ACC owns the framebuffer
    let console = unsafe { core::ptr::addr_of!(SYSCALL_CONSOLE).read_volatile() };
    if console.is_null() {
        return;
    }
    let console = unsafe { &*console };
    let (text, red, green) = if passed {
        ("M3 scheduler yield/restore: PASS", 0x40, 0xFF)
    } else {
        ("M3 scheduler yield/restore: FAIL", 0xFF, 0x40)
    };
    debug_write(text);
    debug_write("\n");
    draw_text(
        console.address,
        console.width,
        console.height,
        console.pitch,
        console.pixel_format,
        Console::LEFT,
        72,
        text,
        red,
        green,
        0x40,
    );
}

fn draw_preemption_test_status(passed: bool) {
    return; // kernel graphics hidden; ACC owns the framebuffer
    let console = unsafe { core::ptr::addr_of!(SYSCALL_CONSOLE).read_volatile() };
    if console.is_null() {
        return;
    }
    let console = unsafe { &*console };
    let (text, red, green) = if passed {
        ("M4 timer preemption: PASS", 0x40, 0xFF)
    } else {
        ("M4 timer preemption: FAIL", 0xFF, 0x40)
    };
    debug_write(text);
    debug_write("\n");
    draw_text(
        console.address,
        console.width,
        console.height,
        console.pitch,
        console.pixel_format,
        Console::LEFT,
        88,
        text,
        red,
        green,
        0x40,
    );
}

fn draw_fpu_state_status(passed: bool) {
    return; // kernel graphics hidden; ACC owns the framebuffer
    let console = unsafe { core::ptr::addr_of!(SYSCALL_CONSOLE).read_volatile() };
    if console.is_null() {
        return;
    }
    let console = unsafe { &*console };
    let (text, red, green) = if passed {
        ("M11 FPU/SIMD state: PASS", 0x40, 0xFF)
    } else {
        ("M11 FPU/SIMD state: FAIL", 0xFF, 0x40)
    };
    debug_write(text);
    debug_write("\n");
    debug_write("M11 FPU/SIMD timer switches: ");
    debug_write_decimal(FPU_TEST_SWITCHES.load(Ordering::Acquire));
    debug_write(", failed tasks: ");
    debug_write_decimal(FPU_TEST_FAILURES.load(Ordering::Acquire));
    debug_write("\n");
    draw_text(
        console.address,
        console.width,
        console.height,
        console.pitch,
        console.pixel_format,
        Console::LEFT,
        120,
        text,
        red,
        green,
        0x40,
    );
}

fn draw_user_fault_test_status(passed: bool) {
    return; // kernel graphics hidden; ACC owns the framebuffer
    let console = unsafe { core::ptr::addr_of!(SYSCALL_CONSOLE).read_volatile() };
    if console.is_null() {
        return;
    }
    let console = unsafe { &*console };
    let (text, red, green) = if passed {
        ("M5 user fault isolation: PASS", 0x40, 0xFF)
    } else {
        ("M5 user fault isolation: FAIL", 0xFF, 0x40)
    };
    debug_write(text);
    debug_write("\n");
    draw_text(
        console.address,
        console.width,
        console.height,
        console.pitch,
        console.pixel_format,
        Console::LEFT,
        104,
        text,
        red,
        green,
        0x40,
    );
}

fn draw_init_launcher_status(passed: bool) {
    return; // kernel graphics hidden; ACC owns the framebuffer
    let console = unsafe { core::ptr::addr_of!(SYSCALL_CONSOLE).read_volatile() };
    if console.is_null() {
        return;
    }
    let console = unsafe { &*console };
    let (text, red, green) = if passed {
        ("M6 init launcher: PASS", 0x40, 0xFF)
    } else {
        ("M6 init launcher: FAIL", 0xFF, 0x40)
    };
    debug_write(text);
    debug_write("\n");
    draw_text(
        console.address,
        console.width,
        console.height,
        console.pitch,
        console.pixel_format,
        Console::LEFT,
        120,
        text,
        red,
        green,
        0x40,
    );
}

fn draw_process_lifecycle_status(passed: bool) {
    return; // kernel graphics hidden; ACC owns the framebuffer
    let console = unsafe { core::ptr::addr_of!(SYSCALL_CONSOLE).read_volatile() };
    if console.is_null() {
        return;
    }
    let console = unsafe { &*console };
    let (text, red, green) = if passed {
        ("M7 process lifecycle: PASS", 0x40, 0xFF)
    } else {
        ("M7 process lifecycle: FAIL", 0xFF, 0x40)
    };
    debug_write(text);
    debug_write("\n");
    draw_text(
        console.address,
        console.width,
        console.height,
        console.pitch,
        console.pixel_format,
        Console::LEFT,
        136,
        text,
        red,
        green,
        0x40,
    );
}

fn draw_kernel_thread_status(passed: bool) {
    return; // kernel graphics hidden; ACC owns the framebuffer
    let console = unsafe { core::ptr::addr_of!(SYSCALL_CONSOLE).read_volatile() };
    if console.is_null() {
        return;
    }
    let console = unsafe { &*console };
    let (text, red, green) = if passed {
        ("M7 kernel threads: PASS", 0x40, 0xFF)
    } else {
        ("M7 kernel threads: FAIL", 0xFF, 0x40)
    };
    debug_write(text);
    debug_write("\n");
    draw_text(
        console.address,
        console.width,
        console.height,
        console.pitch,
        console.pixel_format,
        Console::LEFT,
        152,
        text,
        red,
        green,
        0x40,
    );
}

fn draw_kernel_thread_fpu_status(passed: bool) {
    return; // kernel graphics hidden; ACC owns the framebuffer
    let console = unsafe { core::ptr::addr_of!(SYSCALL_CONSOLE).read_volatile() };
    if console.is_null() {
        return;
    }
    let console = unsafe { &*console };
    let (text, red, green) = if passed {
        ("M11 kernel-thread FPU/SIMD: PASS", 0x40, 0xFF)
    } else {
        ("M11 kernel-thread FPU/SIMD: FAIL", 0xFF, 0x40)
    };
    debug_write(text);
    debug_write("\n");
    debug_write("M11 kernel-thread FPU task results: A=");
    debug_write_decimal(KERNEL_THREAD_FPU_TEST_A.load(Ordering::Acquire));
    debug_write(", B=");
    debug_write_decimal(KERNEL_THREAD_FPU_TEST_B.load(Ordering::Acquire));
    debug_write(", failures=");
    debug_write_decimal(KERNEL_THREAD_FPU_TEST_FAILURES.load(Ordering::Acquire));
    debug_write("\n");
    draw_text(
        console.address,
        console.width,
        console.height,
        console.pitch,
        console.pixel_format,
        Console::LEFT,
        168,
        text,
        red,
        green,
        0x40,
    );
}

fn draw_ipc_test_status(passed: bool) {
    return; // kernel graphics hidden; ACC owns the framebuffer
    let console = unsafe { core::ptr::addr_of!(SYSCALL_CONSOLE).read_volatile() };
    if console.is_null() {
        return;
    }
    let console = unsafe { &*console };
    let (text, red, green) = if passed {
        ("M8 IPC and sync: PASS", 0x40, 0xFF)
    } else {
        ("M8 IPC and sync: FAIL", 0xFF, 0x40)
    };
    debug_write(text);
    debug_write("\n");
    draw_text(
        console.address,
        console.width,
        console.height,
        console.pitch,
        console.pixel_format,
        Console::LEFT,
        168,
        text,
        red,
        green,
        0x40,
    );
}

fn draw_memory_test_status(passed: bool) {
    return; // kernel graphics hidden; ACC owns the framebuffer
    let console = unsafe { core::ptr::addr_of!(SYSCALL_CONSOLE).read_volatile() };
    if console.is_null() {
        return;
    }
    let console = unsafe { &*console };
    let (text, red, green) = if passed {
        ("M9 virtual memory: PASS", 0x40, 0xFF)
    } else {
        ("M9 virtual memory: FAIL", 0xFF, 0x40)
    };
    debug_write(text);
    debug_write("\n");
    draw_text(
        console.address,
        console.width,
        console.height,
        console.pitch,
        console.pixel_format,
        Console::LEFT,
        184,
        text,
        red,
        green,
        0x40,
    );
}

fn draw_storage_test_status(exit_code: u64) {
    return; // kernel graphics hidden; ACC owns the framebuffer
    let console = unsafe { core::ptr::addr_of!(SYSCALL_CONSOLE).read_volatile() };
    if console.is_null() {
        return;
    }
    let console = unsafe { &*console };
    let (text, red, green) = match exit_code {
        0 => ("M10 storage: PASS", 0x40, 0xFF),
        10 => ("M10 storage: SEEDED (reboot to verify)", 0xFF, 0xFF),
        20 => ("M10 storage: FLUSH FAIL", 0xFF, 0x40),
        21 => ("M10 storage: LOOKUP OPEN FAIL", 0xFF, 0x40),
        22 => ("M10 storage: WRITE-ONLY READ CHECK FAIL", 0xFF, 0x40),
        23 => ("M10 storage: READ FAIL", 0xFF, 0x40),
        24 => ("M10 storage: DATA MISMATCH", 0xFF, 0x40),
        25 => ("M10 storage: READ-ONLY WRITE CHECK FAIL", 0xFF, 0x40),
        26 | 30 => ("M10 storage: CLOSE FAIL", 0xFF, 0x40),
        29 => ("M10 storage: WRITE FAIL", 0xFF, 0x40),
        2 => ("M10 storage: NO ENTRY", 0xFF, 0x40),
        12 => ("M10 storage: OUT OF MEMORY", 0xFF, 0x40),
        14 => ("M10 storage: BAD USER PATH", 0xFF, 0x40),
        28 => ("M10 storage: NO SPACE", 0xFF, 0x40),
        40 => ("M10 storage: NTFS READ ONLY", 0xFF, 0xFF),
        41 => ("M10 storage: NOT AVAILABLE", 0xFF, 0x40),
        42 => ("M10 storage: VOLUME CORRUPT", 0xFF, 0x40),
        43 => ("M10 storage: DISK TOO SMALL", 0xFF, 0x40),
        44 => ("M10 NTFS root lookup: PASS", 0x40, 0xFF),
        45 => ("M10 NTFS root lookup: FAIL", 0xFF, 0x40),
        46 => ("M10 NTFS root lookup: TEST UNAVAILABLE", 0xFF, 0x40),
        _ => ("M10 storage: FAIL", 0xFF, 0x40),
    };
    debug_write(text);
    debug_write("\n");
    debug_write("M10 test exit code: ");
    debug_write_decimal(exit_code);
    debug_write("\n");
    draw_text(
        console.address,
        console.width,
        console.height,
        console.pitch,
        console.pixel_format,
        Console::LEFT,
        200,
        text,
        red,
        green,
        0x40,
    );
}

pub(crate) fn debug_write_decimal(mut value: u64) {
    let mut digits = [0u8; 20];
    let mut cursor = digits.len();
    loop {
        cursor -= 1;
        digits[cursor] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    if let Ok(text) = core::str::from_utf8(&digits[cursor..]) {
        debug_write(text);
    }
}

extern "C" fn kernel_user_exception_report(
    vector: u64,
    error: u64,
    rip: u64,
    cs: u64,
    _rflags: u64,
    cr2: u64,
) -> bool {
    if cs & 3 != 3 || matches!(vector, 2 | 8 | 18 | 255) {
        return false;
    }

    let pid = CURRENT_PID.load(Ordering::Acquire);
    if pid == 0 {
        return false;
    }

    let exit_status = USER_FAULT_EXIT_STATUS_BASE.saturating_add(vector);
    let mut process_found = false;
    lock_kernel();
    unsafe {
        for index in 0..MAX_SPAWNED {
            let process = &mut *core::ptr::addr_of_mut!(SPAWNED[index]);
            if process.used && process.pid == pid && !process.exited {
                process.exited = true;
                process.exit_code = exit_status;
                process.ready = false;
                process.blocked = false;
                if process.user_fault_test {
                    USER_FAULT_TEST_HANDLED.fetch_add(1, Ordering::Relaxed);
                }
                process_found = true;
                break;
            }
        }
    }
    unlock_kernel();
    if !process_found {
        return false;
    }

    EXIT_STATUS.store(exit_status, Ordering::Relaxed);
    EXITED.store(1, Ordering::Relaxed);
    CURRENT_PID.store(0, Ordering::Release);
    debug_write("ALPHAOS USER PROCESS FAULT pid=");
    debug_write_hex(pid);
    debug_write(" vector=");
    debug_write_hex(vector);
    debug_write(" error=");
    debug_write_hex(error);
    debug_write(" rip=");
    debug_write_hex(rip);
    debug_write(" cr2=");
    debug_write_hex(cr2);
    debug_write("\n");
    true
}

extern "C" fn kernel_exception_report(
    vector: u64,
    error: u64,
    rip: u64,
    cs: u64,
    rflags: u64,
    cr2: u64,
) -> ! {
    let console = unsafe { core::ptr::addr_of!(SYSCALL_CONSOLE).read_volatile() };
    if !console.is_null() {
        let console = unsafe { &*console };
        clear_screen(
            console.address,
            console.width,
            console.height,
            console.pitch,
            console.pixel_format,
        );
        draw_text(
            console.address,
            console.width,
            console.height,
            console.pitch,
            console.pixel_format,
            Console::LEFT,
            24,
            "FATAL CPU EXCEPTION - SYSTEM HALTED",
            0xFF,
            0x40,
            0x40,
        );
        draw_text(
            console.address,
            console.width,
            console.height,
            console.pitch,
            console.pixel_format,
            Console::LEFT,
            40,
            exception_name(vector),
            0xFF,
            0xA0,
            0x40,
        );
        draw_exception_value(console, "VECTOR", vector, 56);
        draw_exception_value(console, "ERROR", error, 72);
        draw_exception_value(console, "RIP", rip, 88);
        draw_exception_value(console, "CS", cs, 104);
        draw_exception_value(console, "RFLAGS", rflags, 120);
        draw_exception_value(console, "CR2", cr2, 136);
    }
    debug_exception_report(vector, error, rip, cr2);
    halt()
}

fn draw_exception_value(console: &Console, label: &str, value: u64, y: usize) {
    draw_text(
        console.address,
        console.width,
        console.height,
        console.pitch,
        console.pixel_format,
        Console::LEFT,
        y,
        label,
        0xFF,
        0xFF,
        0xFF,
    );
    let mut hex = [b'0'; 18];
    hex[1] = b'x';
    for (index, digit) in hex[2..].iter_mut().enumerate() {
        let shift = (15 - index) * 4;
        let nibble = ((value >> shift) & 0xF) as u8;
        *digit = if nibble < 10 {
            b'0' + nibble
        } else {
            b'A' + nibble - 10
        };
    }
    if let Ok(hex) = core::str::from_utf8(&hex) {
        draw_text(
            console.address,
            console.width,
            console.height,
            console.pitch,
            console.pixel_format,
            Console::LEFT + 10 * 8,
            y,
            hex,
            0xFF,
            0xFF,
            0xFF,
        );
    }
}

fn exception_name(vector: u64) -> &'static str {
    match vector {
        0 => "Divide error",
        1 => "Debug exception",
        2 => "Non-maskable interrupt",
        3 => "Breakpoint",
        4 => "Overflow",
        5 => "Bound range exceeded",
        6 => "Invalid opcode",
        7 => "Device not available",
        8 => "Double fault",
        10 => "Invalid TSS",
        11 => "Segment not present",
        12 => "Stack-segment fault",
        13 => "General protection fault",
        14 => "Page fault",
        16 => "x87 floating-point exception",
        17 => "Alignment check",
        18 => "Machine check",
        19 => "SIMD floating-point exception",
        20 => "Virtualization exception",
        21 => "Control-protection exception",
        29 => "VMM communication exception",
        30 => "Security exception",
        255 => "Unexpected interrupt",
        _ => "Reserved CPU exception",
    }
}

fn debug_exception_report(vector: u64, error: u64, rip: u64, cr2: u64) {
    debug_write("ALPHAOS FATAL EXCEPTION vector=");
    debug_write_hex(vector);
    debug_write(" error=");
    debug_write_hex(error);
    debug_write(" rip=");
    debug_write_hex(rip);
    debug_write(" cr2=");
    debug_write_hex(cr2);
    debug_write("\n");
}

pub(crate) fn debug_write(text: &str) {
    for byte in text.bytes() {
        unsafe {
            asm!(
                "out dx, al",
                in("dx") 0xE9u16,
                in("al") byte,
                options(nomem, nostack, preserves_flags)
            );
        }
    }
}

fn debug_write_hex(value: u64) {
    for shift in (0..16).rev() {
        let nibble = ((value >> (shift * 4)) & 0xF) as u8;
        let byte = if nibble < 10 {
            b'0' + nibble
        } else {
            b'A' + nibble - 10
        };
        unsafe {
            asm!(
                "out dx, al",
                in("dx") 0xE9u16,
                in("al") byte,
                options(nomem, nostack, preserves_flags)
            );
        }
    }
}

fn valid_mask(size: u8, shift: u8) -> bool {
    size > 0 && size <= 8 && shift < 32 && u16::from(size) + u16::from(shift) <= 32
}

fn clear_screen(
    address: *mut u8,
    width: usize,
    height: usize,
    pitch: usize,
    pixel_format: PixelFormat,
) {
    for y in 0..height {
        for x in 0..width {
            write_pixel(
                address,
                width,
                height,
                pitch,
                pixel_format,
                x,
                y,
                0x10,
                0x14,
                0x1C,
            );
        }
    }
}

fn draw_text(
    address: *mut u8,
    width: usize,
    height: usize,
    pitch: usize,
    pixel_format: PixelFormat,
    x: usize,
    y: usize,
    text: &str,
    red: u8,
    green: u8,
    blue: u8,
) {
    for (index, byte) in text.bytes().enumerate() {
        if !(32..=126).contains(&byte) {
            continue;
        }

        let glyph = &font::FONT8X8[((byte - 32) as usize) * 8..((byte - 32) as usize) * 8 + 8];
        let origin_x = x.saturating_add(index.saturating_mul(8));

        for (row, bits) in glyph.iter().enumerate() {
            for column in 0..8 {
                if bits & (0x80 >> column) != 0 {
                    write_pixel(
                        address,
                        width,
                        height,
                        pitch,
                        pixel_format,
                        origin_x + column,
                        y + row,
                        red,
                        green,
                        blue,
                    );
                }
            }
        }
    }
}

fn write_pixel(
    address: *mut u8,
    width: usize,
    height: usize,
    pitch: usize,
    pixel_format: PixelFormat,
    x: usize,
    y: usize,
    red: u8,
    green: u8,
    blue: u8,
) {
    if x >= width || y >= height {
        return;
    }

    let pixel = unsafe { address.add(y * pitch + x * 4).cast::<u32>() };
    let color = channel(red, pixel_format.red_size, pixel_format.red_shift)
        | channel(green, pixel_format.green_size, pixel_format.green_shift)
        | channel(blue, pixel_format.blue_size, pixel_format.blue_shift);
    unsafe {
        pixel.write_volatile(color);
    }
}

fn channel(value: u8, size: u8, shift: u8) -> u32 {
    let max = (1_u32 << size) - 1;
    ((u32::from(value) * max + 127) / 255) << shift
}

fn initialize_kernel_heap() -> bool {
    unsafe {
        let phys = KERNEL_HEAP_PHYS;
        if phys != 0 {
            if let Some(virt) = phys_to_virt(phys) {
                KERNEL_ALLOCATOR
                    .lock()
                    .init(virt as *mut u8, KERNEL_HEAP_DYNAMIC_SIZE as usize);
                return true;
            }
        }
        let heap_start = core::ptr::addr_of_mut!(KERNEL_HEAP.0).cast::<u8>();
        KERNEL_ALLOCATOR
            .lock()
            .init(heap_start, KERNEL_HEAP_SIZE);
        true
    }
}

fn initialize_page_allocator() -> bool {
    let Some(hhdm) = HHDM_REQUEST.get_response() else {
        return false;
    };
    let Some(memory_map) = MEMORY_MAP_REQUEST.get_response() else {
        return false;
    };

    let hhdm_offset = hhdm.offset();
    let mut free_head = 0;
    let mut page_count = 0u64;
    let mut reserved_heap = 0u64;

    for region in memory_map.entries() {
        if region.entry_type != EntryType::USABLE {
            continue;
        }
        let Some(region_start) = region.base.checked_add(PAGE_SIZE - 1) else {
            return false;
        };
        let Some(region_end) = region.base.checked_add(region.length) else {
            return false;
        };
        let mut physical = (region_start & !(PAGE_SIZE - 1)).max(0x10_0000);
        let region_end = region_end & !(PAGE_SIZE - 1);
        // Reserve 64 MiB from the top of the first usable region large enough,
        // as a contiguous heap. Those pages are not offered to the page allocator.
        if reserved_heap == 0 && region_end.saturating_sub(physical) >= KERNEL_HEAP_DYNAMIC_SIZE {
            reserved_heap = (region_end - KERNEL_HEAP_DYNAMIC_SIZE) & !(PAGE_SIZE - 1);
        }
        while physical < region_end {
            if reserved_heap != 0
                && physical >= reserved_heap
                && physical < reserved_heap + KERNEL_HEAP_DYNAMIC_SIZE
            {
                physical = match physical.checked_add(PAGE_SIZE) {
                    Some(next) => next,
                    None => return false,
                };
                continue;
            }
            let Some(virtual_address) = physical.checked_add(hhdm_offset) else {
                return false;
            };
            unsafe {
                (virtual_address as *mut u64).write_volatile(free_head);
            }
            free_head = physical;
            page_count = match page_count.checked_add(1) {
                Some(count) => count,
                None => return false,
            };
            let Some(next) = physical.checked_add(PAGE_SIZE) else {
                return false;
            };
            physical = next;
        }
    }

    if page_count < 2048 {
        return false;
    }

    unsafe {
        core::ptr::addr_of_mut!(HHDM_OFFSET).write_volatile(hhdm_offset);
        core::ptr::addr_of_mut!(KERNEL_HEAP_PHYS).write_volatile(reserved_heap);
    }
    PAGE_FREE_HEAD.store(free_head, Ordering::Relaxed);
    PAGE_TOTAL_COUNT.store(page_count, Ordering::Relaxed);
    PAGE_FREE_COUNT.store(page_count, Ordering::Release);
    true
}

pub(crate) unsafe fn allocate_page() -> Option<(u64, *mut u8)> {
    while PAGE_ALLOCATOR_LOCK
        .compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        unsafe {
            asm!("pause", options(nomem, nostack, preserves_flags));
        }
    }
    let physical = PAGE_FREE_HEAD.load(Ordering::Relaxed);
    let free_count = PAGE_FREE_COUNT.load(Ordering::Relaxed);
    if physical == 0 || free_count == 0 || free_count > PAGE_TOTAL_COUNT.load(Ordering::Relaxed) {
        PAGE_ALLOCATOR_LOCK.store(0, Ordering::Release);
        return None;
    }
    let hhdm_offset = unsafe { core::ptr::addr_of!(HHDM_OFFSET).read_volatile() };
    let Some(virtual_address) = physical.checked_add(hhdm_offset) else {
        PAGE_ALLOCATOR_LOCK.store(0, Ordering::Release);
        return None;
    };
    let page = virtual_address as *mut u8;
    let next = unsafe { page.cast::<u64>().read_volatile() };
    PAGE_FREE_HEAD.store(next, Ordering::Relaxed);
    PAGE_FREE_COUNT.fetch_sub(1, Ordering::Relaxed);
    PAGE_ALLOCATOR_LOCK.store(0, Ordering::Release);

    unsafe {
        core::ptr::write_bytes(page, 0, PAGE_SIZE as usize);
    }
    Some((physical, page))
}

unsafe fn free_page(physical: u64) -> bool {
    if physical < 0x10_0000 || physical & (PAGE_SIZE - 1) != 0 {
        return false;
    }
    let total = PAGE_TOTAL_COUNT.load(Ordering::Acquire);
    while PAGE_ALLOCATOR_LOCK
        .compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        unsafe {
            asm!("pause", options(nomem, nostack, preserves_flags));
        }
    }
    let free_count = PAGE_FREE_COUNT.load(Ordering::Relaxed);
    if free_count >= total {
        PAGE_ALLOCATOR_LOCK.store(0, Ordering::Release);
        return false;
    }
    let hhdm_offset = unsafe { core::ptr::addr_of!(HHDM_OFFSET).read_volatile() };
    let Some(virtual_address) = physical.checked_add(hhdm_offset) else {
        PAGE_ALLOCATOR_LOCK.store(0, Ordering::Release);
        return false;
    };
    let page = virtual_address as *mut u64;
    unsafe {
        page.write_volatile(PAGE_FREE_HEAD.load(Ordering::Relaxed));
    }
    PAGE_FREE_HEAD.store(physical, Ordering::Relaxed);
    PAGE_FREE_COUNT.store(free_count + 1, Ordering::Relaxed);
    PAGE_ALLOCATOR_LOCK.store(0, Ordering::Release);
    true
}

fn page_allocator_stats() -> (u64, u64, u64) {
    while PAGE_ALLOCATOR_LOCK
        .compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        unsafe {
            asm!("pause", options(nomem, nostack, preserves_flags));
        }
    }
    let total = PAGE_TOTAL_COUNT.load(Ordering::Relaxed);
    let available = PAGE_FREE_COUNT.load(Ordering::Relaxed).min(total);
    let used = total.saturating_sub(available);
    PAGE_ALLOCATOR_LOCK.store(0, Ordering::Release);
    (
        total.saturating_mul(PAGE_SIZE),
        used.saturating_mul(PAGE_SIZE),
        available.saturating_mul(PAGE_SIZE),
    )
}

fn map_user_test_program() -> bool {
    let Some(hhdm) = HHDM_REQUEST
        .get_response()
        .map(|response| response.offset())
    else {
        return false;
    };
    let root_physical = unsafe {
        let value: u64;
        asm!("mov {}, cr3", out(reg) value, options(nomem, nostack, preserves_flags));
        value & 0x000F_FFFF_FFFF_F000
    };
    let Some(root_virtual) = root_physical.checked_add(hhdm) else {
        return false;
    };
    let pml4 = root_virtual as *mut u64;
    let pml4_index = ((USER_CODE_BASE >> 39) & 0x1FF) as usize;
    if unsafe { pml4.add(pml4_index).read_volatile() } & 1 != 0 {
        return false;
    }

    let Some((pdpt_physical, pdpt)) = (unsafe { allocate_page() }) else {
        return false;
    };
    let Some((pd_physical, pd)) = (unsafe { allocate_page() }) else {
        return false;
    };
    let Some((pt_physical, pt)) = (unsafe { allocate_page() }) else {
        return false;
    };
    let Some((code_physical, code)) = (unsafe { allocate_page() }) else {
        return false;
    };
    let Some((data_physical, _data)) = (unsafe { allocate_page() }) else {
        return false;
    };
    let Some((stack_physical, _stack)) = (unsafe { allocate_page() }) else {
        return false;
    };

    let code_length =
        core::ptr::addr_of!(user_test_end) as usize - core::ptr::addr_of!(user_test_start) as usize;
    if code_length == 0 || code_length > PAGE_SIZE as usize {
        return false;
    }

    unsafe {
        core::ptr::copy_nonoverlapping(core::ptr::addr_of!(user_test_start), code, code_length);
        pml4.add(pml4_index).write_volatile(pdpt_physical | 0x7);
        (pdpt as *mut u64).write_volatile(pd_physical | 0x7);
        (pd as *mut u64).write_volatile(pt_physical | 0x7);
        let page_table = pt as *mut u64;
        page_table
            .add(((USER_CODE_BASE >> 12) & 0x1FF) as usize)
            .write_volatile(code_physical | 0x7);
        page_table
            .add(((USER_DATA_BASE >> 12) & 0x1FF) as usize)
            .write_volatile(data_physical | 0x7);
        page_table
            .add(((USER_STACK_BASE >> 12) & 0x1FF) as usize)
            .write_volatile(stack_physical | 0x7);
        asm!("mov cr3, {}", in(reg) root_physical, options(nostack, preserves_flags));
    }

    configure_syscall_entry();
    true
}

fn configure_syscall_entry() {
    unsafe {
        let mut efer = read_msr(0xC000_0080) | 1;
        if NX_ENABLED.load(Ordering::Acquire) != 0 {
            efer |= 1 << 11;
        }
        write_msr(0xC000_0080, efer);
        write_msr(0xC000_0081, (0x10_u64 << 48) | (0x08_u64 << 32));
        write_msr(0xC000_0082, syscall_entry as *const () as usize as u64);
        write_msr(0xC000_0084, 0x700);
    }
}

fn initialize_fpu_support() -> bool {
    let features = core::arch::x86_64::__cpuid(1).edx;
    let required = (1 << 24) | (1 << 25);
    if features & required != required {
        return false;
    }

    unsafe {
        let mut cr0: u64;
        asm!("mov {}, cr0", out(reg) cr0, options(nomem, nostack, preserves_flags));
        cr0 = (cr0 | (1 << 1) | (1 << 5)) & !((1 << 2) | (1 << 3));
        asm!("mov cr0, {}", in(reg) cr0, options(nostack, preserves_flags));

        let mut cr4: u64;
        asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags));
        cr4 |= (1 << 9) | (1 << 10);
        asm!("mov cr4, {}", in(reg) cr4, options(nostack, preserves_flags));

        let default_mxcsr = 0x1F80_u32;
        asm!(
            "fninit",
            "ldmxcsr [{mxcsr}]",
            "fxsave64 [{state}]",
            mxcsr = in(reg) &default_mxcsr,
            state = in(reg) core::ptr::addr_of_mut!(DEFAULT_FPU_STATE),
            options(nostack, preserves_flags)
        );
    }
    true
}

fn reset_user_fpu_state(slot: usize) {
    if slot >= MAX_SPAWNED {
        halt();
    }
    unsafe {
        core::ptr::copy_nonoverlapping(
            core::ptr::addr_of!(DEFAULT_FPU_STATE),
            core::ptr::addr_of_mut!(USER_FPU_STATES[slot]),
            1,
        );
    }
}

fn select_user_fpu_state(slot: usize) {
    if slot >= MAX_SPAWNED {
        halt();
    }
    unsafe {
        CURRENT_FPU_STATE_PTR =
            core::ptr::addr_of_mut!(USER_FPU_STATES[slot]) as *mut FpuState as u64;
    }
}

fn cpu_supports_nx() -> bool {
    unsafe {
        let max_leaf = core::arch::x86_64::__cpuid(0x8000_0000).eax;
        max_leaf >= 0x8000_0001 && core::arch::x86_64::__cpuid(0x8000_0001).edx & (1 << 20) != 0
    }
}

unsafe fn read_msr(register: u32) -> u64 {
    let low: u32;
    let high: u32;
    unsafe {
        asm!(
            "rdmsr",
            in("ecx") register,
            out("eax") low,
            out("edx") high,
            options(nomem, nostack, preserves_flags)
        );
    }
    (u64::from(high) << 32) | u64::from(low)
}

unsafe fn write_msr(register: u32, value: u64) {
    unsafe {
        asm!(
            "wrmsr",
            in("ecx") register,
            in("eax") value as u32,
            in("edx") (value >> 32) as u32,
            options(nomem, nostack, preserves_flags)
        );
    }
}

fn page_table_root() -> u64 {
    unsafe {
        let value: u64;
        asm!("mov {}, cr3", out(reg) value, options(nomem, nostack, preserves_flags));
        value & 0x000F_FFFF_FFFF_F000
    }
}

fn create_user_address_space() -> Result<u64, u64> {
    let source_root = page_table_root();
    let hhdm = unsafe { core::ptr::addr_of!(HHDM_OFFSET).read_volatile() };
    let Some(source_virtual) = source_root.checked_add(hhdm) else {
        return Err(syscall::ENOMEM);
    };
    let Some((root, root_virtual)) = (unsafe { allocate_page() }) else {
        return Err(syscall::ENOMEM);
    };
    unsafe {
        core::ptr::copy_nonoverlapping(
            source_virtual as *const u64,
            root_virtual.cast::<u64>(),
            512,
        );
    }

    let user_pml4_index = ((USER_CODE_BASE >> 39) & 0x1FF) as usize;
    unsafe {
        root_virtual
            .cast::<u64>()
            .add(user_pml4_index)
            .write_volatile(0);
    }
    Ok(root)
}

unsafe fn map_user_page_in_root(
    root: u64,
    va: u64,
    phys: u64,
    segment_flags: u32,
) -> bool {
    let hhdm = unsafe { core::ptr::addr_of!(HHDM_OFFSET).read_volatile() };
    let Some(root_va) = root.checked_add(hhdm) else {
        return false;
    };
    let pml4 = root_va as *mut u64;
    let idx4 = ((va >> 39) & 0x1FF) as usize;
    let idx3 = ((va >> 30) & 0x1FF) as usize;
    let idx2 = ((va >> 21) & 0x1FF) as usize;
    let idx1 = ((va >> 12) & 0x1FF) as usize;

    unsafe fn ensure_table(entry_ptr: *mut u64, hhdm: u64) -> Option<*mut u64> {
        let entry = unsafe { entry_ptr.read_volatile() };
        if entry & 1 != 0 {
            if entry & (1 << 7) != 0 {
                return None;
            }
            unsafe {
                entry_ptr.write_volatile(entry | 0x7);
            }
            let phys = entry & 0x000F_FFFF_FFFF_F000;
            return Some(phys.checked_add(hhdm)? as *mut u64);
        }
        let (phys, virt) = unsafe { allocate_page()? };
        unsafe { entry_ptr.write_volatile(phys | 0x7 | PAGE_ENTRY_OWNED); }
        Some(virt as *mut u64)
    }

    let Some(pdpt) = (unsafe { ensure_table(pml4.add(idx4), hhdm) }) else { return false; };
    let Some(pd) = (unsafe { ensure_table(pdpt.add(idx3), hhdm) }) else { return false; };
    let Some(pt) = (unsafe { ensure_table(pd.add(idx2), hhdm) }) else { return false; };
    if unsafe { pt.add(idx1).read_volatile() } & 1 != 0 {
        return false;
    }
    let page_flags = elf::user_page_flags(
        segment_flags,
        NX_ENABLED.load(Ordering::Acquire) != 0,
    );
    unsafe {
        pt.add(idx1)
            .write_volatile((phys & 0x000F_FFFF_FFFF_F000) | page_flags | PAGE_ENTRY_OWNED);
    }
    true
}

unsafe fn free_user_page_table_tree(table_phys: u64, level: usize, hhdm: u64) -> bool {
    let Some(table_virtual) = table_phys.checked_add(hhdm) else {
        return false;
    };
    let table = table_virtual as *mut u64;
    for index in 0..512 {
        let entry_ptr = unsafe { table.add(index) };
        let entry = unsafe { entry_ptr.read_volatile() };
        if entry & 1 == 0 {
            continue;
        }
        let child_phys = entry & 0x000F_FFFF_FFFF_F000;
        if level == 1 {
            if entry & PAGE_ENTRY_OWNED == 0 {
                return false;
            }
            unsafe { entry_ptr.write_volatile(0) };
            if !unsafe { free_page(child_phys) } {
                return false;
            }
        } else {
            if entry & (1 << 7) != 0 || entry & PAGE_ENTRY_OWNED == 0 {
                return false;
            }
            if !unsafe { free_user_page_table_tree(child_phys, level - 1, hhdm) } {
                return false;
            }
            unsafe { entry_ptr.write_volatile(0) };
            if !unsafe { free_page(child_phys) } {
                return false;
            }
        }
    }
    true
}

unsafe fn free_user_address_space(root: u64) -> bool {
    let hhdm = unsafe { core::ptr::addr_of!(HHDM_OFFSET).read_volatile() };
    let Some(root_virtual) = root.checked_add(hhdm) else {
        return false;
    };
    let root_table = root_virtual as *mut u64;
    let user_pml4_index = ((USER_CODE_BASE >> 39) & 0x1FF) as usize;
    let user_entry = unsafe { root_table.add(user_pml4_index).read_volatile() };
    if user_entry & 1 != 0 {
        if user_entry & PAGE_ENTRY_OWNED == 0
            || user_entry & (1 << 7) != 0
            || !unsafe {
                free_user_page_table_tree(
                    user_entry & 0x000F_FFFF_FFFF_F000,
                    3,
                    hhdm,
                )
            }
        {
            return false;
        }
        unsafe {
            root_table.add(user_pml4_index).write_volatile(0);
        }
        if !unsafe { free_page(user_entry & 0x000F_FFFF_FFFF_F000) } {
            return false;
        }
    }
    unsafe { free_page(root) }
}

fn translate_user_address_in_root(root: u64, address: u64, write: bool) -> Option<u64> {
    if root == 0 || address >= 0x0000_8000_0000_0000 {
        return None;
    }
    let hhdm = unsafe { core::ptr::addr_of!(HHDM_OFFSET).read_volatile() };
    let root_virtual = root.checked_add(hhdm)?;
    let indexes = [
        ((address >> 39) & 0x1FF) as usize,
        ((address >> 30) & 0x1FF) as usize,
        ((address >> 21) & 0x1FF) as usize,
        ((address >> 12) & 0x1FF) as usize,
    ];
    let mut table = root_virtual as *const u64;
    for (level, index) in indexes.into_iter().enumerate() {
        let entry = unsafe { table.add(index).read_volatile() };
        if entry & 0x5 != 0x5 || (write && entry & 0x2 == 0) {
            return None;
        }
        if level == indexes.len() - 1 {
            return (entry & 0x000F_FFFF_FFFF_F000)
                .checked_add(address & (PAGE_SIZE - 1));
        }
        if entry & (1 << 7) != 0 {
            return None;
        }
        let table_physical = entry & 0x000F_FFFF_FFFF_F000;
        table = table_physical.checked_add(hhdm)? as *const u64;
    }
    None
}

fn write_user_u64_in_root(root: u64, address: u64, value: u64) -> bool {
    let hhdm = unsafe { core::ptr::addr_of!(HHDM_OFFSET).read_volatile() };
    for (offset, byte) in value.to_le_bytes().iter().enumerate() {
        let Some(physical) =
            translate_user_address_in_root(root, address.saturating_add(offset as u64), true)
        else {
            return false;
        };
        let Some(virtual_address) = physical.checked_add(hhdm) else {
            return false;
        };
        unsafe {
            (virtual_address as *mut u8).write_volatile(*byte);
        }
    }
    true
}

fn address_space_isolation_self_test() -> bool {
    let before = page_allocator_stats();
    let Ok(root_a) = create_user_address_space() else {
        return false;
    };
    let Ok(root_b) = create_user_address_space() else {
        let freed = unsafe { free_user_address_space(root_a) };
        return freed && page_allocator_stats() == before;
    };
    let Some((frame_a, _)) = (unsafe { allocate_page() }) else {
        let freed_a = unsafe { free_user_address_space(root_a) };
        let freed_b = unsafe { free_user_address_space(root_b) };
        let freed = freed_a && freed_b;
        return freed && page_allocator_stats() == before;
    };
    let Some((frame_b, _)) = (unsafe { allocate_page() }) else {
        let frame_freed = unsafe { free_page(frame_a) };
        let freed_a = unsafe { free_user_address_space(root_a) };
        let freed_b = unsafe { free_user_address_space(root_b) };
        let freed = frame_freed && freed_a && freed_b;
        return freed && page_allocator_stats() == before;
    };

    let mapped_a = unsafe { map_user_page_in_root(root_a, USER_DATA_BASE, frame_a, 2) };
    let mapped_b = mapped_a
        && unsafe { map_user_page_in_root(root_b, USER_DATA_BASE, frame_b, 2) };
    if !mapped_a || !mapped_b {
        if !mapped_a {
            let _ = unsafe { free_page(frame_a) };
        }
        let _ = unsafe { free_page(frame_b) };
        let freed_a = unsafe { free_user_address_space(root_a) };
        let freed_b = unsafe { free_user_address_space(root_b) };
        return freed_a && freed_b && page_allocator_stats() == before;
    }

    let kernel_root = page_table_root();
    let isolated = unsafe {
        asm!("mov cr3, {}", in(reg) root_a, options(nostack, preserves_flags));
        (USER_DATA_BASE as *mut u64).write_volatile(0xA110_CAFE_0000_0001);
        asm!("mov cr3, {}", in(reg) root_b, options(nostack, preserves_flags));
        (USER_DATA_BASE as *mut u64).write_volatile(0xA110_CAFE_0000_0002);
        asm!("mov cr3, {}", in(reg) root_a, options(nostack, preserves_flags));
        let value_a = (USER_DATA_BASE as *const u64).read_volatile();
        asm!("mov cr3, {}", in(reg) root_b, options(nostack, preserves_flags));
        let value_b = (USER_DATA_BASE as *const u64).read_volatile();
        asm!("mov cr3, {}", in(reg) kernel_root, options(nostack, preserves_flags));
        value_a == 0xA110_CAFE_0000_0001 && value_b == 0xA110_CAFE_0000_0002
    };
    let freed_a = unsafe { free_user_address_space(root_a) };
    let freed_b = unsafe { free_user_address_space(root_b) };
    let freed = freed_a && freed_b;
    isolated && freed && page_allocator_stats() == before
}

fn load_user_elf(path: &[u8]) -> Result<(u64, u64), u64> {
    init_fs();
    if ntfs::is_mounted() {
        let path_text = core::str::from_utf8(path).map_err(|_| syscall::EINVAL)?;
        match ntfs::metadata(path_text) {
            Ok((size, is_dir)) => {
                if is_dir {
                    return Err(syscall::EISDIR);
                }
                let image = read_ntfs_file(path_text, size)?;
                return load_user_elf_image(&image);
            }
            Err(viva_uefi_ntfs::NtfsError::NotFound) => return Err(syscall::ENOENT),
            Err(error) => return Err(ntfs_errno(error)),
        }
    }
    let Some(idx) = fs_find(path) else { return Err(syscall::ENOENT); };
    let (size, data_ptr) = unsafe { (FS_FILES[idx].size, FS_FILES[idx].data.as_ptr()) };
    let image = unsafe { core::slice::from_raw_parts(data_ptr, size) };
    load_user_elf_image(image)
}

fn load_embedded_test_elf(path: &[u8]) -> Result<(u64, u64), u64> {
    init_fs();
    let Some(idx) = fs_find(path) else {
        return Err(syscall::ENOENT);
    };
    let (size, data_ptr) = unsafe { (FS_FILES[idx].size, FS_FILES[idx].data.as_ptr()) };
    let image = unsafe { core::slice::from_raw_parts(data_ptr, size) };
    load_user_elf_image(image)
}

fn load_user_elf_image(image: &[u8]) -> Result<(u64, u64), u64> {
    let plan = elf::validate_image(image, USER_CODE_BASE, USER_REGION_END).map_err(|error| {
        match error {
            elf::ValidationError::InvalidImage => syscall::ENOEXEC,
            elf::ValidationError::OutOfRange => syscall::EFAULT,
        }
    })?;

    let root = create_user_address_space()?;
    match load_user_elf_into(root, image, plan) {
        Ok(entry) => Ok((entry, root)),
        Err(error) => {
            if !unsafe { free_user_address_space(root) } {
                Err(syscall::EIO)
            } else {
                Err(error)
            }
        }
    }
}

fn load_user_elf_into(root: u64, image: &[u8], plan: elf::LoadPlan) -> Result<u64, u64> {
    for index in 0..plan.program_header_count {
        let segment = elf::program_header(image, plan, index).map_err(|_| syscall::ENOEXEC)?;
        if segment.kind != 1 || segment.memory_size == 0 {
            continue;
        }

        let memory_end = segment
            .virtual_address
            .checked_add(segment.memory_size)
            .ok_or(syscall::ENOEXEC)?;
        let page_start = segment.virtual_address & !(PAGE_SIZE - 1);
        let page_end = memory_end
            .checked_add(PAGE_SIZE - 1)
            .ok_or(syscall::ENOEXEC)?
            & !(PAGE_SIZE - 1);
        let mut page_address = page_start;

        while page_address < page_end {
            let Some((physical, _)) = (unsafe { allocate_page() }) else {
                return Err(syscall::ENOMEM);
            };
            if !unsafe { map_user_page_in_root(root, page_address, physical, segment.flags) } {
                let _ = unsafe { free_page(physical) };
                return Err(syscall::ENOMEM);
            }

            let hhdm = unsafe { core::ptr::addr_of!(HHDM_OFFSET).read_volatile() };
            let destination = (physical + hhdm) as *mut u8;
            let copy_start = page_address.max(segment.virtual_address);
            let copy_end = (page_address + PAGE_SIZE).min(
                segment
                    .virtual_address
                    .checked_add(segment.file_size)
                    .ok_or(syscall::ENOEXEC)?,
            );
            if copy_start < copy_end {
                let source_offset = segment
                    .offset
                    .checked_add(copy_start - segment.virtual_address)
                    .and_then(|offset| usize::try_from(offset).ok())
                    .ok_or(syscall::ENOEXEC)?;
                let destination_offset = usize::try_from(copy_start - page_address)
                    .map_err(|_| syscall::ENOEXEC)?;
                let copy_length = usize::try_from(copy_end - copy_start)
                    .map_err(|_| syscall::ENOEXEC)?;
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        image.as_ptr().add(source_offset),
                        destination.add(destination_offset),
                        copy_length,
                    );
                }
            }
            page_address += PAGE_SIZE;
        }
    }

    let mut stack_address = USER_STACK_BASE;
    while stack_address < USER_STACK_TOP {
        let Some((physical, _)) = (unsafe { allocate_page() }) else {
            return Err(syscall::ENOMEM);
        };
        if !unsafe { map_user_page_in_root(root, stack_address, physical, 2) } {
            let _ = unsafe { free_page(physical) };
            return Err(syscall::ENOMEM);
        }
        stack_address += PAGE_SIZE;
    }

    Ok(plan.entry)
}

fn create_test_address_space(
    code_start: *const u8,
    code_end: *const u8,
) -> Result<u64, u64> {
    let code_length = code_end as usize - code_start as usize;
    if code_length == 0 || code_length > PAGE_SIZE as usize {
        return Err(syscall::ENOEXEC);
    }

    let root = create_user_address_space()?;
    let result = (|| -> Result<(), u64> {
        let Some((code_physical, code_page)) = (unsafe { allocate_page() }) else {
            return Err(syscall::ENOMEM);
        };
        if !unsafe { map_user_page_in_root(root, USER_CODE_BASE, code_physical, 5) } {
            let _ = unsafe { free_page(code_physical) };
            return Err(syscall::ENOMEM);
        }
        unsafe {
            core::ptr::copy_nonoverlapping(code_start, code_page, code_length);
        }

        for address in core::iter::once(USER_DATA_BASE)
            .chain((USER_STACK_BASE..USER_STACK_TOP).step_by(PAGE_SIZE as usize))
        {
            let Some((physical, _)) = (unsafe { allocate_page() }) else {
                return Err(syscall::ENOMEM);
            };
            if !unsafe { map_user_page_in_root(root, address, physical, 2) } {
                let _ = unsafe { free_page(physical) };
                return Err(syscall::ENOMEM);
            }
        }
        Ok(())
    })();

    match result {
        Ok(()) => Ok(root),
        Err(error) => {
            if !unsafe { free_user_address_space(root) } {
                Err(syscall::EIO)
            } else {
                Err(error)
            }
        }
    }
}

fn queue_boot_self_test(kind: BootSelfTest) -> bool {
    let code_ranges = match kind {
        BootSelfTest::CooperativeScheduler => {
            let range = (
                core::ptr::addr_of!(scheduler_test_start),
                core::ptr::addr_of!(scheduler_test_end),
            );
            [range, range]
        }
        BootSelfTest::TimerPreemption => {
            let range = (
                core::ptr::addr_of!(preemption_test_start),
                core::ptr::addr_of!(preemption_test_end),
            );
            [range, range]
        }
        BootSelfTest::FpuState => [
            (
                core::ptr::addr_of!(fpu_test_a_start),
                core::ptr::addr_of!(fpu_test_a_end),
            ),
            (
                core::ptr::addr_of!(fpu_test_b_start),
                core::ptr::addr_of!(fpu_test_b_end),
            ),
        ],
        BootSelfTest::UserFaultIsolation => [
            (
                core::ptr::addr_of!(user_fault_test_start),
                core::ptr::addr_of!(user_fault_test_end),
            ),
            (
                core::ptr::addr_of!(fault_survivor_test_start),
                core::ptr::addr_of!(fault_survivor_test_end),
            ),
        ],
    };
    let root_a = match create_test_address_space(code_ranges[0].0, code_ranges[0].1) {
        Ok(root) => root,
        Err(_) => return false,
    };
    let root_b = match create_test_address_space(code_ranges[1].0, code_ranges[1].1) {
        Ok(root) => root,
        Err(_) => {
            return unsafe { free_user_address_space(root_a) };
        }
    };

    lock_kernel();
    let mut free_slots = [usize::MAX; 2];
    let mut found = 0;
    unsafe {
        for index in 0..MAX_SPAWNED {
            if !SPAWNED[index].used {
                free_slots[found] = index;
                found += 1;
                if found == free_slots.len() {
                    break;
                }
            }
        }
    }
    if found != free_slots.len() {
        unlock_kernel();
        let freed_a = unsafe { free_user_address_space(root_a) };
        let freed_b = unsafe { free_user_address_space(root_b) };
        return freed_a && freed_b;
    }

    let roots = [root_a, root_b];
    let names: [&[u8]; 2] = match kind {
        BootSelfTest::CooperativeScheduler => [b"m3-yield-a", b"m3-yield-b"],
        BootSelfTest::TimerPreemption => [b"m4-preempt-a", b"m4-preempt-b"],
        BootSelfTest::FpuState => [b"m11-fpu-a", b"m11-fpu-b"],
        BootSelfTest::UserFaultIsolation => [b"m5-fault", b"m5-survivor"],
    };
    unsafe {
        for index in 0..free_slots.len() {
            let slot = free_slots[index];
            let pid = NEXT_SPAWN_PID.fetch_add(1, Ordering::Relaxed);
            SPAWNED[slot] = SpawnedProc {
                used: true,
                pid,
                parent_pid: 0,
                exited: false,
                exit_code: 0,
                ready: true,
                blocked: false,
                entry: USER_CODE_BASE,
                address_space_root: roots[index],
                heap_next: USER_STACK_TOP,
                context: UserContext::empty(),
                context_valid: false,
                scheduler_test: matches!(kind, BootSelfTest::CooperativeScheduler),
                preemption_test: matches!(kind, BootSelfTest::TimerPreemption),
                fpu_test: matches!(kind, BootSelfTest::FpuState),
                user_fault_test: matches!(kind, BootSelfTest::UserFaultIsolation)
                    && index == 0,
                fault_survivor_test: matches!(kind, BootSelfTest::UserFaultIsolation)
                    && index == 1,
                init_process: false,
                ipc_test_process: false,
                memory_test_process: false,
                storage_test_process: false,
                wait_pid: 0,
                wait_status_ptr: 0,
                waited: false,
            };
            PROC_NAMES[slot] = [0; MAX_PROC_NAME];
            PROC_NAMES[slot][..names[index].len()].copy_from_slice(names[index]);
            PROC_NAME_LENS[slot] = names[index].len();
        }
        core::ptr::addr_of_mut!(SCHEDULER_CURSOR).write_volatile(
            (free_slots[0] + MAX_SPAWNED - 1) % MAX_SPAWNED,
        );
    }
    match kind {
        BootSelfTest::CooperativeScheduler => {
            SCHEDULER_TEST_SWITCHES.store(0, Ordering::Relaxed);
            SCHEDULER_TEST_EXITS.store(0, Ordering::Relaxed);
            SCHEDULER_TEST_FAILURES.store(0, Ordering::Relaxed);
        }
        BootSelfTest::TimerPreemption => {
            PREEMPTION_TEST_SWITCHES.store(0, Ordering::Relaxed);
            PREEMPTION_TEST_EXITS.store(0, Ordering::Relaxed);
            PREEMPTION_TEST_FAILURES.store(0, Ordering::Relaxed);
        }
        BootSelfTest::FpuState => {
            FPU_TEST_SWITCHES.store(0, Ordering::Relaxed);
            FPU_TEST_EXITS.store(0, Ordering::Relaxed);
            FPU_TEST_FAILURES.store(0, Ordering::Relaxed);
        }
        BootSelfTest::UserFaultIsolation => {
            USER_FAULT_TEST_HANDLED.store(0, Ordering::Relaxed);
            USER_FAULT_TEST_EXITS.store(0, Ordering::Relaxed);
            USER_FAULT_TEST_FAILURES.store(0, Ordering::Relaxed);
        }
    }
    unlock_kernel();
    true
}

fn queue_init_process() -> bool {
    let (entry, address_space_root) = match load_user_elf(b"/sbin/init") {
        Ok(program) => program,
        Err(_) => return false,
    };

    lock_kernel();
    let slot = (0..MAX_SPAWNED).find(|&index| unsafe { !SPAWNED[index].used });
    let Some(slot) = slot else {
        unlock_kernel();
        if !unsafe { free_user_address_space(address_space_root) } {
            halt();
        }
        return false;
    };

    let pid = NEXT_SPAWN_PID.fetch_add(1, Ordering::Relaxed);
    unsafe {
        SPAWNED[slot] = SpawnedProc {
            used: true,
            pid,
            parent_pid: 0,
            exited: false,
            exit_code: 0,
            ready: true,
            blocked: false,
            entry,
            address_space_root,
            heap_next: USER_STACK_TOP,
            context: UserContext::empty(),
            context_valid: false,
            scheduler_test: false,
            preemption_test: false,
            fpu_test: false,
            user_fault_test: false,
            fault_survivor_test: false,
            init_process: true,
            ipc_test_process: false,
            memory_test_process: false,
            storage_test_process: false,
            wait_pid: 0,
            wait_status_ptr: 0,
            waited: false,
        };
        let name = b"/sbin/init";
        PROC_NAMES[slot][..name.len()].copy_from_slice(name);
        PROC_NAME_LENS[slot] = name.len();
        core::ptr::addr_of_mut!(SCHEDULER_CURSOR)
            .write_volatile((slot + MAX_SPAWNED - 1) % MAX_SPAWNED);
    }
    unlock_kernel();
    true
}

fn queue_ipc_self_test() -> bool {
    let (entry, address_space_root) = match load_embedded_test_elf(b"/bin/ipc-test") {
        Ok(program) => program,
        Err(_) => return false,
    };

    lock_kernel();
    let slot = (0..MAX_SPAWNED).find(|&index| unsafe { !SPAWNED[index].used });
    let Some(slot) = slot else {
        unlock_kernel();
        if !unsafe { free_user_address_space(address_space_root) } {
            halt();
        }
        return false;
    };

    let pid = NEXT_SPAWN_PID.fetch_add(1, Ordering::Relaxed);
    unsafe {
        SPAWNED[slot] = SpawnedProc {
            used: true,
            pid,
            parent_pid: 0,
            exited: false,
            exit_code: 0,
            ready: true,
            blocked: false,
            entry,
            address_space_root,
            heap_next: USER_STACK_TOP,
            context: UserContext::empty(),
            context_valid: false,
            scheduler_test: false,
            preemption_test: false,
            fpu_test: false,
            user_fault_test: false,
            fault_survivor_test: false,
            init_process: false,
            ipc_test_process: true,
            memory_test_process: false,
            storage_test_process: false,
            wait_pid: 0,
            wait_status_ptr: 0,
            waited: false,
        };
        let name = b"m8-ipc-test";
        PROC_NAMES[slot][..name.len()].copy_from_slice(name);
        PROC_NAME_LENS[slot] = name.len();
        core::ptr::addr_of_mut!(SCHEDULER_CURSOR)
            .write_volatile((slot + MAX_SPAWNED - 1) % MAX_SPAWNED);
    }
    unlock_kernel();
    true
}

fn queue_memory_self_test() -> bool {
    let (entry, address_space_root) = match load_embedded_test_elf(b"/bin/memory-test") {
        Ok(program) => program,
        Err(_) => return false,
    };

    lock_kernel();
    let slot = (0..MAX_SPAWNED).find(|&index| unsafe { !SPAWNED[index].used });
    let Some(slot) = slot else {
        unlock_kernel();
        if !unsafe { free_user_address_space(address_space_root) } {
            halt();
        }
        return false;
    };

    let pid = NEXT_SPAWN_PID.fetch_add(1, Ordering::Relaxed);
    unsafe {
        SPAWNED[slot] = SpawnedProc {
            used: true,
            pid,
            parent_pid: 0,
            exited: false,
            exit_code: 0,
            ready: true,
            blocked: false,
            entry,
            address_space_root,
            heap_next: USER_STACK_TOP,
            context: UserContext::empty(),
            context_valid: false,
            scheduler_test: false,
            preemption_test: false,
            fpu_test: false,
            user_fault_test: false,
            fault_survivor_test: false,
            init_process: false,
            ipc_test_process: false,
            memory_test_process: true,
            storage_test_process: false,
            wait_pid: 0,
            wait_status_ptr: 0,
            waited: false,
        };
        let name = b"m9-memory-test";
        PROC_NAMES[slot][..name.len()].copy_from_slice(name);
        PROC_NAME_LENS[slot] = name.len();
        core::ptr::addr_of_mut!(SCHEDULER_CURSOR)
            .write_volatile((slot + MAX_SPAWNED - 1) % MAX_SPAWNED);
    }
    unlock_kernel();
    true
}

fn queue_storage_self_test() -> bool {
    let test_path: &[u8] = if ntfs::is_mounted() {
        b"/bin/ntfs-root-test"
    } else {
        b"/bin/storage-test"
    };
    let (entry, address_space_root) = match load_embedded_test_elf(test_path) {
        Ok(program) => program,
        Err(_) => return false,
    };

    lock_kernel();
    let slot = (0..MAX_SPAWNED).find(|&index| unsafe { !SPAWNED[index].used });
    let Some(slot) = slot else {
        unlock_kernel();
        if !unsafe { free_user_address_space(address_space_root) } {
            halt();
        }
        return false;
    };

    let pid = NEXT_SPAWN_PID.fetch_add(1, Ordering::Relaxed);
    unsafe {
        SPAWNED[slot] = SpawnedProc {
            used: true,
            pid,
            parent_pid: 0,
            exited: false,
            exit_code: 0,
            ready: true,
            blocked: false,
            entry,
            address_space_root,
            heap_next: USER_STACK_TOP,
            context: UserContext::empty(),
            context_valid: false,
            scheduler_test: false,
            preemption_test: false,
            fpu_test: false,
            user_fault_test: false,
            fault_survivor_test: false,
            init_process: false,
            ipc_test_process: false,
            memory_test_process: false,
            storage_test_process: true,
            wait_pid: 0,
            wait_status_ptr: 0,
            waited: false,
        };
        let name = b"m10-storage-test";
        PROC_NAMES[slot][..name.len()].copy_from_slice(name);
        PROC_NAME_LENS[slot] = name.len();
        core::ptr::addr_of_mut!(SCHEDULER_CURSOR)
            .write_volatile((slot + MAX_SPAWNED - 1) % MAX_SPAWNED);
    }
    unlock_kernel();
    true
}

fn start_storage_self_test() {
    if ntfs::is_mounted() {
        draw_storage_test_status(40);
        if !queue_storage_self_test() {
            draw_storage_test_status(46);
        }
        return;
    }

    match STORAGE_VOLUME_STATE.load(Ordering::Acquire) {
        STORAGE_VOLUME_FRESH | STORAGE_VOLUME_MOUNTED => {
            if !queue_storage_self_test() {
                draw_storage_test_status(1);
            }
        }
        STORAGE_VOLUME_TOO_SMALL => draw_storage_test_status(43),
        STORAGE_VOLUME_CORRUPT => draw_storage_test_status(42),
        _ => draw_storage_test_status(41),
    }
}

fn reset_kernel_thread_state() {
    unsafe {
        KERNEL_THREADS = [KernelThread::empty(); MAX_KERNEL_THREADS];
        KERNEL_THREAD_CURRENT = usize::MAX;
        KERNEL_THREAD_SCHEDULER_RSP = 0;
        CURRENT_FPU_STATE_PTR = 0;
    }
}

fn schedule_kernel_threads() -> bool {
    let mut cursor = MAX_KERNEL_THREADS - 1;
    let mut switches = 0;
    while switches < 32 {
        let mut finished = true;
        let mut next = None;
        unsafe {
            for index in 0..MAX_KERNEL_THREADS {
                if KERNEL_THREADS[index].used && !KERNEL_THREADS[index].exited {
                    finished = false;
                }
            }
            for offset in 1..=MAX_KERNEL_THREADS {
                let index = (cursor + offset) % MAX_KERNEL_THREADS;
                if KERNEL_THREADS[index].used && KERNEL_THREADS[index].ready {
                    next = Some(index);
                    break;
                }
            }
        }
        if finished {
            break;
        }
        let Some(index) = next else {
            break;
        };

        cursor = index;
        unsafe {
            KERNEL_THREAD_CURRENT = index;
            KERNEL_THREADS[index].ready = false;
            CURRENT_FPU_STATE_PTR =
                core::ptr::addr_of_mut!(KERNEL_THREADS[index].fpu_state) as *mut FpuState as u64;
            kernel_thread_context_switch(
                KERNEL_THREADS[index].saved_rsp,
                core::ptr::addr_of_mut!(KERNEL_THREAD_SCHEDULER_RSP),
                core::ptr::addr_of_mut!(KERNEL_THREAD_SCHEDULER_FPU),
                core::ptr::addr_of!(KERNEL_THREADS[index].fpu_state),
            );
        }
        switches += 1;
    }

    let mut finished = true;
    unsafe {
        for index in 0..MAX_KERNEL_THREADS {
            if KERNEL_THREADS[index].used && !KERNEL_THREADS[index].exited {
                finished = false;
            }
        }
    }
    finished && switches >= 6
}

fn run_kernel_thread_self_test() -> bool {
    KERNEL_THREAD_TEST_A.store(0, Ordering::Relaxed);
    KERNEL_THREAD_TEST_B.store(0, Ordering::Relaxed);
    reset_kernel_thread_state();

    if !create_kernel_thread(kernel_thread_test_a) || !create_kernel_thread(kernel_thread_test_b) {
        reset_kernel_thread_state();
        return false;
    }

    let switched = schedule_kernel_threads();
    let passed = switched
        && KERNEL_THREAD_TEST_A.load(Ordering::Acquire) == 3
        && KERNEL_THREAD_TEST_B.load(Ordering::Acquire) == 3;
    reset_kernel_thread_state();
    passed
}

fn run_kernel_thread_fpu_self_test() -> bool {
    KERNEL_THREAD_FPU_TEST_A.store(0, Ordering::Relaxed);
    KERNEL_THREAD_FPU_TEST_B.store(0, Ordering::Relaxed);
    KERNEL_THREAD_FPU_TEST_FAILURES.store(0, Ordering::Relaxed);
    reset_kernel_thread_state();

    if !create_kernel_thread(kernel_thread_fpu_test_a)
        || !create_kernel_thread(kernel_thread_fpu_test_b)
    {
        reset_kernel_thread_state();
        return false;
    }

    let switched = schedule_kernel_threads();
    let passed = switched
        && KERNEL_THREAD_FPU_TEST_A.load(Ordering::Acquire) == 1
        && KERNEL_THREAD_FPU_TEST_B.load(Ordering::Acquire) == 1
        && KERNEL_THREAD_FPU_TEST_FAILURES.load(Ordering::Acquire) == 0;
    reset_kernel_thread_state();
    passed
}

fn create_kernel_thread(entry: extern "C" fn()) -> bool {
    unsafe {
        let Some(index) = (0..MAX_KERNEL_THREADS).find(|&index| !KERNEL_THREADS[index].used)
        else {
            return false;
        };
        let stack_start = core::ptr::addr_of_mut!(KERNEL_THREAD_STACKS[index].0).cast::<u8>();
        let stack_top = stack_start.add(KERNEL_THREAD_STACK_SIZE) as usize;
        let initial_rsp = (stack_top - 64) as *mut u64;
        for register in 0..6 {
            initial_rsp.add(register).write(0);
        }
        initial_rsp.add(6).write(kernel_thread_bootstrap as usize as u64);
        let fpu_state = core::ptr::addr_of!(DEFAULT_FPU_STATE).read();
        KERNEL_THREADS[index] = KernelThread {
            used: true,
            ready: true,
            exited: false,
            saved_rsp: initial_rsp as u64,
            entry: Some(entry),
            fpu_state,
        };
    }
    true
}

extern "C" fn kernel_thread_bootstrap() -> ! {
    let index = unsafe { KERNEL_THREAD_CURRENT };
    if index >= MAX_KERNEL_THREADS {
        halt();
    }
    let entry = unsafe { KERNEL_THREADS[index].entry };
    let Some(entry) = entry else {
        halt();
    };
    entry();
    unsafe {
        KERNEL_THREADS[index].ready = false;
        KERNEL_THREADS[index].exited = true;
    }
    kernel_thread_yield();
    halt()
}

#[unsafe(no_mangle)]
extern "C" fn kernel_thread_yield() {
    let index = unsafe { KERNEL_THREAD_CURRENT };
    if index >= MAX_KERNEL_THREADS {
        halt();
    }
    let (scheduler_rsp, saved_rsp) = unsafe {
        let thread = core::ptr::addr_of_mut!(KERNEL_THREADS[index]);
        if !(*thread).exited {
            (*thread).ready = true;
        }
        (
            KERNEL_THREAD_SCHEDULER_RSP,
            core::ptr::addr_of_mut!((*thread).saved_rsp),
        )
    };
    if scheduler_rsp == 0 {
        halt();
    }
    unsafe {
        CURRENT_FPU_STATE_PTR =
            core::ptr::addr_of_mut!(KERNEL_THREAD_SCHEDULER_FPU) as *mut FpuState as u64;
        kernel_thread_context_switch(
            scheduler_rsp,
            saved_rsp,
            core::ptr::addr_of_mut!(KERNEL_THREADS[index].fpu_state),
            core::ptr::addr_of!(KERNEL_THREAD_SCHEDULER_FPU),
        );
    }
}

extern "C" fn kernel_thread_test_a() {
    for _ in 0..3 {
        KERNEL_THREAD_TEST_A.fetch_add(1, Ordering::Relaxed);
        kernel_thread_yield();
    }
}

extern "C" fn kernel_thread_test_b() {
    for _ in 0..3 {
        KERNEL_THREAD_TEST_B.fetch_add(1, Ordering::Relaxed);
        kernel_thread_yield();
    }
}

fn try_exec_user_program(path: &[u8]) -> Result<(u64, u64), u64> {
    let program = load_user_elf(path)?;
    configure_syscall_entry();
    Ok(program)
}

type SyscallResult = syscall::SyscallResult;


fn syscall_errno(e: u64) -> u64 { e }

fn validate_user_buffer(ptr: u64, len: u64, write: bool) -> Result<(), u64> {
    let Ok(l) = usize::try_from(len) else { return Err(syscall::EINVAL); };
    if l == 0 { return Ok(()); }
    if !valid_user_range_access(ptr, l, write) { return Err(syscall::EFAULT); }
    Ok(())
}

fn user_write_buf(ptr: u64, len: u64, src: &[u8]) -> Result<u64, u64> {
    if len == 0 { return Ok(0); }
    let n = core::cmp::min(len as usize, src.len());
    validate_user_buffer(ptr, n as u64, true).map_err(syscall_errno)?;
    unsafe { core::ptr::copy_nonoverlapping(src.as_ptr(), ptr as *mut u8, n); }
    Ok(n as u64)
}

fn user_read_bytes(ptr: u64, len: u64) -> Result<&'static [u8], u64> {
    if len == 0 { return Ok(&[]); }
    validate_user_buffer(ptr, len, false).map_err(syscall_errno)?;
    Ok(unsafe { core::slice::from_raw_parts(ptr as *const u8, len as usize) })
}

fn user_read_path(ptr: u64, len: u64) -> Result<&'static str, u64> {
    let bytes = user_read_bytes(ptr, len)?;
    core::str::from_utf8(bytes).map_err(|_| syscall_errno(syscall::EINVAL))
}

fn resolve_path(path: &str) -> [u8; 128] {
    let cwd = unsafe { &CWD_BUF[..CWD_LEN] };
    match security::normalize_path(path.as_bytes(), cwd) {
        Some((out, _)) => out,
        None => {
            let mut root = [0u8; 128];
            root[0] = b'/';
            root
        }
    }
}

fn resolved_len(p: &[u8;128]) -> usize { let mut n=0; while n<128 && p[n]!=0 { n+=1; } if n==0 {1} else {n} }

fn with_fs<R>(f: impl FnOnce(&mut [FsFile; MAX_FS_FILES]) -> R) -> R { unsafe { init_fs(); f(&mut *core::ptr::addr_of_mut!(FS_FILES)) } }

fn find_fs(path: &[u8;128], plen: usize) -> Option<usize> {
    with_fs(|fs| { for i in 0..MAX_FS_FILES { if fs[i].used && fs[i].name_len == plen && fs[i].name[..plen] == path[..plen] { return Some(i); } } None })
}

fn syscall_getcwd(buf: u64, len: u64) -> SyscallResult {
    if len == 0 { return syscall_error(syscall::EINVAL); }
    let (ptr, n) = unsafe { (core::ptr::addr_of!(CWD_BUF).cast::<u8>(), CWD_LEN) };
    let copy_n = core::cmp::min(n, (len as usize).saturating_sub(1));
    if let Err(e) = validate_user_buffer(buf, len, true) { return syscall_error(e); }
    unsafe { core::ptr::copy_nonoverlapping(ptr, buf as *mut u8, copy_n); *((buf as *mut u8).add(copy_n)) = 0; }
    SyscallResult::success(copy_n as u64)
}

fn syscall_setcwd(path_ptr: u64, path_len: u64) -> SyscallResult {
    let path = match user_read_path(path_ptr, path_len) { Ok(p) => p, Err(e) => return syscall_error(e) };
    let resolved = resolve_path(path);
    let rlen = resolved_len(&resolved);
    if !(rlen == 1 && resolved[0] == b'/') {
        if ntfs::is_mounted() {
            match ntfs_metadata_for_path(&resolved[..rlen]) {
                Ok(Some((_, true))) => {}
                Ok(Some(_)) => return syscall_error(syscall::ENOTDIR),
                Ok(None) => return syscall_error(syscall::ENOENT),
                Err(error) => return syscall_error(error),
            }
        } else {
            match find_fs(&resolved, rlen) {
                Some(i) if with_fs(|fs| fs[i].is_dir) => {}
                Some(_) => return syscall_error(syscall::ENOTDIR),
                None => return syscall_error(syscall::ENOENT),
            }
        }
    }
    unsafe { let dst = core::ptr::addr_of_mut!(CWD_BUF).cast::<u8>();
        core::ptr::write_bytes(dst, 0, 128);
        core::ptr::copy_nonoverlapping(resolved.as_ptr(), dst, rlen);
        CWD_LEN = rlen; }
    SyscallResult::success(0)
}

fn syscall_mkdir(path_ptr: u64, path_len: u64) -> SyscallResult {
    if let Some(error) = reject_ntfs_mutation() { return error; }
    if ntfs::is_mounted() {
        let path = match user_read_path(path_ptr, path_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
        let resolved = resolve_path(path); let rlen = resolved_len(&resolved);
        let Some(p) = ntfs_path_arg(&resolved, rlen) else { return syscall_error(syscall::EINVAL) };
        return match ntfs::create_dir(p) {
            Ok(()) => SyscallResult::success(0),
            Err(e) => syscall_error(ntfs_errno(e)),
        };
    }
    let path = match user_read_path(path_ptr, path_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
    let resolved = resolve_path(path); let rlen = resolved_len(&resolved);
    if find_fs(&resolved, rlen).is_some() { return syscall_error(syscall::EEXIST); }
    with_fs(|fs| {
        for i in 0..MAX_FS_FILES { if !fs[i].used {
            fs[i].used = true; fs[i].is_dir = true; fs[i].size = 0; let nlm = core::cmp::min(rlen,64); fs[i].name = [0;64]; fs[i].name[..nlm].copy_from_slice(&resolved[..nlm]); fs[i].name_len = nlm;
            return SyscallResult::success(0);
        }}
        syscall_error(syscall::ENOSPC)
    })
}

fn syscall_rmdir(path_ptr: u64, path_len: u64) -> SyscallResult {
    if let Some(error) = reject_ntfs_mutation() { return error; }
    if ntfs::is_mounted() {
        let path = match user_read_path(path_ptr, path_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
        let resolved = resolve_path(path); let rlen = resolved_len(&resolved);
        let Some(p) = ntfs_path_arg(&resolved, rlen) else { return syscall_error(syscall::EINVAL) };
        return match ntfs::remove_dir(p) {
            Ok(()) => SyscallResult::success(0),
            Err(e) => syscall_error(ntfs_errno(e)),
        };
    }
    let path = match user_read_path(path_ptr, path_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
    let resolved = resolve_path(path); let rlen = resolved_len(&resolved);
    if rlen == 1 && resolved[0] == b'/' { return syscall_error(syscall::EINVAL); }
    let idx = match find_fs(&resolved, rlen) { Some(i)=>i, None=>return syscall_error(syscall::ENOENT) };
    let is_dir = with_fs(|fs| fs[idx].is_dir);
    if !is_dir { return syscall_error(syscall::ENOTDIR); }
    let not_empty = with_fs(|fs| {
        for i in 0..MAX_FS_FILES { if fs[i].used && i != idx && fs[i].name_len > rlen && fs[i].name[..rlen] == resolved[..rlen] && fs[i].name[rlen] == b'/' { return true; } }
        false
    });
    if not_empty { return syscall_error(syscall::ENOTEMPTY); }
    with_fs(|fs| { fs[idx] = FsFile::empty(); });
    SyscallResult::success(0)
}

fn syscall_unlink(path_ptr: u64, path_len: u64) -> SyscallResult {
    if let Some(error) = reject_ntfs_mutation() { return error; }
    if ntfs::is_mounted() {
        let path = match user_read_path(path_ptr, path_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
        let resolved = resolve_path(path); let rlen = resolved_len(&resolved);
        let Some(p) = ntfs_path_arg(&resolved, rlen) else { return syscall_error(syscall::EINVAL) };
        return match ntfs::delete_file(p) {
            Ok(()) => SyscallResult::success(0),
            Err(e) => syscall_error(ntfs_errno(e)),
        };
    }
    let path = match user_read_path(path_ptr, path_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
    let resolved = resolve_path(path); let rlen = resolved_len(&resolved);
    let idx = match find_fs(&resolved, rlen) { Some(i)=>i, None=>return syscall_error(syscall::ENOENT) };
    let is_dir = with_fs(|fs| fs[idx].is_dir);
    if is_dir { return syscall_error(syscall::EISDIR); }
    with_fs(|fs| { fs[idx] = FsFile::empty(); });
    SyscallResult::success(0)
}

fn syscall_rename(old_ptr: u64, old_len: u64, new_ptr: u64, new_len: u64) -> SyscallResult {
    if let Some(error) = reject_ntfs_mutation() { return error; }
    if ntfs::is_mounted() {
        let oldp = match user_read_path(old_ptr, old_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
        let newp = match user_read_path(new_ptr, new_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
        let oldr = resolve_path(oldp); let oldl = resolved_len(&oldr);
        let newr = resolve_path(newp); let newl = resolved_len(&newr);
        let (Some(o), Some(n)) = (ntfs_path_arg(&oldr, oldl), ntfs_path_arg(&newr, newl)) else {
            return syscall_error(syscall::EINVAL);
        };
        return match ntfs::rename_file(o, n) {
            Ok(()) => SyscallResult::success(0),
            Err(e) => syscall_error(ntfs_errno(e)),
        };
    }
    let oldp = match user_read_path(old_ptr, old_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
    let newp = match user_read_path(new_ptr, new_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
    let oldr = resolve_path(oldp); let oldl = resolved_len(&oldr);
    let newr = resolve_path(newp); let newl = resolved_len(&newr);
    let idx = match find_fs(&oldr, oldl) { Some(i)=>i, None=>return syscall_error(syscall::ENOENT) };
    if let Some(nidx) = find_fs(&newr, newl) { with_fs(|fs| fs[nidx] = FsFile::empty()); }
    with_fs(|fs| { let nlm = core::cmp::min(newl,64); fs[idx].name = [0;64]; fs[idx].name[..nlm].copy_from_slice(&newr[..nlm]); fs[idx].name_len = nlm; });
    SyscallResult::success(0)
}

fn syscall_truncate_handle(handle: u64, length: u64) -> SyscallResult {
    let Some(slot) = file_handle_slot(handle) else { return syscall_error(syscall::EBADF); };
    let open_file = unsafe { OPEN_FILES[slot] };
    if open_file.is_ntfs {
        if !ntfs::is_writable() { return syscall_error(syscall::EROFS); }
        let Ok(path) = core::str::from_utf8(&open_file.path[..open_file.path_len]) else {
            return syscall_error(syscall::EINVAL);
        };
        return match ntfs::truncate_file(path, length) {
            Ok(()) => SyscallResult::success(0),
            Err(e) => syscall_error(ntfs_errno(e)),
        };
    }
    let fi = open_file.fs_index;
    if fi >= MAX_FS_FILES { return syscall_error(syscall::EBADF); }
    with_fs(|fs| {
        if !fs[fi].used || fs[fi].is_dir { return syscall_error(syscall::EINVAL); }
        let new_len = core::cmp::min(length as usize, MAX_FILE_SIZE);
        if new_len < fs[fi].size { for b in &mut fs[fi].data[new_len..fs[fi].size] { *b = 0; } }
        fs[fi].size = new_len;
        unsafe { if OPEN_FILES[slot].offset > new_len { OPEN_FILES[slot].offset = new_len; } }
        SyscallResult::success(0)
    })
}

fn syscall_dup(handle: u64) -> SyscallResult {
    let Some(slot) = file_handle_slot(handle) else { return syscall_error(syscall::EBADF); };
    let src = unsafe { OPEN_FILES[slot] };
    for i in 0..MAX_OPEN_FILES { unsafe { if !OPEN_FILES[i].used { OPEN_FILES[i] = src; return SyscallResult::success(make_handle(HANDLE_KIND_FILE, i as u32)); } } }
    syscall_error(syscall::ENOSPC)
}

fn syscall_dup2(old_handle: u64, new_handle: u64) -> SyscallResult {
    let Some(src_slot) = file_handle_slot(old_handle) else { return syscall_error(syscall::EBADF); };
    let Some(dst_slot) = file_handle_slot(new_handle) else { return syscall_error(syscall::EBADF); };
    if src_slot == dst_slot { return SyscallResult::success(new_handle); }
    unsafe { OPEN_FILES[dst_slot] = OPEN_FILES[src_slot]; }
    SyscallResult::success(new_handle)
}

fn syscall_access(path_ptr: u64, path_len: u64, _mode: u64) -> SyscallResult {
    let path = match user_read_path(path_ptr, path_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
    let resolved = resolve_path(path); let rlen = resolved_len(&resolved);
    if rlen == 1 && resolved[0] == b'/' { return SyscallResult::success(0); }
    match ntfs_metadata_for_path(&resolved[..rlen]) {
        Ok(Some(_)) => SyscallResult::success(0),
        // A mounted NTFS volume is the root VFS.  Do not expose an embedded
        // RAMFS asset merely because the NTFS lookup missed.
        Ok(None) => syscall_error(syscall::ENOENT),
        Err(error) => syscall_error(error),
    }
}

fn syscall_fcntl(handle: u64, cmd: u64, arg: u64) -> SyscallResult {
    let Some(slot) = file_handle_slot(handle) else { return syscall_error(syscall::EBADF); };
    match cmd as u32 {
        syscall::FCNTL_GETFL => SyscallResult::success(unsafe { OPEN_FILES[slot].flags as u64 }),
        syscall::FCNTL_SETFL => { unsafe { OPEN_FILES[slot].flags = arg as u32; } SyscallResult::success(0) }
        _ => syscall_error(syscall::ENOTSUP),
    }
}

fn syscall_ioctl(handle: u64, request: u64, _arg: u64) -> SyscallResult {
    let Some(_slot) = file_handle_slot(handle).or_else(|| { if handle_kind(handle) != 0 { Some(handle_slot(handle)) } else { None } }) else { return syscall_error(syscall::EBADF); };
    if request == 0 { return SyscallResult::success(0); }
    syscall_error(syscall::ENOTSUP)
}

fn syscall_getrandom(buf: u64, len: u64) -> SyscallResult {
    if len == 0 { return SyscallResult::success(0); }
    if let Err(e) = validate_user_buffer(buf, len, true) { return syscall_error(e); }
    let n = core::cmp::min(len as usize, 4096);
    for i in 0..n {
        unsafe {
            let mut x = RNG_STATE ^ read_tsc().wrapping_add(i as u64);
            x ^= x << 13; x ^= x >> 7; x ^= x << 17;
            RNG_STATE = x;
            *((buf as *mut u8).add(i)) = (x & 0xff) as u8;
        }
    }
    SyscallResult::success(n as u64)
}

fn syscall_get_ticks() -> SyscallResult { SyscallResult::success(unsafe { read_tsc() }) }

fn syscall_nanosleep(seconds: u64, nanoseconds: u64) -> SyscallResult {
    let total_ns = seconds.saturating_mul(1_000_000_000).saturating_add(nanoseconds);
    let ticks = total_ns; // nominal 1GHz TSC: 1ns ~ 1 tick
    let start = unsafe { read_tsc() };
    while unsafe { read_tsc().wrapping_sub(start) } < ticks { unsafe { core::arch::asm!("pause"); } }
    SyscallResult::success(0)
}

fn syscall_mprotect(addr: u64, len: u64, _prot: u64) -> SyscallResult {
    if len == 0 { return syscall_error(syscall::EINVAL); }
    if let Err(e) = validate_user_buffer(addr, len, false) { return syscall_error(e); }
    SyscallResult::success(0)
}

fn syscall_get_process_info(pid: u64, info_ptr: u64) -> SyscallResult {
    if info_ptr == 0 { return syscall_error(syscall::EINVAL); }
    if let Err(e) = validate_user_buffer(info_ptr, core::mem::size_of::<syscall::ProcessInfo>() as u64, true) { return syscall_error(e); }
    let mut info = syscall::ProcessInfo { pid: pid as u32, ppid: 1, state: 0, name_len: 0, name: [0; 32] };
    if pid == 1 {
        let name = b"alphaos-kernel";
        info.name_len = name.len() as u8;
        info.name[..name.len()].copy_from_slice(name);
        info.state = 1;
    } else {
        let mut found = false;
        for i in 0..MAX_SPAWNED { unsafe {
            if SPAWNED[i].used && SPAWNED[i].pid == pid {
                info.state = if SPAWNED[i].exited { 2 } else { 1 };
                info.ppid = 1;
                let nl = PROC_NAME_LENS[i];
                info.name_len = nl as u8;
                info.name[..nl].copy_from_slice(&PROC_NAMES[i][..nl]);
                found = true; break;
            }
        }}
        if !found { return syscall_error(syscall::ESRCH); }
    }
    unsafe { core::ptr::write(info_ptr as *mut syscall::ProcessInfo, info); }
    SyscallResult::success(0)
}

fn syscall_kill_process(pid: u64, _signal: u64) -> SyscallResult {
    if pid == 0 { return syscall_error(syscall::EINVAL); }
    if pid == 1 { return syscall_error(syscall::EPERM); }
    for i in 0..MAX_SPAWNED { unsafe {
        if SPAWNED[i].used && SPAWNED[i].pid == pid { SPAWNED[i].exited = true; SPAWNED[i].exit_code = 128; return SyscallResult::success(0); }
    }}
    syscall_error(syscall::ESRCH)
}

fn syscall_get_arg_count() -> SyscallResult { SyscallResult::success(0) }

fn syscall_get_arg(_index: u64, buf: u64, _len: u64) -> SyscallResult {
    if let Err(e) = validate_user_buffer(buf, 1, true) { return syscall_error(e); }
    unsafe { *(buf as *mut u8) = 0; }
    syscall_error(syscall::ENOENT)
}

fn syscall_get_env(key_ptr: u64, key_len: u64, buf_ptr: u64, buf_len: u64) -> SyscallResult {
    let key = match user_read_bytes(key_ptr, key_len) { Ok(k)=>k, Err(e)=>return syscall_error(e) };
    if buf_len == 0 { return syscall_error(syscall::EINVAL); }
    for i in 0..MAX_ENV_VARS { unsafe {
        let ev = &ENV_VARS[i];
        if ev.used && ev.key_len == key.len() && &ev.key[..ev.key_len] == key {
            let n = core::cmp::min(ev.val_len, (buf_len as usize).saturating_sub(1));
            if let Err(e) = validate_user_buffer(buf_ptr, buf_len, true) { return syscall_error(e); }
            core::ptr::copy_nonoverlapping(ev.val.as_ptr(), buf_ptr as *mut u8, n);
            *((buf_ptr as *mut u8).add(n)) = 0;
            return SyscallResult::success(n as u64);
        }
    }}
    syscall_error(syscall::ENOENT)
}

fn syscall_set_env(key_ptr: u64, key_len: u64, val_ptr: u64, val_len: u64) -> SyscallResult {
    let key = match user_read_bytes(key_ptr, key_len) { Ok(k)=>k, Err(e)=>return syscall_error(e) };
    let val = match user_read_bytes(val_ptr, val_len) { Ok(v)=>v, Err(e)=>return syscall_error(e) };
    if key.is_empty() || key.len() > MAX_ENV_KEY || val.len() > MAX_ENV_VAL { return syscall_error(syscall::EINVAL); }
    for i in 0..MAX_ENV_VARS { unsafe {
        let ev = &mut ENV_VARS[i];
        if ev.used && ev.key_len == key.len() && &ev.key[..ev.key_len] == key {
            ev.val = [0; MAX_ENV_VAL]; ev.val_len = val.len(); ev.val[..val.len()].copy_from_slice(val); return SyscallResult::success(0);
        }
    }}
    for i in 0..MAX_ENV_VARS { unsafe {
        let ev = &mut ENV_VARS[i];
        if !ev.used {
            *ev = EnvVar::empty(); ev.used = true; ev.key_len = key.len(); ev.val_len = val.len();
            ev.key[..key.len()].copy_from_slice(key); ev.val[..val.len()].copy_from_slice(val);
            return SyscallResult::success(0);
        }
    }}
    syscall_error(syscall::ENOSPC)
}

fn syscall_statfs(_path_ptr: u64, info_ptr: u64) -> SyscallResult {
    if ntfs::is_mounted() {
        return syscall_error(syscall::ENOTSUP);
    }
    if let Err(e) = validate_user_buffer(info_ptr, core::mem::size_of::<syscall::StatFsInfo>() as u64, true) { return syscall_error(e); }
    let mut used = 0u32;
    for i in 0..MAX_FS_FILES { unsafe { if FS_FILES[i].used { used += 1; } } }
    let info = syscall::StatFsInfo { total_blocks: MAX_FS_FILES as u64, free_blocks: (MAX_FS_FILES as u32 - used) as u64, block_size: MAX_FILE_SIZE as u64, total_files: MAX_FS_FILES as u32, free_files: MAX_FS_FILES as u32 - used };
    unsafe { core::ptr::write(info_ptr as *mut syscall::StatFsInfo, info); }
    SyscallResult::success(0)
}

fn syscall_fsync(handle: u64) -> SyscallResult {
    let Some(slot) = file_handle_slot(handle) else { return syscall_error(syscall::EBADF); };
    if unsafe { OPEN_FILES[slot].is_ntfs } {
        return SyscallResult::success(0);
    }
    match storage_persist_fs() {
        Ok(()) => SyscallResult::success(0),
        Err(error) => syscall_error(error),
    }
}

fn syscall_poll(fds_ptr: u64, fds_len: u64, _timeout_ms: u64) -> SyscallResult {
    if fds_len == 0 { return SyscallResult::success(0); }
    let sz = core::mem::size_of::<syscall::PollFd>() as u64;
    let total = sz.saturating_mul(fds_len);
    if let Err(e) = validate_user_buffer(fds_ptr, total, true) { return syscall_error(e); }
    let mut ready = 0u64;
    for i in 0..fds_len as usize {
        let p = (fds_ptr as usize + i * core::mem::size_of::<syscall::PollFd>()) as *mut syscall::PollFd;
        let mut fd = unsafe { core::ptr::read(p) };
        fd.revents = 0;
        let h = fd.handle as usize;
        if h > 0 && h <= MAX_OPEN_FILES { unsafe { if OPEN_FILES[h-1].used { fd.revents = fd.events & (syscall::POLLIN | syscall::POLLOUT); } else { fd.revents = syscall::POLLERR; } } } else { fd.revents = syscall::POLLERR; }
        if fd.revents != 0 { ready += 1; }
        unsafe { core::ptr::write(p, fd); }
    }
    SyscallResult::success(ready)
}

fn syscall_pipe2(pipe_ptr: u64, _flags: u64) -> SyscallResult { pipe_create(pipe_ptr) }

fn syscall_socket_shutdown(handle: u64, _how: u64) -> SyscallResult {
    if handle_kind(handle) != HANDLE_KIND_SOCKET { return syscall_error(syscall::EBADF); }
    let slot = handle_slot(handle);
    if slot >= MAX_SOCKETS { return syscall_error(syscall::EBADF); }
    let used = unsafe { SOCKETS[slot].used };
    if !used { return syscall_error(syscall::EBADF); }
    SyscallResult::success(0)
}

fn syscall_socketpair(_domain: u64, _stype: u64, pair_ptr: u64) -> SyscallResult {
    let mut p = [0u64; 2];
    let r = pipe_create(p.as_mut_ptr() as u64);
    if r.error != 0 { return r; }
    if let Err(e) = validate_user_buffer(pair_ptr, 16, true) { return syscall_error(e); }
    unsafe { core::ptr::write(pair_ptr as *mut u64, p[0]); core::ptr::write((pair_ptr as *mut u64).add(1), p[1]); }
    SyscallResult::success(0)
}

fn syscall_get_rlimit(resource: u64, ptr: u64) -> SyscallResult {
    if let Err(e) = validate_user_buffer(ptr, core::mem::size_of::<syscall::ResourceLimit>() as u64, true) { return syscall_error(e); }
    let lim = match resource as u32 {
        syscall::RLIMIT_OPEN_FILES => syscall::ResourceLimit { current: MAX_OPEN_FILES as u64, maximum: MAX_OPEN_FILES as u64 },
        syscall::RLIMIT_HEAP => syscall::ResourceLimit { current: 1024*1024, maximum: 1024*1024 },
        syscall::RLIMIT_PROCS => syscall::ResourceLimit { current: MAX_SPAWNED as u64, maximum: MAX_SPAWNED as u64 },
        _ => return syscall_error(syscall::EINVAL),
    };
    unsafe { core::ptr::write(ptr as *mut syscall::ResourceLimit, lim); }
    SyscallResult::success(0)
}

fn syscall_set_rlimit(_resource: u64, _ptr: u64) -> SyscallResult { SyscallResult::success(0) }

fn syscall_get_system_name(buf: u64, len: u64) -> SyscallResult {
    let n = unsafe { SYS_NAME_LEN };
    if len == 0 { return syscall_error(syscall::EINVAL); }
    let copy_n = core::cmp::min(n, (len as usize).saturating_sub(1));
    if let Err(e) = validate_user_buffer(buf, len, true) { return syscall_error(e); }
    unsafe { core::ptr::copy_nonoverlapping(core::ptr::addr_of!(SYS_NAME).cast::<u8>(), buf as *mut u8, copy_n); *((buf as *mut u8).add(copy_n)) = 0; }
    SyscallResult::success(copy_n as u64)
}

fn syscall_set_system_name(name_ptr: u64, name_len: u64) -> SyscallResult {
    let name = match user_read_bytes(name_ptr, name_len) { Ok(n)=>n, Err(e)=>return syscall_error(e) };
    if name.is_empty() || name.len() > 32 { return syscall_error(syscall::EINVAL); }
    unsafe { SYS_NAME = [0;32]; SYS_NAME[..name.len()].copy_from_slice(name); SYS_NAME_LEN = name.len(); }
    SyscallResult::success(0)
}

fn syscall_create_timer(interval_ms: u64, _flags: u64) -> SyscallResult {
    for i in 0..MAX_TIMERS { unsafe {
        if !TIMERS[i].used { TIMERS[i] = TimerSlot { used: true, interval_ms, start_tick: read_tsc() }; return SyscallResult::success((i+1) as u64); }
    }}
    syscall_error(syscall::ENOSPC)
}

fn syscall_get_timer(timer_id: u64) -> SyscallResult {
    if timer_id == 0 || (timer_id as usize) > MAX_TIMERS { return syscall_error(syscall::EINVAL); }
    let t = unsafe { &TIMERS[timer_id as usize - 1] };
    if !t.used { return syscall_error(syscall::EINVAL); }
    let elapsed_ms = unsafe { read_tsc().wrapping_sub(t.start_tick) / 1_000_000 };
    let rem = if elapsed_ms >= t.interval_ms { 0 } else { t.interval_ms - elapsed_ms };
    SyscallResult::success(rem)
}

fn syscall_cancel_timer(timer_id: u64) -> SyscallResult {
    if timer_id == 0 || (timer_id as usize) > MAX_TIMERS { return syscall_error(syscall::EINVAL); }
    unsafe { if !TIMERS[timer_id as usize - 1].used { return syscall_error(syscall::EINVAL); } TIMERS[timer_id as usize - 1] = TimerSlot::empty(); }
    SyscallResult::success(0)
}

fn syscall_create_event(_flags: u64) -> SyscallResult {
    for i in 0..MAX_EVENTS { unsafe { if !EVENTS[i].used { EVENTS[i] = EventSlot { used: true, signaled: false }; return SyscallResult::success((i+1) as u64); } } }
    syscall_error(syscall::ENOSPC)
}

fn syscall_signal_event(event_id: u64) -> SyscallResult {
    if event_id == 0 || (event_id as usize) > MAX_EVENTS { return syscall_error(syscall::EINVAL); }
    unsafe { if !EVENTS[event_id as usize - 1].used { return syscall_error(syscall::EINVAL); } EVENTS[event_id as usize - 1].signaled = true; }
    SyscallResult::success(0)
}

fn syscall_wait_event(event_id: u64, timeout_ms: u64) -> SyscallResult {
    if event_id == 0 || (event_id as usize) > MAX_EVENTS { return syscall_error(syscall::EINVAL); }
    let start = unsafe { read_tsc() };
    let timeout_ticks = timeout_ms.saturating_mul(1_000_000);
    loop {
        unsafe {
            if !EVENTS[event_id as usize - 1].used { return syscall_error(syscall::EINVAL); }
            if EVENTS[event_id as usize - 1].signaled { EVENTS[event_id as usize - 1].signaled = false; return SyscallResult::success(0); }
            if timeout_ms != 0 && read_tsc().wrapping_sub(start) >= timeout_ticks { return syscall_error(syscall::EAGAIN); }
            core::arch::asm!("pause");
        }
    }
}

fn syscall_get_memory_info(ptr: u64) -> SyscallResult {
    if let Err(e) = validate_user_buffer(
        ptr,
        core::mem::size_of::<syscall::MemoryInfo>() as u64,
        true,
    ) {
        return syscall_error(e);
    }
    let (total, used, available) = page_allocator_stats();
    let info = syscall::MemoryInfo {
        managed_bytes: total,
        allocated_bytes: used,
        available_bytes: available,
    };
    unsafe {
        core::ptr::write(ptr as *mut syscall::MemoryInfo, info);
    }
    SyscallResult::success(0)
}

fn syscall_debug_log(msg_ptr: u64, msg_len: u64) -> SyscallResult {
    let msg = match user_read_bytes(msg_ptr, msg_len) { Ok(m)=>m, Err(e)=>return syscall_error(e) };
    // Kernel log only in freestanding console; serial not wired in this build.
    unsafe {
        for &b in msg.iter().take(KLOG_SIZE) { let idx = KLOG_LEN % KLOG_SIZE; KLOG[idx] = b; KLOG_LEN = KLOG_LEN.saturating_add(1); }
        let idx = KLOG_LEN % KLOG_SIZE; KLOG[idx] = b'\n'; KLOG_LEN = KLOG_LEN.saturating_add(1);
    }
    SyscallResult::success(msg.len() as u64)
}

fn syscall_get_console_size(ptr: u64) -> SyscallResult {
    if let Err(e) = validate_user_buffer(ptr, core::mem::size_of::<syscall::ConsoleSize>() as u64, true) { return syscall_error(e); }
    let info = syscall::ConsoleSize { columns: 80, rows: 25 };
    unsafe { core::ptr::write(ptr as *mut syscall::ConsoleSize, info); }
    SyscallResult::success(0)
}

fn syscall_set_console_mode(mode: u64) -> SyscallResult { unsafe { CONSOLE_MODE = mode; } SyscallResult::success(0) }

fn syscall_get_boot_info(ptr: u64) -> SyscallResult {
    if let Err(e) = validate_user_buffer(ptr, core::mem::size_of::<syscall::BootInfo>() as u64, true) { return syscall_error(e); }
    let uptime = unsafe { read_tsc().wrapping_sub(BOOT_TSC) / 1_000_000 };
    let info = syscall::BootInfo { uptime_ms: uptime, syscall_count: syscall::SYSCALL_COUNT as u32, abi_major: syscall::SYSCALL_ABI_MAJOR, abi_minor: syscall::SYSCALL_ABI_MINOR };
    unsafe { core::ptr::write(ptr as *mut syscall::BootInfo, info); }
    SyscallResult::success(0)
}

fn syscall_get_kernel_log(buf: u64, len: u64) -> SyscallResult {
    if len == 0 { return SyscallResult::success(0); }
    if let Err(e) = validate_user_buffer(buf, len, true) { return syscall_error(e); }
    let total = unsafe { core::cmp::min(KLOG_LEN, KLOG_SIZE) };
    let copy_n = core::cmp::min(total, (len as usize).saturating_sub(1));
    unsafe {
        let start = if KLOG_LEN > KLOG_SIZE { KLOG_LEN % KLOG_SIZE } else { 0 };
        for i in 0..copy_n { let idx = (start + i) % KLOG_SIZE; *((buf as *mut u8).add(i)) = KLOG[idx]; }
        *((buf as *mut u8).add(copy_n)) = 0;
    }
    SyscallResult::success(copy_n as u64)
}

fn syscall_set_thread_name(tid: u64, name_ptr: u64, name_len: u64) -> SyscallResult {
    let name = match user_read_bytes(name_ptr, name_len) { Ok(n)=>n, Err(e)=>return syscall_error(e) };
    let n = core::cmp::min(name.len(), MAX_PROC_NAME);
    for i in 0..MAX_SPAWNED { unsafe {
        if SPAWNED[i].used && SPAWNED[i].pid == tid {
            PROC_NAMES[i] = [0; MAX_PROC_NAME]; PROC_NAMES[i][..n].copy_from_slice(&name[..n]); PROC_NAME_LENS[i] = n;
            return SyscallResult::success(0);
        }
    }}
    if tid == 1 { return SyscallResult::success(0); }
    syscall_error(syscall::ESRCH)
}

fn syscall_get_thread_name(tid: u64, buf_ptr: u64, buf_len: u64) -> SyscallResult {
    if buf_len == 0 { return syscall_error(syscall::EINVAL); }
    let mut found: Option<([u8;MAX_PROC_NAME], usize)> = None;
    if tid == 1 { let n=b"alphaos-kernel"; let mut b=[0u8;MAX_PROC_NAME]; b[..n.len()].copy_from_slice(n); found=Some((b,n.len())); }
    for i in 0..MAX_SPAWNED { unsafe { if SPAWNED[i].used && SPAWNED[i].pid == tid { found = Some((PROC_NAMES[i], PROC_NAME_LENS[i])); break; } } }
    let (name, nlen) = match found { Some(v)=>v, None=>return syscall_error(syscall::ESRCH) };
    let copy_n = core::cmp::min(nlen, (buf_len as usize).saturating_sub(1));
    if let Err(e) = validate_user_buffer(buf_ptr, buf_len, true) { return syscall_error(e); }
    unsafe { core::ptr::copy_nonoverlapping(name.as_ptr(), buf_ptr as *mut u8, copy_n); *((buf_ptr as *mut u8).add(copy_n)) = 0; }
    SyscallResult::success(copy_n as u64)
}

fn syscall_get_cpu_count() -> SyscallResult { SyscallResult::success(1) }
fn syscall_get_uptime_ms() -> SyscallResult { SyscallResult::success(unsafe { read_tsc().wrapping_sub(BOOT_TSC) / 1_000_000 }) }

fn syscall_list_processes(buf_ptr: u64, buf_len: u64) -> SyscallResult {
    let max = (buf_len as usize) / 4;
    if max == 0 { return SyscallResult::success(0); }
    if let Err(e) = validate_user_buffer(buf_ptr, (max*4) as u64, true) { return syscall_error(e); }
    let mut count = 0usize;
    unsafe { if count < max { *((buf_ptr as *mut u32).add(count)) = 1; count+=1; } }
    for i in 0..MAX_SPAWNED { unsafe {
        if SPAWNED[i].used && !SPAWNED[i].exited && count < max { *((buf_ptr as *mut u32).add(count)) = SPAWNED[i].pid as u32; count+=1; }
    }}
    SyscallResult::success(count as u64)
}

fn syscall_get_proc_name(pid: u64, buf_ptr: u64, buf_len: u64) -> SyscallResult { syscall_get_thread_name(pid, buf_ptr, buf_len) }


fn sys_stat_handle(handle: u64, stat_ptr: u64) -> syscall::SyscallResult {
    let Some(slot)=file_handle_slot(handle) else { return syscall_error(syscall::EBADF); };
    let open_file = unsafe { OPEN_FILES[slot] };
    if open_file.is_ntfs {
        let Ok(path) = core::str::from_utf8(&open_file.path[..open_file.path_len]) else {
            return syscall_error(syscall::EINVAL);
        };
        let (size, is_dir) = match ntfs::metadata(path) {
            Ok(metadata) => metadata,
            Err(error) => return syscall_error(ntfs_errno(error)),
        };
        let st = syscall::FileStat { size, mode: if is_dir { 0o040755 } else { 0o100644 }, flags: 0 };
        let bytes = unsafe { core::slice::from_raw_parts((&st as *const syscall::FileStat).cast::<u8>(), core::mem::size_of::<syscall::FileStat>()) };
        return match sc_copy_to_user(stat_ptr, bytes.len() as u64, bytes) { Ok(_)=>syscall::SyscallResult::success(0), Err(e)=>syscall_error(e) };
    }
    let fi = open_file.fs_index;
    let (size,is_dir) = with_fs(|fs| if fi>=MAX_FS_FILES || !fs[fi].used { (0u64,false) } else { (fs[fi].size as u64, fs[fi].is_dir) });
    let st = syscall::FileStat { size, mode: if is_dir { 0o040755 } else { 0o100644 }, flags: 0 };
    let bytes = unsafe { core::slice::from_raw_parts((&st as *const syscall::FileStat).cast::<u8>(), core::mem::size_of::<syscall::FileStat>()) };
    match sc_copy_to_user(stat_ptr, bytes.len() as u64, bytes) { Ok(_)=>syscall::SyscallResult::success(0), Err(e)=>syscall_error(e) }
}

fn syscall_getppid() -> syscall::SyscallResult {
    let pid = CURRENT_PID.load(Ordering::Acquire);
    for index in 0..MAX_SPAWNED {
        let process = unsafe { SPAWNED[index] };
        if process.used && process.pid == pid {
            return syscall::SyscallResult::success(process.parent_pid);
        }
    }
    syscall::SyscallResult::success(0)
}

fn syscall_gettid() -> syscall::SyscallResult {
    syscall::SyscallResult::success(CURRENT_PID.load(Ordering::Acquire).max(1))
}

extern "C" fn scheduler_timer_preempt(
    frame: *const interrupts::TimerInterruptFrame,
) -> bool {
    if frame.is_null() {
        return false;
    }

    let frame = unsafe { &*frame };
    if frame.cs & 3 != 3 {
        return false;
    }

    let pid = CURRENT_PID.load(Ordering::Acquire);
    if pid == 0 {
        return false;
    }

    let context = UserContext {
        rax: frame.rax,
        rbx: frame.rbx,
        rcx: frame.rcx,
        rdx: frame.rdx,
        rsi: frame.rsi,
        rdi: frame.rdi,
        rbp: frame.rbp,
        r8: frame.r8,
        r9: frame.r9,
        r10: frame.r10,
        r11: frame.r11,
        r12: frame.r12,
        r13: frame.r13,
        r14: frame.r14,
        r15: frame.r15,
        rsp: frame.rsp,
        rip: frame.rip,
        rflags: frame.rflags,
    };

    lock_kernel();
    let mut current_slot = None;
    let mut another_ready = false;
    unsafe {
        for index in 0..MAX_SPAWNED {
            let process = *core::ptr::addr_of!(SPAWNED[index]);
            if process.used && process.pid == pid && !process.exited {
                current_slot = Some(index);
            } else if process.used && process.ready && !process.blocked && !process.exited {
                another_ready = true;
            }
        }
    }
    let Some(slot) = current_slot else {
        unlock_kernel();
        return false;
    };
    if !another_ready {
        unlock_kernel();
        return false;
    }

    unsafe {
        let process = &mut *core::ptr::addr_of_mut!(SPAWNED[slot]);
        process.context = context;
        process.context_valid = true;
        process.ready = true;
        if process.preemption_test {
            PREEMPTION_TEST_SWITCHES.fetch_add(1, Ordering::Relaxed);
        }
        if process.fpu_test {
            FPU_TEST_SWITCHES.fetch_add(1, Ordering::Relaxed);
        }
    }
    unlock_kernel();
    true
}

fn syscall_sched_yield() -> syscall::SyscallResult {
    let pid = CURRENT_PID.load(Ordering::Acquire);
    if pid == 0 {
        return syscall::SyscallResult::success(0);
    }

    let mut context = unsafe {
        core::ptr::addr_of!(SYSCALL_USER_CONTEXT).read_volatile()
    };
    context.set_syscall_result(0, 0);
    context.set_syscall_resume_state();

    lock_kernel();
    let mut current_slot = None;
    let mut another_ready = false;
    unsafe {
        for index in 0..MAX_SPAWNED {
            let process = *core::ptr::addr_of!(SPAWNED[index]);
            if process.used && process.pid == pid && !process.exited {
                current_slot = Some(index);
            } else if process.used && process.ready && !process.exited {
                another_ready = true;
            }
        }
    }
    let Some(slot) = current_slot else {
        unlock_kernel();
        return syscall_error(syscall::ESRCH);
    };

    unsafe {
        let process = &mut *core::ptr::addr_of_mut!(SPAWNED[slot]);
        process.context = context;
        process.context_valid = true;
        process.ready = true;
        if process.scheduler_test && another_ready {
            SCHEDULER_TEST_SWITCHES.fetch_add(1, Ordering::Relaxed);
        }
    }
    unlock_kernel();

    unsafe { kernel_exit_resume() }
}
fn syscall_set_process_name(name_ptr: u64, name_len: u64) -> syscall::SyscallResult {
    let name = match sc_read_user(name_ptr, name_len) { Ok(s)=>s, Err(e)=>{sc_set_last_error(e); return syscall_error(e);} };
    let n = core::cmp::min(name.len(), 31);
    unsafe {
        let dst = core::ptr::addr_of_mut!(PROC_NAMES).cast::<[u8;32]>().add(0);
        core::ptr::write_bytes((*dst).as_mut_ptr(), 0, 32);
        core::ptr::copy_nonoverlapping(name.as_ptr(), (*dst).as_mut_ptr(), n);
    }
    syscall::SyscallResult::success(0)
}
fn syscall_get_process_name2(pid: u64, buf_ptr: u64, buf_len: u64) -> syscall::SyscallResult {
    if buf_len==0 { return syscall::SyscallResult::success(0); }
    let idx = if pid==0 || pid==1 { 0usize } else { (pid as usize).saturating_sub(2) };
    if idx >= 32 { sc_set_last_error(syscall::ESRCH); return syscall_error(syscall::ESRCH); }
    let mut tmp=[0u8;32]; let mut n=0usize;
    unsafe {
        let src = core::ptr::addr_of!(PROC_NAMES).cast::<[u8;32]>().add(idx);
        for i in 0..32 { let b=(*src)[i]; if b==0 {break;} tmp[i]=b; n+=1; }
    }
    if n==0 { let d=b"alphaos"; tmp[..d.len()].copy_from_slice(d); n=d.len(); }
    match sc_copy_cstr_to_user(buf_ptr, buf_len, &tmp[..n]) { Ok(v)=>syscall::SyscallResult::success(v), Err(e)=>{sc_set_last_error(e); syscall_error(e)} }
}
fn syscall_fork() -> syscall::SyscallResult { sc_set_last_error(syscall::ENOTSUP); syscall_error(syscall::ENOTSUP) }
fn syscall_exec(path_ptr: u64, path_len: u64, _argv_ptr: u64, _flags: u64) -> syscall::SyscallResult {
    init_fs();
    let mut path_buf = [0u8; 64];
    let Some(n) = read_user_path(path_ptr, path_len, &mut path_buf) else {
        return syscall_error(syscall::EFAULT);
    };
    let path = &path_buf[..n];
    let (entry, address_space_root) = match load_user_elf(path) {
        Ok(program) => program,
        Err(err) => return syscall_error(err),
    };

    let current_pid = CURRENT_PID.load(Ordering::Relaxed);
    lock_kernel();
    let mut slot = None;
    if current_pid != 0 {
        for i in 0..MAX_SPAWNED {
            if unsafe { SPAWNED[i].used && SPAWNED[i].pid == current_pid } {
                slot = Some(i);
                break;
            }
        }
    }
    if slot.is_none() {
        for i in 0..MAX_SPAWNED {
            if unsafe { !SPAWNED[i].used } {
                slot = Some(i);
                break;
            }
        }
    }
    let Some(slot) = slot else {
        unlock_kernel();
        if !unsafe { free_user_address_space(address_space_root) } {
            halt();
        }
        return syscall_error(syscall::EAGAIN);
    };

    let pid = if current_pid != 0 { current_pid } else { NEXT_SPAWN_PID.fetch_add(1, Ordering::Relaxed) };
    let parent_pid = if current_pid != 0 {
        unsafe { SPAWNED[slot].parent_pid }
    } else {
        1
    };
    unsafe {
        SPAWNED[slot] = SpawnedProc {
            used: true,
            pid,
            parent_pid,
            exited: false,
            exit_code: 0,
            ready: true,
            blocked: false,
            entry,
            address_space_root,
            heap_next: USER_STACK_TOP,
            context: UserContext::empty(),
            context_valid: false,
            scheduler_test: false,
            preemption_test: false,
            fpu_test: false,
            user_fault_test: false,
            fault_survivor_test: false,
            init_process: false,
            ipc_test_process: false,
            memory_test_process: false,
            storage_test_process: false,
            wait_pid: 0,
            wait_status_ptr: 0,
            waited: false,
        };
        let name_len = core::cmp::min(n, MAX_PROC_NAME);
        PROC_NAMES[slot][..name_len].copy_from_slice(&path_buf[..name_len]);
        PROC_NAME_LENS[slot] = name_len;
    }
    unlock_kernel();

    if current_pid != 0 {
        unsafe { kernel_exit_resume(); }
    }
    syscall::SyscallResult { value: pid, error: 0 }
}
fn syscall_waitpid(pid: u64, status_ptr: u64, options: u64) -> syscall::SyscallResult { sys_wait(pid, status_ptr, options) }
fn syscall_get_exit_code(pid: u64) -> syscall::SyscallResult {
    for i in 0..MAX_SPAWNED { unsafe {
        if SPAWNED[i].used && SPAWNED[i].pid as u64 == pid {
            if SPAWNED[i].exited { return syscall::SyscallResult::success(SPAWNED[i].exit_code as u64); }
            return syscall_error(syscall::EAGAIN);
        }
    }}
    sc_set_last_error(syscall::ESRCH); syscall_error(syscall::ESRCH)
}
fn syscall_set_thread_priority(tid: u64, priority: u64) -> syscall::SyscallResult {
    let idx = (tid as usize).min(31);
    unsafe { *core::ptr::addr_of_mut!(SC_THREAD_PRIORITY).cast::<i32>().add(idx) = priority as i32; }
    syscall::SyscallResult::success(0)
}
fn syscall_get_thread_priority(tid: u64) -> syscall::SyscallResult {
    let idx = (tid as usize).min(31);
    let p = unsafe { *core::ptr::addr_of!(SC_THREAD_PRIORITY).cast::<i32>().add(idx) };
    syscall::SyscallResult::success(p as u64)
}
fn syscall_process_exists(pid: u64) -> syscall::SyscallResult {
    if pid==0 || pid==1 { return syscall::SyscallResult::success(1); }
    for i in 0..MAX_SPAWNED { unsafe { if SPAWNED[i].used && SPAWNED[i].pid as u64 == pid { return syscall::SyscallResult::success(1); } } }
    syscall::SyscallResult::success(0)
}
fn syscall_get_process_list(buf_ptr: u64, max_entries: u64) -> syscall::SyscallResult { syscall_list_processes(buf_ptr, max_entries.saturating_mul(4)) }
fn syscall_kill_thread(tid: u64) -> syscall::SyscallResult { syscall_kill_process(tid, 9) }
fn syscall_get_current_tid() -> syscall::SyscallResult {
    syscall::SyscallResult::success(CURRENT_PID.load(Ordering::Acquire).max(1))
}
fn syscall_set_uid(uid: u64) -> syscall::SyscallResult { unsafe { *core::ptr::addr_of_mut!(SC_UID)=uid as u32; } syscall::SyscallResult::success(0) }
fn syscall_get_uid() -> syscall::SyscallResult { syscall::SyscallResult::success(unsafe { *core::ptr::addr_of!(SC_UID) } as u64) }
fn syscall_set_gid(gid: u64) -> syscall::SyscallResult { unsafe { *core::ptr::addr_of_mut!(SC_GID)=gid as u32; } syscall::SyscallResult::success(0) }
fn syscall_get_gid() -> syscall::SyscallResult { syscall::SyscallResult::success(unsafe { *core::ptr::addr_of!(SC_GID) } as u64) }
fn syscall_get_process_times(_pid: u64, buf_ptr: u64) -> syscall::SyscallResult {
    #[repr(C)] struct T { uptime_ms: u64, user_ms: u64, sys_ms: u64, ticks: u64 }
    let t = T { uptime_ms: sc_ticks_ms(), user_ms: sc_ticks_ms(), sys_ms: 0, ticks: unsafe{read_tsc()} };
    let bytes = unsafe { core::slice::from_raw_parts((&t as *const T).cast::<u8>(), core::mem::size_of::<T>()) };
    match sc_copy_to_user(buf_ptr, bytes.len() as u64, bytes) { Ok(_)=>syscall::SyscallResult::success(0), Err(e)=>{sc_set_last_error(e); syscall_error(e)} }
}
fn syscall_openat(_dir_handle: u64, path_ptr: u64, path_len: u64, flags: u64) -> syscall::SyscallResult { sys_open(path_ptr, path_len, flags, 0) }
fn syscall_readat(handle: u64, offset: u64, buffer: u64, length: u64) -> syscall::SyscallResult {
    let Some(slot)=file_handle_slot(handle) else { return syscall_error(syscall::EBADF); };
    let old = unsafe { OPEN_FILES[slot].offset };
    unsafe { OPEN_FILES[slot].offset = offset as usize; }
    let r = sys_file_read(handle, buffer, length);
    unsafe { OPEN_FILES[slot].offset = old; }
    r
}
fn syscall_writeat(handle: u64, offset: u64, buffer: u64, length: u64) -> syscall::SyscallResult {
    if let Some(error) = reject_ntfs_mutation() { return error; }
    let Some(slot)=file_handle_slot(handle) else { return syscall_error(syscall::EBADF); };
    let old = unsafe { OPEN_FILES[slot].offset };
    unsafe { OPEN_FILES[slot].offset = offset as usize; }
    let r = sys_file_write(handle, buffer, length);
    unsafe { OPEN_FILES[slot].offset = old; }
    r
}
fn syscall_file_truncate_path(path_ptr: u64, path_len: u64, length: u64) -> syscall::SyscallResult {
    if let Some(error) = reject_ntfs_mutation() { return error; }
    let path = match user_read_path(path_ptr, path_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
    let resolved = resolve_path(path); let rlen = resolved_len(&resolved);
    if ntfs::is_mounted() {
        let Some(p) = ntfs_path_arg(&resolved, rlen) else { return syscall_error(syscall::EINVAL) };
        return match ntfs::truncate_file(p, length) {
            Ok(()) => SyscallResult::success(0),
            Err(e) => syscall_error(ntfs_errno(e)),
        };
    }
    let idx = match find_fs(&resolved, rlen) { Some(i)=>i, None=>return syscall_error(syscall::ENOENT) };
    with_fs(|fs| {
        if fs[idx].is_dir { return syscall_error(syscall::EINVAL); }
        let new_len = core::cmp::min(length as usize, MAX_FILE_SIZE);
        if new_len < fs[idx].size { for b in &mut fs[idx].data[new_len..fs[idx].size] { *b=0; } }
        fs[idx].size = new_len;
        syscall::SyscallResult::success(0)
    })
}
fn syscall_file_stat_path(path_ptr: u64, path_len: u64, stat_ptr: u64) -> syscall::SyscallResult {
    let path = match user_read_path(path_ptr, path_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
    let resolved = resolve_path(path); let rlen = resolved_len(&resolved);
    match ntfs_metadata_for_path(&resolved[..rlen]) {
        Ok(Some((size, is_dir))) => {
            let st = syscall::FileStat {
                size,
                mode: if is_dir { 0o040755 } else { 0o100644 },
                flags: 0,
            };
            let bytes = unsafe { core::slice::from_raw_parts((&st as *const syscall::FileStat).cast::<u8>(), core::mem::size_of::<syscall::FileStat>()) };
            return match sc_copy_to_user(stat_ptr, bytes.len() as u64, bytes) {
                Ok(_) => syscall::SyscallResult::success(0),
                Err(e) => syscall_error(e),
            };
        }
        Ok(None) if ntfs::is_mounted() => return syscall_error(syscall::ENOENT),
        Ok(None) => {}
        Err(error) => return syscall_error(error),
    }
    let idx = match find_fs(&resolved, rlen) { Some(i)=>i, None=>return syscall_error(syscall::ENOENT) };
    let (size,is_dir) = with_fs(|fs| (fs[idx].size as u64, fs[idx].is_dir));
    let st = syscall::FileStat { size, mode: if is_dir { 0o040755 } else { 0o100644 }, flags: 0 };
    let bytes = unsafe { core::slice::from_raw_parts((&st as *const syscall::FileStat).cast::<u8>(), core::mem::size_of::<syscall::FileStat>()) };
    match sc_copy_to_user(stat_ptr, bytes.len() as u64, bytes) { Ok(_)=>syscall::SyscallResult::success(0), Err(e)=>syscall_error(e) }
}
fn syscall_symlink(target_ptr: u64, target_len: u64, link_ptr: u64, link_len: u64) -> syscall::SyscallResult {
    if let Some(error) = reject_ntfs_mutation() { return error; }
    let target = match sc_read_user(target_ptr, target_len) { Ok(s)=>s, Err(e)=>return syscall_error(e) };
    let linkp = match user_read_path(link_ptr, link_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
    let resolved = resolve_path(linkp); let rlen = resolved_len(&resolved);
    for i in 0..32 { unsafe {
        if !*core::ptr::addr_of!(SC_SYMLINK_USED).cast::<bool>().add(i) {
            *core::ptr::addr_of_mut!(SC_SYMLINK_USED).cast::<bool>().add(i)=true;
            let ln=core::cmp::min(rlen,128); let tn=core::cmp::min(target.len(),128);
            let dst=core::ptr::addr_of_mut!(SC_SYMLINKS).cast::<[u8;128]>().add(i);
            let tdst=core::ptr::addr_of_mut!(SC_SYMLINK_TARGETS).cast::<[u8;128]>().add(i);
            core::ptr::write_bytes((*dst).as_mut_ptr(),0,128); core::ptr::write_bytes((*tdst).as_mut_ptr(),0,128);
            core::ptr::copy_nonoverlapping(resolved.as_ptr(), (*dst).as_mut_ptr(), ln);
            core::ptr::copy_nonoverlapping(target.as_ptr(), (*tdst).as_mut_ptr(), tn);
            *core::ptr::addr_of_mut!(SC_SYMLINK_LEN).cast::<usize>().add(i)=ln;
            *core::ptr::addr_of_mut!(SC_SYMLINK_TLEN).cast::<usize>().add(i)=tn;
            return syscall::SyscallResult::success(0);
        }
    }}
    syscall_error(syscall::ENOSPC)
}
fn syscall_readlink(path_ptr: u64, path_len: u64, buf_ptr: u64, buf_len: u64) -> syscall::SyscallResult {
    let path = match user_read_path(path_ptr, path_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
    let resolved = resolve_path(path); let rlen = resolved_len(&resolved);
    for i in 0..32 { unsafe {
        if *core::ptr::addr_of!(SC_SYMLINK_USED).cast::<bool>().add(i) {
            let ln=*core::ptr::addr_of!(SC_SYMLINK_LEN).cast::<usize>().add(i);
            let src=core::ptr::addr_of!(SC_SYMLINKS).cast::<[u8;128]>().add(i);
            if ln==rlen && (&(*src))[..ln]==resolved[..rlen] {
                let tn=*core::ptr::addr_of!(SC_SYMLINK_TLEN).cast::<usize>().add(i);
                let ts=core::ptr::addr_of!(SC_SYMLINK_TARGETS).cast::<[u8;128]>().add(i);
                let slice=core::slice::from_raw_parts((*ts).as_ptr(), tn);
                return match sc_copy_to_user(buf_ptr, buf_len, slice) { Ok(n)=>syscall::SyscallResult::success(n), Err(e)=>syscall_error(e) };
            }
        }
    }}
    syscall_error(syscall::ENOENT)
}
fn syscall_link(old_ptr: u64, old_len: u64, new_ptr: u64, new_len: u64) -> syscall::SyscallResult {
    if let Some(error) = reject_ntfs_mutation() { return error; }
    // simple copy-as-link in ramfs
    let oldp = match user_read_path(old_ptr, old_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
    let newp = match user_read_path(new_ptr, new_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
    let oldr = resolve_path(oldp); let oldl=resolved_len(&oldr);
    let newr = resolve_path(newp); let newl=resolved_len(&newr);
    let src_idx = match find_fs(&oldr, oldl) { Some(i)=>i, None=>return syscall_error(syscall::ENOENT) };
    if find_fs(&newr, newl).is_some() { return syscall_error(syscall::EEXIST); }
    with_fs(|fs| {
        if fs[src_idx].is_dir { return syscall_error(syscall::EINVAL); }
        for i in 0..MAX_FS_FILES { if !fs[i].used {
            fs[i]=fs[src_idx];
            let nlm=core::cmp::min(newl,64);
            fs[i].name=[0;64]; fs[i].name[..nlm].copy_from_slice(&newr[..nlm]); fs[i].name_len=nlm;
            return syscall::SyscallResult::success(0);
        }}
        syscall_error(syscall::ENOSPC)
    })
}
fn syscall_chmod(path_ptr: u64, path_len: u64, mode: u64) -> syscall::SyscallResult {
    if let Some(error) = reject_ntfs_mutation() { return error; }
    let path = match user_read_path(path_ptr, path_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
    let resolved = resolve_path(path); let rlen=resolved_len(&resolved);
    let idx = match find_fs(&resolved, rlen) { Some(i)=>i, None=>return syscall_error(syscall::ENOENT) };
    unsafe { *core::ptr::addr_of_mut!(SC_FILE_MODE).cast::<u32>().add(idx.min(127)) = mode as u32; }
    syscall::SyscallResult::success(0)
}
fn syscall_chown(path_ptr: u64, path_len: u64, _uid: u64, _gid: u64) -> syscall::SyscallResult {
    if let Some(error) = reject_ntfs_mutation() { return error; }
    let path = match user_read_path(path_ptr, path_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
    let resolved = resolve_path(path); let rlen=resolved_len(&resolved);
    if find_fs(&resolved, rlen).is_none() { return syscall_error(syscall::ENOENT); }
    syscall::SyscallResult::success(0)
}
fn syscall_lseek64(handle: u64, offset: u64, whence: u64) -> syscall::SyscallResult { sys_seek(handle, offset, whence) }
fn syscall_fstat2(handle: u64, stat_ptr: u64) -> syscall::SyscallResult { sys_stat_handle(handle, stat_ptr) }
fn syscall_isatty(handle: u64) -> syscall::SyscallResult {
    if handle == 1 || handle == 0 { return syscall::SyscallResult::success(1); }
    let _ = handle_kind(handle);
    syscall::SyscallResult::success(0)
}
fn syscall_ttyname(handle: u64, buf_ptr: u64, buf_len: u64) -> syscall::SyscallResult {
    if syscall_isatty(handle).value != 1 { return syscall_error(syscall::ENOTSUP); }
    match sc_copy_cstr_to_user(buf_ptr, buf_len, b"/dev/console") { Ok(n)=>syscall::SyscallResult::success(n), Err(e)=>syscall_error(e) }
}
fn syscall_getdents(handle: u64, buf_ptr: u64, buf_len: u64) -> syscall::SyscallResult {
    let max = (buf_len as usize) / core::mem::size_of::<syscall::DirEntry>();
    if max == 0 { return syscall::SyscallResult::success(0); }
    if let Err(e)=validate_user_buffer(buf_ptr, (max*core::mem::size_of::<syscall::DirEntry>()) as u64, true){return syscall_error(e);}
    if let Some(slot)=file_handle_slot(handle) {
        let open_file=unsafe{OPEN_FILES[slot]};
        if open_file.is_ntfs {
            let path=match core::str::from_utf8(&open_file.path[..open_file.path_len]) {
                Ok(path)=>path,
                Err(_)=>return syscall_error(syscall::EINVAL),
            };
            let page=match ntfs::directory_page(path,open_file.offset,max.min(64)) {
                Ok(entries)=>entries,
                Err(error)=>return syscall_error(ntfs_errno(error)),
            };
            for (index,(name,is_dir,size)) in page.iter().enumerate() {
                let name=name.as_bytes();
                let name_len=name.len().min(64);
                let mut entry=syscall::DirEntry {
                    name_len:name_len as u32,
                    entry_type:if *is_dir {2} else {1},
                    size:*size,
                    name:[0;64],
                };
                entry.name[..name_len].copy_from_slice(&name[..name_len]);
                unsafe {
                    core::ptr::write_unaligned(
                        (buf_ptr as *mut syscall::DirEntry).add(index),
                        entry,
                    );
                }
            }
            unsafe {
                OPEN_FILES[slot].offset=open_file.offset.saturating_add(page.len());
            }
            return syscall::SyscallResult::success(page.len() as u64);
        }
    }
    let mut count=0usize;
    with_fs(|fs| {
        for i in 0..MAX_FS_FILES {
            if count>=max { break; }
            if !fs[i].used { continue; }
            let mut entry = syscall::DirEntry { name_len: fs[i].name_len as u32, entry_type: if fs[i].is_dir { 2 } else { 1 }, size: fs[i].size as u64, name:[0;64] };
            let n = core::cmp::min(fs[i].name_len, 64);
            entry.name[..n].copy_from_slice(&fs[i].name[..n]);
            unsafe { core::ptr::write_unaligned((buf_ptr as *mut syscall::DirEntry).add(count), entry); }
            count+=1;
        }
    });
    syscall::SyscallResult::success(count as u64)
}
fn syscall_realpath(path_ptr: u64, path_len: u64, buf_ptr: u64, buf_len: u64) -> syscall::SyscallResult {
    let path = match user_read_path(path_ptr, path_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
    let resolved = resolve_path(path); let rlen=resolved_len(&resolved);
    match sc_copy_cstr_to_user(buf_ptr, buf_len, &resolved[..rlen]) { Ok(n)=>syscall::SyscallResult::success(n), Err(e)=>syscall_error(e) }
}
fn syscall_copy_file(src_ptr: u64, src_len: u64, dst_ptr: u64, dst_len: u64) -> syscall::SyscallResult {
    if let Some(error) = reject_ntfs_mutation() { return error; }
    let srcp = match user_read_path(src_ptr, src_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
    let dstp = match user_read_path(dst_ptr, dst_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
    let srcr=resolve_path(srcp); let srcl=resolved_len(&srcr);
    let dstr=resolve_path(dstp); let dstl=resolved_len(&dstr);
    let src_idx = match find_fs(&srcr, srcl) { Some(i)=>i, None=>return syscall_error(syscall::ENOENT) };
    let (is_dir,size) = with_fs(|fs| (fs[src_idx].is_dir, fs[src_idx].size));
    if is_dir { return syscall_error(syscall::EINVAL); }
    let mut data=[0u8; MAX_FILE_SIZE];
    with_fs(|fs| { data[..size].copy_from_slice(&fs[src_idx].data[..size]); });
    if let Some(di)=find_fs(&dstr,dstl) {
        with_fs(|fs| { if fs[di].is_dir { return; } fs[di].data[..size].copy_from_slice(&data[..size]); fs[di].size=size; for b in &mut fs[di].data[size..MAX_FILE_SIZE]{*b=0;} });
        return syscall::SyscallResult::success(size as u64);
    }
    with_fs(|fs| {
        for i in 0..MAX_FS_FILES { if !fs[i].used {
            fs[i].used=true; fs[i].is_dir=false; fs[i].size=size; let nlm=core::cmp::min(dstl,64);
            fs[i].name=[0;64]; fs[i].name[..nlm].copy_from_slice(&dstr[..nlm]); fs[i].name_len=nlm;
            fs[i].data[..size].copy_from_slice(&data[..size]);
            return syscall::SyscallResult::success(size as u64);
        }}
        syscall_error(syscall::ENOSPC)
    })
}
fn syscall_mkfifo(path_ptr: u64, path_len: u64, _mode: u64) -> syscall::SyscallResult {
    if let Some(error) = reject_ntfs_mutation() { return error; }
    let path = match user_read_path(path_ptr, path_len) { Ok(p)=>p, Err(e)=>return syscall_error(e) };
    let resolved=resolve_path(path); let rlen=resolved_len(&resolved);
    if find_fs(&resolved,rlen).is_some() { return syscall_error(syscall::EEXIST); }
    with_fs(|fs| { for i in 0..MAX_FS_FILES { if !fs[i].used { fs[i].used=true; fs[i].is_dir=false; fs[i].size=0; let nlm=core::cmp::min(rlen,64); fs[i].name=[0;64]; fs[i].name[..nlm].copy_from_slice(&resolved[..nlm]); fs[i].name_len=nlm; return syscall::SyscallResult::success(0); }} syscall_error(syscall::ENOSPC) })
}
fn syscall_file_lock(_handle: u64, _operation: u64) -> syscall::SyscallResult { syscall::SyscallResult::success(0) }
fn syscall_file_unlock(_handle: u64) -> syscall::SyscallResult { syscall::SyscallResult::success(0) }

fn syscall_memory_map(length: u64, _prot: u64, _flags: u64) -> syscall::SyscallResult { sys_heap_alloc(length, 4096) }
fn syscall_memory_unmap(address: u64, length: u64) -> syscall::SyscallResult { sys_heap_free(address, length) }
fn syscall_memory_protect(address: u64, length: u64, _prot: u64) -> syscall::SyscallResult { syscall_mprotect(address, length, _prot) }
fn syscall_memory_advise(_address: u64, _length: u64, _advice: u64) -> syscall::SyscallResult { syscall::SyscallResult::success(0) }
fn syscall_memory_stats(buf_ptr: u64) -> syscall::SyscallResult { syscall_get_memory_info(buf_ptr) }
fn syscall_heap_stats(buf_ptr: u64) -> syscall::SyscallResult { syscall_get_memory_info(buf_ptr) }
fn syscall_page_size() -> syscall::SyscallResult { syscall::SyscallResult::success(4096) }
fn syscall_memory_fill(dst: u64, value: u64, len: u64) -> syscall::SyscallResult {
    if len==0 { return syscall::SyscallResult::success(0); }
    if let Err(e)=validate_user_buffer(dst,len,true){return syscall_error(e);}
    unsafe { core::ptr::write_bytes(dst as *mut u8, value as u8, len as usize); }
    syscall::SyscallResult::success(len)
}
fn syscall_memory_compare(a: u64, b: u64, len: u64) -> syscall::SyscallResult {
    if len==0 { return syscall::SyscallResult::success(0); }
    if let Err(e)=validate_user_buffer(a,len,false){return syscall_error(e);}
    if let Err(e)=validate_user_buffer(b,len,false){return syscall_error(e);}
    let sa=unsafe{core::slice::from_raw_parts(a as *const u8,len as usize)};
    let sb=unsafe{core::slice::from_raw_parts(b as *const u8,len as usize)};
    for i in 0..sa.len() { if sa[i]!=sb[i] { return syscall::SyscallResult::success(if sa[i]<sb[i]{u64::MAX}else{1}); } }
    syscall::SyscallResult::success(0)
}
fn syscall_memory_copy(dst: u64, src: u64, len: u64) -> syscall::SyscallResult {
    if len==0 { return syscall::SyscallResult::success(0); }
    if let Err(e)=validate_user_buffer(src,len,false){return syscall_error(e);}
    if let Err(e)=validate_user_buffer(dst,len,true){return syscall_error(e);}
    unsafe { core::ptr::copy(src as *const u8, dst as *mut u8, len as usize); }
    syscall::SyscallResult::success(len)
}
fn syscall_clock_monotonic(out_ptr: u64) -> syscall::SyscallResult { sys_clock_gettime(syscall::CLOCK_MONOTONIC as u64, out_ptr) }
fn syscall_clock_realtime(out_ptr: u64) -> syscall::SyscallResult { sys_clock_gettime(syscall::CLOCK_REALTIME as u64, out_ptr) }
fn syscall_set_timer_ms(timer_id: u64, ms: u64) -> syscall::SyscallResult {
    let idx = timer_id as usize;
    if idx >= 64 { return syscall_error(syscall::EINVAL); }
    let deadline = sc_ticks_ms().saturating_add(ms);
    unsafe { *core::ptr::addr_of_mut!(TIMERS).cast::<u64>().add(idx) = deadline; }
    syscall::SyscallResult::success(0)
}
fn syscall_get_timer_ms(timer_id: u64) -> syscall::SyscallResult { syscall_get_timer(timer_id) }
fn syscall_sleep_ms(ms: u64) -> syscall::SyscallResult { sys_sleep(ms.saturating_mul(1_000_000)) }
fn syscall_alarm(seconds: u64) -> syscall::SyscallResult { unsafe { *core::ptr::addr_of_mut!(SC_ALARM_MS)=sc_ticks_ms().saturating_add(seconds.saturating_mul(1000)); } syscall::SyscallResult::success(0) }
fn syscall_time_now() -> syscall::SyscallResult { syscall::SyscallResult::success(sc_ticks_ms()/1000) }
fn syscall_ticks_per_second() -> syscall::SyscallResult { syscall::SyscallResult::success(1_000_000_000) }
fn syscall_uptime_ns() -> syscall::SyscallResult { syscall::SyscallResult::success(sc_ticks_ms().saturating_mul(1_000_000)) }
fn syscall_deadline_wait(deadline_ms: u64) -> syscall::SyscallResult {
    let now=sc_ticks_ms();
    if deadline_ms>now { sys_sleep((deadline_ms-now).saturating_mul(1_000_000)); }
    syscall::SyscallResult::success(0)
}
fn syscall_create_mutex() -> syscall::SyscallResult {
    for i in 0..64 { unsafe { let p=core::ptr::addr_of_mut!(SC_MUTEXES).cast::<u8>().add(i); if *p==0 { *p=1; return syscall::SyscallResult::success(i as u64 + 1); } } }
    syscall_error(syscall::ENOSPC)
}
fn syscall_lock_mutex(handle: u64) -> syscall::SyscallResult {
    if handle==0 || handle>64 { return syscall_error(syscall::EINVAL); }
    let p=unsafe{core::ptr::addr_of_mut!(SC_MUTEXES).cast::<u8>().add((handle-1) as usize)};
    unsafe { if *p==0 { return syscall_error(syscall::EINVAL); } *p=2; }
    syscall::SyscallResult::success(0)
}
fn syscall_unlock_mutex(handle: u64) -> syscall::SyscallResult {
    if handle==0 || handle>64 { return syscall_error(syscall::EINVAL); }
    let p=unsafe{core::ptr::addr_of_mut!(SC_MUTEXES).cast::<u8>().add((handle-1) as usize)};
    unsafe { if *p==0 { return syscall_error(syscall::EINVAL); } *p=1; }
    syscall::SyscallResult::success(0)
}
fn syscall_destroy_mutex(handle: u64) -> syscall::SyscallResult {
    if handle==0 || handle>64 { return syscall_error(syscall::EINVAL); }
    unsafe { *core::ptr::addr_of_mut!(SC_MUTEXES).cast::<u8>().add((handle-1) as usize)=0; }
    syscall::SyscallResult::success(0)
}
fn syscall_create_sem(initial: u64) -> syscall::SyscallResult {
    for i in 0..64 { unsafe { let u=core::ptr::addr_of_mut!(SC_SEMS_USED).cast::<bool>().add(i); if !*u { *u=true; *core::ptr::addr_of_mut!(SC_SEMS).cast::<i32>().add(i)=initial as i32; return syscall::SyscallResult::success(i as u64+1); } } }
    syscall_error(syscall::ENOSPC)
}
fn syscall_sem_wait(handle: u64) -> syscall::SyscallResult {
    if handle==0 || handle>64 { return syscall_error(syscall::EINVAL); }
    let i=(handle-1) as usize;
    unsafe { if !*core::ptr::addr_of!(SC_SEMS_USED).cast::<bool>().add(i) { return syscall_error(syscall::EINVAL); }
        let p=core::ptr::addr_of_mut!(SC_SEMS).cast::<i32>().add(i);
        if *p>0 { *p-=1; syscall::SyscallResult::success(0) } else { syscall_error(syscall::EAGAIN) }
    }
}
fn syscall_sem_post(handle: u64) -> syscall::SyscallResult {
    if handle==0 || handle>64 { return syscall_error(syscall::EINVAL); }
    let i=(handle-1) as usize;
    unsafe { if !*core::ptr::addr_of!(SC_SEMS_USED).cast::<bool>().add(i) { return syscall_error(syscall::EINVAL); }
        *core::ptr::addr_of_mut!(SC_SEMS).cast::<i32>().add(i)+=1; }
    syscall::SyscallResult::success(0)
}
fn syscall_sem_destroy(handle: u64) -> syscall::SyscallResult {
    if handle==0 || handle>64 { return syscall_error(syscall::EINVAL); }
    unsafe { *core::ptr::addr_of_mut!(SC_SEMS_USED).cast::<bool>().add((handle-1) as usize)=false; *core::ptr::addr_of_mut!(SC_SEMS).cast::<i32>().add((handle-1) as usize)=0; }
    syscall::SyscallResult::success(0)
}
fn syscall_create_condvar() -> syscall::SyscallResult {
    for i in 0..64 { unsafe { let p=core::ptr::addr_of_mut!(SC_CONDVARS).cast::<bool>().add(i); if !*p { *p=true; return syscall::SyscallResult::success(i as u64+1); } } }
    syscall_error(syscall::ENOSPC)
}
fn syscall_condvar_wait(cv_handle: u64, _mutex_handle: u64) -> syscall::SyscallResult {
    if cv_handle==0 || cv_handle>64 { return syscall_error(syscall::EINVAL); }
    unsafe { if !*core::ptr::addr_of!(SC_CONDVARS).cast::<bool>().add((cv_handle-1) as usize) { return syscall_error(syscall::EINVAL); } }
    syscall::SyscallResult::success(0)
}
fn syscall_condvar_signal(cv_handle: u64) -> syscall::SyscallResult {
    if cv_handle==0 || cv_handle>64 { return syscall_error(syscall::EINVAL); }
    unsafe { if !*core::ptr::addr_of!(SC_CONDVARS).cast::<bool>().add((cv_handle-1) as usize) { return syscall_error(syscall::EINVAL); } }
    syscall::SyscallResult::success(0)
}
fn syscall_condvar_broadcast(cv_handle: u64) -> syscall::SyscallResult { syscall_condvar_signal(cv_handle) }
fn syscall_futex_wait(_addr: u64, _expected: u64, _timeout_ms: u64) -> syscall::SyscallResult { syscall::SyscallResult::success(0) }
fn syscall_futex_wake(_addr: u64, count: u64) -> syscall::SyscallResult { syscall::SyscallResult::success(count) }
fn syscall_msgq_create(_capacity: u64) -> syscall::SyscallResult {
    for i in 0..16 { unsafe { let u=core::ptr::addr_of_mut!(SC_MSGQ_USED).cast::<bool>().add(i); if !*u { *u=true; *core::ptr::addr_of_mut!(SC_MSGQ_HEAD).cast::<usize>().add(i)=0; *core::ptr::addr_of_mut!(SC_MSGQ_TAIL).cast::<usize>().add(i)=0; *core::ptr::addr_of_mut!(SC_MSGQ_COUNT).cast::<usize>().add(i)=0; return syscall::SyscallResult::success(i as u64+1); } } }
    syscall_error(syscall::ENOSPC)
}
fn syscall_msgq_send(handle: u64, buf_ptr: u64, buf_len: u64) -> syscall::SyscallResult {
    if handle==0 || handle>16 { return syscall_error(syscall::EINVAL); }
    let i=(handle-1) as usize;
    unsafe { if !*core::ptr::addr_of!(SC_MSGQ_USED).cast::<bool>().add(i) { return syscall_error(syscall::EINVAL); } }
    let count=unsafe{*core::ptr::addr_of!(SC_MSGQ_COUNT).cast::<usize>().add(i)};
    if count>=8 { return syscall_error(syscall::ENOSPC); }
    let src = match sc_read_user(buf_ptr, buf_len) { Ok(s)=>s, Err(e)=>return syscall_error(e) };
    let n=core::cmp::min(src.len(),256);
    unsafe {
        let tail=*core::ptr::addr_of!(SC_MSGQ_TAIL).cast::<usize>().add(i);
        let slot=core::ptr::addr_of_mut!(SC_MSGQ).cast::<[[u8;256];8]>().add(i);
        core::ptr::write_bytes((*slot)[tail].as_mut_ptr(),0,256);
        core::ptr::copy_nonoverlapping(src.as_ptr(), (*slot)[tail].as_mut_ptr(), n);
        *core::ptr::addr_of_mut!(SC_MSGQ_LEN).cast::<[usize;8]>().add(i).cast::<usize>().add(tail)=n;
        *core::ptr::addr_of_mut!(SC_MSGQ_TAIL).cast::<usize>().add(i)=(tail+1)%8;
        *core::ptr::addr_of_mut!(SC_MSGQ_COUNT).cast::<usize>().add(i)=count+1;
    }
    syscall::SyscallResult::success(n as u64)
}
fn syscall_msgq_recv(handle: u64, buf_ptr: u64, buf_len: u64) -> syscall::SyscallResult {
    if handle==0 || handle>16 { return syscall_error(syscall::EINVAL); }
    let i=(handle-1) as usize;
    unsafe { if !*core::ptr::addr_of!(SC_MSGQ_USED).cast::<bool>().add(i) { return syscall_error(syscall::EINVAL); } }
    let count=unsafe{*core::ptr::addr_of!(SC_MSGQ_COUNT).cast::<usize>().add(i)};
    if count==0 { return syscall_error(syscall::EAGAIN); }
    unsafe {
        let head=*core::ptr::addr_of!(SC_MSGQ_HEAD).cast::<usize>().add(i);
        let slot=core::ptr::addr_of!(SC_MSGQ).cast::<[[u8;256];8]>().add(i);
        let n=*core::ptr::addr_of!(SC_MSGQ_LEN).cast::<[usize;8]>().add(i).cast::<usize>().add(head);
        let slice=core::slice::from_raw_parts((*slot)[head].as_ptr(), n);
        let r = sc_copy_to_user(buf_ptr, buf_len, slice);
        *core::ptr::addr_of_mut!(SC_MSGQ_HEAD).cast::<usize>().add(i)=(head+1)%8;
        *core::ptr::addr_of_mut!(SC_MSGQ_COUNT).cast::<usize>().add(i)=count-1;
        match r { Ok(v)=>syscall::SyscallResult::success(v), Err(e)=>syscall_error(e) }
    }
}
fn syscall_msgq_destroy(handle: u64) -> syscall::SyscallResult {
    if handle==0 || handle>16 { return syscall_error(syscall::EINVAL); }
    unsafe { *core::ptr::addr_of_mut!(SC_MSGQ_USED).cast::<bool>().add((handle-1) as usize)=false; *core::ptr::addr_of_mut!(SC_MSGQ_COUNT).cast::<usize>().add((handle-1) as usize)=0; }
    syscall::SyscallResult::success(0)
}
fn syscall_eventfd_create(initial: u64) -> syscall::SyscallResult {
    for i in 0..64 { unsafe { let u=core::ptr::addr_of_mut!(SC_EVENTFD_USED).cast::<bool>().add(i); if !*u { *u=true; *core::ptr::addr_of_mut!(SC_EVENTFD).cast::<u64>().add(i)=initial; return syscall::SyscallResult::success(i as u64+1); } } }
    syscall_error(syscall::ENOSPC)
}
fn syscall_eventfd_read(handle: u64) -> syscall::SyscallResult {
    if handle==0 || handle>64 { return syscall_error(syscall::EINVAL); }
    let i=(handle-1) as usize;
    unsafe { if !*core::ptr::addr_of!(SC_EVENTFD_USED).cast::<bool>().add(i) { return syscall_error(syscall::EINVAL); }
        let v=*core::ptr::addr_of_mut!(SC_EVENTFD).cast::<u64>().add(i); *core::ptr::addr_of_mut!(SC_EVENTFD).cast::<u64>().add(i)=0; syscall::SyscallResult::success(v) }
}
fn syscall_eventfd_write(handle: u64, value: u64) -> syscall::SyscallResult {
    if handle==0 || handle>64 { return syscall_error(syscall::EINVAL); }
    let i=(handle-1) as usize;
    unsafe { if !*core::ptr::addr_of!(SC_EVENTFD_USED).cast::<bool>().add(i) { return syscall_error(syscall::EINVAL); }
        *core::ptr::addr_of_mut!(SC_EVENTFD).cast::<u64>().add(i)=(*core::ptr::addr_of!(SC_EVENTFD).cast::<u64>().add(i)).saturating_add(value); }
    syscall::SyscallResult::success(0)
}
fn syscall_get_os_name(buf_ptr: u64, buf_len: u64) -> syscall::SyscallResult { match sc_copy_cstr_to_user(buf_ptr,buf_len,b"AlphaOS") { Ok(n)=>syscall::SyscallResult::success(n), Err(e)=>syscall_error(e)} }
fn syscall_get_os_version() -> syscall::SyscallResult { syscall::SyscallResult::success(((syscall::SYSCALL_ABI_MAJOR as u64)<<16)|(syscall::SYSCALL_ABI_MINOR as u64)) }
fn syscall_get_hostname(buf_ptr: u64, buf_len: u64) -> syscall::SyscallResult { syscall_get_system_name(buf_ptr, buf_len) }
fn syscall_set_hostname(buf_ptr: u64, buf_len: u64) -> syscall::SyscallResult { syscall_set_system_name(buf_ptr, buf_len) }
fn syscall_get_kernel_version(buf_ptr: u64, buf_len: u64) -> syscall::SyscallResult { match sc_copy_cstr_to_user(buf_ptr,buf_len,b"0.3.0-freestanding") { Ok(n)=>syscall::SyscallResult::success(n), Err(e)=>syscall_error(e)} }
fn syscall_get_arch() -> syscall::SyscallResult { syscall::SyscallResult::success(0x8664) }
fn syscall_get_cpu_features(buf_ptr: u64) -> syscall::SyscallResult {
    #[repr(C)] struct F { arch: u64, bits: u64, has_sse: u64, has_apic: u64 }
    let f=F{arch:0x8664,bits:64,has_sse:1,has_apic:1};
    let bytes=unsafe{core::slice::from_raw_parts((&f as *const F).cast::<u8>(), core::mem::size_of::<F>())};
    match sc_copy_to_user(buf_ptr, bytes.len() as u64, bytes) { Ok(_)=>syscall::SyscallResult::success(0), Err(e)=>syscall_error(e) }
}
fn syscall_get_load_avg(buf_ptr: u64) -> syscall::SyscallResult {
    #[repr(C)] struct L { l1:u64,l5:u64,l15:u64,proc_count:u64 }
    let mut procs=1u64;
    for i in 0..MAX_SPAWNED { unsafe { if SPAWNED[i].used && !SPAWNED[i].exited { procs+=1; } } }
    let l=L{l1:procs,l5:procs,l15:procs,proc_count:procs};
    let bytes=unsafe{core::slice::from_raw_parts((&l as *const L).cast::<u8>(), core::mem::size_of::<L>())};
    match sc_copy_to_user(buf_ptr, bytes.len() as u64, bytes) { Ok(_)=>syscall::SyscallResult::success(0), Err(e)=>syscall_error(e) }
}
fn syscall_sysinfo(buf_ptr: u64) -> syscall::SyscallResult { get_system_info(0, buf_ptr, 4096) }
fn syscall_console_write(buf_ptr: u64, buf_len: u64) -> syscall::SyscallResult { write_console(1, buf_ptr, buf_len) }
fn syscall_console_read(buf_ptr: u64, buf_len: u64) -> syscall::SyscallResult { read_console(0, buf_ptr, buf_len) }
fn syscall_console_clear() -> syscall::SyscallResult {
    let console = unsafe { &mut *SYSCALL_CONSOLE };
    clear_screen(console.address, console.width, console.height, console.pitch, console.pixel_format);
    console.cursor_y = Console::TOP;
    console.cursor_x = Console::LEFT;
    syscall::SyscallResult::success(0)
}
fn syscall_console_set_color(_fg: u64, _bg: u64) -> syscall::SyscallResult { syscall::SyscallResult::success(0) }
fn syscall_console_get_cursor(x_ptr: u64, y_ptr: u64) -> syscall::SyscallResult {
    let console = unsafe { &*SYSCALL_CONSOLE };
    let _=sc_write_u32(x_ptr, console.cursor_x as u32);
    let _=sc_write_u32(y_ptr, console.cursor_y as u32);
    syscall::SyscallResult::success(0)
}
fn syscall_console_set_cursor(_x: u64, _y: u64) -> syscall::SyscallResult { syscall::SyscallResult::success(0) }
fn syscall_debug_write(buf_ptr: u64, buf_len: u64) -> syscall::SyscallResult { syscall_debug_log(buf_ptr, buf_len) }
fn syscall_debug_read(buf_ptr: u64, buf_len: u64) -> syscall::SyscallResult { syscall_get_kernel_log(buf_ptr, buf_len) }
fn syscall_get_last_error() -> syscall::SyscallResult { syscall::SyscallResult::success(unsafe { *core::ptr::addr_of!(SC_LAST_ERROR) }) }

fn sc_path_exists(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    let path = match user_read_path(arg0, arg1) {
        Ok(path) => path,
        Err(error) => return syscall_error(error),
    };
    let resolved = resolve_path(path);
    let length = resolved_len(&resolved);
    if length == 1 && resolved[0] == b'/' {
        return syscall::SyscallResult::success(1);
    }
    match ntfs_metadata_for_path(&resolved[..length]) {
        Ok(Some(_)) => syscall::SyscallResult::success(1),
        Ok(None) if ntfs::is_mounted() => syscall::SyscallResult::success(0),
        Ok(None) => syscall::SyscallResult::success(if find_fs(&resolved, length).is_some() {
            1
        } else {
            0
        }),
        Err(syscall::ENOENT) => syscall::SyscallResult::success(0),
        Err(error) => syscall_error(error),
    }
}

fn sc_path_is_dir(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    let path = match user_read_path(arg0, arg1) {
        Ok(path) => path,
        Err(error) => return syscall_error(error),
    };
    let resolved = resolve_path(path);
    let length = resolved_len(&resolved);
    if length == 1 && resolved[0] == b'/' {
        return syscall::SyscallResult::success(1);
    }
    match ntfs_metadata_for_path(&resolved[..length]) {
        Ok(Some((_, is_dir))) => syscall::SyscallResult::success(if is_dir { 1 } else { 0 }),
        Ok(None) if ntfs::is_mounted() => syscall::SyscallResult::success(0),
        Ok(None) => match find_fs(&resolved, length) {
            Some(index) => with_fs(|fs| {
                syscall::SyscallResult::success(if fs[index].is_dir { 1 } else { 0 })
            }),
            None => syscall::SyscallResult::success(0),
        },
        Err(syscall::ENOENT) => syscall::SyscallResult::success(0),
        Err(error) => syscall_error(error),
    }
}

fn sc_path_is_file(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    let path = match user_read_path(arg0, arg1) {
        Ok(path) => path,
        Err(error) => return syscall_error(error),
    };
    let resolved = resolve_path(path);
    let length = resolved_len(&resolved);
    match ntfs_metadata_for_path(&resolved[..length]) {
        Ok(Some((_, is_dir))) => syscall::SyscallResult::success(if is_dir { 0 } else { 1 }),
        Ok(None) if ntfs::is_mounted() => syscall::SyscallResult::success(0),
        Ok(None) => match find_fs(&resolved, length) {
            Some(index) => with_fs(|fs| {
                syscall::SyscallResult::success(if fs[index].is_dir { 0 } else { 1 })
            }),
            None => syscall::SyscallResult::success(0),
        },
        Err(syscall::ENOENT) => syscall::SyscallResult::success(0),
        Err(error) => syscall_error(error),
    }
}

fn sc_file_size_path(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    let p=match user_read_path(arg0,arg1){Ok(p)=>p,Err(e)=>return syscall_error(e)};
    let r=resolve_path(p); let l=resolved_len(&r);
    match ntfs_metadata_for_path(&r[..l]) {
        Ok(Some((_, true))) => return syscall_error(syscall::EINVAL),
        Ok(Some((size, false))) => return syscall::SyscallResult::success(size),
        Ok(None) if ntfs::is_mounted() => return syscall_error(syscall::ENOENT),
        Ok(None) => {}
        Err(error) => return syscall_error(error),
    }
    match find_fs(&r,l){Some(i)=>with_fs(|fs| if fs[i].is_dir{syscall_error(syscall::EINVAL)}else{syscall::SyscallResult::success(fs[i].size as u64)}),None=>syscall_error(syscall::ENOENT)}
}

fn sc_file_delete_path(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_unlink(arg0,arg1)
}

fn sc_file_rename_path(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> syscall::SyscallResult {
    syscall_rename(arg0,arg1,arg2,arg3)
}

fn sc_dir_create(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_mkdir(arg0,arg1)
}

fn sc_dir_remove(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_rmdir(arg0,arg1)
}

fn sc_file_open_read(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    sys_open(arg0,arg1,0,0)
}

fn sc_file_open_write(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    sys_open(arg0,arg1,1,0)
}

fn sc_file_close_handle(arg0: u64) -> syscall::SyscallResult {
    close_handle(arg0)
}

fn sc_file_read_handle(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    sys_file_read(arg0,arg1,arg2)
}

fn sc_file_write_handle(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    sys_file_write(arg0,arg1,arg2)
}

fn sc_file_seek_handle(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    sys_seek(arg0,arg1,arg2)
}

fn sc_file_tell(arg0: u64) -> syscall::SyscallResult {
    let Some(slot)=file_handle_slot(arg0) else {return syscall_error(syscall::EBADF)}; syscall::SyscallResult::success(unsafe{OPEN_FILES[slot].offset as u64})
}

fn sc_file_eof(arg0: u64) -> syscall::SyscallResult {
    let Some(slot)=file_handle_slot(arg0) else {return syscall_error(syscall::EBADF)};
    let open_file=unsafe{OPEN_FILES[slot]};
    let size=if open_file.is_ntfs {
        let path=match core::str::from_utf8(&open_file.path[..open_file.path_len]) {
            Ok(path)=>path,
            Err(_)=>return syscall_error(syscall::EINVAL),
        };
        match ntfs::metadata(path) {
            Ok((size,_))=>size,
            Err(error)=>return syscall_error(ntfs_errno(error)),
        }
    } else {
        let fi=open_file.fs_index;
        with_fs(|fs| if fi<MAX_FS_FILES {fs[fi].size as u64}else{0})
    };
    syscall::SyscallResult::success(if open_file.offset as u64>=size{1}else{0})
}

fn sc_file_flush(arg0: u64) -> syscall::SyscallResult {
    syscall_fsync(arg0)
}

fn sc_file_set_size(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_truncate_handle(arg0,arg1)
}

fn sc_file_get_attr(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall_file_stat_path(arg0,arg1,arg2)
}

fn sc_file_set_attr(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall_chmod(arg0,arg1,arg2)
}

fn sc_dir_open(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    sys_open(arg0,arg1,0,0)
}

fn sc_dir_read(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    sys_readdir(arg0,arg1)
}

fn sc_dir_close(arg0: u64) -> syscall::SyscallResult {
    close_handle(arg0)
}

fn sc_path_join(arg0: u64, arg1: u64, arg2: u64, arg3: u64, arg4: u64) -> syscall::SyscallResult {
    let base=match sc_read_user(arg0,arg1){Ok(s)=>s,Err(e)=>return syscall_error(e)}; let name=match sc_read_user(arg2,arg3){Ok(s)=>s,Err(e)=>return syscall_error(e)}; let mut tmp=[0u8;256]; let mut n=0usize; for &b in base.iter().take(200){tmp[n]=b;n+=1;} if n==0||tmp[n-1]!=b"/"[0]{if n<255{tmp[n]=b"/"[0];n+=1;}} for &b in name.iter().take(255-n){tmp[n]=b;n+=1;} match sc_copy_cstr_to_user(arg4,256,&tmp[..n]){Ok(v)=>syscall::SyscallResult::success(v),Err(e)=>syscall_error(e)}
}

fn sc_path_basename(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> syscall::SyscallResult {
    let p=match sc_read_user(arg0,arg1){Ok(s)=>s,Err(e)=>return syscall_error(e)}; let mut start=0; for (i,&b) in p.iter().enumerate(){if b==b'/'{start=i+1;}} match sc_copy_cstr_to_user(arg2,arg3,&p[start..]){Ok(v)=>syscall::SyscallResult::success(v),Err(e)=>syscall_error(e)}
}

fn sc_path_dirname(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> syscall::SyscallResult {
    let p=match sc_read_user(arg0,arg1){Ok(s)=>s,Err(e)=>return syscall_error(e)}; let mut end=0; for (i,&b) in p.iter().enumerate(){if b==b'/'{end=i;}} if end==0{end=1;} match sc_copy_cstr_to_user(arg2,arg3,&p[..end]){Ok(v)=>syscall::SyscallResult::success(v),Err(e)=>syscall_error(e)}
}

fn sc_file_read_all(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> syscall::SyscallResult {
    let p=match user_read_path(arg0,arg1){Ok(p)=>p,Err(e)=>return syscall_error(e)};
    let r=resolve_path(p); let l=resolved_len(&r);
    match ntfs_metadata_for_path(&r[..l]) {
        Ok(Some((_, true))) => return syscall_error(syscall::EINVAL),
        Ok(Some((size, false))) => {
            let path = match core::str::from_utf8(&r[..l]) {
                Ok(path) => path,
                Err(_) => return syscall_error(syscall::EINVAL),
            };
            let total = match usize::try_from(size.min(arg3)) {
                Ok(total) => total,
                Err(_) => return syscall_error(syscall::EINVAL),
            };
            let mut offset = 0usize;
            let mut tmp = [0u8; 4096];
            while offset < total {
                let chunk_len = (total - offset).min(tmp.len());
                let (read, _) = match ntfs::read_at(path, offset as u64, &mut tmp[..chunk_len]) {
                    Ok(result) => result,
                    Err(error) => return syscall_error(ntfs_errno(error)),
                };
                if read == 0 || read > chunk_len {
                    return syscall_error(syscall::EIO);
                }
                let Some(destination) = arg2.checked_add(offset as u64) else {
                    return syscall_error(syscall::EFAULT);
                };
                match sc_copy_to_user(destination, (total - offset) as u64, &tmp[..read]) {
                    Ok(copied) if copied == read as u64 => {}
                    Ok(_) => return syscall_error(syscall::EIO),
                    Err(error) => return syscall_error(error),
                }
                offset += read;
            }
            return syscall::SyscallResult::success(offset as u64);
        }
        Ok(None) if ntfs::is_mounted() => return syscall_error(syscall::ENOENT),
        Ok(None) => {}
        Err(error) => return syscall_error(error),
    }
    let idx=match find_fs(&r,l){Some(i)=>i,None=>return syscall_error(syscall::ENOENT)};
    let (is_dir,size)=with_fs(|fs|(fs[idx].is_dir,fs[idx].size));
    if is_dir{return syscall_error(syscall::EINVAL);}
    let mut tmp=[0u8;MAX_FILE_SIZE];
    with_fs(|fs|{tmp[..size].copy_from_slice(&fs[idx].data[..size]);});
    match sc_copy_to_user(arg2,arg3,&tmp[..size]){Ok(n)=>syscall::SyscallResult::success(n),Err(e)=>syscall_error(e)}
}

fn sc_file_write_all(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> syscall::SyscallResult {
    if let Some(error) = reject_ntfs_mutation() { return error; }
    let p=match user_read_path(arg0,arg1){Ok(p)=>p,Err(e)=>return syscall_error(e)}; let src=match sc_read_user(arg2,arg3){Ok(s)=>s,Err(e)=>return syscall_error(e)}; let r=resolve_path(p); let l=resolved_len(&r); let n=core::cmp::min(src.len(),MAX_FILE_SIZE); if let Some(idx)=find_fs(&r,l){ with_fs(|fs|{ if fs[idx].is_dir{return;} fs[idx].data[..n].copy_from_slice(&src[..n]); for b in &mut fs[idx].data[n..fs[idx].size]{*b=0;} fs[idx].size=n; }); return syscall::SyscallResult::success(n as u64);} with_fs(|fs|{ for i in 0..MAX_FS_FILES{ if !fs[i].used{ fs[i].used=true; fs[i].is_dir=false; let nlm=core::cmp::min(l,64); fs[i].name=[0;64]; fs[i].name[..nlm].copy_from_slice(&r[..nlm]); fs[i].name_len=nlm; fs[i].size=n; fs[i].data[..n].copy_from_slice(&src[..n]); return syscall::SyscallResult::success(n as u64);} } syscall_error(syscall::ENOSPC) })
}

fn sc_file_append(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> syscall::SyscallResult {
    if let Some(error) = reject_ntfs_mutation() { return error; }
    let p=match user_read_path(arg0,arg1){Ok(p)=>p,Err(e)=>return syscall_error(e)}; let src=match sc_read_user(arg2,arg3){Ok(s)=>s,Err(e)=>return syscall_error(e)}; let r=resolve_path(p); let l=resolved_len(&r); let idx=match find_fs(&r,l){Some(i)=>i,None=>return syscall_error(syscall::ENOENT)}; with_fs(|fs|{ if fs[idx].is_dir{return syscall_error(syscall::EINVAL);} let can=core::cmp::min(src.len(), MAX_FILE_SIZE.saturating_sub(fs[idx].size)); let off=fs[idx].size; fs[idx].data[off..off+can].copy_from_slice(&src[..can]); fs[idx].size+=can; syscall::SyscallResult::success(can as u64) })
}

fn sc_file_copy_path(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> syscall::SyscallResult {
    syscall_copy_file(arg0,arg1,arg2,arg3)
}

fn sc_file_move_path(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> syscall::SyscallResult {
    let r=syscall_copy_file(arg0,arg1,arg2,arg3); if r.error!=0 {return r;} syscall_unlink(arg0,arg1)
}

fn sc_dir_list_count(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    let p=match user_read_path(arg0,arg1){Ok(p)=>p,Err(e)=>return syscall_error(e)};
    let r=resolve_path(p); let l=resolved_len(&r);
    if let Some((_, is_dir)) = match ntfs_metadata_for_path(&r[..l]) {
        Ok(metadata) => metadata,
        Err(error) => return syscall_error(error),
    } {
        if !is_dir { return syscall_error(syscall::ENOTDIR); }
        let path = match core::str::from_utf8(&r[..l]) {
            Ok(path) => path,
            Err(_) => return syscall_error(syscall::EINVAL),
        };
        return match ntfs::directory_count(path) {
            Ok(count) => syscall::SyscallResult::success(count as u64),
            Err(error) => syscall_error(ntfs_errno(error)),
        };
    }
    if ntfs::is_mounted() {
        return syscall_error(syscall::ENOENT);
    }
    let mut c=0u64; with_fs(|fs|{ for i in 0..MAX_FS_FILES{ if !fs[i].used{continue;} if l==1 && r[0]==b'/'{ if fs[i].name_len>0{c+=1;} continue;} if fs[i].name_len>l+1 && fs[i].name[..l]==r[..l] && fs[i].name[l]==b'/'{ let rest=&fs[i].name[l+1..fs[i].name_len]; if !rest.iter().any(|&b|b==b'/'){c+=1;} } } }); syscall::SyscallResult::success(c)
}

fn sc_fs_free_space() -> syscall::SyscallResult {
    if ntfs::is_mounted() {
        return syscall_error(syscall::ENOTSUP);
    }
    let mut used=0u64; with_fs(|fs|{ for i in 0..MAX_FS_FILES{ if fs[i].used{used+=fs[i].size as u64;} } }); syscall::SyscallResult::success((MAX_FS_FILES as u64 * MAX_FILE_SIZE as u64).saturating_sub(used))
}

fn sc_fs_total_space() -> syscall::SyscallResult {
    if ntfs::is_mounted() {
        return syscall_error(syscall::ENOTSUP);
    }
    syscall::SyscallResult::success(MAX_FS_FILES as u64 * MAX_FILE_SIZE as u64)
}

fn sc_fs_file_count() -> syscall::SyscallResult {
    if ntfs::is_mounted() {
        return syscall_error(syscall::ENOTSUP);
    }
    let mut c=0u64; with_fs(|fs|{ for i in 0..MAX_FS_FILES{ if fs[i].used{c+=1;} } }); syscall::SyscallResult::success(c)
}

fn sc_path_normalize(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> syscall::SyscallResult {
    let p=match user_read_path(arg0,arg1){Ok(p)=>p,Err(e)=>return syscall_error(e)}; let r=resolve_path(p); let l=resolved_len(&r); match sc_copy_cstr_to_user(arg2,arg3,&r[..l]){Ok(v)=>syscall::SyscallResult::success(v),Err(e)=>syscall_error(e)}
}

fn sc_file_touch(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    if let Some(error) = reject_ntfs_mutation() {
        return error;
    }
    let p=match user_read_path(arg0,arg1){Ok(p)=>p,Err(e)=>return syscall_error(e)}; let r=resolve_path(p); let l=resolved_len(&r); if find_fs(&r,l).is_some(){ return syscall::SyscallResult::success(0);} with_fs(|fs|{ for i in 0..MAX_FS_FILES{ if !fs[i].used{ fs[i].used=true; fs[i].is_dir=false; fs[i].size=0; let nlm=core::cmp::min(l,64); fs[i].name=[0;64]; fs[i].name[..nlm].copy_from_slice(&r[..nlm]); fs[i].name_len=nlm; return syscall::SyscallResult::success(0);} } syscall_error(syscall::ENOSPC) })
}

fn sc_get_fd_flags(arg0: u64) -> syscall::SyscallResult {
    syscall_fcntl(arg0, syscall::FCNTL_GETFL as u64, 0)
}

fn sc_set_fd_flags(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_fcntl(arg0, syscall::FCNTL_SETFL as u64, arg1)
}

fn sc_file_dup_handle(arg0: u64) -> syscall::SyscallResult {
    syscall_dup(arg0)
}

fn sc_process_spawn(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> syscall::SyscallResult {
    sys_spawn(arg0,arg1,arg2,arg3)
}

fn sc_process_exit(arg0: u64) -> syscall::SyscallResult {
    sys_exit(arg0)
}

fn sc_process_wait(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    sys_wait(arg0,arg1,arg2)
}

fn sc_process_get_pid() -> syscall::SyscallResult {
    syscall::SyscallResult::success(1)
}

fn sc_process_get_ppid() -> syscall::SyscallResult {
    syscall::SyscallResult::success(0)
}

fn sc_process_kill(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_kill_process(arg0,arg1)
}

fn sc_process_list(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_list_processes(arg0,arg1.saturating_mul(4))
}

fn sc_process_info(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_get_process_info(arg0,arg1)
}

fn sc_process_name(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall_get_proc_name(arg0,arg1,arg2)
}

fn sc_process_set_name(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_set_process_name(arg0,arg1)
}

fn sc_process_exists_pid(arg0: u64) -> syscall::SyscallResult {
    syscall_process_exists(arg0)
}

fn sc_process_get_state(arg0: u64) -> syscall::SyscallResult {
    if arg0==0||arg0==1{return syscall::SyscallResult::success(1);} for i in 0..MAX_SPAWNED{unsafe{ if SPAWNED[i].used && SPAWNED[i].pid as u64==arg0 { return syscall::SyscallResult::success(if SPAWNED[i].exited{2}else{1}); } }} syscall_error(syscall::ESRCH)
}

fn sc_process_get_exit(arg0: u64) -> syscall::SyscallResult {
    syscall_get_exit_code(arg0)
}

fn sc_process_current_name(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_get_proc_name(1,arg0,arg1)
}

fn sc_process_argc() -> syscall::SyscallResult {
    syscall_get_arg_count()
}

fn sc_process_argv(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall_get_arg(arg0,arg1,arg2)
}

fn sc_process_get_env(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> syscall::SyscallResult {
    syscall_get_env(arg0,arg1,arg2,arg3)
}

fn sc_process_set_env(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> syscall::SyscallResult {
    syscall_set_env(arg0,arg1,arg2,arg3)
}

fn sc_thread_get_tid() -> syscall::SyscallResult {
    syscall::SyscallResult::success(1)
}

fn sc_thread_yield() -> syscall::SyscallResult {
    syscall_sched_yield()
}

fn sc_thread_sleep_ms(arg0: u64) -> syscall::SyscallResult {
    syscall_sleep_ms(arg0)
}

fn sc_thread_set_name(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall_set_thread_name(arg0,arg1,arg2)
}

fn sc_thread_get_name(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall_get_thread_name(arg0,arg1,arg2)
}

fn sc_thread_set_priority(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_set_thread_priority(arg0,arg1)
}

fn sc_thread_get_priority(arg0: u64) -> syscall::SyscallResult {
    syscall_get_thread_priority(arg0)
}

fn sc_proc_get_uid() -> syscall::SyscallResult {
    syscall_get_uid()
}

fn sc_proc_set_uid(arg0: u64) -> syscall::SyscallResult {
    syscall_set_uid(arg0)
}

fn sc_proc_get_gid() -> syscall::SyscallResult {
    syscall_get_gid()
}

fn sc_proc_set_gid(arg0: u64) -> syscall::SyscallResult {
    syscall_set_gid(arg0)
}

fn sc_proc_times(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_get_process_times(arg0,arg1)
}

fn sc_proc_get_cwd(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_getcwd(arg0,arg1)
}

fn sc_proc_set_cwd(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_setcwd(arg0,arg1)
}

fn sc_proc_exec(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> syscall::SyscallResult {
    syscall_exec(arg0,arg1,arg2,arg3)
}

fn sc_proc_fork() -> syscall::SyscallResult {
    syscall_fork()
}

fn sc_proc_waitpid(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall_waitpid(arg0,arg1,arg2)
}

fn sc_proc_is_alive(arg0: u64) -> syscall::SyscallResult {
    if arg0==0||arg0==1{return syscall::SyscallResult::success(1);} for i in 0..MAX_SPAWNED{unsafe{ if SPAWNED[i].used && SPAWNED[i].pid as u64==arg0 { return syscall::SyscallResult::success(if SPAWNED[i].exited{0}else{1}); } }} syscall::SyscallResult::success(0)
}

fn sc_proc_signal(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_kill_process(arg0,arg1)
}

fn sc_proc_count() -> syscall::SyscallResult {
    let mut c=1u64; for i in 0..MAX_SPAWNED{unsafe{ if SPAWNED[i].used && !SPAWNED[i].exited{c+=1;} }} syscall::SyscallResult::success(c)
}

fn sc_proc_max() -> syscall::SyscallResult {
    syscall::SyscallResult::success(MAX_SPAWNED as u64)
}

fn sc_proc_self_status() -> syscall::SyscallResult {
    syscall::SyscallResult::success(1)
}

fn sc_mem_alloc(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    sys_heap_alloc(arg0,arg1)
}

fn sc_mem_free(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    sys_heap_free(arg0,arg1)
}

fn sc_mem_realloc(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    if arg0==0 { return sys_heap_alloc(arg2,8); } let r=sys_heap_alloc(arg2,8); if r.error!=0 {return r;} let n=core::cmp::min(arg1 as usize, arg2 as usize); if n>0 { if let Err(e)=validate_user_buffer(arg0,n as u64,false){return syscall_error(e);} if let Err(e)=validate_user_buffer(r.value,n as u64,true){return syscall_error(e);} unsafe{core::ptr::copy_nonoverlapping(arg0 as *const u8, r.value as *mut u8, n);} } let _=sys_heap_free(arg0,arg1); r
}

fn sc_mem_map(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall_memory_map(arg0,arg1,arg2)
}

fn sc_mem_unmap(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_memory_unmap(arg0,arg1)
}

fn sc_mem_protect(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall_memory_protect(arg0,arg1,arg2)
}

fn sc_mem_info(arg0: u64) -> syscall::SyscallResult {
    syscall_get_memory_info(arg0)
}

fn sc_mem_stats(arg0: u64) -> syscall::SyscallResult {
    syscall_memory_stats(arg0)
}

fn sc_mem_page_size() -> syscall::SyscallResult {
    syscall::SyscallResult::success(4096)
}

fn sc_mem_set(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall_memory_fill(arg0,arg1,arg2)
}

fn sc_mem_copy(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall_memory_copy(arg0,arg1,arg2)
}

fn sc_mem_compare(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall_memory_compare(arg0,arg1,arg2)
}

fn sc_mem_zero(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_memory_fill(arg0,0,arg1)
}

fn sc_mem_available() -> syscall::SyscallResult {
    syscall::SyscallResult::success(page_allocator_stats().2)
}

fn sc_mem_used() -> syscall::SyscallResult {
    syscall::SyscallResult::success(page_allocator_stats().1)
}

fn sc_mem_total() -> syscall::SyscallResult {
    syscall::SyscallResult::success(page_allocator_stats().0)
}

fn sc_heap_alloc_app(arg0: u64) -> syscall::SyscallResult {
    sys_heap_alloc(arg0,8)
}

fn sc_heap_free_app(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    sys_heap_free(arg0,arg1)
}

fn sc_heap_stats_app(arg0: u64) -> syscall::SyscallResult {
    syscall_heap_stats(arg0)
}

fn sc_mem_map_shared(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall_memory_map(arg0,arg1,arg2)
}

fn sc_mem_unmap_shared(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_memory_unmap(arg0,arg1)
}

fn sc_mem_flush(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    if arg1==0{return syscall::SyscallResult::success(0);} if let Err(e)=validate_user_buffer(arg0,arg1,false){return syscall_error(e);} syscall::SyscallResult::success(0)
}

fn sc_mem_lock(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    if arg1==0{return syscall::SyscallResult::success(0);} if let Err(e)=validate_user_buffer(arg0,arg1,false){return syscall_error(e);} syscall::SyscallResult::success(0)
}

fn sc_mem_unlock(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    if arg1==0{return syscall::SyscallResult::success(0);} if let Err(e)=validate_user_buffer(arg0,arg1,false){return syscall_error(e);} syscall::SyscallResult::success(0)
}

fn sc_mem_advise_app(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall_memory_advise(arg0,arg1,arg2)
}

fn sc_shm_create(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    shared_memory_create(arg0,arg1)
}

fn sc_mmap_anon(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    sys_heap_alloc(arg0,4096)
}

fn sc_munmap_anon(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    sys_heap_free(arg0,arg1)
}

fn sc_mem_read_u64(arg0: u64) -> syscall::SyscallResult {
    if let Err(e)=validate_user_buffer(arg0,8,false){return syscall_error(e);} syscall::SyscallResult::success(unsafe{core::ptr::read_unaligned(arg0 as *const u64)})
}

fn sc_mem_write_u64(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    if let Err(e)=validate_user_buffer(arg0,8,true){return syscall_error(e);} unsafe{core::ptr::write_unaligned(arg0 as *mut u64,arg1);} syscall::SyscallResult::success(0)
}

fn sc_mem_read_u32(arg0: u64) -> syscall::SyscallResult {
    if let Err(e)=validate_user_buffer(arg0,4,false){return syscall_error(e);} syscall::SyscallResult::success(unsafe{core::ptr::read_unaligned(arg0 as *const u32)} as u64)
}

fn sc_mem_write_u32(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    if let Err(e)=validate_user_buffer(arg0,4,true){return syscall_error(e);} unsafe{core::ptr::write_unaligned(arg0 as *mut u32,arg1 as u32);} syscall::SyscallResult::success(0)
}

fn sc_mem_swap(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    let n=arg2 as usize; if n==0{return syscall::SyscallResult::success(0);} if let Err(e)=validate_user_buffer(arg0,arg2,false){return syscall_error(e);} if let Err(e)=validate_user_buffer(arg1,arg2,false){return syscall_error(e);} if let Err(e)=validate_user_buffer(arg0,arg2,true){return syscall_error(e);} if let Err(e)=validate_user_buffer(arg1,arg2,true){return syscall_error(e);} let mut i=0; while i<n { unsafe{ let pa=(arg0 as *mut u8).add(i); let pb=(arg1 as *mut u8).add(i); let t=*pa; *pa=*pb; *pb=t; } i+=1; } syscall::SyscallResult::success(n as u64)
}

fn sc_mem_fill_pattern(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> syscall::SyscallResult {
    if arg3==0{return syscall::SyscallResult::success(0);} let pat=match sc_read_user(arg1,arg2){Ok(s)=>s,Err(e)=>return syscall_error(e)}; if pat.is_empty(){return syscall_error(syscall::EINVAL);} if let Err(e)=validate_user_buffer(arg0,arg3,true){return syscall_error(e);} let n=arg3 as usize; for i in 0..n { unsafe{ *((arg0 as *mut u8).add(i))=pat[i%pat.len()]; } } syscall::SyscallResult::success(arg3)
}

fn sc_mem_stats_ex(arg0: u64) -> syscall::SyscallResult {
    syscall_get_memory_info(arg0)
}

fn sc_heap_compact() -> syscall::SyscallResult {
    syscall::SyscallResult::success(0)
}

fn sc_mem_validate(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    match validate_user_buffer(arg0,arg1,false){Ok(())=>syscall::SyscallResult::success(1),Err(_)=>syscall::SyscallResult::success(0)}
}

fn sc_mem_dup(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    if arg1==0{return syscall::SyscallResult::success(0);} let r=sys_heap_alloc(arg1,8); if r.error!=0{return r;} if let Err(e)=validate_user_buffer(arg0,arg1,false){return syscall_error(e);} unsafe{core::ptr::copy_nonoverlapping(arg0 as *const u8, r.value as *mut u8, arg1 as usize);} syscall::SyscallResult::success(r.value)
}

fn sc_page_alloc(arg0: u64) -> syscall::SyscallResult {
    sys_heap_alloc(arg0.saturating_mul(4096),4096)
}

fn sc_page_free(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    sys_heap_free(arg0,arg1.saturating_mul(4096))
}

fn sc_time_now_sec() -> syscall::SyscallResult {
    syscall::SyscallResult::success(sc_ticks_ms()/1000)
}

fn sc_time_now_ms() -> syscall::SyscallResult {
    syscall::SyscallResult::success(sc_ticks_ms())
}

fn sc_time_now_ns() -> syscall::SyscallResult {
    syscall_uptime_ns()
}

fn sc_time_monotonic(arg0: u64) -> syscall::SyscallResult {
    syscall_clock_monotonic(arg0)
}

fn sc_time_realtime(arg0: u64) -> syscall::SyscallResult {
    syscall_clock_realtime(arg0)
}

fn sc_time_sleep_ns(arg0: u64) -> syscall::SyscallResult {
    sys_sleep(arg0)
}

fn sc_time_sleep_ms(arg0: u64) -> syscall::SyscallResult {
    syscall_sleep_ms(arg0)
}

fn sc_time_sleep_sec(arg0: u64) -> syscall::SyscallResult {
    syscall_sleep_ms(arg0.saturating_mul(1000))
}

fn sc_time_ticks() -> syscall::SyscallResult {
    syscall_get_ticks()
}

fn sc_time_ticks_per_sec() -> syscall::SyscallResult {
    syscall_ticks_per_second()
}

fn sc_time_uptime_ms() -> syscall::SyscallResult {
    syscall_get_uptime_ms()
}

fn sc_time_deadline(arg0: u64) -> syscall::SyscallResult {
    syscall_deadline_wait(arg0)
}

fn sc_timer_create(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_create_timer(arg0,arg1)
}

fn sc_timer_get(arg0: u64) -> syscall::SyscallResult {
    syscall_get_timer(arg0)
}

fn sc_timer_cancel(arg0: u64) -> syscall::SyscallResult {
    syscall_cancel_timer(arg0)
}

fn sc_timer_set_ms(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_set_timer_ms(arg0,arg1)
}

fn sc_timer_remaining(arg0: u64) -> syscall::SyscallResult {
    syscall_get_timer_ms(arg0)
}

fn sc_clock_get_res(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    let ts=syscall::TimeSpec{seconds:0,nanoseconds:1_000_000}; let bytes=unsafe{core::slice::from_raw_parts((&ts as *const syscall::TimeSpec).cast::<u8>(), core::mem::size_of::<syscall::TimeSpec>())}; match sc_copy_to_user(arg1,bytes.len() as u64,bytes){Ok(_)=>syscall::SyscallResult::success(0),Err(e)=>syscall_error(e)}
}

fn sc_alarm_set(arg0: u64) -> syscall::SyscallResult {
    syscall_alarm(arg0)
}

fn sc_alarm_cancel() -> syscall::SyscallResult {
    unsafe{*core::ptr::addr_of_mut!(SC_ALARM_MS)=0;} syscall::SyscallResult::success(0)
}

fn sc_ipc_mutex_create() -> syscall::SyscallResult {
    syscall_create_mutex()
}

fn sc_ipc_mutex_lock(arg0: u64) -> syscall::SyscallResult {
    syscall_lock_mutex(arg0)
}

fn sc_ipc_mutex_unlock(arg0: u64) -> syscall::SyscallResult {
    syscall_unlock_mutex(arg0)
}

fn sc_ipc_mutex_destroy(arg0: u64) -> syscall::SyscallResult {
    syscall_destroy_mutex(arg0)
}

fn sc_ipc_sem_create(arg0: u64) -> syscall::SyscallResult {
    syscall_create_sem(arg0)
}

fn sc_ipc_sem_wait(arg0: u64) -> syscall::SyscallResult {
    syscall_sem_wait(arg0)
}

fn sc_ipc_sem_post(arg0: u64) -> syscall::SyscallResult {
    syscall_sem_post(arg0)
}

fn sc_ipc_sem_destroy(arg0: u64) -> syscall::SyscallResult {
    syscall_sem_destroy(arg0)
}

fn sc_ipc_event_create(arg0: u64) -> syscall::SyscallResult {
    syscall_create_event(arg0)
}

fn sc_ipc_event_signal(arg0: u64) -> syscall::SyscallResult {
    syscall_signal_event(arg0)
}

fn sc_ipc_event_wait(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_wait_event(arg0,arg1)
}

fn sc_ipc_msg_create(arg0: u64) -> syscall::SyscallResult {
    syscall_msgq_create(arg0)
}

fn sc_ipc_msg_send(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall_msgq_send(arg0,arg1,arg2)
}

fn sc_ipc_msg_recv(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall_msgq_recv(arg0,arg1,arg2)
}

fn sc_ipc_msg_destroy(arg0: u64) -> syscall::SyscallResult {
    syscall_msgq_destroy(arg0)
}

fn sc_ipc_pipe_create(arg0: u64) -> syscall::SyscallResult {
    pipe_create(arg0)
}

fn sc_ipc_pipe_read(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    pipe_read(handle_slot(arg0),arg1,arg2 as usize)
}

fn sc_ipc_pipe_write(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    pipe_write(handle_slot(arg0),arg1,arg2 as usize)
}

fn sc_ipc_channel_create(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    channel_pair_create(arg0,arg1)
}

fn sc_ipc_channel_close(arg0: u64) -> syscall::SyscallResult {
    channel_close(arg0)
}

fn sc_net_socket_create(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    socket_create(arg0,arg1,arg2)
}

fn sc_net_socket_bind(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    socket_bind(arg0,arg1,arg2)
}

fn sc_net_socket_listen(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    socket_listen(arg0,arg1)
}

fn sc_net_socket_accept(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    socket_accept(arg0,arg1,arg2)
}

fn sc_net_socket_connect(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    socket_connect(arg0,arg1,arg2)
}

fn sc_net_socket_send(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> syscall::SyscallResult {
    syscall_error(syscall::ENOTSUP)
}

fn sc_net_socket_recv(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> syscall::SyscallResult {
    syscall_error(syscall::ENOTSUP)
}

fn sc_net_socket_close(arg0: u64) -> syscall::SyscallResult {
    close_handle(arg0)
}

fn sc_net_socket_shutdown(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_socket_shutdown(arg0,arg1)
}

fn sc_net_socket_pair(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall_socketpair(arg0,arg1,arg2)
}

fn sc_net_get_local_addr(_arg0: u64, _arg1: u64, _arg2: u64) -> syscall::SyscallResult {
    syscall_error(syscall::ENOTSUP)
}

fn sc_net_get_remote_addr(_arg0: u64, _arg1: u64, _arg2: u64) -> syscall::SyscallResult {
    syscall_error(syscall::ENOTSUP)
}

fn sc_net_set_nonblocking(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_fcntl(arg0, syscall::FCNTL_SETFL as u64, if arg1!=0{1}else{0})
}

fn sc_net_poll_socket(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    let mut pfd=syscall::PollFd{handle:arg0, events:arg1 as u16, revents:0}; let bytes=unsafe{core::slice::from_raw_parts_mut((&mut pfd as *mut syscall::PollFd).cast::<u8>(),core::mem::size_of::<syscall::PollFd>())}; let _=bytes; let r=syscall_poll((&pfd as *const syscall::PollFd) as u64,1,0); if r.error!=0{return r;} syscall::SyscallResult::success(pfd.revents as u64)
}

fn sc_net_get_hostname(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_get_hostname(arg0,arg1)
}

fn sc_net_set_hostname(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_set_hostname(arg0,arg1)
}

fn sc_net_resolve_local(_arg0: u64, _arg1: u64, _arg2: u64) -> syscall::SyscallResult {
    syscall_error(syscall::ENOTSUP)
}

fn sc_net_loopback_ping(arg0: u64) -> syscall::SyscallResult {
    syscall::SyscallResult::success(1)
}

fn sc_net_socket_stats(arg0: u64) -> syscall::SyscallResult {
    let mut used=0u64; for i in 0..MAX_SOCKETS{unsafe{ if SOCKETS[i].used{used+=1;} }} let mut buf=[0u8;8]; buf.copy_from_slice(&used.to_le_bytes()); match sc_copy_to_user(arg0,8,&buf){Ok(_)=>syscall::SyscallResult::success(used),Err(e)=>syscall_error(e)}
}

fn sc_net_if_count() -> syscall::SyscallResult {
    syscall::SyscallResult::success(1)
}

fn sc_sys_get_os_name(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_get_os_name(arg0,arg1)
}

fn sc_sys_get_os_version() -> syscall::SyscallResult {
    syscall_get_os_version()
}

fn sc_sys_get_kernel_ver(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_get_kernel_version(arg0,arg1)
}

fn sc_sys_get_arch() -> syscall::SyscallResult {
    syscall_get_arch()
}

fn sc_sys_get_cpu_count() -> syscall::SyscallResult {
    syscall_get_cpu_count()
}

fn sc_sys_get_cpu_features(arg0: u64) -> syscall::SyscallResult {
    syscall_get_cpu_features(arg0)
}

fn sc_sys_get_uptime() -> syscall::SyscallResult {
    syscall_get_uptime_ms()
}

fn sc_sys_get_load_avg(arg0: u64) -> syscall::SyscallResult {
    syscall_get_load_avg(arg0)
}

fn sc_sys_info_ex(arg0: u64) -> syscall::SyscallResult {
    syscall_sysinfo(arg0)
}

fn sc_sys_get_random(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_getrandom(arg0,arg1)
}

fn sc_sys_get_boot_info(arg0: u64) -> syscall::SyscallResult {
    syscall_get_boot_info(arg0)
}

fn sc_sys_get_console_size(arg0: u64) -> syscall::SyscallResult {
    syscall_get_console_size(arg0)
}

fn sc_sys_set_console_mode(arg0: u64) -> syscall::SyscallResult {
    syscall_set_console_mode(arg0)
}

fn sc_sys_reboot(arg0: u64) -> syscall::SyscallResult {
    reboot_system(arg0)
}

fn sc_sys_shutdown(arg0: u64) -> syscall::SyscallResult {
    reboot_system(arg0)
}

fn sc_sys_debug_log(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_debug_log(arg0,arg1)
}

fn sc_sys_get_kernel_log(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_get_kernel_log(arg0,arg1)
}

fn sc_sys_get_last_error() -> syscall::SyscallResult {
    syscall_get_last_error()
}

fn sc_sys_set_last_error(arg0: u64) -> syscall::SyscallResult {
    sc_set_last_error(arg0); syscall::SyscallResult::success(0)
}

fn sc_sys_get_abi() -> syscall::SyscallResult {
    syscall::SyscallResult::success((u64::from(syscall::SYSCALL_ABI_MAJOR)<<16)|u64::from(syscall::SYSCALL_ABI_MINOR))
}

fn sc_kmem_alloc(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    sys_heap_alloc(arg0,arg1)
}

fn sc_kmem_free(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    sys_heap_free(arg0,arg1)
}

fn sc_kmem_map(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    if arg0==0 {return sys_heap_alloc(arg1,4096);} syscall::SyscallResult::success(arg0)
}

fn sc_kmem_unmap(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    sys_heap_free(arg0,arg1)
}

fn sc_kmem_protect(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall_mprotect(arg0,arg1,arg2)
}

fn sc_kmem_query(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    let (managed_bytes, allocated_bytes, available_bytes) = page_allocator_stats();
    let info = syscall::MemoryInfo {
        managed_bytes,
        allocated_bytes,
        available_bytes,
    };
    let bytes = unsafe {
        core::slice::from_raw_parts(
            (&info as *const syscall::MemoryInfo).cast::<u8>(),
            core::mem::size_of::<syscall::MemoryInfo>(),
        )
    };
    match sc_copy_to_user(arg1, bytes.len() as u64, bytes) {
        Ok(_) => syscall::SyscallResult::success(0),
        Err(error) => syscall_error(error),
    }
}

fn sc_kmem_stats(arg0: u64) -> syscall::SyscallResult {
    syscall_get_memory_info(arg0)
}

fn sc_kmem_flush(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall::SyscallResult::success(0)
}

fn sc_kpage_alloc(arg0: u64) -> syscall::SyscallResult {
    sys_heap_alloc(arg0.saturating_mul(4096),4096)
}

fn sc_kpage_free(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    sys_heap_free(arg0,arg1.saturating_mul(4096))
}

fn sc_kpage_map(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall::SyscallResult::success(arg0)
}

fn sc_kpage_unmap(arg0: u64) -> syscall::SyscallResult {
    syscall::SyscallResult::success(0)
}

fn sc_kheap_info(arg0: u64) -> syscall::SyscallResult {
    syscall_heap_stats(arg0)
}

fn sc_kheap_compact() -> syscall::SyscallResult {
    syscall::SyscallResult::success(0)
}

fn sc_kmem_zero(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_memory_fill(arg0,0,arg1)
}

fn sc_kmem_copy(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall_memory_copy(arg0,arg1,arg2)
}

fn sc_kmem_compare(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall_memory_compare(arg0,arg1,arg2)
}

fn sc_kphys_alloc(arg0: u64) -> syscall::SyscallResult {
    sys_heap_alloc(arg0.saturating_mul(4096),4096)
}

fn sc_kphys_free(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    sys_heap_free(arg0,arg1.saturating_mul(4096))
}

fn sc_kmem_barrier() -> syscall::SyscallResult {
    unsafe{core::arch::asm!("mfence");} syscall::SyscallResult::success(0)
}

fn sc_ksched_yield() -> syscall::SyscallResult {
    syscall_sched_yield()
}

fn sc_ksched_set_priority(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_set_thread_priority(arg0,arg1)
}

fn sc_ksched_get_priority(arg0: u64) -> syscall::SyscallResult {
    syscall_get_thread_priority(arg0)
}

fn sc_kthread_create(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    let mut pid=0u64; for i in 0..MAX_SPAWNED{unsafe{ if !SPAWNED[i].used { SPAWNED[i].used=true; SPAWNED[i].exited=false; SPAWNED[i].exit_code=0; SPAWNED[i].pid=((i as u32)+2) as u64; pid=SPAWNED[i].pid; break; } }} if pid==0{return syscall_error(syscall::ENOSPC);} syscall::SyscallResult::success(pid)
}

fn sc_kthread_exit(arg0: u64) -> syscall::SyscallResult {
    sys_exit(arg0)
}

fn sc_kthread_join(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    sys_wait(arg0,arg1,0)
}

fn sc_kthread_sleep(arg0: u64) -> syscall::SyscallResult {
    syscall_sleep_ms(arg0)
}

fn sc_kthread_wake(arg0: u64) -> syscall::SyscallResult {
    syscall::SyscallResult::success(if arg0!=0{1}else{0})
}

fn sc_kprocess_create(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> syscall::SyscallResult {
    sys_spawn(arg0,arg1,arg2,arg3)
}

fn sc_kprocess_exit(arg0: u64) -> syscall::SyscallResult {
    sys_exit(arg0)
}

fn sc_kprocess_kill(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_kill_process(arg0,arg1)
}

fn sc_kprocess_wait(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    sys_wait(arg0,arg1,arg2)
}

fn sc_kprocess_info(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_get_process_info(arg0,arg1)
}

fn sc_kprocess_list(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_list_processes(arg0,arg1.saturating_mul(4))
}

fn sc_ktask_switch() -> syscall::SyscallResult {
    unsafe{core::arch::asm!("pause");} syscall::SyscallResult::success(0)
}

fn sc_kset_affinity(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall::SyscallResult::success(arg1)
}

fn sc_kget_affinity(arg0: u64) -> syscall::SyscallResult {
    syscall::SyscallResult::success(1)
}

fn sc_kcpu_id() -> syscall::SyscallResult {
    syscall::SyscallResult::success(0)
}

fn sc_kirq_disable() -> syscall::SyscallResult {
    syscall::SyscallResult::success(0)
}

fn sc_kirq_enable() -> syscall::SyscallResult {
    syscall::SyscallResult::success(0)
}

fn sc_kdev_list(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    device_list(arg0,arg1)
}

fn sc_kdev_open(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    device_open(arg0,arg1)
}

fn sc_kdev_close(arg0: u64) -> syscall::SyscallResult {
    close_handle(arg0)
}

fn sc_kdev_read(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    device_read(arg0,arg1,arg2)
}

fn sc_kdev_write(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    device_write(arg0,arg1,arg2)
}

fn sc_kdev_ioctl(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    syscall_ioctl(arg0,arg1,arg2)
}

fn sc_kdev_poll(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    let mut pfd=syscall::PollFd{handle:arg0,events:arg1 as u16,revents:0}; let r=syscall_poll((&pfd as *const syscall::PollFd) as u64,1,arg2); if r.error!=0{return r;} syscall::SyscallResult::success(pfd.revents as u64)
}

fn sc_kdev_mmap(arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> syscall::SyscallResult {
    sys_heap_alloc(arg2,4096)
}

fn sc_kdev_irq_register(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall::SyscallResult::success(arg0)
}

fn sc_kdev_irq_unregister(arg0: u64) -> syscall::SyscallResult {
    syscall::SyscallResult::success(0)
}

fn sc_kdev_dma_alloc(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    sys_heap_alloc(arg0,core::cmp::max(arg1,4096))
}

fn sc_kdev_dma_free(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    sys_heap_free(arg0,arg1)
}

fn sc_kio_port_read(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    let port=arg0 as u16; let v:u64 = match arg1 { 1=>{let mut x:u8; unsafe{core::arch::asm!("in al, dx", out("al") x, in("dx") port);} x as u64 }, 2=>{let mut x:u16; unsafe{core::arch::asm!("in ax, dx", out("ax") x, in("dx") port);} x as u64 }, 4=>{let mut x:u32; unsafe{core::arch::asm!("in eax, dx", out("eax") x, in("dx") port);} x as u64 }, _=>return syscall_error(syscall::EINVAL)}; syscall::SyscallResult::success(v)
}

fn sc_kio_port_write(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    let port=arg0 as u16; match arg1 { 1=>unsafe{core::arch::asm!("out dx, al", in("dx") port, in("al") arg2 as u8);}, 2=>unsafe{core::arch::asm!("out dx, ax", in("dx") port, in("ax") arg2 as u16);}, 4=>unsafe{core::arch::asm!("out dx, eax", in("dx") port, in("eax") arg2 as u32);}, _=>return syscall_error(syscall::EINVAL)} syscall::SyscallResult::success(0)
}

fn sc_kfb_get_info(arg0: u64) -> syscall::SyscallResult {
    let con=unsafe{&*SYSCALL_CONSOLE}; #[repr(C)] struct Fb{addr:u64,width:u32,height:u32,pitch:u32,fmt:u32} let fb=Fb{addr:con.address as u64,width:con.width as u32,height:con.height as u32,pitch:con.pitch as u32,fmt:0u32}; let b=unsafe{core::slice::from_raw_parts((&fb as *const Fb).cast::<u8>(),core::mem::size_of::<Fb>())}; match sc_copy_to_user(arg0,b.len() as u64,b){Ok(_)=>syscall::SyscallResult::success(0),Err(e)=>syscall_error(e)}
}

fn sc_kfb_put_pixel(arg0: u64, arg1: u64, arg2: u64, arg3: u64, arg4: u64) -> syscall::SyscallResult {
    let con=unsafe{&mut *SYSCALL_CONSOLE}; let x=arg0 as usize; let y=arg1 as usize; if x>=con.width||y>=con.height{return syscall_error(syscall::EINVAL);} { let offset=y*con.pitch + x*4; unsafe{ let p=con.address.add(offset); *p=arg4 as u8; *p.add(1)=arg3 as u8; *p.add(2)=arg2 as u8; *p.add(3)=0; } syscall::SyscallResult::success(0) }
}

fn sc_kfb_clear(arg0: u64, arg1: u64, arg2: u64) -> syscall::SyscallResult {
    let con=unsafe{&mut *SYSCALL_CONSOLE}; clear_screen(con.address,con.width,con.height,con.pitch,con.pixel_format); syscall::SyscallResult::success(0)
}

fn sc_kinput_poll(arg0: u64) -> syscall::SyscallResult {
    if let Some(ev)=input::dequeue_for(USER_INPUT_TARGET){ if arg0!=0 { let b=unsafe{core::slice::from_raw_parts((&ev as *const syscall::InputEvent).cast::<u8>(),core::mem::size_of::<syscall::InputEvent>())}; let _=sc_copy_to_user(arg0,b.len() as u64,b);} syscall::SyscallResult::success(1)} else {syscall::SyscallResult::success(0)}
}

fn sc_kinput_read(arg0: u64) -> syscall::SyscallResult {
    loop { if let Some(ev)=input::dequeue_for(USER_INPUT_TARGET){ if arg0!=0 { let b=unsafe{core::slice::from_raw_parts((&ev as *const syscall::InputEvent).cast::<u8>(),core::mem::size_of::<syscall::InputEvent>())}; let _=sc_copy_to_user(arg0,b.len() as u64,b);} return syscall::SyscallResult::success(1); } unsafe{core::arch::asm!("hlt");} }
}

fn sc_kconsole_write(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    write_console(1,arg0,arg1)
}

fn sc_ksec_get_uid() -> syscall::SyscallResult {
    syscall_get_uid()
}

fn sc_ksec_set_uid(arg0: u64) -> syscall::SyscallResult {
    syscall_set_uid(arg0)
}

fn sc_ksec_get_gid() -> syscall::SyscallResult {
    syscall_get_gid()
}

fn sc_ksec_set_gid(arg0: u64) -> syscall::SyscallResult {
    syscall_set_gid(arg0)
}

fn sc_ksec_drop_privs() -> syscall::SyscallResult {
    unsafe{*core::ptr::addr_of_mut!(SC_UID)=1000; *core::ptr::addr_of_mut!(SC_GID)=1000;} syscall::SyscallResult::success(0)
}

fn sc_ksec_get_caps() -> syscall::SyscallResult {
    syscall::SyscallResult::success(0xFFFF_FFFF)
}

fn sc_ksec_set_caps(arg0: u64) -> syscall::SyscallResult {
    syscall::SyscallResult::success(0)
}

fn sc_kobj_create(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall::SyscallResult::success(arg0.wrapping_add(1))
}

fn sc_kobj_close(arg0: u64) -> syscall::SyscallResult {
    close_handle(arg0)
}

fn sc_kobj_dup(arg0: u64) -> syscall::SyscallResult {
    syscall_dup(arg0)
}

fn sc_kobj_ref(arg0: u64) -> syscall::SyscallResult {
    syscall::SyscallResult::success(1)
}

fn sc_kobj_unref(arg0: u64) -> syscall::SyscallResult {
    syscall::SyscallResult::success(0)
}

fn sc_kobj_get_type(arg0: u64) -> syscall::SyscallResult {
    syscall::SyscallResult::success(handle_kind(arg0) as u64)
}

fn sc_ksignal_send(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_kill_process(arg0,arg1)
}

fn sc_ksignal_mask(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall::SyscallResult::success(0)
}

fn sc_ksignal_wait(arg0: u64) -> syscall::SyscallResult {
    sys_sleep(1_000_000); syscall::SyscallResult::success(0)
}

fn sc_kevent_create(arg0: u64) -> syscall::SyscallResult {
    syscall_create_event(arg0)
}

fn sc_kevent_signal(arg0: u64) -> syscall::SyscallResult {
    syscall_signal_event(arg0)
}

fn sc_kevent_wait(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_wait_event(arg0,arg1)
}

fn sc_kevent_reset(arg0: u64) -> syscall::SyscallResult {
    syscall::SyscallResult::success(0)
}

fn sc_kboot_get_info(arg0: u64) -> syscall::SyscallResult {
    syscall_get_boot_info(arg0)
}

fn sc_kboot_get_cmdline(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    match sc_copy_cstr_to_user(arg0,arg1,b"alphaos console=tty0"){Ok(n)=>syscall::SyscallResult::success(n),Err(e)=>syscall_error(e)}
}

fn sc_kboot_get_modules(arg0: u64) -> syscall::SyscallResult {
    syscall::SyscallResult::success(0)
}

fn sc_kdebug_log_write(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_debug_log(arg0,arg1)
}

fn sc_kdebug_log_read(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_get_kernel_log(arg0,arg1)
}

fn sc_kdebug_breakpoint() -> syscall::SyscallResult {
    unsafe{core::arch::asm!("int3");} syscall::SyscallResult::success(0)
}

fn sc_kdebug_dump_regs(arg0: u64) -> syscall::SyscallResult {
    syscall::SyscallResult::success(0)
}

fn sc_kdebug_trace(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    syscall_debug_log(arg0,arg1)
}

fn sc_kpanic(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    let msg=match sc_read_user(arg0,arg1){Ok(s)=>s,Err(_)=>b"kernel panic" as &[u8]};
    unsafe{ for &b in b"[PANIC] ".iter().chain(msg.iter()).chain(b"
".iter()) { let idx=KLOG_LEN%KLOG_SIZE; KLOG[idx]=b; KLOG_LEN=KLOG_LEN.saturating_add(1);} core::arch::asm!("cli"); loop{core::arch::asm!("hlt");} }
}

fn sc_kget_version() -> syscall::SyscallResult {
    syscall_get_os_version()
}

fn sc_kget_build_info(arg0: u64, arg1: u64) -> syscall::SyscallResult {
    match sc_copy_cstr_to_user(arg0,arg1,b"AlphaOS freestanding x86_64 m1"){Ok(n)=>syscall::SyscallResult::success(n),Err(e)=>syscall_error(e)}
}

fn sc_kget_uptime() -> syscall::SyscallResult {
    syscall_get_uptime_ms()
}

fn sc_kget_ticks() -> syscall::SyscallResult {
    syscall_get_ticks()
}

fn sc_kcpu_count() -> syscall::SyscallResult {
    syscall_get_cpu_count()
}

fn sc_kcpu_features(arg0: u64) -> syscall::SyscallResult {
    syscall_get_cpu_features(arg0)
}

fn sc_kpower_reboot(arg0: u64) -> syscall::SyscallResult {
    reboot_system(arg0)
}

fn sc_kpower_shutdown(arg0: u64) -> syscall::SyscallResult {
    reboot_system(arg0)
}

fn sc_kpower_suspend(arg0: u64) -> syscall::SyscallResult {
    unsafe{core::arch::asm!("hlt");} syscall::SyscallResult::success(0)
}

fn sc_ksyscall_count() -> syscall::SyscallResult {
    syscall::SyscallResult::success(syscall::SYSCALL_COUNT as u64)
}

fn sc_kmilestone_check() -> syscall::SyscallResult {
    syscall::SyscallResult::success(1)
}

#[unsafe(no_mangle)]
extern "C" fn syscall_dispatch(
    number: u64,
    arg0: u64,
    arg1: u64,
    arg2: u64,
    arg3: u64,
    arg4: u64,
    arg5: u64,
) -> syscall::SyscallResult {
    match syscall::syscall_info(number).map(|info| info.id) {
        Some(syscall::SyscallId::Exit) => sys_exit(arg0),
        Some(syscall::SyscallId::Open) => sys_open(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::FileRead) => sys_file_read(arg0, arg1, arg2),
        Some(syscall::SyscallId::FileWrite) => sys_file_write(arg0, arg1, arg2),
        Some(syscall::SyscallId::Seek) => sys_seek(arg0, arg1, arg2),
        Some(syscall::SyscallId::Stat) => sys_stat(arg0, arg1, arg2),
        Some(syscall::SyscallId::ReadDir) => sys_readdir(arg0, arg1),
        Some(syscall::SyscallId::MapMemory) => sys_map_memory(arg0, arg1, arg2, arg3, arg4),
        Some(syscall::SyscallId::UnmapMemory) => sys_unmap_memory(arg0, arg1),
        Some(syscall::SyscallId::HeapAlloc) => sys_heap_alloc(arg0, arg1),
        Some(syscall::SyscallId::HeapFree) => sys_heap_free(arg0, arg1),
        Some(syscall::SyscallId::ClockGetTime) => sys_clock_gettime(arg0, arg1),
        Some(syscall::SyscallId::Sleep) => sys_sleep(arg0),
        Some(syscall::SyscallId::Spawn) => sys_spawn(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::Wait) => sys_wait(arg0, arg1, arg2),
        Some(syscall::SyscallId::DeviceControl) => {
            sys_device_control(arg0, arg1, arg2, arg3, arg4, arg5)
        }
        Some(syscall::SyscallId::GetAbiVersion) => syscall::SyscallResult {
            value: (u64::from(syscall::SYSCALL_ABI_MAJOR) << 16)
                | u64::from(syscall::SYSCALL_ABI_MINOR),
            error: 0,
        },
        Some(syscall::SyscallId::GetPid) => syscall::SyscallResult {
            value: CURRENT_PID.load(Ordering::Acquire).max(1),
            error: 0,
        },
        Some(syscall::SyscallId::Read) => {
            if handle_kind(arg0) == HANDLE_KIND_PIPE_R {
                let slot = handle_slot(arg0);
                let Ok(len) = usize::try_from(arg2) else {
                    return syscall_error(syscall::EINVAL);
                };
                if len != 0 && !valid_user_range_access(arg1, len, true) {
                    return syscall_error(syscall::EFAULT);
                }
                pipe_read(slot, arg1, len)
            } else {
                read_console(arg0, arg1, arg2)
            }
        }
        Some(syscall::SyscallId::Write) => {
            if handle_kind(arg0) == HANDLE_KIND_PIPE_W {
                let slot = handle_slot(arg0);
                let Ok(len) = usize::try_from(arg2) else {
                    return syscall_error(syscall::EINVAL);
                };
                if len != 0 && !valid_user_range_access(arg1, len, false) {
                    return syscall_error(syscall::EFAULT);
                }
                pipe_write(slot, arg1, len)
            } else {
                write_console(arg0, arg1, arg2)
            }
        }
        Some(syscall::SyscallId::Close) => close_handle(arg0),
        Some(syscall::SyscallId::DeviceList) => device_list(arg0, arg1),
        Some(syscall::SyscallId::DeviceOpen) => device_open(arg0, arg1),
        Some(syscall::SyscallId::DeviceRead) => device_read(arg0, arg1, arg2),
        Some(syscall::SyscallId::DeviceWrite) => device_write(arg0, arg1, arg2),
        Some(syscall::SyscallId::GetSystemInfo) => get_system_info(arg0, arg1, arg2),
        Some(syscall::SyscallId::Yield) => syscall_sched_yield(),
        Some(syscall::SyscallId::GetTid) => syscall::SyscallResult { value: 1, error: 0 },
        Some(syscall::SyscallId::GetPpid) => syscall::SyscallResult { value: 0, error: 0 },
        Some(syscall::SyscallId::GetUid) => syscall::SyscallResult { value: 0, error: 0 },
        Some(syscall::SyscallId::GetGid) => syscall::SyscallResult { value: 0, error: 0 },
        Some(syscall::SyscallId::SetPriority) => set_priority(arg0, arg1),
        Some(syscall::SyscallId::GetPriority) => get_priority(arg0),
        Some(syscall::SyscallId::VirtualAlloc) => virtual_alloc(arg0, arg1, arg2),
        Some(syscall::SyscallId::VirtualFree) => virtual_free(arg0, arg1),
        Some(syscall::SyscallId::VirtualProtect) => virtual_protect(arg0, arg1, arg2),
        Some(syscall::SyscallId::Truncate) => truncate_handle(arg0, arg1),
        Some(syscall::SyscallId::Fstat) => fstat_handle(arg0, arg1),
        Some(syscall::SyscallId::Sync) => syscall::SyscallResult { value: 0, error: 0 },
        Some(syscall::SyscallId::Pipe) => pipe_create(arg0),
        Some(syscall::SyscallId::SocketCreate) => socket_create(arg0, arg1, arg2),
        Some(syscall::SyscallId::SocketBind) => socket_bind(arg0, arg1, arg2),
        Some(syscall::SyscallId::SocketListen) => socket_listen(arg0, arg1),
        Some(syscall::SyscallId::SocketAccept) => socket_accept(arg0, arg1, arg2),
        Some(syscall::SyscallId::SocketConnect) => socket_connect(arg0, arg1, arg2),
        Some(syscall::SyscallId::Reboot) => reboot_system(arg0),
        Some(syscall::SyscallId::ChannelPairCreate) => channel_pair_create(arg0, arg1),
        Some(syscall::SyscallId::ChannelSend) => channel_send(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::ChannelReceive) => channel_receive(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::ChannelClose) => channel_close(arg0),
        Some(syscall::SyscallId::SharedMemoryCreate) => shared_memory_create(arg0, arg1),
        Some(syscall::SyscallId::GetCwd) => syscall_getcwd(arg0, arg1),
        Some(syscall::SyscallId::SetCwd) => syscall_setcwd(arg0, arg1),
        Some(syscall::SyscallId::Mkdir) => syscall_mkdir(arg0, arg1),
        Some(syscall::SyscallId::Rmdir) => syscall_rmdir(arg0, arg1),
        Some(syscall::SyscallId::Unlink) => syscall_unlink(arg0, arg1),
        Some(syscall::SyscallId::Rename) => syscall_rename(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::Ftruncate) => syscall_truncate_handle(arg0, arg1),
        Some(syscall::SyscallId::Dup) => syscall_dup(arg0),
        Some(syscall::SyscallId::Dup2) => syscall_dup2(arg0, arg1),
        Some(syscall::SyscallId::Access) => syscall_access(arg0, arg1, arg2),
        Some(syscall::SyscallId::Fcntl) => syscall_fcntl(arg0, arg1, arg2),
        Some(syscall::SyscallId::Ioctl) => syscall_ioctl(arg0, arg1, arg2),
        Some(syscall::SyscallId::GetRandom) => syscall_getrandom(arg0, arg1),
        Some(syscall::SyscallId::GetTicks) => syscall_get_ticks(),
        Some(syscall::SyscallId::NanoSleep) => syscall_nanosleep(arg0, arg1),
        Some(syscall::SyscallId::Mprotect) => syscall_mprotect(arg0, arg1, arg2),
        Some(syscall::SyscallId::GetProcessInfo) => syscall_get_process_info(arg0, arg1),
        Some(syscall::SyscallId::KillProcess) => syscall_kill_process(arg0, arg1),
        Some(syscall::SyscallId::GetArgCount) => syscall_get_arg_count(),
        Some(syscall::SyscallId::GetArg) => syscall_get_arg(arg0, arg1, arg2),
        Some(syscall::SyscallId::GetEnv) => syscall_get_env(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::SetEnv) => syscall_set_env(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::StatFs) => syscall_statfs(arg0, arg1),
        Some(syscall::SyscallId::Fsync) => syscall_fsync(arg0),
        Some(syscall::SyscallId::Poll) => syscall_poll(arg0, arg1, arg2),
        Some(syscall::SyscallId::Pipe2) => syscall_pipe2(arg0, arg1),
        Some(syscall::SyscallId::SocketShutdown) => syscall_socket_shutdown(arg0, arg1),
        Some(syscall::SyscallId::SocketPair) => syscall_socketpair(arg0, arg1, arg2),
        Some(syscall::SyscallId::GetResourceLimit) => syscall_get_rlimit(arg0, arg1),
        Some(syscall::SyscallId::SetResourceLimit) => syscall_set_rlimit(arg0, arg1),
        Some(syscall::SyscallId::GetSystemName) => syscall_get_system_name(arg0, arg1),
        Some(syscall::SyscallId::SetSystemName) => syscall_set_system_name(arg0, arg1),
        Some(syscall::SyscallId::CreateTimer) => syscall_create_timer(arg0, arg1),
        Some(syscall::SyscallId::GetTimer) => syscall_get_timer(arg0),
        Some(syscall::SyscallId::CancelTimer) => syscall_cancel_timer(arg0),
        Some(syscall::SyscallId::CreateEvent) => syscall_create_event(arg0),
        Some(syscall::SyscallId::SignalEvent) => syscall_signal_event(arg0),
        Some(syscall::SyscallId::WaitEvent) => syscall_wait_event(arg0, arg1),
        Some(syscall::SyscallId::GetMemoryInfo) => syscall_get_memory_info(arg0),
        Some(syscall::SyscallId::DebugLog) => syscall_debug_log(arg0, arg1),
        Some(syscall::SyscallId::GetConsoleSize) => syscall_get_console_size(arg0),
        Some(syscall::SyscallId::SetConsoleMode) => syscall_set_console_mode(arg0),
        Some(syscall::SyscallId::GetBootInfo) => syscall_get_boot_info(arg0),
        Some(syscall::SyscallId::GetKernelLog) => syscall_get_kernel_log(arg0, arg1),
        Some(syscall::SyscallId::SetThreadName) => syscall_set_thread_name(arg0, arg1, arg2),
        Some(syscall::SyscallId::GetThreadName) => syscall_get_thread_name(arg0, arg1, arg2),
        Some(syscall::SyscallId::GetCpuCount) => syscall_get_cpu_count(),
        Some(syscall::SyscallId::GetUptimeMs) => syscall_get_uptime_ms(),
        Some(syscall::SyscallId::ListProcesses) => syscall_list_processes(arg0, arg1),
        Some(syscall::SyscallId::GetProcName) => syscall_get_proc_name(arg0, arg1, arg2),
        Some(syscall::SyscallId::GetParentPid) => syscall_getppid(),
        Some(syscall::SyscallId::GetThreadId) => syscall_gettid(),
        Some(syscall::SyscallId::SchedYield) => syscall_sched_yield(),
        Some(syscall::SyscallId::SetProcessName) => syscall_set_process_name(arg0, arg1),
        Some(syscall::SyscallId::GetProcessName) => syscall_get_process_name2(arg0, arg1, arg2),
        Some(syscall::SyscallId::Fork) => syscall_fork(),
        Some(syscall::SyscallId::Exec) => syscall_exec(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::WaitPid) => syscall_waitpid(arg0, arg1, arg2),
        Some(syscall::SyscallId::GetExitCode) => syscall_get_exit_code(arg0),
        Some(syscall::SyscallId::SetThreadPriority) => syscall_set_thread_priority(arg0, arg1),
        Some(syscall::SyscallId::GetThreadPriority) => syscall_get_thread_priority(arg0),
        Some(syscall::SyscallId::ProcessExists) => syscall_process_exists(arg0),
        Some(syscall::SyscallId::GetProcessList) => syscall_get_process_list(arg0, arg1),
        Some(syscall::SyscallId::KillThread) => syscall_kill_thread(arg0),
        Some(syscall::SyscallId::GetCurrentTid) => syscall_get_current_tid(),
        Some(syscall::SyscallId::SetUid) => syscall_set_uid(arg0),
        Some(syscall::SyscallId::GetUserId) => syscall_get_uid(),
        Some(syscall::SyscallId::SetGid) => syscall_set_gid(arg0),
        Some(syscall::SyscallId::GetGroupId) => syscall_get_gid(),
        Some(syscall::SyscallId::GetProcessTimes) => syscall_get_process_times(arg0, arg1),
        Some(syscall::SyscallId::OpenAt) => syscall_openat(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::ReadAt) => syscall_readat(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::WriteAt) => syscall_writeat(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::FileTruncatePath) => syscall_file_truncate_path(arg0, arg1, arg2),
        Some(syscall::SyscallId::FileStatPath) => syscall_file_stat_path(arg0, arg1, arg2),
        Some(syscall::SyscallId::Symlink) => syscall_symlink(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::ReadLink) => syscall_readlink(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::Link) => syscall_link(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::Chmod) => syscall_chmod(arg0, arg1, arg2),
        Some(syscall::SyscallId::Chown) => syscall_chown(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::Lseek64) => syscall_lseek64(arg0, arg1, arg2),
        Some(syscall::SyscallId::FstatHandle) => syscall_fstat2(arg0, arg1),
        Some(syscall::SyscallId::IsATTY) => syscall_isatty(arg0),
        Some(syscall::SyscallId::TtyName) => syscall_ttyname(arg0, arg1, arg2),
        Some(syscall::SyscallId::GetDents) => syscall_getdents(arg0, arg1, arg2),
        Some(syscall::SyscallId::RealPath) => syscall_realpath(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::CopyFile) => syscall_copy_file(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::MakeFifo) => syscall_mkfifo(arg0, arg1, arg2),
        Some(syscall::SyscallId::FileLock) => syscall_file_lock(arg0, arg1),
        Some(syscall::SyscallId::FileUnlock) => syscall_file_unlock(arg0),
        Some(syscall::SyscallId::MemoryMap) => syscall_memory_map(arg0, arg1, arg2),
        Some(syscall::SyscallId::MemoryUnmap) => syscall_memory_unmap(arg0, arg1),
        Some(syscall::SyscallId::MemoryProtect) => syscall_memory_protect(arg0, arg1, arg2),
        Some(syscall::SyscallId::MemoryAdvise) => syscall_memory_advise(arg0, arg1, arg2),
        Some(syscall::SyscallId::MemoryStats) => syscall_memory_stats(arg0),
        Some(syscall::SyscallId::HeapStats) => syscall_heap_stats(arg0),
        Some(syscall::SyscallId::PageSize) => syscall_page_size(),
        Some(syscall::SyscallId::MemoryFill) => syscall_memory_fill(arg0, arg1, arg2),
        Some(syscall::SyscallId::MemoryCompare) => syscall_memory_compare(arg0, arg1, arg2),
        Some(syscall::SyscallId::MemoryCopy) => syscall_memory_copy(arg0, arg1, arg2),
        Some(syscall::SyscallId::ClockMonotonic) => syscall_clock_monotonic(arg0),
        Some(syscall::SyscallId::ClockRealtime) => syscall_clock_realtime(arg0),
        Some(syscall::SyscallId::SetTimerMs) => syscall_set_timer_ms(arg0, arg1),
        Some(syscall::SyscallId::GetTimerMs) => syscall_get_timer_ms(arg0),
        Some(syscall::SyscallId::SleepMs) => syscall_sleep_ms(arg0),
        Some(syscall::SyscallId::Alarm) => syscall_alarm(arg0),
        Some(syscall::SyscallId::TimeNow) => syscall_time_now(),
        Some(syscall::SyscallId::TicksPerSecond) => syscall_ticks_per_second(),
        Some(syscall::SyscallId::UptimeNs) => syscall_uptime_ns(),
        Some(syscall::SyscallId::DeadlineWait) => syscall_deadline_wait(arg0),
        Some(syscall::SyscallId::CreateMutex) => syscall_create_mutex(),
        Some(syscall::SyscallId::LockMutex) => syscall_lock_mutex(arg0),
        Some(syscall::SyscallId::UnlockMutex) => syscall_unlock_mutex(arg0),
        Some(syscall::SyscallId::DestroyMutex) => syscall_destroy_mutex(arg0),
        Some(syscall::SyscallId::CreateSemaphore) => syscall_create_sem(arg0),
        Some(syscall::SyscallId::SemWait) => syscall_sem_wait(arg0),
        Some(syscall::SyscallId::SemPost) => syscall_sem_post(arg0),
        Some(syscall::SyscallId::SemDestroy) => syscall_sem_destroy(arg0),
        Some(syscall::SyscallId::CreateCondvar) => syscall_create_condvar(),
        Some(syscall::SyscallId::CondvarWait) => syscall_condvar_wait(arg0, arg1),
        Some(syscall::SyscallId::CondvarSignal) => syscall_condvar_signal(arg0),
        Some(syscall::SyscallId::CondvarBroadcast) => syscall_condvar_broadcast(arg0),
        Some(syscall::SyscallId::FutexWait) => syscall_futex_wait(arg0, arg1, arg2),
        Some(syscall::SyscallId::FutexWake) => syscall_futex_wake(arg0, arg1),
        Some(syscall::SyscallId::MsgQueueCreate) => syscall_msgq_create(arg0),
        Some(syscall::SyscallId::MsgQueueSend) => syscall_msgq_send(arg0, arg1, arg2),
        Some(syscall::SyscallId::MsgQueueRecv) => syscall_msgq_recv(arg0, arg1, arg2),
        Some(syscall::SyscallId::MsgQueueDestroy) => syscall_msgq_destroy(arg0),
        Some(syscall::SyscallId::EventfdCreate) => syscall_eventfd_create(arg0),
        Some(syscall::SyscallId::EventfdRead) => syscall_eventfd_read(arg0),
        Some(syscall::SyscallId::EventfdWrite) => syscall_eventfd_write(arg0, arg1),
        Some(syscall::SyscallId::GetOsName) => syscall_get_os_name(arg0, arg1),
        Some(syscall::SyscallId::GetOsVersion) => syscall_get_os_version(),
        Some(syscall::SyscallId::GetHostname) => syscall_get_hostname(arg0, arg1),
        Some(syscall::SyscallId::SetHostname) => syscall_set_hostname(arg0, arg1),
        Some(syscall::SyscallId::GetKernelVersion) => syscall_get_kernel_version(arg0, arg1),
        Some(syscall::SyscallId::GetArch) => syscall_get_arch(),
        Some(syscall::SyscallId::GetCpuFeatures) => syscall_get_cpu_features(arg0),
        Some(syscall::SyscallId::GetLoadAvg) => syscall_get_load_avg(arg0),
        Some(syscall::SyscallId::SysInfo) => syscall_sysinfo(arg0),
        Some(syscall::SyscallId::ConsoleWrite) => syscall_console_write(arg0, arg1),
        Some(syscall::SyscallId::ConsoleRead) => syscall_console_read(arg0, arg1),
        Some(syscall::SyscallId::ConsoleClear) => syscall_console_clear(),
        Some(syscall::SyscallId::ConsoleSetColor) => syscall_console_set_color(arg0, arg1),
        Some(syscall::SyscallId::ConsoleGetCursor) => syscall_console_get_cursor(arg0, arg1),
        Some(syscall::SyscallId::ConsoleSetCursor) => syscall_console_set_cursor(arg0, arg1),
        Some(syscall::SyscallId::DebugWrite) => syscall_debug_write(arg0, arg1),
        Some(syscall::SyscallId::DebugRead) => syscall_debug_read(arg0, arg1),
        Some(syscall::SyscallId::GetLastError) => syscall_get_last_error(),
        Some(syscall::SyscallId::PathExists) => sc_path_exists(arg0, arg1),
        Some(syscall::SyscallId::PathIsDir) => sc_path_is_dir(arg0, arg1),
        Some(syscall::SyscallId::PathIsFile) => sc_path_is_file(arg0, arg1),
        Some(syscall::SyscallId::FileSizePath) => sc_file_size_path(arg0, arg1),
        Some(syscall::SyscallId::FileDeletePath) => sc_file_delete_path(arg0, arg1),
        Some(syscall::SyscallId::FileRenamePath) => sc_file_rename_path(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::DirCreate) => sc_dir_create(arg0, arg1),
        Some(syscall::SyscallId::DirRemove) => sc_dir_remove(arg0, arg1),
        Some(syscall::SyscallId::FileOpenRead) => sc_file_open_read(arg0, arg1),
        Some(syscall::SyscallId::FileOpenWrite) => sc_file_open_write(arg0, arg1),
        Some(syscall::SyscallId::FileCloseHandle) => sc_file_close_handle(arg0),
        Some(syscall::SyscallId::FileReadHandle) => sc_file_read_handle(arg0, arg1, arg2),
        Some(syscall::SyscallId::FileWriteHandle) => sc_file_write_handle(arg0, arg1, arg2),
        Some(syscall::SyscallId::FileSeekHandle) => sc_file_seek_handle(arg0, arg1, arg2),
        Some(syscall::SyscallId::FileTell) => sc_file_tell(arg0),
        Some(syscall::SyscallId::FileEof) => sc_file_eof(arg0),
        Some(syscall::SyscallId::FileFlush) => sc_file_flush(arg0),
        Some(syscall::SyscallId::FileSetSize) => sc_file_set_size(arg0, arg1),
        Some(syscall::SyscallId::FileGetAttr) => sc_file_get_attr(arg0, arg1, arg2),
        Some(syscall::SyscallId::FileSetAttr) => sc_file_set_attr(arg0, arg1, arg2),
        Some(syscall::SyscallId::DirOpen) => sc_dir_open(arg0, arg1),
        Some(syscall::SyscallId::DirRead) => sc_dir_read(arg0, arg1),
        Some(syscall::SyscallId::DirClose) => sc_dir_close(arg0),
        Some(syscall::SyscallId::PathJoin) => sc_path_join(arg0, arg1, arg2, arg3, arg4),
        Some(syscall::SyscallId::PathBasename) => sc_path_basename(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::PathDirname) => sc_path_dirname(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::FileReadAll) => sc_file_read_all(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::FileWriteAll) => sc_file_write_all(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::FileAppend) => sc_file_append(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::FileCopyPath) => sc_file_copy_path(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::FileMovePath) => sc_file_move_path(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::DirListCount) => sc_dir_list_count(arg0, arg1),
        Some(syscall::SyscallId::FsFreeSpace) => sc_fs_free_space(),
        Some(syscall::SyscallId::FsTotalSpace) => sc_fs_total_space(),
        Some(syscall::SyscallId::FsFileCount) => sc_fs_file_count(),
        Some(syscall::SyscallId::PathNormalize) => sc_path_normalize(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::FileTouch) => sc_file_touch(arg0, arg1),
        Some(syscall::SyscallId::GetFdFlags) => sc_get_fd_flags(arg0),
        Some(syscall::SyscallId::SetFdFlags) => sc_set_fd_flags(arg0, arg1),
        Some(syscall::SyscallId::FileDupHandle) => sc_file_dup_handle(arg0),
        Some(syscall::SyscallId::ProcessSpawn) => sc_process_spawn(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::ProcessExit) => sc_process_exit(arg0),
        Some(syscall::SyscallId::ProcessWait) => sc_process_wait(arg0, arg1, arg2),
        Some(syscall::SyscallId::ProcessGetPid) => sc_process_get_pid(),
        Some(syscall::SyscallId::ProcessGetPpid) => sc_process_get_ppid(),
        Some(syscall::SyscallId::ProcessKill) => sc_process_kill(arg0, arg1),
        Some(syscall::SyscallId::ProcessList) => sc_process_list(arg0, arg1),
        Some(syscall::SyscallId::ProcessInfo) => sc_process_info(arg0, arg1),
        Some(syscall::SyscallId::ProcessName) => sc_process_name(arg0, arg1, arg2),
        Some(syscall::SyscallId::ProcessSetName) => sc_process_set_name(arg0, arg1),
        Some(syscall::SyscallId::ProcessExistsPid) => sc_process_exists_pid(arg0),
        Some(syscall::SyscallId::ProcessGetState) => sc_process_get_state(arg0),
        Some(syscall::SyscallId::ProcessGetExit) => sc_process_get_exit(arg0),
        Some(syscall::SyscallId::ProcessCurrentName) => sc_process_current_name(arg0, arg1),
        Some(syscall::SyscallId::ProcessArgc) => sc_process_argc(),
        Some(syscall::SyscallId::ProcessArgv) => sc_process_argv(arg0, arg1, arg2),
        Some(syscall::SyscallId::ProcessGetEnv) => sc_process_get_env(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::ProcessSetEnv) => sc_process_set_env(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::ThreadGetTid) => sc_thread_get_tid(),
        Some(syscall::SyscallId::ThreadYield) => sc_thread_yield(),
        Some(syscall::SyscallId::ThreadSleepMs) => sc_thread_sleep_ms(arg0),
        Some(syscall::SyscallId::ThreadSetName) => sc_thread_set_name(arg0, arg1, arg2),
        Some(syscall::SyscallId::ThreadGetName) => sc_thread_get_name(arg0, arg1, arg2),
        Some(syscall::SyscallId::ThreadSetPriority) => sc_thread_set_priority(arg0, arg1),
        Some(syscall::SyscallId::ThreadGetPriority) => sc_thread_get_priority(arg0),
        Some(syscall::SyscallId::ProcGetUid) => sc_proc_get_uid(),
        Some(syscall::SyscallId::ProcSetUid) => sc_proc_set_uid(arg0),
        Some(syscall::SyscallId::ProcGetGid) => sc_proc_get_gid(),
        Some(syscall::SyscallId::ProcSetGid) => sc_proc_set_gid(arg0),
        Some(syscall::SyscallId::ProcTimes) => sc_proc_times(arg0, arg1),
        Some(syscall::SyscallId::ProcGetCwd) => sc_proc_get_cwd(arg0, arg1),
        Some(syscall::SyscallId::ProcSetCwd) => sc_proc_set_cwd(arg0, arg1),
        Some(syscall::SyscallId::ProcExec) => sc_proc_exec(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::ProcFork) => sc_proc_fork(),
        Some(syscall::SyscallId::ProcWaitPid) => sc_proc_waitpid(arg0, arg1, arg2),
        Some(syscall::SyscallId::ProcIsAlive) => sc_proc_is_alive(arg0),
        Some(syscall::SyscallId::ProcSignal) => sc_proc_signal(arg0, arg1),
        Some(syscall::SyscallId::ProcCount) => sc_proc_count(),
        Some(syscall::SyscallId::ProcMax) => sc_proc_max(),
        Some(syscall::SyscallId::ProcSelfStatus) => sc_proc_self_status(),
        Some(syscall::SyscallId::MemAlloc) => sc_mem_alloc(arg0, arg1),
        Some(syscall::SyscallId::MemFree) => sc_mem_free(arg0, arg1),
        Some(syscall::SyscallId::MemRealloc) => sc_mem_realloc(arg0, arg1, arg2),
        Some(syscall::SyscallId::MemMap) => sc_mem_map(arg0, arg1, arg2),
        Some(syscall::SyscallId::MemUnmap) => sc_mem_unmap(arg0, arg1),
        Some(syscall::SyscallId::MemProtect) => sc_mem_protect(arg0, arg1, arg2),
        Some(syscall::SyscallId::MemInfo) => sc_mem_info(arg0),
        Some(syscall::SyscallId::MemStats) => sc_mem_stats(arg0),
        Some(syscall::SyscallId::MemPageSize) => sc_mem_page_size(),
        Some(syscall::SyscallId::MemSet) => sc_mem_set(arg0, arg1, arg2),
        Some(syscall::SyscallId::MemCopy) => sc_mem_copy(arg0, arg1, arg2),
        Some(syscall::SyscallId::MemCompare) => sc_mem_compare(arg0, arg1, arg2),
        Some(syscall::SyscallId::MemZero) => sc_mem_zero(arg0, arg1),
        Some(syscall::SyscallId::MemAvailable) => sc_mem_available(),
        Some(syscall::SyscallId::MemUsed) => sc_mem_used(),
        Some(syscall::SyscallId::MemTotal) => sc_mem_total(),
        Some(syscall::SyscallId::HeapAllocApp) => sc_heap_alloc_app(arg0),
        Some(syscall::SyscallId::HeapFreeApp) => sc_heap_free_app(arg0, arg1),
        Some(syscall::SyscallId::HeapStatsApp) => sc_heap_stats_app(arg0),
        Some(syscall::SyscallId::MemMapShared) => sc_mem_map_shared(arg0, arg1, arg2),
        Some(syscall::SyscallId::MemUnmapShared) => sc_mem_unmap_shared(arg0, arg1),
        Some(syscall::SyscallId::MemFlush) => sc_mem_flush(arg0, arg1),
        Some(syscall::SyscallId::MemLock) => sc_mem_lock(arg0, arg1),
        Some(syscall::SyscallId::MemUnlock) => sc_mem_unlock(arg0, arg1),
        Some(syscall::SyscallId::MemAdviseApp) => sc_mem_advise_app(arg0, arg1, arg2),
        Some(syscall::SyscallId::ShmCreate) => sc_shm_create(arg0, arg1),
        Some(syscall::SyscallId::MmapAnon) => sc_mmap_anon(arg0, arg1),
        Some(syscall::SyscallId::MunmapAnon) => sc_munmap_anon(arg0, arg1),
        Some(syscall::SyscallId::MemReadU64) => sc_mem_read_u64(arg0),
        Some(syscall::SyscallId::MemWriteU64) => sc_mem_write_u64(arg0, arg1),
        Some(syscall::SyscallId::MemReadU32) => sc_mem_read_u32(arg0),
        Some(syscall::SyscallId::MemWriteU32) => sc_mem_write_u32(arg0, arg1),
        Some(syscall::SyscallId::MemSwap) => sc_mem_swap(arg0, arg1, arg2),
        Some(syscall::SyscallId::MemFillPattern) => sc_mem_fill_pattern(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::MemStatsEx) => sc_mem_stats_ex(arg0),
        Some(syscall::SyscallId::HeapCompact) => sc_heap_compact(),
        Some(syscall::SyscallId::MemValidate) => sc_mem_validate(arg0, arg1),
        Some(syscall::SyscallId::MemDup) => sc_mem_dup(arg0, arg1),
        Some(syscall::SyscallId::PageAlloc) => sc_page_alloc(arg0),
        Some(syscall::SyscallId::PageFree) => sc_page_free(arg0, arg1),
        Some(syscall::SyscallId::TimeNowSec) => sc_time_now_sec(),
        Some(syscall::SyscallId::TimeNowMs) => sc_time_now_ms(),
        Some(syscall::SyscallId::TimeNowNs) => sc_time_now_ns(),
        Some(syscall::SyscallId::TimeMonotonic) => sc_time_monotonic(arg0),
        Some(syscall::SyscallId::TimeRealtime) => sc_time_realtime(arg0),
        Some(syscall::SyscallId::TimeSleepNs) => sc_time_sleep_ns(arg0),
        Some(syscall::SyscallId::TimeSleepMs) => sc_time_sleep_ms(arg0),
        Some(syscall::SyscallId::TimeSleepSec) => sc_time_sleep_sec(arg0),
        Some(syscall::SyscallId::TimeTicks) => sc_time_ticks(),
        Some(syscall::SyscallId::TimeTicksPerSec) => sc_time_ticks_per_sec(),
        Some(syscall::SyscallId::TimeUptimeMs) => sc_time_uptime_ms(),
        Some(syscall::SyscallId::TimeDeadline) => sc_time_deadline(arg0),
        Some(syscall::SyscallId::TimerCreate) => sc_timer_create(arg0, arg1),
        Some(syscall::SyscallId::TimerGet) => sc_timer_get(arg0),
        Some(syscall::SyscallId::TimerCancel) => sc_timer_cancel(arg0),
        Some(syscall::SyscallId::TimerSetMs) => sc_timer_set_ms(arg0, arg1),
        Some(syscall::SyscallId::TimerRemaining) => sc_timer_remaining(arg0),
        Some(syscall::SyscallId::ClockGetRes) => sc_clock_get_res(arg0, arg1),
        Some(syscall::SyscallId::AlarmSet) => sc_alarm_set(arg0),
        Some(syscall::SyscallId::AlarmCancel) => sc_alarm_cancel(),
        Some(syscall::SyscallId::IpcMutexCreate) => sc_ipc_mutex_create(),
        Some(syscall::SyscallId::IpcMutexLock) => sc_ipc_mutex_lock(arg0),
        Some(syscall::SyscallId::IpcMutexUnlock) => sc_ipc_mutex_unlock(arg0),
        Some(syscall::SyscallId::IpcMutexDestroy) => sc_ipc_mutex_destroy(arg0),
        Some(syscall::SyscallId::IpcSemCreate) => sc_ipc_sem_create(arg0),
        Some(syscall::SyscallId::IpcSemWait) => sc_ipc_sem_wait(arg0),
        Some(syscall::SyscallId::IpcSemPost) => sc_ipc_sem_post(arg0),
        Some(syscall::SyscallId::IpcSemDestroy) => sc_ipc_sem_destroy(arg0),
        Some(syscall::SyscallId::IpcEventCreate) => sc_ipc_event_create(arg0),
        Some(syscall::SyscallId::IpcEventSignal) => sc_ipc_event_signal(arg0),
        Some(syscall::SyscallId::IpcEventWait) => sc_ipc_event_wait(arg0, arg1),
        Some(syscall::SyscallId::IpcMsgCreate) => sc_ipc_msg_create(arg0),
        Some(syscall::SyscallId::IpcMsgSend) => sc_ipc_msg_send(arg0, arg1, arg2),
        Some(syscall::SyscallId::IpcMsgRecv) => sc_ipc_msg_recv(arg0, arg1, arg2),
        Some(syscall::SyscallId::IpcMsgDestroy) => sc_ipc_msg_destroy(arg0),
        Some(syscall::SyscallId::IpcPipeCreate) => sc_ipc_pipe_create(arg0),
        Some(syscall::SyscallId::IpcPipeRead) => sc_ipc_pipe_read(arg0, arg1, arg2),
        Some(syscall::SyscallId::IpcPipeWrite) => sc_ipc_pipe_write(arg0, arg1, arg2),
        Some(syscall::SyscallId::IpcChannelCreate) => sc_ipc_channel_create(arg0, arg1),
        Some(syscall::SyscallId::IpcChannelClose) => sc_ipc_channel_close(arg0),
        Some(syscall::SyscallId::NetSocketCreate) => sc_net_socket_create(arg0, arg1, arg2),
        Some(syscall::SyscallId::NetSocketBind) => sc_net_socket_bind(arg0, arg1, arg2),
        Some(syscall::SyscallId::NetSocketListen) => sc_net_socket_listen(arg0, arg1),
        Some(syscall::SyscallId::NetSocketAccept) => sc_net_socket_accept(arg0, arg1, arg2),
        Some(syscall::SyscallId::NetSocketConnect) => sc_net_socket_connect(arg0, arg1, arg2),
        Some(syscall::SyscallId::NetSocketSend) => sc_net_socket_send(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::NetSocketRecv) => sc_net_socket_recv(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::NetSocketClose) => sc_net_socket_close(arg0),
        Some(syscall::SyscallId::NetSocketShutdown) => sc_net_socket_shutdown(arg0, arg1),
        Some(syscall::SyscallId::NetSocketPair) => sc_net_socket_pair(arg0, arg1, arg2),
        Some(syscall::SyscallId::NetGetLocalAddr) => sc_net_get_local_addr(arg0, arg1, arg2),
        Some(syscall::SyscallId::NetGetRemoteAddr) => sc_net_get_remote_addr(arg0, arg1, arg2),
        Some(syscall::SyscallId::NetSetNonBlocking) => sc_net_set_nonblocking(arg0, arg1),
        Some(syscall::SyscallId::NetPollSocket) => sc_net_poll_socket(arg0, arg1),
        Some(syscall::SyscallId::NetGetHostName) => sc_net_get_hostname(arg0, arg1),
        Some(syscall::SyscallId::NetSetHostName) => sc_net_set_hostname(arg0, arg1),
        Some(syscall::SyscallId::NetResolveLocal) => sc_net_resolve_local(arg0, arg1, arg2),
        Some(syscall::SyscallId::NetLoopbackPing) => sc_net_loopback_ping(arg0),
        Some(syscall::SyscallId::NetSocketStats) => sc_net_socket_stats(arg0),
        Some(syscall::SyscallId::NetIfCount) => sc_net_if_count(),
        Some(syscall::SyscallId::SysGetOsName) => sc_sys_get_os_name(arg0, arg1),
        Some(syscall::SyscallId::SysGetOsVersion) => sc_sys_get_os_version(),
        Some(syscall::SyscallId::SysGetKernelVer) => sc_sys_get_kernel_ver(arg0, arg1),
        Some(syscall::SyscallId::SysGetArch) => sc_sys_get_arch(),
        Some(syscall::SyscallId::SysGetCpuCount) => sc_sys_get_cpu_count(),
        Some(syscall::SyscallId::SysGetCpuFeatures) => sc_sys_get_cpu_features(arg0),
        Some(syscall::SyscallId::SysGetUptime) => sc_sys_get_uptime(),
        Some(syscall::SyscallId::SysGetLoadAvg) => sc_sys_get_load_avg(arg0),
        Some(syscall::SyscallId::SysInfoEx) => sc_sys_info_ex(arg0),
        Some(syscall::SyscallId::SysGetRandom) => sc_sys_get_random(arg0, arg1),
        Some(syscall::SyscallId::SysGetBootInfo) => sc_sys_get_boot_info(arg0),
        Some(syscall::SyscallId::SysGetConsoleSize) => sc_sys_get_console_size(arg0),
        Some(syscall::SyscallId::SysSetConsoleMode) => sc_sys_set_console_mode(arg0),
        Some(syscall::SyscallId::SysReboot) => sc_sys_reboot(arg0),
        Some(syscall::SyscallId::SysShutdown) => sc_sys_shutdown(arg0),
        Some(syscall::SyscallId::SysDebugLog) => sc_sys_debug_log(arg0, arg1),
        Some(syscall::SyscallId::SysGetKernelLog) => sc_sys_get_kernel_log(arg0, arg1),
        Some(syscall::SyscallId::SysGetLastError) => sc_sys_get_last_error(),
        Some(syscall::SyscallId::SysSetLastError) => sc_sys_set_last_error(arg0),
        Some(syscall::SyscallId::SysGetAbi) => sc_sys_get_abi(),
        Some(syscall::SyscallId::KMemAlloc) => sc_kmem_alloc(arg0, arg1),
        Some(syscall::SyscallId::KMemFree) => sc_kmem_free(arg0, arg1),
        Some(syscall::SyscallId::KMemMap) => sc_kmem_map(arg0, arg1, arg2),
        Some(syscall::SyscallId::KMemUnmap) => sc_kmem_unmap(arg0, arg1),
        Some(syscall::SyscallId::KMemProtect) => sc_kmem_protect(arg0, arg1, arg2),
        Some(syscall::SyscallId::KMemQuery) => sc_kmem_query(arg0, arg1),
        Some(syscall::SyscallId::KMemStats) => sc_kmem_stats(arg0),
        Some(syscall::SyscallId::KMemFlush) => sc_kmem_flush(arg0, arg1),
        Some(syscall::SyscallId::KPageAlloc) => sc_kpage_alloc(arg0),
        Some(syscall::SyscallId::KPageFree) => sc_kpage_free(arg0, arg1),
        Some(syscall::SyscallId::KPageMap) => sc_kpage_map(arg0, arg1, arg2),
        Some(syscall::SyscallId::KPageUnmap) => sc_kpage_unmap(arg0),
        Some(syscall::SyscallId::KHeapInfo) => sc_kheap_info(arg0),
        Some(syscall::SyscallId::KHeapCompact) => sc_kheap_compact(),
        Some(syscall::SyscallId::KMemZero) => sc_kmem_zero(arg0, arg1),
        Some(syscall::SyscallId::KMemCopy) => sc_kmem_copy(arg0, arg1, arg2),
        Some(syscall::SyscallId::KMemCompare) => sc_kmem_compare(arg0, arg1, arg2),
        Some(syscall::SyscallId::KPhysAlloc) => sc_kphys_alloc(arg0),
        Some(syscall::SyscallId::KPhysFree) => sc_kphys_free(arg0, arg1),
        Some(syscall::SyscallId::KMemBarrier) => sc_kmem_barrier(),
        Some(syscall::SyscallId::KSchedYield) => sc_ksched_yield(),
        Some(syscall::SyscallId::KSchedSetPriority) => sc_ksched_set_priority(arg0, arg1),
        Some(syscall::SyscallId::KSchedGetPriority) => sc_ksched_get_priority(arg0),
        Some(syscall::SyscallId::KThreadCreate) => sc_kthread_create(arg0, arg1, arg2),
        Some(syscall::SyscallId::KThreadExit) => sc_kthread_exit(arg0),
        Some(syscall::SyscallId::KThreadJoin) => sc_kthread_join(arg0, arg1),
        Some(syscall::SyscallId::KThreadSleep) => sc_kthread_sleep(arg0),
        Some(syscall::SyscallId::KThreadWake) => sc_kthread_wake(arg0),
        Some(syscall::SyscallId::KProcessCreate) => sc_kprocess_create(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::KProcessExit) => sc_kprocess_exit(arg0),
        Some(syscall::SyscallId::KProcessKill) => sc_kprocess_kill(arg0, arg1),
        Some(syscall::SyscallId::KProcessWait) => sc_kprocess_wait(arg0, arg1, arg2),
        Some(syscall::SyscallId::KProcessInfo) => sc_kprocess_info(arg0, arg1),
        Some(syscall::SyscallId::KProcessList) => sc_kprocess_list(arg0, arg1),
        Some(syscall::SyscallId::KTaskSwitch) => sc_ktask_switch(),
        Some(syscall::SyscallId::KSetAffinity) => sc_kset_affinity(arg0, arg1),
        Some(syscall::SyscallId::KGetAffinity) => sc_kget_affinity(arg0),
        Some(syscall::SyscallId::KCpuId) => sc_kcpu_id(),
        Some(syscall::SyscallId::KIrqDisable) => sc_kirq_disable(),
        Some(syscall::SyscallId::KIrqEnable) => sc_kirq_enable(),
        Some(syscall::SyscallId::KDevList) => sc_kdev_list(arg0, arg1),
        Some(syscall::SyscallId::KDevOpen) => sc_kdev_open(arg0, arg1),
        Some(syscall::SyscallId::KDevClose) => sc_kdev_close(arg0),
        Some(syscall::SyscallId::KDevRead) => sc_kdev_read(arg0, arg1, arg2),
        Some(syscall::SyscallId::KDevWrite) => sc_kdev_write(arg0, arg1, arg2),
        Some(syscall::SyscallId::KDevIoctl) => sc_kdev_ioctl(arg0, arg1, arg2),
        Some(syscall::SyscallId::KDevPoll) => sc_kdev_poll(arg0, arg1, arg2),
        Some(syscall::SyscallId::KDevMmap) => sc_kdev_mmap(arg0, arg1, arg2, arg3),
        Some(syscall::SyscallId::KDevIrqRegister) => sc_kdev_irq_register(arg0, arg1),
        Some(syscall::SyscallId::KDevIrqUnregister) => sc_kdev_irq_unregister(arg0),
        Some(syscall::SyscallId::KDevDmaAlloc) => sc_kdev_dma_alloc(arg0, arg1),
        Some(syscall::SyscallId::KDevDmaFree) => sc_kdev_dma_free(arg0, arg1),
        Some(syscall::SyscallId::KIoPortRead) => sc_kio_port_read(arg0, arg1),
        Some(syscall::SyscallId::KIoPortWrite) => sc_kio_port_write(arg0, arg1, arg2),
        Some(syscall::SyscallId::KFbGetInfo) => sc_kfb_get_info(arg0),
        Some(syscall::SyscallId::KFbPutPixel) => sc_kfb_put_pixel(arg0, arg1, arg2, arg3, arg4),
        Some(syscall::SyscallId::KFbClear) => sc_kfb_clear(arg0, arg1, arg2),
        Some(syscall::SyscallId::KInputPoll) => sc_kinput_poll(arg0),
        Some(syscall::SyscallId::KInputRead) => sc_kinput_read(arg0),
        Some(syscall::SyscallId::KConsoleWrite) => sc_kconsole_write(arg0, arg1),
        Some(syscall::SyscallId::KSecGetUid) => sc_ksec_get_uid(),
        Some(syscall::SyscallId::KSecSetUid) => sc_ksec_set_uid(arg0),
        Some(syscall::SyscallId::KSecGetGid) => sc_ksec_get_gid(),
        Some(syscall::SyscallId::KSecSetGid) => sc_ksec_set_gid(arg0),
        Some(syscall::SyscallId::KSecDropPrivs) => sc_ksec_drop_privs(),
        Some(syscall::SyscallId::KSecGetCaps) => sc_ksec_get_caps(),
        Some(syscall::SyscallId::KSecSetCaps) => sc_ksec_set_caps(arg0),
        Some(syscall::SyscallId::KObjCreate) => sc_kobj_create(arg0, arg1),
        Some(syscall::SyscallId::KObjClose) => sc_kobj_close(arg0),
        Some(syscall::SyscallId::KObjDup) => sc_kobj_dup(arg0),
        Some(syscall::SyscallId::KObjRef) => sc_kobj_ref(arg0),
        Some(syscall::SyscallId::KObjUnref) => sc_kobj_unref(arg0),
        Some(syscall::SyscallId::KObjGetType) => sc_kobj_get_type(arg0),
        Some(syscall::SyscallId::KSignalSend) => sc_ksignal_send(arg0, arg1),
        Some(syscall::SyscallId::KSignalMask) => sc_ksignal_mask(arg0, arg1),
        Some(syscall::SyscallId::KSignalWait) => sc_ksignal_wait(arg0),
        Some(syscall::SyscallId::KEventCreate) => sc_kevent_create(arg0),
        Some(syscall::SyscallId::KEventSignal) => sc_kevent_signal(arg0),
        Some(syscall::SyscallId::KEventWait) => sc_kevent_wait(arg0, arg1),
        Some(syscall::SyscallId::KEventReset) => sc_kevent_reset(arg0),
        Some(syscall::SyscallId::KBootGetInfo) => sc_kboot_get_info(arg0),
        Some(syscall::SyscallId::KBootGetCmdline) => sc_kboot_get_cmdline(arg0, arg1),
        Some(syscall::SyscallId::KBootGetModules) => sc_kboot_get_modules(arg0),
        Some(syscall::SyscallId::KDebugLogWrite) => sc_kdebug_log_write(arg0, arg1),
        Some(syscall::SyscallId::KDebugLogRead) => sc_kdebug_log_read(arg0, arg1),
        Some(syscall::SyscallId::KDebugBreakpoint) => sc_kdebug_breakpoint(),
        Some(syscall::SyscallId::KDebugDumpRegs) => sc_kdebug_dump_regs(arg0),
        Some(syscall::SyscallId::KDebugTrace) => sc_kdebug_trace(arg0, arg1),
        Some(syscall::SyscallId::KPanic) => sc_kpanic(arg0, arg1),
        Some(syscall::SyscallId::KGetVersion) => sc_kget_version(),
        Some(syscall::SyscallId::KGetBuildInfo) => sc_kget_build_info(arg0, arg1),
        Some(syscall::SyscallId::KGetUptime) => sc_kget_uptime(),
        Some(syscall::SyscallId::KGetTicks) => sc_kget_ticks(),
        Some(syscall::SyscallId::KCpuCount) => sc_kcpu_count(),
        Some(syscall::SyscallId::KCpuFeatures) => sc_kcpu_features(arg0),
        Some(syscall::SyscallId::KPowerReboot) => sc_kpower_reboot(arg0),
        Some(syscall::SyscallId::KPowerShutdown) => sc_kpower_shutdown(arg0),
        Some(syscall::SyscallId::KPowerSuspend) => sc_kpower_suspend(arg0),
        Some(syscall::SyscallId::KSyscallCount) => sc_ksyscall_count(),
        Some(syscall::SyscallId::KMilestoneCheck) => sc_kmilestone_check(),
        Some(_) => syscall_error(syscall::ENOSYS),
        None => syscall_error(syscall::ENOSYS),
    }
}



fn device_open(device_id: u64, access: u64) -> syscall::SyscallResult {
    let Ok(access) = u32::try_from(access) else {
        return syscall_error(syscall::EINVAL);
    };
    if access == 0 || access & !(syscall::DEVICE_ACCESS_READ | syscall::DEVICE_ACCESS_WRITE) != 0 {
        return syscall_error(syscall::EINVAL);
    }
    let (id, capabilities) = match device_id {
        id if id == u64::from(syscall::DEVICE_KEYBOARD) => {
            (syscall::DEVICE_KEYBOARD, syscall::DEVICE_ACCESS_READ)
        }
        id if id == u64::from(syscall::DEVICE_FRAMEBUFFER) => {
            (syscall::DEVICE_FRAMEBUFFER, syscall::DEVICE_ACCESS_WRITE)
        }
        _ => return syscall_error(syscall::ENODEV),
    };
    if access & !capabilities != 0 {
        return syscall_error(syscall::EACCES);
    }
    OPENED_DEVICE_IDS.fetch_or(1 << id, Ordering::Release);
    syscall::SyscallResult {
        value: (u64::from(id) << 32) | u64::from(access),
        error: 0,
    }
}

fn device_read(handle: u64, buffer: u64, length: u64) -> syscall::SyscallResult {
    let Some((device_id, access)) = decode_device_handle(handle) else {
        return syscall_error(syscall::EBADF);
    };
    if access & syscall::DEVICE_ACCESS_READ == 0 || device_id != syscall::DEVICE_KEYBOARD {
        return syscall_error(syscall::EACCES);
    }
    read_input_event(buffer, length)
}

fn close_handle(handle: u64) -> syscall::SyscallResult {
    // Device handles use a different encoding; validate them first.
    if let Some((device_id, _)) = decode_device_handle(handle) {
        OPENED_DEVICE_IDS.fetch_and(!(1 << device_id), Ordering::AcqRel);
        return syscall::SyscallResult { value: 0, error: 0 };
    }
    // M12: reject forged handle kinds/slots before any close path runs.
    let Some((kind, _slot)) = security::decode_handle(handle, MAX_OPEN_FILES as u32) else {
        return syscall_error(syscall::EBADF);
    };
    match kind {
        HANDLE_KIND_PIPE_R | HANDLE_KIND_PIPE_W => close_pipe_handle(handle),
        HANDLE_KIND_CHANNEL => channel_close(handle),
        HANDLE_KIND_SOCKET => close_socket_handle(handle),
        HANDLE_KIND_FILE => close_file_handle(handle),
        _ => syscall_error(syscall::EBADF),
    }
}

fn close_file_handle(handle: u64) -> syscall::SyscallResult {
    let Some(slot) = file_handle_slot(handle) else {
        return syscall_error(syscall::EBADF);
    };
    lock_kernel();
    unsafe {
        OPEN_FILES[slot] = OpenFile::empty();
    }
    unlock_kernel();
    syscall::SyscallResult { value: 0, error: 0 }
}

fn device_write(handle: u64, buffer: u64, length: u64) -> syscall::SyscallResult {
    let Some((device_id, access)) = decode_device_handle(handle) else {
        return syscall_error(syscall::EBADF);
    };
    if access & syscall::DEVICE_ACCESS_WRITE == 0 || device_id != syscall::DEVICE_FRAMEBUFFER {
        return syscall_error(syscall::EACCES);
    }
    write_console(1, buffer, length)
}

fn decode_device_handle(handle: u64) -> Option<(u32, u32)> {
    let device_id = u32::try_from(handle >> 32).ok()?;
    let access = u32::try_from(handle & u64::from(u32::MAX)).ok()?;
    let supported = match device_id {
        syscall::DEVICE_KEYBOARD => syscall::DEVICE_ACCESS_READ,
        syscall::DEVICE_FRAMEBUFFER => syscall::DEVICE_ACCESS_WRITE,
        _ => return None,
    };
    if access == 0 || access & !supported != 0 {
        return None;
    }
    if OPENED_DEVICE_IDS.load(Ordering::Acquire) & (1 << device_id) == 0 {
        return None;
    }
    Some((device_id, access))
}

fn syscall_error(error: u64) -> syscall::SyscallResult {
    syscall::SyscallResult {
        value: u64::MAX,
        error,
    }
}

fn set_priority(who: u64, priority: u64) -> syscall::SyscallResult {
    if who != 0 && who != 1 {
        return syscall_error(syscall::ESRCH);
    }
    let prio = priority as i64;
    if !(-20..=19).contains(&prio) {
        return syscall_error(syscall::EINVAL);
    }
    PROCESS_PRIORITY.store(prio as i32, Ordering::Relaxed);
    syscall::SyscallResult { value: 0, error: 0 }
}

fn get_priority(who: u64) -> syscall::SyscallResult {
    if who != 0 && who != 1 {
        return syscall_error(syscall::ESRCH);
    }
    syscall::SyscallResult {
        value: PROCESS_PRIORITY.load(Ordering::Relaxed) as u64,
        error: 0,
    }
}

fn align_up_page(value: u64) -> Option<u64> {
    value
        .checked_add(PAGE_SIZE - 1)
        .map(|v| v & !(PAGE_SIZE - 1))
}

unsafe fn current_pml4() -> Option<*mut u64> {
    unsafe {
        let root_physical = {
            let value: u64;
            asm!("mov {}, cr3", out(reg) value, options(nomem, nostack, preserves_flags));
            value & 0x000F_FFFF_FFFF_F000
        };
        let hhdm = core::ptr::addr_of!(HHDM_OFFSET).read_volatile();
        root_physical
            .checked_add(hhdm)
            .map(|root_virtual| root_virtual as *mut u64)
    }
}

unsafe fn ensure_user_page_mapping(virt: u64) -> bool {
    unsafe {
        let Some(pml4) = current_pml4() else {
            return false;
        };
        let pml4_idx = ((virt >> 39) & 0x1FF) as usize;
        let pdpt_idx = ((virt >> 30) & 0x1FF) as usize;
        let pd_idx = ((virt >> 21) & 0x1FF) as usize;
        let pt_idx = ((virt >> 12) & 0x1FF) as usize;

        let mut pml4e = pml4.add(pml4_idx).read_volatile();
        if pml4e & 1 == 0 {
            let Some((phys, _)) = allocate_page() else {
                return false;
            };
            pml4e = phys | 0x7 | PAGE_ENTRY_OWNED;
            pml4.add(pml4_idx).write_volatile(pml4e);
        } else if pml4e & 0x4 == 0 {
            pml4.add(pml4_idx).write_volatile(pml4e | 0x4);
            pml4e |= 0x4;
        }

        let hhdm = core::ptr::addr_of!(HHDM_OFFSET).read_volatile();
        let Some(pdpt_address) = (pml4e & 0x000F_FFFF_FFFF_F000).checked_add(hhdm) else {
            return false;
        };
        let pdpt = pdpt_address as *mut u64;
        let mut pdpte = pdpt.add(pdpt_idx).read_volatile();
        if pdpte & 1 == 0 {
            let Some((phys, _)) = allocate_page() else {
                return false;
            };
            pdpte = phys | 0x7 | PAGE_ENTRY_OWNED;
            pdpt.add(pdpt_idx).write_volatile(pdpte);
        } else if pdpte & 0x4 == 0 {
            pdpt.add(pdpt_idx).write_volatile(pdpte | 0x4);
            pdpte |= 0x4;
        }

        let Some(pd_address) = (pdpte & 0x000F_FFFF_FFFF_F000).checked_add(hhdm) else {
            return false;
        };
        let pd = pd_address as *mut u64;
        let mut pde = pd.add(pd_idx).read_volatile();
        if pde & 1 == 0 {
            let Some((phys, _)) = allocate_page() else {
                return false;
            };
            pde = phys | 0x7 | PAGE_ENTRY_OWNED;
            pd.add(pd_idx).write_volatile(pde);
        } else if pde & 0x4 == 0 {
            pd.add(pd_idx).write_volatile(pde | 0x4);
            pde |= 0x4;
        }

        let Some(pt_address) = (pde & 0x000F_FFFF_FFFF_F000).checked_add(hhdm) else {
            return false;
        };
        let pt = pt_address as *mut u64;
        let pte = pt.add(pt_idx).read_volatile();
        if pte & 1 == 0 {
            let Some((phys, _)) = allocate_page() else {
                return false;
            };
            pt.add(pt_idx)
                .write_volatile(phys | 0x7 | PAGE_ENTRY_OWNED);
            asm!("invlpg [{}]", in(reg) virt, options(nostack, preserves_flags));
        } else {
            return false;
        }
        true
    }
}

/// Map a physical MMIO page into the current kernel page tables at its HHDM
/// virtual address, with uncached (device) flags. Needed for memory-mapped
/// device BARs (e.g. AHCI) that Limine's HHDM does not cover.
pub fn map_mmio_page(phys: u64) -> bool {
    unsafe {
        let hhdm = core::ptr::addr_of!(HHDM_OFFSET).read_volatile();
        let phys = phys & 0x000F_FFFF_FFFF_F000;
        let Some(virt) = phys.checked_add(hhdm) else {
            return false;
        };
        let Some(pml4) = current_pml4() else {
            return false;
        };
        let i4 = ((virt >> 39) & 0x1FF) as usize;
        let i3 = ((virt >> 30) & 0x1FF) as usize;
        let i2 = ((virt >> 21) & 0x1FF) as usize;
        let i1 = ((virt >> 12) & 0x1FF) as usize;

        // device flags: present | rw | cache-disable | write-through
        let device_flags: u64 = 0x7 | (1 << 6) | (1 << 3);

        let mut pml4e = pml4.add(i4).read_volatile();
        if pml4e & 1 == 0 {
            let Some((table_phys, _)) = allocate_page() else {
                return false;
            };
            pml4e = table_phys | 0x7;
            pml4.add(i4).write_volatile(pml4e);
        }
        let Some(pdpt_va) = (pml4e & 0x000F_FFFF_FFFF_F000).checked_add(hhdm) else {
            return false;
        };
        let pdpt = pdpt_va as *mut u64;
        let mut pdpte = pdpt.add(i3).read_volatile();
        if pdpte & 1 == 0 {
            let Some((table_phys, _)) = allocate_page() else {
                return false;
            };
            pdpte = table_phys | 0x7;
            pdpt.add(i3).write_volatile(pdpte);
        }
        let Some(pd_va) = (pdpte & 0x000F_FFFF_FFFF_F000).checked_add(hhdm) else {
            return false;
        };
        let pd = pd_va as *mut u64;
        let mut pde = pd.add(i2).read_volatile();
        if pde & 1 == 0 {
            let Some((table_phys, _)) = allocate_page() else {
                return false;
            };
            pde = table_phys | 0x7;
            pd.add(i2).write_volatile(pde);
        }
        let Some(pt_va) = (pde & 0x000F_FFFF_FFFF_F000).checked_add(hhdm) else {
            return false;
        };
        let pt = pt_va as *mut u64;
        pt.add(i1).write_volatile(phys | device_flags);
        asm!("invlpg [{}]", in(reg) virt, options(nostack, preserves_flags));
        true
    }
}

unsafe fn unmap_user_page(virt: u64) -> bool {
    if !user_page_is_owned(virt) {
        return false;
    }

    unsafe {
        let hhdm = core::ptr::addr_of!(HHDM_OFFSET).read_volatile();
        let Some(root_address) = page_table_root().checked_add(hhdm) else {
            return false;
        };
        let indexes = [
            ((virt >> 39) & 0x1FF) as usize,
            ((virt >> 30) & 0x1FF) as usize,
            ((virt >> 21) & 0x1FF) as usize,
            ((virt >> 12) & 0x1FF) as usize,
        ];
        let pml4 = root_address as *mut u64;
        let pml4e = pml4.add(indexes[0]);
        let pml4_entry = pml4e.read_volatile();
        if pml4_entry & 0x5 != 0x5 {
            return false;
        }
        let Some(pdpt_address) = (pml4_entry & 0x000F_FFFF_FFFF_F000).checked_add(hhdm) else {
            return false;
        };
        let pdpt = pdpt_address as *mut u64;
        let pdpte = pdpt.add(indexes[1]);
        let pdpt_entry = pdpte.read_volatile();
        if pdpt_entry & 0x5 != 0x5 || pdpt_entry & (1 << 7) != 0 {
            return false;
        }
        let Some(pd_address) = (pdpt_entry & 0x000F_FFFF_FFFF_F000).checked_add(hhdm) else {
            return false;
        };
        let pd = pd_address as *mut u64;
        let pde = pd.add(indexes[2]);
        let pd_entry = pde.read_volatile();
        if pd_entry & 0x5 != 0x5 || pd_entry & (1 << 7) != 0 {
            return false;
        }
        let Some(pt_address) = (pd_entry & 0x000F_FFFF_FFFF_F000).checked_add(hhdm) else {
            return false;
        };
        let pt = pt_address as *mut u64;
        let leaf = pt.add(indexes[3]);
        let entry = leaf.read_volatile();
        if entry & 0x5 != 0x5 || entry & PAGE_ENTRY_OWNED == 0 {
            return false;
        }
        let physical = entry & 0x000F_FFFF_FFFF_F000;
        if physical < 0x10_0000 || physical & (PAGE_SIZE - 1) != 0 {
            return false;
        }
        leaf.write_volatile(0);
        asm!("invlpg [{}]", in(reg) virt, options(nostack, preserves_flags));
        if !free_page(physical) {
            return false;
        }
        prune_user_page_tables(virt)
    }
}

fn user_page_is_owned(virt: u64) -> bool {
    if virt & (PAGE_SIZE - 1) != 0 || !user_page_allows_access(virt, false) {
        return false;
    }

    let hhdm = unsafe { core::ptr::addr_of!(HHDM_OFFSET).read_volatile() };
    let Some(root_address) = page_table_root().checked_add(hhdm) else {
        return false;
    };
    let indexes = [
        ((virt >> 39) & 0x1FF) as usize,
        ((virt >> 30) & 0x1FF) as usize,
        ((virt >> 21) & 0x1FF) as usize,
        ((virt >> 12) & 0x1FF) as usize,
    ];
    let mut table = root_address as *const u64;
    for (level, index) in indexes.into_iter().enumerate() {
        let entry = unsafe { table.add(index).read_volatile() };
        if entry & 0x5 != 0x5 {
            return false;
        }
        if level == 3 {
            return entry & PAGE_ENTRY_OWNED != 0;
        }
        if entry & (1 << 7) != 0 {
            return false;
        }
        let physical = entry & 0x000F_FFFF_FFFF_F000;
        let Some(table_address) = physical.checked_add(hhdm) else {
            return false;
        };
        table = table_address as *const u64;
    }
    false
}

unsafe fn prune_user_page_tables(virt: u64) -> bool {
    unsafe {
        let hhdm = core::ptr::addr_of!(HHDM_OFFSET).read_volatile();
        let Some(root_address) = page_table_root().checked_add(hhdm) else {
            return false;
        };
        let indexes = [
            ((virt >> 39) & 0x1FF) as usize,
            ((virt >> 30) & 0x1FF) as usize,
            ((virt >> 21) & 0x1FF) as usize,
            ((virt >> 12) & 0x1FF) as usize,
        ];
        let pml4e = (root_address as *mut u64).add(indexes[0]);
        let pml4_entry = pml4e.read_volatile();
        if pml4_entry & 0x5 != 0x5 || pml4_entry & (1 << 7) != 0 {
            return true;
        }
        let pdpt_physical = pml4_entry & 0x000F_FFFF_FFFF_F000;
        let Some(pdpt_address) = pdpt_physical.checked_add(hhdm) else {
            return false;
        };
        let pdpt = pdpt_address as *mut u64;
        let pdpte = pdpt.add(indexes[1]);
        let pdpt_entry = pdpte.read_volatile();
        if pdpt_entry & 1 != 0 {
            if pdpt_entry & 0x4 == 0 || pdpt_entry & (1 << 7) != 0 {
                return false;
            }
            let pd_physical = pdpt_entry & 0x000F_FFFF_FFFF_F000;
            let Some(pd_address) = pd_physical.checked_add(hhdm) else {
                return false;
            };
            let pd = pd_address as *mut u64;
            let pde = pd.add(indexes[2]);
            let pd_entry = pde.read_volatile();
            if pd_entry & 1 != 0 {
                if pd_entry & 0x4 == 0 || pd_entry & (1 << 7) != 0 {
                    return false;
                }
                let pt_physical = pd_entry & 0x000F_FFFF_FFFF_F000;
                let Some(pt_address) = pt_physical.checked_add(hhdm) else {
                    return false;
                };
                let pt = pt_address as *const u64;
                if page_table_is_empty(pt) && pd_entry & PAGE_ENTRY_OWNED != 0 {
                    pde.write_volatile(0);
                    if !free_page(pt_physical) {
                        return false;
                    }
                }
            }
            if page_table_is_empty(pd) && pdpt_entry & PAGE_ENTRY_OWNED != 0 {
                pdpte.write_volatile(0);
                if !free_page(pd_physical) {
                    return false;
                }
            }
        }
        if page_table_is_empty(pdpt) && pml4_entry & PAGE_ENTRY_OWNED != 0 {
            pml4e.write_volatile(0);
            if !free_page(pdpt_physical) {
                return false;
            }
        }
        true
    }
}

unsafe fn page_table_is_empty(table: *const u64) -> bool {
    for index in 0..512 {
        if unsafe { table.add(index).read_volatile() } & 1 != 0 {
            return false;
        }
    }
    true
}

fn free_user_virtual_range(address: u64, length: u64) -> Result<(), u64> {
    lock_kernel();
    let heap_end = USER_HEAP_NEXT.load(Ordering::Acquire);
    let Some((_size, end)) =
        elf::checked_user_unmap_range(address, length, USER_STACK_TOP, heap_end, PAGE_SIZE)
    else {
        unlock_kernel();
        return Err(syscall::EINVAL);
    };

    let mut virt = address;
    while virt < end {
        if !user_page_is_owned(virt) {
            unlock_kernel();
            return Err(syscall::EINVAL);
        }
        virt += PAGE_SIZE;
    }

    virt = address;
    while virt < end {
        if !unsafe { unmap_user_page(virt) } {
            unlock_kernel();
            return Err(syscall::EIO);
        }
        virt += PAGE_SIZE;
    }
    if end == heap_end {
        USER_HEAP_NEXT.store(address, Ordering::Release);
    }
    unlock_kernel();
    Ok(())
}

fn memory_mapping_self_test() -> bool {
    let before = page_allocator_stats();
    let allocation = virtual_alloc(0, 2 * PAGE_SIZE, 0);
    if allocation.error != 0 {
        return false;
    }

    let after_allocation = page_allocator_stats();
    let first = allocation.value as *mut u64;
    let second = (allocation.value + PAGE_SIZE) as *mut u64;
    unsafe {
        first.write_volatile(0xA110_CAFE_0000_0001);
        second.write_volatile(0xA110_CAFE_0000_0002);
    }
    let contents_ok = unsafe {
        first.read_volatile() == 0xA110_CAFE_0000_0001
            && second.read_volatile() == 0xA110_CAFE_0000_0002
    };
    let released = free_user_virtual_range(allocation.value, 2 * PAGE_SIZE).is_ok();
    let unmapped = !user_page_is_owned(allocation.value);
    let after_release = page_allocator_stats();
    let duplicate_free_rejected =
        free_user_virtual_range(allocation.value, 2 * PAGE_SIZE) == Err(syscall::EINVAL);
    let unaligned_free_rejected =
        free_user_virtual_range(allocation.value + 1, PAGE_SIZE) == Err(syscall::EINVAL);
    let after_invalid_frees = page_allocator_stats();
    let reused_allocation = virtual_alloc(0, 2 * PAGE_SIZE, 0);
    let reused_same_address =
        reused_allocation.error == 0 && reused_allocation.value == allocation.value;
    let reused_released = reused_allocation.error == 0
        && free_user_virtual_range(reused_allocation.value, 2 * PAGE_SIZE).is_ok();
    contents_ok
        && released
        && unmapped
        && duplicate_free_rejected
        && unaligned_free_rejected
        && reused_same_address
        && reused_released
        && after_allocation.0 == before.0
        && after_allocation.1 > before.1
        && after_release == before
        && after_invalid_frees == before
        && page_allocator_stats() == before
}

fn virtual_alloc(_hint: u64, length: u64, _prot: u64) -> syscall::SyscallResult {
    if length == 0 {
        return syscall_error(syscall::EINVAL);
    }
    let Some(size) = align_up_page(length) else {
        return syscall_error(syscall::ENOMEM);
    };
    let pages = size / PAGE_SIZE;
    lock_kernel();
    let base = USER_HEAP_NEXT.load(Ordering::Relaxed);
    let Some(end) = base.checked_add(size) else {
        unlock_kernel();
        return syscall_error(syscall::ENOMEM);
    };
    if end > 0x0000_8000_0000_0000 {
        unlock_kernel();
        return syscall_error(syscall::ENOMEM);
    }
    for i in 0..pages {
        let virt = base + i * PAGE_SIZE;
        let ok = unsafe { ensure_user_page_mapping(virt) };
        if !ok {
            let _ = unsafe { prune_user_page_tables(virt) };
            for rollback in 0..i {
                let rollback_virt = base + rollback * PAGE_SIZE;
                let _ = unsafe { unmap_user_page(rollback_virt) };
            }
            unlock_kernel();
            return syscall_error(syscall::ENOMEM);
        }
    }
    USER_HEAP_NEXT.store(end, Ordering::Relaxed);
    unlock_kernel();
    syscall::SyscallResult {
        value: base,
        error: 0,
    }
}

fn virtual_free(address: u64, length: u64) -> syscall::SyscallResult {
    match free_user_virtual_range(address, length) {
        Ok(()) => syscall::SyscallResult { value: 0, error: 0 },
        Err(error) => syscall_error(error),
    }
}

fn virtual_protect(address: u64, length: u64, _prot: u64) -> syscall::SyscallResult {
    if length == 0 || address == 0 {
        return syscall_error(syscall::EINVAL);
    }
    let Some(size) = align_up_page(length) else {
        return syscall_error(syscall::EINVAL);
    };
    let heap_end = USER_HEAP_NEXT.load(Ordering::Relaxed);
    let Some(end) = address.checked_add(size) else {
        return syscall_error(syscall::EINVAL);
    };
    if address < USER_CODE_BASE || end > heap_end {
        return syscall_error(syscall::ENOMEM);
    }
    syscall_error(syscall::ENOTSUP)
}

fn truncate_handle(handle: u64, _length: u64) -> syscall::SyscallResult {
    let kind = handle_kind(handle);
    match kind {
        HANDLE_KIND_PIPE_R | HANDLE_KIND_PIPE_W | HANDLE_KIND_CHANNEL | HANDLE_KIND_SOCKET => {
            syscall_error(syscall::ENOTSUP)
        }
        _ => {
            if decode_device_handle(handle).is_some() {
                syscall_error(syscall::ENOTSUP)
            } else {
                syscall_error(syscall::EBADF)
            }
        }
    }
}

fn fstat_handle(handle: u64, out_ptr: u64) -> syscall::SyscallResult {
    let size = core::mem::size_of::<syscall::FileStat>();
    if !valid_user_range_access(out_ptr, size, true) {
        return syscall_error(syscall::EFAULT);
    }
    let kind = handle_kind(handle);
    let stat = match kind {
        HANDLE_KIND_PIPE_R | HANDLE_KIND_PIPE_W | HANDLE_KIND_CHANNEL => syscall::FileStat {
            size: 0,
            mode: 0o666,
            flags: 1,
        },
        HANDLE_KIND_SOCKET => syscall::FileStat {
            size: 0,
            mode: 0o666,
            flags: 2,
        },
        HANDLE_KIND_FILE => {
            let Some(slot) = file_handle_slot(handle) else {
                return syscall_error(syscall::EBADF);
            };
            let open_file = unsafe { OPEN_FILES[slot] };
            let (fsize, is_dir) = if open_file.is_ntfs {
                let Ok(path) = core::str::from_utf8(&open_file.path[..open_file.path_len]) else {
                    return syscall_error(syscall::EINVAL);
                };
                match ntfs::metadata(path) {
                    Ok(metadata) => metadata,
                    Err(error) => return syscall_error(ntfs_errno(error)),
                }
            } else {
                let fs_idx = open_file.fs_index;
                if fs_idx >= MAX_FS_FILES {
                    return syscall_error(syscall::EBADF);
                }
                unsafe { (FS_FILES[fs_idx].size as u64, FS_FILES[fs_idx].is_dir) }
            };
            syscall::FileStat {
                size: fsize,
                mode: if is_dir { 0o755 } else { 0o644 },
                flags: if is_dir { 1 } else { 0 },
            }
        }
        _ => {
            if decode_device_handle(handle).is_some() || handle <= 2 {
                syscall::FileStat {
                    size: 0,
                    mode: 0o666,
                    flags: 0,
                }
            } else {
                return syscall_error(syscall::EBADF);
            }
        }
    };
    unsafe {
        core::ptr::copy_nonoverlapping(
            core::ptr::addr_of!(stat).cast::<u8>(),
            out_ptr as *mut u8,
            size,
        );
    }
    syscall::SyscallResult { value: 0, error: 0 }
}

fn pipe_create(out_ptr: u64) -> syscall::SyscallResult {
    let size = core::mem::size_of::<[u64; 2]>();
    if !valid_user_range_access(out_ptr, size, true) {
        return syscall_error(syscall::EFAULT);
    }
    lock_kernel();
    let mut slot_idx = None;
    for i in 0..MAX_PIPES {
        if unsafe { !PIPES[i].used } {
            slot_idx = Some(i);
            break;
        }
    }
    let Some(slot_idx) = slot_idx else {
        unlock_kernel();
        return syscall_error(syscall::ENOMEM);
    };
    unsafe {
        PIPES[slot_idx] = PipeSlot {
            used: true,
            read_open: true,
            write_open: true,
            head: 0,
            len: 0,
            buf: [0; PIPE_BUF_SIZE],
        };
    }
    unlock_kernel();
    let handles = [
        make_handle(HANDLE_KIND_PIPE_R, slot_idx as u32),
        make_handle(HANDLE_KIND_PIPE_W, slot_idx as u32),
    ];
    unsafe {
        core::ptr::copy_nonoverlapping(handles.as_ptr().cast::<u8>(), out_ptr as *mut u8, size);
    }
    syscall::SyscallResult { value: 0, error: 0 }
}

fn close_pipe_handle(handle: u64) -> syscall::SyscallResult {
    let slot = handle_slot(handle);
    if slot >= MAX_PIPES {
        return syscall_error(syscall::EBADF);
    }
    lock_kernel();
    let pipe = unsafe { &mut PIPES[slot] };
    if !pipe.used {
        unlock_kernel();
        return syscall_error(syscall::EBADF);
    }
    match handle_kind(handle) {
        HANDLE_KIND_PIPE_R => pipe.read_open = false,
        HANDLE_KIND_PIPE_W => pipe.write_open = false,
        _ => {
            unlock_kernel();
            return syscall_error(syscall::EBADF);
        }
    }
    if !pipe.read_open && !pipe.write_open {
        *pipe = PipeSlot::empty();
    }
    unlock_kernel();
    syscall::SyscallResult { value: 0, error: 0 }
}

fn pipe_read(slot: usize, buffer: u64, length: usize) -> syscall::SyscallResult {
    lock_kernel();
    let pipe = unsafe { &mut PIPES[slot] };
    if !pipe.used || !pipe.read_open {
        unlock_kernel();
        return syscall_error(syscall::EBADF);
    }
    if pipe.len == 0 {
        let write_open = pipe.write_open;
        unlock_kernel();
        return if write_open {
            syscall::SyscallResult { value: 0, error: 0 }
        } else {
            syscall::SyscallResult { value: 0, error: 0 }
        };
    }
    let to_read = core::cmp::min(length, pipe.len);
    let mut tmp = [0u8; PIPE_BUF_SIZE];
    for i in 0..to_read {
        tmp[i] = pipe.buf[(pipe.head + i) % PIPE_BUF_SIZE];
    }
    pipe.head = (pipe.head + to_read) % PIPE_BUF_SIZE;
    pipe.len -= to_read;
    unlock_kernel();
    unsafe {
        core::ptr::copy_nonoverlapping(tmp.as_ptr(), buffer as *mut u8, to_read);
    }
    syscall::SyscallResult {
        value: to_read as u64,
        error: 0,
    }
}

fn pipe_write(slot: usize, buffer: u64, length: usize) -> syscall::SyscallResult {
    lock_kernel();
    let pipe = unsafe { &mut PIPES[slot] };
    if !pipe.used || !pipe.write_open {
        unlock_kernel();
        return syscall_error(syscall::EBADF);
    }
    if !pipe.read_open {
        unlock_kernel();
        return syscall_error(syscall::EPIPE);
    }
    let space = PIPE_BUF_SIZE - pipe.len;
    let to_write = core::cmp::min(length, space);
    let mut tmp = [0u8; PIPE_BUF_SIZE];
    unsafe {
        core::ptr::copy_nonoverlapping(buffer as *const u8, tmp.as_mut_ptr(), to_write);
    }
    for i in 0..to_write {
        let idx = (pipe.head + pipe.len + i) % PIPE_BUF_SIZE;
        pipe.buf[idx] = tmp[i];
    }
    pipe.len += to_write;
    unlock_kernel();
    syscall::SyscallResult {
        value: to_write as u64,
        error: 0,
    }
}

fn channel_pair_create(out_ptr: u64, _flags: u64) -> syscall::SyscallResult {
    let size = core::mem::size_of::<[u64; 2]>();
    if !valid_user_range_access(out_ptr, size, true) {
        return syscall_error(syscall::EFAULT);
    }
    lock_kernel();
    let mut slots = [usize::MAX; 2];
    let mut found = 0;
    for i in 0..MAX_CHANNELS {
        if unsafe { !CHANNELS[i].used } {
            slots[found] = i;
            found += 1;
            if found == 2 {
                break;
            }
        }
    }
    if found < 2 {
        unlock_kernel();
        return syscall_error(syscall::ENOMEM);
    }
    for &slot in &slots {
        let peer = if slot == slots[0] { slots[1] } else { slots[0] };
        unsafe {
            CHANNELS[slot] = ChannelSlot {
                used: true,
                peer,
                head: 0,
                len: 0,
                buf: [0; CHANNEL_BUF_SIZE],
            };
        }
    }
    unlock_kernel();
    let handles = [
        make_handle(HANDLE_KIND_CHANNEL, slots[0] as u32),
        make_handle(HANDLE_KIND_CHANNEL, slots[1] as u32),
    ];
    unsafe {
        core::ptr::copy_nonoverlapping(handles.as_ptr().cast::<u8>(), out_ptr as *mut u8, size);
    }
    syscall::SyscallResult { value: 0, error: 0 }
}

fn channel_send(handle: u64, buffer: u64, length: u64, _flags: u64) -> syscall::SyscallResult {
    if handle_kind(handle) != HANDLE_KIND_CHANNEL {
        return syscall_error(syscall::EBADF);
    }
    let Ok(len) = usize::try_from(length) else {
        return syscall_error(syscall::EINVAL);
    };
    if len == 0 {
        return syscall::SyscallResult { value: 0, error: 0 };
    }
    if !valid_user_range_access(buffer, len, false) {
        return syscall_error(syscall::EFAULT);
    }
    let slot = handle_slot(handle);
    if slot >= MAX_CHANNELS {
        return syscall_error(syscall::EBADF);
    }
    lock_kernel();
    let channels = unsafe { core::ptr::addr_of_mut!(CHANNELS).cast::<ChannelSlot>() };
    let endpoint = unsafe { channels.add(slot) };
    if !unsafe { (*endpoint).used } {
        unlock_kernel();
        return syscall_error(syscall::EBADF);
    }
    let peer = unsafe { (*endpoint).peer };
    if peer >= MAX_CHANNELS || peer == slot {
        unlock_kernel();
        return syscall_error(syscall::ENOTCONN);
    }
    let destination = unsafe { channels.add(peer) };
    if !unsafe { (*destination).used } {
        unlock_kernel();
        return syscall_error(syscall::EPIPE);
    }
    let space = CHANNEL_BUF_SIZE - unsafe { (*destination).len };
    let to_write = core::cmp::min(len, space);
    if to_write == 0 {
        unlock_kernel();
        return syscall_error(syscall::EAGAIN);
    }
    let mut tmp = [0u8; CHANNEL_BUF_SIZE];
    unsafe {
        core::ptr::copy_nonoverlapping(buffer as *const u8, tmp.as_mut_ptr(), to_write);
    }
    for i in 0..to_write {
        let idx = unsafe { ((*destination).head + (*destination).len + i) % CHANNEL_BUF_SIZE };
        unsafe { (*destination).buf[idx] = tmp[i] };
    }
    unsafe { (*destination).len += to_write };
    unlock_kernel();
    syscall::SyscallResult {
        value: to_write as u64,
        error: 0,
    }
}

fn channel_receive(handle: u64, buffer: u64, length: u64, _flags: u64) -> syscall::SyscallResult {
    if handle_kind(handle) != HANDLE_KIND_CHANNEL {
        return syscall_error(syscall::EBADF);
    }
    let Ok(len) = usize::try_from(length) else {
        return syscall_error(syscall::EINVAL);
    };
    if len == 0 {
        return syscall::SyscallResult { value: 0, error: 0 };
    }
    if !valid_user_range_access(buffer, len, true) {
        return syscall_error(syscall::EFAULT);
    }
    let slot = handle_slot(handle);
    if slot >= MAX_CHANNELS {
        return syscall_error(syscall::EBADF);
    }
    lock_kernel();
    let channels = unsafe { core::ptr::addr_of_mut!(CHANNELS).cast::<ChannelSlot>() };
    let endpoint = unsafe { channels.add(slot) };
    if !unsafe { (*endpoint).used } {
        unlock_kernel();
        return syscall_error(syscall::EBADF);
    }
    if unsafe { (*endpoint).len == 0 } {
        let peer = unsafe { (*endpoint).peer };
        let peer_open = peer < MAX_CHANNELS && unsafe { (*channels.add(peer)).used };
        unlock_kernel();
        return if peer_open {
            syscall_error(syscall::EAGAIN)
        } else {
            syscall::SyscallResult { value: 0, error: 0 }
        };
    }
    let to_read = core::cmp::min(len, unsafe { (*endpoint).len });
    let mut tmp = [0u8; CHANNEL_BUF_SIZE];
    for i in 0..to_read {
        let idx = unsafe { ((*endpoint).head + i) % CHANNEL_BUF_SIZE };
        tmp[i] = unsafe { (*endpoint).buf[idx] };
    }
    unsafe {
        (*endpoint).head = ((*endpoint).head + to_read) % CHANNEL_BUF_SIZE;
        (*endpoint).len -= to_read;
    }
    unlock_kernel();
    unsafe {
        core::ptr::copy_nonoverlapping(tmp.as_ptr(), buffer as *mut u8, to_read);
    }
    syscall::SyscallResult {
        value: to_read as u64,
        error: 0,
    }
}

fn channel_close(handle: u64) -> syscall::SyscallResult {
    if handle_kind(handle) != HANDLE_KIND_CHANNEL {
        return syscall_error(syscall::EBADF);
    }
    let slot = handle_slot(handle);
    if slot >= MAX_CHANNELS {
        return syscall_error(syscall::EBADF);
    }
    lock_kernel();
    let ch = unsafe { &mut CHANNELS[slot] };
    if !ch.used {
        unlock_kernel();
        return syscall_error(syscall::EBADF);
    }
    *ch = ChannelSlot::empty();
    unlock_kernel();
    syscall::SyscallResult { value: 0, error: 0 }
}

fn shared_memory_create(size: u64, _flags: u64) -> syscall::SyscallResult {
    if size == 0 {
        return syscall_error(syscall::EINVAL);
    }
    let Some(aligned) = align_up_page(size) else {
        return syscall_error(syscall::ENOMEM);
    };
    // Shared memory is modeled as user-mapped memory; return mapped base as handle value.
    let alloc = virtual_alloc(0, aligned, 0);
    if alloc.error != 0 {
        return alloc;
    }
    syscall::SyscallResult {
        value: alloc.value,
        error: 0,
    }
}

fn socket_create(domain: u64, socket_type: u64, protocol: u64) -> syscall::SyscallResult {
    let Ok(domain) = u32::try_from(domain) else {
        return syscall_error(syscall::EAFNOSUPPORT);
    };
    let Ok(socket_type) = u32::try_from(socket_type) else {
        return syscall_error(syscall::EINVAL);
    };
    let Ok(protocol) = u32::try_from(protocol) else {
        return syscall_error(syscall::EINVAL);
    };
    if domain != syscall::AF_INET {
        return syscall_error(syscall::EAFNOSUPPORT);
    }
    if socket_type != syscall::SOCK_STREAM && socket_type != syscall::SOCK_DGRAM {
        return syscall_error(syscall::ENOTSUP);
    }
    lock_kernel();
    let mut slot_idx = None;
    for i in 0..MAX_SOCKETS {
        if unsafe { !SOCKETS[i].used } {
            slot_idx = Some(i);
            break;
        }
    }
    let Some(slot_idx) = slot_idx else {
        unlock_kernel();
        return syscall_error(syscall::ENOMEM);
    };
    unsafe {
        SOCKETS[slot_idx] = SocketSlot {
            used: true,
            domain,
            socket_type,
            protocol,
            bound: false,
            listening: false,
            connected: false,
        };
    }
    unlock_kernel();
    syscall::SyscallResult {
        value: make_handle(HANDLE_KIND_SOCKET, slot_idx as u32),
        error: 0,
    }
}

fn socket_handle(handle: u64) -> Option<usize> {
    if handle_kind(handle) != HANDLE_KIND_SOCKET {
        return None;
    }
    let slot = handle_slot(handle);
    if slot >= MAX_SOCKETS {
        return None;
    }
    let used = unsafe { SOCKETS[slot].used };
    if !used { None } else { Some(slot) }
}

fn socket_bind(handle: u64, _addr_ptr: u64, addr_len: u64) -> syscall::SyscallResult {
    let Some(slot) = socket_handle(handle) else {
        return syscall_error(syscall::EBADF);
    };
    if addr_len == 0 {
        return syscall_error(syscall::EINVAL);
    }
    lock_kernel();
    unsafe { SOCKETS[slot].bound = true };
    unlock_kernel();
    // No network stack in freestanding kernel; binding is recorded locally.
    syscall::SyscallResult { value: 0, error: 0 }
}

fn socket_listen(handle: u64, _backlog: u64) -> syscall::SyscallResult {
    let Some(slot) = socket_handle(handle) else {
        return syscall_error(syscall::EBADF);
    };
    lock_kernel();
    let sock = unsafe { &mut SOCKETS[slot] };
    if !sock.bound {
        unlock_kernel();
        return syscall_error(syscall::EINVAL);
    }
    sock.listening = true;
    unlock_kernel();
    syscall::SyscallResult { value: 0, error: 0 }
}

fn socket_accept(handle: u64, _addr_ptr: u64, _addr_len_ptr: u64) -> syscall::SyscallResult {
    let Some(slot) = socket_handle(handle) else {
        return syscall_error(syscall::EBADF);
    };
    let listening = unsafe { SOCKETS[slot].listening };
    if !listening {
        return syscall_error(syscall::EINVAL);
    }
    // No network stack/connection queue in freestanding kernel.
    syscall_error(syscall::EAGAIN)
}

fn socket_connect(handle: u64, _addr_ptr: u64, addr_len: u64) -> syscall::SyscallResult {
    let Some(_slot) = socket_handle(handle) else {
        return syscall_error(syscall::EBADF);
    };
    if addr_len == 0 {
        return syscall_error(syscall::EINVAL);
    }
    // No network stack in freestanding kernel.
    syscall_error(syscall::ENOTCONN)
}

fn close_socket_handle(handle: u64) -> syscall::SyscallResult {
    let Some(slot) = socket_handle(handle) else {
        return syscall_error(syscall::EBADF);
    };
    lock_kernel();
    unsafe { SOCKETS[slot] = SocketSlot::empty() };
    unlock_kernel();
    syscall::SyscallResult { value: 0, error: 0 }
}

pub(crate) fn reboot_system(cmd: u64) -> syscall::SyscallResult {
    match cmd {
        0 => unsafe {
            // Keyboard controller reset pulse.
            asm!("out dx, al", in("dx") 0x64u16, in("al") 0xFEu8, options(nomem, nostack, preserves_flags));
            // ACPI reset via 0xCF9 as fallback.
            asm!("out dx, al", in("dx") 0xCF9u16, in("al") 0x06u8, options(nomem, nostack, preserves_flags));
        },
        1 => unsafe {
            // QEMU/Bochs shutdown ports.
            asm!("out dx, ax", in("dx") 0x604u16, in("ax") 0x2000u16, options(nomem, nostack, preserves_flags));
            asm!("out dx, ax", in("dx") 0xB004u16, in("ax") 0x2000u16, options(nomem, nostack, preserves_flags));
        },
        _ => return syscall_error(syscall::EINVAL),
    }
    // If control returns, halt.
    loop {
        unsafe {
            asm!("hlt", options(nomem, nostack, preserves_flags));
        }
    }
}

fn storage_mount_fs() {
    let Some(sector_count) = storage::initialize() else {
        debug_write("M10 ATA primary-channel disk: absent\n");
        STORAGE_VOLUME_STATE.store(STORAGE_VOLUME_UNAVAILABLE, Ordering::Release);
        return;
    };
    if sector_count < STORAGE_REQUIRED_SECTORS {
        debug_write("M10 ATA disk too small\n");
        STORAGE_VOLUME_STATE.store(STORAGE_VOLUME_TOO_SMALL, Ordering::Release);
        return;
    }
    debug_write("M10 ATA primary-channel disk: found\n");

    match storage::find_ntfs_partition() {
        Ok(Some(_)) => {
            match ntfs::mount_read_only() {
                Ok(()) => debug_write("M10 NTFS mounted read-only; NTFS path routing active\n"),
                Err(ntfs::MountError::PartitionScan) => {
                    debug_write("M10 NTFS partition scan failed during mount\n");
                }
                Err(ntfs::MountError::NoNtfsPartition) => {
                    debug_write("M10 NTFS partition disappeared during mount\n");
                }
                Err(ntfs::MountError::VolumeTooLarge) => {
                    debug_write("M10 NTFS volume exceeds current kernel heap limit\n");
                }
                Err(ntfs::MountError::UnsafeVolumeFlags) => {
                    debug_write("M10 NTFS unsafe volume flags; refusing mount\n");
                }
                Err(ntfs::MountError::HibernatedVolume) => {
                    debug_write("M10 NTFS hibernated volume detected; refusing mount\n");
                }
                Err(ntfs::MountError::HibernationCheckFailed(_)) => {
                    debug_write("M10 NTFS hibernation check failed; refusing mount\n");
                }
                Err(ntfs::MountError::WalRecovery(_)) => {
                    debug_write("M10 NTFS unsafe WAL journal; refusing mount\n");
                }
                Err(ntfs::MountError::Ntfs(_)) => {
                    debug_write("M10 NTFS mount failed validation\n");
                }
            }
            STORAGE_VOLUME_STATE.store(STORAGE_VOLUME_UNAVAILABLE, Ordering::Release);
        }
        Ok(None) => {
            debug_write("M10 NTFS root not found; no AlphaFS fallback\n");
            STORAGE_VOLUME_STATE.store(STORAGE_VOLUME_UNAVAILABLE, Ordering::Release);
        }
        Err(_) => {
            debug_write("M10 partition scan failed; refusing filesystem writes\n");
            STORAGE_VOLUME_STATE.store(STORAGE_VOLUME_CORRUPT, Ordering::Release);
        }
    }

    if STORAGE_VOLUME_STATE.load(Ordering::Acquire) != STORAGE_VOLUME_FRESH {
        return;
    }

    let mut best: Option<(usize, u64, usize, u32)> = None;
    let mut legacy_best: Option<(u64, u64, usize)> = None;
    let mut invalid_slot_seen = false;
    for slot in 0..2 {
        let base = storage_slot_base(slot);
        match storage_validate_slot(base) {
            Ok(Some((generation, payload_len, record_count, 2))) => {
                if best.map_or(true, |(_, best_generation, _, _)| generation > best_generation) {
                    best = Some((slot, generation, payload_len, record_count));
                }
            }
            Ok(Some((generation, payload_len, _, 1))) if slot == 0 => {
                legacy_best = Some((base, generation, payload_len));
            }
            Ok(Some(_)) => invalid_slot_seen = true,
            Ok(None) => {}
            Err(()) => invalid_slot_seen = true,
        }
    }

    if let Some((slot, generation, payload_len, record_count)) = best {
        let base = storage_slot_base(slot);
        if !storage_read_payload(base, payload_len)
            || !storage_decode_payload(payload_len, record_count as usize)
        {
            STORAGE_VOLUME_STATE.store(STORAGE_VOLUME_CORRUPT, Ordering::Release);
            return;
        }
        STORAGE_ACTIVE_SLOT.store(slot as u8, Ordering::Relaxed);
        STORAGE_GENERATION.store(generation, Ordering::Relaxed);
        STORAGE_VOLUME_STATE.store(STORAGE_VOLUME_MOUNTED, Ordering::Release);
        debug_write("M10 AlphaFS: mounted\n");
        return;
    }

    match storage_validate_slot(LEGACY_SLOT_SECTORS) {
        Ok(Some((generation, payload_len, _, 1))) => {
            if legacy_best.map_or(true, |(_, best_generation, _)| generation > best_generation) {
                legacy_best = Some((LEGACY_SLOT_SECTORS, generation, payload_len));
            }
        }
        Ok(Some(_)) => invalid_slot_seen = true,
        Ok(None) => {}
        Err(()) => invalid_slot_seen = true,
    }

    if let Some((base, generation, payload_len)) = legacy_best {
        if !storage_read_payload(base, payload_len) || !storage_decode_legacy_payload() {
            STORAGE_VOLUME_STATE.store(STORAGE_VOLUME_CORRUPT, Ordering::Release);
            return;
        }
        STORAGE_ACTIVE_SLOT.store(0, Ordering::Relaxed);
        STORAGE_GENERATION.store(generation, Ordering::Relaxed);
        STORAGE_VOLUME_STATE.store(STORAGE_VOLUME_MOUNTED, Ordering::Release);
        debug_write("M10 AlphaFS: legacy snapshot mounted\n");
    } else if invalid_slot_seen {
        STORAGE_VOLUME_STATE.store(STORAGE_VOLUME_CORRUPT, Ordering::Release);
        debug_write("M10 AlphaFS: invalid volume\n");
    } else {
        STORAGE_VOLUME_STATE.store(STORAGE_VOLUME_UNAVAILABLE, Ordering::Release);
    }
}

fn storage_validate_slot(base: u64) -> Result<Option<(u64, usize, u32, u32)>, ()> {
    let mut header = [0u8; 512];
    if !storage::read_sector(base, &mut header) {
        return Err(());
    }
    if header.iter().all(|&byte| byte == 0) {
        return Ok(None);
    }
    if &header[..8] != b"ALPHAFS1" {
        return Err(());
    }
    let version = storage_read_u32(&header, 8);
    let generation = storage_read_u64(&header, 12);
    let payload_len = storage_read_u32(&header, 20) as usize;
    let checksum = storage_read_u32(&header, 24);
    let record_count = storage_read_u32(&header, 28);
    let valid = match version {
        1 => {
            payload_len == LEGACY_PAYLOAD_SIZE
                && storage_read_payload(base, payload_len)
                && storage_checksum(payload_len) == checksum
                && storage_validate_legacy_payload()
        }
        2 => {
            payload_len <= STORAGE_MAX_PAYLOAD_SIZE
                && storage_read_payload(base, payload_len)
                && storage_checksum(payload_len) == checksum
                && storage_validate_payload(payload_len, record_count as usize)
        }
        _ => false,
    };
    if !valid {
        return Err(());
    }
    Ok(Some((generation, payload_len, record_count, version)))
}

fn storage_read_payload(base: u64, payload_len: usize) -> bool {
    let buffer = core::ptr::addr_of_mut!(STORAGE_BUFFER).cast::<u8>();
    let mut sector = [0u8; 512];
    let mut offset = 0usize;
    while offset < payload_len {
        if !storage::read_sector(base + 1 + (offset / 512) as u64, &mut sector) {
            return false;
        }
        let length = core::cmp::min(512, payload_len - offset);
        unsafe {
            core::ptr::copy_nonoverlapping(sector.as_ptr(), buffer.add(offset), length);
        }
        offset += length;
    }
    true
}

fn storage_validate_payload(payload_len: usize, record_count: usize) -> bool {
    if record_count > MAX_FS_FILES || payload_len > STORAGE_MAX_PAYLOAD_SIZE {
        return false;
    }
    let payload = unsafe {
        core::slice::from_raw_parts(core::ptr::addr_of!(STORAGE_BUFFER).cast::<u8>(), payload_len)
    };
    let mut cursor = 0usize;
    let mut name_ranges = [(0usize, 0usize); MAX_FS_FILES];
    for index in 0..record_count {
        let Some(header_end) = cursor.checked_add(STORAGE_RECORD_HEADER_SIZE) else {
            return false;
        };
        if header_end > payload_len {
            return false;
        }
        let name_len = u16::from_le_bytes([payload[cursor], payload[cursor + 1]]) as usize;
        let flags = u16::from_le_bytes([payload[cursor + 2], payload[cursor + 3]]);
        let size = storage_read_u32(payload, cursor + 4) as usize;
        if name_len == 0 || name_len > 64 || flags > 1 || size > MAX_FILE_SIZE {
            return false;
        }
        if flags == 1 && size != 0 {
            return false;
        }
        let name_start = header_end;
        let Some(data_start) = name_start.checked_add(name_len) else {
            return false;
        };
        let Some(record_end) = data_start.checked_add(size) else {
            return false;
        };
        if record_end > payload_len {
            return false;
        }
        for previous in 0..index {
            let (previous_start, previous_len) = name_ranges[previous];
            if previous_len == name_len
                && payload[previous_start..previous_start + previous_len]
                    == payload[name_start..name_start + name_len]
            {
                return false;
            }
        }
        name_ranges[index] = (name_start, name_len);
        cursor = record_end;
    }
    cursor == payload_len
}

fn storage_validate_legacy_payload() -> bool {
    let payload = unsafe {
        core::slice::from_raw_parts(
            core::ptr::addr_of!(STORAGE_BUFFER).cast::<u8>(),
            LEGACY_PAYLOAD_SIZE,
        )
    };
    for index in 0..LEGACY_FS_FILES {
        let offset = index * LEGACY_RECORD_SIZE;
        let used = payload[offset];
        let is_dir = payload[offset + 1];
        let name_len = u16::from_le_bytes([payload[offset + 2], payload[offset + 3]]) as usize;
        let size = storage_read_u32(payload, offset + 4) as usize;
        if used > 1 || is_dir > 1 || name_len > 64 || size > LEGACY_FILE_SIZE {
            return false;
        }
        if used == 0 {
            if is_dir != 0 || name_len != 0 || size != 0 {
                return false;
            }
            continue;
        }
        if name_len == 0 || (is_dir != 0 && size != 0) {
            return false;
        }
        let name = &payload[offset + 8..offset + 8 + name_len];
        for previous in 0..index {
            let previous_offset = previous * LEGACY_RECORD_SIZE;
            if payload[previous_offset] == 1 {
                let previous_len = u16::from_le_bytes([
                    payload[previous_offset + 2],
                    payload[previous_offset + 3],
                ]) as usize;
                if previous_len == name_len
                    && &payload[previous_offset + 8..previous_offset + 8 + previous_len] == name
                {
                    return false;
                }
            }
        }
    }
    true
}

fn storage_decode_payload(payload_len: usize, record_count: usize) -> bool {
    if !storage_validate_payload(payload_len, record_count) {
        return false;
    }
    let payload = unsafe {
        core::slice::from_raw_parts(core::ptr::addr_of!(STORAGE_BUFFER).cast::<u8>(), payload_len)
    };
    let files = core::ptr::addr_of_mut!(FS_FILES).cast::<FsFile>();
    unsafe {
        for index in 0..MAX_FS_FILES {
            files.add(index).write(FsFile::empty());
        }
    }
    let mut cursor = 0usize;
    for index in 0..record_count {
        let name_len = u16::from_le_bytes([payload[cursor], payload[cursor + 1]]) as usize;
        let is_dir = u16::from_le_bytes([payload[cursor + 2], payload[cursor + 3]]) == 1;
        let size = storage_read_u32(payload, cursor + 4) as usize;
        let name_start = cursor + STORAGE_RECORD_HEADER_SIZE;
        let data_start = name_start + name_len;
        unsafe {
            let file = &mut *files.add(index);
            file.used = true;
            file.is_dir = is_dir;
            file.name_len = name_len;
            file.name[..name_len].copy_from_slice(&payload[name_start..data_start]);
            file.size = size;
            file.data[..size].copy_from_slice(&payload[data_start..data_start + size]);
        }
        cursor = data_start + size;
    }
    true
}

fn storage_decode_legacy_payload() -> bool {
    if !storage_validate_legacy_payload() {
        return false;
    }
    let payload = unsafe {
        core::slice::from_raw_parts(
            core::ptr::addr_of!(STORAGE_BUFFER).cast::<u8>(),
            LEGACY_PAYLOAD_SIZE,
        )
    };
    let files = core::ptr::addr_of_mut!(FS_FILES).cast::<FsFile>();
    unsafe {
        for index in 0..MAX_FS_FILES {
            files.add(index).write(FsFile::empty());
        }
        for index in 0..LEGACY_FS_FILES {
            let offset = index * LEGACY_RECORD_SIZE;
            if payload[offset] == 0 {
                continue;
            }
            let file = &mut *files.add(index);
            file.used = true;
            file.is_dir = payload[offset + 1] != 0;
            file.name_len =
                u16::from_le_bytes([payload[offset + 2], payload[offset + 3]]) as usize;
            file.size = storage_read_u32(payload, offset + 4) as usize;
            file.name.copy_from_slice(&payload[offset + 8..offset + 72]);
            file.data[..file.size].copy_from_slice(
                &payload[offset + 72..offset + 72 + file.size],
            );
        }
    }
    true
}

fn storage_persist_fs() -> Result<(), u64> {
    match STORAGE_VOLUME_STATE.load(Ordering::Acquire) {
        STORAGE_VOLUME_UNAVAILABLE => return Err(syscall::ENODEV),
        STORAGE_VOLUME_TOO_SMALL => return Err(syscall::ENOSPC),
        STORAGE_VOLUME_CORRUPT => return Err(syscall::EIO),
        STORAGE_VOLUME_FRESH | STORAGE_VOLUME_MOUNTED => {}
        _ => return Err(syscall::EIO),
    }

    lock_kernel();
    let serialized = storage_serialize_fs();
    unlock_kernel();
    let (payload_len, record_count) = serialized?;

    let payload_checksum = storage_checksum(payload_len);
    let current_slot = STORAGE_ACTIVE_SLOT.load(Ordering::Relaxed) as usize;
    let target_slot = 1 - current_slot;
    let generation = STORAGE_GENERATION.load(Ordering::Relaxed).wrapping_add(1);
    let base = storage_slot_base(target_slot);
    let buffer = core::ptr::addr_of!(STORAGE_BUFFER).cast::<u8>();
    let invalid_header = [0u8; 512];
    if !storage::write_sector(base, &invalid_header) {
        return Err(syscall::EIO);
    }
    let mut sector = [0u8; 512];
    let mut offset = 0usize;
    while offset < payload_len {
        sector.fill(0);
        let length = core::cmp::min(512, payload_len - offset);
        unsafe {
            core::ptr::copy_nonoverlapping(buffer.add(offset), sector.as_mut_ptr(), length);
        }
        if !storage::write_sector(base + 1 + (offset / 512) as u64, &sector) {
            return Err(syscall::EIO);
        }
        offset += length;
    }

    let mut header = [0u8; 512];
    header[..8].copy_from_slice(b"ALPHAFS1");
    header[8..12].copy_from_slice(&2u32.to_le_bytes());
    header[12..20].copy_from_slice(&generation.to_le_bytes());
    header[20..24].copy_from_slice(&(payload_len as u32).to_le_bytes());
    header[24..28].copy_from_slice(&payload_checksum.to_le_bytes());
    header[28..32].copy_from_slice(&record_count.to_le_bytes());
    if !storage::write_sector(base, &header) {
        return Err(syscall::EIO);
    }
    STORAGE_ACTIVE_SLOT.store(target_slot as u8, Ordering::Relaxed);
    STORAGE_GENERATION.store(generation, Ordering::Relaxed);
    STORAGE_VOLUME_STATE.store(STORAGE_VOLUME_MOUNTED, Ordering::Release);
    Ok(())
}

fn storage_serialize_fs() -> Result<(usize, u32), u64> {
    let buffer = core::ptr::addr_of_mut!(STORAGE_BUFFER).cast::<u8>();
    let files = core::ptr::addr_of!(FS_FILES).cast::<FsFile>();
    let mut cursor = 0usize;
    let mut record_count = 0u32;
    unsafe {
        core::ptr::write_bytes(buffer, 0, STORAGE_MAX_PAYLOAD_SIZE);
        for index in 0..MAX_FS_FILES {
            let file = &*files.add(index);
            if !file.used {
                continue;
            }
            if file.name_len == 0
                || file.name_len > file.name.len()
                || file.size > file.data.len()
            {
                return Err(syscall::EIO);
            }
            let Some(name_end) = cursor.checked_add(STORAGE_RECORD_HEADER_SIZE + file.name_len)
            else {
                return Err(syscall::ENOSPC);
            };
            let Some(record_end) = name_end.checked_add(file.size) else {
                return Err(syscall::ENOSPC);
            };
            if record_end > STORAGE_MAX_PAYLOAD_SIZE {
                return Err(syscall::ENOSPC);
            }
            let name_len = (file.name_len as u16).to_le_bytes();
            let flags = u16::from(file.is_dir).to_le_bytes();
            let size = (file.size as u32).to_le_bytes();
            core::ptr::copy_nonoverlapping(name_len.as_ptr(), buffer.add(cursor), 2);
            core::ptr::copy_nonoverlapping(flags.as_ptr(), buffer.add(cursor + 2), 2);
            core::ptr::copy_nonoverlapping(size.as_ptr(), buffer.add(cursor + 4), 4);
            core::ptr::copy_nonoverlapping(file.name.as_ptr(), buffer.add(cursor + 8), file.name_len);
            core::ptr::copy_nonoverlapping(
                file.data.as_ptr(),
                buffer.add(name_end),
                file.size,
            );
            cursor = record_end;
            record_count = record_count.checked_add(1).ok_or(syscall::ENOSPC)?;
        }
    }
    Ok((cursor, record_count))
}

fn storage_checksum(length: usize) -> u32 {
    let bytes = unsafe {
        core::slice::from_raw_parts(
            core::ptr::addr_of!(STORAGE_BUFFER).cast::<u8>(),
            length,
        )
    };
    let mut checksum = 0x811C_9DC5u32;
    for &byte in bytes {
        checksum = (checksum ^ u32::from(byte)).wrapping_mul(0x0100_0193);
    }
    checksum
}

fn storage_read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn storage_read_u64(bytes: &[u8], offset: usize) -> u64 {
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

fn storage_slot_base(slot: usize) -> u64 {
    slot as u64 * STORAGE_SLOT_SECTORS
}

fn init_fs() {
    unsafe {
        if FS_INIT {
            return;
        }
        storage_mount_fs();
        let entries: [(&[u8], bool, &[u8]); 7] = [
            (b"/", true, b""),
            (b"/dev", true, b""),
            (b"/dev/null", false, b""),
            (b"/dev/console", false, b""),
            (b"/proc/info", false, b"AlphaOS freestanding kernel\n"),
            (b"/bin", true, b""),
            (b"/sbin", true, b""),
        ];
        for (name, is_dir, data) in entries {
            let Some(index) = fs_create(name, is_dir) else {
                return;
            };
            let f = &mut FS_FILES[index];
            f.is_dir = is_dir;
            f.data = [0; MAX_FILE_SIZE];
            let dlen = data.len().min(MAX_FILE_SIZE);
            f.data[..dlen].copy_from_slice(&data[..dlen]);
            f.size = dlen;
        }

        let Some(init_index) = fs_create(b"/sbin/init", false) else {
            return;
        };
        let init_code = core::slice::from_raw_parts(
            core::ptr::addr_of!(init_launcher_start),
            core::ptr::addr_of!(init_launcher_end) as usize
                - core::ptr::addr_of!(init_launcher_start) as usize,
        );
        let Some(init_size) = elf::build_embedded_executable(
            &mut FS_FILES[init_index].data,
            init_code,
            USER_CODE_BASE,
        ) else {
            return;
        };
        FS_FILES[init_index].size = init_size;

        let Some(demo_index) = fs_create(b"/bin/hello", false) else {
            return;
        };
        let demo_code = core::slice::from_raw_parts(
            core::ptr::addr_of!(launcher_demo_start),
            core::ptr::addr_of!(launcher_demo_end) as usize
                - core::ptr::addr_of!(launcher_demo_start) as usize,
        );
        let Some(demo_size) = elf::build_embedded_executable(
            &mut FS_FILES[demo_index].data,
            demo_code,
            USER_CODE_BASE,
        ) else {
            return;
        };
        FS_FILES[demo_index].size = demo_size;

        let Some(exit_index) = fs_create(b"/bin/exit-seven", false) else {
            return;
        };
        let exit_code = core::slice::from_raw_parts(
            core::ptr::addr_of!(launcher_exit_seven_start),
            core::ptr::addr_of!(launcher_exit_seven_end) as usize
                - core::ptr::addr_of!(launcher_exit_seven_start) as usize,
        );
        let Some(exit_size) = elf::build_embedded_executable(
            &mut FS_FILES[exit_index].data,
            exit_code,
            USER_CODE_BASE,
        ) else {
            return;
        };
        FS_FILES[exit_index].size = exit_size;

        let Some(ipc_index) = fs_create(b"/bin/ipc-test", false) else {
            return;
        };
        let ipc_code = core::slice::from_raw_parts(
            core::ptr::addr_of!(ipc_test_start),
            core::ptr::addr_of!(ipc_test_end) as usize
                - core::ptr::addr_of!(ipc_test_start) as usize,
        );
        let Some(ipc_size) = elf::build_embedded_executable(
            &mut FS_FILES[ipc_index].data,
            ipc_code,
            USER_CODE_BASE,
        ) else {
            return;
        };
        FS_FILES[ipc_index].size = ipc_size;

        let Some(memory_index) = fs_create(b"/bin/memory-test", false) else {
            return;
        };
        let memory_code = core::slice::from_raw_parts(
            core::ptr::addr_of!(memory_test_start),
            core::ptr::addr_of!(memory_test_end) as usize
                - core::ptr::addr_of!(memory_test_start) as usize,
        );
        let Some(memory_size) = elf::build_embedded_executable(
            &mut FS_FILES[memory_index].data,
            memory_code,
            USER_CODE_BASE,
        ) else {
            return;
        };
        FS_FILES[memory_index].size = memory_size;

        let Some(storage_index) = fs_create(b"/bin/storage-test", false) else {
            return;
        };
        let storage_code = core::slice::from_raw_parts(
            core::ptr::addr_of!(m10_storage_test_start),
            core::ptr::addr_of!(m10_storage_test_end) as usize
                - core::ptr::addr_of!(m10_storage_test_start) as usize,
        );
        let Some(storage_size) = elf::build_embedded_executable(
            &mut FS_FILES[storage_index].data,
            storage_code,
            USER_CODE_BASE,
        ) else {
            return;
        };
        FS_FILES[storage_index].size = storage_size;

        let Some(ntfs_test_index) = fs_create(b"/bin/ntfs-root-test", false) else {
            return;
        };
        let ntfs_test_code = core::slice::from_raw_parts(
            core::ptr::addr_of!(m10_ntfs_root_test_start),
            core::ptr::addr_of!(m10_ntfs_root_test_end) as usize
                - core::ptr::addr_of!(m10_ntfs_root_test_start) as usize,
        );
        let Some(ntfs_test_size) = elf::build_embedded_executable(
            &mut FS_FILES[ntfs_test_index].data,
            ntfs_test_code,
            USER_CODE_BASE,
        ) else {
            return;
        };
        FS_FILES[ntfs_test_index].size = ntfs_test_size;
        FS_INIT = true;
    }
}

fn read_user_path(ptr: u64, len: u64, out: &mut [u8; 64]) -> Option<usize> {
    let Ok(len) = usize::try_from(len) else {
        return None;
    };
    if len == 0 || len > out.len() || !valid_user_range(ptr, len) {
        return None;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(ptr as *const u8, out.as_mut_ptr(), len);
    }
    Some(len)
}

fn fs_find(name: &[u8]) -> Option<usize> {
    unsafe {
        for i in 0..MAX_FS_FILES {
            let f = &FS_FILES[i];
            if f.used && f.name_len == name.len() && f.name[..f.name_len] == *name {
                return Some(i);
            }
        }
    }
    None
}

fn fs_create(name: &[u8], is_dir: bool) -> Option<usize> {
    if let Some(idx) = fs_find(name) {
        return Some(idx);
    }
    unsafe {
        for i in 0..MAX_FS_FILES {
            if !FS_FILES[i].used {
                let f = &mut FS_FILES[i];
                *f = FsFile::empty();
                f.used = true;
                f.is_dir = is_dir;
                f.name_len = name.len().min(64);
                f.name[..f.name_len].copy_from_slice(&name[..f.name_len]);
                return Some(i);
            }
        }
    }
    None
}

fn sys_exit(status: u64) -> syscall::SyscallResult {
    EXIT_STATUS.store(status, Ordering::Relaxed);
    EXITED.store(1, Ordering::Relaxed);
    let pid = CURRENT_PID.load(Ordering::Relaxed);
    if pid != 0 {
        lock_kernel();
        unsafe {
            for i in 0..MAX_SPAWNED {
                if SPAWNED[i].used && SPAWNED[i].pid == pid {
                    SPAWNED[i].exited = true;
                    SPAWNED[i].exit_code = status;
                }
            }
        }
        CURRENT_PID.store(0, Ordering::Relaxed);
        unlock_kernel();
    }
    unsafe { kernel_exit_resume(); }
}

fn sys_open(path_ptr: u64, path_len: u64, flags: u64, _mode: u64) -> syscall::SyscallResult {
    init_fs();
    let mut path_buf = [0u8; 64];
    let Some(n) = read_user_path(path_ptr, path_len, &mut path_buf) else {
        return syscall_error(syscall::EFAULT);
    };
    let path = &path_buf[..n];
    let flags = flags as u32;
    if ntfs::is_mounted() {
        let Ok(path_text) = core::str::from_utf8(path) else {
            return syscall_error(syscall::EINVAL);
        };
        let resolved = resolve_path(path_text);
        let resolved_len = resolved_len(&resolved);
        if resolved_len > 64 {
            return syscall_error(syscall::EINVAL);
        }
        let resolved_path = &resolved[..resolved_len];
        let Ok(path_text) = core::str::from_utf8(resolved_path) else {
            return syscall_error(syscall::EINVAL);
        };
        match ntfs::metadata(path_text) {
            Ok((_, is_dir)) => {
                if flags & (syscall::O_WRITE | syscall::O_CREATE | syscall::O_TRUNC) != 0
                    && !ntfs::is_writable()
                {
                    return syscall_error(syscall::EROFS);
                }
                if flags & syscall::O_TRUNC != 0 {
                    if is_dir {
                        return syscall_error(syscall::EISDIR);
                    }
                    if let Err(e) = ntfs::truncate_file(path_text, 0) {
                        return syscall_error(ntfs_errno(e));
                    }
                }
                if flags & syscall::O_DIR != 0 && !is_dir {
                    return syscall_error(syscall::ENOTDIR);
                }
                lock_kernel();
                let slot = (0..MAX_OPEN_FILES).find(|&index| unsafe { !OPEN_FILES[index].used });
                let Some(slot) = slot else {
                    unlock_kernel();
                    return syscall_error(syscall::ENOMEM);
                };
                let mut stored_path = [0; 64];
                stored_path[..resolved_len].copy_from_slice(resolved_path);
                unsafe {
                    OPEN_FILES[slot] = OpenFile {
                        used: true,
                        fs_index: MAX_FS_FILES,
                        offset: 0,
                        flags,
                        is_ntfs: true,
                        path: stored_path,
                        path_len: resolved_len,
                        owner_pid: CURRENT_PID.load(Ordering::Acquire),
                    };
                }
                unlock_kernel();
                return syscall::SyscallResult {
                    value: make_handle(HANDLE_KIND_FILE, slot as u32),
                    error: 0,
                };
            }
            Err(viva_uefi_ntfs::NtfsError::NotFound) => {
                if flags & syscall::O_CREATE != 0 {
                    if !ntfs::is_writable() {
                        return syscall_error(syscall::EROFS);
                    }
                    if let Err(e) = ntfs::create_file(path_text) {
                        return syscall_error(ntfs_errno(e));
                    }
                    lock_kernel();
                    let slot = (0..MAX_OPEN_FILES).find(|&index| unsafe { !OPEN_FILES[index].used });
                    let Some(slot) = slot else {
                        unlock_kernel();
                        return syscall_error(syscall::ENOMEM);
                    };
                    let mut stored_path = [0; 64];
                    let n = core::cmp::min(resolved_len, stored_path.len());
                    stored_path[..n].copy_from_slice(&resolved[..n]);
                    unsafe {
                        OPEN_FILES[slot] = OpenFile {
                            used: true,
                            fs_index: MAX_FS_FILES,
                            offset: 0,
                            flags,
                            is_ntfs: true,
                            path: stored_path,
                            path_len: n,
                            owner_pid: CURRENT_PID.load(Ordering::Acquire),
                        };
                    }
                    unlock_kernel();
                    return syscall::SyscallResult {
                        value: make_handle(HANDLE_KIND_FILE, slot as u32),
                        error: 0,
                    };
                }
                return syscall_error(syscall::ENOENT);
            }
            Err(error) => return syscall_error(ntfs_errno(error)),
        }
    }
    let fs_idx = if let Some(idx) = fs_find(path) {
        if flags & syscall::O_TRUNC != 0 {
            lock_kernel();
            unsafe {
                FS_FILES[idx].size = 0;
                FS_FILES[idx].data = [0; MAX_FILE_SIZE];
            }
            unlock_kernel();
        }
        idx
    } else if flags & syscall::O_CREATE != 0 {
        let Some(idx) = fs_create(path, flags & syscall::O_DIR != 0) else {
            return syscall_error(syscall::ENOMEM);
        };
        idx
    } else {
        return syscall_error(syscall::ENOENT);
    };

    lock_kernel();
    let mut slot = None;
    for i in 0..MAX_OPEN_FILES {
        if unsafe { !OPEN_FILES[i].used } {
            slot = Some(i);
            break;
        }
    }
    let Some(slot) = slot else {
        unlock_kernel();
        return syscall_error(syscall::ENOMEM);
    };
    unsafe {
        OPEN_FILES[slot] = OpenFile {
            used: true,
            fs_index: fs_idx,
            offset: 0,
            flags,
            is_ntfs: false,
            path: [0; 64],
            path_len: 0,
            owner_pid: CURRENT_PID.load(Ordering::Acquire),
        };
    }
    unlock_kernel();
    syscall::SyscallResult {
        value: make_handle(HANDLE_KIND_FILE, slot as u32),
        error: 0,
    }
}

fn ntfs_errno(error: viva_uefi_ntfs::NtfsError) -> u64 {
    use viva_uefi_ntfs::NtfsError;
    match error {
        NtfsError::NotFound => syscall::ENOENT,
        NtfsError::AlreadyExists => syscall::EEXIST,
        NtfsError::NotADirectory => syscall::ENOTDIR,
        NtfsError::IsADirectory => syscall::EISDIR,
        NtfsError::NoFreeClusters | NtfsError::NoFreeMftRecords | NtfsError::DiskFull => {
            syscall::ENOSPC
        }
        NtfsError::InvalidParameter | NtfsError::BufferTooSmall => syscall::EINVAL,
        NtfsError::ReadOnly => syscall::EROFS,
        NtfsError::UnsupportedFeature(_) => syscall::ENOTSUP,
        NtfsError::IoError
        | NtfsError::InvalidBootSector
        | NtfsError::InvalidSignature
        | NtfsError::InvalidAttribute
        | NtfsError::FixupFailed
        | NtfsError::FileTooLarge
        | NtfsError::InvalidDataRun
        | NtfsError::UefiStatus(_)
        | NtfsError::AttributeNotFound
        | NtfsError::DirectoryNotEmpty => syscall::EIO,
    }
}

fn ntfs_metadata_for_path(path: &[u8]) -> Result<Option<(u64, bool)>, u64> {
    init_fs();
    if !ntfs::is_mounted() {
        return Ok(None);
    }
    let path = core::str::from_utf8(path).map_err(|_| syscall::EINVAL)?;
    match ntfs::metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(viva_uefi_ntfs::NtfsError::NotFound) => Err(syscall::ENOENT),
        Err(error) => Err(ntfs_errno(error)),
    }
}

fn read_ntfs_file(path: &str, size: u64) -> Result<alloc::vec::Vec<u8>, u64> {
    let size = usize::try_from(size).map_err(|_| syscall::ENOEXEC)?;
    let mut output = alloc::vec::Vec::new();
    output
        .try_reserve_exact(size)
        .map_err(|_| syscall::ENOMEM)?;
    output.resize(size, 0);
    let mut offset = 0;
    while offset < size {
        let end = offset.saturating_add(4096).min(size);
        let (read, _) = ntfs::read_at(path, offset as u64, &mut output[offset..end])
            .map_err(ntfs_errno)?;
        if read == 0 || read > end - offset {
            return Err(syscall::EIO);
        }
        offset += read;
    }
    Ok(output)
}

fn reject_ntfs_mutation() -> Option<syscall::SyscallResult> {
    init_fs();
    if ntfs::is_mounted() && !ntfs::is_writable() {
        Some(syscall_error(syscall::EROFS))
    } else {
        None
    }
}

fn ntfs_path_arg<'a>(resolved: &'a [u8; 128], len: usize) -> Option<&'a str> {
    core::str::from_utf8(&resolved[..len]).ok()
}

fn file_handle_slot(handle: u64) -> Option<usize> {
    // M12: reject forged/out-of-range handles before touching the table.
    let (kind, slot) = security::decode_handle(handle, MAX_OPEN_FILES as u32)?;
    if kind != HANDLE_KIND_FILE {
        return None;
    }
    let slot = slot as usize;
    let file = unsafe { OPEN_FILES[slot] };
    if !file.used {
        return None;
    }
    // M12: a handle is usable only by its owning process (owner 0 is shared).
    if !security::owner_allows(file.owner_pid, CURRENT_PID.load(Ordering::Acquire)) {
        return None;
    }
    Some(slot)
}

fn sys_file_read(handle: u64, buffer: u64, length: u64) -> syscall::SyscallResult {
    let Some(slot) = file_handle_slot(handle) else {
        return syscall_error(syscall::EBADF);
    };
    let Ok(len) = usize::try_from(length) else {
        return syscall_error(syscall::EINVAL);
    };
    if len == 0 {
        return syscall::SyscallResult { value: 0, error: 0 };
    }
    if !valid_user_range_access(buffer, len, true) {
        return syscall_error(syscall::EFAULT);
    }
    lock_kernel();
    let of = unsafe { OPEN_FILES[slot] };
    if of.flags & syscall::O_READ == 0 {
        unlock_kernel();
        return syscall_error(syscall::EBADF);
    }
    if of.is_ntfs {
        let Ok(path) = core::str::from_utf8(&of.path[..of.path_len]) else {
            unlock_kernel();
            return syscall_error(syscall::EINVAL);
        };
        let read_len = len.min(4096);
        let output = unsafe { core::slice::from_raw_parts_mut(buffer as *mut u8, read_len) };
        let (bytes_read, _) = match ntfs::read_at(path, of.offset as u64, output) {
            Ok(result) => result,
            Err(error) => {
                unlock_kernel();
                return syscall_error(ntfs_errno(error));
            }
        };
        unsafe {
            OPEN_FILES[slot].offset = of.offset.saturating_add(bytes_read);
        }
        unlock_kernel();
        return syscall::SyscallResult {
            value: bytes_read as u64,
            error: 0,
        };
    }
    let fs_idx = of.fs_index;
    let is_dir = unsafe { FS_FILES[fs_idx].is_dir };
    if is_dir {
        unlock_kernel();
        return syscall_error(syscall::EISDIR);
    }
    let file_size = unsafe { FS_FILES[fs_idx].size };
    let offset = of.offset.min(file_size);
    let to_read = core::cmp::min(len, file_size.saturating_sub(offset));
    unsafe {
        core::ptr::copy_nonoverlapping(
            FS_FILES[fs_idx].data.as_ptr().add(offset),
            buffer as *mut u8,
            to_read,
        );
        OPEN_FILES[slot].offset = offset + to_read;
    }
    unlock_kernel();
    syscall::SyscallResult {
        value: to_read as u64,
        error: 0,
    }
}

fn sys_file_write(handle: u64, buffer: u64, length: u64) -> syscall::SyscallResult {
    let Some(slot) = file_handle_slot(handle) else {
        return syscall_error(syscall::EBADF);
    };
    let Ok(len) = usize::try_from(length) else {
        return syscall_error(syscall::EINVAL);
    };
    if len == 0 {
        return syscall::SyscallResult { value: 0, error: 0 };
    }
    if !valid_user_range_access(buffer, len, false) {
        return syscall_error(syscall::EFAULT);
    }
    lock_kernel();
    let of = unsafe { OPEN_FILES[slot] };
    if of.flags & syscall::O_WRITE == 0 {
        unlock_kernel();
        return syscall_error(syscall::EBADF);
    }
    if of.is_ntfs {
        unlock_kernel();
        if !ntfs::is_writable() {
            return syscall_error(syscall::EROFS);
        }
        let Ok(path) = core::str::from_utf8(&of.path[..of.path_len as usize]) else {
            return syscall_error(syscall::EINVAL);
        };
        let data = unsafe { core::slice::from_raw_parts(buffer as *const u8, len) };
        let written = match ntfs::write_at(path, of.offset as u64, data) {
            Ok(n) => n,
            Err(e) => return syscall_error(ntfs_errno(e)),
        };
        lock_kernel();
        unsafe { OPEN_FILES[slot].offset = of.offset + written; }
        unlock_kernel();
        return syscall::SyscallResult { value: written as u64, error: 0 };
    }
    let fs_idx = of.fs_index;
    let is_dir = unsafe { FS_FILES[fs_idx].is_dir };
    if is_dir {
        unlock_kernel();
        return syscall_error(syscall::EISDIR);
    }
    let offset = of.offset;
    let available = MAX_FILE_SIZE.saturating_sub(offset);
    let to_write = core::cmp::min(len, available);
    if to_write == 0 {
        unlock_kernel();
        return syscall_error(syscall::ENOSPC);
    }
    unsafe {
        core::ptr::copy_nonoverlapping(
            buffer as *const u8,
            FS_FILES[fs_idx].data.as_mut_ptr().add(offset),
            to_write,
        );
        let end = offset + to_write;
        if end > FS_FILES[fs_idx].size {
            FS_FILES[fs_idx].size = end;
        }
        OPEN_FILES[slot].offset = end;
    }
    unlock_kernel();
    syscall::SyscallResult {
        value: to_write as u64,
        error: 0,
    }
}

fn sys_seek(handle: u64, offset: u64, whence: u64) -> syscall::SyscallResult {
    let Some(slot) = file_handle_slot(handle) else {
        return syscall_error(syscall::EBADF);
    };
    lock_kernel();
    let of = unsafe { OPEN_FILES[slot] };
    let size = if of.is_ntfs {
        let Ok(path) = core::str::from_utf8(&of.path[..of.path_len]) else {
            unlock_kernel();
            return syscall_error(syscall::EINVAL);
        };
        match ntfs::metadata(path) {
            Ok((size, _)) => size.min(i64::MAX as u64) as i64,
            Err(error) => {
                unlock_kernel();
                return syscall_error(ntfs_errno(error));
            }
        }
    } else {
        unsafe { FS_FILES[of.fs_index].size as i64 }
    };
    let cur = of.offset as i64;
    let off = offset as i64;
    let new_off = match whence {
        syscall::SEEK_SET => off,
        syscall::SEEK_CUR => cur.saturating_add(off),
        syscall::SEEK_END => size.saturating_add(off),
        _ => {
            unlock_kernel();
            return syscall_error(syscall::EINVAL);
        }
    };
    if new_off < 0 {
        unlock_kernel();
        return syscall_error(syscall::EINVAL);
    }
    let new_off = new_off as usize;
    unsafe {
        OPEN_FILES[slot].offset = new_off;
    }
    unlock_kernel();
    syscall::SyscallResult {
        value: new_off as u64,
        error: 0,
    }
}

fn sys_stat(path_ptr: u64, path_len: u64, stat_ptr: u64) -> syscall::SyscallResult {
    init_fs();
    let mut path_buf = [0u8; 64];
    let Some(n) = read_user_path(path_ptr, path_len, &mut path_buf) else {
        return syscall_error(syscall::EFAULT);
    };
    if !valid_user_range_access(stat_ptr, core::mem::size_of::<syscall::FileStat>(), true) {
        return syscall_error(syscall::EFAULT);
    }
    if ntfs::is_mounted() {
        let Ok(path) = core::str::from_utf8(&path_buf[..n]) else {
            return syscall_error(syscall::EINVAL);
        };
        let resolved = resolve_path(path);
        let canonical_len = resolved_len(&resolved);
        let Ok(path) = core::str::from_utf8(&resolved[..canonical_len]) else {
            return syscall_error(syscall::EINVAL);
        };
        match ntfs::metadata(path) {
            Ok((size, is_dir)) => {
                let stat = syscall::FileStat {
                    size,
                    mode: if is_dir { 0o755 } else { 0o644 },
                    flags: if is_dir { 1 } else { 0 },
                };
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        core::ptr::addr_of!(stat).cast::<u8>(),
                        stat_ptr as *mut u8,
                        core::mem::size_of::<syscall::FileStat>(),
                    );
                }
                return syscall::SyscallResult { value: 0, error: 0 };
            }
            Err(viva_uefi_ntfs::NtfsError::NotFound) => {
                return syscall_error(syscall::ENOENT);
            }
            Err(error) => return syscall_error(ntfs_errno(error)),
        }
    }
    let Some(idx) = fs_find(&path_buf[..n]) else {
        return syscall_error(syscall::ENOENT);
    };
    let (size, is_dir) = unsafe { (FS_FILES[idx].size, FS_FILES[idx].is_dir) };
    let stat = syscall::FileStat {
        size: size as u64,
        mode: if is_dir { 0o755 } else { 0o644 },
        flags: if is_dir { 1 } else { 0 },
    };
    unsafe {
        core::ptr::copy_nonoverlapping(
            core::ptr::addr_of!(stat).cast::<u8>(),
            stat_ptr as *mut u8,
            core::mem::size_of::<syscall::FileStat>(),
        );
    }
    syscall::SyscallResult { value: 0, error: 0 }
}

fn sys_readdir(handle: u64, entry_ptr: u64) -> syscall::SyscallResult {
    let Some(slot) = file_handle_slot(handle) else {
        return syscall_error(syscall::EBADF);
    };
    if !valid_user_range_access(entry_ptr, core::mem::size_of::<syscall::DirEntry>(), true) {
        return syscall_error(syscall::EFAULT);
    }
    lock_kernel();
    let of = unsafe { OPEN_FILES[slot] };
    if of.is_ntfs {
        let Ok(path) = core::str::from_utf8(&of.path[..of.path_len]) else {
            unlock_kernel();
            return syscall_error(syscall::EINVAL);
        };
        let entry_result = ntfs::directory_entry(path, of.offset);
        match entry_result {
            Ok(Some((name, is_dir, size))) => {
                let name = name.as_bytes();
                let name_len = name.len().min(64);
                let mut entry = syscall::DirEntry {
                    name_len: name_len as u32,
                    entry_type: if is_dir { 2 } else { 1 },
                    size,
                    name: [0; 64],
                };
                entry.name[..name_len].copy_from_slice(&name[..name_len]);
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        core::ptr::addr_of!(entry).cast::<u8>(),
                        entry_ptr as *mut u8,
                        core::mem::size_of::<syscall::DirEntry>(),
                    );
                    OPEN_FILES[slot].offset = of.offset.saturating_add(1);
                }
                unlock_kernel();
                return syscall::SyscallResult { value: 1, error: 0 };
            }
            Ok(None) => {
                unlock_kernel();
                return syscall::SyscallResult { value: 0, error: 0 };
            }
            Err(error) => {
                unlock_kernel();
                return syscall_error(ntfs_errno(error));
            }
        }
    }
    let dir_idx = of.fs_index;
    let (is_dir, dir_name_len) = unsafe { (FS_FILES[dir_idx].is_dir, FS_FILES[dir_idx].name_len) };
    if !is_dir {
        unlock_kernel();
        return syscall_error(syscall::ENOTDIR);
    }
    let mut dir_name = [0u8; 64];
    unsafe {
        dir_name[..dir_name_len].copy_from_slice(&FS_FILES[dir_idx].name[..dir_name_len]);
    }
    let cursor = of.offset;
    let mut seen = 0usize;
    let mut found: Option<usize> = None;
    for i in 0..MAX_FS_FILES {
        let f = unsafe { &FS_FILES[i] };
        if !f.used
            || i == dir_idx
            || f.is_dir
                && f.name_len == dir_name_len
                && f.name[..f.name_len] == dir_name[..dir_name_len]
        {
            continue;
        }
        // Child if in this directory: /dev/null is child of /dev and /
        let parent = &dir_name[..dir_name_len];
        let child = &f.name[..f.name_len];
        let is_child = if parent == b"/" {
            child.starts_with(b"/") && !child[1..].contains(&b'/')
        } else {
            child.len() > parent.len() + 1
                && child.starts_with(parent)
                && child[parent.len()] == b'/'
                && !child[parent.len() + 1..].contains(&b'/')
        };
        if !is_child {
            continue;
        }
        if seen == cursor {
            found = Some(i);
            break;
        }
        seen += 1;
    }
    if let Some(idx) = found {
        let f = unsafe { FS_FILES[idx] };
        let base_start = if dir_name_len == 1 {
            1
        } else {
            dir_name_len + 1
        };
        let base = &f.name[base_start..f.name_len];
        let mut entry = syscall::DirEntry {
            name_len: base.len().min(64) as u32,
            entry_type: if f.is_dir { 2 } else { 1 },
            size: f.size as u64,
            name: [0; 64],
        };
        entry.name[..entry.name_len as usize].copy_from_slice(&base[..entry.name_len as usize]);
        unsafe {
            core::ptr::copy_nonoverlapping(
                core::ptr::addr_of!(entry).cast::<u8>(),
                entry_ptr as *mut u8,
                core::mem::size_of::<syscall::DirEntry>(),
            );
            OPEN_FILES[slot].offset = cursor + 1;
        }
        unlock_kernel();
        syscall::SyscallResult { value: 1, error: 0 }
    } else {
        unlock_kernel();
        syscall::SyscallResult { value: 0, error: 0 }
    }
}

fn sys_map_memory(
    address: u64,
    length: u64,
    flags: u64,
    _handle: u64,
    _offset: u64,
) -> syscall::SyscallResult {
    // Anonymous mapping is supported in freestanding kernel; file-backed mappings are treated as anonymous.
    let _ = flags;
    if length == 0 {
        return syscall_error(syscall::EINVAL);
    }
    let addr = if address == 0 { 0 } else { address };
    let alloc = virtual_alloc(addr, length, 0);
    if alloc.error != 0 {
        return alloc;
    }
    syscall::SyscallResult {
        value: alloc.value,
        error: 0,
    }
}

fn sys_unmap_memory(address: u64, length: u64) -> syscall::SyscallResult {
    match free_user_virtual_range(address, length) {
        Ok(()) => syscall::SyscallResult { value: 0, error: 0 },
        Err(error) => syscall_error(error),
    }
}

fn sys_heap_alloc(size: u64, _alignment: u64) -> syscall::SyscallResult {
    if size == 0 {
        return syscall_error(syscall::EINVAL);
    }
    let Some(aligned) = align_up_page(size) else {
        return syscall_error(syscall::ENOMEM);
    };
    let owner_pid = CURRENT_PID.load(Ordering::Acquire);
    if owner_pid == 0 {
        return syscall_error(syscall::ESRCH);
    }

    lock_kernel();
    let slot = (0..MAX_HEAP_BLOCKS).find(|&index| unsafe { !HEAP_BLOCKS[index].used });
    let Some(slot) = slot else {
        unlock_kernel();
        return syscall_error(syscall::ENOMEM);
    };
    unsafe {
        HEAP_BLOCKS[slot] = HeapBlock {
            used: true,
            busy: true,
            owner_pid,
            addr: 0,
            size: 0,
        };
    }
    unlock_kernel();

    let alloc = virtual_alloc(0, aligned, 0);
    if alloc.error != 0 {
        lock_kernel();
        unsafe {
            HEAP_BLOCKS[slot] = HeapBlock::empty();
        }
        unlock_kernel();
        return alloc;
    }

    lock_kernel();
    let reservation_valid = unsafe {
        HEAP_BLOCKS[slot].used
            && HEAP_BLOCKS[slot].busy
            && HEAP_BLOCKS[slot].owner_pid == owner_pid
            && HEAP_BLOCKS[slot].addr == 0
    };
    if !reservation_valid {
        unlock_kernel();
        if free_user_virtual_range(alloc.value, aligned).is_err() {
            halt();
        }
        return syscall_error(syscall::EIO);
    }
    unsafe {
        HEAP_BLOCKS[slot].addr = alloc.value;
        HEAP_BLOCKS[slot].size = aligned;
        HEAP_BLOCKS[slot].busy = false;
    }
    unlock_kernel();
    syscall::SyscallResult {
        value: alloc.value,
        error: 0,
    }
}

fn sys_heap_free(address: u64, _size: u64) -> syscall::SyscallResult {
    if address == 0 {
        return syscall_error(syscall::EINVAL);
    }
    let owner_pid = CURRENT_PID.load(Ordering::Acquire);
    if owner_pid == 0 {
        return syscall_error(syscall::ESRCH);
    }

    lock_kernel();
    let mut slot = None;
    for index in 0..MAX_HEAP_BLOCKS {
        let block = unsafe { HEAP_BLOCKS[index] };
        if block.used && !block.busy && block.owner_pid == owner_pid && block.addr == address {
            slot = Some((index, block.size));
            break;
        }
    }
    let Some((slot, block_size)) = slot else {
        unlock_kernel();
        return syscall_error(syscall::EINVAL);
    };
    if _size != 0 && align_up_page(_size) != Some(block_size) {
        unlock_kernel();
        return syscall_error(syscall::EINVAL);
    }
    unsafe {
        HEAP_BLOCKS[slot].busy = true;
    }
    unlock_kernel();

    let result = free_user_virtual_range(address, block_size);
    lock_kernel();
    let block_matches = unsafe {
        HEAP_BLOCKS[slot].used
            && HEAP_BLOCKS[slot].busy
            && HEAP_BLOCKS[slot].owner_pid == owner_pid
            && HEAP_BLOCKS[slot].addr == address
    };
    if block_matches {
        unsafe {
            if result.is_ok() {
                HEAP_BLOCKS[slot] = HeapBlock::empty();
            } else {
                HEAP_BLOCKS[slot].busy = false;
            }
        }
    }
    unlock_kernel();
    match result {
        Ok(()) => syscall::SyscallResult { value: 0, error: 0 },
        Err(error) => syscall_error(error),
    }
}

fn clear_heap_blocks_for_process(owner_pid: u64) {
    lock_kernel();
    unsafe {
        for index in 0..MAX_HEAP_BLOCKS {
            if HEAP_BLOCKS[index].used && HEAP_BLOCKS[index].owner_pid == owner_pid {
                HEAP_BLOCKS[index] = HeapBlock::empty();
            }
        }
    }
    unlock_kernel();
}

fn read_tsc() -> u64 {
    let low: u32;
    let high: u32;
    unsafe {
        asm!("rdtsc", out("eax") low, out("edx") high, out("ecx") _, options(nomem, nostack, preserves_flags));
    }
    (u64::from(high) << 32) | u64::from(low)
}

fn sys_clock_gettime(clock_id: u64, timespec_ptr: u64) -> syscall::SyscallResult {
    if clock_id != syscall::CLOCK_REALTIME && clock_id != syscall::CLOCK_MONOTONIC {
        return syscall_error(syscall::EINVAL);
    }
    if !valid_user_range_access(timespec_ptr, core::mem::size_of::<syscall::TimeSpec>(), true) {
        return syscall_error(syscall::EFAULT);
    }
    let tsc = read_tsc();
    // Nominal 1GHz TSC for deterministic freestanding reporting.
    let seconds = tsc / 1_000_000_000;
    let nanoseconds = tsc % 1_000_000_000;
    let ts = syscall::TimeSpec {
        seconds,
        nanoseconds,
    };
    unsafe {
        core::ptr::copy_nonoverlapping(
            core::ptr::addr_of!(ts).cast::<u8>(),
            timespec_ptr as *mut u8,
            core::mem::size_of::<syscall::TimeSpec>(),
        );
    }
    syscall::SyscallResult { value: 0, error: 0 }
}

fn sys_sleep(nanoseconds: u64) -> syscall::SyscallResult {
    if nanoseconds == 0 {
        return syscall::SyscallResult { value: 0, error: 0 };
    }
    let start = read_tsc();
    // Nominal 1GHz TSC: 1 ns per tick.
    let target = start.saturating_add(nanoseconds);
    while read_tsc() < target {
        unsafe {
            asm!("pause", options(nomem, nostack, preserves_flags));
        }
    }
    syscall::SyscallResult { value: 0, error: 0 }
}

fn sys_spawn(path_ptr: u64, path_len: u64, _argv_ptr: u64, _flags: u64) -> syscall::SyscallResult {
    init_fs();
    let mut path_buf = [0u8; 64];
    let Some(n) = read_user_path(path_ptr, path_len, &mut path_buf) else {
        return syscall_error(syscall::EFAULT);
    };
    let path = &path_buf[..n];

    let (entry, address_space_root) = match load_user_elf(path) {
        Ok(program) => program,
        Err(err) => return syscall_error(err),
    };

    lock_kernel();
    let mut slot = None;
    for i in 0..MAX_SPAWNED {
        if unsafe { !SPAWNED[i].used } {
            slot = Some(i);
            break;
        }
    }
    let Some(slot) = slot else {
        unlock_kernel();
        if !unsafe { free_user_address_space(address_space_root) } {
            halt();
        }
        return syscall_error(syscall::EAGAIN);
    };
    let pid = NEXT_SPAWN_PID.fetch_add(1, Ordering::Relaxed);
    unsafe {
        SPAWNED[slot] = SpawnedProc {
            used: true,
            pid,
            parent_pid: CURRENT_PID.load(Ordering::Acquire).max(1),
            exited: false,
            exit_code: 0,
            ready: true,
            blocked: false,
            entry,
            address_space_root,
            heap_next: USER_STACK_TOP,
            context: UserContext::empty(),
            context_valid: false,
            scheduler_test: false,
            preemption_test: false,
            fpu_test: false,
            user_fault_test: false,
            fault_survivor_test: false,
            init_process: false,
            ipc_test_process: false,
            memory_test_process: false,
            storage_test_process: false,
            wait_pid: 0,
            wait_status_ptr: 0,
            waited: false,
        };
        let name_len = core::cmp::min(n, MAX_PROC_NAME);
        PROC_NAMES[slot][..name_len].copy_from_slice(&path_buf[..name_len]);
        PROC_NAME_LENS[slot] = name_len;
    }
    unlock_kernel();

    syscall::SyscallResult {
        value: pid,
        error: 0,
    }
}

fn sys_wait(pid: u64, status_ptr: u64, _options: u64) -> syscall::SyscallResult {
    if status_ptr != 0 && !valid_user_range_access(status_ptr, core::mem::size_of::<u64>(), true) {
        return syscall_error(syscall::EFAULT);
    }
    let parent_pid = CURRENT_PID.load(Ordering::Acquire);
    if parent_pid == 0 {
        return syscall_error(syscall::ECHILD);
    }

    lock_kernel();
    let mut matching_child = false;
    let mut exited_child = None;
    for i in 0..MAX_SPAWNED {
        let p = unsafe { SPAWNED[i] };
        if p.used && p.parent_pid == parent_pid && (pid == 0 || pid == p.pid) {
            matching_child = true;
            if p.exited {
                exited_child = Some(i);
                break;
            }
        }
    }
    if let Some(idx) = exited_child {
        let process = unsafe { SPAWNED[idx] };
        unsafe {
            SPAWNED[idx] = SpawnedProc::empty();
            PROC_NAMES[idx] = [0; MAX_PROC_NAME];
            PROC_NAME_LENS[idx] = 0;
        }
        unlock_kernel();
        if status_ptr != 0 {
            unsafe {
                core::ptr::write_unaligned(status_ptr as *mut u64, process.exit_code);
            }
        }
        return syscall::SyscallResult::success(process.pid);
    }

    if !matching_child {
        unlock_kernel();
        return syscall_error(syscall::ECHILD);
    }

    let mut parent_slot = None;
    for i in 0..MAX_SPAWNED {
        if unsafe { SPAWNED[i].used && SPAWNED[i].pid == parent_pid } {
            parent_slot = Some(i);
            break;
        }
    }
    let Some(parent_slot) = parent_slot else {
        unlock_kernel();
        return syscall_error(syscall::ESRCH);
    };
    let mut context = unsafe {
        core::ptr::addr_of!(SYSCALL_USER_CONTEXT).read_volatile()
    };
    context.set_syscall_result(0, 0);
    context.set_syscall_resume_state();
    unsafe {
        let parent = &mut *core::ptr::addr_of_mut!(SPAWNED[parent_slot]);
        parent.context = context;
        parent.context_valid = true;
        parent.blocked = true;
        parent.ready = false;
        parent.wait_pid = pid;
        parent.wait_status_ptr = status_ptr;
    }
    unlock_kernel();
    unsafe { kernel_exit_resume() }
}

fn sys_device_control(
    handle: u64,
    request: u64,
    _input_ptr: u64,
    _input_len: u64,
    output_ptr: u64,
    output_len: u64,
) -> syscall::SyscallResult {
    let Some((device_id, _access)) = decode_device_handle(handle) else {
        return syscall_error(syscall::EBADF);
    };
    // Minimal device control: request 0 returns device id in output u32/u64.
    match request {
        0 => {
            if output_len < 4 || !valid_user_range_access(output_ptr, 4, true) {
                return syscall_error(syscall::EINVAL);
            }
            unsafe {
                core::ptr::write_unaligned(output_ptr as *mut u32, device_id);
            }
            syscall::SyscallResult { value: 0, error: 0 }
        }
        _ => {
            let _ = device_id;
            syscall_error(syscall::ENOTSUP)
        }
    }
}

fn get_system_info(kind: u64, buffer: u64, length: u64) -> syscall::SyscallResult {
    let mut info_bytes = [0_u8; core::mem::size_of::<syscall::MemoryInfo>()];
    let size = match kind {
        syscall::SYSTEM_INFO_ABI_VERSION => {
            let info = syscall::AbiVersionInfo {
                major: syscall::SYSCALL_ABI_MAJOR,
                minor: syscall::SYSCALL_ABI_MINOR,
                syscall_count: syscall::SYSCALL_COUNT as u32,
            };
            let size = core::mem::size_of_val(&info);
            unsafe {
                core::ptr::copy_nonoverlapping(
                    core::ptr::addr_of!(info).cast::<u8>(),
                    info_bytes.as_mut_ptr(),
                    size,
                );
            }
            size
        }
        syscall::SYSTEM_INFO_MEMORY => {
            let (managed_bytes, allocated_bytes, available_bytes) = page_allocator_stats();
            let info = syscall::MemoryInfo {
                managed_bytes,
                allocated_bytes,
                available_bytes,
            };
            let size = core::mem::size_of_val(&info);
            unsafe {
                core::ptr::copy_nonoverlapping(
                    core::ptr::addr_of!(info).cast::<u8>(),
                    info_bytes.as_mut_ptr(),
                    size,
                );
            }
            size
        }
        syscall::SYSTEM_INFO_FRAMEBUFFER => {
            let console = unsafe { core::ptr::addr_of!(SYSCALL_CONSOLE).read_volatile() };
            if console.is_null() {
                return syscall::SyscallResult {
                    value: u64::MAX,
                    error: syscall::EIO,
                };
            }
            let info = unsafe {
                syscall::FramebufferInfo {
                    width: (*console).width as u64,
                    height: (*console).height as u64,
                    pitch_bytes: (*console).pitch as u64,
                }
            };
            let size = core::mem::size_of_val(&info);
            unsafe {
                core::ptr::copy_nonoverlapping(
                    core::ptr::addr_of!(info).cast::<u8>(),
                    info_bytes.as_mut_ptr(),
                    size,
                );
            }
            size
        }
        _ => {
            return syscall::SyscallResult {
                value: u64::MAX,
                error: syscall::EINVAL,
            };
        }
    };

    let Ok(length) = usize::try_from(length) else {
        return syscall::SyscallResult {
            value: u64::MAX,
            error: syscall::EFAULT,
        };
    };
    if length < size {
        return syscall::SyscallResult {
            value: u64::MAX,
            error: syscall::EINVAL,
        };
    }
    if !valid_user_range_access(buffer, size, true) {
        return syscall::SyscallResult {
            value: u64::MAX,
            error: syscall::EFAULT,
        };
    }

    for offset in 0..size {
        unsafe {
            (buffer as *mut u8)
                .add(offset)
                .write_volatile(info_bytes[offset]);
        }
    }
    syscall::SyscallResult {
        value: size as u64,
        error: 0,
    }
}

fn read_console(fd: u64, buffer: u64, length: u64) -> syscall::SyscallResult {
    if fd != 0 {
        return syscall::SyscallResult {
            value: u64::MAX,
            error: syscall::EBADF,
        };
    }
    if length == 0 {
        return syscall::SyscallResult {
            value: u64::MAX,
            error: syscall::EINVAL,
        };
    }
    if !valid_user_range_access(buffer, 1, true) {
        return syscall::SyscallResult {
            value: u64::MAX,
            error: syscall::EFAULT,
        };
    }
    if input::foreground_target() != Some(USER_INPUT_TARGET) {
        return syscall_error(syscall::EACCES);
    }

    loop {
        let console = unsafe { core::ptr::addr_of!(SYSCALL_CONSOLE).read_volatile() };
        if console.is_null() {
            return syscall::SyscallResult {
                value: u64::MAX,
                error: syscall::EIO,
            };
        }
        let Some(event) = input::dequeue_for(USER_INPUT_TARGET) else {
            interrupts::wait_for_interrupt();
            continue;
        };
        let Some(character) = keyboard::event_to_ascii(&event) else {
            continue;
        };
        unsafe {
            (buffer as *mut u8).write_volatile(character);
        }
        return syscall::SyscallResult { value: 1, error: 0 };
    }
}

fn read_input_event(buffer: u64, length: u64) -> syscall::SyscallResult {
    let Ok(length) = usize::try_from(length) else {
        return syscall_error(syscall::EFAULT);
    };
    let event_size = core::mem::size_of::<syscall::InputEvent>();
    if length < event_size {
        return syscall_error(syscall::EINVAL);
    }
    if !valid_user_range_access(buffer, event_size, true) {
        return syscall_error(syscall::EFAULT);
    }
    if input::foreground_target() != Some(USER_INPUT_TARGET) {
        return syscall_error(syscall::EACCES);
    }

    loop {
        if let Some(event) = input::dequeue_for(USER_INPUT_TARGET) {
            unsafe {
                core::ptr::copy_nonoverlapping(
                    core::ptr::addr_of!(event).cast::<u8>(),
                    buffer as *mut u8,
                    event_size,
                );
            }
            return syscall::SyscallResult {
                value: event_size as u64,
                error: 0,
            };
        }
        interrupts::wait_for_interrupt();
    }
}

fn write_console(fd: u64, buffer: u64, length: u64) -> syscall::SyscallResult {
    if fd != 1 && fd != 2 {
        return syscall::SyscallResult {
            value: u64::MAX,
            error: syscall::EBADF,
        };
    }
    let Ok(length) = usize::try_from(length) else {
        return syscall::SyscallResult {
            value: u64::MAX,
            error: syscall::EFAULT,
        };
    };
    if !valid_user_range_access(buffer, length, false) {
        return syscall::SyscallResult {
            value: u64::MAX,
            error: syscall::EFAULT,
        };
    }
    let console = unsafe { core::ptr::addr_of!(SYSCALL_CONSOLE).read_volatile() };
    if console.is_null() {
        return syscall::SyscallResult {
            value: u64::MAX,
            error: syscall::EIO,
        };
    }

    unsafe {
        (*console).hide_caret();
        for offset in 0..length {
            let character = (buffer as *const u8).add(offset).read_volatile();
            match character {
                b'\n' | b'\r' => (*console).submit_line(),
                8 => (*console).backspace(),
                0x20..=0x7E => (*console).type_character(character),
                _ => {}
            }
        }
        (*console).draw_caret();
    }
    syscall::SyscallResult {
        value: length as u64,
        error: 0,
    }
}

fn valid_user_range(address: u64, length: usize) -> bool {
    valid_user_range_access(address, length, false)
}

fn valid_user_range_access(address: u64, length: usize, write: bool) -> bool {
    let Ok(length) = u64::try_from(length) else {
        return false;
    };
    // Overflow-safe single check against the user address space (M12).
    let Some(end) = security::checked_range(address, length, USER_CODE_BASE, USER_ADDRESS_LIMIT)
    else {
        return false;
    };
    let heap_end = USER_HEAP_NEXT.load(Ordering::Acquire);
    if end > heap_end {
        return false;
    }
    if length == 0 {
        return true;
    }

    let mut page_address = address & !(PAGE_SIZE - 1);
    let last_page = (end - 1) & !(PAGE_SIZE - 1);
    loop {
        if !user_page_allows_access(page_address, write) {
            return false;
        }
        if page_address == last_page {
            return true;
        }
        let Some(next) = page_address.checked_add(PAGE_SIZE) else {
            return false;
        };
        page_address = next;
    }
}

fn user_page_allows_access(address: u64, write: bool) -> bool {
    let hhdm = unsafe { core::ptr::addr_of!(HHDM_OFFSET).read_volatile() };
    let Some(root_address) = page_table_root().checked_add(hhdm) else {
        return false;
    };
    let pml4 = root_address as *const u64;
    let indexes = [
        ((address >> 39) & 0x1FF) as usize,
        ((address >> 30) & 0x1FF) as usize,
        ((address >> 21) & 0x1FF) as usize,
        ((address >> 12) & 0x1FF) as usize,
    ];
    let mut table = pml4;
    let mut path = [0u64; 4];
    for (level, index) in indexes.into_iter().enumerate() {
        let entry = unsafe { table.add(index).read_volatile() };
        path[level] = entry;
        if entry & 0x5 != 0x5 {
            return false;
        }
        if level > 0 && entry & (1 << 7) != 0 {
            return false;
        }
        if level == indexes.len() - 1 {
            return elf::user_mapping_allows_access(path, write);
        }
        let physical = entry & 0x000F_FFFF_FFFF_F000;
        let Some(virtual_address) = physical.checked_add(hhdm) else {
            return false;
        };
        table = virtual_address as *const u64;
    }
    false
}

impl Console {
    const LEFT: usize = 24;
    const INPUT_X: usize = Self::LEFT + 7 * 8;
    const TOP: usize = 24;
    const PROMPT_Y: usize = 112;
    const LINE_HEIGHT: usize = 16;
    const BACKGROUND: (u8, u8, u8) = (0x10, 0x14, 0x1C);
    const TEXT: (u8, u8, u8) = (0xFF, 0xFF, 0xFF);

    fn new(
        address: *mut u8,
        width: usize,
        height: usize,
        pitch: usize,
        pixel_format: PixelFormat,
    ) -> Self {
        let console = Self {
            address,
            width,
            height,
            pitch,
            pixel_format,
            cursor_y: Self::PROMPT_Y,
            cursor_x: Self::INPUT_X,
        };
        // Kernel internals are hidden: no header, no shell prompt, no caret.
        console
    }

    fn type_character(&mut self, character: u8) {
        if self.cursor_x.saturating_add(8) > self.width {
            return;
        }

        draw_text(
            self.address,
            self.width,
            self.height,
            self.pitch,
            self.pixel_format,
            self.cursor_x,
            self.cursor_y,
            core::str::from_utf8(core::slice::from_ref(&character)).unwrap_or(" "),
            Self::TEXT.0,
            Self::TEXT.1,
            Self::TEXT.2,
        );
        self.cursor_x = self.cursor_x.saturating_add(8);
    }

    fn backspace(&mut self) {
        if self.cursor_x <= Self::INPUT_X {
            return;
        }

        self.cursor_x -= 8;
        self.fill_rect(self.cursor_x, self.cursor_y, 8, 8, Self::BACKGROUND);
    }

    fn submit_line(&mut self) {
        self.cursor_x = Self::INPUT_X;
        self.cursor_y = self.cursor_y.saturating_add(Self::LINE_HEIGHT);
        if self.cursor_y + 8 >= self.height {
            clear_screen(
                self.address,
                self.width,
                self.height,
                self.pitch,
                self.pixel_format,
            );
            self.cursor_y = Self::PROMPT_Y;
            self.draw_header();
        }
        self.draw_prompt();
    }

    fn draw_caret(&self) {
        self.fill_rect(self.cursor_x, self.cursor_y + 7, 6, 1, Self::TEXT);
    }

    fn hide_caret(&self) {
        self.fill_rect(self.cursor_x, self.cursor_y + 7, 6, 1, Self::BACKGROUND);
    }

    fn draw_header(&self) {
        self.draw_string(
            Self::LEFT,
            Self::TOP,
            "ALPHAOS FREESTANDING KERNEL",
            0x45,
            0xD4,
            0x8B,
        );
        self.draw_string(
            Self::LEFT,
            Self::TOP + 24,
            "Type keys, Backspace edits, Enter submits.",
            0xB0,
            0xB0,
            0xB0,
        );
        self.draw_string(
            Self::LEFT,
            Self::TOP + 48,
            "IRQ1 PS/2 input: key events routed to foreground PID 1",
            0xB0,
            0xB0,
            0xB0,
        );
        self.draw_string(
            Self::LEFT,
            Self::TOP + 64,
            "read(): translated bytes; device_read(): key events",
            0xB0,
            0xB0,
            0xB0,
        );
    }

    fn draw_prompt(&self) {
        self.draw_string(
            Self::LEFT,
            self.cursor_y,
            "alpha> ",
            Self::TEXT.0,
            Self::TEXT.1,
            Self::TEXT.2,
        );
    }

    fn draw_string(&self, x: usize, y: usize, text: &str, red: u8, green: u8, blue: u8) {
        draw_text(
            self.address,
            self.width,
            self.height,
            self.pitch,
            self.pixel_format,
            x,
            y,
            text,
            red,
            green,
            blue,
        );
    }

    fn fill_rect(&self, x: usize, y: usize, width: usize, height: usize, color: (u8, u8, u8)) {
        for row in y..y.saturating_add(height).min(self.height) {
            for column in x..x.saturating_add(width).min(self.width) {
                write_pixel(
                    self.address,
                    self.width,
                    self.height,
                    self.pitch,
                    self.pixel_format,
                    column,
                    row,
                    color.0,
                    color.1,
                    color.2,
                );
            }
        }
    }
}

fn execute_command(command: &str, address: *mut u8, width: usize, height: usize, pitch: usize, pixel_format: PixelFormat) {
    let cmd = command.trim();
    if cmd.is_empty() {
        return;
    }

    match cmd {
        "help" => {
            draw_text(address, width, height, pitch, pixel_format, 24, 240, "Commands: mount, read, list, help (NTFS is read-only)", 0x40, 0xFF, 0x40);
        }
        "mount" => {
            // Read-only mount only. Safe writes require verified $LogFile
            // recovery, which is not implemented; mount_read_write stays disabled.
            match crate::ntfs::mount_read_only() {
                Ok(()) => {
                    draw_text(address, width, height, pitch, pixel_format, 24, 264, "NTFS mounted read-only", 0x40, 0xFF, 0x40);
                }
                Err(_) => {
                    draw_text(address, width, height, pitch, pixel_format, 24, 264, "NTFS mount failed", 0xFF, 0x40, 0x40);
                }
            }
        }
        "write" | "delete" => {
            draw_text(address, width, height, pitch, pixel_format, 24, 288, "NTFS writes disabled: EROFS", 0xFF, 0x40, 0x40);
        }
        "read" => {
            let mut buf = [0u8; 12];
            match read_at("/test.txt", 0, &mut buf) {
                Ok((n, _)) => {
                    let msg = if n == 0 { "NTFS read: empty" } else { "NTFS read OK" };
                    draw_text(address, width, height, pitch, pixel_format, 24, 312, msg, 0x40, 0xFF, 0x40);
                }
                _ => {
                    draw_text(address, width, height, pitch, pixel_format, 24, 312, "NTFS read failed", 0xFF, 0x40, 0x40);
                }
            }
        }
        "list" => {
            draw_text(address, width, height, pitch, pixel_format, 24, 360, "NTFS list: use directory syscalls", 0x40, 0xFF, 0x40);
        }
        _ => {
            draw_text(address, width, height, pitch, pixel_format, 24, 384, "Unknown command", 0xFF, 0x40, 0x40);
        }
    }
}

fn halt() -> ! {
    loop {
        unsafe {
            asm!("cli");
            asm!("hlt");
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    halt()
}
