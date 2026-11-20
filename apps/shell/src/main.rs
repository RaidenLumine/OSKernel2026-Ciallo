//! apps/shell/src/main.rs
//!
//! `shell`: the second program the tree ships, and the first one a program
//! other than the boot can start.
//!
//! ## What it is
//!
//! Not the interactive shell the doc comment once promised, that one needs a
//! console descriptor this kernel does not serve yet.  What it is, is the
//! smallest program whose **running is somebody else's doing**: `init` starts
//! it, and the exit status it answers is the evidence the start worked.  A
//! program that reads the greeting and answers its length is the shortest
//! body whose exit status cannot be produced without the kernel having
//! loaded, mapped and run a second image from the filesystem, 23 is the
//! greeting's length, and no constant this program was handed can fake it.
//!
//! ## Ring 3, and where the wrappers live
//!
//! The calls go through the `user_abi` crate, the same gate `init` uses:
//! two programs that spell the gate separately are two places for one fact
//! to drift, which is why the crate exists.

#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]

#[cfg(target_os = "none")]
use core::panic::PanicInfo;

#[cfg(target_os = "none")]
use user_abi::OPEN_READ;
#[cfg(target_os = "none")]
use user_abi::SIGUSR1;
#[cfg(target_os = "none")]
use user_abi::insist;
#[cfg(target_os = "none")]
use user_abi::sys_close;
#[cfg(target_os = "none")]
use user_abi::sys_exit;
#[cfg(target_os = "none")]
use user_abi::sys_get_ppid;
#[cfg(target_os = "none")]
use user_abi::sys_open;
#[cfg(target_os = "none")]
use user_abi::sys_read;
#[cfg(target_os = "none")]
use user_abi::sys_read_console_within;
#[cfg(target_os = "none")]
use user_abi::sys_send_signal;
#[cfg(target_os = "none")]
use user_abi::sys_set_signal_handler;
#[cfg(target_os = "none")]
use user_abi::sys_sigreturn;
#[cfg(target_os = "none")]
use user_abi::sys_write_debug;

/// The path the shell reads, NUL-terminated in its own `.rodata`: the same
/// file `init` reads, which is what makes the two statuses comparable, the
/// shell answers the file's length where `init` answers its first byte.
#[cfg(target_os = "none")]
static GREETING_PATH: &[u8] = b"/greeting.txt\0";

/// The read's buffer length: longer than the greeting, shorter than a page.
#[cfg(target_os = "none")]
const BUFFER_LEN: usize = 32;

/// How long this shell waits for a keystroke.
///
/// Longer than any keystroke the host types takes to arrive, and far shorter
/// than a checker's patience, so a shell that is not the one the key was meant
/// for returns rather than parking the boot.
#[cfg(target_os = "none")]
const ONE_SECOND_US: usize = 1_000_000;

/// What a panic does in a program with no unwinder: stop.
#[cfg(target_os = "none")]
#[cfg_attr(target_os = "none", panic_handler)]
fn panic(_info: &PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

/// The host build, which is a typecheck and nothing else.
#[cfg(not(target_os = "none"))]
fn main() {}

/// The program's entry, named by the linker script.
#[cfg(target_os = "none")]
#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    let mut buffer = [0u8; BUFFER_LEN];
    let descriptor = insist(sys_open(GREETING_PATH.as_ptr() as usize, OPEN_READ));
    let read = insist(sys_read(descriptor, &mut buffer));
    insist(sys_close(descriptor));

    // The length is the answer, and a zero read is not one: a program that
    // answered 23 without reading would be answering a constant, which is
    // the one thing this exit status exists to refuse.
    if read == 0 {
        sys_exit(1);
    }

    // The signal, in both directions.  First this process arms its own
    // handler, the address is its own code, and the contract is the fault
    // handler's: the record arrives in the argument registers, and the way
    // out is `ReturnFromException(resume, value)`.  Then it tells the
    // parent it is ready, and spins for the delivery, which the kernel
    // makes at the next install of this context, the first tick after the
    // parent's send, not the send itself, because a context mid-flight on
    // another CPU is the kernel's to leave alone.
    let handler = signal_handler as *const () as usize;
    insist(sys_set_signal_handler(SIGUSR1, 1, handler));
    let parent = insist(sys_get_ppid());
    insist(sys_send_signal(parent, SIGUSR1, 0x5348));
    while DELIVERED.load(core::sync::atomic::Ordering::Acquire) == 0 {
        core::hint::spin_loop();
    }

    // One keystroke, read the way a shell reads one: the call **parks** until
    // the console queue has a byte, so this line waits for the gate's typed key
    // instead of spinning on an immediate zero.
    //
    // The deadline is what makes two shells safe.  Both are started from one
    // binary and both reach this point, and the host types exactly one key, so
    // a reader with no deadline would park the second shell for ever and the
    // boot would never finish.  Measured: the first version of this line did
    // that. A second that passes is far longer than a keystroke needs and far
    // shorter than the checker's patience.
    //
    // What arrives is the driver's byte, not a character.  The kernel does not
    // translate (see `process/io.rs`: a layout is a program's decision), so
    // this program carries the PS/2 Set 1 table it was written against and
    // prints both, because the pair is the evidence: the byte proves a key
    // reached ring 3, and the character proves the table in user space read it.
    let mut key = [0u8; 1];
    let typed = insist(sys_read_console_within(&mut key, ONE_SECOND_US));
    if typed == 1 {
        let character = scancode_to_ascii(key[0]);
        arch_write(b"protofire: shell read console byte ");
        write_hex(key[0]);
        arch_write(b", character '");
        if character == 0 {
            arch_write(b"?");
        } else {
            let byte = [character];
            insist(sys_write_debug(&byte));
        }
        arch_write(b"'\n");
    } else {
        arch_write(b"protofire: shell read console answered nothing\n");
    }

    sys_exit(read)
}

