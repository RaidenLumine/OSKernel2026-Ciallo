//! kernel/src/scheduler/linux_signal.rs
//!
//! A Linux task's signal state: the action it installed for each signal,
//! the signals waiting for it, the ones it blocks, and its `alarm`.
//!
//! This is the bookkeeping half.  Building the handler's frame on the
//! program's stack and returning from it is `process::linux_signals`'s,
//! because it needs the trap frame and the program's memory; what is here is
//! plain data the scheduler copies on fork and resets on exec, and the rules
//! that decide what a signal does, which a host can test.

// The host library carries the state in every task but delivers nothing:
// only the kernel build and the tests read these rules.
#![cfg_attr(not(any(test, target_os = "none")), allow(dead_code))]

/// Signals Linux numbers from 1; bit `n - 1` of a set is signal `n`.
pub(crate) const SIGNALS: usize = 64;

/// `SIG_DFL`: the default action.
pub(crate) const SIG_DFL: usize = 0;
/// `SIG_IGN`: discard the signal.
pub(crate) const SIG_IGN: usize = 1;

pub(crate) const SIGKILL: usize = 9;
// Only the kernel build delivers signals; the host tests do not.
#[cfg_attr(not(target_os = "none"), allow(dead_code))]
pub(crate) const SIGSEGV: usize = 11;
pub(crate) const SIGALRM: usize = 14;
pub(crate) const SIGCHLD: usize = 17;
pub(crate) const SIGSTOP: usize = 19;

/// `SA_RESETHAND`: the action returns to the default once delivered.
pub(crate) const SA_RESETHAND: usize = 0x8000_0000;
/// `SA_NODEFER`: the signal is not blocked while its handler runs.
pub(crate) const SA_NODEFER: usize = 0x4000_0000;
/// `SA_RESTORER`: the action names its own return trampoline.
#[cfg_attr(not(target_os = "none"), allow(dead_code))]
pub(crate) const SA_RESTORER: usize = 0x0400_0000;

/// The mark an exit status carries when a signal ended the task, so a
/// `wait4` reports it as `WIFSIGNALED` with the signal's number rather than
/// as an exit code.
pub(crate) const SIGNALED: usize = 0x1_0000;

/// The status a task ended by `signal` exits with.
pub(crate) const fn killed_by(signal: usize) -> usize {
    SIGNALED | (signal & 0x7f)
}

/// One `struct sigaction`, as `rt_sigaction` gives and takes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Action {
    /// The handler's address, or [`SIG_DFL`] or [`SIG_IGN`].
    pub(crate) handler: usize,
    /// `sa_flags`.
    pub(crate) flags: usize,
    /// `sa_restorer`, when the flags name one.
    pub(crate) restorer: usize,
    /// `sa_mask`: what is blocked while the handler runs.
    pub(crate) mask: u64,
}

impl Action {
    const DEFAULT: Action = Action {
        handler: SIG_DFL,
        flags: 0,
        restorer: 0,
        mask: 0,
    };
}

/// What a signal does to a task that does not catch it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Disposition {
    /// Nothing: it is discarded.
    Ignore,
    /// The task's process ends.
    Terminate,
    /// The task runs its handler.
    Catch,
}

/// The bit of a signal set that names `signal`, or zero for one out of range.
pub(crate) const fn bit(signal: usize) -> u64 {
    if signal == 0 || signal > SIGNALS {
        0
    } else {
        1 << (signal - 1)
    }
}

/// Signals a program can neither catch, block nor ignore.
const UNBLOCKABLE: u64 = bit(SIGKILL) | bit(SIGSTOP);

/// What the default action of `signal` is: the ones Linux ignores, and the
/// stop signals, which this kernel has no job control for, are discarded;
/// every other one ends the process.
pub(crate) const fn default_ignores(signal: usize) -> bool {
    // SIGCHLD, SIGCONT, SIGSTOP, SIGTSTP, SIGTTIN, SIGTTOU, SIGURG, SIGWINCH.
    matches!(signal, 17..=23 | 28) && signal != SIGKILL
}

