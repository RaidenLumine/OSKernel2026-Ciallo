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
    /// A thread of the caller's process: `CLONE_VM | CLONE_THREAD`.
    Thread(ThreadClone),
    /// A thread or an unsupported flag combination.
    Unsupported,
}

/// What a thread clone asks for, each pointer present only when its flag
/// says so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ThreadClone {
    /// The new thread's stack pointer.
    pub(crate) stack: usize,
    /// `CLONE_SETTLS`: the new thread's thread pointer.
    pub(crate) tls: Option<usize>,
    /// `CLONE_PARENT_SETTID`: where the parent gets the new id.
    pub(crate) parent_tid: Option<usize>,
    /// `CLONE_CHILD_SETTID`: where the thread gets its own id.
    pub(crate) child_tid: Option<usize>,
    /// `CLONE_CHILD_CLEARTID`: the word the thread's exit zeroes and wakes.
    pub(crate) clear_tid: Option<usize>,
}

/// `SIGCHLD`, the exit signal the contest libc puts in a clone's flags.
const SIGCHLD: usize = 17;
/// `CLONE_VM`: share the address space.
const CLONE_VM: usize = 0x100;
/// `CLONE_VFORK`: the parent waits for the child's exec or exit.
const CLONE_VFORK: usize = 0x4000;
/// `CLONE_THREAD`: the same process.
const CLONE_THREAD: usize = 0x1_0000;
/// `CLONE_SETTLS`.
const CLONE_SETTLS: usize = 0x8_0000;
/// `CLONE_PARENT_SETTID`.
const CLONE_PARENT_SETTID: usize = 0x10_0000;
/// `CLONE_CHILD_CLEARTID`.
const CLONE_CHILD_CLEARTID: usize = 0x20_0000;
/// `CLONE_CHILD_SETTID`.
const CLONE_CHILD_SETTID: usize = 0x100_0000;

