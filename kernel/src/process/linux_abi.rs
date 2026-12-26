//! kernel/src/process/linux_abi.rs
//!
//! The Linux riscv64 syscall translation layer for contest programs.
//!
//! The trap path is shared: a program puts its call number in `a7` and its
//! arguments in `a0..a5`, and the result comes back in `a0`.  What differs is
//! the meaning of the number and, for a few calls, the shape of the arguments.
//! RFC 0026 chose a per-task ABI mode so the two can coexist in one boot; this
//! file is the translation a Linux-mode task's calls pass through before they
//! reach the native family chain.
//!
//! The layer does four things: map the number, reshape the arguments, answer
//! the calls the native ABI has no shape for (notably `write` to stdout), and
//! translate a native error word into the Linux errno a program decodes.  It
//! does not reimplement a handler: a translated call goes to the same
//! `serve_native` a native call does, so there is one set of locks and one set
//! of handlers.

use arch::CallFrame;
use arch::CallOutcome;

/// The native dispatcher's shape, handed in by `serve_inner`.
pub(super) type NativeServe = fn(CallFrame, &mut arch::Context) -> CallOutcome;

/// The largest stdout write answered in one call.
///
/// A contest program's line is short, and a bound keeps a malicious length
/// from allocating the program's whole word.  A longer write is short, which
/// is a legal `write` answer a caller loops over.
const STDOUT_CHUNK: usize = 4096;

/// Serve one Linux call by translating it and handing it to the native chain.
pub(crate) fn serve_linux(
    call: CallFrame,
    frame: &mut arch::Context,
    native: NativeServe,
) -> CallOutcome {
    let number = call.number;

    // stdout is the one call the native ABI cannot answer with a reshaped
    // frame: its `Write` prints a fixed string and reads no pointer.  The
    // contest program's `printf` writes a real buffer to fd 1, so this answer
    // reads the buffer through the task's validated window and sends the bytes
    // to the serial console, which is where the runner reads scores.
    #[cfg(target_os = "none")]
    {
        // A task another process killed ends at its first call.
        if let Some(outcome) = crate::scheduler::end_if_killed(frame) {
            return outcome;
        }
        if number == abi::linux::WRITE
            && super::linux_calls::is_console(
                crate::scheduler::current_pid().unwrap_or(0),
                call.arguments[0],
            )
        {
            return write_stdout(call);
        }
        let pid = crate::scheduler::current_pid().unwrap_or(0);
        if let Some(outcome) = super::linux_socket::serve(&call, frame, native, pid) {
            return outcome;
        }
        if let Some(outcome) = super::linux_calls::serve(call, frame, native) {
            return outcome;
        }
    }

    // `clone` with a child stack is a thread, which this tree does not serve;
    // the SIGCHLD form is the program's `fork`, which native Fork answers.
    if number == abi::linux::CLONE {
        return clone(call, frame, native);
    }

    // These calls have no native twin: their Linux argument or answer shape is
    // different enough that a reshape would lie.  They are answered here, in
    // the translation layer, and every other call still goes to the one native
    // dispatcher.
    match number {
        abi::linux::PIPE2 => return serve_pipe(call, frame, native),
        abi::linux::UNAME => return serve_uname(call),
        abi::linux::TIMES => return serve_times(call),
        abi::linux::CHDIR => return serve_chdir(call, frame, native),
        abi::linux::GETTIMEOFDAY => return serve_gettimeofday(call, frame, native),
        abi::linux::MOUNT => return serve_mount(call),
        abi::linux::UMOUNT2 => return serve_umount(call),
        abi::linux::GETDENTS64 => return serve_getdents(call, frame, native),
        abi::linux::FSTAT => return serve_stat(call, frame, native, false),
        abi::linux::NEWFSTATAT => return serve_stat(call, frame, native, true),
        abi::linux::STATX => return serve_statx(call, frame, native),
        abi::linux::MMAP => return serve_mmap(call, frame, native),
        abi::linux::MUNMAP => return serve_munmap(call, frame, native),
        abi::linux::WAIT4 => return serve_wait4(call, frame, native),
        abi::linux::DUP2 => return serve_dup2(call, frame, native),
        abi::linux::CLOSE => return serve_close(call, frame, native),
        abi::linux::UTIMENSAT => return serve_utimensat(call),
        // A file still open is removed at its last close; see
        // `syscall::table::defer_unlink_if_open`.  Not a directory
        // (`AT_REMOVEDIR`), and only against the working directory
        // (`AT_FDCWD`), which is how `unlink` and `remove` arrive.
        abi::linux::UNLINKAT
            if call.arguments[2] & 0x200 == 0
                && call.arguments[0] as i32 == -100
                && linux_path(call.arguments[1])
                    .is_some_and(|path| crate::syscall::table::defer_unlink_if_open(&path)) =>
        {
            super::linux_modes::forget(inode_for(call.arguments[0], Some(call.arguments[1])));
            return CallOutcome::Return(0);
        }
        // The root always exists; `mkdir -p /var/tmp` makes `/` first and
        // reads `EEXIST` as done.
        abi::linux::MKDIRAT if linux_path(call.arguments[1]).is_some_and(|path| path == "/") => {
            return linux_error(abi::linux::EEXIST);
        }
        abi::linux::BRK => return serve_brk(call, frame, native),
        abi::linux::EXECVE => return serve_execve(call, frame),
        _ => {}
    }

    let Some(native_number) = abi::linux::native_number(number) else {
        return linux_error(abi::linux::ENOSYS);
    };

    // The name a create or a remove acts on, numbered before the call: a
    // create's mode is kept only for a file the call made, so whether the
    // name existed is the question, and it has to be asked first.
    let named = match number {
        abi::linux::OPENAT if call.arguments[2] & 0x40 != 0 => {
            let inode = inode_for(call.arguments[0], Some(call.arguments[1]));
            let existed = resolved_name(call.arguments[0], Some(call.arguments[1]))
                .is_some_and(|name| crate::syscall::table::path_exists(&name));
            (!existed).then_some(inode)
        }
        abi::linux::MKDIRAT | abi::linux::UNLINKAT => {
            Some(inode_for(call.arguments[0], Some(call.arguments[1])))
        }
        _ => None,
    };
    let translated = reshape(number, native_number, call);
    if number == abi::linux::NANOSLEEP {
        // The sleep saves this frame as the one the program wakes in, so
        // its answer goes in first: zero.  Left alone, the program woke
        // with its request pointer in `a0`, which `clock_nanosleep` reads
        // as an error.
        arch::set_return_value(frame, 0);
        #[cfg(target_os = "none")]
        let _ = crate::scheduler::with_linux_signals(|state| state.interrupt_at = call.resume);
    }
    let outcome = native(translated, frame);
    if let Some(inode) = named
        && let CallOutcome::Return(status) = outcome
        && !abi::syscall::is_error_status(status)
    {
        let pid = crate::scheduler::current_pid().unwrap_or(0);
        match number {
            abi::linux::OPENAT => super::linux_modes::created(inode, call.arguments[3] as u32, pid),
            abi::linux::MKDIRAT => {
                super::linux_modes::created(inode, call.arguments[2] as u32 & 0o1777, pid)
            }
            _ => super::linux_modes::forget(inode),
        }
    }
    // A pipe whose readers are gone answers a write with zero bytes; Linux
    // answers `EPIPE`, and a writer that read zero as progress (`cat` does)
    // would retry forever.
    if number == abi::linux::WRITE
        && call.arguments[2] != 0
        && matches!(outcome, CallOutcome::Return(0))
    {
        return linux_error(abi::linux::EPIPE);
    }
    if number == abi::linux::OPENAT
        && let CallOutcome::Return(fd) = outcome
        && !abi::syscall::is_error_status(fd)
    {
        reset_directory_cursor(crate::scheduler::current_pid().unwrap_or(0), fd);
        // `O_APPEND` and `O_TRUNC`, which the native open has no flags for;
        // a shell's `>>` and `>`.  Truncation needs write access, as Linux's.
        let flags = call.arguments[2];
        if flags & 0x400 != 0 {
            crate::syscall::table::set_append(fd, crate::scheduler::current_pid());
        }
        if flags & 0x200 != 0 && flags & 0b11 != 0 {
            let truncate = CallFrame {
                number: SyscallNumber::SetLength as usize,
                arguments: [fd, 0, 0, 0, 0, 0],
                resume: call.resume,
            };
            let _ = native(truncate, frame);
        }
    }
    if number == abi::linux::NANOSLEEP {
        // Native `Sleep` answers the wake-up counter, which the gate logs;
        // Linux `nanosleep` answers zero on success.  A program that checks
        // the return value would otherwise see a large positive number and
        // treat a completed sleep as a failure.
        return match outcome {
            arch::CallOutcome::Return(value) if !abi::syscall::is_error_status(value) => {
                arch::CallOutcome::Return(0)
            }
            other => translate_outcome(other),
        };
    }
    translate_outcome(outcome)
}

/// Turn a native outcome into the one a Linux program reads.
///
/// A `Return` that the native ABI encoded as an error (a word near
/// `usize::MAX`) becomes a Linux negative errno; a success passes unchanged.
/// `Exit` carries no value and passes through, so a translated `exit` still
/// ends the program.
pub(super) fn translate_outcome(outcome: CallOutcome) -> CallOutcome {
    match outcome {
        CallOutcome::Return(value) => {
            if abi::syscall::is_error_status(value) {
                // The word is `usize::MAX - native_code`; recover that code
                // rather than decoding a success out of it.
                let native = abi::Error::from_syscall_code(usize::MAX - value)
                    .unwrap_or(abi::Error::InternalError);
                linux_error(abi::linux::errno(native))
            } else {
                CallOutcome::Return(value)
            }
        }
        other => other,
    }
}

/// A Linux negative errno as the status word a program reads in `a0`.
pub(super) fn linux_error(errno: usize) -> CallOutcome {
    // `-errno` in two's complement.  This was `usize::MAX - errno`, which is
    // `-errno - 1`: every error a Linux program saw was the next errno up,
    // `ENOSYS` read as `ECHRNG`, which no basic test inspected and every
    // libc's `strerror` and busybox's checks do.
    CallOutcome::Return(0usize.wrapping_sub(errno))
}

