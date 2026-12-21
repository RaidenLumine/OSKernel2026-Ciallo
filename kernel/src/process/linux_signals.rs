//! kernel/src/process/linux_signals.rs
//!
//! Linux signals for a Linux task: the calls that install handlers, block,
//! send and wait for signals, and the delivery that runs a handler and
//! returns from it.
//!
//! A handler runs on the program's own stack, the way Linux runs it.  The
//! frame below the interrupted stack pointer holds the `siginfo_t`, then a
//! `ucontext_t` whose `uc_sigmask` is the mask to restore and whose
//! `uc_mcontext` carries the interrupted registers in the machine's Linux
//! layout, and after those the kernel's own copy of the trap frame, which is
//! what `rt_sigreturn` restores.  A handler that leaves by `siglongjmp`
//! simply abandons its frame, which is why the state lives on the stack and
//! not in the kernel.
//!
//! The handler returns to `ra`, which is the action's own restorer when it
//! names one and otherwise the trampoline every Linux image has mapped at
//! the top of its window: `rt_sigreturn` as two instructions.
//!
//! Delivery happens at two points: when a call returns, and when a tick
//! interrupts the program.  A signal pending when a call **starts** is
//! delivered before the call runs, with the call left to run once the
//! handler returns; a woken wait re-enters its call, which is how a signal
//! reaches a task that was parked when it arrived.

use abi::linux as l;
use arch::CallFrame;
use arch::CallOutcome;

use crate::scheduler::linux_signal::Disposition;
use crate::scheduler::linux_signal::SIGNALS;
use crate::scheduler::linux_signal::{self as ls};

/// The native dispatcher a Linux call is translated onto.
type NativeServe = fn(CallFrame, &mut arch::Context) -> CallOutcome;

/// `siginfo_t`'s size.
const SIGINFO_BYTES: usize = 128;
/// Where `uc_sigmask` is in `ucontext_t`.
const UC_SIGMASK: usize = 40;
/// Where `uc_mcontext` is in `ucontext_t`.
const UC_MCONTEXT: usize = 176;
/// Where the kernel's copy of the trap frame is in the `ucontext_t`.
const UC_SAVED: usize = 768;
/// The whole frame: `siginfo_t`, then the `ucontext_t` up to and including
/// the saved trap frame, rounded to the stack's sixteen bytes.
const FRAME_BYTES: usize =
    (SIGINFO_BYTES + UC_SAVED + core::mem::size_of::<arch::Context>()).next_multiple_of(16);

/// The return trampoline: the page at the top of a Linux task's window.
pub(crate) fn trampoline_address() -> usize {
    super::program_base(1) + crate::address_space::USER_WINDOW - paging::PAGE_SIZE
}

/// The trampoline's instructions: `rt_sigreturn`'s number into the call
/// register, then the call.
pub(crate) const fn trampoline_code() -> [u32; 2] {
    arch::signal_trampoline()
}

/// Serve one Linux call, with the signal deliveries around it.
pub(crate) fn serve(
    call: CallFrame,
    frame: &mut arch::Context,
    native: NativeServe,
) -> CallOutcome {
    // A task another process killed ends at its next call.  This check has to
    // be here, at the single entry for every Linux call, and not only in
    // `serve_linux`: `rt_sigsuspend` is handled in this module and parks the
    // caller again when no signal is ready, so a task the contest watchdog
    // killed while it waited for a signal would never reach the check in
    // `serve_linux` and would stay parked for the rest of the step.  Ending it
    // here lets the watchdog free a program stuck in `sigsuspend` (LTP's
    // `cgroup_fj_proc`) and let the script move on to the next case.
    if let Some(outcome) = crate::scheduler::end_if_killed(frame) {
        return outcome;
    }
    if !matches!(call.number, l::RT_SIGRETURN | l::RT_SIGSUSPEND) && ready() {
        // The call has not run: the handler runs first and the call after
        // it, as if the signal had arrived just before the call was made.
        arch::set_resume_address(frame, call.resume);
        arch::restart_the_call(frame);
        if let Some(delivered) = deliver(frame) {
            return delivered.outcome();
        }
        arch::set_resume_address(frame, call.resume);
    }
    let outcome = match call.number {
        l::RT_SIGACTION => sigaction(call.arguments),
        l::RT_SIGPROCMASK => sigprocmask(call.arguments),
        l::RT_SIGPENDING => sigpending(call.arguments[0]),
        l::RT_SIGRETURN => return sigreturn(frame),
        l::RT_SIGSUSPEND => return sigsuspend(call, frame),
        l::KILL => kill(call.arguments[0] as isize, call.arguments[1]),
        l::TKILL => send(
            crate::scheduler::SignalTarget::Thread(call.arguments[0] as u32),
            call.arguments[1],
        ),
        l::TGKILL => send(
            crate::scheduler::SignalTarget::Thread(call.arguments[1] as u32),
            call.arguments[2],
        ),
        l::SETITIMER => setitimer(call.arguments),
        l::GETITIMER => getitimer(call.arguments),
        _ => super::linux_abi::serve_linux(call, frame, native),
    };
    if let CallOutcome::Return(value) = outcome
        && ready()
    {
        arch::set_return_value(frame, value);
        arch::set_resume_address(frame, call.resume);
        if let Some(delivered) = deliver(frame) {
            return delivered.outcome();
        }
    }
    outcome
}

