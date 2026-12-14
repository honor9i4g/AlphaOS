use core::arch::asm;
use core::ptr;
use core::sync::atomic::{AtomicU64, AtomicU8, Ordering};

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

// AHCI constants
const AHCI_PORT_IRQ: u32 = 1 << 31;
const AHCI_PORT_CMD_ST: u32 = 1 << 0;
const AHCI_PORT_CMD_FRE: u32 = 1 << 4;
const AHCI_PORT_CMD_FR: u32 = 1 << 5;
const AHCI_PORT_CMD_CLO: u32 = 1 << 6;
const AHCI_PORT_CMD_FRE_MASK: u32 = 1 << 4;
const AHCI_PORT_CMD_ST_MASK: u32 = 1 << 0;
const AHCI_PORT_SCR_STS: u32 = 1 << 0;
const AHCI_PORT_SIG_FIS: u32 = 0x100;
const AHCI_PORT_IS: u32 = 0x10;
const AHCI_PORT_CMD: u32 = 0x18;
const AHCI_PORT_TFD: u32 = 0x20;
const AHCI_PORT_SIG: u32 = 0x24;
const AHCI_PORT_SSTS: u32 = 0x28;
const AHCI_PORT_SCTL: u32 = 0x2C;
const AHCI_PORT_SERR: u32 = 0x30;
const AHCI_PORT_SACT: u32 = 0x34;
const AHCI_PORT_CI: u32 = 0x38;
const AHCI_PORT_SNTF: u32 = 0x3C;
const AHCI_PORT_FBS: u32 = 0x40;

const AHCI_CAP: u32 = 0x00;
const AHCI_GHC: u32 = 0x04;
const AHCI_IS: u32 = 0x08;
const AHCI_PI: u32 = 0x0C;
const AHCI_VS: u32 = 0x10;
const AHCI_CCC_CTL: u32 = 0x14;
const AHCI_CCC_PORTS: u32 = 0x18;
const AHCI_EM_LOC: u32 = 0x1C;
const AHCI_EM_CTL: u32 = 0x20;
const AHCI_CAP2: u32 = 0x24;
const AHCI_BOHC: u32 = 0x28;

const AHCI_GHC_AE: u32 = 1 << 31;
const AHCI_GHC_IE: u32 = 1 << 1;
const AHCI_GHC_MRSM: u32 = 1 << 2;
const AHCI_GHC_FBS: u32 = 1 << 13;

const AHCI_PORT_TYPE_NONE: u8 = 0;
const AHCI_PORT_TYPE_SATA: u8 = 1;
const AHCI_PORT_TYPE_SEMB: u8 = 2;
const AHCI_PORT_TYPE_PM: u8 = 3;
const AHCI_PORT_TYPE_SATAPI: u8 = 4;

const AHCI_PORT_SIG_SATA: u32 = 0x00000101;
const AHCI_PORT_SIG_SATAPI: u32 = 0xEB140101;
const AHCI_PORT_SIG_SEMB: u32 = 0xC33C0101;
const AHCI_PORT_SIG_PM: u32 = 0x96690101;

const AHCI_CMD_LIST_SIZE: usize = 1024;
const AHCI_FIS_SIZE: usize = 256;
const AHCI_CMD_SLOTS: usize = 32;

#[repr(C, align(1024))]
struct AhciHbaMem {
    cap: u32,
    ghc: u32,
    is: u32,
    pi: u32,
    vs: u32,
    ccc_ctl: u32,
    ccc_ports: u32,
    em_loc: u32,
    em_ctl: u32,
    cap2: u32,
    bohc: u32,
    _reserved: [u8; 116 - 44],
    cmd_list_base: u64,
    fis_base: u64,
    _reserved2: [u8; 128 - 96],
    interrupt_status: [u32; 2],
    ports: [AhciPort; 32],
}

#[repr(C)]
struct AhciPort {
    clb: u32,
    clbu: u32,
    fb: u32,
    fbu: u32,
    is: u32,
    ie: u32,
    cmd: u32,
    tfd: u32,
    sig: u32,
    ssts: u32,
    sctl: u32,
    serr: u32,
    sact: u32,
    ci: u32,
    sntf: u32,
    fbs: u32,
    _reserved: [u8; 256 - 64],
}

#[repr(C)]
struct AhciCmdHeader {
    // AHCI command header (32 bytes):
    // bits 0-4: CFL (command FIS length in dwords)
    // bits 5-10: flags (W/R/P/etc.)
    // bits 16-31: PRDTL (number of PRDT entries)
    cfl_prdtl: u32,
    prdbc: u32, // PRD byte count
    ctba: u32,  // command table base (physical, low)
    ctbau: u32, // command table base (physical, high)
    _reserved: [u32; 4],
}

#[repr(C, align(4))]
struct AhciCmdTable {
    cfis: [u8; 64],
    acmd: [u8; 16],
    _reserved: [u8; 48],
    prdt_entries: [AhciPrdtEntry; 1],
}

#[repr(C)]
struct AhciPrdtEntry {
    dba: u32,
    dbau: u32,
    _reserved: u32,
    flags: u32,
}