/// A Linux task's signal state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SignalState {
    /// The action for signal `n` is at `n - 1`.
    pub(crate) actions: [Action; SIGNALS],
    /// Signals sent and not delivered yet.
    pub(crate) pending: u64,
    /// Signals the task blocks.
    pub(crate) blocked: u64,
    /// Who sent each pending signal, for the handler's `siginfo`.
    pub(crate) senders: [u32; SIGNALS],
    /// When `alarm` fires, in monotonic microseconds, or zero for never.
    pub(crate) alarm_at: u64,
    /// The mask an `rt_sigsuspend` that is waiting replaced, to put back.
    pub(crate) suspended: Option<u64>,
    /// Where the call the task is waiting in returns to, when a caught
    /// signal may end that wait with `EINTR`, or zero.  A `nanosleep` always
    /// ends so, and musl's cancellation of a sleeping thread reads that
    /// `EINTR` as the moment to act; a socket wait ends so unless the
    /// handler asked for `SA_RESTART`.
    pub(crate) interrupt_at: usize,
}

impl Default for SignalState {
    fn default() -> Self {
        Self {
            actions: [Action::DEFAULT; SIGNALS],
            pending: 0,
            blocked: 0,
            senders: [0; SIGNALS],
            alarm_at: 0,
            suspended: None,
            interrupt_at: 0,
        }
    }
}

impl SignalState {
    /// What a forked child or a new thread starts with: the parent's
    /// actions and mask, nothing pending and no alarm.
    pub(crate) fn inherited(&self) -> Self {
        Self {
            actions: self.actions,
            pending: 0,
            blocked: self.blocked,
            senders: [0; SIGNALS],
            alarm_at: 0,
            suspended: None,
            interrupt_at: 0,
        }
    }

    /// What an `execve` keeps: a handler is code of the old image, so a
    /// caught signal goes back to its default; ignored ones stay ignored,
    /// and the mask and what is pending carry over.
    pub(crate) fn reset_for_exec(&mut self) {
        for action in &mut self.actions {
            if action.handler != SIG_IGN {
                *action = Action::DEFAULT;
            }
        }
    }

    /// What `signal` does to this task now.
    pub(crate) fn disposition(&self, signal: usize) -> Disposition {
        if signal == SIGKILL {
            return Disposition::Terminate;
        }
        let Some(action) = signal
            .checked_sub(1)
            .and_then(|index| self.actions.get(index))
        else {
            return Disposition::Ignore;
        };
        match action.handler {
            SIG_IGN => Disposition::Ignore,
            SIG_DFL if default_ignores(signal) => Disposition::Ignore,
            SIG_DFL => Disposition::Terminate,
            _ => Disposition::Catch,
        }
    }

    /// Set the blocked mask; `SIGKILL` and `SIGSTOP` never are.
    pub(crate) fn set_blocked(&mut self, mask: u64) {
        self.blocked = mask & !UNBLOCKABLE;
    }

    /// The lowest signal that is pending and not blocked.
    pub(crate) fn deliverable(&self) -> Option<usize> {
        let ready = self.pending & !self.blocked;
        (ready != 0).then(|| ready.trailing_zeros() as usize + 1)
    }

    /// Mark `signal` pending, from `sender`.
    pub(crate) fn post(&mut self, signal: usize, sender: u32) {
        self.pending |= bit(signal);
        if let Some(slot) = signal
            .checked_sub(1)
            .and_then(|index| self.senders.get_mut(index))
        {
            *slot = sender;
        }
    }

