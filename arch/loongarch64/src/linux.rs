//! arch/loongarch64/src/linux.rs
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
/// The contest's static programs are `ET_EXEC` files linked at
/// `0x1_2000_0000`.  The identity map ends at 4 GiB, so the range from there
/// up to the kernel's user window at `0x80_0000_0000` shadows nothing.
pub const LOW_USER: core::ops::Range<usize> = 0x1_0000_0000..0x80_0000_0000;

/// One processor, in the fields a Linux program counts processors by.
pub const CPUINFO: &[u8] = b"system type\t\t: generic-loongson-machine\nprocessor\t\t: 0\ncpu family\t\t: Loongson-64bit\nmodel name\t\t: Loongson-3A5000\n\n";

/// The return trampoline's instructions: `ori $a7, $zero, 139; syscall 0`,
/// which is `rt_sigreturn`.
pub const fn signal_trampoline() -> [u32; 2] {
    [0x0382_2c0b, 0x002b_0000]
}

/// Lay the interrupted registers out as `uc_mcontext`: `sc_pc`, then
/// `sc_regs[32]`.
pub fn write_signal_context(out: &mut [u8], saved: &Context) {
    let pc = crate::trap::resume_address(saved) as u64;
    out[0..8].copy_from_slice(&pc.to_le_bytes());
    for (index, value) in saved.registers.iter().enumerate() {
        out[8 + index * 8..16 + index * 8].copy_from_slice(&value.to_le_bytes());
    }
}

/// Take the pc and the general registers back from a `uc_mcontext` that
/// [`write_signal_context`] laid out, through `word`, which reads the word at
/// a byte offset into it.
pub fn read_signal_context(saved: &mut Context, word: impl Fn(usize) -> usize) {
    crate::trap::set_resume_address(saved, word(0));
    for index in 1..saved.registers.len() {
        saved.registers[index] = word(8 + index * 8) as u64;
    }
}

/// Set the register a handler's `ret` returns through: `$ra`, `$r1`.
pub fn set_link_register(context: &mut Context, address: usize) {
    context.registers[1] = address as u64;
}

/// Copy what a program may set from `saved` into `frame`: the general and
/// float registers, the float flags and the pc, never the privilege word,
/// which stays the kernel's.
pub fn restore_program_registers(frame: &mut Context, saved: &Context) {
    frame.registers[1..].copy_from_slice(&saved.registers[1..]);
    frame.floats = saved.floats;
    frame.fcsr = saved.fcsr;
    frame.fcc = saved.fcc;
    crate::trap::set_resume_address(frame, crate::trap::resume_address(saved));
}

/// Where `clone` takes the thread pointer and the child's tid address: the
/// generic order, `(flags, stack, ptid, ctid, tls)`, which loongarch64's
/// libcs' `__clone` follows.
pub const CLONE_TLS_ARGUMENT: usize = 4;
/// See [`CLONE_TLS_ARGUMENT`].
pub const CLONE_CHILD_TID_ARGUMENT: usize = 3;

/// The second-level slots, a gibibyte each, a program's root clears from its
/// copy of the identity map: 2 and 3, the RAM at 2..4 GiB.
///
/// The kernel reaches RAM through its DMW1 window and only devices through
/// the identity map, so a program's root needs the identity map's device
/// ranges and nothing else.  The RAM ranges matter because a program can
/// jump into them: a call through a null pointer fetches from address zero,
/// which the identity map holds as a present kernel page.  QEMU answers a
/// fetch from a present page of the wrong privilege with a Page Privilege
/// error, then reads the faulting instruction for BADI from the same
/// address, which faults the same way, forever: the CPU never reaches the
/// handler, no timer is taken, and the machine stops.  Measured with
/// `-d int` on glibc's `fgetwc_buffering`, whose static stream table has a
/// null `doallocate`.  An absent page is a Page Invalid fetch instead, which
/// reads no instruction, so the program gets its `SIGSEGV` the way it would
/// on Linux.  QEMU's virt board puts RAM at `0..256 MiB` and from 2 GiB up
/// to the identity map's end at 4 GiB; its devices sit between them.
pub const HIDDEN_IDENTITY_GIB_SLOTS: core::ops::Range<usize> = 2..4;
/// The third-level slots, two mebibytes each, under the first gibibyte: the
/// RAM at `0..256 MiB`.  See [`HIDDEN_IDENTITY_GIB_SLOTS`].
pub const HIDDEN_IDENTITY_2MIB_SLOTS: core::ops::Range<usize> = 0..128;