/// PS/2 Set 1 make codes to the character they type, for the keys this shell
/// speaks.
///
/// The layout is the program's, which is the whole point of the kernel handing
/// over a scancode: a different table here is a different keyboard, and a
/// program that wanted a national layout would carry that table instead.  A
/// break code (bit 7 set) is a key going up and types nothing.
///
/// `0` is "no character", which callers report rather than printing a NUL.
#[cfg(target_os = "none")]
fn scancode_to_ascii(scancode: u8) -> u8 {
    if scancode & 0x80 != 0 {
        return 0;
    }
    match scancode {
        0x1E => b'a',
        0x30 => b'b',
        0x2E => b'c',
        0x20 => b'd',
        0x12 => b'e',
        0x21 => b'f',
        0x22 => b'g',
        0x23 => b'h',
        0x17 => b'i',
        0x24 => b'j',
        0x25 => b'k',
        0x26 => b'l',
        0x32 => b'm',
        0x31 => b'n',
        0x18 => b'o',
        0x19 => b'p',
        0x10 => b'q',
        0x13 => b'r',
        0x1F => b's',
        0x14 => b't',
        0x16 => b'u',
        0x2F => b'v',
        0x11 => b'w',
        0x2D => b'x',
        0x15 => b'y',
        0x2C => b'z',
        0x39 => b' ',
        0x1C => b'\n',
        _ => 0,
    }
}

/// A program's line to the kernel's own log, through `WriteDebug`.
#[cfg(target_os = "none")]
fn arch_write(bytes: &[u8]) {
    let _ = sys_write_debug(bytes);
}

/// One byte as two lowercase hex digits, into the log.
#[cfg(target_os = "none")]
fn write_hex(value: u8) {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let pair = [
        DIGITS[(value >> 4) as usize],
        DIGITS[(value & 0xF) as usize],
    ];
    let _ = sys_write_debug(&pair);
}

/// Whether the handler has run: the spin above waits for exactly this.
#[cfg(target_os = "none")]
static DELIVERED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// The signal handler, in the contract the kernel delivers under: the
/// signal in the answer register, the sender and its payload beside it, and
/// the interrupted resume as the fourth word.
///
/// The checks are the program's own reading of who spoke and why, a record
/// that disagrees is a delivery this process refuses to count, and the way
/// out is the same `ReturnFromException` the fault handler exits through:
/// the interrupted flow resumes at the address the kernel supplied, reading
/// zero as the answer.  Control does not come back here.
#[cfg(target_os = "none")]
#[unsafe(no_mangle)]
extern "C" fn signal_handler(signal: usize, sender: usize, payload: usize, resume: usize) -> ! {
    if signal == SIGUSR1 && payload == 0x4944 {
        DELIVERED.store(1, core::sync::atomic::Ordering::Release);
    }
    let _ = sender;
    sys_sigreturn(resume);
    loop {
        core::hint::spin_loop();
    }
}
