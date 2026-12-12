//! contest/kernel-la.rs
//!
//! The LoongArch image the contest build produces.
//!
//! This is a placeholder, not a port of the kernel.  It is a valid ELF that
//! QEMU's `-kernel` path can load, so `make all` satisfies the submission
//! rule that both `kernel-rv` and `kernel-la` exist.  It deliberately does
//! not claim to boot a kernel: the RISC-V machine is the one this tree
//! implements, and the contest design document says so.

#![no_std]
#![no_main]

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop {}
}

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    loop {}
}
