//! arch/loongarch64/src/lib.rs
//!
//! The LoongArch64 machine, as far as the shared kernel asks it anything.
//!
//! The entry installs a cached direct window, clears BSS, records the boot
//! CPU and DTB address, and calls `protofire_entry`.  Serial, paging, traps,
//! the timer and the PCI window answers are all in sibling modules; this file
//! only routes a question to the module that owns it.  A failure to answer is
//! a build failure on this target, not a `cfg` arm nobody compiled.
//!
//! A host build keeps the crate testable: there is no `CRMD` and no `ERTN`
//! on a host, so those arms are no-ops and the frame's arithmetic is still
//! checked by this crate's tests.

#![no_std]

#[cfg(target_os = "none")]
core::arch::global_asm!(include_str!("entry.S"));

pub mod boot;
pub mod interrupts;
pub mod paging;
pub mod port;
pub mod program;
pub mod serial;
pub mod smp;
pub mod timer;
pub mod trap;

pub use program::ELF_MACHINE;
pub use program::PIPE_READER;
pub use program::PIPE_WRITER;
pub use program::PROGRAM_LEN;
pub use program::SLEEP_MICROSECONDS;
pub use program::program_bytes;
pub use smp::MAX_SECONDARY_HARTS;
pub use smp::refused_harts;
pub use smp::secondary_hart_id;
pub use smp::secondary_online;
pub use trap::CallFrame;
pub use trap::CallOutcome;
pub use trap::Context;
pub use trap::argument;
pub use trap::install_context;
pub use trap::is_user_context;
pub use trap::restart_the_call;
pub use trap::resume_address;
pub use trap::return_state;
pub use trap::return_value;
pub use trap::set_argument;
pub use trap::set_call_sink;
pub use trap::set_fault_sink;
pub use trap::set_preempt_sink;
pub use trap::set_resume_address;
pub use trap::set_return_value;
pub use trap::set_stack_pointer;
pub use trap::stack_pointer;
pub use trap::starting_context;

#[cfg(target_os = "none")]
pub use smp::set_finished_sink;
#[cfg(target_os = "none")]
pub use smp::set_work_sink;
#[cfg(target_os = "none")]
pub use smp::start_secondary_harts;

/// The boot CPU is slot zero: QEMU starts one CPU for this bring-up and the
/// entry puts zero in the register the kernel asks.
pub fn current_cpu_slot() -> usize {
    0
}

pub fn current_cpu_id() -> usize {
    0
}

pub fn boot_cpu_owns_this_trap() -> bool {
    true
}

/// There are no other CPUs to interrupt, so there is no IPI to send.
/// # Safety
/// Called from the boot CPU with the machine state already installed; this
/// machine has no other hart to signal.
pub unsafe fn send_ipi_to_others() -> bool {
    false
}

/// Stop this CPU.  `IDLE 0` parks it until an interrupt arrives, and a second
/// loop keeps it here when none does.
#[cfg(target_os = "none")]
pub fn halt() -> ! {
    loop {
        // SAFETY: `idle` is a hint with no memory operand.
        unsafe { core::arch::asm!("idle 0", options(nostack)) };
    }
}

#[cfg(not(target_os = "none"))]
pub fn halt() -> ! {
    unreachable!("a host cannot halt a LoongArch CPU")
}

/// Ask QEMU's ACPI GED to shut the machine down.  The register is at
/// `0x100e001c`; writing the sleep-control byte with S5 and the enable bit
/// reaches QEMU's `qemu_system_shutdown_request`.  The uncached direct window
/// makes the device's address `0x8000_0000_100e_001c`.
pub fn shutdown() -> ! {
    const GED_SLEEP_CONTROL: usize = 0x8000_0000_100e_001c;
    // SAFETY: a one-byte MMIO write to the machine's GED register.
    unsafe { core::ptr::write_volatile(GED_SLEEP_CONTROL as *mut u8, (5 << 2) | 0x20) };
    halt()
}

