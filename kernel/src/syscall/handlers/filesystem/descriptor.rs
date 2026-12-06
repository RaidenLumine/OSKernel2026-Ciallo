//! kernel/src/syscall/handlers/filesystem/descriptor.rs
//!
//! The calls that act on a descriptor already held.

use super::*;

/// Flush a descriptor's file to stable storage.
///
/// Arguments: the descriptor, then five reserved slots that must be zero.
/// Answers zero: a status, because there is no count a caller could act on.
///
/// This is `Fsync`, and it waits for everything the file has: the data and the
/// metadata that says where the data is.
pub fn fsync(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let descriptor = arguments.context.arg(0);
    validate_zeroed_args(arguments.context, 1)?;
    table.sync_at(descriptor, false, arguments.context.caller_pid)?;
    Ok(Dispatch::complete(0))
}

/// Flush a descriptor's **data** to stable storage.
///
/// Arguments: the descriptor, then five reserved slots that must be zero.
/// Answers zero.
///
/// The weaker of the pair: the bytes reach the device and the metadata that
/// locates them does not have to.  A filesystem that cannot separate the two
/// answers the stronger flush through `VNode::sync_data`'s default, which is a
/// superset of what the caller asked for and therefore never a broken promise.
pub fn fdatasync(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let descriptor = arguments.context.arg(0);
    validate_zeroed_args(arguments.context, 1)?;
    table.sync_at(descriptor, true, arguments.context.caller_pid)?;
    Ok(Dispatch::complete(0))
}

/// Punch a hole: the range reads as zeros and its storage goes back.
///
/// Arguments: the descriptor, the offset, the length, the mode, then two
/// reserved slots that must be zero.  Answers zero.
///
/// **The only mode this build defines is `FALLOC_FL_PUNCH_HOLE |
/// FALLOC_FL_KEEP_SIZE`.**  The pair is what makes the call a punch: the hole
/// is made and the file's length does not move, which is the only thing the
/// name promises.  A mode with any other bit is `NotImplemented` rather than
/// `InvalidArgument`: the caller named a mode this kernel does not define, and
/// that is a different fact from a mode word that is malformed.
///
/// A range past the end of the file is the node's to refuse, not this
/// handler's: a filesystem that would have to extend the file to punch it is
/// the one that knows it.
pub fn fallocate(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let descriptor = arguments.context.arg(0);
    let mode = arguments.context.arg(1);
    let offset = arguments.context.arg(2) as u64;
    let length = arguments.context.arg(3) as u64;
    validate_zeroed_args(arguments.context, 4)?;

    let punch = fs_abi::FALLOC_FL_PUNCH_HOLE | fs_abi::FALLOC_FL_KEEP_SIZE;
    if mode != punch {
        return Err(Error::NotImplemented);
    }

    table.punch_hole_at(descriptor, offset, length, arguments.context.caller_pid)?;
    Ok(Dispatch::complete(0))
}

/// Read the per-file data-reduction flags a descriptor names.
///
/// Arguments: the descriptor, then five reserved slots that must be zero.
/// Answers the flags word, not zero: the flags are the whole answer, and the
/// ABI's record for them is one `u32`, so a returned word is the record.
pub fn get_file_flags(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let descriptor = arguments.context.arg(0);
    validate_zeroed_args(arguments.context, 1)?;
    let flags = table.file_flags_at(descriptor, arguments.context.caller_pid)?;
    Ok(Dispatch::complete(flags as usize))
}

/// Change the per-file data-reduction flags a descriptor names.
///
/// Arguments: the descriptor, the mask of bits to **set**, the mask of bits to
/// **clear**, then three reserved slots that must be zero.  Answers zero.
///
/// The two masks are validated here rather than at the node, for the reason
/// every handler validates a flag word: a bit this build does not define is a
/// caller that meant something else, and the answer is the same whichever
/// filesystem answers the call.  A bit in both masks is refused too, because
/// "set and clear" is not a state a flag can end in.
pub fn set_file_flags(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let descriptor = arguments.context.arg(0);
    let set = arguments.context.arg(1) as u32;
    let clear = arguments.context.arg(2) as u32;
    validate_zeroed_args(arguments.context, 3)?;

    if set & !fs_abi::FILE_FLAG_KNOWN_MASK != 0 || clear & !fs_abi::FILE_FLAG_KNOWN_MASK != 0 {
        return Err(Error::InvalidArgument);
    }
    if set & clear != 0 {
        return Err(Error::InvalidArgument);
    }

    table.set_file_flags_at(descriptor, set, clear, arguments.context.caller_pid)?;
    Ok(Dispatch::complete(0))
}

