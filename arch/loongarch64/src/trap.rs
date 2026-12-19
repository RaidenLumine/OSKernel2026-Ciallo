//! arch/loongarch64/src/trap.rs
//!
//! The exception frame, the call frame, and the path in and out of a program.
//!
//! QEMU delivers every exception through one vector table based at `EENTRY`,
//! with a `VECSIZE = 0x200` stride.  `syscall` is exception code 11, so its
//! entry is `EENTRY + 11 * 0x200`.  `ERA` names the `syscall` instruction
//! itself; unlike aarch64's `ELR`, the machine does not advance it, so this
//! module adds four before the handler sees it.  `ERTN` restores `CRMD` from
//! `PRMD` and the PC from `ERA`, which is how a program at PLV3 returns.
//!
//! The register convention comes from the official test suite's LoongArch
//! syscall layer: the number is in `a7` (`$r11`) and the arguments in
//! `a0`..`a5` (`$r4`..`$r9`).  The Linux ABI's larger argument count is the
//! translation layer's business, not this frame's.

use core::sync::atomic::AtomicPtr;
use core::sync::atomic::Ordering;

/// The saved machine state, filled by `entry.S` and consumed by the scheduler.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ExceptionFrame {
    /// `$r0`..`$r31`, in the order `entry.S` stores them.
    pub registers: [u64; 32],
    /// `ERA`: where control returns with `ertn`.
    pub era: u64,
    /// `PRMD`: the privilege and interrupt state to return to.
    pub prmd: u64,
    /// `ESTAT`: the exception code and pending lines.
    pub estat: u64,
    /// `BADV`: the address a fault named.
    pub badv: u64,
    /// `$f0`..`$f31`, as the program left them.
    pub floats: [u64; 32],
    /// `FCSR0`: rounding mode and exception flags.
    pub fcsr: u64,
    /// `$fcc0`..`$fcc7`, one bit each, `$fcc0` lowest.
    pub fcc: u64,
}

const _: () = assert!(core::mem::offset_of!(ExceptionFrame, registers) == 0);
const _: () = assert!(core::mem::offset_of!(ExceptionFrame, era) == 256);
const _: () = assert!(core::mem::offset_of!(ExceptionFrame, prmd) == 264);
const _: () = assert!(core::mem::offset_of!(ExceptionFrame, estat) == 272);
const _: () = assert!(core::mem::offset_of!(ExceptionFrame, badv) == 280);
const _: () = assert!(core::mem::offset_of!(ExceptionFrame, floats) == 288);
const _: () = assert!(core::mem::offset_of!(ExceptionFrame, fcsr) == 544);
const _: () = assert!(core::mem::offset_of!(ExceptionFrame, fcc) == 552);
const _: () = assert!(core::mem::size_of::<ExceptionFrame>() == 560);

