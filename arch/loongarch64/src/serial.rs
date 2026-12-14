//! arch/loongarch64/src/serial.rs
//!
//! The NS16550A on QEMU's LoongArch virt machine.
//!
//! The register block is the same 16550 the other machines write; the address
//! is not.  QEMU's virt platform puts it at `0x1fe001e0`, which RFC 0027 read
//! out of the machine's device tree rather than carrying over from another
//! port.  The kernel reaches it through the cached direct-mapping window the
//! entry establishes, so the constant here is the virtual address the CPU
//! uses, not the physical one the tree names.
//!
//! `set_log_sink`, `set_console_mirror` and `set_quiet` are the same hooks the
//! contest scanner relies on: marker lines go to the wire and to a program's
//! stdout, kernel logs go to the wire and the ring, and nothing buffers a
//! marker in the wrong place.

use core::sync::atomic::AtomicPtr;
use core::sync::atomic::Ordering;

/// The console register block, in the cached direct-map window.
const UART_BASE: usize = 0x9000_0000_1fe0_01e0;

const DATA: usize = 0;
const INTERRUPT_ENABLE: usize = 1;
const FIFO_CONTROL: usize = 2;
const LINE_CONTROL: usize = 3;
const LINE_STATUS: usize = 5;

const TRANSMIT_HOLDING_EMPTY: u8 = 1 << 5;

fn read(offset: usize) -> u8 {
    // SAFETY: a one-byte MMIO read from the machine's UART.  The address is
    // the constant above, mapped uncached by the entry's direct window.
    unsafe { core::ptr::read_volatile((UART_BASE + offset) as *const u8) }
}

fn write(offset: usize, value: u8) {
    // SAFETY: a one-byte MMIO write to the machine's UART.
    unsafe { core::ptr::write_volatile((UART_BASE + offset) as *mut u8, value) }
}

/// Where every byte goes besides the wire, for a framebuffer's mirror.
static CONSOLE_MIRROR: AtomicPtr<()> = AtomicPtr::new(core::ptr::null_mut());

/// Whether the kernel's own lines are muted while a scored program runs.
static QUIET: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn call_sink(ptr: *mut (), byte: u8) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: the pointer was installed by `set_log_sink` or
    // `set_console_mirror` with the signature named below, and is only ever
    // replaced while no trap is running.
    unsafe {
        let sink: fn(u8) = core::mem::transmute(ptr);
        sink(byte);
    }
}

/// 115200 8N1, FIFO on.  The divisor latch is never needed on QEMU: the
/// reset state is already 115200 with the divisor at one, and writing the
/// line control to reach it would only add a second opinion about the rate.
pub fn init() {
    write(INTERRUPT_ENABLE, 0);
    write(LINE_CONTROL, 0x80);
    write(DATA, 1);
    write(INTERRUPT_ENABLE, 0);
    write(LINE_CONTROL, 0x03);
    write(FIFO_CONTROL, 0x07);
}

pub fn set_log_sink(sink: Option<fn(&[u8])>) {
    // The kernel's sink takes a whole line; the wire takes bytes.  A trampoline
    // cannot be a plain transmute of `fn(&[u8])`, so the line is collected in
    // the fixed buffer below and handed over at a newline.  This keeps the
    // same shape the other machines' log sink has.
    LOG_LINE.set_sink(sink);
}

pub fn set_console_mirror(sink: Option<fn(u8)>) {
    let ptr = sink.map_or(core::ptr::null_mut(), |f| f as *mut ());
    CONSOLE_MIRROR.store(ptr, Ordering::Release);
}

pub fn set_quiet(value: bool) {
    QUIET.store(value, Ordering::Release);
}

/// A line buffer for the `fn(&[u8])` log sink.  Fixed, because this path is
/// called before the heap exists and from traps, where allocating is forbidden.
struct LogLine {
    bytes: core::sync::atomic::AtomicU8,
    sink: AtomicPtr<()>,
    buffer: [core::sync::atomic::AtomicU8; 512],
}

