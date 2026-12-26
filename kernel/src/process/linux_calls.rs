//! kernel/src/process/linux_calls.rs
//!
//! The Linux calls busybox and the contest's libc tests make beyond the first
//! translation's thirty.
//!
//! [`super::linux_abi`] maps a Linux number onto a native one and reshapes the
//! arguments.  The calls here have no such twin, or only a partial one, and
//! fall in three kinds:
//!
//! * **Identity and bookkeeping a single-user kernel answers truthfully with a
//!   constant**: every process runs as root, has no robust futex list, no
//!   resource limits and no process groups of its own, so `getuid` is 0 and
//!   `set_robust_list` succeeds.
//! * **Calls built from native ones**: `writev` is `write` per segment,
//!   `pread64` is a seek around a read, `fcntl(F_DUPFD_CLOEXEC)` is a dup and a
//!   flag, `renameat` is native `RenameAt`.
//! * **Records filled here**: `clock_gettime`, `sysinfo`, `statfs`,
//!   `getrandom`.
//!
//! Signals are the gap: this kernel's signal model is not Linux's, so
//! `rt_sigaction` and `rt_sigprocmask` record nothing and a `kill` of another
//! process queues a native signal.  A process killing itself with a fatal
//! signal, which is what `abort` does, ends.

use super::linux_abi::NativeServe;
use super::linux_abi::linux_error;
use super::linux_abi::translate_outcome;
use abi::SyscallNumber;
use abi::linux as l;
use arch::CallFrame;
use arch::CallOutcome;

/// Whether `fd` is one of the console placeholders a Linux task starts with,
/// or a copy of one.
///
/// [`crate::syscall::table::reserve_standard_fds`] fills 0, 1 and 2 with a
/// signalfd of empty mask, which nothing else creates.  Asking the table
/// rather than the number is what lets a shell's redirect work: once
/// `dup2(file, 1)` has put a file on 1, a write to 1 goes to the file.
pub(super) fn is_console(pid: u32, fd: usize) -> bool {
    crate::syscall::table::signalfd_mask_at(fd, Some(pid)) == Some(0)
}

/// The mask that marks a `/dev/null` placeholder: a signalfd for the one
/// signal no contest program waits on, which nothing else creates.
const NULL_MASK: u32 = 1 << 31;

/// Whether `fd` is a `/dev/null` placeholder, or a copy of one.
///
/// This kernel has no character devices, and `/dev` is a view of the block
/// devices' facts.  A shell sends output to `/dev/null` with an `O_CREAT`
/// open the read-only view refuses, so the path is answered here: the
/// descriptor reads as empty and takes every write.
pub(super) fn is_null(pid: u32, fd: usize) -> bool {
    crate::syscall::table::signalfd_mask_at(fd, Some(pid)) == Some(NULL_MASK)
}

/// Whether the path at `address` is `/dev/null`.
pub(super) fn names_null(address: usize) -> bool {
    super::linux_abi::linux_path(address).is_some_and(|path| path == "/dev/null")
}

/// The mask that marks a `/dev/zero` placeholder, beside [`NULL_MASK`].
const ZERO_MASK: u32 = 1 << 29;

/// Whether `fd` is a `/dev/zero` placeholder.
pub(super) fn is_zero(pid: u32, fd: usize) -> bool {
    crate::syscall::table::signalfd_mask_at(fd, Some(pid)) == Some(ZERO_MASK)
}

/// Whether the path at `address` names `/dev/zero`.
pub(super) fn names_zero(address: usize) -> bool {
    super::linux_abi::linux_path(address).is_some_and(|path| path == "/dev/zero")
}

/// The mask that marks a `/dev/urandom` placeholder, beside [`NULL_MASK`].
const RANDOM_MASK: u32 = 1 << 28;

/// Whether `fd` is a `/dev/urandom` placeholder.
fn is_random(pid: u32, fd: usize) -> bool {
    crate::syscall::table::signalfd_mask_at(fd, Some(pid)) == Some(RANDOM_MASK)
}

/// Whether the path at `address` names `/dev/urandom` or `/dev/random`,
/// which iperf3 reads its cookie from.
fn names_random(address: usize) -> bool {
    super::linux_abi::linux_path(address)
        .is_some_and(|path| matches!(path.as_str(), "/dev/urandom" | "/dev/random"))
}

/// Fill `length` bytes at `buffer` with zeros: a read of `/dev/zero`.
fn read_zeros(buffer: usize, length: usize) -> CallOutcome {
    const CHUNK: usize = 4096;
    let zeros = [0u8; CHUNK];
    let mut done = 0;
    while done < length {
        let part = (length - done).min(CHUNK);
        if !put(buffer + done, &zeros[..part]) {
            return if done == 0 {
                linux_error(l::EFAULT)
            } else {
                CallOutcome::Return(done)
            };
        }
        done += part;
    }
    CallOutcome::Return(done)
}

/// `O_DIRECTORY`: a path that is not a directory must be refused `ENOTDIR`.
const O_DIRECTORY: usize = 0o200_000;

/// `__O_TMPFILE`, the bit that turns `O_DIRECTORY` into `O_TMPFILE` on the
/// generic Linux ABI both contest machines use.
const O_TMPFILE_BIT: usize = 0o2000_0000;

/// Whether a directory-open names an existing path that is not a directory.
///
/// `openat(dirfd, path, O_DIRECTORY)` has to answer `ENOTDIR` for a regular
/// file or a symlink.  The flag used to be dropped in the Linux flag
/// translation, so `open` on a file succeeded and LTP's `rmobj` took every
/// file for a directory: its purge failed with `ENOTDIR` and left the file in
/// `/tmp` for the rest of the run.  Those leftovers filled the 16 MiB tmpfs
/// volume and, through the heap behind it, starved later allocations until
/// `basename` could no longer start.
///
/// Only absolute paths are checked here; a relative one stays with the native
/// resolution that already answered it.
fn directory_required(address: usize) -> bool {
    let Some(raw) = raw_path(address) else {
        return false;
    };
    raw.starts_with('/')
        && super::linux_abi::linux_path(address)
            .is_some_and(|path| crate::syscall::table::path_is_directory(&path) == Some(false))
}

/// Linux `EOPNOTSUPP`.
const EOPNOTSUPP: usize = 95;

/// The mask that marks a real-time clock placeholder, beside [`NULL_MASK`].
const RTC_MASK: u32 = 1 << 30;

/// Whether `fd` is a real-time clock placeholder.
fn is_rtc(pid: u32, fd: usize) -> bool {
    crate::syscall::table::signalfd_mask_at(fd, Some(pid)) == Some(RTC_MASK)
}

/// Whether the path at `address` names the real-time clock, which busybox's
/// `hwclock` reads through `RTC_RD_TIME`.
fn names_rtc(address: usize) -> bool {
    super::linux_abi::linux_path(address)
        .is_some_and(|path| matches!(path.as_str(), "/dev/rtc" | "/dev/rtc0" | "/dev/misc/rtc"))
}