/// `PRMD.PPLV = 3` and `PRMD.PIE = 1`: return to a program at user privilege
/// with interrupts enabled.  `PRMD` has no PG or DA field; `ertn` restores
/// only the privilege and interrupt-enable bits.  Paging is enabled by
/// setting `CRMD.PG` and clearing `CRMD.DA` *before* `ertn`, in
/// `enter_with_context`.  Setting bit 4 here would only set a reserved PRMD
/// bit, and leaving `CRMD.PG` clear made the first user fetch use the direct
/// map at the link address instead of the page table (ADEF at the entry).
const USER_PRMD: u64 = 3 | (1 << 2);
/// The exception code for `syscall`, from `EXCCODE_SYS` in the kernel's
/// `arch/loongarch/include/asm/loongarch.h`.
pub const EXCCODE_SYS: usize = 11;
/// The exception code an interrupt arrives under; the line is in `ESTAT.IS`.
pub const EXCCODE_INT: usize = 0;
/// The timer's interrupt line, from `ECFGB_TIMER`.
pub const EXCCODE_TIMER: usize = 11;
/// A store to a page the table does not map (`PIS`).
pub const EXCCODE_STORE_INVALID: usize = 2;
/// A store to a mapped page whose dirty bit is clear (`PME`), which is how this
/// machine reports a write to a read-only page.
pub const EXCCODE_PAGE_MODIFIED: usize = 4;
/// `ECFG.VS = 7`: each vector is 512 bytes apart.  `entry.S` writes
/// `0x70000` to ECFG and lays out the table with the same stride.
pub const VECTOR_STRIDE: usize = 0x200;
/// The encoding ECFG.VS=7 written to CSR.ECFG as `7 << 16`.
pub const ECFG_VS: u32 = 7;
/// The table has 128 entries, not just codes 0..63: QEMU places external
/// interrupts at `64 + line`, so the timer's line 11 needs entry 75.
pub const VECTOR_TABLE_ENTRIES: usize = 128;
// LoongArch defines VECSIZE as `2^(VS+2)`, so VS=7 is 512 bytes.
const _: () = assert!(VECTOR_STRIDE == 1 << (ECFG_VS + 2));
const _: () = assert!(VECTOR_TABLE_ENTRIES > 64 + EXCCODE_TIMER);

/// Advance `ERA` past the instruction that made a syscall.
///
/// Only `EXCCODE_SYS` enters `serve_user_call`; a page fault or an
/// interrupt retries at the address the machine saved, so adding four on
/// those paths would skip a program instruction.  Keeping the decision in
/// one small function lets the host tests lock the ECODE gate.
pub fn resume_after(code: usize, era: u64) -> u64 {
    if code == EXCCODE_SYS {
        era.wrapping_add(4)
    } else {
        era
    }
}

/// Where an interrupt taken at `era` returns to, given the idle region.
///
/// An interrupt that lands between enabling interrupts and `idle` has already
/// been served when its handler returns; going back to `idle` would wait for it
/// a second time.  Every address inside the region therefore resumes at its
/// end, and every other address is left alone.
pub fn resume_after_idle(era: u64, region: core::ops::Range<u64>) -> u64 {
    if region.contains(&era) {
        region.end
    } else {
        era
    }
}

/// Whether an exception code names a write.
///
/// The machine says the direction in the code and nowhere else, so this is the
/// one place it can be read.  A privilege fault (`PPI`) does not say which way
/// the access went and is reported as a read: calling it a write would offer a
/// copy of a page the program may not touch at all.
pub fn is_write_fault(code: usize) -> bool {
    matches!(code, EXCCODE_STORE_INVALID | EXCCODE_PAGE_MODIFIED)
}

const REGISTER_A0: usize = 4;
#[cfg(target_os = "none")]
const REGISTER_A7: usize = 11;
const STACK_POINTER_REGISTER: usize = 3;

/// What a program's call asks the kernel to do.
#[derive(Debug, Clone, Copy)]
pub struct CallFrame {
    pub number: usize,
    pub arguments: [usize; 6],
    pub resume: usize,
}

#[derive(Debug, Clone, Copy)]
pub enum CallOutcome {
    Return(usize),
    Exit,
}

pub type Context = ExceptionFrame;

#[cfg(target_os = "none")]
type Sink = fn(irq::Frame) -> bool;
type PreemptSink = fn(&mut ExceptionFrame);
type FaultSink = fn(&mut ExceptionFrame, usize, usize, Option<bool>);
type CallSink = fn(CallFrame, &mut ExceptionFrame) -> CallOutcome;

#[cfg(target_os = "none")]
static INTERRUPT_SINK: AtomicPtr<()> = AtomicPtr::new(core::ptr::null_mut());
static PREEMPT_SINK: AtomicPtr<()> = AtomicPtr::new(core::ptr::null_mut());
static FAULT_SINK: AtomicPtr<()> = AtomicPtr::new(core::ptr::null_mut());
static CALL_SINK: AtomicPtr<()> = AtomicPtr::new(core::ptr::null_mut());
#[cfg(target_os = "none")]
fn get<T>(slot: &AtomicPtr<()>) -> Option<T> {
    let ptr = slot.load(Ordering::Acquire);
    if ptr.is_null() {
        None
    } else {
        // SAFETY: every writer installs a pointer to a function of the type
        // named by the matching setter, and a sink is never replaced while a
        // trap is running.
        Some(unsafe { core::mem::transmute_copy::<*mut (), T>(&ptr) })
    }
}