/// What a delivery did.
enum Delivered {
    /// The frame now runs the handler.
    Handler,
    /// The process ended, with this outcome for the frame.
    Ended(CallOutcome),
}

impl Delivered {
    fn outcome(self) -> CallOutcome {
        match self {
            Delivered::Handler => CallOutcome::Exit,
            Delivered::Ended(outcome) => outcome,
        }
    }
}

/// Run a pending handler from a tick that interrupted the program, answering
/// whether the task ended, in which case `frame` is another task's now.
pub(crate) fn deliver_at_tick(frame: &mut arch::Context) -> bool {
    if crate::scheduler::current_abi_mode() != abi::AbiMode::Linux || !ready() {
        return false;
    }
    matches!(deliver(frame), Some(Delivered::Ended(_)))
}

/// Whether the running task has a signal to take.
fn ready() -> bool {
    crate::scheduler::with_linux_signals(|state| {
        // Every call starts here: whatever wait the task was in is over.
        state.interrupt_at = 0;
        state.deliverable().is_some()
    })
    .unwrap_or(false)
}

/// Take the next signal and act on it: run its handler, or end the process.
/// `None` when there was nothing to do after all.
fn deliver(frame: &mut arch::Context) -> Option<Delivered> {
    let taken = crate::scheduler::with_linux_signals(ls::SignalState::take).flatten()?;
    match taken.disposition {
        Disposition::Catch if build_frame(frame, &taken) => Some(Delivered::Handler),
        Disposition::Catch => Some(Delivered::Ended(end_process(frame, ls::SIGSEGV))),
        Disposition::Terminate => Some(Delivered::Ended(end_process(frame, taken.signal))),
        Disposition::Ignore => None,
    }
}

/// End every thread of the running process, as signal `signal` does.
fn end_process(frame: &mut arch::Context, signal: usize) -> CallOutcome {
    let status = ls::killed_by(signal);
    if let Some(pid) = crate::scheduler::current_pid() {
        crate::scheduler::kill_process(pid, status);
    }
    crate::scheduler::end_if_killed(frame)
        .unwrap_or_else(|| crate::scheduler::end_current(frame, status))
}

/// Build the handler's frame below the interrupted stack and point `frame`
/// at the handler, answering whether the stack could take it.
fn build_frame(frame: &mut arch::Context, taken: &ls::Taken) -> bool {
    let saved = *frame;
    let sp = arch::stack_pointer(frame);
    let Some(base) = sp.checked_sub(FRAME_BYTES).map(|at| at & !15) else {
        return false;
    };
    let mut bytes = alloc::vec![0u8; FRAME_BYTES];
    // siginfo_t: signo, errno, code (SI_USER), then the sender's pid.
    bytes[0..4].copy_from_slice(&(taken.signal as u32).to_le_bytes());
    bytes[16..20].copy_from_slice(&taken.sender.to_le_bytes());
    let uc = SIGINFO_BYTES;
    // uc_stack.ss_flags: SS_DISABLE.
    bytes[uc + 24..uc + 28].copy_from_slice(&2u32.to_le_bytes());
    bytes[uc + UC_SIGMASK..uc + UC_SIGMASK + 8].copy_from_slice(&taken.restore.to_le_bytes());
    write_mcontext(&mut bytes[uc + UC_MCONTEXT..uc + UC_SAVED], &saved);
    // SAFETY: `arch::Context` is plain registers, and the slice is exactly
    // its size; this is a byte copy of a frame this function owns.
    let raw = unsafe {
        core::slice::from_raw_parts(
            (&saved as *const arch::Context).cast::<u8>(),
            core::mem::size_of::<arch::Context>(),
        )
    };
    bytes[uc + UC_SAVED..uc + UC_SAVED + raw.len()].copy_from_slice(raw);
    if !super::linux_calls::put(base, &bytes) {
        return false;
    }
    let action = taken.action;
    let restorer = if action.flags & ls::SA_RESTORER != 0 && action.restorer != 0 {
        action.restorer
    } else {
        trampoline_address()
    };
    arch::set_argument(frame, 0, taken.signal);
    arch::set_argument(frame, 1, base);
    arch::set_argument(frame, 2, base + uc);
    set_return_register(frame, restorer);
    arch::set_stack_pointer(frame, base);
    arch::set_resume_address(frame, action.handler);
    true
}