/// How long one LoongArch wake-up window keeps the core executing with IRQs
/// enabled.
///
/// This is **not** an idle policy.  On QEMU's LoongArch TCG, `IDLE 0` did not
/// reliably return when the timer or a virtio queue made an interrupt pending:
/// the boot's ARP and UDP waits stopped at `waits=1` until the harness killed
/// them.  A short bounded spin gives TCG translation blocks in which that
/// interrupt can be taken.  It is deliberately finite so a caller that never
/// receives a wake still returns to the deadline or turn ceiling it owns.
///
/// Every caller already loops and rechecks the reason it waited.  The
/// scheduler therefore polls in short slices on this machine instead of
/// parking the core, which is acceptable in the one-hart contest image but is
/// not a power-saving wait; a proven `IDLE` wake should replace this without
/// changing those callers.  The stable clocksource does not remove the spin:
/// QEMU TCG still needs a translation block in which to deliver the interrupt.
#[cfg(target_os = "none")]
const WAKEUP_SPIN_ITERATIONS: u32 = 20_000;

/// Give this CPU one bounded opportunity to take an interrupt.
///
/// Unlike the other machines, this does not park the core.  The wait opens
/// `CRMD.IE` for exactly the spin window and closes it on the way out, the way
/// riscv64 brackets `wfi` with `sstatus.SIE`.  A trap taken in the window
/// returns here with the bit restored through `PRMD`; closing it afterwards
/// leaves the kernel at ring 0 masked, as the caller found it.  The caller
/// must loop and recheck its own condition, because returning says only that
/// the window ended, not that a wake arrived.
#[cfg(target_os = "none")]
pub fn wait_for_a_wakeup() {
    // SAFETY: `CRMD` is this CPU's privileged control register; the enable is
    // paired with the disable below and a trap in between returns through
    // `ERTN`, which restores this ring and its interrupt bit from `PRMD`.
    unsafe {
        let crmd: u64;
        core::arch::asm!("csrrd {v}, 0x0", v = out(reg) crmd, options(nomem, nostack));
        core::arch::asm!(
            "csrwr {v}, 0x0",
            v = in(reg) (crmd | (1 << 2)),
            options(nomem, nostack)
        );
    }
    for _ in 0..WAKEUP_SPIN_ITERATIONS {
        core::hint::spin_loop();
    }
    // SAFETY: this is the same privileged CRMD write as the enable above,
    // restoring the interrupt bit before the bounded window returns.
    unsafe {
        let crmd: u64;
        core::arch::asm!("csrrd {v}, 0x0", v = out(reg) crmd, options(nomem, nostack));
        core::arch::asm!(
            "csrwr {v}, 0x0",
            v = in(reg) (crmd & !(1 << 2)),
            options(nomem, nostack)
        );
    }
}

#[cfg(not(target_os = "none"))]
pub fn wait_for_a_wakeup() {}

/// The base of the kernel's cached direct window.
///
/// The entry installs DMW1 over virtual addresses beginning with `0x9000...`,
/// so every pointer this kernel owns is that base plus a physical address.
/// The CPU reaches memory through the window; a page table, a page-table
/// walker and a device doing DMA all name the physical address instead.  This
/// is the one arithmetic that separates the two, and it belongs to the machine
/// that created the window rather than to a driver or to the shared paging
/// code.
pub const DMW1_BASE: u64 = 0x9000_0000_0000_0000;

/// The physical address behind one of this kernel's direct-window pointers.
///
/// Addresses outside the window are already physical: a device's MMIO register
/// is named by its bus address, not by a virtual address the kernel invented.
/// Keeping that case here lets a caller apply this to every address it has,
/// without asking which half of the map the address came from.
pub const fn physical_address(virtual_address: u64) -> u64 {
    if virtual_address >= DMW1_BASE {
        virtual_address - DMW1_BASE
    } else {
        virtual_address
    }
}

/// The direct-window pointer that reaches a physical address.
pub const fn virtual_address(physical_address: u64) -> u64 {
    physical_address + DMW1_BASE
}

/// The physical address a device sees for a buffer this kernel owns.
///
/// This is [`physical_address`] under the name the shared virtio transports
/// ask for.  On a machine without such a window the identity default in
/// `arch` is correct, so this function lives only here.
pub const fn dma_address(virtual_address: u64) -> u64 {
    physical_address(virtual_address)
}

/// # Safety
/// The caller must pass an entry and stack top inside the installed user
/// address space; this never returns.
pub unsafe fn enter_user(_entry: usize, _stack_top: usize) -> ! {
    let context = trap::starting_context(_entry, _stack_top);
    // SAFETY: `starting_context` just built a user frame whose entry and stack
    // are the ones the caller asked this machine to enter.
    unsafe { trap::enter_with_context(&context) }
}