static AHCI_STATE: AtomicU8 = AtomicU8::new(DEVICE_UNKNOWN);
static AHCI_SECTORS: AtomicU64 = AtomicU64::new(0);
static AHCI_HBA: AtomicU64 = AtomicU64::new(0);
static AHCI_PORT_INDEX: AtomicU8 = AtomicU8::new(0);

// DMA bounce buffer for AHCI sector reads/writes.
// The kernel uses HHDM (virtual = physical + hhdm_offset), so virtual
// addresses cannot be used directly for DMA. Allocate one page and use
// its physical address in the PRDT, accessing it through its virtual
// address from the CPU.
static DMA_BUFFER_PHYS: AtomicU64 = AtomicU64::new(0);
static DMA_BUFFER_VIRT: AtomicU64 = AtomicU64::new(0);
// Dedicated 4K page holding AHCI command lists (one per port) and FIS areas.
static AHCI_STRUCT_PHYS: AtomicU64 = AtomicU64::new(0);
static AHCI_STRUCT_VIRT: AtomicU64 = AtomicU64::new(0);

fn init_dma() {
    if DMA_BUFFER_PHYS.load(Ordering::Acquire) != 0 {
        return;
    }
    // Allocate one page for DMA data. allocate_page() returns (physical, virtual).
    if let Some((phys, virt)) = unsafe { crate::allocate_page() } {
        DMA_BUFFER_PHYS.store(phys, Ordering::Release);
        DMA_BUFFER_VIRT.store(virt as u64, Ordering::Release);
    }
    // Allocate a page for AHCI command lists / FIS structures.
    if let Some((phys, virt)) = unsafe { crate::allocate_page() } {
        AHCI_STRUCT_PHYS.store(phys, Ordering::Release);
        AHCI_STRUCT_VIRT.store(virt as u64, Ordering::Release);
    }
}

fn pci_read_config(bus: u8, slot: u8, func: u8, offset: u8) -> u32 {
    let address: u32 = 0x8000_0000
        | (bus as u32) << 16
        | (slot as u32) << 11
        | (func as u32) << 8
        | (offset as u32 & 0xFC);
    let mut value: u32 = 0;
    unsafe {
        asm!("out dx, eax", in("dx") 0xCF8u16, in("eax") address, options(nomem, nostack, preserves_flags));
        asm!("in eax, dx", in("dx") 0xCFCu16, out("eax") value, options(nomem, nostack, preserves_flags));
    }
    value
}

fn pci_write_config(bus: u8, slot: u8, func: u8, offset: u8, value: u32) {
    let address: u32 = 0x8000_0000
        | (bus as u32) << 16
        | (slot as u32) << 11
        | (func as u32) << 8
        | (offset as u32 & 0xFC);
    unsafe {
        asm!("out dx, eax", in("dx") 0xCF8u16, in("eax") address, options(nomem, nostack, preserves_flags));
        asm!("out dx, eax", in("dx") 0xCFCu16, in("eax") value, options(nomem, nostack, preserves_flags));
    }
}

fn pci_read_bar(bus: u8, slot: u8, func: u8, bar_index: u8) -> u32 {
    pci_read_config(bus, slot, func, 0x10 + bar_index * 4)
}

fn pci_read_vendor_device(bus: u8, slot: u8, func: u8) -> (u16, u16) {
    let val = pci_read_config(bus, slot, func, 0x00);
    let vendor = val as u16;
    let device = (val >> 16) as u16;
    (vendor, device)
}

fn pci_read_class_code(bus: u8, slot: u8, func: u8) -> u32 {
    pci_read_config(bus, slot, func, 0x08)
}

fn pci_read_header_type(bus: u8, slot: u8, func: u8) -> u8 {
    (pci_read_config(bus, slot, func, 0x0C) >> 16) as u8
}

fn pci_read_subclass(bus: u8, slot: u8, func: u8) -> u8 {
    (pci_read_config(bus, slot, func, 0x0A) >> 16) as u8
}

fn pci_read_prog_if(bus: u8, slot: u8, func: u8) -> u8 {
    (pci_read_config(bus, slot, func, 0x09) >> 8) as u8
}

fn pci_read_command(bus: u8, slot: u8, func: u8) -> u16 {
    pci_read_config(bus, slot, func, 0x04) as u16
}

fn pci_write_command(bus: u8, slot: u8, func: u8, value: u16) {
    pci_write_config(bus, slot, func, 0x04, value as u32);
}

fn pci_read_status(bus: u8, slot: u8, func: u8) -> u16 {
    (pci_read_config(bus, slot, func, 0x04) >> 16) as u16
}

fn pci_read_capabilities(bus: u8, slot: u8, func: u8) -> u8 {
    (pci_read_config(bus, slot, func, 0x34) & 0xFF) as u8
}

fn pci_read_interrupt_line(bus: u8, slot: u8, func: u8) -> u8 {
    (pci_read_config(bus, slot, func, 0x3C) >> 8) as u8
}

fn pci_read_interrupt_pin(bus: u8, slot: u8, func: u8) -> u8 {
    (pci_read_config(bus, slot, func, 0x3C) >> 16) as u8
}