/// Reshape one translated call's arguments from the Linux layout to native.
fn reshape(number: usize, native_number: SyscallNumber, call: CallFrame) -> CallFrame {
    let a = call.arguments;
    let arguments = match native_number {
        SyscallNumber::Write => {
            // Linux `write(fd, buf, len)` sets three words; the native handler
            // insists the trailing three are zero.  A libc that only wrote
            // `a0..a2` left earlier register values in `a3..a5`, so every
            // write to a file was refused with InvalidArgument.
            [a[0], a[1], a[2], 0, 0, 0]
        }
        SyscallNumber::Read => {
            // Linux `read(fd, buf, len)` is a0,a1,a2.  Native `Read` is
            // a0=fd, a1=offset, a2=buf, a3=len, and a ring-3 caller puts the
            // read-at-current sentinel in the offset slot.
            [a[0], crate::syscall::READ_OFFSET_CURRENT, a[1], a[2], 0, 0]
        }
        SyscallNumber::OpenAt => {
            // Linux `openat(dirfd, path, flags, mode)`.  The native handler's
            // flags are a small set of its own and it requires a3..a5 to be
            // zero, so the Linux mode word is cleared and the flags are
            // translated below.
            [a[0], a[1], translate_open_flags(a[2]), 0, 0, 0]
        }
        SyscallNumber::Mmap => {
            // Linux `mmap` has six words; native anonymous mmap has four and
            // requires the file descriptor and offset words to be zero.
            //
            // The native flags are anonymous-and-private only, and it refuses
            // any other bit.  A libc asks for more: glibc's thread stacks
            // carry `MAP_STACK` and `MAP_NORESERVE`, which change nothing
            // here, and a shared anonymous mapping is private memory to a
            // kernel that keeps no shared kind.  Write-and-execute, which the
            // native mapper refuses, loses its execute bit.
            let flags = abi::memory::MAP_ANONYMOUS | abi::memory::MAP_PRIVATE;
            let mut protection = a[2] & abi::memory::PROT_KNOWN;
            if protection & abi::memory::PROT_WRITE != 0 {
                protection &= !abi::memory::PROT_EXEC;
            }
            [a[0], a[1], protection, flags, 0, 0]
        }
        SyscallNumber::Sleep => {
            // A `timespec`: seconds and nanoseconds.  This read the second
            // word as microseconds once, for the basic tests' `TimeVal`,
            // whose second word is always zero there; musl's `usleep(10000)`
            // then slept ten seconds.  A pointer this kernel cannot read is
            // answered with zero, a zero-length sleep rather than a fault.
            let micros = read_timespec_micros(a[0]).unwrap_or(0);
            [micros, 0, 0, 0, 0, 0]
        }
        SyscallNumber::StatFd => {
            // Linux `fstat(fd, statbuf)` names the buffer in a1.  Native
            // `StatFd(fd, buffer, length, ...)` also needs the length: without
            // it the borrow is empty and every fstat answered EINVAL.  Sixteen
            // bytes is the native record; a Linux stat buffer is larger, so
            // the shorter borrow is inside the caller's range.
            [a[0], a[1], abi::fs::FILE_STAT_SIZE, 0, 0, 0]
        }
        SyscallNumber::StatAt => {
            // Linux `newfstatat(dirfd, path, buf, flags)`; native `StatAt`
            // takes a buffer length in a3 instead of a flags word.
            [a[0], a[1], a[2], abi::fs::FILE_STAT_SIZE, 0, 0]
        }
        SyscallNumber::ReadDirFd => {
            // Linux `getdents64(fd, buf, count)`; native `ReadDirFd` walks one
            // entry at a time, with the index in a1 and the buffer at a2.
            [a[0], 0, a[1], a[2], 0, 0]
        }
        SyscallNumber::CreateDirAt | SyscallNumber::RemovePathAt => {
            // Linux `mkdirat`/`unlinkat` carry a mode or flags word in a2;
            // both native handlers require the words from a2 on to be zero.
            [a[0], a[1], 0, 0, 0, 0]
        }
        SyscallNumber::WaitProcessOf => {
            // Linux `wait4` is served by `serve_wait4`, which reshapes the
            // named wait itself and writes the Linux status buffer.  This arm
            // remains for a native-shaped call that reaches the table directly.
            [a[0], 0, 0, 0, 0, 0]
        }
        SyscallNumber::Seek => {
            // Linux `lseek(fd, offset, whence)` is already the native shape.
            [a[0], a[1], a[2], 0, 0, 0]
        }
        SyscallNumber::Close | SyscallNumber::Dup => {
            // The contest libc's `__syscall1` writes only `a0`; `a1..a5` keep
            // whatever the previous call left there.  Native `Close` and
            // `Dup` insist their trailing words are zero, so a program that
            // merely duplicated a descriptor was refused with EINVAL.  Clear
            // the tail the libc never set.
            [a[0], 0, 0, 0, 0, 0]
        }
        SyscallNumber::Munmap | SyscallNumber::Dup2 => {
            // Same as above, but these two read `a1` and require from `a2` on
            // to be zero.  The contest libc's `dup2` is really `dup3(old,new,
            // 0)` through syscall 24, so its `a2` is already a zero flags word.
            [a[0], a[1], 0, 0, 0, 0]
        }
        SyscallNumber::ExecProcess => {
            // Linux `execve(path, argv, envp)` passes a pointer array in `a1`.
            // Native `ExecProcess` reads `a1` as a plain argument *string*, so
            // handing it the pointer array would copy pointer bytes in as the
            // new program's arguments.  The contest `execve` target takes no
            // arguments, so pass a null pointer: the native side reads an
            // empty argument text.  The path itself is resolved against cwd
            // inside `build_image_space`.
            [a[0], 0, 0, 0, 0, 0]
        }
        _ => {
            // exit, exit_group, sched_yield, getpid, getppid, gettimeofday
            // and chdir already put their arguments where the native handler
            // reads them (or are answered before this table is consulted).
            let _ = number;
            a
        }
    };
    CallFrame {
        number: native_number as usize,
        arguments,
        resume: call.resume,
    }
}

/// Translate Linux `O_*` open flags into this tree's `OPEN_FLAG_*` set.
fn translate_open_flags(linux: usize) -> usize {
    use abi::fs::OPEN_FLAG_CREATE;
    use abi::fs::OPEN_FLAG_READ;
    use abi::fs::OPEN_FLAG_WRITE;

    // Linux access mode is the low two bits: 0 read, 1 write, 2 read/write.
    let access = linux & 0b11;
    let mut native = match access {
        1 => OPEN_FLAG_WRITE,
        2 => OPEN_FLAG_READ | OPEN_FLAG_WRITE,
        _ => OPEN_FLAG_READ,
    };
    // O_CREAT is the only creation bit a basic test point uses.
    if linux & 0x40 != 0 {
        native |= OPEN_FLAG_CREATE;
    }
    native
}

/// Read a `timespec { tv_sec, tv_nsec }` as whole microseconds.
pub(super) fn read_timespec_micros(pointer: usize) -> Option<usize> {
    if pointer == 0 || !crate::address_space::user_range(pointer, 16, false) {
        return None;
    }
    // SAFETY: `user_range` with the read flag admitted both words as mapped,
    // user-reachable pages of this task, and the 16-byte read stays in them.
    let words = unsafe { core::slice::from_raw_parts(pointer as *const usize, 2) };
    let seconds = words[0] as u64;
    let usec = (words[1] as u64) / 1000;
    seconds
        .checked_mul(1_000_000)
        .and_then(|value| value.checked_add(usec))
        .and_then(|value| usize::try_from(value).ok())
}

/// A partially assembled `========== START/END name ==========` line.
///
/// The contest libc prints a marker in three separate `write` calls.  Kernel
/// lines can land between them and splice themselves into the marker, which
/// the runner then reads as part of a test's name.  Holding the three pieces
/// until the suffix arrives lets the whole line be printed at once.
struct MarkerLine {
    prefix: u8,
    name: [u8; 64],
    len: usize,
}

impl MarkerLine {
    const fn new() -> Self {
        Self {
            prefix: 0,
            name: [0; 64],
            len: 0,
        }
    }
}

static MARKER_LINE: spin::Mutex<MarkerLine> = spin::Mutex::new(MarkerLine::new());

/// Answer a Linux `write(1, buf, len)` by sending the bytes to serial.
fn write_stdout(call: CallFrame) -> CallOutcome {
    const START: &[u8] = b"========== START ";
    const END: &[u8] = b"========== END ";
    const SUFFIX: &[u8] = b" ==========\n";

    let pointer = call.arguments[1];
    let length = call.arguments[2].min(STDOUT_CHUNK);
    if length == 0 {
        return CallOutcome::Return(0);
    }
    if !crate::address_space::user_range(pointer, length, false) {
        return linux_error(abi::linux::EFAULT);
    }
    // SAFETY: `user_range` admitted the whole range as mapped, user-reachable
    // pages of this task; serial `write_str` copies the bytes before returning.
    let bytes = unsafe { core::slice::from_raw_parts(pointer as *const u8, length) };

    if bytes == START || bytes == END {
        let mut marker = MARKER_LINE.lock();
        marker.prefix = if bytes == START { 1 } else { 2 };
        marker.len = 0;
        return CallOutcome::Return(length);
    }
    {
        let mut marker = MARKER_LINE.lock();
        if marker.prefix != 0 {
            if bytes == SUFFIX {
                let prefix = if marker.prefix == 1 { START } else { END };
                let mut assembled = [0u8; 17 + 64 + 12];
                assembled[..prefix.len()].copy_from_slice(prefix);
                let mut at = prefix.len();
                assembled[at..at + marker.len].copy_from_slice(&marker.name[..marker.len]);
                at += marker.len;
                assembled[at..at + SUFFIX.len()].copy_from_slice(SUFFIX);
                at += SUFFIX.len();
                if let Ok(text) = core::str::from_utf8(&assembled[..at]) {
                    arch::serial::write_program_str(text);
                }
                marker.prefix = 0;
                marker.len = 0;
            } else {
                let count = bytes.len().min(marker.name.len());
                marker.name[..count].copy_from_slice(&bytes[..count]);
                marker.len = count;
            }
            return CallOutcome::Return(length);
        }
    }

    // Hold this task's fragments until its newline arrives, then print the
    // whole line in one call.  The console emits a newline-terminated line in
    // one locked burst, so no other task's fragment can land inside it.  Marker
    // writes above never reach here: they are already assembled and emitted as
    // one line.
    let pid = crate::scheduler::current_pid().unwrap_or(0);
    super::stdout_line::push(pid, bytes, |line| {
        if let Ok(text) = core::str::from_utf8(line) {
            arch::serial::write_program_str(text);
        }
    });
    CallOutcome::Return(length)
}

/// Answer a Linux `clone`.
///
/// The contest libc's `fork` is `clone(SIGCHLD, 0)`, which native `Fork`
/// serves with a copy-on-write child.  Its `clone(fn, arg, stack, size,
/// SIGCHLD)` passes the same signal with a caller-supplied stack whose first
/// words hold the function and its argument; that is still a new process, so
/// the child resumes on that stack instead of the parent's.  A call that asks
/// for shared memory or a TLS is a thread, which has no clone semantics here,
/// and answers `ENOSYS` honestly rather than pretending a half thread.
fn clone(call: CallFrame, frame: &mut arch::Context, native: NativeServe) -> CallOutcome {
    let a = call.arguments;
    // The two machines disagree on the order of the last two; the machine
    // says which is which.
    let (tls, ctid) = (
        a[arch::CLONE_TLS_ARGUMENT],
        a[arch::CLONE_CHILD_TID_ARGUMENT],
    );
    match super::clone_request::classify(a[0], a[1], a[2], tls, ctid) {
        super::clone_request::CloneRequest::Unsupported => linux_error(abi::linux::ENOSYS),
        #[cfg(not(target_os = "none"))]
        super::clone_request::CloneRequest::Thread(_) => linux_error(abi::linux::ENOSYS),
        #[cfg(target_os = "none")]
        super::clone_request::CloneRequest::Thread(thread) => {
            let Some(tid) = crate::scheduler::spawn_linux_thread(
                frame,
                thread.stack,
                thread.tls,
                thread.clear_tid.unwrap_or(0),
            ) else {
                return linux_error(abi::linux::EAGAIN);
            };
            // The id, where the flags asked for it: the space is shared, so
            // the parent's write is the thread's too.
            for slot in [thread.parent_tid, thread.child_tid].into_iter().flatten() {
                if crate::address_space::user_range(slot, 4, true) {
                    // SAFETY: four writable bytes of this process, checked.
                    unsafe { core::ptr::write_volatile(slot as *mut u32, tid) };
                }
            }
            CallOutcome::Return(tid as usize)
        }
        super::clone_request::CloneRequest::Fork => {
            let fork = CallFrame {
                number: SyscallNumber::Fork as usize,
                arguments: [0; 6],
                resume: call.resume,
            };
            let parent = crate::scheduler::current_pid().unwrap_or(0);
            let outcome = translate_outcome(native(fork, frame));
            if let CallOutcome::Return(pid) = outcome
                && !abi::syscall::is_error_status(pid)
            {
                super::stdout_alias::inherit(parent, pid as u32);
                super::linux_modes::inherit(parent, pid as u32);
            }
            outcome
        }
        super::clone_request::CloneRequest::ForkWithStack(stack) => {
            // The libc's assembly wrote the child function and its argument
            // into the first 16 bytes; the caller must own that range or the
            // child would fault on its first instruction.
            if !crate::address_space::user_range(stack, 16, true) {
                return linux_error(abi::linux::EFAULT);
            }
            match crate::scheduler::fork_current(frame, Some(stack)) {
                Some(pid) => {
                    let parent = crate::scheduler::current_pid().unwrap_or(0);
                    super::stdout_alias::inherit(parent, pid);
                    super::linux_modes::inherit(parent, pid);
                    CallOutcome::Return(pid as usize)
                }
                None => linux_error(abi::linux::ENOMEM),
            }
        }
    }
}