/// # Safety
/// The context must be a saved user frame whose entry and stack are mapped by
/// the installed root; this never returns.
pub unsafe fn enter_user_with_context(context: &Context) -> ! {
    // SAFETY: the caller's contract is that this is a saved user frame mapped
    // by the installed root; the trap path only restores it and runs `ERTN`.
    unsafe { trap::enter_with_context(context) }
}

/// Switch the translation root and turn paging on.  The shared kernel builds
/// one root per task, and the machine's two root registers must both name it
/// so the kernel's high-half and the program's low-half walk the same tree.
///
/// The kernel boots in direct-addressing mode (`CRMD.DA=1`, `PG=0`) and uses
/// DMW1 for its own pointers.  `ertn` restores only `PRMD.PPLV` and
/// `PRMD.PIE`; it does **not** restore `PG` or `DA`.  A program's virtual
/// addresses therefore need paging enabled here, after the root is installed
/// and before the context is entered.  DMW0/DMW1 still answer for the kernel's
/// own addresses in PLV0, and this root maps the kernel's high half too.
#[cfg(target_os = "none")]
/// # Safety
/// The root must be a page-aligned table mapping both this kernel and the
/// program; the caller must be in privileged kernel context.
pub unsafe fn switch_address_space(root: usize) -> bool {
    // SAFETY: the caller's root is a page-aligned table whose entries cover
    // this code and the program's window.
    let changed = unsafe { crate::paging::install(root) };
    // SAFETY: CRMD is this CPU's privileged control register; setting PG and
    // clearing DA after the root is installed is the handover to a paged
    // address space.  `inout` tells the compiler `csrwr` overwrites the input
    // register with the old CSR value.
    unsafe {
        let mut crmd: u64;
        core::arch::asm!("csrrd {}, 0x0", out(reg) crmd, options(nomem, nostack));
        crmd |= 1 << 4;
        crmd &= !(1 << 3);
        core::arch::asm!(
            "csrwr {value}, 0x0",
            value = inout(reg) crmd => _,
            options(nomem, nostack)
        );
    }
    changed
}

#[cfg(not(target_os = "none"))]
/// # Safety
/// The root must be a page-aligned table mapping both this kernel and the
/// program; the caller must be in privileged kernel context.
pub unsafe fn switch_address_space(_root: usize) -> bool {
    false
}

/// # Safety
/// The sink must keep its code and data valid for the boot lifetime and accept
/// LoongArch IRQ frames.
pub unsafe fn set_interrupt_dispatch(sink: fn(irq::Frame) -> bool) {
    // SAFETY: the sink has the signature the trap path expects and lives for
    // the boot; on a host the callee is an explicit no-op.
    unsafe { trap::loongarch64_set_interrupt_sink(sink as usize) }
}

/// # Safety
/// The vector table is installed statically at boot; the caller must be the
/// single privileged boot CPU.
pub unsafe fn install_interrupt_table() -> bool {
    true
}

/// # Safety
/// This machine uses a global trap frame rather than per-CPU descriptor tables;
/// the caller must be in privileged boot context.
pub unsafe fn install_descriptor_tables(_interrupt_stack_top: usize) -> bool {
    false
}

pub fn interrupt_stack_top() -> usize {
    0
}

#[cfg(target_os = "none")]
/// # Safety
/// The caller must have installed the trap table before reading this machine's
/// interrupt state.
pub unsafe fn interrupt_line_enabled(_number: usize) -> bool {
    let ecfg: u64;
    // SAFETY: ECFG is readable without side effects.
    unsafe { core::arch::asm!("csrrd {}, 0x4", out(reg) ecfg, options(nomem, nostack)) };
    ecfg & (1 << 11) != 0
}

#[cfg(not(target_os = "none"))]
/// # Safety
/// The caller must have installed the trap table before reading this machine's
/// interrupt state.
pub unsafe fn interrupt_line_enabled(_number: usize) -> bool {
    false
}

/// # Safety
/// The caller must have installed the trap table before enabling a line on this
/// machine.
pub unsafe fn enable_interrupt_line(_number: usize) -> bool {
    interrupts::enable();
    true
}

/// # Safety
/// This bring-up cannot inject an external interrupt; the caller must tolerate
/// a false answer in privileged context.
pub unsafe fn raise_interrupt(_number: usize) -> bool {
    // This QEMU machine exposes no software-raised external interrupt to the
    // kernel: the GED is the shutdown device, and the timer is the only
    // interrupt the bring-up arms.  The boot's timer proof is the countdown
    // read in `tick::bring_up`, not an injected trap; injecting one at ring 0
    // would arrive with no user context and storm on the pending line.  The
    // number is named but unused so the answer stays machine-shaped rather
    // than pretending the line was raised.
    false
}