/// Answer `RTC_RD_TIME` with the clock `CLOCK_REALTIME` reads, as the
/// `struct rtc_time` of nine `int`s: seconds, minutes, hours, day of the
/// month, month from zero, years since 1900, day of the week, day of the
/// year, and the daylight-saving flag.
fn rtc_read_time(buffer: usize) -> CallOutcome {
    let seconds = now_microseconds().unwrap_or(0) / 1_000_000;
    let days = (seconds / 86_400) as i64;
    let in_day = seconds % 86_400;
    // Howard Hinnant's days-to-civil, for days since 1970-01-01.
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    const BEFORE: [i64; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let yday = BEFORE[(month - 1) as usize] + day - 1 + i64::from(leap && month > 2);
    let fields: [i32; 9] = [
        (in_day % 60) as i32,
        (in_day / 60 % 60) as i32,
        (in_day / 3600) as i32,
        day as i32,
        (month - 1) as i32,
        (year - 1900) as i32,
        (days + 4).rem_euclid(7) as i32,
        yday as i32,
        0,
    ];
    let mut bytes = [0u8; 36];
    for (index, field) in fields.iter().enumerate() {
        bytes[index * 4..index * 4 + 4].copy_from_slice(&field.to_le_bytes());
    }
    if put(buffer, &bytes) {
        CallOutcome::Return(0)
    } else {
        linux_error(l::EFAULT)
    }
}

/// The node an `access` call asks about, after following one symlink.
///
/// `access()` follows a symlink rather than testing the link's own 0777 mode;
/// the kernel's namespace already resolved the link when it made the node.
/// Reading that node once here gives the permission table the target path
/// LTP's `symlink_r` and `symlink_w` cases mean.
fn access_target_path(path: &str) -> alloc::string::String {
    let Some(table) = crate::syscall::table::mounted_table() else {
        return alloc::string::String::from(path);
    };
    let Ok(node) = table.lookup(path) else {
        return alloc::string::String::from(path);
    };
    if node.kind() != fs::NodeKind::Symlink {
        return alloc::string::String::from(path);
    }
    let Ok(target) = node.readlink() else {
        return alloc::string::String::from(path);
    };
    let Ok(target) = core::str::from_utf8(&target) else {
        return alloc::string::String::from(path);
    };
    let parent = match path.rsplit_once('/') {
        Some((parent, _)) if !parent.is_empty() => parent,
        _ => "/",
    };
    fs::path::normalize_path(target, parent).unwrap_or_else(|_| alloc::string::String::from(path))
}

/// Whether the caller may search every directory on the way to `path`.
///
/// `faccessat(F_OK)` asks about the final node, but resolving the path still
/// needs execute on each parent.  The mode table is keyed by whole paths, so
/// the parent's own mode is a different record from the file's; LTP's
/// `accessdir_r` case only makes sense when that record is consulted.
fn parents_searchable(pid: u32, path: &str) -> bool {
    let mut current = alloc::string::String::from(path);
    loop {
        let Some((parent, _)) = current.rsplit_once('/') else {
            return true;
        };
        if parent.is_empty() {
            return true;
        }
        let Ok(parent) = fs::path::normalize_path(parent, "/") else {
            return false;
        };
        let attributes = super::linux_modes::attributes(super::linux_abi::inode_for_path(&parent));
        if !super::linux_modes::may(pid, attributes, true, 1) {
            return false;
        }
        current = parent;
    }
}

/// Serve `call` if it is one of this file's, or answer `None`.
pub(super) fn serve(
    call: CallFrame,
    frame: &mut arch::Context,
    native: NativeServe,
) -> Option<CallOutcome> {
    let a = call.arguments;
    let pid = crate::scheduler::current_pid().unwrap_or(0);
    Some(match call.number {
        // The console reads as an empty stream: the runner gives a program no
        // input, and a read that parked on the placeholder would never end.
        l::READ if is_console(pid, a[0]) || is_null(pid, a[0]) || is_rtc(pid, a[0]) => {
            CallOutcome::Return(0)
        }
        // `O_TMPFILE`, an unnamed file in a directory, which no filesystem
        // here makes: Linux answers `EOPNOTSUPP` for one that cannot, and
        // glibc's `tmpfile` then makes a named file and unlinks it.  Opened
        // as the directory it named, every write failed and libc-bench's
        // `putc` loop never ended.
        l::OPENAT if a[2] & O_TMPFILE_BIT != 0 => linux_error(EOPNOTSUPP),
        l::OPENAT if a[2] & O_DIRECTORY != 0 && directory_required(a[1]) => linux_error(l::ENOTDIR),
        l::OPENAT if names_rtc(a[1]) => match crate::syscall::table::attach_signalfd(RTC_MASK, pid)
        {
            Some(fd) => CallOutcome::Return(fd),
            None => linux_error(l::EMFILE),
        },
        // `RTC_RD_TIME`, `_IOR('p', 0x09, struct rtc_time)`.
        l::IOCTL if is_rtc(pid, a[0]) && a[1] as u32 == 0x8024_7009 => rtc_read_time(a[2]),
        l::WRITE if is_null(pid, a[0]) || is_zero(pid, a[0]) || is_random(pid, a[0]) => {
            CallOutcome::Return(a[2])
        }
        l::READ if is_random(pid, a[0]) => getrandom(a[1], a[2]),
        l::OPENAT if names_random(a[1]) => {
            match crate::syscall::table::attach_signalfd(RANDOM_MASK, pid) {
                Some(fd) => CallOutcome::Return(fd),
                None => linux_error(l::EMFILE),
            }
        }
        l::READ if is_zero(pid, a[0]) => read_zeros(a[1], a[2]),
        l::OPENAT if names_zero(a[1]) => {
            match crate::syscall::table::attach_signalfd(ZERO_MASK, pid) {
                Some(fd) => CallOutcome::Return(fd),
                None => linux_error(l::EMFILE),
            }
        }
        l::OPENAT if names_null(a[1]) => {
            match crate::syscall::table::attach_signalfd(NULL_MASK, pid) {
                Some(fd) => CallOutcome::Return(fd),
                None => linux_error(l::EMFILE),
            }
        }
        l::GETTID => CallOutcome::Return(crate::scheduler::current_tid().unwrap_or(pid) as usize),
        l::SET_TID_ADDRESS => {
            crate::scheduler::set_clear_tid(a[0]);
            CallOutcome::Return(crate::scheduler::current_tid().unwrap_or(pid) as usize)
        }
        l::FUTEX => futex(&call, frame, native),
        l::MPROTECT => {
            // Narrowing only, and `PROT_NONE` not at all: see
            // `AddressSpace::protect_range`.  A guard page that stays
            // readable is a guard that does not fire, nothing worse.  Pages
            // a `PROT_NONE` reservation holds are mapped here first.
            if a[2] != 0
                && crate::scheduler::protect_current(
                    crate::per_cpu::current_slot(),
                    a[0] & !(paging::PAGE_SIZE - 1),
                    a[1] + (a[0] & (paging::PAGE_SIZE - 1)),
                    a[2] & abi::memory::PROT_WRITE != 0,
                    a[2] & abi::memory::PROT_EXEC != 0,
                )
                .is_none()
            {
                return Some(linux_error(l::ENOMEM));
            }
            CallOutcome::Return(0)
        }
        l::EXIT | l::EXIT_GROUP => {
            // A thread's exit zeroes and wakes its `clear_child_tid` word,
            // which is what `pthread_join` sleeps on; `exit_group` ends the
            // process's other threads too.  The exit itself is the native
            // one, after.
            let clear = crate::scheduler::take_clear_tid();
            if clear != 0 && put(clear, &0u32.to_le_bytes()) {
                let _ = native_futex(native, frame, &call, [clear, FUTEX_WAKE, usize::MAX, 0]);
            }
            if call.number == l::EXIT_GROUP {
                crate::scheduler::kill_siblings(a[0] & 0xff);
            }
            return None;
        }
        l::GETUID => CallOutcome::Return(super::linux_modes::user_ids(pid).0 as usize),
        l::GETEUID => CallOutcome::Return(super::linux_modes::user_ids(pid).1 as usize),
        l::GETGID => CallOutcome::Return(super::linux_modes::group_ids(pid).0 as usize),
        l::GETEGID => CallOutcome::Return(super::linux_modes::group_ids(pid).1 as usize),
        // Every task has the primary group; there is no supplementary group
        // list in the Linux translation layer.
        l::GETGROUPS => CallOutcome::Return(0),
        // The head is kept only to be answered back: musl walks its own
        // list when a thread exits, and asks `get_robust_list` once to learn
        // that robust mutexes are there at all.
        l::SET_ROBUST_LIST => {
            ROBUST_HEADS
                .lock()
                .insert(crate::scheduler::current_tid().unwrap_or(pid), a[0]);
            CallOutcome::Return(0)
        }
        l::ADJTIMEX => adjtimex(a[0]),
        l::CAPGET | l::CAPSET => capabilities(call.number == l::CAPGET, a[0], a[1]),
        l::GET_ROBUST_LIST => {
            let tid = if a[0] == 0 {
                crate::scheduler::current_tid().unwrap_or(pid)
            } else {
                a[0] as u32
            };
            let head = ROBUST_HEADS.lock().get(&tid).copied().unwrap_or(0);
            // `struct robust_list_head` is three words.
            if !put(a[1], &head.to_le_bytes()) || !put(a[2], &24usize.to_le_bytes()) {
                return Some(linux_error(l::EFAULT));
            }
            CallOutcome::Return(0)
        }
        l::SETUID => {
            if super::linux_modes::set_uid(pid, a[0] as u32) {
                CallOutcome::Return(0)
            } else {
                linux_error(l::EPERM)
            }
        }
        l::SETGID => {
            if super::linux_modes::set_gid(pid, a[0] as u32) {
                CallOutcome::Return(0)
            } else {
                linux_error(l::EPERM)
            }
        }
        l::SETRESUID => {
            if super::linux_modes::set_res_uid(pid, a[0] as u32, a[1] as u32, a[2] as u32) {
                CallOutcome::Return(0)
            } else {
                linux_error(l::EPERM)
            }
        }
        l::SETRESGID => {
            if super::linux_modes::set_res_gid(pid, a[0] as u32, a[1] as u32, a[2] as u32) {
                CallOutcome::Return(0)
            } else {
                linux_error(l::EPERM)
            }
        }
        l::SETPGID
        | l::MSYNC
        | l::MADVISE
        | l::PRCTL
        | l::SETRLIMIT
        | l::MEMBARRIER
        | l::SYSLOG
        | l::SCHED_SETAFFINITY
        | l::MLOCK
        | l::MUNLOCK
        | l::MLOCK2
        | l::MLOCKALL
        | l::MUNLOCKALL
        | l::SYNC => CallOutcome::Return(0),
        // Every task runs under the one policy, `SCHED_OTHER`, at priority
        // zero; the real-time policies' range is Linux's.
        l::SHMGET => shm_get(a[0] as i32, a[1], a[2]),
        l::SHMAT => shm_at(a[0], a[2]),
        l::SHMDT => {
            if crate::shm::target::detach(a[0]) {
                CallOutcome::Return(0)
            } else {
                linux_error(l::EINVAL)
            }
        }
        l::SHMCTL => shm_ctl(a[0], a[1], a[2]),
        l::SCHED_SETSCHEDULER => set_scheduler(a[0], Some(a[1]), a[2]),
        l::SCHED_SETPARAM => set_scheduler(a[0], None, a[1]),
        l::SCHED_GETSCHEDULER => match crate::scheduler::realtime_of(a[0] as u32) {
            Some((policy, _)) => CallOutcome::Return(policy as usize),
            None => linux_error(l::ESRCH),
        },
        l::SCHED_GETPARAM => match crate::scheduler::realtime_of(a[0] as u32) {
            Some((_, priority)) if put(a[1], &(priority as u32).to_le_bytes()) => {
                CallOutcome::Return(0)
            }
            Some(_) => linux_error(l::EFAULT),
            None => linux_error(l::ESRCH),
        },
        l::SCHED_GET_PRIORITY_MAX => {
            CallOutcome::Return(if matches!(a[0], 1 | 2) { 99 } else { 0 })
        }
        l::SCHED_GET_PRIORITY_MIN => CallOutcome::Return(usize::from(matches!(a[0], 1 | 2))),
        l::FSYNC | l::FDATASYNC => translate_outcome(native_call(
            native,
            frame,
            &call,
            SyscallNumber::Fsync,
            [a[0], 0, 0],
        )),
        l::GETRESUID | l::GETRESGID => {
            let ids = if call.number == l::GETRESUID {
                super::linux_modes::res_user_ids(pid)
            } else {
                super::linux_modes::res_group_ids(pid)
            };
            for (pointer, id) in a[..3].iter().zip(ids) {
                if *pointer != 0 && !put(*pointer, &id.to_le_bytes()) {
                    return Some(linux_error(l::EFAULT));
                }
            }
            CallOutcome::Return(0)
        }
        l::GETPGID | l::GETSID => CallOutcome::Return(if a[0] == 0 { pid as usize } else { a[0] }),
        l::SETSID => CallOutcome::Return(pid as usize),
        l::UMASK => CallOutcome::Return(super::linux_modes::set_umask(pid, a[0] as u32) as usize),
        l::FCHMOD => super::linux_abi::serve_chmod(a[0], None, a[1]),
        l::FCHMODAT => super::linux_abi::serve_chmod(a[0], Some(a[1]), a[2]),
        l::FCHOWN => super::linux_abi::serve_chown(a[0], None, a[1], a[2]),
        l::FCHOWNAT => super::linux_abi::serve_chown(a[0], Some(a[1]), a[2], a[3]),
        l::RT_SIGACTION => clear_answer(a[2], SIGACTION_BYTES),
        l::RT_SIGPROCMASK => clear_answer(a[2], SIGSET_BYTES),
        l::SIGALTSTACK => clear_answer(a[1], STACK_T_BYTES),
        l::KILL => kill(frame, pid, a[0] as isize, a[1]),
        l::TKILL => kill(frame, pid, a[0] as isize, a[1]),
        l::TGKILL => kill(frame, pid, a[1] as isize, a[2]),
        l::IOCTL => linux_error(l::ENOTTY),
        l::PPOLL => ppoll(&call, frame, native, pid),
        l::PSELECT6 => pselect(&call, frame, native, pid),
        l::FCNTL => fcntl(&call, frame, native, pid),
        l::READV | l::WRITEV => vectored(&call, frame, native),
        l::PREAD64 | l::PWRITE64 => positioned(&call, frame, native),
        l::CLOCK_GETTIME => clock_gettime(&call, frame, native),
        l::CLOCK_SETTIME => clock_settime(a[0], a[1]),
        l::SETTIMEOFDAY => settimeofday(a[0]),
        l::CLOCK_GETRES => {
            if a[1] != 0 && !put(a[1], &timespec(0, 1)) {
                return Some(linux_error(l::EFAULT));
            }
            CallOutcome::Return(0)
        }
        l::CLOCK_NANOSLEEP => clock_nanosleep(&call, frame, native),
        l::GETRANDOM => getrandom(a[0], a[1]),
        l::RT_SIGTIMEDWAIT => sigtimedwait(a[0], a[1], a[2], frame),
        l::GETRLIMIT => rlimit_answer(pid, a[0], a[1]),
        l::PRLIMIT64 => {
            if a[2] != 0 && !set_rlimit(pid, a[1], a[2]) {
                return Some(linux_error(l::EFAULT));
            }
            rlimit_answer(pid, a[1], a[3])
        }
        l::DUP if open_file_limit(pid).is_some() => {
            let outcome = translate_outcome(native_call(
                native,
                frame,
                &call,
                SyscallNumber::Dup,
                [a[0], 0, 0],
            ));
            match (outcome, open_file_limit(pid)) {
                (CallOutcome::Return(fd), Some(limit)) if fd < 0x1000 && fd >= limit => {
                    let _ = native_call(native, frame, &call, SyscallNumber::Close, [fd, 0, 0]);
                    linux_error(l::EMFILE)
                }
                (outcome, _) => outcome,
            }
        }
        l::GETRUSAGE => clear_answer(a[1], RUSAGE_BYTES),
        l::SYSINFO => sysinfo(a[0]),
        l::SCHED_GETAFFINITY => {
            if a[1] < 8 || !put(a[2], &1u64.to_le_bytes()) {
                return Some(linux_error(l::EINVAL));
            }
            CallOutcome::Return(8)
        }
        // Access is now asked of the caller's Linux identity, not of root:
        // root keeps its old rule, and `seteuid` callers get the mode bits
        // their effective uid really has.
        l::FACCESSAT | l::FACCESSAT2 => match super::linux_abi::linux_path(a[1]) {
            Some(path) if lookup(&path) => {
                let target = access_target_path(&path);
                let attributes =
                    super::linux_modes::attributes(super::linux_abi::inode_for_path(&target));
                let directory = crate::syscall::table::path_is_directory(&target) == Some(true);
                if parents_searchable(pid, &target)
                    && super::linux_modes::may(pid, attributes, directory, a[2] as u32)
                {
                    CallOutcome::Return(0)
                } else {
                    linux_error(l::EACCES)
                }
            }
            Some(_) => linux_error(l::ENOENT),
            None => linux_error(l::EFAULT),
        },
        l::READLINKAT => readlink(a[1], a[2], a[3]),
        l::SYMLINKAT => symlink(a[0], a[1], a[2]),
        l::LINKAT => link(a[0], a[1], a[2], a[3]),
        l::STATFS | l::FSTATFS => statfs(a[1]),
        l::FTRUNCATE => translate_outcome(native_call(
            native,
            frame,
            &call,
            SyscallNumber::SetLength,
            [a[0], a[1], 0],
        )),
        l::RENAMEAT | l::RENAMEAT2 => {
            let from = super::linux_abi::inode_for(a[0], Some(a[1]));
            let to = super::linux_abi::inode_for(a[2], Some(a[3]));
            let outcome = translate_outcome(native(
                CallFrame {
                    number: SyscallNumber::RenameAt as usize,
                    arguments: [a[0], a[1], a[2], a[3], 0, 0],
                    resume: call.resume,
                },
                frame,
            ));
            if matches!(outcome, CallOutcome::Return(0)) {
                super::linux_modes::moved(from, to);
            }
            outcome
        }
        _ => return None,
    })
}

/// The native futex's wait and wake.
const FUTEX_WAIT: usize = 0;
const FUTEX_WAKE: usize = 1;

/// The native `Futex(address, operation, value, timeout_us)`.
fn native_futex(
    native: NativeServe,
    frame: &mut arch::Context,
    call: &CallFrame,
    words: [usize; 4],
) -> CallOutcome {
    native(
        CallFrame {
            number: SyscallNumber::Futex as usize,
            arguments: [words[0], words[1], words[2], words[3], 0, 0],
            resume: call.resume,
        },
        frame,
    )
}

/// The monotonic clock in microseconds, which is what this kernel's
/// `CLOCK_REALTIME` reads too.
fn now_microseconds() -> Option<u64> {
    let now = crate::time::now(abi::time::CLOCK_MONOTONIC).ok()?;
    Some(now.seconds as u64 * 1_000_000 + now.nanoseconds as u64 / 1000)
}

/// Linux `futex`, onto the native wait and wake.
///
/// The native call knows `FUTEX_WAIT` and `FUTEX_WAKE` with a relative
/// timeout in microseconds.  Linux adds the private flag, which changes
/// nothing for a kernel whose keys are physical words; the bitset forms,
/// whose wait takes an absolute deadline and whose mask this kernel treats
/// as all ones; and the requeues, served as a wake of every waiter, which a
/// futex caller must already tolerate as spurious.
fn futex(call: &CallFrame, frame: &mut arch::Context, native: NativeServe) -> CallOutcome {
    const REQUEUE: usize = 3;
    const CMP_REQUEUE: usize = 4;
    const WAIT_BITSET: usize = 9;
    const WAKE_BITSET: usize = 10;
    let [address, operation, value, timeout, _, value3] = call.arguments;
    let operation = operation & 0x7f;
    match operation {
        FUTEX_WAIT | WAIT_BITSET => {
            let microseconds = if timeout == 0 {
                0
            } else {
                let (Some(seconds), Some(nanoseconds)) = (word_at(timeout), word_at(timeout + 8))
                else {
                    return linux_error(l::EFAULT);
                };
                let mut wait =
                    (seconds as u64).saturating_mul(1_000_000) + nanoseconds as u64 / 1000;
                if operation == WAIT_BITSET {
                    let now = now_microseconds().unwrap_or(0);
                    if wait <= now {
                        return linux_error(l::ETIMEDOUT);
                    }
                    wait -= now;
                }
                // Zero is "no timeout" to the native call.
                wait.max(1) as usize
            };
            translate_outcome(native_futex(
                native,
                frame,
                call,
                [address, FUTEX_WAIT, value as u32 as usize, microseconds],
            ))
        }
        FUTEX_WAKE | WAKE_BITSET => translate_outcome(native_futex(
            native,
            frame,
            call,
            [address, FUTEX_WAKE, value, 0],
        )),
        REQUEUE | CMP_REQUEUE => {
            if operation == CMP_REQUEUE {
                if !crate::address_space::user_range(address, 4, false) {
                    return linux_error(l::EFAULT);
                }
                // SAFETY: four readable bytes of this task, checked above.
                let word = unsafe { core::ptr::read_volatile(address as *const u32) };
                if word != value3 as u32 {
                    return linux_error(l::EAGAIN);
                }
            }
            translate_outcome(native_futex(
                native,
                frame,
                call,
                [address, FUTEX_WAKE, usize::MAX, 0],
            ))
        }
        _ => linux_error(l::ENOSYS),
    }
}

/// `struct sigaction` without `sa_restorer`: handler, flags, mask.
const SIGACTION_BYTES: usize = 24;
/// The kernel's `sigset_t`, one word.
const SIGSET_BYTES: usize = 8;
/// `stack_t`: pointer, flags, size.
const STACK_T_BYTES: usize = 24;
/// `struct rusage`: two timevals and fourteen longs.
const RUSAGE_BYTES: usize = 144;
/// `struct sysinfo` on a 64-bit machine.
const SYSINFO_BYTES: usize = 112;
/// `struct statfs` on a 64-bit machine.
const STATFS_BYTES: usize = 120;

/// One native call with the first three words given and the rest zero.
fn native_call(
    native: NativeServe,
    frame: &mut arch::Context,
    call: &CallFrame,
    number: SyscallNumber,
    words: [usize; 3],
) -> CallOutcome {
    native(
        CallFrame {
            number: number as usize,
            arguments: [words[0], words[1], words[2], 0, 0, 0],
            resume: call.resume,
        },
        frame,
    )
}

/// Copy `bytes` to the caller's `address`, answering whether it could.
pub(super) fn put(address: usize, bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return true;
    }
    if !crate::address_space::user_range(address, bytes.len(), true) {
        return false;
    }
    // SAFETY: the whole range was admitted as writable pages of this task.
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), address as *mut u8, bytes.len()) };
    true
}