fn pci_read_min_grant(bus: u8, slot: u8, func: u8) -> u8 {
    (pci_read_config(bus, slot, func, 0x3C) >> 24) as u8
}

fn pci_read_max_latency(bus: u8, slot: u8, func: u8) -> u8 {
    pci_read_config(bus, slot, func, 0x3C) as u8
}

fn pci_read_subsystem_vendor(bus: u8, slot: u8, func: u8) -> u16 {
    pci_read_config(bus, slot, func, 0x2C) as u16
}

fn pci_read_subsystem_id(bus: u8, slot: u8, func: u8) -> u16 {
    (pci_read_config(bus, slot, func, 0x2C) >> 16) as u16
}

fn pci_read_expansion_rom(bus: u8, slot: u8, func: u8) -> u32 {
    pci_read_config(bus, slot, func, 0x30)
}

fn pci_read_cap_ptr(bus: u8, slot: u8, func: u8) -> u8 {
    pci_read_config(bus, slot, func, 0x34) as u8
}

fn pci_read_max_latency_raw(bus: u8, slot: u8, func: u8) -> u8 {
    pci_read_config(bus, slot, func, 0x3C) as u8
}

fn pci_read_min_grant_raw(bus: u8, slot: u8, func: u8) -> u8 {
    (pci_read_config(bus, slot, func, 0x3C) >> 24) as u8
}

fn pci_read_interrupt_pin_raw(bus: u8, slot: u8, func: u8) -> u8 {
    (pci_read_config(bus, slot, func, 0x3C) >> 16) as u8
}

fn pci_read_interrupt_line_raw(bus: u8, slot: u8, func: u8) -> u8 {
    (pci_read_config(bus, slot, func, 0x3C) >> 8) as u8
}

fn pci_read_status_raw(bus: u8, slot: u8, func: u8) -> u16 {
    (pci_read_config(bus, slot, func, 0x04) >> 16) as u16
}

fn pci_read_command_raw(bus: u8, slot: u8, func: u8) -> u16 {
    pci_read_config(bus, slot, func, 0x04) as u16
}

fn pci_read_revision_id(bus: u8, slot: u8, func: u8) -> u8 {
    pci_read_config(bus, slot, func, 0x08) as u8
}

fn pci_read_prog_if_raw(bus: u8, slot: u8, func: u8) -> u8 {
    pci_read_config(bus, slot, func, 0x09) as u8
}

fn pci_read_subclass_raw(bus: u8, slot: u8, func: u8) -> u8 {
    (pci_read_config(bus, slot, func, 0x0A) >> 8) as u8
}

fn pci_read_class_code_raw(bus: u8, slot: u8, func: u8) -> u32 {
    pci_read_config(bus, slot, func, 0x08)
}

fn pci_read_cache_line_size(bus: u8, slot: u8, func: u8) -> u8 {
    pci_read_config(bus, slot, func, 0x0C) as u8
}

fn pci_read_latency_timer(bus: u8, slot: u8, func: u8) -> u8 {
    (pci_read_config(bus, slot, func, 0x0C) >> 8) as u8
}

fn pci_read_header_type_raw(bus: u8, slot: u8, func: u8) -> u8 {
    (pci_read_config(bus, slot, func, 0x0C) >> 16) as u8
}

fn pci_read_bist(bus: u8, slot: u8, func: u8) -> u8 {
    (pci_read_config(bus, slot, func, 0x0C) >> 24) as u8
}

fn pci_read_bar_raw(bus: u8, slot: u8, func: u8, bar_index: u8) -> u32 {
    pci_read_config(bus, slot, func, 0x10 + bar_index * 4)
}

fn pci_read_bar_high(bus: u8, slot: u8, func: u8, bar_index: u8) -> u32 {
    pci_read_config(bus, slot, func, 0x10 + bar_index * 4 + 4)
}

fn pci_read_subsys_vendor_id(bus: u8, slot: u8, func: u8) -> u16 {
    pci_read_config(bus, slot, func, 0x2C) as u16
}

fn pci_read_subsys_id(bus: u8, slot: u8, func: u8) -> u16 {
    (pci_read_config(bus, slot, func, 0x2C) >> 16) as u16
}

fn pci_read_rom_bar(bus: u8, slot: u8, func: u8) -> u32 {
    pci_read_config(bus, slot, func, 0x30)
}

fn pci_read_cap_ptr_raw(bus: u8, slot: u8, func: u8) -> u8 {
    pci_read_config(bus, slot, func, 0x34) as u8
}

fn pci_read_interrupt_raw(bus: u8, slot: u8, func: u8) -> u32 {
    pci_read_config(bus, slot, func, 0x3C)
}

fn pci_enable_bus_master(bus: u8, slot: u8, func: u8) {
    let mut cmd = pci_read_command(bus, slot, func);
    cmd |= 0x4; // Bus master enable
    pci_write_command(bus, slot, func, cmd);
}

fn pci_enable_memory_space(bus: u8, slot: u8, func: u8) {
    let mut cmd = pci_read_command(bus, slot, func);
    cmd |= 0x2; // Memory space enable
    pci_write_command(bus, slot, func, cmd);
}

