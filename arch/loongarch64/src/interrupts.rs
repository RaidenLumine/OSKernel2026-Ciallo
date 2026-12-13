//! arch/loongarch64/src/interrupts.rs
//!
//! Saving, disabling and restoring the local interrupt enable bit.
//!
//! A spinlock that only spins is safe between CPUs and unsafe against itself:
//! an interrupt taken while the lock is held, whose handler takes the same
//! lock, spins forever on a CPU that cannot make progress.  Acquisition
//! therefore closes that window, which means it needs to remember whether the
//! flag was on.
//!
//! ## How this machine reports it
//!
//! `CRMD.IE` is bit 2 of CSR 0x0, the current-mode register.  `csrrd` reads it
//! and `csrwr` writes it back; the bit, not the whole word, is the state a lock
//! changes.  The number is from `CSR_CRMD_IE_SHIFT` in the kernel's
//! `arch/loongarch/include/asm/loongarch.h`, not carried over from another
//! port.
//!
//! ## On a host build
//!
//! A host has no `CRMD`, so the three functions are no-ops and
//! `save_and_disable` reports `false`, the state a host's userspace is in with
//! respect to this kernel's interrupts.  That keeps a spinlock testable on the
//! host, as on the other three machines.

/// Whether local interrupts are enabled right now.
#[cfg(not(target_os = "none"))]
pub fn are_enabled() -> bool {
    false
}

/// The bare-metal answer: read `CRMD.IE`.
#[cfg(target_os = "none")]
pub fn are_enabled() -> bool {
    let crmd: u64;
    // SAFETY: `csrrd` reads a CSR with no memory side effects.
    unsafe {
        core::arch::asm!(
            "csrrd {value}, 0x0",
            value = out(reg) crmd,
            options(nomem, nostack, preserves_flags)
        );
    }
    crmd & (1 << 2) != 0
}

#[cfg(not(target_os = "none"))]
pub fn disable() {}

/// The bare-metal form: clear `CRMD.IE`.
#[cfg(target_os = "none")]
pub fn disable() {
    let crmd: u64;
    // SAFETY: reading and writing this hart's own current-mode register changes
    // only its local interrupt enable bit.
    unsafe {
        core::arch::asm!(
            "csrrd {value}, 0x0",
            value = out(reg) crmd,
            options(nomem, nostack, preserves_flags)
        );
        let cleared = crmd & !(1 << 2);
        core::arch::asm!(
            "csrwr {value}, 0x0",
            value = in(reg) cleared,
            options(nomem, nostack, preserves_flags)
        );
    }
}

#[cfg(not(target_os = "none"))]
pub fn enable() {}

/// The bare-metal form: set `CRMD.IE`.
#[cfg(target_os = "none")]
pub fn enable() {
    let crmd: u64;
    // SAFETY: as `disable`, setting this hart's own interrupt enable bit.
    unsafe {
        core::arch::asm!(
            "csrrd {value}, 0x0",
            value = out(reg) crmd,
            options(nomem, nostack, preserves_flags)
        );
        let set = crmd | (1 << 2);
        core::arch::asm!(
            "csrwr {value}, 0x0",
            value = in(reg) set,
            options(nomem, nostack, preserves_flags)
        );
    }
}

/// Disable local interrupts, reporting whether they were enabled.
pub fn save_and_disable() -> bool {
    let enabled = are_enabled();
    if enabled {
        disable();
    }
    enabled
}

/// Restore the interrupt state [`save_and_disable`] reported.
pub fn restore(enabled: bool) {
    if enabled {
        enable();
    }
}

#[cfg(test)]
mod tests {
    use super::save_and_disable;

    /// A host has no `CRMD`, so it reports interrupts were already off.  A
    /// `true` here would make every lock re-enable a state the host never had.
    #[test]
    fn a_host_reports_interrupts_were_off() {
        assert!(!save_and_disable());
    }
}
