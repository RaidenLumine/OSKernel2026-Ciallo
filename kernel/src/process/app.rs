//! kernel/src/process/app.rs
//!
//! The app's own calls: what it was started with, where it is, and the four
//! calls that move a process aside or hand memory back.
//!
//! ## What this family serves
//!
//! `ImagePath` answers the path this process was started from, which the
//! `exec` block carries.  `ArgCount` and `EnvCount` answer **zero**, and that
//! is the truth rather than a stub: this kernel hands a program a path and
//! nothing else, so a program has no arguments and no environment.  A
//! non-zero answer would be a count of records nothing could produce.
//! `CurrentDir` and `SetCurrentDir` read and write the task's directory, and
//! `AT_FDCWD` resolves against it.  `Yield` gives the CPU up.
//!
//! ## What is refused, and why
//!
//! `AppId`, `AppVersion`, `ManifestPath`, `ArgValue`, `EnvValue`,
//! `CompactMemory`, `Mlock`, `Munlock` and `Madvise` are refused by name.
//! The first three are facts about a package system this kernel does not
//! have; the two value calls need records the counts above say are zero;
//! `CompactMemory` needs a compactor; and the three memory calls need a
//! pager, which a machine with no swap has nothing for.  Each refusal is the
//! answer for "this build has no meaning for that number", which is what a
//! caller can act on, rather than a success it cannot.

use abi::Error;
use syscall::SyscallNumber;

use arch::CallOutcome;

/// The most bytes an image path may hold, which is the mount path's bound.
const IMAGE_PATH_MAX: usize = abi::fs::MOUNT_PATH_MAX;

/// Serve the app family, or answer `None` for another number.
pub(crate) fn serve_app(
    call: arch::CallFrame,
    frame: &mut arch::Context,
    number: usize,
    caller: Option<u32>,
) -> Option<CallOutcome> {
    let _ = frame;
    let _ = caller;
    if number == SyscallNumber::ImagePath as usize {
        return Some(image_path(call));
    }
    if number == SyscallNumber::ArgCount as usize {
        // A program is handed a path and nothing else, so its argument count
        // is zero.  Zero is a fact, not a missing implementation.
        return Some(CallOutcome::Return(0));
    }
    if number == SyscallNumber::EnvCount as usize {
        return Some(CallOutcome::Return(0));
    }
    if number == SyscallNumber::CurrentDir as usize {
        return Some(current_dir(call));
    }
    if number == SyscallNumber::SetCurrentDir as usize {
        return Some(set_current_dir(call));
    }
    if number == SyscallNumber::Yield as usize {
        return Some(yield_cpu(frame));
    }
    if number == SyscallNumber::ArgValue as usize
        || number == SyscallNumber::EnvValue as usize
        || number == SyscallNumber::AppId as usize
        || number == SyscallNumber::AppVersion as usize
        || number == SyscallNumber::ManifestPath as usize
        || number == SyscallNumber::CompactMemory as usize
        || number == SyscallNumber::Mlock as usize
        || number == SyscallNumber::Munlock as usize
        || number == SyscallNumber::Madvise as usize
        || number == SyscallNumber::RestartSyscall as usize
    {
        // Each needs something this build does not have: a package identity, a
        // record the zero counts say does not exist, a compactor, a pager, or
        // a saved call to restart.  `RestartSyscall` is here because nothing
        // in this kernel sets up the state it would resume, so a success would
        // be a call answering about a restart that never happened.
        let _ = call;
        return Some(CallOutcome::Return(abi::syscall::encode_error(
            Error::NotImplemented,
        )));
    }
    None
}

/// Serve `ImagePath(buffer, length)`: the path this process was started from.
///
/// The bytes are in the `exec` block the kernel wrote below the stack top,
/// and the pointer to them is what the program's first stack word holds.  This
/// answers the same string by reading it back through the caller's own stack
/// pointer, which is the only place the kernel keeps it: there is no per-task
/// path field, because the program already has one and a second copy is a
/// second thing to keep in step.
fn image_path(call: arch::CallFrame) -> CallOutcome {
    let buffer = call.arguments[0];
    let length = call.arguments[1];
    if length == 0 || length > IMAGE_PATH_MAX {
        return CallOutcome::Return(abi::syscall::encode_error(Error::InvalidArgument));
    }
    if !crate::address_space::user_range(buffer, length, true) {
        return CallOutcome::Return(abi::syscall::encode_error(Error::InvalidArgument));
    }
    let Some(path) = crate::scheduler::current_image_path() else {
        return CallOutcome::Return(abi::syscall::encode_error(Error::NotImplemented));
    };
    if length < path.len() + 1 {
        return CallOutcome::Return(abi::syscall::encode_error(Error::InvalidArgument));
    }
    // SAFETY: the range was admitted writable above, and the path plus its
    // terminator fits inside `length` by the check just above.
    unsafe {
        core::ptr::copy_nonoverlapping(path.as_ptr(), buffer as *mut u8, path.len());
        core::ptr::write_volatile((buffer + path.len()) as *mut u8, 0);
    }
    arch::serial::write_str("protofire: answered the image path\n");
    CallOutcome::Return(path.len())
}