/// The flags glibc's `fork` adds to `SIGCHLD`: `CLONE_CHILD_SETTID` and
/// `CLONE_CHILD_CLEARTID`, which ask the kernel to keep the child's thread id
/// in the libc's thread block, and `CLONE_PARENT_SETTID`, its parent-side
/// twin.  None shares anything between the two processes, so a clone that
/// carries only these is still a fork.  The ids are not written: glibc reads
/// its own id back through `gettid` where it needs one.
const FORK_TID_FLAGS: usize = 0x0100_0000 | 0x0020_0000 | 0x0010_0000;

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
    if flags & (CLONE_VM | CLONE_THREAD) == CLONE_VM | CLONE_THREAD {
        // A thread shares everything a libc's `pthread_create` asks to
        // share; the flags that say so need no more than the shared space
        // and process this kernel's threads already have.
        if stack == 0 {
            return CloneRequest::Unsupported;
        }
        let when = |flag: usize, pointer: usize| (flags & flag != 0).then_some(pointer);
        return CloneRequest::Thread(ThreadClone {
            stack,
            tls: when(CLONE_SETTLS, tls),
            parent_tid: when(CLONE_PARENT_SETTID, ptid),
            child_tid: when(CLONE_CHILD_SETTID, ctid),
            clear_tid: when(CLONE_CHILD_CLEARTID, ctid),
        });
    }
    // `CLONE_VM | CLONE_VFORK` without a thread is `vfork` and glibc's
    // `posix_spawn`: a child that borrows the parent's memory until it
    // execs or exits.  A copy serves it, since the parent is suspended until
    // then in Linux and the copy differs only in what the child wrote.
    let borrowed = flags & (CLONE_VM | CLONE_VFORK);
    if flags & 0xff != SIGCHLD || flags & !0xff & !FORK_TID_FLAGS & !borrowed != 0 {
        return CloneRequest::Unsupported;
    }
    if borrowed != 0 {
        // The pointer arguments of a `vfork`-style clone are whatever the
        // libc's wrapper left in them: no flag here asks for them.
        return if stack == 0 {
            CloneRequest::Fork
        } else {
            CloneRequest::ForkWithStack(stack)
        };
    }
    if stack == 0 {
        // A plain `fork` passes only the signal and a null stack.  Its libc
        // wrapper does not clear `a2..=a4`, so they hold stale call arguments;
        // they mean nothing without a child stack and must not be inspected.
        CloneRequest::Fork
    } else {
        // Linux only reads a pointer argument when its flag asks for one.
        // The contest libc's LoongArch `clone` leaves `ctid` set to `1` even
        // though it passes bare `SIGCHLD` and no thread flag; rejecting a
        // nonzero pointer here turned a valid process clone into `ENOSYS`.
        // Shared memory and TLS are already excluded by the flag test above,
        // so these words are stale data and cannot make this a thread.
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
    fn a_glibc_fork_is_a_fork() {
        // glibc's `_Fork`: SIGCHLD | CLONE_CHILD_SETTID | CLONE_CHILD_CLEARTID,
        // a null stack, and the thread block's tid field as `ctid`.
        assert_eq!(
            classify(SIGCHLD | 0x0120_0000, 0, 0, 0, 0x7fff_0000),
            CloneRequest::Fork
        );
    }

    #[test]
    fn a_contest_clone_asks_for_its_stack() {
        // The contest libc passes raw SIGCHLD and a non-null stack top whose
        // low 16 bytes hold the child function and its argument.
        assert_eq!(
            classify(SIGCHLD, 0x8000_0000, 0, 0, 0),
            CloneRequest::ForkWithStack(0x8000_0000)
        );
        // LoongArch's wrapper leaves `ctid` at 1 without setting any flag that
        // names it.  Linux ignores the word, so a process clone must too.
        assert_eq!(
            classify(SIGCHLD, 0x8000_0000, 0, 0, 1),
            CloneRequest::ForkWithStack(0x8000_0000)
        );
    }

    #[test]
    fn shared_memory_or_a_tls_is_still_unsupported() {
        // CLONE_VM, CLONE_THREAD, CLONE_SETTLS and friends are not a process;
        // they are the high bits of the flags word, above the signal byte.
        for flags in [
            SIGCHLD | 0x10000,
            SIGCHLD | 0x8_0000,
            SIGCHLD | 0x100 | 0x8_0000,
        ] {
            assert_eq!(classify(flags, 0x1000, 0, 0, 0), CloneRequest::Unsupported);
        }
    }

    #[test]
    fn a_vfork_clone_is_a_fork() {
        let vfork = SIGCHLD | CLONE_VM | CLONE_VFORK;
        assert_eq!(classify(vfork, 0, 1, 2, 3), CloneRequest::Fork);
        assert_eq!(
            classify(vfork, 0x9000, 1, 2, 3),
            CloneRequest::ForkWithStack(0x9000)
        );
    }

    #[test]
    fn a_pthread_clone_is_a_thread() {
        // glibc's `create_thread` flags, without an exit signal.
        let flags = CLONE_VM
            | 0x200
            | 0x400
            | 0x800
            | CLONE_THREAD
            | 0x4_0000
            | CLONE_SETTLS
            | CLONE_PARENT_SETTID
            | CLONE_CHILD_CLEARTID;
        assert_eq!(
            classify(flags, 0x7000, 0x10, 0x20, 0x30),
            CloneRequest::Thread(ThreadClone {
                stack: 0x7000,
                tls: Some(0x20),
                parent_tid: Some(0x10),
                child_tid: None,
                clear_tid: Some(0x30),
            })
        );
        assert_eq!(
            classify(flags, 0, 0x10, 0x20, 0x30),
            CloneRequest::Unsupported
        );
    }

    #[test]
    fn unflagged_thread_pointer_arguments_are_ignored() {
        // Bare `SIGCHLD` names no pointer argument, so stale values in a2..a4
        // are whatever the libc wrapper left behind, not a thread request.
        for (ptid, tls, ctid) in [(0x10, 0, 0), (0, 0x10, 0), (0, 0, 0x10)] {
            assert_eq!(
                classify(SIGCHLD, 0x1000, ptid, tls, ctid),
                CloneRequest::ForkWithStack(0x1000)
            );
        }
        // A flag that really asks for shared memory or a TLS still wins.
        assert_eq!(
            classify(SIGCHLD | CLONE_SETTLS, 0x1000, 0, 0x10, 0),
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