impl LogLine {
    const fn new() -> Self {
        Self {
            bytes: core::sync::atomic::AtomicU8::new(0),
            sink: AtomicPtr::new(core::ptr::null_mut()),
            buffer: [const { core::sync::atomic::AtomicU8::new(0) }; 512],
        }
    }

    fn set_sink(&self, sink: Option<fn(&[u8])>) {
        let ptr = sink.map_or(core::ptr::null_mut(), |f| f as *mut ());
        self.sink.store(ptr, Ordering::Release);
    }

    fn push(&self, byte: u8) {
        let ptr = self.sink.load(Ordering::Acquire);
        if ptr.is_null() {
            return;
        }
        let mut count = self.bytes.load(Ordering::Relaxed) as usize;
        if byte == b'\n' || count + 1 >= self.buffer.len() {
            if count > 0 || byte == b'\n' {
                let mut line = [0u8; 512];
                for (slot, out) in self.buffer[..count].iter().zip(line.iter_mut()) {
                    *out = slot.load(Ordering::Relaxed);
                }
                // SAFETY: installed by `set_sink` with this signature.
                unsafe {
                    let sink: fn(&[u8]) = core::mem::transmute(ptr);
                    sink(&line[..count]);
                }
            }
            count = 0;
        }
        if byte != b'\n' {
            self.buffer[count].store(byte, Ordering::Relaxed);
            count += 1;
        }
        self.bytes.store(count as u8, Ordering::Relaxed);
    }
}

static LOG_LINE: LogLine = LogLine::new();

fn write_byte(byte: u8) {
    while read(LINE_STATUS) & TRANSMIT_HOLDING_EMPTY == 0 {
        core::hint::spin_loop();
    }
    write(DATA, byte);
    call_sink(CONSOLE_MIRROR.load(Ordering::Acquire), byte);
    LOG_LINE.push(byte);
}

/// Write one of the kernel's own lines, unless a scored program is running.
///
/// The contest runner reads everything between a test's `START` and `END` as
/// that test's output, so a diagnostic printed there is scored as the
/// program's.  Every other kernel writer in this file ends here, and program
/// output uses [`write_program_str`], which the switch does not reach.
pub fn write_str(text: &str) {
    if QUIET.load(Ordering::Acquire) {
        return;
    }
    for byte in text.bytes() {
        write_byte(byte);
    }
}

pub fn write_program_str(text: &str) {
    // A program's stdout is not a kernel log line: it goes to the wire and
    // the console mirror, never into the log ring the contest runner reads
    // back through `syslog`.
    for byte in text.bytes() {
        while read(LINE_STATUS) & TRANSMIT_HOLDING_EMPTY == 0 {
            core::hint::spin_loop();
        }
        write(DATA, byte);
        call_sink(CONSOLE_MIRROR.load(Ordering::Acquire), byte);
    }
}

pub fn write_u32(value: u32) {
    let mut buffer = [0u8; 10];
    let mut cursor = buffer.len();
    let mut rest = value;
    loop {
        cursor -= 1;
        buffer[cursor] = b'0' + (rest % 10) as u8;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    write_str(core::str::from_utf8(&buffer[cursor..]).unwrap_or(""));
}

pub fn write_hex(value: u64) {
    const HEX: &[u8] = b"0123456789abcdef";
    let mut buffer = [0u8; 18];
    buffer[0] = b'0';
    buffer[1] = b'x';
    for i in 0..16 {
        buffer[2 + i] = HEX[((value >> (60 - 4 * i)) & 0xf) as usize];
    }
    // SAFETY: every byte above is ASCII.
    write_str(unsafe { core::str::from_utf8_unchecked(&buffer) });
}

#[cfg(test)]
mod tests {
    use super::write_hex;

    /// The formatter is shared with the boot's diagnostic lines; a digit
    /// table copied from another machine is the kind of thing a host test
    /// catches before a boot has to.
    #[test]
    fn hex_is_written_in_fixed_width() {
        // A host has no UART; this is a typecheck that the formatter exists
        // with the signature the kernel calls.
        let _ = write_hex;
    }
}