/// Serve `CurrentDir(buffer, length)`: the caller's directory.
fn current_dir(call: arch::CallFrame) -> CallOutcome {
    let buffer = call.arguments[0];
    let length = call.arguments[1];
    let Some(dir) = crate::scheduler::current_dir() else {
        return CallOutcome::Return(abi::syscall::encode_error(Error::NotImplemented));
    };
    if length < dir.len() {
        return CallOutcome::Return(abi::syscall::encode_error(Error::InvalidArgument));
    }
    if !crate::address_space::user_range(buffer, length, true) {
        return CallOutcome::Return(abi::syscall::encode_error(Error::InvalidArgument));
    }
    // SAFETY: the range was admitted writable above and `dir.len()` is at most
    // `length` by the check just above.
    unsafe {
        core::ptr::copy_nonoverlapping(dir.as_ptr(), buffer as *mut u8, dir.len());
    }
    CallOutcome::Return(dir.len())
}

/// Serve `SetCurrentDir(path, length)`: the caller's directory changes.
///
/// The path is normalised against the current one and must name a directory
/// the namespace can resolve: a program that set its directory to a path
/// nothing answers would have a working directory every later relative path
/// failed under, with nothing to say why.
fn set_current_dir(call: arch::CallFrame) -> CallOutcome {
    let address = call.arguments[0];
    let length = call.arguments[1];
    let Some(path) = read_string(address, length, crate::scheduler::task::CURRENT_DIR_MAX) else {
        return CallOutcome::Return(abi::syscall::encode_error(Error::InvalidArgument));
    };
    let base = crate::scheduler::current_dir()
        .and_then(|bytes| alloc::string::String::from_utf8(bytes).ok())
        .unwrap_or_else(|| alloc::string::String::from("/"));
    let Ok(resolved) = fs::path::normalize_path(&path, &base) else {
        return CallOutcome::Return(abi::syscall::encode_error(Error::InvalidArgument));
    };
    // The directory has to exist: resolving it through the namespace is what
    // says so, and a lookup that fails is the answer that keeps a program from
    // moving to nowhere.
    if crate::syscall::table::lookup_path(&resolved).is_none() {
        return CallOutcome::Return(abi::syscall::encode_error(Error::NotFound));
    }
    if !crate::scheduler::set_current_dir(resolved.as_bytes()) {
        return CallOutcome::Return(abi::syscall::encode_error(Error::InvalidArgument));
    }
    arch::serial::write_str("protofire: process changed its directory\n");
    CallOutcome::Return(0)
}

/// Read a caller string with a bound.
fn read_string(address: usize, length: usize, bound: usize) -> Option<alloc::string::String> {
    if length == 0 || length > bound {
        return None;
    }
    if !crate::address_space::user_range(address, length, false) {
        return None;
    }
    // SAFETY: the range is inside the user window and not empty, which
    // `user_range` checked, and the pages behind it are mapped in the calling
    // task's own root.
    let bytes = unsafe { core::slice::from_raw_parts(address as *const u8, length) };
    core::str::from_utf8(bytes)
        .ok()
        .map(alloc::string::String::from)
}

/// Serve `Yield()`: the calling task gives up its CPU.
///
/// The frame is saved and the scheduler picks the next task, which is the
/// same path a preemption takes.  A machine with nothing else runnable comes
/// back to this task, which is what a yield with one task must do rather than
/// stopping.
fn yield_cpu(frame: &mut arch::Context) -> CallOutcome {
    if matches!(
        crate::scheduler::advance(frame, false),
        arch::CallOutcome::Return(_)
    ) {
        arch::serial::write_str("protofire: a process yielded its cpu\n");
        return CallOutcome::Exit;
    }
    arch::serial::write_str("protofire: nothing runnable for this cpu, waiting\n");
    crate::scheduler::idle_until_woken();
    crate::scheduler::switch_without_saving(frame)
}
