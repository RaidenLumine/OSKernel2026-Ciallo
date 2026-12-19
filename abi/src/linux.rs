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
/// The Linux riscv64 syscall number for `settimeofday(tv, tz)`.
pub const SETTIMEOFDAY: usize = 170;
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

// The calls busybox and the libc tests make that the first translation did
// not.  Numbers from the generic Linux table, which riscv64 and loongarch64
// both use.
/// Linux `fcntl(fd, cmd, arg)`.
pub const FCNTL: usize = 25;
/// Linux `ioctl(fd, request, arg)`.
pub const IOCTL: usize = 29;
/// Linux `symlinkat(target, dirfd, path)`.
pub const SYMLINKAT: usize = 36;
/// Linux `linkat(olddirfd, old, newdirfd, new, flags)`.
pub const LINKAT: usize = 37;
/// Linux `renameat(olddirfd, old, newdirfd, new)`.
pub const RENAMEAT: usize = 38;
/// Linux `statfs(path, buf)`.
pub const STATFS: usize = 43;
/// Linux `fstatfs(fd, buf)`.
pub const FSTATFS: usize = 44;
/// Linux `ftruncate(fd, length)`.
pub const FTRUNCATE: usize = 46;
/// Linux `faccessat(dirfd, path, mode)`.
pub const FACCESSAT: usize = 48;
/// Linux `fchdir(fd)`.
pub const FCHDIR: usize = 50;
/// Linux `fchmod(fd, mode)`.
pub const FCHMOD: usize = 52;
/// Linux `fchmodat(dirfd, path, mode)`.
pub const FCHMODAT: usize = 53;
/// Linux `fchownat(dirfd, path, uid, gid, flags)`.
pub const FCHOWNAT: usize = 54;
/// Linux `fchown(fd, uid, gid)`.
pub const FCHOWN: usize = 55;
/// Linux `readv(fd, iov, count)`.
pub const READV: usize = 65;
/// Linux `writev(fd, iov, count)`.
pub const WRITEV: usize = 66;
/// Linux `pread64(fd, buf, count, offset)`.
pub const PREAD64: usize = 67;
/// Linux `pwrite64(fd, buf, count, offset)`.
pub const PWRITE64: usize = 68;
/// Linux `sendfile(out, in, offset, count)`.
pub const SENDFILE: usize = 71;
/// Linux `pselect6(nfds, read, write, except, timeout, sigmask)`.
pub const PSELECT6: usize = 72;
/// Linux `ppoll(fds, nfds, timeout, sigmask)`.
pub const PPOLL: usize = 73;
/// Linux `rt_sigtimedwait`.
pub const RT_SIGTIMEDWAIT: usize = 137;
/// Linux `readlinkat(dirfd, path, buf, size)`.
pub const READLINKAT: usize = 78;
/// Linux `sync()`.
pub const SYNC: usize = 81;
/// Linux `fsync(fd)`.
pub const FSYNC: usize = 82;
/// Linux `fdatasync(fd)`.
pub const FDATASYNC: usize = 83;
/// Linux `utimensat(dirfd, path, times, flags)`.
pub const UTIMENSAT: usize = 88;
/// Linux `set_tid_address(tidptr)`.
pub const SET_TID_ADDRESS: usize = 96;
/// Linux `set_robust_list(head, len)`.
pub const SET_ROBUST_LIST: usize = 99;
pub const GET_ROBUST_LIST: usize = 100;
/// Linux `clock_settime(clock, tp)`.
pub const CLOCK_SETTIME: usize = 112;
/// Linux `clock_gettime(clock, ts)`.
pub const CLOCK_GETTIME: usize = 113;
/// Linux `clock_getres(clock, ts)`.
pub const CLOCK_GETRES: usize = 114;
/// Linux `clock_nanosleep(clock, flags, request, remain)`.
pub const CLOCK_NANOSLEEP: usize = 115;
/// Linux `syslog(type, buf, len)`.
pub const SYSLOG: usize = 116;
/// Linux `sched_getaffinity(pid, size, mask)`.
pub const SCHED_GETAFFINITY: usize = 123;
/// Linux `sched_setparam(pid, param)`.
pub const SCHED_SETPARAM: usize = 118;
/// Linux `sched_setscheduler(pid, policy, param)`.
pub const SCHED_SETSCHEDULER: usize = 119;
/// Linux `sched_getscheduler(pid)`.
pub const SCHED_GETSCHEDULER: usize = 120;
/// Linux `sched_getparam(pid, param)`.
pub const SCHED_GETPARAM: usize = 121;
/// Linux `sched_setaffinity(pid, size, mask)`.
pub const SCHED_SETAFFINITY: usize = 122;
/// Linux `sched_get_priority_max(policy)`.
pub const SCHED_GET_PRIORITY_MAX: usize = 125;
/// Linux `sched_get_priority_min(policy)`.
pub const SCHED_GET_PRIORITY_MIN: usize = 126;
/// Linux `adjtimex(buffer)`.
pub const ADJTIMEX: usize = 171;
/// Linux `capget(header, data)`.
pub const CAPGET: usize = 90;
/// Linux `capset(header, data)`.
pub const CAPSET: usize = 91;
/// Linux `mlock(address, length)`.
pub const MLOCK: usize = 228;
/// Linux `munlock(address, length)`.
pub const MUNLOCK: usize = 229;
/// Linux `mlockall(flags)`.
pub const MLOCKALL: usize = 230;
/// Linux `munlockall()`.
pub const MUNLOCKALL: usize = 231;
/// Linux `mlock2(address, length, flags)`.
pub const MLOCK2: usize = 284;
/// `shmget(key, size, shmflg)`.
pub const SHMGET: usize = 194;
/// `shmctl(shmid, cmd, buf)`.
pub const SHMCTL: usize = 195;
/// `shmat(shmid, shmaddr, shmflg)`.
pub const SHMAT: usize = 196;
/// `shmdt(shmaddr)`.
pub const SHMDT: usize = 197;
/// Linux `kill(pid, sig)`.
pub const KILL: usize = 129;
/// Linux `tkill(tid, sig)`.
pub const TKILL: usize = 130;
/// Linux `tgkill(tgid, tid, sig)`.
pub const TGKILL: usize = 131;
/// Linux `sigaltstack(ss, old)`.
pub const SIGALTSTACK: usize = 132;
/// Linux `rt_sigsuspend(mask, size)`.
pub const RT_SIGSUSPEND: usize = 133;
/// Linux `rt_sigaction(sig, act, old, size)`.
pub const RT_SIGACTION: usize = 134;
/// Linux `rt_sigprocmask(how, set, old, size)`.
pub const RT_SIGPROCMASK: usize = 135;
/// Linux `rt_sigpending(set, size)`.
pub const RT_SIGPENDING: usize = 136;
/// Linux `rt_sigreturn()`.
pub const RT_SIGRETURN: usize = 139;
/// Linux `getitimer(which, value)`.
pub const GETITIMER: usize = 102;
/// Linux `setitimer(which, new, old)`.
pub const SETITIMER: usize = 103;
/// Linux `setgid(gid)`.
pub const SETGID: usize = 144;
/// Linux `setuid(uid)`.
pub const SETUID: usize = 146;
/// Linux `setresuid(r, e, s)`.
pub const SETRESUID: usize = 147;
/// Linux `getresuid(r, e, s)`.
pub const GETRESUID: usize = 148;
/// Linux `setresgid(r, e, s)`.
pub const SETRESGID: usize = 149;
/// Linux `getresgid(r, e, s)`.
pub const GETRESGID: usize = 150;
/// Linux `setpgid(pid, pgid)`.
pub const SETPGID: usize = 154;
/// Linux `getpgid(pid)`.
pub const GETPGID: usize = 155;
/// Linux `getsid(pid)`.
pub const GETSID: usize = 156;
/// Linux `setsid()`.
pub const SETSID: usize = 157;
/// Linux `getgroups(size, list)`.
pub const GETGROUPS: usize = 158;
/// Linux `getrlimit(resource, rlim)`.
pub const GETRLIMIT: usize = 163;
/// Linux `setrlimit(resource, rlim)`.
pub const SETRLIMIT: usize = 164;
/// Linux `getrusage(who, usage)`.
pub const GETRUSAGE: usize = 165;
/// Linux `umask(mask)`.
pub const UMASK: usize = 166;
/// Linux `prctl(option, ...)`.
pub const PRCTL: usize = 167;
/// Linux `getuid()`.
pub const GETUID: usize = 174;
/// Linux `geteuid()`.
pub const GETEUID: usize = 175;
/// Linux `getgid()`.
pub const GETGID: usize = 176;
/// Linux `getegid()`.
pub const GETEGID: usize = 177;
/// Linux `gettid()`.
pub const GETTID: usize = 178;
/// Linux `sysinfo(info)`.
pub const SYSINFO: usize = 179;
/// Linux `mprotect(addr, len, prot)`.
pub const MPROTECT: usize = 226;
/// Linux `msync(addr, len, flags)`.
pub const MSYNC: usize = 227;
/// Linux `madvise(addr, len, advice)`.
pub const MADVISE: usize = 233;
/// Linux `prlimit64(pid, resource, new, old)`.
pub const PRLIMIT64: usize = 261;
/// Linux `renameat2(olddirfd, old, newdirfd, new, flags)`.
pub const RENAMEAT2: usize = 276;
/// Linux `getrandom(buf, len, flags)`.
pub const GETRANDOM: usize = 278;
/// Linux `socket(domain, type, protocol)`.
pub const SOCKET: usize = 198;
/// Linux `socketpair(domain, type, protocol, sv)`.
pub const SOCKETPAIR: usize = 199;
/// Linux `bind(fd, addr, len)`.
pub const BIND: usize = 200;
/// Linux `listen(fd, backlog)`.
pub const LISTEN: usize = 201;
/// Linux `accept(fd, addr, len)`.
pub const ACCEPT: usize = 202;
/// Linux `connect(fd, addr, len)`.
pub const CONNECT: usize = 203;
/// Linux `getsockname(fd, addr, len)`.
pub const GETSOCKNAME: usize = 204;
/// Linux `getpeername(fd, addr, len)`.
pub const GETPEERNAME: usize = 205;
/// Linux `sendto(fd, buf, len, flags, addr, alen)`.
pub const SENDTO: usize = 206;
/// Linux `recvfrom(fd, buf, len, flags, addr, alen)`.
pub const RECVFROM: usize = 207;
/// Linux `setsockopt(fd, level, name, value, len)`.
pub const SETSOCKOPT: usize = 208;
/// Linux `getsockopt(fd, level, name, value, len)`.
pub const GETSOCKOPT: usize = 209;
/// Linux `shutdown(fd, how)`.
pub const SHUTDOWN: usize = 210;
/// Linux `sendmsg(fd, msg, flags)`.
pub const SENDMSG: usize = 211;
/// Linux `recvmsg(fd, msg, flags)`.
pub const RECVMSG: usize = 212;
/// Linux `accept4(fd, addr, len, flags)`.
pub const ACCEPT4: usize = 242;
/// Linux `membarrier(cmd, flags)`.
pub const MEMBARRIER: usize = 283;
/// Linux `faccessat2(dirfd, path, mode, flags)`.
pub const FACCESSAT2: usize = 439;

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
/// Linux `ETIMEDOUT`: the wait's deadline passed.
pub const ETIMEDOUT: usize = 110;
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
/// Linux `EMFILE`: the process has no free descriptor.
pub const EMFILE: usize = 24;
/// Linux `ENOEXEC`: the file is not an executable format, which tells a
/// shell to run it as a script itself.
pub const ENOEXEC: usize = 8;
/// Linux `EPERM`: an operation the caller may not perform.
pub const EPERM: usize = 1;
/// Linux `EXDEV`: a link between two filesystems.
pub const EXDEV: usize = 18;
/// Linux `ESRCH`: no process has that id.
pub const ESRCH: usize = 3;
/// Linux `EINTR`: a signal's handler ran before the call could finish.
pub const EINTR: usize = 4;
/// Linux `EBADF`: a descriptor that is not open.
pub const EBADF: usize = 9;
/// Linux `ENOTTY`: a descriptor that is not a terminal.
pub const ENOTTY: usize = 25;
/// Linux `EPIPE`: a write to a pipe nothing reads any more.
pub const EPIPE: usize = 32;
/// Linux `ERANGE`: a result that does not fit the buffer.
pub const ERANGE: usize = 34;
/// Linux `ENOTDIR`: a path component that is not a directory.
pub const ENOTDIR: usize = 20;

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
