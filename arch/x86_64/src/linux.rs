//! arch/x86_64/src/linux.rs
//!
//! What a Linux program's runtime expects of this machine beyond the call
//! convention `trap` answers: the low range a program linked at a fixed
//! address may use, the `/proc/cpuinfo` block, and the layout of the
//! `uc_mcontext` a signal handler reads and may change.  The kernel's signal
//! and loader code asks these questions here, so that nothing above `arch`
//! names a machine.
//!
//! This machine runs no Linux program, so every answer is the empty one.

use crate::context::Context;

/// No low range: every program this machine runs lives in the user window.
pub const LOW_USER: core::ops::Range<usize> = 0..0;

/// One processor, with nothing about it but its number.
pub const CPUINFO: &[u8] = b"processor\t: 0\n\n";

/// No trampoline: this machine runs no Linux program to return through one.
pub const fn signal_trampoline() -> [u32; 2] {
    [0, 0]
}

/// Nothing to lay out: this machine delivers no Linux signal.
pub fn write_signal_context(_out: &mut [u8], _saved: &Context) {}

/// Nothing to read back: this machine delivers no Linux signal.
pub fn read_signal_context(_saved: &mut Context, _word: impl Fn(usize) -> usize) {}

/// Nothing to set: this machine delivers no Linux signal.
pub fn set_link_register(_context: &mut Context, _address: usize) {}

/// Nothing to restore: this machine delivers no Linux signal.
pub fn restore_program_registers(_frame: &mut Context, _saved: &Context) {}

/// Where `clone` takes its thread pointer: no Linux program asks here.
pub const CLONE_TLS_ARGUMENT: usize = 3;
/// See [`CLONE_TLS_ARGUMENT`].
pub const CLONE_CHILD_TID_ARGUMENT: usize = 4;

/// The identity map's slots a program's root does not see: none.
pub const HIDDEN_IDENTITY_GIB_SLOTS: core::ops::Range<usize> = 0..0;
/// See [`HIDDEN_IDENTITY_GIB_SLOTS`].
pub const HIDDEN_IDENTITY_2MIB_SLOTS: core::ops::Range<usize> = 0..0;