/// # Safety
/// The sink must stay valid for the trap handler lifetime and have the declared
/// call signature.
pub unsafe fn set_call_sink(sink: CallSink) {
    CALL_SINK.store(sink as *mut (), Ordering::Release);
}

/// # Safety
/// The sink must stay valid for the trap handler lifetime and have the declared
/// fault signature.
pub unsafe fn set_fault_sink(sink: FaultSink) {
    FAULT_SINK.store(sink as *mut (), Ordering::Release);
}

/// # Safety
/// The sink must stay valid for the trap handler lifetime and have the declared
/// preemption signature.
pub unsafe fn set_preempt_sink(sink: PreemptSink) {
    PREEMPT_SINK.store(sink as *mut (), Ordering::Release);
}

#[cfg(target_os = "none")]
#[unsafe(no_mangle)]
/// # Safety
/// On a host this writes nothing; on the machine the pointer must name a valid
/// IRQ sink.
pub unsafe extern "C" fn loongarch64_set_interrupt_sink(sink: usize) {
    // SAFETY: the caller's contract names a function pointer with this sink
    // signature, so the machine word can only have come from such a function.
    let sink: Sink = unsafe { core::mem::transmute(sink) };
    INTERRUPT_SINK.store(sink as *mut (), Ordering::Release);
}

// A host build has no `ertn` and no interrupt sinks; the stubs keep the
// crate testable so the frame offsets and the page-table encoders can be
// checked without booting QEMU.
#[cfg(not(target_os = "none"))]
/// # Safety
/// On a host this writes nothing; on the machine the pointer must name a valid
/// IRQ sink.
pub unsafe extern "C" fn loongarch64_set_interrupt_sink(_sink: usize) {}

#[cfg(not(target_os = "none"))]
/// # Safety
/// A host cannot enter LoongArch user mode; a real call requires a mapped user
/// frame and privileged boot context.
pub unsafe fn enter_with_context(_context: &Context) -> ! {
    unreachable!("a host cannot enter LoongArch user mode")
}

#[cfg(target_os = "none")]
impl ExceptionFrame {
    fn syscall_number(&self) -> usize {
        self.registers[REGISTER_A7] as usize
    }

    fn syscall_arguments(&self) -> [usize; 6] {
        let mut out = [0usize; 6];
        for (index, slot) in out.iter_mut().enumerate() {
            *slot = self.registers[REGISTER_A0 + index] as usize;
        }
        out
    }

    fn set_return(&mut self, value: usize) {
        self.registers[REGISTER_A0] = value as u64;
    }

    fn pending(&self) -> u64 {
        self.estat & ((1u64 << 13) - 1)
    }
}

#[cfg(target_os = "none")]
fn serve_user_call(frame: &mut ExceptionFrame) {
    // `ERA` names the `syscall`; nothing the machine does advances it.
    frame.era = resume_after(EXCCODE_SYS, frame.era);
    let call = CallFrame {
        number: frame.syscall_number(),
        arguments: frame.syscall_arguments(),
        resume: frame.era as usize,
    };
    let Some(sink) = get::<CallSink>(&CALL_SINK) else {
        crate::serial::write_str("protofire: syscall with no handler\n");
        crate::halt()
    };
    let outcome = sink(call, frame);
    match outcome {
        CallOutcome::Return(value) => frame.set_return(value),
        CallOutcome::Exit => {}
    }
}