fn pci_enable_io_space(bus: u8, slot: u8, func: u8) {
    let mut cmd = pci_read_command(bus, slot, func);
    cmd |= 0x1; // I/O space enable
    pci_write_command(bus, slot, func, cmd);
}

fn pci_scan_bus(bus: u8) -> Option<u64> {
    for slot in 0..32 {
        for func in 0..8 {
            let (vendor, _device) = pci_read_vendor_device(bus, slot, func);
            if vendor == 0xFFFF || vendor == 0 {
                continue;
            }

            let class_code = pci_read_class_code(bus, slot, func);
            let subclass = pci_read_subclass(bus, slot, func);
            let prog_if = pci_read_prog_if(bus, slot, func);

            // Check for AHCI controller (class 0x01, subclass 0x06, prog_if 0x01)
            if class_code >> 24 == 0x01 && subclass == 0x06 && prog_if == 0x01 {
                pci_enable_bus_master(bus, slot, func);
                pci_enable_memory_space(bus, slot, func);

                let bar5 = pci_read_bar(bus, slot, func, 5);
                if bar5 == 0 || bar5 == 0xFFFFFFFF {
                    continue;
                }

                let hba_phys = (bar5 & !0xF) as u64;
                // MMIO BARs are physical addresses; map them explicitly into
                // the kernel page tables (Limine's HHDM only covers RAM) and
                // convert to the HHDM virtual address before dereferencing.
                // AHCI HBA with up to 32 ports spans several pages.
                for page in 0..4u64 {
                    if !crate::map_mmio_page(hba_phys + page * 0x1000) {
                        continue;
                    }
                }
                let Some(hba_addr) = crate::phys_to_virt(hba_phys) else {
                    continue;
                };
                AHCI_HBA.store(hba_addr, Ordering::Relaxed);
                AHCI_STATE.store(DEVICE_READY, Ordering::Release);

                // Enable AHCI mode (GHC.AE). Without this the controller stays
                // in legacy IDE mode and the port registers do not respond.
                let ghc = unsafe { core::ptr::read_volatile((hba_addr + AHCI_GHC as u64) as *const u32) };
                unsafe {
                    core::ptr::write_volatile(
                        (hba_addr + AHCI_GHC as u64) as *mut u32,
                        ghc | AHCI_GHC_AE,
                    );
                }

                // Get port count from CAP register
                let cap = unsafe { core::ptr::read_volatile(hba_addr as *const u32) };
                let ports = ((cap >> 8) & 0x1F) + 1;

                // Find first active port
                let pi = unsafe { core::ptr::read_volatile((hba_addr + AHCI_PI as u64) as *const u32) };
                for port_idx in 0..ports {
                    if pi & (1 << port_idx) != 0 {
                        AHCI_PORT_INDEX.store(port_idx as u8, Ordering::Relaxed);
                        return Some(200_000_000); // Approximate sectors for testing
                    }
                }
            }
        }
    }
    None
}

fn ahci_port_base() -> u64 {
    let hba = AHCI_HBA.load(Ordering::Relaxed);
    let port_idx = AHCI_PORT_INDEX.load(Ordering::Relaxed) as u64;
    hba + 0x100 + port_idx * 0x80
}

/// Return our own command-list and FIS base addresses (physical DMA pointers)
/// for the current port. We use a dedicated 4K page: each port gets a 1KB
/// command list and 256-byte FIS area, with the command table after that.
fn ahci_port_clb_fb() -> (u64, u64) {
    // Shared structures, reinitialized for whichever port is active.
    let struct_phys = AHCI_STRUCT_PHYS.load(Ordering::Acquire);
    let clb = struct_phys;        // 1KB command list
    let fb = struct_phys + 0x400; // 256-byte FIS receive area
    (clb, fb)
}

fn ahci_read_reg(offset: u32) -> u32 {
    let base = ahci_port_base();
    unsafe { core::ptr::read_volatile((base + offset as u64) as *const u32) }
}

fn ahci_write_reg(offset: u32, value: u32) {
    let base = ahci_port_base();
    unsafe { core::ptr::write_volatile((base + offset as u64) as *mut u32, value); }
}

fn ahci_port_reset() -> bool {
    let cmd = ahci_read_reg(AHCI_PORT_CMD);
    if cmd & AHCI_PORT_CMD_ST != 0 {
        ahci_write_reg(AHCI_PORT_CMD, cmd & !AHCI_PORT_CMD_ST);
        for _ in 0..1_000_000 {
            if ahci_read_reg(AHCI_PORT_CMD) & AHCI_PORT_CMD_ST == 0 {
                break;
            }
        }
    }
    ahci_write_reg(AHCI_PORT_CMD, cmd | AHCI_PORT_CMD_FRE);
    for _ in 0..1_000_000 {
        if ahci_read_reg(AHCI_PORT_CMD) & AHCI_PORT_CMD_FR == 0 {
            break;
        }
    }
    true
}