/// # Safety
/// This machine has no message interrupt; the caller must accept None in
/// privileged context.
pub unsafe fn message_frame() -> Option<()> {
    None
}

/// # Safety
/// Called from privileged boot context; the constant timer belongs to this CPU.
pub unsafe fn timer_frequency() -> Option<u64> {
    // SAFETY: reading the fixed rate has no side effect and belongs to the
    // privileged boot context that calls this machine hook.
    unsafe { timer::frequency() }
}

/// # Safety
/// Called from privileged boot context; the answer describes this machine's
/// readable counter.
pub unsafe fn clock_frequency() -> Option<u64> {
    // `rdtime.d` reads QEMU's stable counter, which counts up at the constant
    // timer's 100 MHz and is not reloaded when the clockevent is re-armed.
    // That is a real clocksource: deadlines can use `now >= deadline`, and a
    // program asking for the monotonic time gets a reading with known units.
    // TVAL remains only the countdown the clockevent arms.
    //
    // SAFETY: reading the fixed rate has no side effect and belongs to the
    // privileged boot context that calls this machine hook.
    unsafe { timer::frequency() }
}

/// # Safety
/// Called from privileged boot context; `rdtime.d` reads this CPU's stable
/// counter.
pub unsafe fn timer_counter() -> u64 {
    // SAFETY: the stable counter is readable without side effects from
    // privileged context, and it is the counter `clock_frequency` describes.
    unsafe { timer::counter() }
}

/// # Safety
/// The timer line must already be enabled; the caller supplies a frequency this
/// machine reported and a bounded delay.
pub unsafe fn arm_timer(frequency: u64, microseconds: u64) -> u64 {
    let ticks = ticks_for_microseconds(frequency, microseconds);
    // SAFETY: the timer's line is enabled before the first arm.
    unsafe { timer::arm(ticks) };
    ticks
}

/// # Safety
/// Called from privileged boot context; stopping this CPU's timer is safe at
/// any point after bring-up.
pub unsafe fn disarm_timer() {
    // SAFETY: stopping this CPU's own timer from privileged boot context is
    // the mirror of the recognized `arm_timer` call.
    unsafe { timer::disarm() };
}

pub const fn ticks_for_microseconds(frequency: u64, microseconds: u64) -> u64 {
    frequency.saturating_mul(microseconds) / 1_000_000
}

/// # Safety
/// Called from privileged boot context; TCFG is this CPU's timer control
/// register.
pub unsafe fn timer_control() -> u64 {
    // SAFETY: TCFG is readable without side effects from privileged context.
    unsafe { timer::control() }
}

/// # Safety
/// Called from privileged boot context; the pending bit named by this machine
/// is the one being read.
pub unsafe fn timer_fired() -> bool {
    // SAFETY: ESTAT is readable without side effects from privileged context.
    unsafe { timer::has_fired() }
}

pub const fn test_interrupt() -> usize {
    trap::EXCCODE_TIMER
}

pub const fn timer_interrupt() -> usize {
    trap::EXCCODE_TIMER
}

pub const fn ipi_interrupt() -> usize {
    0
}

pub const fn external_interrupt() -> usize {
    11
}

pub fn external_controller() -> Option<(usize, usize, usize)> {
    None
}

/// # Safety
/// This virt machine has no external controller to program; the caller must
/// tolerate false.
pub unsafe fn enable_external_source(_number: usize) -> bool {
    false
}

/// # Safety
/// This virt machine has no external controller to query; the caller must
/// tolerate false.
pub unsafe fn external_source_enabled(_number: usize) -> bool {
    false
}

pub fn console_source() -> Option<usize> {
    None
}

/// # Safety
/// This machine has no claimable console interrupt; the caller must tolerate
/// None.
pub unsafe fn claim_console_source() -> Option<usize> {
    None
}

/// # Safety
/// This machine has no console interrupt to acknowledge; the caller must
/// tolerate false.
pub unsafe fn acknowledge_console() -> bool {
    false
}

/// # Safety
/// This machine has no console interrupt to silence; the call has no effect.
pub unsafe fn silence_console() {}

pub fn message_page() -> Option<usize> {
    None
}

/// # Safety
/// This machine has no message interrupt identity to enable; the caller must
/// tolerate false.
pub unsafe fn enable_message_identity(_identity: u32) -> bool {
    false
}
