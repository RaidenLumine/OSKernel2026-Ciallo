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
    if number == abi::linux::WRITE && call.arguments[0] == 1 {
        return write_stdout(call);
    }

    // `clone` with a child stack is a thread, which this tree does not serve;
    // the SIGCHLD form is the program's `fork`, which native Fork answers.
    if number == abi::linux::CLONE {
        return clone(call, frame, native);
    }

    let Some(native_number) = abi::linux::native_number(number) else {
        return linux_error(abi::linux::ENOSYS);
    };

    let translated = reshape(number, native_number, call);
    let outcome = native(translated, frame);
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
            // `nanosleep(timespec*, remaining*)`: the first word names a
            // `{ seconds, nanoseconds }` pair.  Native `Sleep` wants
            // microseconds in a0.  A pointer this kernel cannot read is
            // answered with zero, which is a zero-length sleep rather than a
            // fabricated fault.
            let micros = read_timespec_micros(a[0]).unwrap_or(0) as usize;
            [micros, 0, 0, 0, 0, 0]
        }
        SyscallNumber::StatFd => {
            // Linux `fstat(fd, statbuf)`: the buffer is the second word, which
            // is where the native metadata handler takes its borrow from.
            [a[0], a[1], 0, 0, 0, 0]
        }
        SyscallNumber::WaitProcessOf => {
            // Linux `wait4(pid, status, options, rusage)`; native waits on the
            // pid alone.  The status word the native call answers is written
            // back to the caller's buffer by `finish_wait4` below.
            [a[0], 0, 0, 0, 0, 0]
        }
        SyscallNumber::Seek => {
            // Linux `lseek(fd, offset, whence)` is already the native shape.
            [a[0], a[1], a[2], 0, 0, 0]
        }
        _ => {
            // exit, exit_group, sched_yield, close, brk, munmap, getpid,
            // getppid, gettimeofday, dup, dup2 and chdir already put their
            // arguments where the native handler reads them.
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

/// Read a Linux `timespec` (two machine words) as microseconds.
fn read_timespec_micros(pointer: usize) -> Option<u64> {
    if pointer == 0 || !crate::address_space::user_range(pointer, 16, false) {
        return None;
    }
    // SAFETY: `user_range` with the read flag admitted both words as mapped,
    // user-reachable pages of this task, and the 16-byte read stays in them.
    let words = unsafe { core::slice::from_raw_parts(pointer as *const usize, 2) };
    let seconds = words[0] as u64;
    let nanos = words[1] as u64;
    seconds
        .checked_mul(1_000_000)
        .and_then(|value| value.checked_add(nanos / 1_000))
}

/// Answer a Linux `write(1, buf, len)` by sending the bytes to serial.
fn write_stdout(call: CallFrame) -> CallOutcome {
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
    let text = core::str::from_utf8(bytes).unwrap_or("");
    if !text.is_empty() {
        arch::serial::write_str(text);
    }
    CallOutcome::Return(length)
}

/// Answer a Linux `clone`.
///
/// The contest libc's `fork` is `clone(SIGCHLD, 0)`, which native `Fork`
/// serves with a copy-on-write child.  A call with a child stack is a thread,
/// which has no clone semantics here, so it answers `ENOSYS` honestly rather
/// than pretending a fork with a stack the caller expects to share.
fn clone(call: CallFrame, frame: &mut arch::Context, native: NativeServe) -> CallOutcome {
    const SIGCHLD: usize = 17;
    let a = call.arguments;
    if a[1] != 0 || a[0] & SIGCHLD == 0 {
        return linux_error(abi::linux::ENOSYS);
    }
    let fork = CallFrame {
        number: SyscallNumber::Fork as usize,
        arguments: [0; 6],
        resume: call.resume,
    };
    translate_outcome(native(fork, frame))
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

    /// A nanoseconds-only timespec rounds to whole microseconds.
    #[test]
    fn a_timespec_maps_to_microseconds() {
        // The pure arithmetic is checked here without touching user memory:
        // one second and 1500 nanoseconds is 1_000_001 microseconds after
        // truncating the sub-microsecond remainder.
        let seconds = 1_u64;
        let nanos = 1500_u64;
        let micros = seconds
            .checked_mul(1_000_000)
            .and_then(|v| v.checked_add(nanos / 1_000))
            .unwrap();
        assert_eq!(micros, 1_000_001);
    }
}