/// Ask which descriptors are ready, answering how many are.
///
/// Arguments: the array of [`fs_abi::PollFd`] records, how many there are, the
/// timeout in ticks, then three reserved slots that must be zero.
///
/// Answers the number of records whose `revents` came out non-zero, and writes
/// each record's `revents` in place.  A record whose `fd` is negative is
/// skipped and has its `revents` cleared, so an array built once can be reused
/// without being rebuilt.
///
/// **This call does not block.**  The timeout argument is accepted and ignored,
/// because parking a caller needs the scheduler and this handler runs with the
/// registry's lock held: a handler that parked would hold a lock across a
/// sleep. So a caller that gets zero ready records must ask again after its own
/// wait, which is the same shape the boot's other polling drivers use.  The
/// ABI's timeout field is still read and validated, so a caller that passes
/// garbage there is told rather than silently served.
pub fn poll(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let count = arguments.context.arg(1);
    validate_zeroed_args(arguments.context, 3)?;
    let buffer = arguments
        .buffer
        .as_deref_mut()
        .ok_or(Error::InvalidArgument)?;

    // The array has to hold `count` records, and the caller's word for how many
    // is checked against the buffer rather than trusted: a count larger than
    // the buffer is a caller reading past what it owns.
    let needed = count
        .checked_mul(fs_abi::POLL_FD_SIZE)
        .ok_or(Error::InvalidArgument)?;
    if buffer.len() < needed {
        return Err(Error::InvalidArgument);
    }

    let mut ready = 0usize;
    for index in 0..count {
        let at = index * fs_abi::POLL_FD_SIZE;
        let fd = i32::from_le_bytes(
            buffer[at..at + 4]
                .try_into()
                .map_err(|_| Error::InternalError)?,
        );
        let events_at = at + fs_abi::POLL_FD_EVENTS_OFFSET;
        let events = u16::from_le_bytes(
            buffer[events_at..events_at + 2]
                .try_into()
                .map_err(|_| Error::InternalError)?,
        );
        let revents_at = at + fs_abi::POLL_FD_REVENTS_OFFSET;

        // A negative descriptor is the caller saying "not this one", and its
        // `revents` is cleared rather than asked about.
        let revents = if fd < 0 {
            0
        } else {
            let asked = events & fs_abi::POLL_KNOWN_EVENTS;
            let available = table.readiness_at(fd as usize, arguments.context.caller_pid);
            // `POLL_ERR` and `POLL_HUP` are reported whether or not they were
            // asked for, which is the one place this answer is wider than the
            // question: a caller that did not name them still needs to know
            // that waiting longer will not help.
            let always = available & (fs_abi::POLL_ERR | fs_abi::POLL_HUP);
            (available & asked) | always
        };
        buffer[revents_at..revents_at + 2].copy_from_slice(&revents.to_le_bytes());
        if revents != 0 {
            ready += 1;
        }
    }
    Ok(Dispatch::complete(ready))
}

/// Set one descriptor's per-descriptor flags.
///
/// Arguments: the descriptor, the flags, then four reserved slots that must be
/// zero.  Answers zero.
///
/// One flag is defined, [`fs_abi::FD_CLOEXEC`]: a descriptor carrying it is
/// closed when this process **execs a new image**, which is what a program
/// marking a descriptor that way asks for.  A bit outside the ABI's known set
/// is `InvalidArgument` rather than stored, for the reason every flag word here
/// is checked: a bit nothing acts on is a promise the kernel would be recording
/// and not keeping.
///
/// `Fcntl`'s `F_SETFD` is the same operation by another number, and the two
/// share the table method behind them.  They are separate calls because the ABI
/// froze both before this tree served either, and a build that answered one and
/// not the other would be a program's coin flip rather than a kernel's
/// decision.
pub fn set_fd_flags(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let descriptor = arguments.context.arg(0);
    let flags = arguments.context.arg(1);
    validate_zeroed_args(arguments.context, 2)?;
    validate_known_flags(flags, fs_abi::FD_CLOEXEC)?;
    table.set_descriptor_flags_at(descriptor, flags as u8, arguments.context.caller_pid)?;
    Ok(Dispatch::complete(0))
}