/// Read one word from the caller's `address`.
/// Linux `sched_setscheduler` (with `policy`) and `sched_setparam`
/// (without, keeping the thread's).
///
/// `SCHED_FIFO` and `SCHED_RR` take a priority from 1 to 99 and the others
/// take 0, as Linux checks; `SCHED_RESET_ON_FORK` rides in the policy word
/// and is accepted.
fn set_scheduler(tid: usize, policy: Option<usize>, parameter: usize) -> CallOutcome {
    const RESET_ON_FORK: usize = 0x4000_0000;
    let Some(priority) = word_at(parameter).map(|word| word as u32 as usize) else {
        return linux_error(l::EFAULT);
    };
    let policy = match policy {
        Some(policy) => policy & !RESET_ON_FORK,
        None => match crate::scheduler::realtime_of(tid as u32) {
            Some((policy, _)) => policy as usize,
            None => return linux_error(l::ESRCH),
        },
    };
    let valid = match policy {
        1 | 2 => (1..=99).contains(&priority),
        // `SCHED_OTHER`, `SCHED_BATCH`, `SCHED_IDLE`.
        0 | 3 | 5 => priority == 0,
        _ => false,
    };
    if !valid {
        return linux_error(l::EINVAL);
    }
    if crate::scheduler::set_realtime(tid as u32, policy as u8, priority as u8) {
        CallOutcome::Return(0)
    } else {
        linux_error(l::ESRCH)
    }
}

