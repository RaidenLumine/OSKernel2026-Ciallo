//! apps/service_manager/src/main.rs
//!
//! `service_manager`: starting, stopping and supervising services, as a
//! ring-3 program.
//!
//! ## "Everything is a service"
//!
//! That phrase is a direction rather than a settled design, and this crate is
//! where the question is being asked.  The shape it implies: a service is
//! something with a name, a program behind it, a run state, and a supervision
//! policy (restart on exit, restart on failure, never).  `init` declares them;
//! this program holds them.
//!
//! The alternative the name also admits is narrower: this is a manager of the
//! services in `rc.d`-shaped declarations, and the rest of the system is not
//! modelled as services at all.  Which one this becomes is a decision the
//! process layer will inform, a manager of processes and a manager of
//! services are the same code until something needs a restart policy.
//!
//! ## What is here, today
//!
//! The body a supervisor has, for one service declared in the argument the
//! spawner passed: start it, wait for the announcement every program of this
//! tree makes, answer it, wait for the exit, and decide from the policy
//! whether to start it again.  The policy is bounded -- a service runs at
//! most `RUNS_MAX` times -- because a supervisor with no bound is a loop
//! the machine never leaves, and a bound is what turns "restart on exit"
//! into a fact a boot can watch the whole of.
//!
//! The two decisions the policy makes are pure functions with tests, because
//! they are the part a boot cannot isolate: whether a run's announcement is
//! the one this program supervises, and whether another run is owed.

#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]

#[cfg(target_os = "none")]
use core::panic::PanicInfo;

#[cfg(any(test, target_os = "none"))]
use user_abi::SIGUSR1;
#[cfg(target_os = "none")]
use user_abi::insist;
#[cfg(target_os = "none")]
use user_abi::sys_arg_count;
#[cfg(target_os = "none")]
use user_abi::sys_arg_value;
#[cfg(target_os = "none")]
use user_abi::sys_exit;
#[cfg(target_os = "none")]
use user_abi::sys_send_signal;
#[cfg(target_os = "none")]
use user_abi::sys_spawn_with;
#[cfg(target_os = "none")]
use user_abi::sys_wait_process_of;
#[cfg(target_os = "none")]
use user_abi::sys_wait_signal;
#[cfg(target_os = "none")]
use user_abi::sys_write_debug;

/// How many times one service may run before the manager gives up on it.
///
/// Two, and not one, because a supervisor that never restarts is a waiter,
/// and not thousands, because a service that will not stay up is a service
/// whose restart line fills the log with a policy nobody asked for.  The
/// number is the policy this build declares, and the boot's line for it says
/// so.
#[cfg(any(test, target_os = "none"))]
const RUNS_MAX: usize = 2;

/// The payload a child's announcement carries, and the one the manager
/// answers with.
///
/// Two copies of one convention, here and in the programs that announce: the
/// child says `SH`, the parent answers `ID`, and a record whose words are not
/// these is a delivery this process refuses to count.
#[cfg(any(test, target_os = "none"))]
const ANNOUNCE_PAYLOAD: usize = 0x5348;
#[cfg(target_os = "none")]
const ANSWER_PAYLOAD: usize = 0x4944;

/// Whether a run's announcement is the one this manager supervises.
///
/// The sender has to be the service itself and the payload the announcement's
/// own: a signal from anyone else, or with any other payload, is not the
/// child saying it is up, and answering one of those would release a child
/// that never spoke.
#[cfg(any(test, target_os = "none"))]
fn announced(signal: usize, sender: usize, payload: usize, service: usize) -> bool {
    signal == SIGUSR1 && sender == service && payload == ANNOUNCE_PAYLOAD
}

/// Whether the policy owes the service another run.
///
/// `runs` is how many have finished.  The answer is the run number to start,
/// or `None` when the bound is reached and the manager's job is to say so
/// rather than to keep a failing service cycling.
#[cfg(any(test, target_os = "none"))]
fn next_run(runs: usize) -> Option<usize> {
    if runs < RUNS_MAX {
        Some(runs + 1)
    } else {
        None
    }
}

