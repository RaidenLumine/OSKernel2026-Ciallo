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
//! `CRMD.IE` is bit 2 of CSR 0x0.  The bit, not the whole word, is the state a
//! lock changes.  On a host the three functions are no-ops so a spinlock test
//! can still run.

/// Whether local interrupts are enabled right now.
#[cfg(not(target_os = "none"))]
pub fn are_enabled() -> bool {
    false
}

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

#[cfg(target_os = "none")]
pub fn disable() {
    set_ie(false);
}

#[cfg(not(target_os = "none"))]
pub fn enable() {}

#[cfg(target_os = "none")]
pub fn enable() {
    set_ie(true);
}

#[cfg(target_os = "none")]
fn set_ie(value: bool) {
    let crmd: u64;
    // SAFETY: reading and writing this hart's own current-mode register
    // changes only its local interrupt enable bit.
    unsafe {
        core::arch::asm!(
            "csrrd {value}, 0x0",
            value = out(reg) crmd,
            options(nomem, nostack, preserves_flags)
        );
        let next = if value {
            crmd | (1 << 2)
        } else {
            crmd & !(1 << 2)
        };
        core::arch::asm!(
            "csrwr {value}, 0x0",
            value = inout(reg) next => _,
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

/// No legacy PIC exists on this machine: QEMU's LoongArch virt machine routes
/// interrupts through the CPU's own ECFG/ESTAT and IOAPIC.  There is nothing
/// to mask before the kernel enables its own lines.
pub fn silence_legacy_controller() {}

#[cfg(test)]
mod tests {
    use super::save_and_disable;

    #[test]
    fn a_host_reports_interrupts_were_off() {
        assert!(!save_and_disable());
    }
}
