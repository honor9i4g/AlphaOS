//! SMP foundation: Limine starts application processors with a private stack.
//! Each AP keeps its own FPU/SIMD state in its physical registers and reports
//! progress through per-CPU atomics. The BSP verifies every AP is running and
//! that its x87/XMM values are private to that core.

use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use limine::mp;

const MAX_CPUS: usize = 8;

static CPU_COUNT: AtomicU32 = AtomicU32::new(1);
static BSP_LAPIC: AtomicU32 = AtomicU32::new(u32::MAX);
static AP_COUNT: AtomicU32 = AtomicU32::new(0);
static AP_LAPIC: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(u32::MAX) }; MAX_CPUS];
static AP_ACTIVE: [AtomicBool; MAX_CPUS] = [const { AtomicBool::new(false) }; MAX_CPUS];
static AP_FPU_OK: [AtomicBool; MAX_CPUS] = [const { AtomicBool::new(false) }; MAX_CPUS];
static AP_TICKS: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
static SMP_STARTED: AtomicBool = AtomicBool::new(false);

const AP_THREAD_SLOTS: usize = 8;
static AP_QUEUE_LOCK: AtomicU8 = AtomicU8::new(0);
static AP_FINISHED: AtomicU32 = AtomicU32::new(0);
static AP_FAILURES: AtomicU32 = AtomicU32::new(0);
static mut AP_SCHED_RSP: [u64; MAX_CPUS] = [0; MAX_CPUS];
static AP_CURRENT_SLOT: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(u64::MAX) }; MAX_CPUS];

struct ApThread {
    used: bool,
    ready: bool,
    exited: bool,
    saved_rsp: u64,
    fpu: crate::FpuState,
}
static mut AP_THREADS: [ApThread; AP_THREAD_SLOTS] = [const { ApThread {
    used: false, ready: false, exited: false, saved_rsp: 0,
    fpu: crate::FpuState::empty(),
} }; AP_THREAD_SLOTS];
#[repr(C, align(16))]
struct ApThreadStack([u8; 4096]);
static mut AP_THREAD_STACKS: [ApThreadStack; AP_THREAD_SLOTS] =
    [const { ApThreadStack([0; 4096]) }; AP_THREAD_SLOTS];
static mut AP_SCHED_FPU: [crate::FpuState; MAX_CPUS] =
    [const { crate::FpuState::empty() }; MAX_CPUS];
static AP_THREAD_COUNTS: [AtomicU64; AP_THREAD_SLOTS] =
    [const { AtomicU64::new(0) }; AP_THREAD_SLOTS];

fn queue_lock() {
    while AP_QUEUE_LOCK
        .compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
}
fn queue_unlock() { AP_QUEUE_LOCK.store(0, Ordering::Release); }

/// Initialize the shared runnable queue before any AP starts.
pub fn prepare_threads() {
    queue_lock();
    unsafe {
        for i in 0..AP_THREAD_SLOTS {
            let base = core::ptr::addr_of_mut!(AP_THREAD_STACKS[i].0).cast::<u8>();
            let top = base.add(4096) as usize;
            let rsp = (top - 64) as *mut u64;
            for r in 0..6 { rsp.add(r).write(0); }
            rsp.add(6).write(ap_thread_bootstrap as usize as u64);
            AP_THREADS[i].used = true;
            AP_THREADS[i].ready = true;
            AP_THREADS[i].exited = false;
            AP_THREADS[i].saved_rsp = rsp as u64;
            AP_THREAD_COUNTS[i].store(0, Ordering::Relaxed);
        }
    }
    queue_unlock();
}

extern "C" fn ap_thread_bootstrap() -> ! {
    let cpu = current_cpu_index();
    let slot = AP_CURRENT_SLOT[cpu].load(Ordering::Acquire) as usize;
    // Per-thread FPU state is restored by the context switch into this thread.
    if slot < AP_THREAD_SLOTS {
        ap_thread_body(slot);
        unsafe {
            AP_THREADS[slot].ready = false;
            AP_THREADS[slot].exited = true;
        }
        AP_FINISHED.fetch_add(1, Ordering::AcqRel);
    } else {
        AP_FAILURES.fetch_add(1, Ordering::AcqRel);
    }
    ap_thread_yield();
    loop { core::hint::spin_loop(); }
}

fn ap_thread_body(slot: usize) {
    // Keep x87/XMM state in registers the compiler treats as callee-saved.
    let value = 0x2211_4433_6655_8877u64.wrapping_add(slot as u64);
    unsafe {
        asm!("movq xmm6, {v}", v = in(reg) value, options(nostack));
        asm!("fld1", options(nostack));
    }
    for _ in 0..3 {
        AP_THREAD_COUNTS[slot].fetch_add(1, Ordering::AcqRel);
        ap_thread_yield();
    }
    let mut xmm = 0u64;
    let mut x87 = 0u64;
    unsafe {
        asm!("movq {out}, xmm6", out = out(reg) xmm, options(nostack));
        asm!("fstp qword ptr [{p}]", p = in(reg) &mut x87, options(nostack));
    }
    if xmm != value || x87 != 0x3ff0_0000_0000_0000u64 {
        AP_FAILURES.fetch_add(1, Ordering::AcqRel);
    }
}