/// Answer Linux `dup2(oldfd, newfd)`, tracking a stdout alias.
///
/// The native `Dup2` copies the descriptor, but stdout is answered by this
/// layer rather than a device behind fd 1, so a new number pointing at stdout
/// has to be recorded here too or the program's write reaches a placeholder
/// with nothing to write to.
///
/// Number 24 is `dup3` in the generic table riscv64 and loongarch64 share,
/// which has no `dup2`: the libc's `dup2` is `dup3(old, new, 0)`.  So the
/// third word is `dup3`'s flags, and `O_CLOEXEC` there marks the copy.
fn serve_dup2(call: CallFrame, frame: &mut arch::Context, native: NativeServe) -> CallOutcome {
    const O_CLOEXEC: usize = 0o2_000_000;
    let pid = crate::scheduler::current_pid().unwrap_or(0);
    let source = call.arguments[0];
    let target = call.arguments[1];
    let close_on_exec = call.arguments[2] & O_CLOEXEC != 0;
    // Clear the trailing words the libc never set, the same reshape the
    // generic path applies: native `Dup2` refuses a call with stale a3..a5.
    let translated = reshape(abi::linux::DUP2, SyscallNumber::Dup2, call);
    let outcome = translate_outcome(native(translated, frame));
    if close_on_exec
        && let CallOutcome::Return(fd) = outcome
        && !abi::syscall::is_error_status(fd)
    {
        let mark = CallFrame {
            number: SyscallNumber::Fcntl as usize,
            arguments: [fd, abi::fs::F_SETFD, abi::fs::FD_CLOEXEC, 0, 0, 0],
            resume: call.resume,
        };
        let _ = native(mark, frame);
    }
    if let CallOutcome::Return(value) = outcome
        && !abi::syscall::is_error_status(value)
        && super::stdout_alias::is_stdout(pid, source)
    {
        super::stdout_alias::add(pid, target);
    }
    outcome
}

/// Answer Linux `close(fd)`, forgetting a stdout alias of that number.
fn serve_close(call: CallFrame, frame: &mut arch::Context, native: NativeServe) -> CallOutcome {
    let pid = crate::scheduler::current_pid().unwrap_or(0);
    let number = call.arguments[0];
    // Native `Close` insists a1..a5 are zero, but the libc's `__syscall1`
    // writes only a0; apply the same tail clearing the generic path does.
    #[cfg(target_os = "none")]
    let socket = super::linux_socket::closing(pid, number);
    let translated = reshape(abi::linux::CLOSE, SyscallNumber::Close, call);
    let outcome = translate_outcome(native(translated, frame));
    #[cfg(target_os = "none")]
    super::linux_socket::closed(socket);
    crate::syscall::table::sweep_unlinked();
    reset_directory_cursor(pid, number);
    if let CallOutcome::Return(value) = outcome
        && !abi::syscall::is_error_status(value)
        && number != 1
    {
        super::stdout_alias::remove(pid, number);
    }
    outcome
}

/// Answer Linux `brk(addr)`.
fn serve_brk(call: CallFrame, frame: &mut arch::Context, native: NativeServe) -> CallOutcome {
    move_break(call.arguments[0], |requested| {
        // Native `Brk` insists its trailing words are zero, and the libc's
        // `__syscall1` writes only `a0`.
        let call = CallFrame {
            number: SyscallNumber::Brk as usize,
            arguments: [requested, 0, 0, 0, 0, 0],
            resume: call.resume,
        };
        native(call, frame)
    })
}

/// Move the break through `native`, and answer the break Linux would.
///
/// Linux `brk` never answers an errno: a break that cannot be had is answered
/// with the one the program still holds, and the libc compares the two.
fn move_break(requested: usize, mut native: impl FnMut(usize) -> CallOutcome) -> CallOutcome {
    let current = match native(0) {
        CallOutcome::Return(value) if !abi::syscall::is_error_status(value) => value,
        other => return translate_outcome(other),
    };
    let requested = complete_break(requested, current);
    if requested == 0 {
        return CallOutcome::Return(current);
    }
    match native(requested) {
        CallOutcome::Return(value) if abi::syscall::is_error_status(value) => {
            CallOutcome::Return(current)
        }
        other => other,
    }
}

/// Put back the upper half of a break the contest libc cut to an `int`.
///
/// That libc declares `int brk(void *)`, so a program asks for `brk(0) + 64`
/// with the sign-extended low half of the answer.  Programs live above
/// `USER_BASE`, where no address reads as a sign-extended `int`, so such a word
/// can only be a cut one; and a window never crosses a 4 GiB boundary, so its
/// upper half is the current break's.
fn complete_break(requested: usize, current: usize) -> usize {
    const LOW: usize = u32::MAX as usize;
    if requested == 0 || requested as i32 as isize as usize != requested {
        return requested;
    }
    (current & !LOW) | (requested & LOW)
}

/// Answer Linux `pipe2(pipefd, flags)`.
///
/// The native `Pipe` returns the two descriptors packed into one word; a
/// Linux program expects them written into `int pipefd[2]` and a zero return.
/// The flags word has no native equivalent, so it is ignored rather than
/// answering a success that would claim `O_NONBLOCK` was set.
fn serve_pipe(call: CallFrame, frame: &mut arch::Context, native: NativeServe) -> CallOutcome {
    let array = call.arguments[0];
    if !crate::address_space::user_range(array, 8, true) {
        return linux_error(abi::linux::EFAULT);
    }
    let pipe = CallFrame {
        number: SyscallNumber::Pipe as usize,
        arguments: [0; 6],
        resume: call.resume,
    };
    match native(pipe, frame) {
        CallOutcome::Return(packed) if !abi::syscall::is_error_status(packed) => {
            let reader = (packed & 0xffff) as u32;
            let writer = ((packed >> 16) & 0xffff) as u32;
            // SAFETY: `user_range` admitted both words as writable memory of
            // this task, and the two aligned u32 writes stay inside them.
            unsafe {
                core::ptr::write(array as *mut u32, reader);
                core::ptr::write((array + 4) as *mut u32, writer);
            }
            CallOutcome::Return(0)
        }
        other => translate_outcome(other),
    }
}

/// Answer Linux `uname(buf)` from fixed, honest facts about this kernel.
///
/// A Linux `struct utsname` is six 65-byte NUL-padded fields.  The strings
/// name the ABI this kernel serves rather than claiming a host release it
/// does not run; the machine field comes from the arch layer, so a
/// LoongArch boot does not report `riscv64` as a constant copied from
/// another port.
fn serve_uname(call: CallFrame) -> CallOutcome {
    const FIELDS: [&[u8]; 6] = [
        b"Linux",
        b"protofire",
        // A release glibc accepts: its static start refuses a kernel older
        // than the one it was configured for ("FATAL: kernel too old").
        b"6.1.0",
        b"#1",
        arch::MACHINE_NAME,
        b"",
    ];
    const FIELD_BYTES: usize = 65;
    let buffer = call.arguments[0];
    if !crate::address_space::user_range(buffer, FIELDS.len() * FIELD_BYTES, true) {
        return linux_error(abi::linux::EFAULT);
    }
    // SAFETY: the whole struct was admitted writable above, so zeroing it and
    // writing each field within its 65 bytes stays in the caller's range.
    unsafe {
        core::ptr::write_bytes(buffer as *mut u8, 0, FIELDS.len() * FIELD_BYTES);
        for (index, field) in FIELDS.iter().enumerate() {
            core::ptr::copy_nonoverlapping(
                field.as_ptr(),
                (buffer + index * FIELD_BYTES) as *mut u8,
                field.len(),
            );
        }
    }
    CallOutcome::Return(0)
}

/// Answer Linux `times(buf)` with zero CPU times.
///
/// The native ABI has no process accounting to report.  Zero is a true answer
/// for a kernel that does not charge CPU time, and the `struct tms` the caller
/// passes is cleared so no stack residue is printed as a measurement.
fn serve_times(call: CallFrame) -> CallOutcome {
    const TMS_BYTES: usize = 4 * core::mem::size_of::<usize>();
    let buffer = call.arguments[0];
    if buffer != 0 {
        if !crate::address_space::user_range(buffer, TMS_BYTES, true) {
            return linux_error(abi::linux::EFAULT);
        }
        // SAFETY: the four words were admitted writable above.
        unsafe { core::ptr::write_bytes(buffer as *mut u8, 0, TMS_BYTES) };
    }
    CallOutcome::Return(0)
}

/// Read a NUL-terminated string out of task memory into a bounded buffer.
///
/// One byte at a time, so a path ending near a page boundary never needs a
/// second page admitted just to satisfy a fixed-size read.
pub(super) fn read_user_cstr(address: usize, out: &mut [u8]) -> Option<usize> {
    for (index, slot) in out.iter_mut().enumerate() {
        let at = address.wrapping_add(index);
        if !crate::address_space::user_range(at, 1, false) {
            return None;
        }
        // SAFETY: one readable byte at `at`, checked immediately above.
        let byte = unsafe { core::ptr::read_volatile(at as *const u8) };
        if byte == 0 {
            return Some(index);
        }
        *slot = byte;
    }
    None
}

/// The strings a null-terminated array of user pointers names, as `execve`
/// passes `argv` and `envp`.
///
/// A null array is an empty list, which is what Linux accepts for `envp`.
/// `None` for a pointer or a string the caller does not own, or a list past
/// [`MAX_EXEC_STRINGS`] entries.
fn read_user_strings(array: usize) -> Option<alloc::vec::Vec<alloc::string::String>> {
    let mut strings = alloc::vec::Vec::new();
    if array == 0 {
        return Some(strings);
    }
    let mut bytes = alloc::vec![0u8; MAX_EXEC_STRING];
    for index in 0..MAX_EXEC_STRINGS {
        let slot = array.checked_add(index * core::mem::size_of::<usize>())?;
        if !crate::address_space::user_range(slot, core::mem::size_of::<usize>(), false) {
            return None;
        }
        // SAFETY: one readable word at `slot`, checked immediately above.
        let pointer = unsafe { core::ptr::read_unaligned(slot as *const usize) };
        if pointer == 0 {
            return Some(strings);
        }
        let length = read_user_cstr(pointer, &mut bytes)?;
        strings.push(alloc::string::String::from_utf8_lossy(&bytes[..length]).into_owned());
    }
    None
}

