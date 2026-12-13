//! arch/loongarch64/src/smp.rs
//!
//! The other CPUs this boot starts.  QEMU's virt machine starts one CPU when
//! `-smp 1` is used, and this bring-up boots with one CPU, so every question
//! about a secondary has the honest answer "there are none".  The kernel
//! prints zero CPUs online and schedules on the boot CPU alone, which is a
//! state its code already handles on machines that refuse every hart.

/// No secondaries are started.
pub const MAX_SECONDARY_HARTS: usize = 0;

pub fn refused_harts() -> usize {
    0
}

pub fn secondary_hart_id(_slot: usize) -> usize {
    0
}

pub fn secondary_online(_slot: usize) -> bool {
    false
}

/// # Safety
/// The boot owns the hart state; the timer slice must be a positive duration
/// the boot already derived.
pub unsafe fn start_secondary_harts(_timer_slice_us: u64) -> usize {
    0
}

/// # Safety
/// The sink must stay valid while secondary harts report their state.
pub unsafe fn set_finished_sink(_sink: fn() -> bool) {}

pub type WorkSink = fn(usize) -> Option<(usize, crate::trap::Context)>;

/// # Safety
/// The sink must stay valid and return a user context mapped by the hart that
/// receives it.
pub unsafe fn set_work_sink(_sink: WorkSink) {}

pub fn boot_finished() -> bool {
    false
}