/// Linux `adjtimex`: the clock's discipline, which nothing here steers.
///
/// A read answers a clock in sync with no adjustment pending, and a change
/// that names valid values is accepted and forgotten: the clock is the
/// timer's, and no adjustment would reach it.  The two refusals are Linux's
/// argument checks, an `ADJ_ADJTIME` without the single-shot bit and a tick
/// outside ten percent of 10 000 microseconds.
fn adjtimex(buffer: usize) -> CallOutcome {
    const ADJ_TICK: u32 = 0x4000;
    const ADJ_ADJTIME: u32 = 0x8000;
    const ADJ_OFFSET_SINGLESHOT: u32 = 0x0001;
    const TICK: u64 = 10_000;
    // `struct timex` on a 64-bit machine.
    const RECORD: usize = 208;
    if !crate::address_space::user_range(buffer, RECORD, true) {
        return linux_error(l::EFAULT);
    }
    let modes = word_at(buffer).map_or(0, |word| word as u32);
    if modes & ADJ_ADJTIME != 0 && modes & ADJ_OFFSET_SINGLESHOT == 0 {
        return linux_error(l::EINVAL);
    }
    if modes & ADJ_TICK != 0 {
        let tick = word_at(buffer + 88).unwrap_or(0) as u64;
        if !(TICK * 9 / 10..=TICK * 11 / 10).contains(&tick) {
            return linux_error(l::EINVAL);
        }
    }
    let now = crate::time::wall_clock_ns();
    let mut record = [0u8; RECORD];
    record[..4].copy_from_slice(&modes.to_le_bytes());
    // precision 1 us, tolerance 500 ppm in its 16-bit fraction.
    record[56..64].copy_from_slice(&1u64.to_le_bytes());
    record[64..72].copy_from_slice(&(500u64 << 16).to_le_bytes());
    if let Some(now) = now {
        record[72..80].copy_from_slice(&((now / 1_000_000_000) as u64).to_le_bytes());
        record[80..88].copy_from_slice(&((now % 1_000_000_000) as u64 / 1000).to_le_bytes());
    }
    record[88..96].copy_from_slice(&TICK.to_le_bytes());
    if !put(buffer, &record) {
        return linux_error(l::EFAULT);
    }
    // `TIME_OK`.
    CallOutcome::Return(0)
}

/// Linux `capget` and `capset`.
///
/// Every program here runs as root, and root holds every capability, so a
/// read answers all of them and a change is accepted.  The header's version
/// says how many sets follow: one for the first version, two after.
fn capabilities(read: bool, header: usize, data: usize) -> CallOutcome {
    const VERSION_1: usize = 0x1998_0330;
    const VERSION_2: usize = 0x2007_1026;
    const VERSION_3: usize = 0x2008_0522;
    let Some(version) = word_at(header).map(|word| word & 0xFFFF_FFFF) else {
        return linux_error(l::EFAULT);
    };
    let sets = match version {
        VERSION_1 => 1,
        VERSION_2 | VERSION_3 => 2,
        _ => {
            // An unknown version learns the one this kernel speaks.
            return if put(header, &(VERSION_3 as u32).to_le_bytes()) {
                if data == 0 {
                    CallOutcome::Return(0)
                } else {
                    linux_error(l::EINVAL)
                }
            } else {
                linux_error(l::EFAULT)
            };
        }
    };
    if !read || data == 0 {
        return CallOutcome::Return(0);
    }
    // Capabilities 0 to 40: the first word whole, nine bits of the second.
    let words: [u32; 2] = [0xFFFF_FFFF, 0x1FF];
    let mut record = [0u8; 24];
    for (set, word) in words.iter().take(sets).enumerate() {
        let at = set * 12;
        record[at..at + 4].copy_from_slice(&word.to_le_bytes());
        record[at + 4..at + 8].copy_from_slice(&word.to_le_bytes());
    }
    if put(data, &record[..sets * 12]) {
        CallOutcome::Return(0)
    } else {
        linux_error(l::EFAULT)
    }
}

fn word_at(address: usize) -> Option<usize> {
    if !crate::address_space::user_range(address, core::mem::size_of::<usize>(), false) {
        return None;
    }
    // SAFETY: the word was admitted as readable memory of this task.
    Some(unsafe { core::ptr::read_unaligned(address as *const usize) })
}

/// Zero an optional answer record and succeed: the "old value" of a setting
/// this kernel does not keep is the default one.
fn clear_answer(address: usize, length: usize) -> CallOutcome {
    if address != 0 && !put(address, &alloc::vec![0u8; length]) {
        return linux_error(l::EFAULT);
    }
    CallOutcome::Return(0)
}

/// A `struct timespec`.
fn timespec(seconds: u64, nanoseconds: u64) -> [u8; 16] {
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&seconds.to_le_bytes());
    bytes[8..].copy_from_slice(&nanoseconds.to_le_bytes());
    bytes
}