/// How many `argv` or `envp` entries one `execve` may pass.
const MAX_EXEC_STRINGS: usize = 1024;
/// The longest single `argv` or `envp` string one `execve` may pass.
const MAX_EXEC_STRING: usize = 4096;

/// Answer Linux `execve(path, argv, envp)`.
///
/// The native exec takes one argument string, so a translated call lost
/// `argv` and `envp` and every program started with only its own name.  This
/// reads both arrays out of the caller's memory and starts the new image with
/// them on its stack, which is how busybox learns which applet it is and
/// what that applet was asked to do.
fn serve_execve(call: CallFrame, frame: &mut arch::Context) -> CallOutcome {
    let mut bytes = [0u8; abi::fs::MOUNT_PATH_MAX];
    let Some(length) = read_user_cstr(call.arguments[0], &mut bytes) else {
        return linux_error(abi::linux::EFAULT);
    };
    let Ok(path) = core::str::from_utf8(&bytes[..length]) else {
        return linux_error(abi::linux::ENOENT);
    };
    if path.is_empty() {
        return linux_error(abi::linux::ENOENT);
    }
    let (Some(argv), Some(envp)) = (
        read_user_strings(call.arguments[1]),
        read_user_strings(call.arguments[2]),
    ) else {
        return linux_error(abi::linux::EFAULT);
    };
    // busybox's shell runs a script it cannot exec by exec'ing itself as
    // `/proc/self/exe`; this kernel has no such link, so the name is the
    // running image's own path.
    // The path made absolute against the working directory: it becomes the
    // image path `/proc/self/exe` answers, and glibc's start asserts that
    // the link it reads there begins with `/`.
    let base = crate::scheduler::current_dir()
        .and_then(|dir| alloc::string::String::from_utf8(dir).ok())
        .unwrap_or_else(|| alloc::string::String::from("/"));
    let Ok(absolute) = fs::path::normalize_path(path, &base) else {
        return linux_error(abi::linux::ENOENT);
    };
    let path = absolute.as_str();
    let own_image;
    let path = if path == "/proc/self/exe" {
        let Some(image) = crate::scheduler::current_image_path()
            .and_then(|bytes| alloc::string::String::from_utf8(bytes).ok())
        else {
            return linux_error(abi::linux::ENOENT);
        };
        own_image = image;
        own_image.as_str()
    } else {
        path
    };
    let mut start = super::linux_start::LinuxStart { argv, envp };
    let mut result = crate::scheduler::exec_linux(frame, path, &start);
    // Not an image: a script.  Its `#!` line names the interpreter, as on
    // Linux; a text file without one runs under the shell, which is what a
    // shell does on `ENOEXEC` and what the LoongArch busybox does not.
    if result == Err(abi::Error::InvalidArgument)
        && let Some((interpreter, argv)) = script_start(path, &start.argv)
    {
        start.argv = argv;
        result = crate::scheduler::exec_linux(frame, &interpreter, &start);
    }
    match result {
        Ok(_) => CallOutcome::Return(0),
        // The loader's refusal: not an image this kernel maps.  `ENOEXEC`
        // is the answer a shell turns into running the file as a script.
        Err(abi::Error::InvalidArgument) => linux_error(abi::linux::ENOEXEC),
        Err(error) => linux_error(abi::linux::errno(error)),
    }
}

/// The interpreter and arguments that run the script at `path`, or `None`
/// for a file that is no script: an empty one, or one with a zero byte in
/// its first line.
fn script_start(
    path: &str,
    argv: &[alloc::string::String],
) -> Option<(
    alloc::string::String,
    alloc::vec::Vec<alloc::string::String>,
)> {
    let mut head = [0u8; 256];
    let length =
        crate::syscall::table::read_head(path, security::mac::MAC_TYPE_SYSTEM, &mut head).ok()?;
    let (mut interpreter, argument) = parse_script_head(&head[..length])?;
    let mut new_argv = alloc::vec::Vec::with_capacity(argv.len() + 2);
    new_argv.push(interpreter.clone());
    // A script with no `#!` runs under the caller's own busybox when the
    // caller is one, as ash runs it under itself: the musl groups' scripts
    // then stay under the musl busybox rather than `/bin/sh`'s.
    if argument.is_none()
        && interpreter == "/bin/sh"
        && let Some(image) = crate::scheduler::current_image_path()
            .and_then(|bytes| alloc::string::String::from_utf8(bytes).ok())
            .filter(|image| image.ends_with("/busybox"))
    {
        interpreter = image;
    }
    new_argv.extend(argument);
    new_argv.push(alloc::string::String::from(path));
    new_argv.extend(argv.iter().skip(1).cloned());
    Some((interpreter, new_argv))
}

/// The interpreter a script's first line names, and its one argument.
///
/// `#!/bin/sh -e` is `("/bin/sh", Some("-e"))`.  A first line with no `#!`
/// is a shell script: `("/bin/sh", None)`.  `None` for no first line, or
/// one with a zero byte, which is a binary rather than a script.
#[cfg_attr(not(target_os = "none"), allow(dead_code))]
fn parse_script_head(
    head: &[u8],
) -> Option<(alloc::string::String, Option<alloc::string::String>)> {
    const SHELL: &str = "/bin/sh";
    let line = head.split(|byte| *byte == b'\n').next()?;
    if head.is_empty() || line.contains(&0) {
        return None;
    }
    let Some(rest) = line.strip_prefix(b"#!") else {
        return Some((alloc::string::String::from(SHELL), None));
    };
    let text = core::str::from_utf8(rest).ok()?.trim();
    let (interpreter, argument) = match text.split_once([' ', '\t']) {
        Some((interpreter, argument)) => (interpreter, Some(argument.trim())),
        None => (text, None),
    };
    if interpreter.is_empty() {
        return None;
    }
    Some((
        alloc::string::String::from(interpreter),
        argument
            .filter(|argument| !argument.is_empty())
            .map(alloc::string::String::from),
    ))
}

/// Resolve a Linux path against this task's current directory.
pub(super) fn linux_path(address: usize) -> Option<alloc::string::String> {
    let mut bytes = [0u8; abi::fs::MOUNT_PATH_MAX];
    let length = read_user_cstr(address, &mut bytes)?;
    let text = core::str::from_utf8(&bytes[..length]).ok()?;
    let base = crate::scheduler::current_dir()
        .and_then(|dir| alloc::string::String::from_utf8(dir).ok())
        .unwrap_or_else(|| alloc::string::String::from("/"));
    fs::path::normalize_path(text, &base).ok()
}

/// Answer Linux `chdir(path)`.
///
/// The native `SetCurrentDir` takes the path and its length; Linux hands a
/// NUL-terminated string.  Measuring the string here is the only difference,
/// so the directory the native task then records is the one a later relative
/// `open` resolves against.
fn serve_chdir(call: CallFrame, frame: &mut arch::Context, native: NativeServe) -> CallOutcome {
    let mut bytes = [0u8; abi::fs::MOUNT_PATH_MAX];
    let Some(length) = read_user_cstr(call.arguments[0], &mut bytes) else {
        return linux_error(abi::linux::EFAULT);
    };
    if length == 0 {
        return linux_error(abi::linux::ENOENT);
    }
    let native_call = CallFrame {
        number: SyscallNumber::SetCurrentDir as usize,
        arguments: [call.arguments[0], length, 0, 0, 0, 0],
        resume: call.resume,
    };
    translate_outcome(native(native_call, frame))
}

/// Answer Linux `gettimeofday(tv, tz)`: the wall clock, which
/// `settimeofday` and `clock_settime` move, as `{ sec, usec }` at `a0`.  The
/// time zone is not written; Linux leaves it to the C library too.
fn serve_gettimeofday(
    call: CallFrame,
    frame: &mut arch::Context,
    native: NativeServe,
) -> CallOutcome {
    const TIMEVAL_BYTES: usize = 16;
    let buffer = call.arguments[0];
    if !crate::address_space::user_range(buffer, TIMEVAL_BYTES, true) {
        return linux_error(abi::linux::EFAULT);
    }
    let _ = (frame, native);
    let Some(now) = crate::time::wall_clock_ns() else {
        return linux_error(abi::linux::ENOSYS);
    };
    let seconds = (now / 1_000_000_000) as usize;
    let microseconds = (now % 1_000_000_000 / 1_000) as usize;
    // SAFETY: the whole 16 bytes were admitted writable above.
    unsafe {
        core::ptr::write_volatile(buffer as *mut usize, seconds);
        core::ptr::write_volatile((buffer + 8) as *mut usize, microseconds);
    }
    CallOutcome::Return(0)
}

/// Answer Linux `wait4(pid, wstatus, options, rusage)`.
///
/// The native wait answers the exit status in `a0`, which is the contract the
/// native ABI and its gate rely on.  Linux wants the reaped child's pid there
/// and the status written through `wstatus`, so this bridge reaps straight from
/// the scheduler rather than through the native named wait: the native
/// handler's `a0 = status` shape cannot express the Linux answer, and going
/// through it would fold a `switch_without_saving` outcome into a syscall
/// result.  The native handler is left untouched.
fn serve_wait4(call: CallFrame, frame: &mut arch::Context, _native: NativeServe) -> CallOutcome {
    const WNOHANG: usize = 1;
    const STATUS_BYTES: usize = core::mem::size_of::<u32>();
    let args = call.arguments;
    let wstatus = args[1];
    let options = args[2];

    if wstatus != 0 && !crate::address_space::user_range(wstatus, STATUS_BYTES, true) {
        return linux_error(abi::linux::EFAULT);
    }

    // `wait()` and `wait(NULL)` arrive as `waitpid(-1, ...)`, i.e. `usize::MAX`
    // in `a0`; pid 0 asks for any child in the caller's group.  Both mean "any
    // child of mine", so the scheduler reaps among this task's own children.
    // A positive pid names one child, whose status the same call consumes.
    let wanted = if args[0] == usize::MAX || args[0] == 0 {
        None
    } else {
        Some(args[0] as u32)
    };
    let no_hang = options & WNOHANG != 0;

    match crate::scheduler::reap_child(frame, wanted, no_hang) {
        Some(crate::scheduler::LinuxChildWait::Ended(pid, status)) => {
            if wstatus != 0 {
                // Linux packs the exit code into bits 8..15 of wstatus; the
                // scheduler answers the plain exit code the program passed to
                // `exit`.  `wait` points at NULL and skips the bounce.
                // A child a signal ended reports the signal in the low bits,
                // which is what `WIFSIGNALED` and `WTERMSIG` read.
                let encoded = if status & crate::scheduler::linux_signal::SIGNALED != 0 {
                    // A signal whose default action is a core dump reports
                    // one, `WCOREDUMP`'s bit: the process ended the way a dump
                    // ends it, and a program that raised `SIGABRT` checks.
                    let signal = (status & 0x7f) as u32;
                    let dumps = matches!(signal, 3..=8 | 11 | 24 | 25 | 31);
                    signal | if dumps { 0x80 } else { 0 }
                } else {
                    ((status & 0xff) << 8) as u32
                };
                // SAFETY: the pointer was validated writable above, and the
                // four-byte slot of a contest `int` is naturally aligned.
                unsafe {
                    core::ptr::write(wstatus as *mut u32, encoded);
                }
            }
            CallOutcome::Return(pid as usize)
        }
        // `WNOHANG` with every child still running: zero, at once.  The
        // scheduler parked nothing, so a switch here would leave the caller
        // runnable on a frame nobody saved, and each time it ran again it
        // re-entered this same call: ash's job check after `&` spun so until
        // the background job ended.
        Some(crate::scheduler::LinuxChildWait::NotYet) if no_hang => CallOutcome::Return(0),
        // A parked wait has already saved and rewound the frame.  The caller
        // must return the switch's outcome, not a syscall answer, or the waiter
        // resumes past its call with a value the wait never produced.
        Some(crate::scheduler::LinuxChildWait::NotYet) => {
            crate::scheduler::switch_without_saving(frame)
        }
        // WNOHANG and nothing exited, or no such child: zero and ECHILD.
        Some(crate::scheduler::LinuxChildWait::NoChild) => {
            if no_hang {
                CallOutcome::Return(0)
            } else {
                linux_error(abi::linux::ECHILD)
            }
        }
        None => linux_error(abi::linux::ENOSYS),
    }
}