/// The interrupted registers, where a handler that reads `uc_mcontext`
/// looks for them.
fn write_mcontext(out: &mut [u8], saved: &arch::Context) {
    arch::write_signal_context(out, saved);
}

/// Take the pc and the general registers from a `uc_mcontext` at
/// `address`, which [`write_mcontext`] laid out and the handler may have
/// changed.
///
/// The caller has admitted the whole frame readable.
fn read_mcontext(address: usize, saved: &mut arch::Context) {
    // SAFETY: inside the frame the caller checked; plain words.
    let word =
        |offset: usize| unsafe { core::ptr::read_unaligned((address + offset) as *const usize) };
    arch::read_signal_context(saved, word);
}

/// Set the register a handler's `ret` returns through.
fn set_return_register(frame: &mut arch::Context, address: usize) {
    arch::set_link_register(frame, address);
}

/// `rt_sigreturn`: put back the registers and the mask the frame at the
/// stack pointer saved.
fn sigreturn(frame: &mut arch::Context) -> CallOutcome {
    let base = arch::stack_pointer(frame);
    let size = core::mem::size_of::<arch::Context>();
    let saved_at = base + SIGINFO_BYTES + UC_SAVED;
    let mask_at = base + SIGINFO_BYTES + UC_SIGMASK;
    if !crate::address_space::user_range(base, FRAME_BYTES, false) {
        return end_process(frame, ls::SIGSEGV);
    }
    // SAFETY: the whole frame was admitted readable above; the copy is of
    // plain register words into a local.
    let (mut saved, mask) = unsafe {
        let mut saved = *frame;
        core::ptr::copy_nonoverlapping(
            saved_at as *const u8,
            (&mut saved as *mut arch::Context).cast::<u8>(),
            size,
        );
        (saved, core::ptr::read_unaligned(mask_at as *const u64))
    };
    // The handler may have changed `uc_mcontext`, and what it wrote there is
    // where the program goes on: musl's cancellation handler moves the pc of
    // a thread caught in a cancellation point to its cancel path.
    read_mcontext(base + SIGINFO_BYTES + UC_MCONTEXT, &mut saved);
    restore_registers(frame, &saved);
    let _ = crate::scheduler::with_linux_signals(|state| state.set_blocked(mask));
    CallOutcome::Exit
}

/// Copy what a program may set from `saved` into `frame`: the general and
/// float registers and the pc, never the privilege word, which stays the
/// kernel's.
fn restore_registers(frame: &mut arch::Context, saved: &arch::Context) {
    arch::restore_program_registers(frame, saved);
}

/// Read a signal set from the program.
fn read_set(address: usize) -> Option<u64> {
    if !crate::address_space::user_range(address, 8, false) {
        return None;
    }
    // SAFETY: eight readable bytes of this task, checked above.
    Some(unsafe { core::ptr::read_unaligned(address as *const u64) })
}

fn efault() -> CallOutcome {
    super::linux_abi::linux_error(l::EFAULT)
}

fn einval() -> CallOutcome {
    super::linux_abi::linux_error(l::EINVAL)
}

