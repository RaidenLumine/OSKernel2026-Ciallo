//! abi/src/linux.rs
//!
//! The Linux riscv64 syscall numbers and errno values the contest's
//! precompiled test programs use, kept next to the native ABI so the two
//! contracts can be compared in one place.
//!
//! ## Why this lives in `abi` and not the kernel
//!
//! These are wire facts: a program built by `riscv64-linux-musl-gcc` carries
//! `write = 64` in `a7`, and a kernel that answers `write = 6` has misread it.
//! The crate that already owns the native numbers and the native error codes
//! is the only place a translation can name both ends without depending on a
//! subsystem.  This module adds no dependency: it is numbers and a pure
//! function, which is what `abi`'s rule permits.
//!
//! ## What is and is not here
//!
//! This is the mapping data, not the translation.  Reshaping an argument,
//! validating a user pointer and writing a result into `a0` need the task's
//! address space and belong in the kernel.  What lives here answers two
//! questions without a kernel: which native number a Linux number names, and
//! which Linux errno a native error becomes.

use crate::error::Error;
use crate::number::SyscallNumber;

/// Which syscall ABI a running task's calls are written against.
///
/// A native task speaks the numbers and error codes in this crate's own
/// tables.  A Linux task speaks the riscv64 Linux numbers translated by this
/// module; the trap path is shared and only the interpretation of `a7` differs.
/// The mode travels with the task rather than living in a global because two
/// processes of different ABIs may run in one boot, and a flag outside the
/// task would translate the wrong call after a context switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbiMode {
    /// This task's calls use Protofire's own numbering.
    Native,
    /// This task's calls use Linux riscv64 numbering and errno.
    Linux,
}

/// The Linux riscv64 syscall number for `read(fd, buf, count)`.
pub const READ: usize = 63;
/// The Linux riscv64 syscall number for `write(fd, buf, count)`.
pub const WRITE: usize = 64;
/// The Linux riscv64 syscall number for `openat(dirfd, path, flags, mode)`.
pub const OPENAT: usize = 56;
/// The Linux riscv64 syscall number for `close(fd)`.
pub const CLOSE: usize = 57;
/// The Linux riscv64 syscall number for `brk(addr)`.
pub const BRK: usize = 214;
/// The Linux riscv64 syscall number for `munmap(addr, length)`.
pub const MUNMAP: usize = 215;
/// The Linux riscv64 syscall number for `mmap(addr, length, prot, flags, fd,
/// off)`.
pub const MMAP: usize = 222;
/// The Linux riscv64 syscall number for `exit(status)`.
pub const EXIT: usize = 93;
/// The Linux riscv64 syscall number for `exit_group(status)`.
pub const EXIT_GROUP: usize = 94;
/// The Linux riscv64 syscall number for `sched_yield()`.
pub const SCHED_YIELD: usize = 124;
/// The Linux riscv64 syscall number for `nanosleep(ts, rem)`.
pub const NANOSLEEP: usize = 101;
/// The Linux riscv64 syscall number for `getpid()`.
pub const GETPID: usize = 172;
/// The Linux riscv64 syscall number for `getppid()`.
pub const GETPPID: usize = 173;
/// The Linux riscv64 syscall number for `wait4(pid, status, options, rusage)`.
///
/// 260 in the generic syscall table; 261 is `waitid`, which has a different
/// argument shape and answer.  Pinned in the tests below because the two are
/// one apart and an x86_64 table would give a different answer.
pub const WAIT4: usize = 260;
/// The Linux riscv64 syscall number for `clone(flags, stack, ...)`.
pub const CLONE: usize = 220;
/// The Linux riscv64 syscall number for `futex(uaddr, op, val, timeout)`.
pub const FUTEX: usize = 98;
/// The Linux riscv64 syscall number for `gettimeofday(tv, tz)`.
pub const GETTIMEOFDAY: usize = 169;
/// The Linux riscv64 syscall number for `fstat(fd, statbuf)`.
pub const FSTAT: usize = 80;
/// The Linux riscv64 syscall number for `dup(oldfd)`.
pub const DUP: usize = 23;
/// The Linux riscv64 syscall number for `dup2(oldfd, newfd)`.
pub const DUP2: usize = 24;
/// The Linux riscv64 syscall number for `chdir(path)`.
pub const CHDIR: usize = 49;
/// The Linux riscv64 syscall number for `getcwd(buf, size)`.
pub const GETCWD: usize = 17;
/// The Linux riscv64 syscall number for `lseek(fd, offset, whence)`.
pub const LSEEK: usize = 62;
/// The Linux riscv64 syscall number for `pipe2(pipefd, flags)`.
pub const PIPE2: usize = 59;
/// The Linux riscv64 syscall number for `getdents64(fd, buf, count)`.
pub const GETDENTS64: usize = 61;
/// The Linux riscv64 syscall number for `mkdirat(dirfd, path, mode)`.
pub const MKDIRAT: usize = 34;
/// The Linux riscv64 syscall number for `unlinkat(dirfd, path, flags)`.
pub const UNLINKAT: usize = 35;
/// The Linux riscv64 syscall number for `umount2(target, flags)`.
pub const UMOUNT2: usize = 39;
/// The Linux riscv64 syscall number for `mount(source, target, fstype, flags,
/// data)`.
pub const MOUNT: usize = 40;
/// The Linux riscv64 syscall number for `newfstatat(dirfd, path, buf, flags)`.
pub const NEWFSTATAT: usize = 79;
/// The Linux syscall number for `statx(dirfd, path, flags, mask, buf)`.
///
/// The same slot on riscv64 and loongarch64.  On loongarch64 it is the **only**
/// stat call: that port dropped `fstat` and `newfstatat`, so a libc's `fstat`
/// arrives here with an empty path.
pub const STATX: usize = 291;
/// `AT_EMPTY_PATH`: an empty path names the descriptor itself.
pub const AT_EMPTY_PATH: usize = 0x1000;
/// The Linux riscv64 syscall number for `times(buf)`.
pub const TIMES: usize = 153;
/// The Linux riscv64 syscall number for `uname(buf)`.
pub const UNAME: usize = 160;
/// The Linux riscv64 syscall number for `execve(path, argv, envp)`.
pub const EXECVE: usize = 221;