/// Per-core index in GS:0. A single global would be overwritten by every AP,
/// so the running core is identified through its own GS base.
static mut CPU_INDEX_GS: [u64; MAX_CPUS] = [0; MAX_CPUS];
fn set_cpu_index(index: usize) {
    let addr = unsafe { core::ptr::addr_of!(CPU_INDEX_GS[index]) as u64 };
    unsafe {
        asm!(
            "wrmsr",
            in("ecx") 0xC000_0101u32,
            in("eax") addr as u32,
            in("edx") (addr >> 32) as u32,
            options(nostack, preserves_flags),
        );
        core::ptr::write_volatile(core::ptr::addr_of_mut!(CPU_INDEX_GS[index]), index as u64);
    }
}
fn current_cpu_index() -> usize {
    let value: u64;
    unsafe { asm!("mov {}, qword ptr gs:[0]", out(reg) value, options(nomem, nostack, preserves_flags)); }
    value as usize
}

#[unsafe(no_mangle)]
extern "C" fn ap_thread_yield() {
    let cpu = current_cpu_index();
    if cpu >= MAX_CPUS { return; }
    let slot = AP_CURRENT_SLOT[cpu].load(Ordering::Acquire) as usize;
    if slot >= AP_THREAD_SLOTS { return; }
    let sched_rsp = unsafe { AP_SCHED_RSP[cpu] };
    if sched_rsp == 0 { return; }
    unsafe {
        if !AP_THREADS[slot].exited { AP_THREADS[slot].ready = true; }
        crate::kernel_thread_context_switch(
            sched_rsp,
            core::ptr::addr_of_mut!(AP_THREADS[slot].saved_rsp),
            core::ptr::addr_of_mut!(AP_THREADS[slot].fpu),
            core::ptr::addr_of!(AP_SCHED_FPU[cpu]),
        );
    }
}

/// Each AP repeatedly picks a runnable thread from the shared queue and
/// switches to it. The queue lock serializes selection across cores.
fn ap_scheduler(cpu: usize) -> ! {
    AP_CURRENT_SLOT[cpu].store(u64::MAX, Ordering::Release);
    loop {
        queue_lock();
        let mut next = None;
        unsafe {
            for i in 0..AP_THREAD_SLOTS {
                if AP_THREADS[i].used && AP_THREADS[i].ready && !AP_THREADS[i].exited {
                    AP_THREADS[i].ready = false;
                    next = Some(i);
                    break;
                }
            }
        }
        queue_unlock();
        let Some(i) = next else {
            for _ in 0..256 { core::hint::spin_loop(); }
            continue;
        };
        AP_CURRENT_SLOT[cpu].store(i as u64, Ordering::Release);
        unsafe {
            let next_rsp = AP_THREADS[i].saved_rsp;
            crate::kernel_thread_context_switch(
                next_rsp,
                core::ptr::addr_of_mut!(AP_SCHED_RSP[cpu]),
                core::ptr::addr_of_mut!(AP_SCHED_FPU[cpu]),
                core::ptr::addr_of!(AP_THREADS[i].fpu),
            );
        }
        AP_CURRENT_SLOT[cpu].store(u64::MAX, Ordering::Release);
    }
}

fn index_for_lapic(lapic: u32) -> Option<usize> {
    for i in 0..MAX_CPUS {
        if AP_LAPIC[i].load(Ordering::Acquire) == lapic {
            return Some(i);
        }
    }
    None
}

/// Start every available application processor via Limine's MP protocol.
pub fn start(response: &limine::response::MpResponse) -> bool {
    if SMP_STARTED.load(Ordering::Acquire) {
        return true;
    }
    let cpus = response.cpus();
    let bsp = response.bsp_lapic_id();
    BSP_LAPIC.store(bsp, Ordering::Release);
    let count = cpus.len().min(MAX_CPUS);
    CPU_COUNT.store(count as u32, Ordering::Release);

    prepare_threads();
    let mut aps = 0usize;
    for (index, cpu) in cpus.iter().take(count).enumerate() {
        AP_LAPIC[index].store(cpu.lapic_id, Ordering::Release);
        if cpu.lapic_id != bsp {
            aps += 1;
            cpu.goto_address.write(ap_entry);
        }
    }
    AP_COUNT.store(aps as u32, Ordering::Release);
    SMP_STARTED.store(true, Ordering::Release);
    true
}

