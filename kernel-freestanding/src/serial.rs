//! Minimal COM1 serial driver (16550) for text-only kernel console.
//! QEMU exposes this via `-serial tcp:127.0.0.1:1235,server`.

const COM1: u16 = 0x3F8;

// 16550 register offsets from COM1 base.
const RBR: u16 = 0; // receive buffer (read)
const THR: u16 = 0; // transmit hold (write)
const IER: u16 = 1; // interrupt enable
const FCR: u16 = 2; // FIFO control
const LCR: u16 = 3; // line control
const MCR: u16 = 4; // modem control
const LSR: u16 = 5; // line status
const DLL: u16 = 0; // divisor low (DLAB=1)
const DLM: u16 = 1; // divisor high (DLAB=1)

const LSR_DR: u8 = 1 << 0; // data ready
const LSR_THRE: u8 = 1 << 5; // transmit holding empty

fn rd(port: u16) -> u8 {
    let v: u8;
    unsafe {
        core::arch::asm!("in al, dx", in("dx") port, out("al") v, options(nomem, nostack, preserves_flags));
    }
    v
}
fn wr(port: u16, value: u8) {
    unsafe {
        core::arch::asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
    }
}

/// Initialize COM1 at 115200 8N1, FIFO enabled, no interrupts (polled).
pub fn init() {
    wr(COM1 + IER, 0x00); // disable interrupts
    wr(COM1 + LCR, 0x80); // DLAB = 1
    wr(COM1 + DLL, 0x01); // 115200 baud => divisor 1
    wr(COM1 + DLM, 0x00);
    wr(COM1 + LCR, 0x03); // 8 bits, 1 stop, no parity, DLAB = 0
    wr(COM1 + FCR, 0xC7); // enable FIFO, clear, 14-byte threshold
    wr(COM1 + MCR, 0x0B); // IRQs enabled, OUT2, DTR/RTS
}

/// Write a single byte, waiting for the transmit buffer to empty.
pub fn put_byte(b: u8) {
    while rd(COM1 + LSR) & LSR_THRE == 0 {
        core::hint::spin_loop();
    }
    wr(COM1 + THR, b);
}

/// Write a string to serial.
pub fn write(text: &str) {
    for &b in text.as_bytes() {
        put_byte(b);
    }
}

/// Non-blocking read: returns a byte if one is available.
pub fn try_get_byte() -> Option<u8> {
    if rd(COM1 + LSR) & LSR_DR != 0 {
        Some(rd(COM1 + RBR))
    } else {
        None
    }
}
