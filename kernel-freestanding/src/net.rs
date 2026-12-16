//! Minimal e1000 (82540EM) Ethernet driver for QEMU virtual machines.
//! Polling only, no interrupts, no TCP/IP stack. Enough to prove the VM has a
//! working virtual Ethernet link and to move raw frames.

use core::sync::atomic::{AtomicU64, Ordering};

const DESC_COUNT: usize = 32;
const BUF_SIZE: usize = 2048;

const CTRL: u64 = 0x0000;
const CTRL_RST: u32 = 1 << 26;
const STATUS: u64 = 0x0008;
const STATUS_LNK: u32 = 1 << 1;
const RAL: u64 = 0x0054;
const RAH: u64 = 0x0058;
const RDBAL: u64 = 0x0100;
const RDBAH: u64 = 0x0104;
const RDLEN: u64 = 0x0108;
const RDH: u64 = 0x0110;
const RDT: u64 = 0x0118;
const RCTRL: u64 = 0x0500;
const TDBAL: u64 = 0x3800;
const TDBAH: u64 = 0x3804;
const TDLEN: u64 = 0x3808;
const TDH: u64 = 0x3810;
const TDT: u64 = 0x3818;
const TCTL: u64 = 0x0400;

static MMIO: AtomicU64 = AtomicU64::new(0);
static RX_DESC_PHYS: AtomicU64 = AtomicU64::new(0);
static RX_DESC_VIRT: AtomicU64 = AtomicU64::new(0);
static TX_DESC_PHYS: AtomicU64 = AtomicU64::new(0);
static TX_DESC_VIRT: AtomicU64 = AtomicU64::new(0);
static RX_BUF_VIRT: AtomicU64 = AtomicU64::new(0);
static TX_BUF_VIRT: AtomicU64 = AtomicU64::new(0);
static RX_HEAD: AtomicU64 = AtomicU64::new(0);
static TX_TAIL: AtomicU64 = AtomicU64::new(0);
static RX_PACKETS: AtomicU64 = AtomicU64::new(0);
static TX_PACKETS: AtomicU64 = AtomicU64::new(0);

unsafe fn rd(offset: u64) -> u32 {
    core::ptr::read_volatile((MMIO.load(Ordering::Relaxed) + offset) as *const u32)
}
unsafe fn wr(offset: u64, value: u32) {
    core::ptr::write_volatile((MMIO.load(Ordering::Relaxed) + offset) as *mut u32, value);
}

fn alloc_page() -> Option<(u64, *mut u8)> { unsafe { crate::allocate_page() } }

/// Detect a QEMU e1000 PCI device and bring the link up.
pub fn init() -> bool {
    if MMIO.load(Ordering::Acquire) != 0 { return true; }
    for bus in 0..=255u8 {
        for slot in 0..32u8 {
            for func in 0..8u8 {
                let vendor = crate::storage::pci_read_config(bus, slot, func, 0) as u16;
                let device = (crate::storage::pci_read_config(bus, slot, func, 0) >> 16) as u16;
                let class = crate::storage::pci_read_config(bus, slot, func, 8);
                if vendor != 0x8086 || device != 0x100e || (class >> 24) != 0x02 {
                    continue;
                }
                crate::debug_write("M12 NET: e1000 found at ");
                crate::debug_write_hex(bus as u64);
                crate::debug_write(":");
                crate::debug_write_hex(slot as u64);
                crate::debug_write("\n");
                crate::storage::pci_write_config(bus, slot, func, 4, 0x0000_0007);

                let bar = (crate::storage::pci_read_bar(bus, slot, func, 0) & !0xF) as u64;
                for page in 0..4u64 {
                    if !crate::map_mmio_page(bar + page * 0x1000) {
                        crate::debug_write("M12 NET: MMIO map failed\n");
                        return false;
                    }
                }
                let Some(mmio) = crate::phys_to_virt(bar) else { return false; };
                MMIO.store(mmio, Ordering::Release);
                return setup();
            }
        }
    }
    crate::debug_write("M12 NET: no e1000 device\n");
    false
}