/// The program's entry, named by the linker script the image builds with.
#[cfg(target_os = "none")]
#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    // The service is the argument the spawner passed, which is how `init`
    // declares what this program holds.  A manager started with nothing has
    // nothing to supervise, and saying so is the answer rather than guessing
    // a path.
    if insist(sys_arg_count()) == 0 {
        sys_write_debug(b"service_manager: started with no service to hold\n");
        sys_exit(1);
    }
    let mut declared = [0u8; 64];
    let written = insist(sys_arg_value(&mut declared));
    let service = &declared[..written.min(declared.len())];

    let mut runs = 0usize;
    let mut status = 0usize;
    while let Some(run) = next_run(runs) {
        // The service path is NUL-terminated for the spawn call, which the
        // argument's own copy does not carry: the kernel's `ArgValue` answers
        // the bytes and writes the terminator separately.
        let mut path = [0u8; 64];
        path[..service.len()].copy_from_slice(service);
        let started = insist(sys_spawn_with(path.as_ptr() as usize, 0));
        report(b"service_manager: started ", service, started);

        // The announcement, and the answer it is waiting for.  A child that
        // announced and was never answered spins for ever, which is why the
        // verification is not optional: a record that is not this child's
        // announcement is one this manager refuses to answer, and the boot
        // ends rather than releasing a child that did not speak.
        let mut record = [0u8; 24];
        insist(sys_wait_signal(&mut record));
        let (signal, sender, payload) = user_abi::signal_words(&record);
        if !announced(signal, sender, payload, started) {
            sys_write_debug(b"service_manager: a signal that was not the announcement\n");
            sys_exit(2);
        }
        insist(sys_send_signal(started, SIGUSR1, ANSWER_PAYLOAD));

        // The exit, which is the fact the policy decides on.
        status = insist(sys_wait_process_of(started));
        runs += 1;
        report_exit(status, runs);
    }

    sys_write_debug(b"service_manager: the policy's bound is reached, giving up\n");
    sys_exit(0);
}

/// One line for a start: what was started, and as what.
#[cfg(target_os = "none")]
fn report(what: &[u8], service: &[u8], pid: usize) {
    sys_write_debug(what);
    sys_write_debug(service);
    sys_write_debug(b" as pid ");
    write_number(pid);
    sys_write_debug(b"\n");
}

/// One line for an exit: the status, and how many runs are done.
#[cfg(target_os = "none")]
fn report_exit(status: usize, runs: usize) {
    sys_write_debug(b"service_manager: the service exited with status ");
    write_number(status);
    sys_write_debug(b", ");
    write_number(runs);
    sys_write_debug(b" run(s) done\n");
    if let Some(run) = next_run(runs) {
        sys_write_debug(b"service_manager: the policy owes it another run, ");
        write_number(run);
        sys_write_debug(b" of ");
        write_number(RUNS_MAX);
        sys_write_debug(b"\n");
    }
}

/// One number as decimal, into the kernel's own log.
#[cfg(target_os = "none")]
fn write_number(mut value: usize) {
    let mut digits = [0u8; 20];
    let mut filled = 0usize;
    loop {
        digits[filled] = b'0' + (value % 10) as u8;
        filled += 1;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    let mut text = [0u8; 20];
    for (index, digit) in digits[..filled].iter().rev().enumerate() {
        text[index] = *digit;
    }
    sys_write_debug(&text[..filled]);
}

/// What a panic does in a program with no unwinder: stop.
///
/// There is nowhere to unwind to and, on a program that has not yet made a
/// syscall, no console guaranteed to be its own.  Stopping leaves the machine
/// in a state a debugger can read, which is the honest answer.
#[cfg(target_os = "none")]
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {
        // As above: portable, because this crate is built for three machines.
        core::hint::spin_loop();
    }
}

/// The host build, which is a typecheck and nothing else.
#[cfg(not(target_os = "none"))]
fn main() {}

#[cfg(test)]
mod tests {
    use super::RUNS_MAX;
    use super::announced;
    use super::next_run;

    /// An announcement is the service's own `SIGUSR1` with the payload the
    /// convention carries, and anything else is not one.
    ///
    /// A manager that answered a stranger's signal would release a child that
    /// never spoke, and a child that never speaks spins for ever; the check
    /// is what keeps the two apart.
    #[test]
    fn an_announcement_is_the_service_s_own_signal() {
        assert!(announced(user_abi::SIGUSR1, 7, 0x5348, 7));
        assert!(
            !announced(user_abi::SIGUSR1, 8, 0x5348, 7),
            "a stranger's sender"
        );
        assert!(
            !announced(user_abi::SIGUSR1, 7, 0x4944, 7),
            "the answer's own payload"
        );
        assert!(
            !announced(9, 7, 0x5348, 7),
            "a signal that is not the user's"
        );
    }

    /// The policy owes a run while the bound is not reached, and then says so
    /// by answering nothing.
    #[test]
    fn the_policy_ows_a_run_until_the_bound() {
        assert_eq!(next_run(0), Some(1));
        assert_eq!(next_run(RUNS_MAX - 1), Some(RUNS_MAX));
        assert_eq!(next_run(RUNS_MAX), None);
    }
}