    /// Take the next deliverable signal off the pending set and decide it,
    /// answering the signal, what it does, the action it runs and the mask
    /// to restore after it.  Discarded signals are skipped.  A caught one
    /// blocks its handler's mask, and itself unless `SA_NODEFER`, from here
    /// until the handler returns.
    pub(crate) fn take(&mut self) -> Option<Taken> {
        loop {
            let signal = self.deliverable()?;
            self.pending &= !bit(signal);
            let sender = self.senders[signal - 1];
            match self.disposition(signal) {
                Disposition::Ignore => continue,
                Disposition::Terminate => {
                    return Some(Taken {
                        signal,
                        sender,
                        disposition: Disposition::Terminate,
                        action: Action::DEFAULT,
                        restore: self.blocked,
                    });
                }
                Disposition::Catch => {
                    let action = self.actions[signal - 1];
                    let restore = self.blocked;
                    let mut blocked = self.blocked | action.mask;
                    if action.flags & SA_NODEFER == 0 {
                        blocked |= bit(signal);
                    }
                    self.set_blocked(blocked);
                    if action.flags & SA_RESETHAND != 0 {
                        self.actions[signal - 1] = Action::DEFAULT;
                    }
                    return Some(Taken {
                        signal,
                        sender,
                        disposition: Disposition::Catch,
                        action,
                        restore,
                    });
                }
            }
        }
    }
}

/// A signal [`SignalState::take`] chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Taken {
    pub(crate) signal: usize,
    pub(crate) sender: u32,
    pub(crate) disposition: Disposition,
    pub(crate) action: Action,
    /// The mask to put back when the handler returns.
    pub(crate) restore: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catching(signal: usize, flags: usize, mask: u64) -> SignalState {
        let mut state = SignalState::default();
        state.actions[signal - 1] = Action {
            handler: 0x1000,
            flags,
            restorer: 0,
            mask,
        };
        state
    }

    #[test]
    fn defaults_end_or_ignore_by_signal() {
        let state = SignalState::default();
        assert_eq!(state.disposition(SIGCHLD), Disposition::Ignore);
        assert_eq!(state.disposition(SIGALRM), Disposition::Terminate);
        assert_eq!(state.disposition(10), Disposition::Terminate);
        assert_eq!(state.disposition(SIGSTOP), Disposition::Ignore);
        assert_eq!(state.disposition(28), Disposition::Ignore);
    }

    #[test]
    fn a_caught_signal_blocks_itself_and_its_mask_until_return() {
        let mut state = catching(10, 0, bit(12));
        state.post(10, 7);
        let taken = state.take().expect("pending and unblocked");
        assert_eq!(
            (taken.signal, taken.sender, taken.disposition),
            (10, 7, Disposition::Catch)
        );
        assert_eq!(taken.restore, 0);
        assert_eq!(state.blocked, bit(10) | bit(12));
        assert_eq!(state.pending, 0);
    }

    #[test]
    fn nodefer_and_resethand_do_what_they_name() {
        let mut state = catching(10, SA_NODEFER | SA_RESETHAND, 0);
        state.post(10, 1);
        let _ = state.take();
        assert_eq!(state.blocked, 0);
        assert_eq!(state.disposition(10), Disposition::Terminate);
    }

    #[test]
    fn a_blocked_signal_waits_and_kill_cannot_be_blocked() {
        let mut state = catching(10, 0, 0);
        state.set_blocked(bit(10) | bit(SIGKILL));
        state.post(10, 1);
        assert_eq!(state.take(), None);
        assert_eq!(state.blocked, bit(10));
        state.set_blocked(0);
        assert_eq!(state.take().map(|taken| taken.signal), Some(10));
    }

    #[test]
    fn ignored_signals_are_discarded_and_exec_keeps_only_them() {
        let mut state = catching(10, 0, 0);
        state.actions[11] = Action {
            handler: SIG_IGN,
            ..state.actions[11]
        };
        state.post(12, 1);
        assert_eq!(state.take(), None);
        state.reset_for_exec();
        assert_eq!(state.disposition(10), Disposition::Terminate);
        assert_eq!(state.disposition(12), Disposition::Ignore);
        assert_eq!(killed_by(9) & 0x7f, 9);
    }

    #[test]
    fn a_child_keeps_actions_and_mask_but_nothing_pending() {
        let mut state = catching(10, 0, 0);
        state.set_blocked(bit(12));
        state.post(10, 1);
        state.alarm_at = 5;
        let child = state.inherited();
        assert_eq!(child.disposition(10), Disposition::Catch);
        assert_eq!(child.blocked, bit(12));
        assert_eq!((child.pending, child.alarm_at), (0, 0));
    }
}