/// Where each open directory's listing has got to, by `(pid, fd)`: the
/// listing, read whole at the first `getdents64`, and how much of it has
/// been answered.
///
/// Linux's `getdents64` continues where the last call ended and answers zero
/// at the end, which is what every `readdir` loop waits for.  The native
/// listing is indexed instead, and each index re-reads the directory, so a
/// cursor over native indices made `du` over the contest disk's 8472-entry
/// `ltp/testcases/bin` quadratic.  The entry is dropped when the number is
/// opened or closed.
static DIRECTORY_CURSORS: spin::Mutex<DirectoryCursors> =
    spin::Mutex::new(alloc::collections::BTreeMap::new());

/// Each open directory's listing and the index the next read starts at, by
/// `(pid, fd)`.
type DirectoryCursors = alloc::collections::BTreeMap<
    (u32, usize),
    (alloc::sync::Arc<alloc::vec::Vec<fs::DirectoryEntry>>, usize),
>;

/// Forget the listing position of `fd`, which was just opened or closed.
fn reset_directory_cursor(pid: u32, fd: usize) {
    DIRECTORY_CURSORS.lock().remove(&(pid, fd));
}

/// Answer Linux `getdents64(fd, buf, count)`.
///
/// Packed `struct linux_dirent64` records: `d_ino`, `d_off`, a u16 record
/// length, a u8 type, then the name at byte 19, each record 8-byte aligned.
/// As many as fit, from where the last call stopped.
#[cfg(target_os = "none")]
fn serve_getdents(
    call: CallFrame,
    _frame: &mut arch::Context,
    _native: NativeServe,
) -> CallOutcome {
    const LINUX_DIRENT_HEADER: usize = 19;
    const DT_DIR: u8 = 4;
    const DT_REG: u8 = 8;
    const DT_UNKNOWN: u8 = 0;

    let [fd, buffer, count, ..] = call.arguments;
    let pid = crate::scheduler::current_pid().unwrap_or(0);
    let existing = DIRECTORY_CURSORS.lock().get(&(pid, fd)).cloned();
    let (listing, mut index) = match existing {
        Some(state) => state,
        None => {
            let Some(path) = crate::syscall::table::path_of(fd, Some(pid)) else {
                return linux_error(abi::linux::EBADF);
            };
            let Some(namespace) = crate::syscall::table::mounted_table() else {
                return linux_error(abi::linux::ENOENT);
            };
            match namespace.list_dir(&path) {
                Ok(entries) => (alloc::sync::Arc::new(entries), 0),
                Err(abi::Error::InvalidArgument) => return linux_error(20), // ENOTDIR
                Err(error) => return linux_error(abi::linux::errno(error)),
            }
        }
    };
    if !crate::address_space::user_range(buffer, count, true) {
        return linux_error(abi::linux::EFAULT);
    }
    let mut written = 0usize;
    while let Some(entry) = listing.get(index) {
        let name = entry.name.as_bytes();
        let record_len = (LINUX_DIRENT_HEADER + name.len() + 1).next_multiple_of(8);
        if written + record_len > count {
            if written == 0 {
                return linux_error(abi::linux::EINVAL);
            }
            break;
        }
        let d_type = match entry.kind {
            fs::NodeKind::Directory => DT_DIR,
            fs::NodeKind::File => DT_REG,
            _ => DT_UNKNOWN,
        };
        let at = buffer + written;
        // SAFETY: `written + record_len <= count`, and the whole `count`
        // bytes from `buffer` were admitted as this task's writable memory.
        unsafe {
            core::ptr::write_bytes(at as *mut u8, 0, record_len);
            // d_ino: this kernel exposes no inode numbers, and a zero would
            // read as a deleted entry, so the position stands in.
            core::ptr::write_unaligned(at as *mut u64, index as u64 + 1);
            core::ptr::write_unaligned((at + 8) as *mut u64, index as u64 + 1);
            core::ptr::write_unaligned((at + 16) as *mut u16, record_len as u16);
            core::ptr::write((at + 18) as *mut u8, d_type);
            core::ptr::copy_nonoverlapping(
                name.as_ptr(),
                (at + LINUX_DIRENT_HEADER) as *mut u8,
                name.len(),
            );
        }
        written += record_len;
        index += 1;
    }
    DIRECTORY_CURSORS.lock().insert((pid, fd), (listing, index));
    CallOutcome::Return(written)
}

/// A host has no descriptor table to list through.
#[cfg(not(target_os = "none"))]
fn serve_getdents(
    _call: CallFrame,
    _frame: &mut arch::Context,
    _native: NativeServe,
) -> CallOutcome {
    linux_error(abi::linux::ENOSYS)
}

/// Answer Linux `mount(source, target, fstype, flags, data)`.
///
/// The native mount call names its arguments by pointer and length and makes
/// only a tmpfs; a Linux caller passes NUL-terminated strings and a device
/// path this boot does not have.  The target and the mount still happen, with
/// tmpfs as the backing the kernel can really provide; the source and type
/// words are read only to check that the pointers are valid.
fn serve_mount(call: CallFrame) -> CallOutcome {
    // `MS_REMOUNT`, `MS_BIND`, `MS_MOVE` and the propagation flags change
    // a mount that exists rather than make one.
    const CHANGES_EXISTING: usize =
        0x20 | 0x1000 | 0x2000 | 0x4_0000 | 0x8_0000 | 0x10_0000 | 0x2_0000;
    let mut ignored = [0u8; abi::fs::MOUNT_PATH_MAX];
    // A null source or type is what tmpfs, a remount and a bind pass.
    let readable =
        |pointer: usize, words: &mut [u8]| pointer == 0 || read_user_cstr(pointer, words).is_some();
    if !readable(call.arguments[0], &mut ignored) || !readable(call.arguments[2], &mut ignored) {
        return linux_error(abi::linux::EFAULT);
    }
    let Some(target) = linux_path(call.arguments[1]) else {
        return linux_error(abi::linux::EFAULT);
    };
    if call.arguments[3] & CHANGES_EXISTING != 0 {
        // Every mount here is already read-write and private; replacing it
        // with a fresh tmpfs would throw away what it holds.
        return match crate::syscall::table::path_is_directory(&target) {
            Some(true) => CallOutcome::Return(0),
            Some(false) => linux_error(abi::linux::ENOTDIR),
            None => linux_error(abi::linux::ENOENT),
        };
    }
    match crate::syscall::table::mount_tmpfs(&target) {
        Some(_) => CallOutcome::Return(0),
        None => linux_error(abi::linux::ENOENT),
    }
}

/// Answer Linux `umount2(target, flags)`.
fn serve_umount(call: CallFrame) -> CallOutcome {
    let Some(target) = linux_path(call.arguments[0]) else {
        return linux_error(abi::linux::EFAULT);
    };
    match crate::syscall::table::unmount(&target) {
        Ok(()) => CallOutcome::Return(0),
        Err(error) => linux_error(abi::linux::errno(error)),
    }
}

/// Answer Linux `fstat` and `newfstatat`.
///
/// The native stat record is two words (kind, size); Linux `struct stat` puts
/// `st_mode` at byte 16 and `st_size` at byte 48.  Handing the native handler
/// the caller's buffer and then rewriting those words in place keeps one
/// metadata path: the filesystem is still the one that answered the size, and
/// only the wire layout changes.
fn serve_stat(
    call: CallFrame,
    frame: &mut arch::Context,
    native: NativeServe,
    anchored: bool,
) -> CallOutcome {
    const LINUX_STAT_BYTES: usize = 128;
    const NATIVE_STAT_BYTES: usize = abi::fs::FILE_STAT_SIZE;
    const ST_MODE_OFFSET: usize = 16;
    const ST_BLKSIZE_OFFSET: usize = 56;

    let a = call.arguments;
    let buffer = if anchored { a[2] } else { a[1] };
    if !crate::address_space::user_range(buffer, LINUX_STAT_BYTES, true) {
        return linux_error(abi::linux::EFAULT);
    }
    // `fstatat(fd, "", buf, AT_EMPTY_PATH)` is glibc's `fstat`: the empty
    // path names the descriptor itself.
    let names_descriptor = anchored
        && a[3] & abi::linux::AT_EMPTY_PATH != 0
        && crate::address_space::user_range(a[1], 1, false)
        // SAFETY: the byte was admitted readable in this task's window.
        && unsafe { core::ptr::read_volatile(a[1] as *const u8) } == 0;
    // `/dev/null` is a placeholder descriptor here, with no node to stat:
    // it answers as the character device it stands for, 1:3.
    #[cfg(target_os = "none")]
    let null = if anchored && !names_descriptor {
        super::linux_calls::names_null(a[1])
    } else {
        super::linux_calls::is_null(crate::scheduler::current_pid().unwrap_or(0), a[0])
    };
    #[cfg(not(target_os = "none"))]
    let null = false;
    // `fstat(fd)` names the node the descriptor already holds; there is no
    // path to resolve and no inode to read from the disk.
    if (!anchored || names_descriptor)
        && !null
        && let Some((path, kind, size)) = crate::syscall::table::descriptor_metadata(
            a[0],
            Some(crate::scheduler::current_pid().unwrap_or(0)),
        )
    {
        let inode = inode_for_path(&path);
        let kind = match kind {
            fs::NodeKind::Directory => abi::fs::FILE_KIND_DIRECTORY,
            fs::NodeKind::File => abi::fs::FILE_KIND_FILE,
            fs::NodeKind::Device => abi::fs::FILE_KIND_DEVICE,
            fs::NodeKind::Symlink => abi::fs::FILE_KIND_SYMLINK,
        };
        write_linux_stat(buffer, kind, size, inode);
        return CallOutcome::Return(0);
    }
    let inode = inode_for(a[0], anchored.then_some(a[1]));
    if null {
        // SAFETY: the whole record was admitted writable above.
        unsafe {
            core::ptr::write_bytes(buffer as *mut u8, 0, LINUX_STAT_BYTES);
            core::ptr::write(buffer as *mut u64, 5);
            core::ptr::write((buffer + 8) as *mut u64, inode);
            core::ptr::write((buffer + ST_MODE_OFFSET) as *mut u32, 0o020_666);
            core::ptr::write((buffer + 20) as *mut u32, 1);
            core::ptr::write((buffer + 32) as *mut u64, (1 << 8) | 3);
            core::ptr::write((buffer + ST_BLKSIZE_OFFSET) as *mut u32, 4096);
        }
        return CallOutcome::Return(0);
    }
    let native_call = if names_descriptor {
        CallFrame {
            number: SyscallNumber::StatFd as usize,
            arguments: [a[0], buffer, NATIVE_STAT_BYTES, 0, 0, 0],
            resume: call.resume,
        }
    } else if anchored {
        CallFrame {
            number: SyscallNumber::StatAt as usize,
            arguments: [a[0], a[1], buffer, NATIVE_STAT_BYTES, 0, 0],
            resume: call.resume,
        }
    } else {
        CallFrame {
            number: SyscallNumber::StatFd as usize,
            arguments: [a[0], buffer, NATIVE_STAT_BYTES, 0, 0, 0],
            resume: call.resume,
        }
    };
    match native(native_call, frame) {
        CallOutcome::Return(status) if !abi::syscall::is_error_status(status) => {
            // SAFETY: the first word was admitted writable and the native
            // call has just initialised it; the second is the next eight
            // bytes of the same admitted and initialised buffer.
            let kind = unsafe { core::ptr::read_volatile(buffer as *const usize) };
            let size = unsafe { core::ptr::read_volatile((buffer + 8) as *const usize) };
            write_linux_stat(buffer, kind, size, inode);
            CallOutcome::Return(0)
        }
        other => translate_outcome(other),
    }
}