/// The robust-list heads threads named with `set_robust_list`, by thread id.
static ROBUST_HEADS: spin::Mutex<alloc::collections::BTreeMap<u32, usize>> =
    spin::Mutex::new(alloc::collections::BTreeMap::new());

/// `SIGCHLD`.
const SIGCHLD: usize = 17;

/// Linux `rt_sigtimedwait(set, info, timeout)`, for the one signal this
/// kernel raises on its own: `SIGCHLD`, which the libc tests' runner waits
/// on, with a timeout, before it reaps the test.
///
/// The signal is a child having ended, asked of the scheduler without
/// reaping it.  A wait that must go on parks rewound, with the deadline in
/// the task's wait slot: a child's exit or the deadline wakes it, and the
/// retry answers.  A set without `SIGCHLD` has nothing that would arrive,
/// so it answers `EAGAIN` once its timeout has passed.
fn sigtimedwait(set: usize, info: usize, timeout: usize, frame: &mut arch::Context) -> CallOutcome {
    let Some(mask) = word_at(set) else {
        return linux_error(l::EFAULT);
    };
    let wants_child = mask & (1 << (SIGCHLD - 1)) != 0;
    // A signal of the set that is already pending is the answer.
    if let Some((signal, sender)) = super::linux_signals::take_waited(mask as u64) {
        let _ = crate::scheduler::take_wait_deadline();
        let mut record = [0u8; 128];
        record[..4].copy_from_slice(&(signal as u32).to_le_bytes());
        record[16..20].copy_from_slice(&sender.to_le_bytes());
        if info != 0 && !put(info, &record) {
            return linux_error(l::EFAULT);
        }
        return CallOutcome::Return(signal);
    }
    // The deadline: the stored one on a retry, the timeout's on a first
    // entry, none for a null timeout, which waits for as long as it takes.
    let until = match crate::scheduler::take_wait_deadline() {
        Some(until) => Some(until),
        None if timeout == 0 => None,
        None => {
            let (Some(seconds), Some(nanoseconds)) = (word_at(timeout), word_at(timeout + 8))
            else {
                return linux_error(l::EFAULT);
            };
            let microseconds =
                (seconds as u64).saturating_mul(1_000_000) + nanoseconds as u64 / 1000;
            crate::scheduler::deadline_in_microseconds(microseconds)
        }
    };
    let expired = match (until, crate::scheduler::clock_now()) {
        (Some(until), Some(now)) => now >= until,
        _ => false,
    };
    if !wants_child {
        // Park until a post wakes this task or the deadline passes; the
        // wake re-enters the call, which finds the signal above.
        if expired {
            return linux_error(l::EAGAIN);
        }
        if let Some(until) = until {
            crate::scheduler::store_wait_deadline(until);
        }
        crate::scheduler::block(frame);
        return crate::scheduler::switch_without_saving(frame);
    }
    match crate::scheduler::block_unless_child_ended(frame, !expired) {
        Some(Some(true)) => {
            // `siginfo_t`: signo, errno, code, then the rest unused.
            let mut record = [0u8; 128];
            record[..4].copy_from_slice(&(SIGCHLD as u32).to_le_bytes());
            if info != 0 && !put(info, &record) {
                return linux_error(l::EFAULT);
            }
            CallOutcome::Return(SIGCHLD)
        }
        Some(None) if !expired => {
            if let Some(until) = until {
                crate::scheduler::store_wait_deadline(until);
            }
            crate::scheduler::switch_without_saving(frame)
        }
        _ => linux_error(l::EAGAIN),
    }
}

/// The signals whose default action ends the process.
fn is_fatal(signal: usize) -> bool {
    // SIGHUP SIGINT SIGQUIT SIGILL SIGTRAP SIGABRT SIGBUS SIGFPE SIGKILL
    // SIGUSR1 SIGSEGV SIGUSR2 SIGPIPE SIGALRM SIGTERM.
    matches!(signal, 1..=15)
}

/// Linux `kill`, `tkill` and `tgkill`.
fn kill(frame: &mut arch::Context, pid: u32, target: isize, signal: usize) -> CallOutcome {
    if signal == 0 {
        return CallOutcome::Return(0);
    }
    if target == pid as isize || target == 0 || target == -1 {
        if is_fatal(signal) {
            // The exit path's own order: the runner hears of the exit while
            // this task is still current, then the task ends.
            if crate::scheduler::current_abi_mode() == abi::AbiMode::Linux {
                crate::contest::on_program_exit(pid);
            }
            return crate::scheduler::end_current(frame, 128 + signal);
        }
        return CallOutcome::Return(0);
    }
    if target < 0 {
        return linux_error(l::ESRCH);
    }
    // This kernel runs no Linux signal handler, so a fatal signal's default
    // action is what happens: the target ends, at its next call or tick.
    if is_fatal(signal) {
        return if crate::scheduler::kill_process(target as u32, 128 + signal) {
            CallOutcome::Return(0)
        } else {
            linux_error(l::ESRCH)
        };
    }
    match crate::scheduler::send_signal(pid, target as u32, signal, 0) {
        Ok(()) => CallOutcome::Return(0),
        Err(abi::Error::NotFound) => linux_error(l::ESRCH),
        Err(_) => CallOutcome::Return(0),
    }
}

/// Linux `fcntl`: the native call, which shares Linux's command numbers,
/// plus `F_DUPFD_CLOEXEC` and the console placeholders' status flags.
fn fcntl(
    call: &CallFrame,
    frame: &mut arch::Context,
    native: NativeServe,
    pid: u32,
) -> CallOutcome {
    const F_DUPFD_CLOEXEC: usize = 1030;
    const O_RDWR: usize = 2;
    let [fd, command, argument, ..] = call.arguments;
    match command {
        F_DUPFD_CLOEXEC => {
            let placed = native_call(
                native,
                frame,
                call,
                SyscallNumber::Fcntl,
                [fd, abi::fs::F_DUPFD, argument],
            );
            if let CallOutcome::Return(new) = placed
                && !abi::syscall::is_error_status(new)
            {
                let _ = native_call(
                    native,
                    frame,
                    call,
                    SyscallNumber::Fcntl,
                    [new, abi::fs::F_SETFD, abi::fs::FD_CLOEXEC],
                );
            }
            translate_outcome(placed)
        }
        abi::fs::F_GETFL if is_console(pid, fd) => CallOutcome::Return(O_RDWR),
        // A pipe end has no open flags of its own here; `O_RDWR` is the
        // answer every `fdopen` mode is compatible with.
        abi::fs::F_GETFL => {
            match native_call(native, frame, call, SyscallNumber::Fcntl, [fd, command, 0]) {
                CallOutcome::Return(value)
                    if abi::syscall::is_error_status(value) && is_open(native, frame, call, fd) =>
                {
                    CallOutcome::Return(O_RDWR)
                }
                other => translate_outcome(other),
            }
        }
        abi::fs::F_SETFL if is_console(pid, fd) => CallOutcome::Return(0),
        abi::fs::F_DUPFD
        | abi::fs::F_GETFD
        | abi::fs::F_SETFD
        | abi::fs::F_SETFL
        | abi::fs::F_GETPIPE_SZ
        | abi::fs::F_SETPIPE_SZ => {
            let argument = if command == abi::fs::F_SETFD {
                argument & abi::fs::FD_CLOEXEC
            } else {
                argument
            };
            translate_outcome(native_call(
                native,
                frame,
                call,
                SyscallNumber::Fcntl,
                [fd, command, argument],
            ))
        }
        _ => linux_error(l::EINVAL),
    }
}

/// Whether `fd` names an open descriptor of the caller, by asking for its
/// descriptor flags, which every kind of descriptor has.
fn is_open(native: NativeServe, frame: &mut arch::Context, call: &CallFrame, fd: usize) -> bool {
    matches!(
        native_call(native, frame, call, SyscallNumber::Fcntl, [fd, abi::fs::F_GETFD, 0]),
        CallOutcome::Return(value) if !abi::syscall::is_error_status(value)
    )
}

/// Whether a Linux descriptor would take a read and a write without
/// blocking, as `select` and `poll` ask it.
///
/// A descriptor the table cannot answer for (`POLL_ERR` alone: a console, a
/// service handle) answers both, which is what these calls said for every
/// descriptor before they looked; the `/dev/null` and `/dev/zero`
/// placeholders never block either.  A read end whose writers are gone is
/// readable: the read answers end of file at once.
fn io_ready(pid: u32, fd: usize) -> (bool, bool) {
    use abi::fs::POLL_ERR;
    use abi::fs::POLL_HUP;
    use abi::fs::POLL_IN;
    use abi::fs::POLL_OUT;
    if is_null(pid, fd) || is_zero(pid, fd) || is_random(pid, fd) {
        return (true, true);
    }
    if let Some(ready) = super::linux_socket::ready(pid, fd) {
        return ready;
    }
    let bits = crate::syscall::table::readiness_for(fd, Some(pid));
    if bits == POLL_ERR {
        return (true, true);
    }
    (
        bits & (POLL_IN | POLL_HUP | POLL_ERR) != 0,
        bits & (POLL_OUT | POLL_ERR) != 0,
    )
}