/// Acknowledge an interrupt, hand it to the kernel, and offer the CPU to
/// another task.
#[cfg(target_os = "none")]
fn serve_interrupt(frame: &mut ExceptionFrame) {
    unsafe extern "C" {
        static idle_region_start: u8;
        static idle_region_end: u8;
    }
    if !is_user_context(frame) {
        let region = core::ptr::addr_of!(idle_region_start) as u64
            ..core::ptr::addr_of!(idle_region_end) as u64;
        frame.era = resume_after_idle(frame.era, region);
    }
    let pending = frame.pending();
    if pending == 0 {
        // The line was withdrawn between the trap and the read of ESTAT.
        return;
    }
    let line = if pending & (1 << EXCCODE_TIMER) != 0 {
        // SAFETY: both are this CPU's own timer registers.  Writing one to
        // TINTCLR drops the latched line, which a zero would leave asserted,
        // and a zero TCFG keeps the countdown stopped until the kernel arms
        // the next one.
        unsafe {
            core::arch::asm!(
                "csrwr {one}, 0x44",
                "csrwr $zero, 0x41",
                one = inout(reg) 1u64 => _,
                options(nostack)
            );
        }
        EXCCODE_TIMER
    } else {
        pending.trailing_zeros() as usize
    };
    let handled = get::<Sink>(&INTERRUPT_SINK).is_some_and(|sink| sink(irq::Frame::device(line)));
    if handled && let Some(preempt) = get::<PreemptSink>(&PREEMPT_SINK) {
        preempt(frame);
    }
    if !handled {
        crate::serial::write_str("protofire: unhandled interrupt ");
        crate::serial::write_u32(line as u32);
        crate::serial::write_str("\n");
    }
}

/// The one trap dispatcher the vector table jumps to.
#[cfg(target_os = "none")]
#[unsafe(no_mangle)]
/// # Safety
/// Called from privileged kernel context, where this machine hook's contract is
/// already satisfied.
pub unsafe extern "C" fn loongarch64_trap_dispatch(frame: *mut ExceptionFrame, code: usize) {
    // SAFETY: `trap_entry` passes the frame it just built on the stack this
    // handler runs on.  A trap taken while this one waits builds its own frame
    // below, so this one stays live and uniquely borrowed until the return.
    let frame = unsafe { &mut *frame };
    if code == EXCCODE_SYS {
        serve_user_call(frame);
        return;
    }

    // An interrupt arrives with ECODE zero and its line in ESTAT.IS.  ECODE is
    // what separates it from a fault: IS shows every asserted line whatever
    // was taken, so a fault that arrives beside a pending line must still be
    // served as the fault.
    if code == EXCCODE_INT {
        serve_interrupt(frame);
        return;
    }

    let write = is_write_fault(code);
    let shared = irq::Frame::fault(code, frame.badv as usize, write);
    let handled = get::<Sink>(&INTERRUPT_SINK).is_some_and(|sink| sink(shared));
    if !handled {
        if is_user_context(frame)
            && let Some(sink) = get::<FaultSink>(&FAULT_SINK)
        {
            sink(frame, code, frame.badv as usize, Some(write));
            return;
        }
        crate::serial::write_str("protofire: unhandled exception ");
        crate::serial::write_u32(code as u32);
        crate::serial::write_str(" at ");
        crate::serial::write_hex(frame.era);
        crate::serial::write_str("\n");
        crate::halt()
    }
}

pub fn starting_context(entry: usize, stack_top: usize) -> Context {
    let mut registers = [0u64; 32];
    registers[STACK_POINTER_REGISTER] = stack_top as u64;
    ExceptionFrame {
        registers,
        era: entry as u64,
        prmd: USER_PRMD,
        estat: 0,
        badv: 0,
        floats: [0; 32],
        fcsr: 0,
        fcc: 0,
    }
}

pub fn resume_address(context: &Context) -> usize {
    context.era as usize
}

pub fn set_resume_address(context: &mut Context, address: usize) {
    context.era = address as u64;
}

