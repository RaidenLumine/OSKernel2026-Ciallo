//! kernel/src/process/clone_request.rs
//!
//! Decide what a Linux `clone` asks for, before any task is created.
//!
//! The contest libc has two callers of `clone`.  `fork` passes `SIGCHLD` and a
//! null child stack and wants an ordinary copy-on-write child.  Its `clone`
//! wrapper passes the same signal with a caller-supplied stack, which the
//! assembly fills with the child function and its argument; the child must
//! resume on that stack.  Everything else, in particular any flag that asks
//! for shared memory or a TLS, is a thread this kernel does not implement and
//! is answered `ENOSYS`.
//!
//! The decision is pure arithmetic so it lives in a host-buildable module and
//! runs in the crate's tests rather than only in a boot.

/// What a Linux `clone` call means to this kernel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloneRequest {
    /// An ordinary fork: no child stack was supplied.
    Fork,
    /// A process clone whose child resumes on this user stack.
    ForkWithStack(usize),
    /// A thread or an unsupported flag combination.
    Unsupported,
}

/// `SIGCHLD`, the exit signal the contest libc puts in a clone's flags.
const SIGCHLD: usize = 17;

/// Classify `clone(flags, stack, ptid, tls, ctid)`.
///
/// Linux puts the termination signal in the low byte and the clone flags in
/// the bits above it.  A process clone carries `SIGCHLD` and no other bit:
/// `CLONE_VM`, `CLONE_THREAD`, `CLONE_SETTLS` and friends share state, which
/// makes a thread rather than a process, and stay unsupported.  The three
/// pointer arguments a thread needs must be null too.
pub(crate) fn classify(
    flags: usize,
    stack: usize,
    ptid: usize,
    tls: usize,
    ctid: usize,
) -> CloneRequest {
    if flags & 0xff != SIGCHLD || flags & !0xff != 0 {
        return CloneRequest::Unsupported;
    }
    if stack == 0 {
        // A plain `fork` passes only the signal and a null stack.  Its libc
        // wrapper does not clear `a2..=a4`, so they hold stale call arguments;
        // they mean nothing without a child stack and must not be inspected.
        CloneRequest::Fork
    } else if ptid != 0 || tls != 0 || ctid != 0 {
        // A `clone` with its own stack and any of the thread pointers is a
        // thread, which this kernel does not implement.
        CloneRequest::Unsupported
    } else {
        CloneRequest::ForkWithStack(stack)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_fork_is_a_fork() {
        assert_eq!(classify(SIGCHLD, 0, 0, 0, 0), CloneRequest::Fork);
        // libc's `fork` wrapper does not clear a2..a4; their stale values must
        // not turn an ordinary fork into an unsupported request.
        assert_eq!(classify(SIGCHLD, 0, 0x10, 0x20, 0x30), CloneRequest::Fork);
    }

    #[test]
    fn a_contest_clone_asks_for_its_stack() {
        // The contest libc passes raw SIGCHLD and a non-null stack top whose
        // low 16 bytes hold the child function and its argument.
        assert_eq!(
            classify(SIGCHLD, 0x8000_0000, 0, 0, 0),
            CloneRequest::ForkWithStack(0x8000_0000)
        );
    }

    #[test]
    fn shared_memory_or_a_tls_is_still_unsupported() {
        // CLONE_VM, CLONE_THREAD, CLONE_SETTLS and friends are not a process;
        // they are the high bits of the flags word, above the signal byte.
        for flags in [
            SIGCHLD | 0x100,
            SIGCHLD | 0x10000,
            SIGCHLD | 0x8_0000,
            SIGCHLD | 0x100 | 0x8_0000,
        ] {
            assert_eq!(classify(flags, 0x1000, 0, 0, 0), CloneRequest::Unsupported);
        }
    }

    #[test]
    fn thread_pointer_arguments_are_unsupported() {
        assert_eq!(
            classify(SIGCHLD, 0x1000, 0x10, 0, 0),
            CloneRequest::Unsupported
        );
        assert_eq!(
            classify(SIGCHLD, 0x1000, 0, 0x10, 0),
            CloneRequest::Unsupported
        );
        assert_eq!(
            classify(SIGCHLD, 0x1000, 0, 0, 0x10),
            CloneRequest::Unsupported
        );
    }

    #[test]
    fn an_unrelated_signal_is_unsupported() {
        assert_eq!(classify(0, 0, 0, 0, 0), CloneRequest::Unsupported);
        assert_eq!(classify(15, 0, 0, 0, 0), CloneRequest::Unsupported);
        assert_eq!(
            classify(SIGCHLD | (15 << 8), 0x1000, 0, 0, 0),
            CloneRequest::Unsupported
        );
    }
}