/// Wait a little for a `poll` or `select` that found nothing ready, then run
/// the call again, or answer zero once its timeout has run out.
///
/// The timeout at `timeout` is the one input the call keeps between its
/// runs: each run writes back what is left of it, as Linux does for the raw
/// calls.  Null waits for ever.  A signal that arrives meanwhile is taken
/// before the call runs again, and its handler returns into the call.
/// Park a poll or a select with no timeout until something may have become
/// ready, then run it again.
///
/// The blocked set is the wake: a pipe's or a socket's write, a close and a
/// signal each release it.  [`wait_and_retry`]'s millisecond steps are for a
/// wait with a deadline to keep; one without kept every waiter running a
/// thousand times a second, which hackbench's four hundred waiting for their
/// start turned into a machine that forked slower with every child.  The
/// tenth of a second is for readiness nothing wakes the set for, such as an
/// event counter's, which then answers late rather than never.
fn wait_for_readiness(call: &CallFrame, frame: &mut arch::Context) -> CallOutcome {
    const RECHECK_US: u64 = 100_000;
    if let Some(until) = crate::scheduler::deadline_in_microseconds(RECHECK_US) {
        crate::scheduler::store_wait_deadline(until);
    }
    // A caught signal ends the wait with `EINTR`, which a poll never restarts.
    let _ = crate::scheduler::with_linux_signals(|state| state.interrupt_at = call.resume);
    crate::scheduler::block(frame);
    crate::scheduler::switch_without_saving(frame)
}

pub(super) fn wait_and_retry(
    call: &CallFrame,
    frame: &mut arch::Context,
    native: NativeServe,
    timeout: usize,
) -> Option<CallOutcome> {
    const STEP_US: usize = 1000;
    let step = if timeout == 0 {
        STEP_US
    } else {
        let Some(left) = super::linux_abi::read_timespec_micros(timeout) else {
            return Some(linux_error(l::EFAULT));
        };
        if left == 0 {
            return None;
        }
        let step = left.min(STEP_US);
        let rest = (left - step) as u64;
        if !put(
            timeout,
            &timespec(rest / 1_000_000, rest % 1_000_000 * 1000),
        ) {
            return Some(linux_error(l::EFAULT));
        }
        step
    };
    arch::set_resume_address(frame, call.resume);
    arch::restart_the_call(frame);
    Some(
        match native_call(native, frame, call, SyscallNumber::Sleep, [step, 0, 0]) {
            // Slept and switched away: the program wakes on the call again,
            // with its arguments where it left them.
            CallOutcome::Exit => CallOutcome::Exit,
            // Did not sleep: run the call again now.
            _ => {
                arch::set_resume_address(frame, call.resume);
                arch::restart_the_call(frame);
                CallOutcome::Exit
            }
        },
    )
}

/// Linux `ppoll(fds, count, timeout, sigmask)`: each entry's `revents`
/// from [`io_ready`], waiting while none is ready.
fn ppoll(
    call: &CallFrame,
    frame: &mut arch::Context,
    native: NativeServe,
    pid: u32,
) -> CallOutcome {
    const POLLFD_BYTES: usize = 8;
    const IN: u16 = 0x1 | 0x40; // POLLIN | POLLRDNORM
    const OUT: u16 = 0x4 | 0x100; // POLLOUT | POLLWRNORM
    let [array, count, timeout, ..] = call.arguments;
    if count > 1024 {
        return linux_error(l::EINVAL);
    }
    let mut answers = alloc::vec::Vec::with_capacity(count);
    let mut ready = 0;
    for index in 0..count {
        let Some(word) = word_at(array + index * POLLFD_BYTES) else {
            return linux_error(l::EFAULT);
        };
        let fd = word as u32 as i32;
        let events = (word >> 32) as u16;
        let revents = if fd < 0 {
            0
        } else {
            let (readable, writable) = io_ready(pid, fd as usize);
            (if readable { events & IN } else { 0 }) | (if writable { events & OUT } else { 0 })
        };
        if revents != 0 {
            ready += 1;
        }
        answers.push(revents);
    }
    let zero_wait = timeout != 0 && super::linux_abi::read_timespec_micros(timeout) == Some(0);
    if timeout == 0 {
        // The recheck deadline the last pass stored, whatever this pass
        // answers: left behind, the next wait of this task would read it as
        // its own.
        let _ = crate::scheduler::take_wait_deadline();
        if ready == 0 {
            return wait_for_readiness(call, frame);
        }
    }
    if ready == 0
        && !zero_wait
        && let Some(outcome) = wait_and_retry(call, frame, native, timeout)
    {
        return outcome;
    }
    for (index, revents) in answers.iter().enumerate() {
        if !put(array + index * POLLFD_BYTES + 6, &revents.to_le_bytes()) {
            return linux_error(l::EFAULT);
        }
    }
    CallOutcome::Return(ready)
}

/// A path argument as the program wrote it, not yet resolved: an `*at`
/// call resolves it against its own descriptor, and a link's target is
/// stored exactly as given.
fn raw_path(address: usize) -> Option<alloc::string::String> {
    let mut bytes = [0u8; abi::fs::MOUNT_PATH_MAX];
    let length = super::linux_abi::read_user_cstr(address, &mut bytes)?;
    core::str::from_utf8(&bytes[..length])
        .ok()
        .map(alloc::string::String::from)
}

/// Linux `symlinkat(target, dirfd, path)`.
fn symlink(target: usize, dirfd: usize, path: usize) -> CallOutcome {
    let (Some(target), Some(path)) = (raw_path(target), raw_path(path)) else {
        return linux_error(l::EFAULT);
    };
    if target.is_empty() || path.is_empty() {
        return linux_error(l::ENOENT);
    }
    let dirfd = dirfd as i32 as isize as usize;
    match crate::syscall::table::create_symlink(
        dirfd,
        &path,
        &target,
        crate::scheduler::current_pid(),
    ) {
        Ok(()) => CallOutcome::Return(0),
        Err(error) => linux_error(l::errno(error)),
    }
}

/// Linux `linkat(olddirfd, old, newdirfd, new, flags)`; the flags, which
/// only say whether a link at `old` is followed, are this tree's default.
fn link(old_dirfd: usize, old: usize, new_dirfd: usize, new: usize) -> CallOutcome {
    let (Some(old), Some(new)) = (raw_path(old), raw_path(new)) else {
        return linux_error(l::EFAULT);
    };
    if old.is_empty() || new.is_empty() {
        return linux_error(l::ENOENT);
    }
    let pid = crate::scheduler::current_pid();
    let (old_dirfd, new_dirfd) = (
        old_dirfd as i32 as isize as usize,
        new_dirfd as i32 as isize as usize,
    );
    match crate::syscall::table::hard_link(old_dirfd, &old, new_dirfd, &new, pid) {
        Ok(true) => CallOutcome::Return(0),
        Ok(false) => linux_error(l::EXDEV),
        Err(abi::Error::Unsupported) => linux_error(l::EPERM),
        Err(error) => linux_error(l::errno(error)),
    }
}

/// Linux `pselect6(count, read, write, except, timeout, sigmask)`: the read
/// and write sets keep the descriptors [`io_ready`] finds ready, and the
/// exception set, which only out-of-band data fills, comes back empty.
fn pselect(
    call: &CallFrame,
    frame: &mut arch::Context,
    native: NativeServe,
    pid: u32,
) -> CallOutcome {
    let [count, read, write, except, timeout, _] = call.arguments;
    if count > 1024 {
        return linux_error(l::EINVAL);
    }
    let words = count.div_ceil(64);
    let mut answers = [[0usize; 16]; 2];
    let mut ready = 0usize;
    for (which, set) in [read, write].into_iter().enumerate() {
        if set == 0 {
            continue;
        }
        for (word, answer) in answers[which].iter_mut().enumerate().take(words) {
            let Some(mut bits) = word_at(set + word * 8) else {
                return linux_error(l::EFAULT);
            };
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let fd = word * 64 + bit;
                if fd >= count {
                    break;
                }
                let (readable, writable) = io_ready(pid, fd);
                if (which == 0 && readable) || (which == 1 && writable) {
                    *answer |= 1 << bit;
                    ready += 1;
                }
            }
        }
    }
    let zero_wait = timeout != 0 && super::linux_abi::read_timespec_micros(timeout) == Some(0);
    if timeout == 0 {
        // The recheck deadline the last pass stored, whatever this pass
        // answers: left behind, the next wait of this task would read it as
        // its own.
        let _ = crate::scheduler::take_wait_deadline();
        if ready == 0 {
            return wait_for_readiness(call, frame);
        }
    }
    if ready == 0
        && !zero_wait
        && let Some(outcome) = wait_and_retry(call, frame, native, timeout)
    {
        return outcome;
    }
    for (which, set) in [read, write, except].into_iter().enumerate() {
        if set == 0 {
            continue;
        }
        let row = answers.get(which).copied().unwrap_or([0; 16]);
        for (word, value) in row.iter().enumerate().take(words) {
            if !put(set + word * 8, &value.to_le_bytes()) {
                return linux_error(l::EFAULT);
            }
        }
    }
    CallOutcome::Return(ready)
}