/// A `syscall` is four bytes; a parked call resumes at the instruction that
/// made it, not after.
pub fn restart_the_call(context: &mut Context) {
    context.era = context.era.wrapping_sub(4);
}

pub fn stack_pointer(context: &Context) -> usize {
    context.registers[STACK_POINTER_REGISTER] as usize
}

pub fn set_stack_pointer(context: &mut Context, value: usize) {
    context.registers[STACK_POINTER_REGISTER] = value as u64;
}

/// Give a context the thread pointer a `clone` with `CLONE_SETTLS` names.
///
/// `$tp` is `$r2`, which the libc reads its thread's control block through.
pub fn set_thread_pointer(context: &mut Context, value: usize) {
    context.registers[THREAD_POINTER_REGISTER] = value as u64;
}

/// `$r2`, the psABI's `$tp`.
const THREAD_POINTER_REGISTER: usize = 2;

pub fn return_value(context: &Context) -> usize {
    context.registers[REGISTER_A0] as usize
}

pub fn set_return_value(context: &mut Context, value: usize) {
    context.registers[REGISTER_A0] = value as u64;
}

pub fn set_argument(context: &mut Context, index: usize, value: usize) {
    assert!(index < 6, "loongarch64 has six argument registers");
    context.registers[REGISTER_A0 + index] = value as u64;
}

pub fn argument(context: &Context, index: usize) -> usize {
    assert!(index < 6, "loongarch64 has six argument registers");
    context.registers[REGISTER_A0 + index] as usize
}

pub fn is_user_context(context: &Context) -> bool {
    context.prmd & 0x3 == 3
}

pub fn return_state(context: &Context) -> u64 {
    context.prmd
}

pub fn install_context(frame: &mut ExceptionFrame, context: &Context) {
    *frame = *context;
}