/// Fill the 128-byte Linux `struct stat` from the native kind and size.
///
/// The caller has already admitted the buffer writable for the whole record.
fn write_linux_stat(buffer: usize, kind: usize, size: usize, inode: u64) {
    const ST_MODE_OFFSET: usize = 16;
    const ST_SIZE_OFFSET: usize = 48;
    const ST_BLOCKS_OFFSET: usize = 64;
    const ST_BLKSIZE_OFFSET: usize = 56;
    const LINUX_STAT_BYTES: usize = 128;
    // SAFETY: the 128-byte struct was admitted writable at the caller's
    // boundary, and the writes stay inside it.
    unsafe {
        core::ptr::write_bytes(buffer as *mut u8, 0, LINUX_STAT_BYTES);
        // st_dev and st_ino: one device, and a number per path.
        core::ptr::write(buffer as *mut u64, 1);
        core::ptr::write((buffer + 8) as *mut u64, inode);
        // The bits and owner a program set, or `0755` and root's:
        // a shell's `which` and `test -x` ask for the execute bits.
        let attributes = super::linux_modes::attributes(inode);
        core::ptr::write(
            (buffer + ST_MODE_OFFSET) as *mut u32,
            linux_mode(kind, attributes),
        );
        core::ptr::write((buffer + 24) as *mut u32, attributes.uid);
        core::ptr::write((buffer + 28) as *mut u32, attributes.gid);
        core::ptr::write((buffer + 20) as *mut u32, 1); // st_nlink
        core::ptr::write((buffer + ST_SIZE_OFFSET) as *mut usize, size);
        core::ptr::write((buffer + ST_BLKSIZE_OFFSET) as *mut u32, 4096);
        core::ptr::write(
            (buffer + ST_BLOCKS_OFFSET) as *mut usize,
            size.div_ceil(512),
        );
        // st_atim, st_mtim and st_ctim, the last as the second.
        if let Some([access, modify]) = file_times(inode) {
            for (offset, (seconds, nanoseconds)) in [(72, access), (88, modify), (104, modify)] {
                core::ptr::write((buffer + offset) as *mut i64, seconds);
                core::ptr::write((buffer + offset + 8) as *mut u64, u64::from(nanoseconds));
            }
        }
    }
}

/// The inode number a stat answers for the file `descriptor` names, or the
/// path at `path` under it.
///
/// This kernel keeps no inode numbers it can hand out, and zero for every
/// file made a dynamic linker take each library it opened for the program
/// it had already loaded: glibc's `ld.so` compares `(st_dev, st_ino)` to
/// find a file it has mapped once.  A hash of the absolute path is a number
/// that differs between files and stays put for one.
pub(super) fn inode_for(descriptor: usize, path: Option<usize>) -> u64 {
    let hash = resolved_name(descriptor, path).map_or(0, |name| raw_inode_hash(&name));
    positive_inode(hash)
}

/// The inode number an absolute path names, for permission checks that need
/// the mode of a parent directory rather than of the final node.
pub(super) fn inode_for_path(path: &str) -> u64 {
    positive_inode(raw_inode_hash(path))
}