/// `rt_sigaction(signal, act, oldact, sigsetsize)`.  The record is the
/// generic one: handler, flags, mask.
fn sigaction(arguments: [usize; 6]) -> CallOutcome {
    let [signal, act, old, ..] = arguments;
    if signal == 0 || signal > SIGNALS {
        return einval();
    }
    let new = if act == 0 {
        None
    } else {
        if signal == ls::SIGKILL || signal == ls::SIGSTOP {
            return einval();
        }
        let (Some(handler), Some(flags), Some(mask)) =
            (read_set(act), read_set(act + 8), read_set(act + 16))
        else {
            return efault();
        };
        Some(ls::Action {
            handler: handler as usize,
            flags: flags as usize,
            restorer: 0,
            mask,
        })
    };
    let Some(previous) = crate::scheduler::with_linux_signals(|state| state.actions[signal - 1])
    else {
        return einval();
    };
    if let Some(action) = new {
        crate::scheduler::share_linux_action(signal, action);
    }
    if old != 0 {
        let mut record = [0u8; 24];
        record[0..8].copy_from_slice(&(previous.handler as u64).to_le_bytes());
        record[8..16].copy_from_slice(&(previous.flags as u64).to_le_bytes());
        record[16..24].copy_from_slice(&previous.mask.to_le_bytes());
        if !super::linux_calls::put(old, &record) {
            return efault();
        }
    }
    CallOutcome::Return(0)
}

/// `rt_sigprocmask(how, set, oldset, sigsetsize)`.
fn sigprocmask(arguments: [usize; 6]) -> CallOutcome {
    const SIG_BLOCK: usize = 0;
    const SIG_UNBLOCK: usize = 1;
    const SIG_SETMASK: usize = 2;
    let [how, set, old, ..] = arguments;
    let change = if set == 0 {
        None
    } else {
        match read_set(set) {
            Some(mask) => Some(mask),
            None => return efault(),
        }
    };
    if change.is_some() && !matches!(how, SIG_BLOCK | SIG_UNBLOCK | SIG_SETMASK) {
        return einval();
    }
    let Some(previous) = crate::scheduler::with_linux_signals(|state| {
        let previous = state.blocked;
        if let Some(mask) = change {
            let next = match how {
                SIG_BLOCK => previous | mask,
                SIG_UNBLOCK => previous & !mask,
                _ => mask,
            };
            state.set_blocked(next);
        }
        previous
    }) else {
        return einval();
    };
    if old != 0 && !super::linux_calls::put(old, &previous.to_le_bytes()) {
        return efault();
    }
    CallOutcome::Return(0)
}

/// `rt_sigpending(set, sigsetsize)`.
fn sigpending(set: usize) -> CallOutcome {
    let pending = crate::scheduler::with_linux_signals(|state| state.pending).unwrap_or(0);
    if !super::linux_calls::put(set, &pending.to_le_bytes()) {
        return efault();
    }
    CallOutcome::Return(0)
}

/// `rt_sigsuspend(mask, sigsetsize)`: wait under `mask` until a handler
/// runs, then answer `EINTR` with the old mask back.
///
/// The wait is a park that re-enters the call when woken, so the mask the
/// program had is kept in the state while the call waits.
fn sigsuspend(call: CallFrame, frame: &mut arch::Context) -> CallOutcome {
    let Some(mask) = read_set(call.arguments[0]) else {
        return efault();
    };
    let ready = crate::scheduler::with_linux_signals(|state| {
        let original = *state.suspended.get_or_insert(state.blocked);
        state.set_blocked(mask);
        let ready = state.deliverable().is_some();
        if ready {
            state.suspended = None;
        } else {
            state.set_blocked(original);
        }
        (ready, original)
    });
    let Some((ready, original)) = ready else {
        return einval();
    };
    if ready {
        // The handler returns to after the call, with `EINTR` as its answer
        // and the program's own mask restored by the frame.
        arch::set_return_value(frame, 0usize.wrapping_sub(l::EINTR));
        arch::set_resume_address(frame, call.resume);
        let taken = crate::scheduler::with_linux_signals(|state| {
            state.set_blocked(mask);
            let taken = state.take();
            state.set_blocked(original);
            taken
        })
        .flatten();
        let Some(mut taken) = taken else {
            return super::linux_abi::linux_error(l::EINTR);
        };
        taken.restore = original;
        return match taken.disposition {
            Disposition::Catch if build_frame(frame, &taken) => {
                let _ = crate::scheduler::with_linux_signals(|state| {
                    let mut blocked = original | taken.action.mask;
                    if taken.action.flags & ls::SA_NODEFER == 0 {
                        blocked |= ls::bit(taken.signal);
                    }
                    state.set_blocked(blocked);
                });
                CallOutcome::Exit
            }
            Disposition::Catch => end_process(frame, ls::SIGSEGV),
            Disposition::Terminate => end_process(frame, taken.signal),
            Disposition::Ignore => super::linux_abi::linux_error(l::EINTR),
        };
    }
    // Park under the suspend mask: a post checks the target's mask.
    let _ = crate::scheduler::with_linux_signals(|state| state.set_blocked(mask));
    crate::scheduler::block(frame);
    let _ = crate::scheduler::with_linux_signals(|state| state.set_blocked(original));
    crate::scheduler::switch_without_saving(frame)
}