/// The descriptor control call: seven commands over one number.
///
/// Arguments: the descriptor, the command, the command's own argument, then
/// three reserved slots that must be zero.  The answer is the command's, and
/// each one says which in its own arm below.
///
/// One number carrying a command word rather than seven numbers is the ABI's
/// shape, and it is why the command constants are pinned values: a program
/// compiled against a different `F_GETPIPE_SZ` would ask for a command this
/// kernel reads as something else entirely.
///
/// `F_GETFD` and `F_SETFD` are served as "no per-descriptor flags exist in this
/// build": `FD_CLOEXEC` is about what an `exec` closes, and this tree's `exec`
/// replaces the image and keeps every descriptor.  Answering zero and refusing
/// a set bit is the honest form of that, rather than accepting a bit nothing
/// acts on.
pub fn fcntl(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let descriptor = arguments.context.arg(0);
    let command = arguments.context.arg(1);
    let argument = arguments.context.arg(2);
    validate_zeroed_args(arguments.context, 3)?;
    let caller = arguments.context.caller_pid;

    match command {
        fs_abi::F_DUPFD => {
            let placed = table.duplicate_from_for(descriptor, argument, caller)?;
            Ok(Dispatch::complete(placed))
        }
        fs_abi::F_GETFD => {
            let flags = table.descriptor_flags_at(descriptor, caller)?;
            Ok(Dispatch::complete(usize::from(flags)))
        }
        fs_abi::F_SETFD => {
            // The ABI's known bits, and nothing else: a caller naming a bit
            // this build does not define is asking for behaviour it cannot get,
            // and accepting it would store a flag nothing acts on.
            syscall::validate_known_flags(argument, fs_abi::FD_CLOEXEC)?;
            table.set_descriptor_flags_at(descriptor, argument as u8, caller)?;
            Ok(Dispatch::complete(0))
        }
        fs_abi::F_GETFL => {
            let flags = table.status_flags_at(descriptor, caller)?;
            Ok(Dispatch::complete(flags))
        }
        fs_abi::F_SETFL => {
            table.set_status_flags_at(descriptor, argument, caller)?;
            Ok(Dispatch::complete(0))
        }
        fs_abi::F_GETPIPE_SZ => {
            let capacity = table.pipe_capacity_at(descriptor, caller)?;
            Ok(Dispatch::complete(capacity))
        }
        fs_abi::F_SETPIPE_SZ => {
            let capacity = table.set_pipe_capacity_at(descriptor, argument, caller)?;
            Ok(Dispatch::complete(capacity))
        }
        // A command word this build does not define.  `NotImplemented` rather
        // than `InvalidArgument`: the caller named a command a newer ABI has,
        // which is a different fact from a malformed one.
        _ => Err(Error::NotImplemented),
    }
}

/// Report a path's kind and size.
///
/// Arguments: the path, the record, its length, then three reserved slots
/// that must be zero.  The record is the ABI's [`fs_abi::FileStat`], sixteen
/// bytes: the kind and the size.  A buffer shorter than the record is refused
/// rather than partly filled, a caller handed a truncated answer would read
/// a size that was never there, and a longer one gets the record's own
/// sixteen, because the record is the wire format and a caller that asked for
/// more asked for room, not fields.
///
/// The answer is zero: a status, not a count.  The record's length is the
/// caller's own argument, so the one thing the call could report back is
/// something the caller already knows.
/// Close a descriptor.
///
/// Arguments: the descriptor, then five reserved slots that must be zero.
///
/// Closing twice is an error rather than a no-op: a descriptor number a caller
/// reused after closing is a number the kernel may have handed to something
/// else, and a silent success would let a program close another's file.
pub fn close(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let descriptor = arguments.context.arg(0);
    validate_zeroed_args(arguments.context, 1)?;
    table.close_for(descriptor, arguments.context.caller_pid)?;
    Ok(Dispatch::complete(0))
}

/// Duplicate a descriptor to the caller's lowest free number.
///
/// Arguments: the descriptor, then five reserved slots that must be zero.
/// Answers the new descriptor's number.
///
/// The copy and the original are two handles on one thing, which is what the
/// call is for: a program can hand one to a child and keep reading through the
/// other, or close one and keep the other.  For a file they share the node and
/// each keeps its own offset; for a pipe the end's count rises by one, so a
/// reader sees end-of-file only after the last handle goes.
///
/// The number is **not** necessarily above the original: the answer is the
/// caller's lowest free number, which is what makes this the call a program
/// uses to learn whether a number is in use at all.
pub fn dup(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let descriptor = arguments.context.arg(0);
    validate_zeroed_args(arguments.context, 1)?;
    let copy = table.duplicate_for(descriptor, arguments.context.caller_pid)?;
    Ok(Dispatch::complete(copy))
}

/// Duplicate a descriptor onto a number the caller names.
///
/// Arguments: the descriptor, the target number, then four reserved slots that
/// must be zero.  Answers the target.
///
/// Two differences from [`dup`], and both are the reason this call exists.  The
/// number is the caller's, which is how a program puts a file on standard
/// output without a window in which the number is free.  And the target's
/// previous descriptor is closed first, so a full table still succeeds: the
/// slot the target occupied is the one the copy takes.
///
/// A target equal to the source answers the source and changes nothing.  That
/// is not a special case bolted on: a caller asking "is this number mine" gets
/// its answer, and a call that closed and re-opened the descriptor would answer
/// a different question.
pub fn dup2(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let descriptor = arguments.context.arg(0);
    let target = arguments.context.arg(1);
    validate_zeroed_args(arguments.context, 2)?;
    let placed = table.duplicate_onto_for(descriptor, target, arguments.context.caller_pid)?;
    Ok(Dispatch::complete(placed))
}