// The errno values a Linux program decodes.  The source is the generic Linux
// errno table, which riscv64 shares; the handful the basic contest points
// branch on are pinned by tests below so a transcription error is a red gate.
/// Linux `EINVAL`: an argument this kernel cannot accept.
pub const EINVAL: usize = 22;
/// Linux `ENOENT`: a path or object that does not exist.
pub const ENOENT: usize = 2;
/// Linux `EEXIST`: an object that already exists.
pub const EEXIST: usize = 17;
/// Linux `EACCES`: permission refused.
pub const EACCES: usize = 13;
/// Linux `ENOMEM`: no memory for the operation.
pub const ENOMEM: usize = 12;
/// Linux `ENOSYS`: the call is not implemented.
pub const ENOSYS: usize = 38;
/// Linux `EAGAIN`: the condition is not true yet.
pub const EAGAIN: usize = 11;
/// Linux `EIO`: the catch-all for an error with no closer Linux name.
pub const EIO: usize = 5;
/// Linux `EFAULT`: a pointer the kernel cannot read or write.
pub const EFAULT: usize = 14;
/// Linux `ECHILD`: no child process matches the wait.
pub const ECHILD: usize = 10;

/// Translate a native error into the Linux errno a translated call reports.
///
/// The mapping is deliberately total: an unmapped native error becomes `EIO`
/// rather than a native wire code, because a Linux program decodes the result
/// word as a negative errno and a native code would be a number it has no name
/// for.  `ENOSYS` covers both "not implemented" and "unsupported", the two
/// native answers a Linux program treats the same way.
pub const fn errno(error: Error) -> usize {
    match error {
        Error::InvalidArgument => EINVAL,
        Error::NotFound => ENOENT,
        Error::AlreadyExists => EEXIST,
        Error::PermissionDenied => EACCES,
        Error::OutOfMemory => ENOMEM,
        Error::WouldBlock => EAGAIN,
        Error::NotImplemented | Error::Unsupported => ENOSYS,
        Error::DeviceError
        | Error::Busy
        | Error::TimedOut
        | Error::InternalError
        | Error::InvalidCredential
        | Error::ConnectionReset
        | Error::NoSpace => EIO,
    }
}

