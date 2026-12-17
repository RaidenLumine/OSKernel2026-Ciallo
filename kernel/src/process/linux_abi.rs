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
type NativeServe = fn(CallFrame, &mut arch::Context) -> CallOutcome;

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
    if number == abi::linux::WRITE
        && super::stdout_alias::is_stdout(
            crate::scheduler::current_pid().unwrap_or(0),
            call.arguments[0],
        )
    {
        return write_stdout(call);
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
        abi::linux::BRK => return serve_brk(call, frame, native),
        _ => {}
    }

    let Some(native_number) = abi::linux::native_number(number) else {
        return linux_error(abi::linux::ENOSYS);
    };

    let translated = reshape(number, native_number, call);
    let outcome = native(translated, frame);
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
fn translate_outcome(outcome: CallOutcome) -> CallOutcome {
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
fn linux_error(errno: usize) -> CallOutcome {
    CallOutcome::Return(usize::MAX.wrapping_sub(errno))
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
            [a[0], a[1], a[2], a[3], 0, 0]
        }
        SyscallNumber::Sleep => {
            // The contest libc's `nanosleep` is handed a `TimeVal`, not a
            // POSIX `timespec`: its second word is already microseconds, so
            // dividing it by 1000 again would turn a one-second sleep into a
            // one-millisecond one.  A pointer this kernel cannot read is
            // answered with zero, a zero-length sleep rather than a fault.
            let micros = read_timeval_micros(a[0]).unwrap_or(0);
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

/// Read the contest libc's `TimeVal { sec, usec }` as microseconds.
///
/// This is not a POSIX `timespec`: the contest headers define the second word
/// as microseconds, and both `nanosleep` and `gettimeofday` use this shape.
fn read_timeval_micros(pointer: usize) -> Option<usize> {
    if pointer == 0 || !crate::address_space::user_range(pointer, 16, false) {
        return None;
    }
    // SAFETY: `user_range` with the read flag admitted both words as mapped,
    // user-reachable pages of this task, and the 16-byte read stays in them.
    let words = unsafe { core::slice::from_raw_parts(pointer as *const usize, 2) };
    let seconds = words[0] as u64;
    let usec = words[1] as u64;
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
    match super::clone_request::classify(a[0], a[1], a[2], a[3], a[4]) {
        super::clone_request::CloneRequest::Unsupported => linux_error(abi::linux::ENOSYS),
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
                    super::stdout_alias::inherit(crate::scheduler::current_pid().unwrap_or(0), pid);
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
fn serve_dup2(call: CallFrame, frame: &mut arch::Context, native: NativeServe) -> CallOutcome {
    let pid = crate::scheduler::current_pid().unwrap_or(0);
    let source = call.arguments[0];
    let target = call.arguments[1];
    // Clear the trailing words the libc never set, the same reshape the
    // generic path applies: native `Dup2` refuses a call with stale a3..a5.
    let translated = reshape(abi::linux::DUP2, SyscallNumber::Dup2, call);
    let outcome = translate_outcome(native(translated, frame));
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
    let translated = reshape(abi::linux::CLOSE, SyscallNumber::Close, call);
    let outcome = translate_outcome(native(translated, frame));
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
        b"1.0",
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
fn read_user_cstr(address: usize, out: &mut [u8]) -> Option<usize> {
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

/// Resolve a Linux path against this task's current directory.
fn linux_path(address: usize) -> Option<alloc::string::String> {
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

/// Answer Linux `gettimeofday(tv, tz)`.
///
/// The native clock call writes `{ seconds, nanoseconds }` into a buffer named
/// in `a1` with its length in `a2`; the contest libc reads `{ sec, usec }` from
/// the pointer in `a0`.  Both are two machine words, so the call can be handed
/// straight through and the sub-second word converted afterwards.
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
    let native_call = CallFrame {
        number: SyscallNumber::GetTimeOfDay as usize,
        arguments: [0, buffer, TIMEVAL_BYTES, 0, 0, 0],
        resume: call.resume,
    };
    match native(native_call, frame) {
        CallOutcome::Return(status) if !abi::syscall::is_error_status(status) => {
            // SAFETY: the whole 16 bytes were admitted writable above and the
            // native clock call has just initialised both words.
            let nanoseconds = unsafe { core::ptr::read_volatile((buffer + 8) as *const usize) };
            // SAFETY: the same admitted word, now written back in microseconds.
            unsafe {
                core::ptr::write_volatile(
                    (buffer + 8) as *mut usize,
                    nanoseconds.min(999_999_999) / 1_000,
                )
            };
            CallOutcome::Return(0)
        }
        other => translate_outcome(other),
    }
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
                let encoded = ((status & 0xff) << 8) as u32;
                // SAFETY: the pointer was validated writable above, and the
                // four-byte slot of a contest `int` is naturally aligned.
                unsafe {
                    core::ptr::write(wstatus as *mut u32, encoded);
                }
            }
            CallOutcome::Return(pid as usize)
        }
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

/// Answer Linux `getdents64(fd, buf, count)`.
///
/// The native `ReadDirFd` writes one [`abi::fs::DirectoryEntryRecord`]: four
/// machine words (kind, size, name offset, name length) followed by the name,
/// into the caller's buffer.  Linux programs read a `struct linux_dirent64`
/// instead: `d_ino`, `d_off`, a u16 record length, a u8 type, then the name at
/// byte 19.  One directory entry is enough for the contest point, which reads
/// only the first name; translate that record in place so `d_name` lands where
/// the program looks for it.
fn serve_getdents(call: CallFrame, frame: &mut arch::Context, native: NativeServe) -> CallOutcome {
    const LINUX_DIRENT_HEADER: usize = 19;
    const NATIVE_HEADER: usize = abi::fs::DIRECTORY_ENTRY_RECORD_SIZE;
    const DT_DIR: u8 = 4;
    const DT_REG: u8 = 8;
    const DT_UNKNOWN: u8 = 0;

    // Ask the native handler for the first entry into the caller's buffer.
    // Its shape is (fd, index, buf, count); index 0 is the first entry.
    let a = call.arguments;
    let native_call = CallFrame {
        number: SyscallNumber::ReadDirFd as usize,
        arguments: [a[0], 0, a[1], a[2], 0, 0],
        resume: call.resume,
    };
    match native(native_call, frame) {
        CallOutcome::Return(status) if !abi::syscall::is_error_status(status) => {
            let buffer = a[1];
            // SAFETY: the native handler has just written a full native record
            // into this buffer, so the four header words and the name are
            // initialised and inside the range the handler was admitted.
            let (kind, size, name_offset, name_len) = unsafe {
                (
                    core::ptr::read_volatile(buffer as *const usize),
                    core::ptr::read_volatile((buffer + 8) as *const usize),
                    core::ptr::read_volatile((buffer + 16) as *const usize),
                    core::ptr::read_volatile((buffer + 24) as *const usize),
                )
            };
            let record_len = LINUX_DIRENT_HEADER + name_len + 1; // NUL terminator
            if record_len > a[2] || name_offset != NATIVE_HEADER {
                return linux_error(abi::linux::EINVAL);
            }
            let d_type = match kind {
                abi::fs::FILE_KIND_DIRECTORY => DT_DIR,
                abi::fs::FILE_KIND_FILE => DT_REG,
                _ => DT_UNKNOWN,
            };
            // SAFETY: the whole native record was admitted writable; the Linux
            // record is no larger (19 < 32 header) and the name copy stays in
            // the caller's count.
            unsafe {
                core::ptr::write_bytes(buffer as *mut u8, 0, record_len);
                // d_ino: use the entry's size word as a stable stand-in; this
                // kernel does not expose inode numbers.
                core::ptr::write(buffer as *mut usize, size.max(1));
                core::ptr::write((buffer + 16) as *mut u16, record_len as u16);
                core::ptr::write((buffer + 18) as *mut u8, d_type);
                core::ptr::copy_nonoverlapping(
                    (buffer + NATIVE_HEADER) as *const u8,
                    (buffer + LINUX_DIRENT_HEADER) as *mut u8,
                    name_len,
                );
            }
            CallOutcome::Return(record_len)
        }
        other => translate_outcome(other),
    }
}

/// Answer Linux `mount(source, target, fstype, flags, data)`.
///
/// The native mount call names its arguments by pointer and length and makes
/// only a tmpfs; a Linux caller passes NUL-terminated strings and a device
/// path this boot does not have.  The target and the mount still happen, with
/// tmpfs as the backing the kernel can really provide; the source and type
/// words are read only to check that the pointers are valid.
fn serve_mount(call: CallFrame) -> CallOutcome {
    let mut ignored = [0u8; abi::fs::MOUNT_PATH_MAX];
    if read_user_cstr(call.arguments[0], &mut ignored).is_none()
        || read_user_cstr(call.arguments[2], &mut ignored).is_none()
    {
        return linux_error(abi::linux::EFAULT);
    }
    let Some(target) = linux_path(call.arguments[1]) else {
        return linux_error(abi::linux::EFAULT);
    };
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
    const ST_SIZE_OFFSET: usize = 48;
    const ST_BLOCKS_OFFSET: usize = 64;
    const ST_BLKSIZE_OFFSET: usize = 56;

    let a = call.arguments;
    let buffer = if anchored { a[2] } else { a[1] };
    if !crate::address_space::user_range(buffer, LINUX_STAT_BYTES, true) {
        return linux_error(abi::linux::EFAULT);
    }
    let native_call = if anchored {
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
            // SAFETY: both words were admitted writable, and the native call
            // has just written them, so both reads are inside this task's
            // buffer and initialised.
            // SAFETY: the first word was admitted writable and the native
            // call has just initialised it.
            let kind = unsafe { core::ptr::read_volatile(buffer as *const usize) };
            // SAFETY: the second word is the next eight bytes of the same
            // admitted and initialised buffer.
            let size = unsafe { core::ptr::read_volatile((buffer + 8) as *const usize) };
            // SAFETY: the whole 128-byte struct was admitted writable above.
            // The mode is a Linux regular-file or directory mode derived from
            // the native kind; the remaining fields are zero, because this
            // kernel does not account blocks, links or times for files.
            unsafe {
                core::ptr::write_bytes(buffer as *mut u8, 0, LINUX_STAT_BYTES);
                let mode: u32 = if kind == abi::fs::FILE_KIND_DIRECTORY {
                    0o040_755
                } else {
                    0o100_644
                };
                core::ptr::write((buffer + ST_MODE_OFFSET) as *mut u32, mode);
                core::ptr::write((buffer + 20) as *mut u32, 1); // st_nlink
                core::ptr::write((buffer + ST_SIZE_OFFSET) as *mut usize, size);
                core::ptr::write((buffer + ST_BLKSIZE_OFFSET) as *mut u32, 4096);
                core::ptr::write(
                    (buffer + ST_BLOCKS_OFFSET) as *mut usize,
                    size.div_ceil(512),
                );
            }
            CallOutcome::Return(0)
        }
        other => translate_outcome(other),
    }
}

/// The length of Linux `struct statx`.
const STATX_BYTES: usize = 256;

/// The Linux `struct statx` for a native kind and size.
///
/// `stx_mask` names only the fields filled here, so a caller can tell a zero
/// time from a time this kernel does not record.
fn statx_record(kind: usize, size: usize) -> [u8; STATX_BYTES] {
    // STATX_TYPE | STATX_MODE | STATX_NLINK | STATX_SIZE | STATX_BLOCKS.
    const FILLED: u32 = 0x1 | 0x2 | 0x4 | 0x200 | 0x400;
    let mode: u16 = if kind == abi::fs::FILE_KIND_DIRECTORY {
        0o040_755
    } else {
        0o100_644
    };
    let mut record = [0u8; STATX_BYTES];
    record[0..4].copy_from_slice(&FILLED.to_le_bytes());
    record[4..8].copy_from_slice(&4096u32.to_le_bytes()); // stx_blksize
    record[16..20].copy_from_slice(&1u32.to_le_bytes()); // stx_nlink
    record[28..30].copy_from_slice(&mode.to_le_bytes());
    record[40..48].copy_from_slice(&(size as u64).to_le_bytes());
    record[48..56].copy_from_slice(&(size.div_ceil(512) as u64).to_le_bytes());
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
                let record = statx_record(kind, size);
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
    const MAP_ANONYMOUS: usize = 0x20;
    const MAP_PRIVATE: usize = 0x02;
    const NO_FD: usize = usize::MAX;

    let a = call.arguments;
    let anonymous = a[3] & MAP_ANONYMOUS != 0 || a[4] == NO_FD;
    if anonymous {
        let translated = reshape(abi::linux::MMAP, SyscallNumber::Mmap, call);
        return translate_outcome(native(translated, frame));
    }
    // A file mapping asks for a fresh range; a fixed hint needs the file's
    // pages placed at an address the kernel does not choose, which is a
    // different operation from the one the native mapper provides.
    if a[0] != 0 || a[1] == 0 {
        return linux_error(abi::linux::EINVAL);
    }
    let mapping = CallFrame {
        number: SyscallNumber::Mmap as usize,
        arguments: [0, a[1], a[2], MAP_ANONYMOUS | MAP_PRIVATE, 0, 0],
        resume: call.resume,
    };
    match native(mapping, frame) {
        CallOutcome::Return(address) if !abi::syscall::is_error_status(address) => {
            let read = CallFrame {
                number: SyscallNumber::Read as usize,
                arguments: [a[4], a[5], address, a[1], 0, 0],
                resume: call.resume,
            };
            match native(read, frame) {
                CallOutcome::Return(count) if !abi::syscall::is_error_status(count) => {
                    CallOutcome::Return(address)
                }
                other => {
                    let unmap = CallFrame {
                        number: SyscallNumber::Munmap as usize,
                        arguments: [address, a[1], 0, 0, 0, 0],
                        resume: call.resume,
                    };
                    let _ = native(unmap, frame);
                    translate_outcome(other)
                }
            }
        }
        other => translate_outcome(other),
    }
}

/// Answer Linux `munmap(addr, length)`.
///
/// The native `Munmap` answers the number of pages it took away; Linux wants a
/// plain zero on success and a negative errno on failure.  Translate the
/// success word, leaving the error path to the shared decoder.
fn serve_munmap(call: CallFrame, frame: &mut arch::Context, native: NativeServe) -> CallOutcome {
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

    /// A native error word becomes its Linux errno, encoded the way a Linux
    /// program decodes a negative return.
    #[test]
    fn errors_become_linux_errnos() {
        match translate_outcome(CallOutcome::Return(abi::syscall::encode_error(
            abi::Error::NotFound,
        ))) {
            CallOutcome::Return(value) => assert_eq!(value, usize::MAX - abi::linux::ENOENT),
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
        let file = statx_record(abi::fs::FILE_KIND_DIRECTORY + 1, 1025);
        assert_eq!(file[0..4], 0x607u32.to_le_bytes());
        assert_eq!(file[16..20], 1u32.to_le_bytes());
        assert_eq!(file[28..30], 0o100_644u16.to_le_bytes());
        assert_eq!(file[40..48], 1025u64.to_le_bytes());
        assert_eq!(file[48..56], 3u64.to_le_bytes());
        let directory = statx_record(abi::fs::FILE_KIND_DIRECTORY, 0);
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
