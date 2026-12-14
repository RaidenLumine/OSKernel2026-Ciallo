//! arch/loongarch64/src/timer.rs
//!
//! The LoongArch constant timer in QEMU's virt CPU.
//!
//! `TCFG` (CSR 0x41) holds the enable bit, a periodic bit and a tick count in
//! multiples of four; `TVAL` (0x42) counts down.  QEMU implements it at a fixed
//! 100 MHz, which is the frequency returned here rather than guessed from a
//! device tree that does not state it.  The timer's interrupt line is
//! ECFG/ESTAT bit 11, and a fired edge is cleared by writing `TINTCLR` (0x44).
//!
//! `TVAL` is only the clockevent's countdown.  The clocksource is QEMU's
//! stable counter, read with `rdtime.d`: it counts **up** at the same 100 MHz,
//! is not reloaded when the timer is re-armed, and is what [`counter`] exposes
//! to the shared time and deadline code.

/// QEMU's `constant_timer.c` defines a ten-nanosecond period for this timer.
pub const FREQUENCY: u64 = 100_000_000;

/// The `TCFG` word that fires once, `ticks` from now.
///
/// The countdown's low two bits do not exist: the enable and periodic bits sit
/// where they would be, and the machine reads both as zero.  The count is
/// therefore written **in place** and rounded up to a multiple of four.
/// Shifting it left by two, which this did, asks for four times the wait.
pub const fn oneshot_config(ticks: u64) -> u64 {
    const ENABLE: u64 = 1;
    const COUNT: u64 = ((1 << 48) - 1) & !3;
    (ticks.saturating_add(3) & COUNT) | ENABLE
}

#[cfg(target_os = "none")]
/// # Safety
/// Called from privileged boot context; the constant timer belongs to this CPU.
pub unsafe fn frequency() -> Option<u64> {
    Some(FREQUENCY)
}

#[cfg(not(target_os = "none"))]
/// # Safety
/// Called from privileged boot context; the constant timer belongs to this CPU.
pub unsafe fn frequency() -> Option<u64> {
    None
}

#[cfg(target_os = "none")]
/// # Safety
/// Called from privileged boot context; `rdtime.d` reads this CPU's stable
/// counter, which counts up and is the clocksource matching `FREQUENCY`.
pub unsafe fn counter() -> u64 {
    let value: u64;
    // SAFETY: `rdtime.d` is a read-only counter instruction; writing the
    // counter ID into `$zero` discards it without allocating a scratch GPR.
    unsafe {
        core::arch::asm!("rdtime.d {}, $zero", out(reg) value, options(nomem, nostack));
    }
    value
}

#[cfg(not(target_os = "none"))]
/// # Safety
/// Called from privileged boot context; a host has no stable counter.
pub unsafe fn counter() -> u64 {
    0
}

#[cfg(target_os = "none")]
/// # Safety
/// Called from privileged boot context; bit 11 of ESTAT is this CPU's timer
/// line.
pub unsafe fn has_fired() -> bool {
    let status: u64;
    // SAFETY: ESTAT is read-only here; bit 11 is the timer's line.
    unsafe { core::arch::asm!("csrrd {}, 0x5", out(reg) status, options(nomem, nostack)) };
    status & (1 << 11) != 0
}

#[cfg(not(target_os = "none"))]
/// # Safety
/// Called from privileged boot context; bit 11 of ESTAT is this CPU's timer
/// line.
pub unsafe fn has_fired() -> bool {
    false
}

/// Enable a one-shot timer at `ticks` from now.
///
/// The periodic bit is deliberately clear.  In periodic mode QEMU reloads
/// TVAL on every expiry, so clearing the pending edge in TINTCLR is followed
/// immediately by another expiry: a boot-phase wait that re-arms each turn
/// then takes an unbroken storm of timer traps.  One shot matches the other
/// machines' countdown contract: it fires once, the handler acknowledges it,
/// and the kernel re-arms the next turn explicitly.
#[cfg(target_os = "none")]
/// # Safety
/// Called from privileged boot context with the timer line enabled; ticks must
/// fit the countdown.
pub unsafe fn arm(ticks: u64) {
    let config = oneshot_config(ticks);
    // SAFETY: TCFG is this CPU's own timer; the ECFG bit 11 unmasks its line.
    unsafe {
        core::arch::asm!(
            "csrwr {config}, 0x41",
            "csrrd {ecfg}, 0x4",
            "ori {ecfg}, {ecfg}, 0x800",
            "csrwr {ecfg}, 0x4",
            config = inout(reg) config => _,
            ecfg = out(reg) _,
            options(nostack)
        );
    }
}

/// Arm a one-shot timer, for the boot's single interrupt self-check.
#[cfg(target_os = "none")]
/// # Safety
/// Called from privileged boot context; ticks must fit the timer's 48-bit
/// countdown.
pub unsafe fn arm_oneshot(ticks: u64) {
    let config = oneshot_config(ticks);
    // SAFETY: TCFG is this CPU's own timer.
    unsafe {
        core::arch::asm!(
            "csrwr {config}, 0x41",
            "csrrd {ecfg}, 0x4",
            "ori {ecfg}, {ecfg}, 0x800",
            "csrwr {ecfg}, 0x4",
            config = inout(reg) config => _,
            ecfg = out(reg) _,
            options(nostack)
        );
    }
}

#[cfg(not(target_os = "none"))]
/// # Safety
/// Called from privileged boot context; ticks must fit the timer's 48-bit
/// countdown.
pub unsafe fn arm_oneshot(_ticks: u64) {}

#[cfg(not(target_os = "none"))]
/// # Safety
/// Called from privileged boot context with the timer line enabled; ticks must
/// fit the countdown.
pub unsafe fn arm(_ticks: u64) {}

#[cfg(target_os = "none")]
/// # Safety
/// Called from privileged boot context; stopping this CPU's timer is safe at
/// any point.
pub unsafe fn disarm() {
    // SAFETY: clearing TCFG.EN stops this CPU's own timer.
    unsafe { core::arch::asm!("csrwr $r0, 0x41", options(nostack)) };
}

#[cfg(not(target_os = "none"))]
/// # Safety
/// Called from privileged boot context; stopping this CPU's timer is safe at
/// any point.
pub unsafe fn disarm() {}

#[cfg(target_os = "none")]
/// # Safety
/// Called from privileged boot context; TCFG is this CPU's timer control
/// register.
pub unsafe fn control() -> u64 {
    let value: u64;
    // SAFETY: TCFG is readable without side effects.
    unsafe { core::arch::asm!("csrrd {}, 0x41", out(reg) value, options(nomem, nostack)) };
    value
}

#[cfg(not(target_os = "none"))]
/// # Safety
/// Called from privileged boot context; TCFG is this CPU's timer control
/// register.
pub unsafe fn control() -> u64 {
    0
}

#[cfg(test)]
mod tests {
    use super::oneshot_config;

    #[test]
    fn the_countdown_is_the_ticks_asked_for() {
        // Enabled, not periodic, and the rest of the word is the count.
        assert_eq!(oneshot_config(1_000_000), 1_000_000 | 1);
        assert_eq!(oneshot_config(5), 8 | 1, "rounded up, never early");
        assert_eq!(oneshot_config(1) & 0b10, 0);
    }
}