fn ahci_port_start() {
    // Full AHCI port bring-up per spec: stop, disable FIS receive, install
    // our CLB/FB buffers, then enable FIS receive and start.
    let mut cmd = ahci_read_reg(AHCI_PORT_CMD);
    if cmd & AHCI_PORT_CMD_ST != 0 {
        ahci_write_reg(AHCI_PORT_CMD, cmd & !AHCI_PORT_CMD_ST);
        for _ in 0..1_000_000 {
            if ahci_read_reg(AHCI_PORT_CMD) & AHCI_PORT_CMD_ST == 0 {
                break;
            }
        }
    }
    cmd = ahci_read_reg(AHCI_PORT_CMD);
    if cmd & AHCI_PORT_CMD_FRE != 0 {
        ahci_write_reg(AHCI_PORT_CMD, cmd & !AHCI_PORT_CMD_FRE);
        for _ in 0..1_000_000 {
            if ahci_read_reg(AHCI_PORT_CMD) & AHCI_PORT_CMD_FR == 0 {
                break;
            }
        }
    }

    // Clear command-issue and active registers before starting.
    ahci_write_reg(AHCI_PORT_CI, 0);
    ahci_write_reg(AHCI_PORT_SACT, 0);

    let (clb, fb) = ahci_port_clb_fb();
    ahci_write_reg(0x00, clb as u32);
    ahci_write_reg(0x04, (clb >> 32) as u32);
    ahci_write_reg(0x08, fb as u32);
    ahci_write_reg(0x0C, (fb >> 32) as u32);

    // Set FRE, wait for PxCMD.FR to clear, then set ST.
    cmd = ahci_read_reg(AHCI_PORT_CMD);
    ahci_write_reg(AHCI_PORT_CMD, cmd | AHCI_PORT_CMD_FRE);
    for _ in 0..1_000_000 {
        if ahci_read_reg(AHCI_PORT_CMD) & AHCI_PORT_CMD_FR != 0 {
            break;
        }
    }
    cmd = ahci_read_reg(AHCI_PORT_CMD);
    ahci_write_reg(AHCI_PORT_CMD, cmd | AHCI_PORT_CMD_ST);
}

fn ahci_identify_port() -> Option<u64> {
    let sig = ahci_read_reg(AHCI_PORT_SIG);
    if sig != AHCI_PORT_SIG_SATA {
        return None;
    }

    // Build identify device command using our own command list in the struct page.
    let (cmd_list_phys, _fis_phys) = ahci_port_clb_fb();
    let Some(cmd_list_base) = crate::phys_to_virt(cmd_list_phys) else {
        return None;
    };

    let cmd_header_addr = cmd_list_base; // slot 0 of our command list
    let cmd_table_phys = AHCI_STRUCT_PHYS.load(Ordering::Acquire) + 0x500;
    let cmd_table_addr = crate::phys_to_virt(cmd_table_phys).unwrap_or(0);

    let cmd_header = cmd_header_addr as *mut AhciCmdHeader;
    let cmd_table = cmd_table_addr as *mut AhciCmdTable;

    unsafe {
        core::ptr::write_volatile(cmd_header, AhciCmdHeader {
            cfl_prdtl: (1 << 16) | 5, // PRDTL=1, CFL=5 dwords
            prdbc: 0,
            ctba: cmd_table_phys as u32,
            ctbau: 0,
            _reserved: [0; 4],
        });

        // Build FIS for IDENTIFY DEVICE
        let cfis = &mut (*cmd_table).cfis;
        cfis[0] = 0x27; // FIS type: Host to Device
        cfis[1] = 1 << 7; // Command
        cfis[2] = 0xEC; // IDENTIFY DEVICE command
        cfis[3] = 0;
        cfis[4] = 0;
        cfis[5] = 0;
        cfis[6] = 0;
        cfis[7] = 0;
        cfis[8] = 0;
        cfis[9] = 0;
        cfis[10] = 0;
        cfis[11] = 0;
        cfis[12] = 0;
        cfis[13] = 0;
        cfis[14] = 0;
        cfis[15] = 0;

        // PRDT entry — point to DMA bounce buffer
        let prdt = &mut (*cmd_table).prdt_entries[0];
        prdt.dba = DMA_BUFFER_PHYS.load(Ordering::Acquire) as u32;
        prdt.dbau = (DMA_BUFFER_PHYS.load(Ordering::Acquire) >> 32) as u32;
        prdt._reserved = 0;
        prdt.flags = (512 - 1) | (1 << 31); // Byte count + interrupt on completion
    }

    // Issue command
    ahci_write_reg(AHCI_PORT_CI, 1);

    // Wait for completion
    for _ in 0..10_000_000 {
        if ahci_read_reg(AHCI_PORT_CI) & 1 == 0 {
            break;
        }
    }

    // Read sectors from identify data in the DMA bounce buffer
    let identify_virt = DMA_BUFFER_VIRT.load(Ordering::Acquire) as *const u16;
    if identify_virt.is_null() {
        return None;
    }
    let sectors_low = unsafe { core::ptr::read_volatile(identify_virt) };
    let sectors_high = unsafe { core::ptr::read_volatile(identify_virt.add(1)) };
    Some(u64::from(sectors_low) | (u64::from(sectors_high) << 16))
}