/// `kill(pid, signal)`: a process, this process's group, or everyone.
fn kill(target: isize, signal: usize) -> CallOutcome {
    if signal > SIGNALS {
        return einval();
    }
    let Some(me) = crate::scheduler::current_pid() else {
        return einval();
    };
    let pid = match target {
        0 | -1 => me,
        target if target < -1 => target.unsigned_abs() as u32,
        target => target as u32,
    };
    if signal == 0 {
        return if crate::scheduler::process_exists(pid) {
            CallOutcome::Return(0)
        } else {
            super::linux_abi::linux_error(l::ESRCH)
        };
    }
    send(crate::scheduler::SignalTarget::Process(pid), signal)
}

/// Send `signal` to `target` from the running process.
fn send(target: crate::scheduler::SignalTarget, signal: usize) -> CallOutcome {
    if signal > SIGNALS {
        return einval();
    }
    let me = crate::scheduler::current_pid().unwrap_or(0);
    if signal == 0 {
        return CallOutcome::Return(0);
    }
    if crate::scheduler::post_linux_signal(target, signal, me) {
        // SAFETY: the boot's own IPI path; a woken target may be another
        // CPU's to run.
        unsafe { arch::send_ipi_to_others() };
        CallOutcome::Return(0)
    } else {
        super::linux_abi::linux_error(l::ESRCH)
    }
}

/// Monotonic microseconds.
fn now_us() -> u64 {
    crate::time::now(abi::time::CLOCK_MONOTONIC).map_or(0, |now| {
        now.seconds as u64 * 1_000_000 + now.nanoseconds as u64 / 1000
    })
}

/// Write an `itimerval` whose value is what is left of `alarm_at`.
fn put_itimerval(address: usize, alarm_at: u64) -> bool {
    let left = alarm_at.saturating_sub(now_us());
    let left = if alarm_at == 0 { 0 } else { left.max(1) };
    let mut record = [0u8; 32];
    record[16..24].copy_from_slice(&(left / 1_000_000).to_le_bytes());
    record[24..32].copy_from_slice(&(left % 1_000_000).to_le_bytes());
    super::linux_calls::put(address, &record)
}

/// `setitimer(ITIMER_REAL, new, old)`: the alarm, one shot; the interval is
/// not kept.
fn setitimer(arguments: [usize; 6]) -> CallOutcome {
    let [which, new, old, ..] = arguments;
    if which != 0 {
        return einval();
    }
    let value = if new == 0 {
        None
    } else {
        let (Some(seconds), Some(micros)) = (read_set(new + 16), read_set(new + 24)) else {
            return efault();
        };
        Some(seconds.saturating_mul(1_000_000).saturating_add(micros))
    };
    let previous = crate::scheduler::with_linux_signals(|state| {
        let previous = state.alarm_at;
        if let Some(value) = value {
            state.alarm_at = if value == 0 { 0 } else { now_us() + value };
        }
        previous
    })
    .unwrap_or(0);
    if old != 0 && !put_itimerval(old, previous) {
        return efault();
    }
    CallOutcome::Return(0)
}

/// `getitimer(ITIMER_REAL, value)`.
fn getitimer(arguments: [usize; 6]) -> CallOutcome {
    let [which, value, ..] = arguments;
    if which != 0 {
        return einval();
    }
    let alarm_at = crate::scheduler::with_linux_signals(|state| state.alarm_at).unwrap_or(0);
    if !put_itimerval(value, alarm_at) {
        return efault();
    }
    CallOutcome::Return(0)
}

/// Send every `SIGALRM` that is due, from the boot CPU's tick, answering
/// how many were sent.
pub(crate) fn fire_alarms() -> usize {
    match now_us() {
        0 => 0,
        now => crate::scheduler::fire_linux_alarms(now),
    }
}

/// Take a pending signal of `set` off the running task, for `sigtimedwait`.
pub(crate) fn take_waited(set: u64) -> Option<(usize, u32)> {
    crate::scheduler::with_linux_signals(|state| {
        let ready = state.pending & set;
        if ready == 0 {
            return None;
        }
        let signal = ready.trailing_zeros() as usize + 1;
        state.pending &= !ls::bit(signal);
        Some((signal, state.senders[signal - 1]))
    })
    .flatten()
}