fn setup() -> bool {
    let (rx_desc_p, rx_desc_v) = match alloc_page() { Some(v) => v, None => return false };
    let (tx_desc_p, tx_desc_v) = match alloc_page() { Some(v) => v, None => return false };
    let (rx_buf_p, rx_buf_v) = match alloc_page() { Some(v) => v, None => return false };
    let (tx_buf_p, tx_buf_v) = match alloc_page() { Some(v) => v, None => return false };
    RX_DESC_PHYS.store(rx_desc_p, Ordering::Relaxed);
    RX_DESC_VIRT.store(rx_desc_v as u64, Ordering::Relaxed);
    TX_DESC_PHYS.store(tx_desc_p, Ordering::Relaxed);
    TX_DESC_VIRT.store(tx_desc_v as u64, Ordering::Relaxed);
    RX_BUF_VIRT.store(rx_buf_v as u64, Ordering::Relaxed);
    TX_BUF_VIRT.store(tx_buf_v as u64, Ordering::Relaxed);

    unsafe {
        wr(CTRL, rd(CTRL) | CTRL_RST);
        for _ in 0..100_000 { core::hint::spin_loop(); }
        wr(CTRL, 0);

        // A locally administered MAC is fine for a VM.
        wr(RAL, 0x5455_0001);
        wr(RAH, 0x0000_5254);

        // RX descriptors: one 2 KiB buffer each, status zeroed.
        let rx = rx_desc_v as *mut u32;
        for i in 0..DESC_COUNT {
            let base = i * 4;
            *rx.add(base) = (rx_buf_p as u32) + (i * BUF_SIZE) as u32;
            *rx.add(base + 1) = 0;
            *rx.add(base + 2) = BUF_SIZE as u32;
            *rx.add(base + 3) = 0;
        }
        wr(RDBAL, rx_desc_p as u32);
        wr(RDBAH, (rx_desc_p >> 32) as u32);
        wr(RDLEN, (DESC_COUNT * 16) as u32);
        wr(RDH, 0);
        wr(RDT, (DESC_COUNT - 1) as u32);
        wr(RCTRL, 1);

        // TX descriptors: all point at the same bounce buffer.
        let tx = tx_desc_v as *mut u32;
        for i in 0..DESC_COUNT {
            let base = i * 4;
            *tx.add(base) = tx_buf_p as u32;
            *tx.add(base + 1) = 0;
            *tx.add(base + 2) = 0;
            *tx.add(base + 3) = 0;
        }
        wr(TDBAL, tx_desc_p as u32);
        wr(TDBAH, (tx_desc_p >> 32) as u32);
        wr(TDLEN, (DESC_COUNT * 16) as u32);
        wr(TDH, 0);
        wr(TDT, 0);
        wr(TCTL, (1 << 1) | (1 << 4));
    }
    core::sync::atomic::fence(Ordering::SeqCst);
    crate::debug_write("M12 NET: link=");
    crate::debug_write_decimal((unsafe { rd(STATUS) } & STATUS_LNK) as u64);
    crate::debug_write("\n");
    true
}

/// Poll one received frame into `buf`. Returns its length.
pub fn poll_rx(buf: &mut [u8]) -> Option<usize> {
    if MMIO.load(Ordering::Acquire) == 0 { return None; }
    unsafe {
        let head = (rd(RDH) as usize) % DESC_COUNT;
        let desc = RX_DESC_VIRT.load(Ordering::Relaxed) as *const u32;
        let status = *desc.add(head * 4 + 3);
        if status & 1 == 0 { return None; }
        let len = (*desc.add(head * 4 + 2) as usize).min(buf.len());
        let src = (RX_BUF_VIRT.load(Ordering::Relaxed) as *const u8).add(head * BUF_SIZE);
        core::ptr::copy_nonoverlapping(src, buf.as_mut_ptr(), len);
        // Recycle the descriptor.
        let d = RX_DESC_VIRT.load(Ordering::Relaxed) as *mut u32;
        *d.add(head * 4 + 3) = 0;
        wr(RDH, ((head + 1) % DESC_COUNT) as u32);
        RX_HEAD.store(RX_HEAD.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
        RX_PACKETS.fetch_add(1, Ordering::Relaxed);
        Some(len)
    }
}

/// Send one raw Ethernet frame.
pub fn send(frame: &[u8]) -> bool {
    if MMIO.load(Ordering::Acquire) == 0 || frame.is_empty() || frame.len() > BUF_SIZE {
        return false;
    }
    unsafe {
        let tail = (rd(TDT) as usize) % DESC_COUNT;
        let dst = TX_BUF_VIRT.load(Ordering::Relaxed) as *mut u8;
        core::ptr::copy_nonoverlapping(frame.as_ptr(), dst, frame.len());
        let d = TX_DESC_VIRT.load(Ordering::Relaxed) as *mut u32;
        let base = tail * 4;
        *d.add(base + 2) = frame.len() as u32;
        *d.add(base + 3) = (1 << 1) | (1 << 3); // EOF | RS
        core::sync::atomic::fence(Ordering::SeqCst);
        wr(TDT, ((tail + 1) % DESC_COUNT) as u32);
        TX_TAIL.store(TX_TAIL.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
        TX_PACKETS.fetch_add(1, Ordering::Relaxed);
        true
    }
}

pub fn stats() -> (u64, u64) {
    (RX_PACKETS.load(Ordering::Acquire), TX_PACKETS.load(Ordering::Acquire))
}