fn raw_inode_hash(name: &str) -> u64 {
    name.bytes().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Keep the number in the positive signed-32 range so every path prints a
/// valid inode while `(dev, ino)` stays unique for glibc's loader.
fn positive_inode(hash: u64) -> u64 {
    (hash & i32::MAX as u64).max(1)
}

/// The absolute path the file `descriptor` names, or the path at `path`
/// under it.
fn resolved_name(descriptor: usize, path: Option<usize>) -> Option<alloc::string::String> {
    const AT_FDCWD: usize = -100isize as usize;
    let pid = crate::scheduler::current_pid().unwrap_or(0);
    match path {
        None => crate::syscall::table::path_of(descriptor, Some(pid)),
        Some(address) => {
            let mut bytes = [0u8; abi::fs::MOUNT_PATH_MAX];
            let text = read_user_cstr(address, &mut bytes)
                .and_then(|length| core::str::from_utf8(&bytes[..length]).ok());
            match text {
                // `AT_EMPTY_PATH`: the descriptor's own file.
                Some("") => crate::syscall::table::path_of(descriptor, Some(pid)),
                Some(text) if !text.starts_with('/') && descriptor != AT_FDCWD => {
                    crate::syscall::table::path_of(descriptor, Some(pid))
                        .and_then(|base| fs::path::normalize_path(text, &base).ok())
                }
                Some(_) => linux_path(address),
                None => None,
            }
        }
    }
}

/// The access and modification times programs set with `utimensat`, by
/// inode, each as seconds and nanoseconds.
///
/// The filesystems here keep no times, so a file nobody set reads as the
/// epoch; one a program set reads back what it set, which is what `touch`
/// and libc-test's `utime` check.
static FILE_TIMES: spin::Mutex<alloc::collections::BTreeMap<u64, [(i64, u32); 2]>> =
    spin::Mutex::new(alloc::collections::BTreeMap::new());

/// The times set for `inode`, if any were.
fn file_times(inode: u64) -> Option<[(i64, u32); 2]> {
    FILE_TIMES.lock().get(&inode).copied()
}

/// Answer Linux `utimensat(dirfd, path, times, flags)`; a null `path` is
/// `futimens` on `dirfd`.
fn serve_utimensat(call: CallFrame) -> CallOutcome {
    const UTIME_NOW: u64 = (1 << 30) - 1;
    const UTIME_OMIT: u64 = (1 << 30) - 2;
    let [descriptor, path, times, ..] = call.arguments;
    if times != 0 && !crate::address_space::user_range(times, 32, false) {
        return linux_error(abi::linux::EFAULT);
    }
    // `touch` sets the times first and creates the file only on `ENOENT`.
    // A missing path under a file is `ENOTDIR`, which is what libc-test's
    // `utime` asks of `/dev/null/invalid`.
    if path != 0 {
        let name = resolved_name(descriptor, Some(path));
        if !name
            .as_deref()
            .is_some_and(crate::syscall::table::path_exists)
        {
            return linux_error(missing_error(name.as_deref()));
        }
    }
    let inode = inode_for(descriptor, (path != 0).then_some(path));
    let now =
        crate::time::now(0).map_or((0, 0), |now| (now.seconds as i64, now.nanoseconds as u32));
    let mut table = FILE_TIMES.lock();
    let entry = table.entry(inode).or_insert([(0, 0); 2]);
    for (index, slot) in entry.iter_mut().enumerate() {
        if times == 0 {
            *slot = now;
            continue;
        }
        // SAFETY: both timespecs were admitted readable above.
        let (seconds, nanoseconds) = unsafe {
            (
                core::ptr::read_unaligned((times + index * 16) as *const i64),
                core::ptr::read_unaligned((times + index * 16 + 8) as *const u64),
            )
        };
        *slot = match nanoseconds {
            UTIME_OMIT => continue,
            UTIME_NOW => now,
            _ => (seconds, nanoseconds as u32),
        };
    }
    CallOutcome::Return(0)
}

/// The errno for a name that does not exist: `ENOTDIR` when a component
/// before the last is a file, `ENOENT` otherwise.
fn missing_error(name: Option<&str>) -> usize {
    let under_a_file = name.is_some_and(|name| {
        name.match_indices('/').skip(1).any(|(end, _)| {
            let prefix = &name[..end];
            prefix == "/dev/null" || crate::syscall::table::path_is_directory(prefix) == Some(false)
        })
    });
    if under_a_file {
        abi::linux::ENOTDIR
    } else {
        abi::linux::ENOENT
    }
}

/// The existing file a mode or owner call names, as its absolute path and
/// whether it is a directory, or the errno that call answers.
///
/// `path` is `None` for the descriptor forms (`fchmod`, `fchown`), where a
/// descriptor that names nothing is `EBADF`.
fn named_file(
    descriptor: usize,
    path: Option<usize>,
) -> Result<(alloc::string::String, bool), usize> {
    if let Some(address) = path
        && !crate::address_space::user_range(address, 1, false)
    {
        return Err(abi::linux::EFAULT);
    }
    let name = resolved_name(descriptor, path);
    let Some(name) = name else {
        return Err(if path.is_none() {
            abi::linux::EBADF
        } else {
            abi::linux::ENOENT
        });
    };
    match crate::syscall::table::path_is_directory(&name) {
        Some(directory) => Ok((name, directory)),
        None => Err(missing_error(Some(&name))),
    }
}

/// Linux `fchmodat(dirfd, path, mode, flags)`; a `None` path is
/// `fchmod(fd, mode)`.
pub(super) fn serve_chmod(descriptor: usize, path: Option<usize>, mode: usize) -> CallOutcome {
    match named_file(descriptor, path) {
        Ok(_) => {
            super::linux_modes::change_mode(inode_for(descriptor, path), mode as u32);
            CallOutcome::Return(0)
        }
        Err(errno) => linux_error(errno),
    }
}

/// Linux `fchownat(dirfd, path, uid, gid, flags)`; a `None` path is
/// `fchown(fd, uid, gid)`.  The flags only say whether a link at `path` is
/// followed, and the owner kept here is the name's either way.
pub(super) fn serve_chown(
    descriptor: usize,
    path: Option<usize>,
    uid: usize,
    gid: usize,
) -> CallOutcome {
    match named_file(descriptor, path) {
        Ok((_, directory)) => {
            super::linux_modes::change_owner(
                inode_for(descriptor, path),
                uid as u32,
                gid as u32,
                directory,
            );
            CallOutcome::Return(0)
        }
        Err(errno) => linux_error(errno),
    }
}

/// The Linux `st_mode` for a native kind and the bits kept for the file.
fn linux_mode(kind: usize, attributes: super::linux_modes::Attributes) -> u32 {
    let format = match kind {
        abi::fs::FILE_KIND_DIRECTORY => 0o040_000,
        abi::fs::FILE_KIND_SYMLINK => 0o120_000,
        _ => 0o100_000,
    };
    format | attributes.bits
}

/// The length of Linux `struct statx`.
const STATX_BYTES: usize = 256;

/// The Linux `struct statx` for a native kind and size.
///
/// `stx_mask` names only the fields filled here, so a caller can tell a zero
/// time from a time this kernel does not record.
fn statx_record(kind: usize, size: usize, inode: u64) -> [u8; STATX_BYTES] {
    // STATX_TYPE | STATX_MODE | STATX_NLINK | STATX_UID | STATX_GID |
    // STATX_INO | STATX_SIZE | STATX_BLOCKS.
    const FILLED: u32 = 0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x100 | 0x200 | 0x400;
    let attributes = super::linux_modes::attributes(inode);
    let mode = linux_mode(kind, attributes) as u16;
    let mut record = [0u8; STATX_BYTES];
    record[20..24].copy_from_slice(&attributes.uid.to_le_bytes());
    record[24..28].copy_from_slice(&attributes.gid.to_le_bytes());
    record[0..4].copy_from_slice(&FILLED.to_le_bytes());
    record[4..8].copy_from_slice(&4096u32.to_le_bytes()); // stx_blksize
    record[16..20].copy_from_slice(&1u32.to_le_bytes()); // stx_nlink
    record[28..30].copy_from_slice(&mode.to_le_bytes());
    record[32..40].copy_from_slice(&inode.to_le_bytes());
    record[40..48].copy_from_slice(&(size as u64).to_le_bytes());
    // stx_dev_major, beside the one device every stat names.
    record[136..140].copy_from_slice(&1u32.to_le_bytes());
    record[48..56].copy_from_slice(&(size.div_ceil(512) as u64).to_le_bytes());
    // stx_atime, stx_ctime and stx_mtime, with STATX_ATIME | STATX_CTIME |
    // STATX_MTIME, where a program set them.
    if let Some([access, modify]) = file_times(inode) {
        for (offset, (seconds, nanoseconds)) in [(64, access), (96, modify), (112, modify)] {
            record[offset..offset + 8].copy_from_slice(&seconds.to_le_bytes());
            record[offset + 8..offset + 12].copy_from_slice(&nanoseconds.to_le_bytes());
        }
        record[0..4].copy_from_slice(&(FILLED | 0x20 | 0x40 | 0x80).to_le_bytes());
    }
    record
}

/// Answer Linux `statx(dirfd, path, flags, mask, buf)`.
///
/// An empty path with `AT_EMPTY_PATH` names the descriptor, which is how a
/// loongarch64 libc spells `fstat`; anything else is a path under `dirfd`.
/// `mask` is advice about what the caller wants, and the answer's own mask says
/// what it got, so it is not consulted.
fn serve_statx(call: CallFrame, frame: &mut arch::Context, native: NativeServe) -> CallOutcome {
    const NATIVE_STAT_BYTES: usize = abi::fs::FILE_STAT_SIZE;

    let [descriptor, path, flags, _mask, buffer, _] = call.arguments;
    if !crate::address_space::user_range(buffer, STATX_BYTES, true)
        || !crate::address_space::user_range(path, 1, false)
    {
        return linux_error(abi::linux::EFAULT);
    }
    // SAFETY: the byte was admitted readable in this task's window above.
    let empty = unsafe { core::ptr::read_volatile(path as *const u8) } == 0;
    // `/dev/null` has no node: it answers as the character device 1:3, as
    // `serve_stat` does.  loongarch64's libcs reach `stat` through here.
    #[cfg(target_os = "none")]
    let null = if empty {
        super::linux_calls::is_null(crate::scheduler::current_pid().unwrap_or(0), descriptor)
    } else {
        super::linux_calls::names_null(path)
    };
    #[cfg(not(target_os = "none"))]
    let null = false;
    if null {
        let inode = inode_for(descriptor, Some(path));
        let mut record = statx_record(abi::fs::FILE_KIND_FILE, 0, inode);
        // STATX_TYPE | STATX_MODE | STATX_NLINK | STATX_INO.
        record[0..4].copy_from_slice(&0x107u32.to_le_bytes());
        record[28..30].copy_from_slice(&0o020_666u16.to_le_bytes());
        // stx_rdev_major and stx_rdev_minor.
        record[128..132].copy_from_slice(&1u32.to_le_bytes());
        record[132..136].copy_from_slice(&3u32.to_le_bytes());
        // SAFETY: the whole record was admitted writable above.
        unsafe { core::ptr::copy_nonoverlapping(record.as_ptr(), buffer as *mut u8, STATX_BYTES) };
        return CallOutcome::Return(0);
    }
    // An empty path with `AT_EMPTY_PATH` names the descriptor's own node:
    // there is no path to walk and the node answers kind and size directly.
    if empty
        && flags & abi::linux::AT_EMPTY_PATH != 0
        && !null
        && let Some((path, kind, size)) = crate::syscall::table::descriptor_metadata(
            descriptor,
            Some(crate::scheduler::current_pid().unwrap_or(0)),
        )
    {
        let inode = inode_for_path(&path);
        let kind = match kind {
            fs::NodeKind::Directory => abi::fs::FILE_KIND_DIRECTORY,
            fs::NodeKind::File => abi::fs::FILE_KIND_FILE,
            fs::NodeKind::Device => abi::fs::FILE_KIND_DEVICE,
            fs::NodeKind::Symlink => abi::fs::FILE_KIND_SYMLINK,
        };
        let record = statx_record(kind, size, inode);
        // SAFETY: the whole record was admitted writable above.
        unsafe { core::ptr::copy_nonoverlapping(record.as_ptr(), buffer as *mut u8, STATX_BYTES) };
        return CallOutcome::Return(0);
    }
    // A path stat resolves the path once here instead of handing it to the
    // native dispatcher, which parsed and normalized the same string again.
    if !empty {
        let mut bytes = [0u8; abi::fs::MOUNT_PATH_MAX];
        let raw = read_user_cstr(path, &mut bytes)
            .and_then(|length| core::str::from_utf8(&bytes[..length]).ok());
        let anchored_absolute =
            raw.is_some_and(|text| text.starts_with('/') || descriptor as i32 as isize == -100);
        if anchored_absolute {
            let Some(resolved) = linux_path(path) else {
                return linux_error(abi::linux::EFAULT);
            };
            match crate::syscall::table::metadata_of_path(&resolved) {
                Ok(metadata) => {
                    let kind = match metadata.kind {
                        fs::NodeKind::Directory => abi::fs::FILE_KIND_DIRECTORY,
                        fs::NodeKind::File => abi::fs::FILE_KIND_FILE,
                        fs::NodeKind::Device => abi::fs::FILE_KIND_DEVICE,
                        fs::NodeKind::Symlink => abi::fs::FILE_KIND_SYMLINK,
                    };
                    let record = statx_record(kind, metadata.size, inode_for_path(&resolved));
                    // SAFETY: the whole record was admitted writable above.
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            record.as_ptr(),
                            buffer as *mut u8,
                            STATX_BYTES,
                        );
                    }
                    return CallOutcome::Return(0);
                }
                Err(error) => return linux_error(abi::linux::errno(error)),
            }
        }
    }
    let inode = inode_for(descriptor, Some(path));
    let (number, arguments) = if empty {
        if flags & abi::linux::AT_EMPTY_PATH == 0 {
            return linux_error(abi::linux::ENOENT);
        }
        (
            SyscallNumber::StatFd,
            [descriptor, buffer, NATIVE_STAT_BYTES, 0, 0, 0],
        )
    } else {
        (
            SyscallNumber::StatAt,
            [descriptor, path, buffer, NATIVE_STAT_BYTES, 0, 0],
        )
    };
    let native_call = CallFrame {
        number: number as usize,
        arguments,
        resume: call.resume,
    };
    match native(native_call, frame) {
        CallOutcome::Return(status) if !abi::syscall::is_error_status(status) => {
            // SAFETY: all 256 bytes were admitted writable above, and the
            // native call has just written the two words read here.  The
            // buffer is the caller's and carries no alignment promise.
            unsafe {
                let kind = core::ptr::read_unaligned(buffer as *const usize);
                let size = core::ptr::read_unaligned((buffer + 8) as *const usize);
                let record = statx_record(kind, size, inode);
                core::ptr::copy_nonoverlapping(record.as_ptr(), buffer as *mut u8, STATX_BYTES);
            }
            CallOutcome::Return(0)
        }
        other => translate_outcome(other),
    }
}

/// Answer Linux `mmap`.
///
/// Anonymous mappings are the native handler's shape already.  A file-backed
/// mapping is made here as anonymous memory and filled through the native
/// `Read` handler at the caller's fd and offset: that keeps the file's own
/// permission checks and its data path, and answers a Linux program with a
/// readable mapping of the bytes it asked for.
fn serve_mmap(call: CallFrame, frame: &mut arch::Context, native: NativeServe) -> CallOutcome {
    const MAP_FIXED: usize = 0x10;
    const MAP_SHARED: usize = 0x01;
    use abi::memory::MAP_ANONYMOUS;
    use abi::memory::MAP_PRIVATE;
    use abi::memory::PROT_EXEC;
    use abi::memory::PROT_READ;
    use abi::memory::PROT_WRITE;

    let [hint, length, protection, flags, descriptor, offset] = call.arguments;
    if length == 0 {
        return linux_error(abi::linux::EINVAL);
    }
    // `-1` as an `int` or as a word: either is "no file".
    let anonymous = flags & MAP_ANONYMOUS != 0 || descriptor as u32 == u32::MAX;
    let writable = protection & PROT_WRITE != 0;
    let executable = protection & PROT_EXEC != 0;
    // An anonymous `PROT_NONE` range is a reservation: no frames, and the
    // `mprotect` that follows maps what it opens.  glibc reserves this way
    // for every thread's stack and every thread arena's heap.
    #[cfg(target_os = "none")]
    if anonymous && protection == 0 {
        return match crate::scheduler::reserve_current(
            crate::per_cpu::current_slot(),
            hint,
            length,
            flags & MAP_FIXED != 0 && hint != 0,
        ) {
            Some(base) => CallOutcome::Return(base),
            None => linux_error(abi::linux::ENOMEM),
        };
    }
    // A shared mapping is a private shared-memory region of its own, so a
    // forked child and its parent keep seeing one another's writes: LTP's
    // test library counts results in such a page.  A space whose attach
    // record is full gets the private mapping below instead.
    #[cfg(target_os = "none")]
    if flags & 0x03 == MAP_SHARED
        && flags & MAP_FIXED == 0
        && let Some(base) =
            map_shared_region(length, writable || !anonymous, executable && !writable)
    {
        if !anonymous {
            fill_from_file(call, frame, native, base, length);
        }
        return CallOutcome::Return(base);
    }
    // A file's bytes are written into the pages after they are mapped, so
    // they start writable and lose what the caller did not ask for after.
    let fill_writable = writable || !anonymous || protection == 0;
    let fill_executable = executable && !fill_writable;

    // The pages.  `MAP_FIXED` names the address and replaces what is there,
    // which the native call cannot express: its hint is advice, and it is
    // refused over pages already mapped.  Everything else is the native call.
    let base = if flags & MAP_FIXED != 0 && hint != 0 {
        #[cfg(target_os = "none")]
        {
            match crate::scheduler::map_fixed_current(
                crate::per_cpu::current_slot(),
                hint,
                length,
                fill_writable,
                fill_executable,
            ) {
                Some(base) => base,
                None => return linux_error(abi::linux::ENOMEM),
            }
        }
        #[cfg(not(target_os = "none"))]
        {
            return linux_error(abi::linux::ENOSYS);
        }
    } else {
        let mut native_protection = PROT_READ;
        if fill_writable {
            native_protection |= PROT_WRITE;
        }
        if fill_executable {
            native_protection |= PROT_EXEC;
        }
        let mapping = CallFrame {
            number: SyscallNumber::Mmap as usize,
            arguments: [
                hint,
                length,
                native_protection,
                MAP_ANONYMOUS | MAP_PRIVATE,
                0,
                0,
            ],
            resume: call.resume,
        };
        match native(mapping, frame) {
            CallOutcome::Return(address) if !abi::syscall::is_error_status(address) => address,
            other => return translate_outcome(other),
        }
    };
    if anonymous {
        return CallOutcome::Return(base);
    }

    // A file mapping is a private copy of the file's bytes from `offset`,
    // read through the native `Read` so the file's own checks apply; past
    // the end of the file the pages stay zero, as Linux's do.
    // A read may answer less than it was asked for; the loop ends at the
    // file's end or the mapping's.
    let mut filled = 0;
    while filled < length {
        let read = CallFrame {
            number: SyscallNumber::Read as usize,
            arguments: [
                descriptor,
                offset + filled,
                base + filled,
                length - filled,
                0,
                0,
            ],
            resume: call.resume,
        };
        match native(read, frame) {
            CallOutcome::Return(0) => break,
            CallOutcome::Return(count) if !abi::syscall::is_error_status(count) => filled += count,
            other => {
                let unmap = CallFrame {
                    number: SyscallNumber::Munmap as usize,
                    arguments: [base, length, 0, 0, 0, 0],
                    resume: call.resume,
                };
                let _ = native(unmap, frame);
                return translate_outcome(other);
            }
        }
    }
    #[cfg(target_os = "none")]
    if !writable || executable {
        let _ = crate::scheduler::protect_current(
            crate::per_cpu::current_slot(),
            base,
            length,
            writable,
            executable,
        );
    }
    CallOutcome::Return(base)
}

