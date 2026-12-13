//! contest/kernel-la.rs
//!
//! LoongArch64 bring-up image for the contest build.
//!
//! This is a real ELF that boots on QEMU's LoongArch virt machine and writes
//! one handshake line to the NS16550A serial port.  It is not yet a port of
//! the shared kernel: there is no EXT4 scan, no guest ELF loading and no
//! contest marker here.  RFC 0027 records the path from this boot proof to a
//! scored LoongArch machine.
//!
//! The serial address and the PCI ECAM window were read from the machine's
//! device tree under the official runner image, not copied from another
//! architecture.

#![no_std]
#![no_main]

// The ELF entry has no Rust stack.  Give it one from .bss before calling Rust,
// then park the machine if the handshake function ever returns.
core::arch::global_asm!(
    r#"
    .section .text
    .global _start
_start:
    la.local $sp, stack_top
    bl la_handshake
1:
    b 1b

    .section .bss
    .align 16
    .global la_stack
la_stack:
    .space 65536
    .global stack_top
stack_top:
"#
);

const SERIAL_BASE: usize = 0x1fe001e0;
const HANDSHAKE: &[u8] = b"Ciallo LoongArch bring-up\n";

#[unsafe(no_mangle)]
extern "C" fn la_handshake() {
    for &byte in HANDSHAKE {
        unsafe { core::ptr::write_volatile(SERIAL_BASE as *mut u8, byte) }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