/// Enter a program with a whole saved context: restore its registers, set
/// `ERA`/`PRMD` from the context and `ertn`.
#[cfg(target_os = "none")]
/// # Safety
/// A host cannot enter LoongArch user mode; a real call requires a mapped user
/// frame and privileged boot context.
pub unsafe fn enter_with_context(context: &Context) -> ! {
    let registers = &context.registers;
    // SAFETY: the context is the task's saved frame, built by
    // `starting_context` or a trap; `ertn` is how LoongArch returns to a lower
    // privilege level.
    unsafe {
        core::arch::asm!(
            // ERA and PRMD are consumed before any GPR load, while the
            // compiler-allocated operand registers still hold them.  A CSR
            // write does not disturb the GPRs, so both are safe here.
            "csrwr {era}, 0x6",
            "csrwr {prmd}, 0x1",
            // Pin the frame base in $r24, the one GPR the restore below never
            // loads.  Every `ld.d` then names that fixed register instead of
            // an operand the reloads could overwrite mid-sequence: loading
            // $r1..$r23 and $r25..$r31 first used to clobber whichever
            // compiler-chosen register held `{frame}` and read the rest of
            // the context from garbage.
            "move $r24, {frame}",
            "ld.d $r1, $r24, 8",
            "ld.d $r2, $r24, 16",
            "ld.d $r3, $r24, 24",
            "ld.d $r4, $r24, 32",
            "ld.d $r5, $r24, 40",
            "ld.d $r6, $r24, 48",
            "ld.d $r7, $r24, 56",
            "ld.d $r8, $r24, 64",
            "ld.d $r9, $r24, 72",
            "ld.d $r10, $r24, 80",
            "ld.d $r11, $r24, 88",
            "ld.d $r12, $r24, 96",
            "ld.d $r13, $r24, 104",
            "ld.d $r14, $r24, 112",
            "ld.d $r15, $r24, 120",
            "ld.d $r16, $r24, 128",
            "ld.d $r17, $r24, 136",
            "ld.d $r18, $r24, 144",
            "ld.d $r19, $r24, 152",
            "ld.d $r20, $r24, 160",
            "ld.d $r21, $r24, 168",
            "ld.d $r22, $r24, 176",
            "ld.d $r23, $r24, 184",
            "ld.d $r25, $r24, 200",
            "ld.d $r26, $r24, 208",
            "ld.d $r27, $r24, 216",
            "ld.d $r28, $r24, 224",
            "ld.d $r29, $r24, 232",
            "ld.d $r30, $r24, 240",
            "ld.d $r31, $r24, 248",
            // Last: `$r24` is the frame base every load above used.  Its
            // saved value is at offset 192 and is read through itself; doing
            // this earlier would make every following load read from the
            // task's old `$r24` instead of the frame.
            "ld.d $r24, $r24, 192",
            "ertn",
            frame = in(reg) registers.as_ptr(),
            era = in(reg) context.era,
            prmd = in(reg) context.prmd,
            options(noreturn)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The whole region resumes at its end, the end itself and anything
    /// outside resume where they were.
    #[test]
    fn an_interrupt_before_idle_does_not_return_to_it() {
        let region = 0x1000..0x1008;
        assert_eq!(resume_after_idle(0x1000, region.clone()), 0x1008);
        assert_eq!(resume_after_idle(0x1004, region.clone()), 0x1008);
        assert_eq!(resume_after_idle(0x1008, region.clone()), 0x1008);
        assert_eq!(resume_after_idle(0x0ffc, region), 0x0ffc);
    }

    #[test]
    fn only_a_syscall_advances_the_resume_address() {
        assert_eq!(resume_after(EXCCODE_SYS, 0x1000), 0x1004);
        // EXCCODE_TIMER is 11 as a *vector* offset and also the syscall
        // code; an interrupt arrives with ECODE 0 and IS set, so it never
        // takes this path.  Use other exception codes for the gate test.
        assert_eq!(resume_after(0, 0x1000), 0x1000);
        assert_eq!(resume_after(13, 0x1000), 0x1000);
        assert_eq!(resume_after(EXCCODE_SYS, u64::MAX), 3);
    }

    /// A store reaches the kernel as one of two codes: the page is absent, or
    /// it is present and clean.  The second is the one a fork's shared page
    /// raises, and a kernel told it was a read kills the program instead of
    /// giving it a copy.
    #[test]
    fn a_store_fault_is_reported_as_a_write() {
        assert!(is_write_fault(EXCCODE_STORE_INVALID));
        assert!(is_write_fault(EXCCODE_PAGE_MODIFIED));
        // Load, fetch, no-read, no-execute and privilege faults are not.
        for code in [1, 3, 5, 6, 7] {
            assert!(!is_write_fault(code));
        }
    }

    #[test]
    fn the_vector_table_covers_external_interrupts() {
        assert_eq!(VECTOR_STRIDE, 0x200);
        const { assert!(64 + EXCCODE_TIMER < VECTOR_TABLE_ENTRIES) };
        // `entry.S` stores 31 GPRs at 8..248, four CSRs at 256..280, the 32
        // FPRs at 288..536, `FCSR0` at 544 and the condition flags at 552.
        assert_eq!(core::mem::size_of::<ExceptionFrame>(), 560);
    }

    #[test]
    fn a_starting_context_is_a_user_context() {
        let context = starting_context(0x1000, 0x2000);
        assert!(is_user_context(&context));
        assert_eq!(resume_address(&context), 0x1000);
        assert_eq!(stack_pointer(&context), 0x2000);
    }

    #[test]
    fn arguments_round_trip() {
        let mut context = starting_context(0, 0);
        set_argument(&mut context, 0, 42);
        set_argument(&mut context, 5, 7);
        assert_eq!(argument(&context, 0), 42);
        assert_eq!(argument(&context, 5), 7);
    }

    #[test]
    fn a_call_resumes_after_the_word_that_made_it() {
        let mut context = starting_context(0x1000, 0);
        restart_the_call(&mut context);
        assert_eq!(resume_address(&context), 0xffc);
    }
}