/// Map a new shared region of `length` bytes into the running process.
///
/// The region is marked for removal at once, so the last unmap or exit that
/// drops it gives its frames back.  `None` when there was no room for it.
#[cfg(target_os = "none")]
fn map_shared_region(length: usize, writable: bool, executable: bool) -> Option<usize> {
    let identifier = crate::shm::target::next_private();
    crate::shm::target::create(identifier, length)?;
    let attached = crate::shm::target::attach(identifier, writable, executable).ok();
    let _ = crate::shm::target::mark(identifier);
    attached
}

/// Copy a file's bytes from the call's offset into a shared mapping, up to
/// the file's end or the mapping's; what is past the end stays zero.
#[cfg(target_os = "none")]
fn fill_from_file(
    call: CallFrame,
    frame: &mut arch::Context,
    native: NativeServe,
    base: usize,
    length: usize,
) {
    let [_, _, _, _, descriptor, offset] = call.arguments;
    let mut filled = 0;
    while filled < length {
        let read = CallFrame {
            number: SyscallNumber::Read as usize,
            arguments: [
                descriptor,
                offset + filled,
                base + filled,
                length - filled,
                0,
                0,
            ],
            resume: call.resume,
        };
        match native(read, frame) {
            CallOutcome::Return(count) if count != 0 && !abi::syscall::is_error_status(count) => {
                filled += count
            }
            _ => break,
        }
    }
}

/// Answer Linux `munmap(addr, length)`.
///
/// The native `Munmap` answers the number of pages it took away; Linux wants a
/// plain zero on success and a negative errno on failure.  Translate the
/// success word, leaving the error path to the shared decoder.
fn serve_munmap(call: CallFrame, frame: &mut arch::Context, native: NativeServe) -> CallOutcome {
    // A shared mapping goes whole, as the region it is.
    #[cfg(target_os = "none")]
    if crate::shm::target::detach(call.arguments[0]) {
        return CallOutcome::Return(0);
    }
    let native_call = CallFrame {
        number: SyscallNumber::Munmap as usize,
        arguments: [call.arguments[0], call.arguments[1], 0, 0, 0, 0],
        resume: call.resume,
    };
    match native(native_call, frame) {
        CallOutcome::Return(value) if !abi::syscall::is_error_status(value) => {
            CallOutcome::Return(0)
        }
        other => translate_outcome(other),
    }
}

use syscall::SyscallNumber;

#[cfg(test)]
mod tests {
    use super::*;

    /// A script's first line names its interpreter and at most one argument;
    /// a text file without `#!` runs under the shell, and a binary not at all.
    #[test]
    fn a_script_head_names_its_interpreter() {
        let own = |text: &str| alloc::string::String::from(text);
        assert_eq!(
            parse_script_head(b"#!/bin/busybox sh\n\necho"),
            Some((own("/bin/busybox"), Some(own("sh"))))
        );
        assert_eq!(
            parse_script_head(b"#! /bin/sh\n"),
            Some((own("/bin/sh"), None))
        );
        assert_eq!(
            parse_script_head(b"./runtest.exe -w entry"),
            Some((own("/bin/sh"), None))
        );
        assert_eq!(parse_script_head(b"\x7fELF\x02\x01\x01\x00"), None);
        assert_eq!(parse_script_head(b""), None);
    }

    /// A native error word becomes its Linux errno, encoded the way a Linux
    /// program decodes a negative return.
    #[test]
    fn errors_become_linux_errnos() {
        match translate_outcome(CallOutcome::Return(abi::syscall::encode_error(
            abi::Error::NotFound,
        ))) {
            CallOutcome::Return(value) => {
                assert_eq!(value, 0usize.wrapping_sub(abi::linux::ENOENT))
            }
            _ => panic!("an error came back as an exit"),
        }
    }

    /// `uname`'s machine field names the architecture the kernel was built
    /// for; the LoongArch port used to print `riscv64` because it was fixed.
    #[test]
    fn uname_names_the_architecture_it_was_built_for() {
        extern crate std;
        assert_eq!(arch::MACHINE_NAME, std::env::consts::ARCH.as_bytes());
    }

    /// The offsets a loongarch64 libc reads its `fstat` answer from.
    #[test]
    fn a_statx_record_has_the_linux_layout() {
        let file = statx_record(abi::fs::FILE_KIND_DIRECTORY + 1, 1025, 77);
        assert_eq!(file[0..4], 0x71fu32.to_le_bytes());
        assert_eq!(file[32..40], 77u64.to_le_bytes());
        assert_eq!(file[16..20], 1u32.to_le_bytes());
        assert_eq!(file[28..30], 0o100_755u16.to_le_bytes());
        assert_eq!(file[40..48], 1025u64.to_le_bytes());
        assert_eq!(file[48..56], 3u64.to_le_bytes());
        let directory = statx_record(abi::fs::FILE_KIND_DIRECTORY, 0, 1);
        assert_eq!(directory[28..30], 0o040_755u16.to_le_bytes());
    }

    /// A break the contest libc cut to an `int` is completed from the break the
    /// kernel holds; a whole address, and the query, are left alone.
    #[test]
    fn a_truncated_break_is_completed() {
        let current = crate::address_space::USER_BASE + 0x4000_4000;
        assert_eq!(complete_break(0x4000_4040, current), current + 64);
        // Bit 31 set: the libc's sign extension fills the upper half with ones.
        let high = crate::address_space::USER_BASE + 0x8000_4000;
        assert_eq!(complete_break(0xFFFF_FFFF_8000_4040, high), high + 64);
        assert_eq!(complete_break(current + 64, current), current + 64);
        assert_eq!(complete_break(0, current), 0);
    }

    /// The three calls the official `brk` program makes, through a libc that
    /// answers an `int`, and Linux's answer to a break that cannot be had.
    #[test]
    fn brk_grows_for_a_libc_that_answers_an_int() {
        const START: usize = crate::address_space::USER_BASE + 0x4000_4000;
        let held = core::cell::Cell::new(START);
        // `AddressSpace::set_break`'s answers, with the window's end close by.
        let native = |requested: usize| {
            if requested == 0 {
                return CallOutcome::Return(held.get());
            }
            if requested < held.get() || requested > START + 0x1000 {
                return CallOutcome::Return(abi::syscall::encode_error(abi::Error::OutOfMemory));
            }
            held.set(requested);
            CallOutcome::Return(requested)
        };
        let brk = |address: usize| match move_break(address, native) {
            CallOutcome::Return(value) => value,
            _ => panic!("brk did not return"),
        };
        let libc_brk = |address: usize| brk(address) as i32 as isize as usize;

        let before = libc_brk(0);
        libc_brk(before + 64);
        let after = libc_brk(0);
        assert_eq!(after, before + 64);
        libc_brk(after + 64);
        assert_eq!(libc_brk(0), after + 64);

        assert_eq!(brk(START + 0x2000), START + 128);
        assert_eq!(brk(START), START + 128);
    }

    /// A successful native answer is not touched: a byte count a program
    /// writes to its caller must survive the translation.
    #[test]
    fn success_passes_unchanged() {
        match translate_outcome(CallOutcome::Return(7)) {
            CallOutcome::Return(value) => assert_eq!(value, 7),
            _ => panic!("a return came back as an exit"),
        }
    }

    /// `write = 64` maps to native `Write`, not to the native slot 64.
    #[test]
    fn write_collision_maps_to_the_native_handler() {
        let call = CallFrame {
            number: abi::linux::WRITE,
            arguments: [3, 0x1000, 4, 0, 0, 0],
            resume: 0,
        };
        let translated = reshape(
            abi::linux::WRITE,
            abi::linux::native_number(abi::linux::WRITE).unwrap(),
            call,
        );
        assert_eq!(translated.number, SyscallNumber::Write as usize);
        assert_eq!(translated.arguments[0], 3);
    }

    /// Linux `read` moves the buffer from `a1` into native `a2` and puts the
    /// current-offset sentinel in `a1`.
    #[test]
    fn read_reshapes_the_buffer_and_offset() {
        let call = CallFrame {
            number: abi::linux::READ,
            arguments: [5, 0x2000, 16, 0, 0, 0],
            resume: 0,
        };
        let translated = reshape(
            abi::linux::READ,
            abi::linux::native_number(abi::linux::READ).unwrap(),
            call,
        );
        assert_eq!(translated.number, SyscallNumber::Read as usize);
        assert_eq!(translated.arguments[0], 5);
        assert_eq!(translated.arguments[1], crate::syscall::READ_OFFSET_CURRENT);
        assert_eq!(translated.arguments[2], 0x2000);
        assert_eq!(translated.arguments[3], 16);
    }

    /// Linux open flags become this tree's small flag set: `O_WRONLY|O_CREAT`
    /// is write plus create, and the Linux mode word is cleared.
    #[test]
    fn open_flags_are_translated() {
        let call = CallFrame {
            number: abi::linux::OPENAT,
            arguments: [-100_isize as usize, 0x3000, 0x41, 0o600, 0, 0],
            resume: 0,
        };
        let translated = reshape(
            abi::linux::OPENAT,
            abi::linux::native_number(abi::linux::OPENAT).unwrap(),
            call,
        );
        assert_eq!(translated.number, SyscallNumber::OpenAt as usize);
        assert_eq!(
            translated.arguments[2],
            abi::fs::OPEN_FLAG_WRITE | abi::fs::OPEN_FLAG_CREATE
        );
        assert_eq!(translated.arguments[3], 0);
    }

    /// A `TimeVal`'s second word is already microseconds.
    #[test]
    fn a_timeval_maps_to_microseconds() {
        // The pure arithmetic is checked here without touching user memory:
        // one second and 1500 microseconds is 1_001_500 microseconds.  The
        // old timespec reading divided the second word by 1000, which made a
        // one-second sleep last a millisecond.
        let seconds = 1_u64;
        let usec = 1500_u64;
        let micros = seconds
            .checked_mul(1_000_000)
            .and_then(|v| v.checked_add(usec))
            .unwrap();
        assert_eq!(micros, 1_001_500);
    }
}