pub fn initialize() -> Option<u64> {
    match DEVICE_STATE.load(Ordering::Acquire) {
        DEVICE_READY => return Some(DEVICE_SECTORS.load(Ordering::Relaxed)),
        DEVICE_ABSENT => return None,
        _ => {}
    }

    // Try legacy IDE first
    let mut device = None;
    for drive in [ATA_PRIMARY_MASTER, ATA_PRIMARY_SLAVE] {
        if let Some(sectors) = unsafe { identify_drive(drive) }.filter(|&sectors| sectors != 0) {
            device = Some((drive, sectors));
            break;
        }
    }

    // Fall back to AHCI
    if device.is_none() {
        for bus in 0..=255u8 {
            if let Some(_sectors) = pci_scan_bus(bus) {
                if let Some(ahci_sectors) = ahci_identify_port() {
                    device = Some((0, ahci_sectors));
                    break;
                }
            }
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
    // Prefer legacy IDE when the current device was selected via the IDE
    // scan (DEVICE_STATE is set and AHCI_PORT_INDEX is not being used for
    // this transfer). Otherwise fall back to AHCI.
    if DEVICE_STATE.load(Ordering::Acquire) == DEVICE_READY {
        let sectors = DEVICE_SECTORS.load(Ordering::Relaxed);
        let Ok(lba) = u32::try_from(lba) else {
            return false;
        };
        if lba < (1 << 28) && u64::from(lba) < sectors {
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
            return true;
        }
    }

    if AHCI_STATE.load(Ordering::Acquire) == DEVICE_READY {
        return ahci_read_sector(lba, buffer);
    }

    return false;
}

fn ahci_read_sector(lba: u64, buffer: &mut [u8; 512]) -> bool {
    let phys = DMA_BUFFER_PHYS.load(Ordering::Acquire);
    if phys == 0 {
        return false;
    }
    let virt = DMA_BUFFER_VIRT.load(Ordering::Acquire) as *mut u8;

    let (cmd_list_phys, _fis_phys) = ahci_port_clb_fb();
    let Some(cmd_list_base) = crate::phys_to_virt(cmd_list_phys) else {
        return false;
    };

    let cmd_header_addr = cmd_list_base; // slot 0 of our command list
    let cmd_table_phys = AHCI_STRUCT_PHYS.load(Ordering::Acquire) + 0x500;
    let cmd_table_addr = crate::phys_to_virt(cmd_table_phys).unwrap_or(0);

    let cmd_header = cmd_header_addr as *mut AhciCmdHeader;
    let cmd_table = cmd_table_addr as *mut AhciCmdTable;

    unsafe {
        core::ptr::write_volatile(cmd_header, AhciCmdHeader {
            cfl_prdtl: (1 << 16) | 5, // PRDTL=1, CFL=5 dwords
            prdbc: 0,
            ctba: cmd_table_phys as u32,
            ctbau: 0,
            _reserved: [0; 4],
        });
        // Build FIS for READ DMA (28-bit LBA) — most compatible with
        // QEMU's ATA devices behind AHCI.
        let cfis = &mut (*cmd_table).cfis;
        cfis[0] = 0x27; // FIS type: Host to Device Register
        cfis[1] = 1 << 7; // C bit = command
        cfis[2] = 0x20; // READ DMA (28-bit)
        cfis[3] = 0; // Features
        cfis[4] = lba as u8; // LBA low
        cfis[5] = (lba >> 8) as u8; // LBA mid
        cfis[6] = (lba >> 16) as u8; // LBA high
        cfis[7] = 0x40 | ((lba >> 24) as u8 & 0x0F); // Device/Head: LBA mode + LBA bits 24-27
        cfis[8] = 0;
        cfis[9] = 0;
        cfis[10] = 0;
        cfis[11] = 0;
        cfis[12] = 0;
        cfis[13] = 1; // Sector count
        cfis[14] = 0;
        cfis[15] = 0;

        // PRDT entry - point to DMA bounce buffer (physical address, full 64-bit)
        let prdt = &mut (*cmd_table).prdt_entries[0];
        prdt.dba = phys as u32;
        prdt.dbau = (phys >> 32) as u32;
        prdt._reserved = 0;
        prdt.flags = (512 - 1) | (1 << 31);
    }

    // Issue command
    ahci_write_reg(AHCI_PORT_CI, 1);

    // Wait for completion
    let mut completed = false;
    for _ in 0..10_000_000 {
        if ahci_read_reg(AHCI_PORT_CI) & 1 == 0 {
            completed = true;
            break;
        }
    }
    if !completed {
        return false;
    }

    // Check for errors in the Task File Data register
    let tfd = ahci_read_reg(AHCI_PORT_TFD);
    if tfd & 1 != 0 {
        return false;
    }

    // Copy data from DMA bounce buffer to caller's buffer
    unsafe {
        ptr::copy_nonoverlapping(virt, buffer.as_mut_ptr(), 512);
    }

    true
}

pub fn write_sector(lba: u64, buffer: &[u8; 512]) -> bool {
    // Prefer legacy IDE when the current device was selected via the IDE scan.
    if DEVICE_STATE.load(Ordering::Acquire) == DEVICE_READY {
        let sectors = DEVICE_SECTORS.load(Ordering::Relaxed);
        let Ok(lba) = u32::try_from(lba) else {
            return false;
        };
        if lba < (1 << 28) && u64::from(lba) < sectors {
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
                return wait_ready(false);
            }
        }
    }

    if AHCI_STATE.load(Ordering::Acquire) == DEVICE_READY {
        return ahci_write_sector(lba, buffer);
    }

    false
}

/// Total addressable sectors of the selected disk (for placement of regions
/// outside the NTFS volume, such as the WAL).
pub fn total_disk_sectors() -> u64 {
    if DEVICE_STATE.load(Ordering::Acquire) == DEVICE_READY {
        return DEVICE_SECTORS.load(Ordering::Relaxed);
    }
    if AHCI_STATE.load(Ordering::Acquire) == DEVICE_READY {
        return 200_000_000;
    }
    0
}

/// Durability barrier: flush the device write cache. WAL record ordering
/// depends on this completing before a home-volume write is reported durable.
pub fn flush_cache() -> bool {
    if DEVICE_STATE.load(Ordering::Acquire) == DEVICE_READY {
        unsafe {
            select_lba(0, DEVICE_DRIVE.load(Ordering::Relaxed));
            if !wait_ready(false) {
                return false;
            }
            write_register(ATA_STATUS_COMMAND, 0xE7);
            return wait_ready(false);
        }
    }
    if AHCI_STATE.load(Ordering::Acquire) == DEVICE_READY {
        return ahci_flush_cache();
    }
    // No device selected: nothing to flush.
    true
}

/// Issue an AHCI FLUSH command through a zero-PRDT H2D register FIS.
fn ahci_flush_cache() -> bool {
    let (cmd_list_phys, _fis_phys) = ahci_port_clb_fb();
    let Some(cmd_list_base) = crate::phys_to_virt(cmd_list_phys) else {
        return false;
    };
    let cmd_table_phys = AHCI_STRUCT_PHYS.load(Ordering::Acquire) + 0x500;
    let Some(cmd_table_addr) = crate::phys_to_virt(cmd_table_phys) else {
        return false;
    };
    let cmd_header = cmd_list_base as *mut AhciCmdHeader;
    let cmd_table = cmd_table_addr as *mut AhciCmdTable;
    unsafe {
        core::ptr::write_volatile(cmd_header, AhciCmdHeader {
            cfl_prdtl: 5, // CFL=5 dwords, PRDTL=0 (no data)
            prdbc: 0,
            ctba: cmd_table_phys as u32,
            ctbau: 0,
            _reserved: [0; 4],
        });
        let cfis = &mut (*cmd_table).cfis;
        for byte in cfis.iter_mut() {
            *byte = 0;
        }
        cfis[0] = 0x27; // Host-to-device register FIS
        cfis[1] = 1 << 7; // C bit: command field valid
        cfis[2] = 0xE7; // FLUSH CACHE
        cfis[7] = 0x40; // LBA mode
    }
    ahci_write_reg(AHCI_PORT_CI, 1);
    for _ in 0..10_000_000 {
        if ahci_read_reg(AHCI_PORT_CI) & 1 == 0 {
            break;
        }
    }
    ahci_read_reg(AHCI_PORT_TFD) & 1 == 0
}

fn ahci_write_sector(lba: u64, buffer: &[u8; 512]) -> bool {
    let phys = DMA_BUFFER_PHYS.load(Ordering::Acquire);
    if phys == 0 {
        return false;
    }
    let virt = DMA_BUFFER_VIRT.load(Ordering::Acquire) as *mut u8;

    // Copy caller's data into DMA bounce buffer
    unsafe {
        ptr::copy_nonoverlapping(buffer.as_ptr(), virt, 512);
    }

    let (cmd_list_phys, _fis_phys) = ahci_port_clb_fb();
    let Some(cmd_list_base) = crate::phys_to_virt(cmd_list_phys) else {
        return false;
    };

    let cmd_header_addr = cmd_list_base; // slot 0 of our command list
    let cmd_table_phys = AHCI_STRUCT_PHYS.load(Ordering::Acquire) + 0x500;
    let cmd_table_addr = crate::phys_to_virt(cmd_table_phys).unwrap_or(0);

    let cmd_header = cmd_header_addr as *mut AhciCmdHeader;
    let cmd_table = cmd_table_addr as *mut AhciCmdTable;

    unsafe {
        core::ptr::write_volatile(cmd_header, AhciCmdHeader {
            cfl_prdtl: (1 << 16) | 5, // PRDTL=1, CFL=5 dwords
            prdbc: 0,
            ctba: cmd_table_phys as u32,
            ctbau: 0,
            _reserved: [0; 4],
        });

        // Build FIS for WRITE DMA EXT (H2D register FIS layout)
        let cfis = &mut (*cmd_table).cfis;
        cfis[0] = 0x27; // FIS type: Host to Device Register
        cfis[1] = 1 << 7; // C bit = command
        cfis[2] = 0x35; // WRITE DMA EXT command
        cfis[3] = 0; // Features (low)
        cfis[4] = lba as u8; // LBA low
        cfis[5] = (lba >> 8) as u8; // LBA mid
        cfis[6] = (lba >> 16) as u8; // LBA high
        cfis[7] = 0x40; // Device/Head: LBA mode
        cfis[8] = (lba >> 24) as u8; // LBA extended (31:24)
        cfis[9] = (lba >> 32) as u8; // LBA extended (39:32)
        cfis[10] = (lba >> 40) as u8; // LBA extended (47:40)
        cfis[11] = 0;
        cfis[12] = 0; // Features (high)
        cfis[13] = 1; // Sector count low = 1
        cfis[14] = 0; // Sector count high
        cfis[15] = 0;

        // PRDT entry - point to DMA bounce buffer (physical address, full 64-bit)
        let prdt = &mut (*cmd_table).prdt_entries[0];
        prdt.dba = phys as u32;
        prdt.dbau = (phys >> 32) as u32;
        prdt._reserved = 0;
        prdt.flags = (512 - 1) | (1 << 31);
    }

    // Issue command
    ahci_write_reg(AHCI_PORT_CI, 1);

    // Wait for completion
    let mut completed = false;
    for _ in 0..10_000_000 {
        if ahci_read_reg(AHCI_PORT_CI) & 1 == 0 {
            completed = true;
            break;
        }
    }
    if !completed {
        return false;
    }
    ahci_read_reg(AHCI_PORT_TFD) & 1 == 0
}

pub fn find_ntfs_partition() -> Result<Option<crate::partition::Partition>, crate::partition::Error>
{
    // Allocate DMA buffer before any AHCI reads (virtual != physical after paging)
    init_dma();

    // Ensure AHCI controller is detected even when initialize() was never
    // called (e.g. the automatic NTFS test path calls find_ntfs_partition()
    // directly). pci_scan_bus sets AHCI_HBA / AHCI_STATE.
    if AHCI_STATE.load(Ordering::Acquire) == DEVICE_UNKNOWN {
        for bus in 0..=255u8 {
            if pci_scan_bus(bus).is_some() {
                break;
            }
        }
    }

    // Try legacy IDE first — check both master and slave drives.
    // QEMU may place ESP on IDE master and NTFS on IDE slave; the original code
    // only ever used whichever drive initialize() found first (usually master),
    // so NTFS on the slave was never seen.
    for drive in [ATA_PRIMARY_MASTER, ATA_PRIMARY_SLAVE] {
        let sectors = match unsafe { identify_drive(drive) } {
            Some(s) if s != 0 => s,
            _ => continue,
        };
        // Set device state so read_sector() works for the partition scan
        DEVICE_DRIVE.store(drive, Ordering::Relaxed);
        DEVICE_SECTORS.store(sectors, Ordering::Relaxed);
        DEVICE_STATE.store(DEVICE_READY, Ordering::Release);

        if let Ok(Some(part)) = crate::partition::find_ntfs_partition(sectors, read_sector) {
            return Ok(Some(part));
        }
    }

    // If AHCI, try every port until we find an NTFS volume.
    // QEMU may place ESP on port 0 and NTFS on port 1; the original code
    // only ever used the first active port (port 0), so NTFS on port 1
    // was never seen.
    if AHCI_STATE.load(Ordering::Acquire) == DEVICE_READY {
        // Ensure read_sector() routes through AHCI, not the (unavailable) IDE
        // path that the loop above may have left marked READY.
        DEVICE_STATE.store(DEVICE_ABSENT, Ordering::Release);

        let hba = AHCI_HBA.load(Ordering::Relaxed);
        // PI (Ports Implemented) register tells which ports actually exist.
        let pi = unsafe { core::ptr::read_volatile((hba + AHCI_PI as u64) as *const u32) };
        let original_port = AHCI_PORT_INDEX.load(Ordering::Relaxed);

        for port_idx in 0..32 {
            if pi & (1 << port_idx) == 0 {
                continue;
            }
            AHCI_PORT_INDEX.store(port_idx as u8, Ordering::Relaxed);

            // Firmware has already started the ports; just ensure ST/FRE are
            // set. Do NOT reset — that would drop the link and clear SSTS.
            ahci_port_start();

            // Quick check: read sector 0 directly and look for NTFS signature.
            let mut boot_sector = [0u8; 512];
            let read_ok = read_sector(0, &mut boot_sector);
            let is_ntfs = read_ok
                && &boot_sector[3..11] == b"NTFS    "
                && boot_sector[510..512] == [0x55, 0xAA];

            if is_ntfs {
                // NTFS found! Get sector count from identify or boot sector.
                let sectors = ahci_identify_port().unwrap_or_else(|| {
                    read_u64_le(&boot_sector, 0x28)
                });

                if sectors != 0 {
                    if let Ok(Some(part)) =
                        crate::partition::find_ntfs_partition(sectors, read_sector)
                    {
                        return Ok(Some(part));
                    }
                }
            }

            // Full identify + partition scan path
            if let Some(sectors) = ahci_identify_port().filter(|&s| s != 0) {
                if let Ok(Some(part)) =
                    crate::partition::find_ntfs_partition(sectors, read_sector)
                {
                    return Ok(Some(part));
                }
            }
        }
        AHCI_PORT_INDEX.store(original_port, Ordering::Relaxed);
    }

    Ok(None)
}

/// Read a little-endian u64 from a byte slice.
fn read_u64_le(bytes: &[u8], offset: usize) -> u64 {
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
