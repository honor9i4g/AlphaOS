//! PS/2 auxiliary mouse driver (IRQ12) for M14 GUI pointer input.
//!
//! Decodes standard 3-byte PS/2 mouse packets and emits `INPUT_EVENT_MOUSE`
//! events into the shared input queue consumed by the C `.alphx` desktop.

use alphaos_syscall_abi::{
    INPUT_EVENT_MOUSE, InputEvent, MOUSE_BUTTON_LEFT, MOUSE_BUTTON_MIDDLE, MOUSE_BUTTON_RIGHT,
    MOUSE_MOTION_X, MOUSE_MOTION_Y,
};
use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};

const WAIT_LIMIT: usize = 100_000;
static READY: AtomicBool = AtomicBool::new(false);
pub static MOUSE_PACKETS: AtomicU64 = AtomicU64::new(0);
pub static MOUSE_BUTTONS: AtomicU8 = AtomicU8::new(0);
static mut PACKET: [u8; 3] = [0; 3];
static mut PACKET_INDEX: usize = 0;

unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    unsafe {
        asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags));
    }
    value
}

unsafe fn outb(port: u16, value: u8) {
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
    }
}

unsafe fn wait_input_clear() -> bool {
    for _ in 0..WAIT_LIMIT {
        if unsafe { inb(0x64) } & 0x02 == 0 {
            return true;
        }
    }
    false
}

unsafe fn controller_config() -> Option<u8> {
    if !unsafe { wait_input_clear() } {
        return None;
    }
    unsafe { outb(0x64, 0x20) };
    for _ in 0..WAIT_LIMIT {
        if unsafe { inb(0x64) } & 1 != 0 {
            return Some(unsafe { inb(0x60) });
        }
    }
    None
}

unsafe fn write_controller_config(value: u8) -> bool {
    if !unsafe { wait_input_clear() } {
        return false;
    }
    unsafe { outb(0x64, 0x60) };
    if !unsafe { wait_input_clear() } {
        return false;
    }
    unsafe { outb(0x60, value) };
    true
}

unsafe fn aux_command(command: u8) -> bool {
    if !unsafe { wait_input_clear() } {
        return false;
    }
    unsafe { outb(0x64, 0xD4) };
    if !unsafe { wait_input_clear() } {
        return false;
    }
    unsafe { outb(0x60, command) };
    for _ in 0..WAIT_LIMIT {
        let status = unsafe { inb(0x64) };
        if status & 1 != 0 && status & 0x20 != 0 {
            return unsafe { inb(0x60) } == 0xFA;
        }
    }
    false
}

pub fn initialize() -> bool {
    unsafe {
        // Disable aux clock and aux IRQ while configuring.
        if !wait_input_clear() {
            return false;
        }
        outb(0x64, 0xA7);
        let Some(mut config) = controller_config() else {
            return false;
        };
        // Preserve keyboard IRQ1 (bit 0), enable aux IRQ12 (bit 1),
        // and keep the auxiliary clock running (clear bit 5).
        config = (config | 0x03) & !0x20;
        if !write_controller_config(config) {
            return false;
        }
        if !wait_input_clear() {
            return false;
        }
        outb(0x64, 0xA8);
        if !aux_command(0xF4) {
            return false;
        }
        // Drain any stale aux bytes.
        for _ in 0..16 {
            if inb(0x64) & 1 == 0 {
                break;
            }
            let _ = inb(0x60);
        }
    }
    unsafe {
        PACKET_INDEX = 0;
    }
    MOUSE_BUTTONS.store(0, Ordering::Relaxed);
    READY.store(true, Ordering::Release);
    crate::debug_write("M14 PS/2 mouse: PASS\n");
    true
}

#[unsafe(no_mangle)]
extern "C" fn mouse_irq_handler() {
    crate::interrupts::record_mouse_irq();
    unsafe {
        let status = crate::ps2::read_status();
        if status & 1 != 0 {
            let data = crate::ps2::read_data();
            if status & 0x20 != 0 {
                feed(data);
            }
        }
    }
    crate::interrupts::end_of_interrupt(12);
}

fn emit(event_type: u16, code: u16, value: i32, modifiers: u32) {
    let _ = crate::input::enqueue(InputEvent {
        event_type,
        code,
        value,
        modifiers,
        reserved: 0,
    });
}

fn feed(byte: u8) {
    unsafe {
        let mut index = PACKET_INDEX;
        if index == 0 && byte & 0x08 == 0 {
            return;
        }
        PACKET[index] = byte;
        index += 1;
        if index < 3 {
            PACKET_INDEX = index;
            return;
        }
        PACKET_INDEX = 0;
        let b0 = PACKET[0];
        let dx = PACKET[1] as i8 as i32;
        let dy = PACKET[2] as i8 as i32;
        let buttons = b0 & 0x07;
        let previous = MOUSE_BUTTONS.swap(buttons, Ordering::Relaxed);
        MOUSE_PACKETS.fetch_add(1, Ordering::Relaxed);

        if dx != 0 {
            emit(INPUT_EVENT_MOUSE, MOUSE_MOTION_X, dx, u32::from(buttons));
        }
        if dy != 0 {
            emit(INPUT_EVENT_MOUSE, MOUSE_MOTION_Y, -dy, u32::from(buttons));
        }
        let changed = buttons ^ previous;
        for (mask, code) in [
            (0x01, MOUSE_BUTTON_LEFT),
            (0x02, MOUSE_BUTTON_RIGHT),
            (0x04, MOUSE_BUTTON_MIDDLE),
        ] {
            if changed & mask != 0 {
                let pressed = i32::from(buttons & mask != 0);
                emit(INPUT_EVENT_MOUSE, code, pressed, u32::from(buttons));
            }
        }
    }
}

pub fn is_ready() -> bool {
    READY.load(Ordering::Acquire)
}