/// AP entry point. Runs on the 64 KiB stack provided by Limine.
extern "C" fn ap_entry(cpu: &mp::Cpu) -> ! {
    let Some(index) = index_for_lapic(cpu.lapic_id) else {
        loop { core::hint::spin_loop(); }
    };
    AP_ACTIVE[index].store(true, Ordering::Release);

    // CR0/CR4 and the FPU state are per-core: Limine does not guarantee the
    // application processors inherited the BSP's OSFXSR/SSE settings.
    unsafe {
        let mut cr0: u64;
        asm!("mov {}, cr0", out(reg) cr0, options(nomem, nostack, preserves_flags));
        cr0 = (cr0 | (1 << 1) | (1 << 5)) & !((1 << 2) | (1 << 3));
        asm!("mov cr0, {}", in(reg) cr0, options(nostack, preserves_flags));
        let mut cr4: u64;
        asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags));
        cr4 |= (1 << 9) | (1 << 10);
        asm!("mov cr4, {}", in(reg) cr4, options(nostack, preserves_flags));
        asm!("fninit", options(nostack, preserves_flags));
    }

    // Per-core FPU/SIMD state: a value unique to this core must survive a
    // spin period. No other core can observe these registers.
    let value = 0x1122_3344_5566_7788u64.wrapping_add(index as u64);
    unsafe {
        asm!("movq xmm0, {v}", v = in(reg) value, options(nostack));
        asm!("fld1", options(nostack));
    }
    for _ in 0..50_000u32 {
        core::hint::spin_loop();
    }
    let mut xmm = 0u64;
    let mut x87 = 0u64;
    unsafe {
        asm!("movq {out}, xmm0", out = out(reg) xmm, options(nostack));
        asm!("fstp qword ptr [{p}]", p = in(reg) &mut x87, options(nostack));
    }
    if xmm == value && x87 == 0x3ff0_0000_0000_0000u64 {
        AP_FPU_OK[index].store(true, Ordering::Release);
    }

    // Switch from the AP test loop to the shared cross-core thread scheduler.
    set_cpu_index(index);
    ap_scheduler(index);
}

fn busy_wait() {
    for _ in 0..2_000_000u32 {
        core::hint::spin_loop();
    }
}

/// Called on the BSP after AP startup. Requires every AP to be active, to have
/// passed its private FPU check, and to have made forward progress.
pub fn self_test() -> bool {
    let expected = AP_COUNT.load(Ordering::Acquire) as usize;
    // Give APs time to start, pass their private FPU check, and drain the
    // shared runnable queue across cores.
    for _ in 0..20 { busy_wait(); }
    crate::debug_write("M11 SMP diag: aps=");
    crate::debug_write_decimal(expected as u64);
    crate::debug_write(" active=");
    for i in 0..MAX_CPUS {
        crate::debug_write_decimal(AP_ACTIVE[i].load(Ordering::Acquire) as u64);
        crate::debug_write(",");
    }
    crate::debug_write(" fpu=");
    for i in 0..MAX_CPUS {
        crate::debug_write_decimal(AP_FPU_OK[i].load(Ordering::Acquire) as u64);
        crate::debug_write(",");
    }
    crate::debug_write(" finished=");
    crate::debug_write_decimal(AP_FINISHED.load(Ordering::Acquire) as u64);
    crate::debug_write(" failures=");
    crate::debug_write_decimal(AP_FAILURES.load(Ordering::Acquire) as u64);
    crate::debug_write(" counts=");
    for i in 0..AP_THREAD_SLOTS {
        crate::debug_write_decimal(AP_THREAD_COUNTS[i].load(Ordering::Acquire));
        crate::debug_write(",");
    }
    crate::debug_write("\n");
    for i in 0..MAX_CPUS {
        if AP_LAPIC[i].load(Ordering::Acquire) == BSP_LAPIC.load(Ordering::Acquire) {
            continue; // BSP runs the main kernel loop
        }
        if !AP_ACTIVE[i].load(Ordering::Acquire) && AP_LAPIC[i].load(Ordering::Acquire) != u32::MAX {
            return false;
        }
        if AP_ACTIVE[i].load(Ordering::Acquire) && !AP_FPU_OK[i].load(Ordering::Acquire) {
            return false;
        }
    }
    // Every shared-queue thread must have run to completion on some core,
    // with its per-thread FPU state intact.
    if AP_FINISHED.load(Ordering::Acquire) as usize != AP_THREAD_SLOTS { return false; }
    if AP_FAILURES.load(Ordering::Acquire) != 0 { return false; }
    for i in 0..AP_THREAD_SLOTS {
        if AP_THREAD_COUNTS[i].load(Ordering::Acquire) != 3 { return false; }
    }
    CPU_COUNT.load(Ordering::Acquire) as usize == expected + 1
}