/// Which native syscall a Linux number names, when a handler can serve it.
///
/// `None` is the honest answer for a Linux call this kernel does not serve:
/// the translation layer reports `ENOSYS` for it rather than guessing a native
/// slot whose number happens to collide.  A collision is real here, Linux
/// `write = 64` is native `Pipe`, so the answer must come from this table and
/// never from comparing the raw number against the native enum.
pub const fn native_number(linux: usize) -> Option<SyscallNumber> {
    match linux {
        READ => Some(SyscallNumber::Read),
        WRITE => Some(SyscallNumber::Write),
        OPENAT => Some(SyscallNumber::OpenAt),
        CLOSE => Some(SyscallNumber::Close),
        BRK => Some(SyscallNumber::Brk),
        MUNMAP => Some(SyscallNumber::Munmap),
        MMAP => Some(SyscallNumber::Mmap),
        EXIT | EXIT_GROUP => Some(SyscallNumber::Exit),
        SCHED_YIELD => Some(SyscallNumber::Yield),
        NANOSLEEP => Some(SyscallNumber::Sleep),
        GETPID => Some(SyscallNumber::GetPid),
        GETPPID => Some(SyscallNumber::GetPpid),
        WAIT4 => Some(SyscallNumber::WaitProcessOf),
        // A directory listing is a descriptor-shaped native call.  Linux
        // `getdents64(fd, buf, count)` has to move the buffer one slot right;
        // the reshape lives in the translation layer.
        GETDENTS64 => Some(SyscallNumber::ReadDirFd),
        // Both `*at` calls already put the anchor in a0 and the path in a1,
        // but the native handlers require the later words to be zero, while
        // Linux passes a mode or a flags word in a2.
        MKDIRAT => Some(SyscallNumber::CreateDirAt),
        UNLINKAT => Some(SyscallNumber::RemovePathAt),
        NEWFSTATAT => Some(SyscallNumber::StatAt),
        // `getcwd(buf, size)` is the native `CurrentDir(buffer, length)`.
        GETCWD => Some(SyscallNumber::CurrentDir),
        // The native `Pipe` answers two packed descriptors; Linux writes them
        // into an array and answers zero.  The layer handles those itself.
        PIPE2 => Some(SyscallNumber::Pipe),
        FUTEX => Some(SyscallNumber::Futex),
        GETTIMEOFDAY => Some(SyscallNumber::GetTimeOfDay),
        FSTAT => Some(SyscallNumber::StatFd),
        DUP => Some(SyscallNumber::Dup),
        DUP2 => Some(SyscallNumber::Dup2),
        // Linux `chdir(path)` is NUL-terminated and has no length word, so it
        // cannot be a reshape of native `SetCurrentDir(address, length)`.  The
        // translation layer reads the length and builds that call itself.
        LSEEK => Some(SyscallNumber::Seek),
        // Linux `execve(path, argv, envp)` replaces the current task.  It is
        // answered in the translation layer so the relative path is resolved
        // against this task's directory before the loader sees it.
        EXECVE => Some(SyscallNumber::ExecProcess),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The numbers a contest program actually carries, pinned so a typo in
    /// the table above is a failing test rather than a program calling the
    /// wrong native handler.
    #[test]
    fn linux_numbers_are_pinned() {
        assert_eq!(READ, 63);
        assert_eq!(WRITE, 64);
        assert_eq!(OPENAT, 56);
        assert_eq!(BRK, 214);
        assert_eq!(MMAP, 222);
        assert_eq!(EXIT, 93);
        assert_eq!(SCHED_YIELD, 124);
        assert_eq!(GETPID, 172);
        assert_eq!(CLONE, 220);
        // 260 is wait4; 261 is waitid, whose arguments are not wait4's.
        assert_eq!(WAIT4, 260);
        assert_eq!(GETCWD, 17);
        assert_eq!(PIPE2, 59);
        assert_eq!(GETDENTS64, 61);
        assert_eq!(MKDIRAT, 34);
        assert_eq!(UNLINKAT, 35);
        assert_eq!(UMOUNT2, 39);
        assert_eq!(MOUNT, 40);
        assert_eq!(NEWFSTATAT, 79);
        assert_eq!(TIMES, 153);
        assert_eq!(UNAME, 160);
        // 221 in the generic table; execve, not the x86_64-only execveat.
        assert_eq!(EXECVE, 221);
    }

    /// Every basic-point call the native ABI can serve in a reshaped frame
    /// has to resolve; an unlisted number answers `ENOSYS` for the whole group.
    #[test]
    fn contest_basic_numbers_resolve() {
        assert_eq!(native_number(GETCWD), Some(SyscallNumber::CurrentDir));
        assert_eq!(native_number(GETDENTS64), Some(SyscallNumber::ReadDirFd));
        assert_eq!(native_number(MKDIRAT), Some(SyscallNumber::CreateDirAt));
        assert_eq!(native_number(UNLINKAT), Some(SyscallNumber::RemovePathAt));
        assert_eq!(native_number(NEWFSTATAT), Some(SyscallNumber::StatAt));
        assert_eq!(native_number(PIPE2), Some(SyscallNumber::Pipe));
        // `chdir` has no native twin: its length has to be measured first.
        assert_eq!(native_number(CHDIR), None);
        // `execve` maps to native ExecProcess; the translation layer resolves
        // its relative path against the task's directory first.
        assert_eq!(native_number(EXECVE), Some(SyscallNumber::ExecProcess));
        // `mount`, `umount2`, `uname`, `times` and `statx` have no native
        // shape; the translation layer answers them before the table is
        // consulted.
        assert_eq!(native_number(MOUNT), None);
        assert_eq!(native_number(UMOUNT2), None);
        assert_eq!(native_number(UNAME), None);
        assert_eq!(native_number(TIMES), None);
        assert_eq!(native_number(STATX), None);
    }

    /// A Linux number must never resolve by raw equality to a native slot:
    /// `write` is the clearest witness, 64 is native `Pipe`, not native
    /// `Write`.  The table's answer is the proof the mapping is deliberate.
    #[test]
    fn collisions_resolve_through_the_table() {
        assert_eq!(native_number(WRITE), Some(SyscallNumber::Write));
        assert_ne!(WRITE, SyscallNumber::Write as usize);
        assert_eq!(SyscallNumber::Pipe as usize, 64);
        assert_eq!(native_number(READ), Some(SyscallNumber::Read));
        assert_eq!(native_number(CLOSE), Some(SyscallNumber::Close));
    }

    /// A call with no native handler answers `ENOSYS`, which is what a Linux
    /// program expects from a kernel that does not serve a number.
    #[test]
    fn unmapped_numbers_have_no_native_slot() {
        assert_eq!(native_number(u32::MAX as usize), None);
        assert_eq!(native_number(CLONE), None);
    }

    /// The errnos the basic points branch on are pinned.  `ENOENT` is the one
    /// that coincides with the native wire code, which is a reason to pin it
    /// rather than to rely on the coincidence.
    #[test]
    fn errnos_are_pinned() {
        assert_eq!(errno(Error::InvalidArgument), 22);
        assert_eq!(errno(Error::NotFound), 2);
        assert_eq!(errno(Error::PermissionDenied), 13);
        assert_eq!(errno(Error::OutOfMemory), 12);
        assert_eq!(errno(Error::AlreadyExists), 17);
        assert_eq!(errno(Error::NotImplemented), 38);
        assert_eq!(errno(Error::Unsupported), 38);
        assert_eq!(errno(Error::WouldBlock), 11);
        assert_eq!(errno(Error::NoSpace), EIO);
    }
}
