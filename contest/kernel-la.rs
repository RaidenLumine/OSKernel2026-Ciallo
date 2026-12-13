//! contest/kernel-la.rs
//!
//! LoongArch64 bring-up image for the contest build.
//!
//! This is a real ELF that boots on QEMU's LoongArch virt machine, writes a
//! handshake line to the NS16550A serial port and walks PCI bus 0 through the
//! ECAM window.  It is not yet a port of the shared kernel: there is no EXT4
//! scan, no guest ELF loading and no contest marker here.  RFC 0027 records
//! the path from this boot proof to a scored LoongArch machine.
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
const ECAM_BASE: usize = 0x20000000;
const HANDSHAKE: &[u8] = b"Ciallo LoongArch bring-up\n";
const HEX: &[u8] = b"0123456789abcdef";

fn put(byte: u8) {
    unsafe { core::ptr::write_volatile(SERIAL_BASE as *mut u8, byte) }
}

fn put_str(bytes: &[u8]) {
    for &byte in bytes {
        put(byte)
    }
}

fn put_hex(value: u32) {
    for shift in [28, 24, 20, 16, 12, 8, 4, 0] {
        put(HEX[((value >> shift) & 0xf) as usize]);
    }
}

fn pci_config(bus: u8, device: u8, function: u8, offset: usize) -> u32 {
    let address = ECAM_BASE
        + ((bus as usize) << 20)
        + ((device as usize) << 15)
        + ((function as usize) << 12)
        + offset;
    unsafe { core::ptr::read_volatile(address as *const u32) }
}

fn scan_pci() {
    put_str(b"PCI bus 0:");
    for device in 0..32u8 {
        let id = pci_config(0, device, 0, 0);
        if id != 0xffff_ffff && id != 0 {
            put_str(b" dev ");
            put_hex(device as u32);
            put_str(b" id ");
            put_hex(id);
        }
    }
    put_str(b"\n");
}

#[unsafe(no_mangle)]
extern "C" fn la_handshake() {
    put_str(HANDSHAKE);
    scan_pci();
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
