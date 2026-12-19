//! arch/riscv64/src/linux.rs
//!
//! What a Linux program's runtime expects of this machine beyond the call
//! convention `trap` answers: the low range a program linked at a fixed
//! address may use, the `/proc/cpuinfo` block, and the layout of the
//! `uc_mcontext` a signal handler reads and may change.  The kernel's signal
//! and loader code asks these questions here, so that nothing above `arch`
//! names a machine.

use crate::trap::Context;

/// The low range a program linked at a fixed address may be mapped in.
///
/// The contest's static programs are `ET_EXEC` files linked at `0x10000`,
/// inside root entry 0, the kernel's identity map.  The first 32 MiB hold
/// the boot ROM, the test finisher and the RTC, none of which the kernel
/// touches while a program runs; the CLINT at `0x0200_0000` is where it
/// stops.
pub const LOW_USER: core::ops::Range<usize> = 0x1000..0x0200_0000;

/// One processor, in the fields a Linux program counts processors by.
pub const CPUINFO: &[u8] = b"processor\t: 0\nhart\t\t: 0\nisa\t\t: rv64imafdc\nmmu\t\t: sv48\n\n";

/// The return trampoline's instructions: `addi a7, zero, 139; ecall`, which
/// is `rt_sigreturn`.
pub const fn signal_trampoline() -> [u32; 2] {
    [0x08b0_0893, 0x0000_0073]
}

/// Lay the interrupted registers out as `uc_mcontext`: `sc_regs` with the pc
/// in x0's place, then x1..x31, then the 32 float registers and `fcsr`.
pub fn write_signal_context(out: &mut [u8], saved: &Context) {
    let pc = crate::trap::resume_address(saved) as u64;
    out[0..8].copy_from_slice(&pc.to_le_bytes());
    for (index, value) in saved.registers.iter().enumerate().skip(1) {
        out[index * 8..index * 8 + 8].copy_from_slice(&value.to_le_bytes());
    }
    for (index, value) in saved.floats.iter().enumerate() {
        out[256 + index * 8..264 + index * 8].copy_from_slice(&value.to_le_bytes());
    }
    out[512..516].copy_from_slice(&(saved.fcsr as u32).to_le_bytes());
}

/// Take the pc and the general registers back from a `uc_mcontext` that
/// [`write_signal_context`] laid out, through `word`, which reads the word at
/// a byte offset into it.
pub fn read_signal_context(saved: &mut Context, word: impl Fn(usize) -> usize) {
    crate::trap::set_resume_address(saved, word(0));
    for index in 1..saved.registers.len() {
        saved.registers[index] = word(index * 8) as u64;
    }
}

/// Set the register a handler's `ret` returns through: `ra`, x1.
pub fn set_link_register(context: &mut Context, address: usize) {
    context.registers[1] = address as u64;
}

/// Copy what a program may set from `saved` into `frame`: the general and
/// float registers and the pc, never the privilege word, which stays the
/// kernel's.
pub fn restore_program_registers(frame: &mut Context, saved: &Context) {
    frame.registers[1..].copy_from_slice(&saved.registers[1..]);
    frame.floats = saved.floats;
    frame.fcsr = saved.fcsr;
    crate::trap::set_resume_address(frame, crate::trap::resume_address(saved));
}

/// Where `clone` takes the thread pointer and the child's tid address:
/// `(flags, stack, ptid, tls, ctid)`, the order riscv64's libcs pass.
pub const CLONE_TLS_ARGUMENT: usize = 3;
/// See [`CLONE_TLS_ARGUMENT`].
pub const CLONE_CHILD_TID_ARGUMENT: usize = 4;

/// The identity map's slots a program's root does not see: none.  The
/// kernel's RAM here is not where a null-pointer call lands.
pub const HIDDEN_IDENTITY_GIB_SLOTS: core::ops::Range<usize> = 0..0;
/// See [`HIDDEN_IDENTITY_GIB_SLOTS`].
pub const HIDDEN_IDENTITY_2MIB_SLOTS: core::ops::Range<usize> = 0..0;
