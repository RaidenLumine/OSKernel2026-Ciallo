//! arch/loongarch64/src/port.rs
//!
//! The x86 I/O space, which this machine does not have.
//!
//! `kernel/src/pcspkr.rs` and the PCI driver's fallback configuration space
//! ask every machine the same question through this module.  A machine with
//! no port space returns the value a device reads when it is not there: all
//! ones for an input, and nothing at all for an output.  That is an answer a
//! caller can act on, not a compile gap and not a invented controller.
//!
//! LoongArch reaches PCI configuration through ECAM, which `boot` reports,
//! so the port-path fallback is never the one that finds the disk here.

/// Read a byte from an I/O port: no port space exists.
pub fn inb(_port: u16) -> u8 {
    0xff
}

/// Write a byte to an I/O port: no port space exists.
pub fn outb(_port: u16, _value: u8) {}

/// Read a dword from an I/O port: no port space exists.
pub fn inl(_port: u16) -> u32 {
    0xffff_ffff
}

/// Write a dword to an I/O port: no port space exists.
pub fn outl(_port: u16, _value: u32) {}