/// Linux `readv` and `writev`: one `read` or `write` per segment, through the
/// whole translation so a segment bound for the console reaches it.
fn vectored(call: &CallFrame, frame: &mut arch::Context, native: NativeServe) -> CallOutcome {
    const IOV_MAX: usize = 1024;
    let [fd, vector, count, ..] = call.arguments;
    if count > IOV_MAX {
        return linux_error(l::EINVAL);
    }
    let single = if call.number == l::READV {
        l::READ
    } else {
        l::WRITE
    };
    let mut total = 0usize;
    for index in 0..count {
        let entry = vector + index * 16;
        let (Some(base), Some(length)) = (word_at(entry), word_at(entry + 8)) else {
            return linux_error(l::EFAULT);
        };
        if length == 0 {
            continue;
        }
        let part = CallFrame {
            number: single,
            arguments: [fd, base, length, 0, 0, 0],
            resume: call.resume,
        };
        match super::linux_abi::serve_linux(part, frame, native) {
            CallOutcome::Return(done) if !abi::syscall::is_error_status(done) => {
                total += done;
                if done < length {
                    break;
                }
            }
            other if total == 0 => return other,
            _ => break,
        }
    }
    CallOutcome::Return(total)
}

/// Linux `pread64` and `pwrite64`: a seek, the transfer, and a seek back.
fn positioned(call: &CallFrame, frame: &mut arch::Context, native: NativeServe) -> CallOutcome {
    const SEEK_SET: usize = 0;
    const SEEK_CUR: usize = 1;
    let [fd, buffer, length, offset, ..] = call.arguments;
    let seek = |position: usize, whence: usize, frame: &mut arch::Context| {
        super::linux_abi::serve_linux(
            CallFrame {
                number: l::LSEEK,
                arguments: [fd, position, whence, 0, 0, 0],
                resume: call.resume,
            },
            frame,
            native,
        )
    };
    let CallOutcome::Return(saved) = seek(0, SEEK_CUR, frame) else {
        return linux_error(l::EBADF);
    };
    if abi::syscall::is_error_status(saved) {
        return CallOutcome::Return(saved);
    }
    let moved = seek(offset, SEEK_SET, frame);
    if matches!(moved, CallOutcome::Return(value) if abi::syscall::is_error_status(value)) {
        return moved;
    }
    let single = if call.number == l::PREAD64 {
        l::READ
    } else {
        l::WRITE
    };
    let answer = super::linux_abi::serve_linux(
        CallFrame {
            number: single,
            arguments: [fd, buffer, length, 0, 0, 0],
            resume: call.resume,
        },
        frame,
        native,
    );
    let _ = seek(saved, SEEK_SET, frame);
    answer
}

/// Linux `clock_gettime`: the wall clock through the native call
/// `gettimeofday` uses, and every other clock from the monotonic one.
/// Set the wall clock to `seconds` and `nanoseconds` since the epoch.
fn set_wall_clock(seconds: i64, nanoseconds: i64) -> CallOutcome {
    if seconds < 0 || !(0..1_000_000_000).contains(&nanoseconds) {
        return linux_error(l::EINVAL);
    }
    match crate::time::set_wall_clock_ns(seconds as i128 * 1_000_000_000 + nanoseconds as i128) {
        Ok(()) => CallOutcome::Return(0),
        Err(error) => linux_error(l::errno(error)),
    }
}

/// Linux `clock_settime(clock, tp)`: only the wall clock can be set; the
/// others count from boot, and Linux refuses them the same way.
fn clock_settime(clock: usize, tp: usize) -> CallOutcome {
    const CLOCK_REALTIME: usize = 0;
    let (Some(seconds), Some(nanoseconds)) = (word_at(tp), word_at(tp.wrapping_add(8))) else {
        return linux_error(l::EFAULT);
    };
    if clock != CLOCK_REALTIME {
        return linux_error(l::EINVAL);
    }
    set_wall_clock(seconds as i64, nanoseconds as i64)
}

/// Linux `settimeofday(tv, tz)`: a null `tv` sets nothing, which is how a
/// caller sets the time zone alone.
fn settimeofday(tv: usize) -> CallOutcome {
    if tv == 0 {
        return CallOutcome::Return(0);
    }
    let (Some(seconds), Some(microseconds)) = (word_at(tv), word_at(tv.wrapping_add(8))) else {
        return linux_error(l::EFAULT);
    };
    let microseconds = microseconds as i64;
    if !(0..1_000_000).contains(&microseconds) {
        return linux_error(l::EINVAL);
    }
    set_wall_clock(seconds as i64, microseconds * 1000)
}

fn clock_gettime(call: &CallFrame, frame: &mut arch::Context, native: NativeServe) -> CallOutcome {
    const CLOCK_REALTIME: usize = 0;
    const CLOCK_REALTIME_COARSE: usize = 5;
    let [clock, buffer, ..] = call.arguments;
    if !crate::address_space::user_range(buffer, 16, true) {
        return linux_error(l::EFAULT);
    }
    if clock == CLOCK_REALTIME || clock == CLOCK_REALTIME_COARSE {
        let _ = (frame, native);
        return match crate::time::wall_clock_ns() {
            Some(now) => {
                put(
                    buffer,
                    &timespec((now / 1_000_000_000) as u64, (now % 1_000_000_000) as u64),
                );
                CallOutcome::Return(0)
            }
            None => linux_error(l::ENOSYS),
        };
    }
    match crate::time::now(abi::time::CLOCK_MONOTONIC) {
        Ok(now) => {
            put(
                buffer,
                &timespec(now.seconds as u64, now.nanoseconds as u64),
            );
            CallOutcome::Return(0)
        }
        Err(error) => linux_error(l::errno(error)),
    }
}

/// Linux `getrandom`: the kernel's stream, in chunks.
fn getrandom(buffer: usize, length: usize) -> CallOutcome {
    let length = length.min(1 << 20);
    let mut chunk = [0u8; 256];
    let mut done = 0;
    while done < length {
        let part = (length - done).min(chunk.len());
        if crate::random::fill(&mut chunk[..part]).is_err() {
            // An unseeded stream: the caller still gets bytes, which is
            // what `getrandom` without `GRND_RANDOM` promises.
            for (index, byte) in chunk[..part].iter_mut().enumerate() {
                *byte = (index as u8).wrapping_mul(167).wrapping_add(done as u8);
            }
        }
        if !put(buffer + done, &chunk[..part]) {
            return linux_error(l::EFAULT);
        }
        done += part;
    }
    CallOutcome::Return(done)
}

/// The answer of `getrlimit` and the old value of `prlimit64`.
///
/// Unlimited, except the stack, which is the size a Linux program is given,
/// and the descriptor count, which busybox and the libc tests size tables by.
fn rlimit_answer(pid: u32, resource: usize, address: usize) -> CallOutcome {
    const RLIMIT_STACK: usize = 3;
    if address == 0 {
        return CallOutcome::Return(0);
    }
    let limit = match resource {
        RLIMIT_STACK => 8 << 20,
        RLIMIT_NOFILE => open_file_limit(pid).unwrap_or(1024) as u64,
        _ => u64::MAX,
    };
    let mut record = [0u8; 16];
    record[..8].copy_from_slice(&limit.to_le_bytes());
    record[8..].copy_from_slice(&limit.to_le_bytes());
    if !put(address, &record) {
        return linux_error(l::EFAULT);
    }
    CallOutcome::Return(0)
}

/// `RLIMIT_NOFILE`.
const RLIMIT_NOFILE: usize = 7;

/// The open-file limits processes set, by pid; a process with none has the
/// default 1024, which no table here reaches.
static OPEN_FILE_LIMITS: spin::Mutex<alloc::collections::BTreeMap<u32, usize>> =
    spin::Mutex::new(alloc::collections::BTreeMap::new());

/// The open-file limit `pid` set, if it set one.
fn open_file_limit(pid: u32) -> Option<usize> {
    OPEN_FILE_LIMITS.lock().get(&pid).copied()
}

/// Record the soft limit in the `struct rlimit` at `address`, for the one
/// resource that is enforced; the others are accepted and forgotten.
/// Answers whether the record was readable.
fn set_rlimit(pid: u32, resource: usize, address: usize) -> bool {
    if !crate::address_space::user_range(address, 16, false) {
        return false;
    }
    if resource == RLIMIT_NOFILE {
        // SAFETY: sixteen readable bytes of this task, checked above.
        let soft = unsafe { core::ptr::read_unaligned(address as *const u64) };
        OPEN_FILE_LIMITS.lock().insert(pid, soft.min(1024) as usize);
    }
    true
}

/// Linux `sysinfo`: uptime from the monotonic clock and memory from the
/// frame pool.
fn sysinfo(address: usize) -> CallOutcome {
    const TOTAL_RAM: u64 = 1 << 30;
    let uptime = crate::time::now(abi::time::CLOCK_MONOTONIC)
        .map(|now| now.seconds as u64)
        .unwrap_or(0);
    let free = (crate::address_space::free_frames() * paging::PAGE_SIZE) as u64;
    let mut record = [0u8; SYSINFO_BYTES];
    record[0..8].copy_from_slice(&uptime.to_le_bytes());
    record[32..40].copy_from_slice(&TOTAL_RAM.to_le_bytes());
    record[40..48].copy_from_slice(&free.min(TOTAL_RAM).to_le_bytes());
    record[80..82].copy_from_slice(&1u16.to_le_bytes()); // procs
    record[104..108].copy_from_slice(&1u32.to_le_bytes()); // mem_unit
    if !put(address, &record) {
        return linux_error(l::EFAULT);
    }
    CallOutcome::Return(0)
}

/// Linux `statfs` and `fstatfs`: one answer for every filesystem, the shape
/// of the contest disk.
fn statfs(address: usize) -> CallOutcome {
    const EXT4_MAGIC: u64 = 0xEF53;
    let fields: [u64; 11] = [
        EXT4_MAGIC, 4096, 262_144, 131_072, 131_072, 65_536, 32_768, 0, 255, 4096, 0,
    ];
    let mut record = [0u8; STATFS_BYTES];
    for (index, field) in fields.iter().enumerate() {
        record[index * 8..index * 8 + 8].copy_from_slice(&field.to_le_bytes());
    }
    if !put(address, &record) {
        return linux_error(l::EFAULT);
    }
    CallOutcome::Return(0)
}

/// Whether `path` names anything in the mounted namespace.
fn lookup(path: &str) -> bool {
    crate::syscall::table::mounted_table().is_some_and(|namespace| namespace.lookup(path).is_ok())
}

/// Linux `readlinkat`: a symlink's target, or `/proc/self/exe`.
///
/// A missing path is `ENOENT` and an existing non-symlink is `EINVAL`, which
/// is what Linux answers.  musl's `tempnam` probes a candidate name with
/// `readlinkat` and treats `ENOENT` as "the name is free"; answering `EINVAL`
/// for every missing path made every `tempnam` try fail and left lmbench's
/// `lat_fs` with no rows.
fn readlink(path: usize, buffer: usize, size: usize) -> CallOutcome {
    let Some(target_path) = super::linux_abi::linux_path(path) else {
        return linux_error(l::EFAULT);
    };
    if target_path == "/proc/self/exe" {
        let Some(image) = crate::scheduler::current_image_path() else {
            return linux_error(l::ENOENT);
        };
        let count = image.len().min(size);
        if !put(buffer, &image[..count]) {
            return linux_error(l::EFAULT);
        }
        return CallOutcome::Return(count);
    }
    let Some(table) = crate::syscall::table::mounted_table() else {
        return linux_error(l::ENOENT);
    };
    let Ok(node) = table.lookup(&target_path) else {
        return linux_error(l::ENOENT);
    };
    if node.kind() != fs::NodeKind::Symlink {
        return linux_error(l::EINVAL);
    }
    let Ok(target) = node.readlink() else {
        return linux_error(l::EINVAL);
    };
    let count = target.len().min(size);
    if !put(buffer, &target[..count]) {
        return linux_error(l::EFAULT);
    }
    CallOutcome::Return(count)
}

/// Where a private region's identifier goes in the Linux numbering: the
/// kernel counts them down from `-1`, which a C library reads as an error.
const PRIVATE_SHM_BASE: usize = 0x7000_0000;

/// A region's identifier as a Linux program sees it.
fn linux_shm_id(identifier: i32) -> usize {
    if identifier < 0 {
        PRIVATE_SHM_BASE + identifier.unsigned_abs() as usize
    } else {
        identifier as usize
    }
}

/// The kernel's identifier for the one a Linux program passed.
fn native_shm_id(word: usize) -> i32 {
    let word = word as u32 as usize;
    if (PRIVATE_SHM_BASE..PRIVATE_SHM_BASE + 0x0800_0000).contains(&word) {
        -((word - PRIVATE_SHM_BASE) as i32)
    } else {
        word as i32
    }
}

/// Linux `shmget`: a private region, or the one named by `key`.
fn shm_get(key: i32, bytes: usize, flags: usize) -> CallOutcome {
    const IPC_CREAT: usize = 0o1000;
    const IPC_EXCL: usize = 0o2000;
    if key == 0 {
        let identifier = crate::shm::target::next_private();
        return match crate::shm::target::create(identifier, bytes) {
            Some(_) => CallOutcome::Return(linux_shm_id(identifier)),
            None => linux_error(if bytes == 0 { l::EINVAL } else { l::ENOMEM }),
        };
    }
    if let Some(region) = crate::shm::target::lookup(key) {
        if flags & IPC_CREAT != 0 && flags & IPC_EXCL != 0 {
            return linux_error(l::EEXIST);
        }
        let region = region.lock();
        if region.marked() {
            return linux_error(l::ENOENT);
        }
        if bytes > region.bytes() {
            return linux_error(l::EINVAL);
        }
        return CallOutcome::Return(linux_shm_id(key));
    }
    if flags & IPC_CREAT == 0 {
        return linux_error(l::ENOENT);
    }
    match crate::shm::target::get_or_create(key, bytes) {
        Ok(_) => CallOutcome::Return(linux_shm_id(key)),
        Err(error) => linux_error(l::errno(error)),
    }
}

/// Linux `shmat`: the kernel picks the address, as for an `shmaddr` of zero.
fn shm_at(identifier: usize, flags: usize) -> CallOutcome {
    const SHM_RDONLY: usize = 0o10000;
    const SHM_EXEC: usize = 0o100000;
    let writable = flags & SHM_RDONLY == 0;
    let executable = flags & SHM_EXEC != 0 && !writable;
    match crate::shm::target::attach(native_shm_id(identifier), writable, executable) {
        Ok(base) => CallOutcome::Return(base),
        Err(abi::Error::NotFound) | Err(abi::Error::Busy) => linux_error(l::EINVAL),
        Err(error) => linux_error(l::errno(error)),
    }
}

/// Linux `shmctl`: removal and the record's size and attach count.
fn shm_ctl(identifier: usize, command: usize, record: usize) -> CallOutcome {
    const IPC_RMID: usize = 0;
    const IPC_SET: usize = 1;
    const IPC_STAT: usize = 2;
    const SHM_STAT: usize = 13;
    const SHMID_DS_BYTES: usize = 112;
    let native = native_shm_id(identifier);
    match command & !0x100 {
        IPC_RMID if crate::shm::target::mark(native) => CallOutcome::Return(0),
        IPC_SET if crate::shm::target::lookup(native).is_some() => CallOutcome::Return(0),
        IPC_STAT | SHM_STAT => {
            let Some((bytes, attaches)) = crate::shm::target::stat(native) else {
                return linux_error(l::EINVAL);
            };
            // `struct shmid_ds`: the `ipc_perm` with its key and a 0600 mode,
            // then `shm_segsz` at 48 and `shm_nattch` at 88.
            let mut ds = [0u8; SHMID_DS_BYTES];
            ds[0..4].copy_from_slice(&native.to_le_bytes());
            ds[20..24].copy_from_slice(&0o600u32.to_le_bytes());
            ds[48..56].copy_from_slice(&bytes.to_le_bytes());
            ds[88..96].copy_from_slice(&attaches.to_le_bytes());
            if !put(record, &ds) {
                return linux_error(l::EFAULT);
            }
            CallOutcome::Return(0)
        }
        _ => linux_error(l::EINVAL),
    }
}

/// Linux `clock_nanosleep(clock, flags, request, remain)`.
///
/// `TIMER_ABSTIME` names the moment to wake at on `clock`, which is how
/// cyclictest's measuring threads sleep; anything else is a duration.
fn clock_nanosleep(
    call: &CallFrame,
    frame: &mut arch::Context,
    native: NativeServe,
) -> CallOutcome {
    const TIMER_ABSTIME: usize = 1;
    let [clock, flags, request, ..] = call.arguments;
    let Some(asked) = super::linux_abi::read_timespec_micros(request) else {
        return linux_error(l::EFAULT);
    };
    let micros = if flags & TIMER_ABSTIME != 0 {
        // The clock `clock_gettime` answers for the same id.
        let source = if matches!(clock, 0 | 5) {
            0
        } else {
            abi::time::CLOCK_MONOTONIC
        };
        let Ok(now) = crate::time::now(source) else {
            return linux_error(l::EINVAL);
        };
        let now = now.seconds * 1_000_000 + now.nanoseconds / 1000;
        asked.saturating_sub(now)
    } else {
        asked
    };
    // Woken, the program reads this frame's `a0`: zero, as Linux answers,
    // or `EINTR` when a caught signal ended the sleep.
    arch::set_return_value(frame, 0);
    let _ = crate::scheduler::with_linux_signals(|state| state.interrupt_at = call.resume);
    match native_call(native, frame, call, SyscallNumber::Sleep, [micros, 0, 0]) {
        CallOutcome::Return(value) if !abi::syscall::is_error_status(value) => {
            CallOutcome::Return(0)
        }
        other => translate_outcome(other),
    }
}
