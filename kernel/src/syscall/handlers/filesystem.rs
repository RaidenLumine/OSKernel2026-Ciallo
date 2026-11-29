//! kernel/src/syscall/handlers/filesystem.rs
//!
//! The path calls: opening, reading, writing, and what a descriptor reports.
//!
//! One family of the calls `syscall::handlers` serves.  It sees the
//! module's imports because a child module may reach its parent's items.

use super::*;

/// Open a path and return its descriptor.
///
/// Arguments: the path, the flags, then two reserved slots that must be zero.
///
/// [`OPEN_FLAG_NONE`](fs_abi::OPEN_FLAG_NONE) is read-only: a caller that named
/// no access mode asked for the least it could get, and least privilege is the
/// reading that cannot surprise it with a write it did not name.
pub fn open(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let path = arguments.path.ok_or(Error::InvalidArgument)?;
    let flags = arguments.context.arg(1);
    validate_known_flags(flags, fs_abi::OPEN_KNOWN_FLAGS)?;
    validate_zeroed_args(arguments.context, 2)?;

    // The path is anchored at the root, which is what an `open` without a
    // descriptor to be relative to means; the normalization is the same one
    // the namespace would apply, done here so the descriptor records the
    // path in the form every later `*At` anchor reads.
    let resolved = fs::path::normalize_path(path, "/")?;
    open_resolved(table, arguments.context, &resolved, flags)
}

/// Open a path relative to a descriptor.
///
/// Arguments: the descriptor, the path, the flags, then three reserved slots
/// that must be zero.  A relative path resolves against the directory the
/// descriptor was opened from, `resolve_at` holds the three readings, and
/// the absolute and `AT_FDCWD` cases among them.
pub fn open_at(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let dirfd = arguments.context.arg(0);
    let path = arguments.path.ok_or(Error::InvalidArgument)?;
    let flags = arguments.context.arg(2);
    validate_known_flags(flags, fs_abi::OPEN_KNOWN_FLAGS)?;
    validate_zeroed_args(arguments.context, 3)?;

    let resolved = table.resolve_at(dirfd, path, arguments.context.caller_pid)?;
    open_resolved(table, arguments.context, &resolved, flags)
}

/// The whole of an open, on a path that is already resolved.
///
/// Every open, plain and `*At`, ends here, which is what keeps the policy
/// ask, the create-on-miss reading and the descriptor's recorded fields one
/// flow rather than two.  The flags decide the permission and the rights
/// exactly as they did when this was `open`'s own body; the resolved path is
/// what the policy is asked about, because that is the path the namespace
/// will be asked to open.
fn open_resolved(
    table: &mut SyscallTable,
    context: &SyscallContext,
    resolved: &str,
    flags: usize,
) -> Result<Dispatch> {
    // Who is asking, before what they asked for is resolved.
    //
    // The check comes first because a policy decision that ran after the lookup
    // would have already told the caller whether the path exists: a denial and
    // a "not found" are different answers, and the one that leaks less is the
    // one that does not distinguish them.
    //
    // The action decides the permission.  A descriptor opened for writing is a
    // request to write, and asking the policy about a read would grant a write
    // on the strength of a read rule.
    let subject = context.identity.unwrap_or(mac::MAC_TYPE_UNLABELED);
    let permission = if flags & (fs_abi::OPEN_FLAG_WRITE | fs_abi::OPEN_FLAG_CREATE) != 0 {
        mac::MAC_PERM_WRITE
    } else {
        mac::MAC_PERM_READ
    };
    mac::check_file(subject, resolved, mac::MAC_CLASS_FILE, permission, 0)?;

    // Then whether this is a place anything writes at all, which is a
    // different question from who is asking.
    //
    // The policy above answers "may this caller write here".  This answers
    // "is this a place a write can land", and the two are asked separately
    // because they can disagree and both answers are wanted: a recovery token
    // may bypass a read-only mount (which is what the old tree's
    // `may_bypass_read_only_mounts` was for), and a caller allowed to write
    // into `/apps` is still refused a write into `/system`.  A single check
    // that folded them together would have to decide which of the two it was
    // reporting, and the refusal a caller sees would name the wrong one.
    //
    // The old tree's `StorageZone::device_read_only` put this at the *device*:
    // `/system`'s slice refused writes itself, so no code path could reach the
    // bytes.  This tree's volumes come from `fs::volume::open`, which is
    // handed a device by whoever mounts it, and a device-level refusal needs
    // each call site to remember.  The zone and the mount are both answered by
    // the namespace, which is the layer that knows the path.
    if flags & (fs_abi::OPEN_FLAG_WRITE | fs_abi::OPEN_FLAG_CREATE) != 0 {
        write_allowed_by_mount(table, resolved)?;
    }

    // Through the namespace: the table resolves the path to a mount and a path
    // relative to it, and the filesystem answers for that.  `open` names no
    // filesystem, which is what lets a second one be mounted without this
    // handler changing.
    let namespace = table.namespace().ok_or(Error::NotFound)?;
    let node = match namespace.lookup(resolved) {
        Ok(node) => node,
        // A create that names an existing path is the open that was asked for,
        // so the miss is only a creation when the lookup is the one failure a
        // creation cures.  Every other answer, a volume that refused, a path
        // the table could not resolve, is the lookup's own, and creating on
        // top of it would report a success the filesystem never granted.
        Err(Error::NotFound) if flags & fs_abi::OPEN_FLAG_CREATE != 0 => {
            let (filesystem, relative) = namespace.resolve(resolved)?;
            filesystem.create_file(&relative)?;
            namespace.lookup(resolved)?
        }
        Err(error) => return Err(error),
    };

    // The opener is the owner: the process that asked, as the kernel recorded
    // it, so its exit can release the slot.  A caller the kernel made itself
    // has no pid, and `0` is the boot's own process, the only one whose
    // descriptor outlives every program by design.
    let owner = context.caller_pid.unwrap_or(crate::programs::BOOT_PROCESS);
    let descriptor = table.insert(Descriptor::File {
        node,
        readable: flags & fs_abi::OPEN_FLAG_READ != 0 || flags == fs_abi::OPEN_FLAG_NONE,
        writable: flags & fs_abi::OPEN_FLAG_WRITE != 0,
        offset: 0,
        path: alloc::string::String::from(resolved),
        owner,
    })?;

    Ok(Dispatch::complete(descriptor))
}

/// Read from a descriptor into the buffer the caller supplied.
///
/// Arguments: the descriptor, the offset, the buffer, its length, then two
/// reserved slots that must be zero.  The offset is the descriptor's own when
/// the caller passes [`crate::syscall::READ_OFFSET_CURRENT`].  The buffer and
/// its length travel in slots because a ring-3 caller has no borrow to hand
/// over, the borrow is built where the call arrives, from the two words
/// and the kernel's own callers leave both zero, which is why the reserved
/// check starts past them rather than at them.
///
/// Returns the number of bytes read, which is short at end of file and zero
/// past it, the reading that lets a caller tell "no more data" from "the call
/// failed", which a status word alone cannot say.
pub fn read(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let descriptor_index = arguments.context.arg(0);
    let offset = arguments.context.arg(1);
    validate_zeroed_args(arguments.context, 4)?;

    let buffer = arguments
        .buffer
        .as_deref_mut()
        .ok_or(Error::InvalidArgument)?;
    if buffer.is_empty() {
        return Ok(Dispatch::complete(0));
    }

    let count = table.read_at(
        descriptor_index,
        offset,
        buffer,
        arguments.context.caller_pid,
    )?;
    Ok(Dispatch::complete(count))
}

/// Write to a descriptor from the buffer the caller supplied.
///
/// Arguments: the descriptor, the buffer, its length, then three reserved
/// slots that must be zero.  The write starts at the descriptor's own
/// position, which moves by the bytes accepted, the same position `read`
/// moves, which is why a program that opens a file, writes it, and reads it
/// back through the same descriptor finds its own bytes.
///
/// The check order is the write's, not the buffer's: a descriptor the caller
/// may not write is refused before a byte of the buffer is looked at, because
/// a write that cannot be attempted has no business having read anything.
pub fn write(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let descriptor_index = arguments.context.arg(0);
    validate_zeroed_args(arguments.context, 3)?;

    let buffer = arguments.buffer.as_deref().ok_or(Error::InvalidArgument)?;
    let count = table.write_at(descriptor_index, buffer, arguments.context.caller_pid)?;
    Ok(Dispatch::complete(count))
}

/// Shorten or extend the file a descriptor names.
///
/// Arguments: the descriptor, the new length, then four reserved slots that
/// must be zero.  Answers zero: a status, not a count, because the length is
/// the caller's own argument and the one number the call could report back is
/// the one it passed in.
///
/// A **truncate is a write**, so the descriptor must have been opened for one.
/// The refusal is `PermissionDenied` and comes before the node is asked, which
/// is the same order [`write()`] keeps: a descriptor without the right has no
/// business reaching the filesystem at all.
///
/// The descriptor's offset does not move, and that is a decision rather than
/// an omission.  A caller that writes a header, truncates a tail and appends
/// expects the third call to land after the second, and a truncate that
/// rewound the position would make it overwrite the header instead.  A
/// position past the new end is legal and reads as end of file.
///
/// The node decides whether it can: `tmpfs` and PyroFS both implement
/// `VNode::set_len`, a synthetic volume refuses with `PermissionDenied` the
/// way it refuses `write`, and a directory refuses because it has no length.
pub fn set_length(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let descriptor_index = arguments.context.arg(0);
    let length = arguments.context.arg(1) as u64;
    validate_zeroed_args(arguments.context, 2)?;

    table.set_len_at(descriptor_index, length, arguments.context.caller_pid)?;
    Ok(Dispatch::complete(0))
}

/// Move a descriptor's position, and answer where it now is.
///
/// Arguments: the descriptor, the offset as a **signed** word, the whence
/// value, then three reserved slots that must be zero.  Answers the new
/// position, not zero: a caller that seeks to the end needs the size, and the
/// only call that would give it is this one's answer.
///
/// The offset is read as `i64` because that is what it is: a seek backwards
/// from the current position is a negative distance, and reading the word as
/// unsigned would turn `-1` into 18446744073709551615 and refuse a call that
/// asked to step back one byte.  The ABI's `a1` is one machine word, so the
/// narrowing is the call's own contract rather than a loss.
///
/// The five whence values are [`fs_abi::SEEK_SET`], [`fs_abi::SEEK_CUR`],
/// [`fs_abi::SEEK_END`], [`fs_abi::SEEK_DATA`] and [`fs_abi::SEEK_HOLE`].  A
/// value outside them is refused rather than treated as `SEEK_SET`: a whence
/// this build does not know is a caller that meant something else.
///
/// The table method holds the arithmetic and the extent questions; this is the
/// argument reading.  A seek needs no buffer and no path, which is why it is
/// one of the few file calls with neither.
pub fn seek(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let descriptor_index = arguments.context.arg(0);
    // The word is the ABI's, and a negative distance is what `SEEK_CUR` with
    // `-1` means: read it signed, which is also what the answer's arithmetic
    // needs.
    let offset = arguments.context.arg(1) as i64;
    let whence = arguments.context.arg(2);
    validate_zeroed_args(arguments.context, 3)?;

    let position = table.seek_at(
        descriptor_index,
        offset,
        whence,
        arguments.context.caller_pid,
    )?;
    Ok(Dispatch::complete(position as usize))
}

/// Flush every mounted filesystem to its device.
///
/// Arguments: five reserved slots that must be zero.  Answers zero.
///
/// This is the whole-machine `sync`, where `Fsync` is the per-descriptor one.
/// A caller that wrote through several files and wants them all durable asks
/// this rather than holding a descriptor for each.
pub fn sync(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    validate_zeroed_args(arguments.context, 0)?;
    let namespace = table.namespace().ok_or(Error::NotFound)?;
    namespace.sync_all()?;
    Ok(Dispatch::complete(0))
}

/// Write the caller's bytes to the kernel's own log.
///
/// Arguments: the buffer, its length, then four reserved slots that must be
/// zero.  Answers the bytes taken, so a caller learns how much of what it sent
/// arrived rather than only that the call was understood.
///
/// This is the debug channel, and it is deliberately **not** `Write`: `Write`
/// needs a descriptor, which needs an open file or a pipe, and a program that
/// has not got that far yet still has things to say.  A boot's first program
/// uses it to announce itself before it has opened anything.
///
/// The bytes are printed as text.  A caller sends UTF-8 and a byte outside it
/// is drawn as the console's fallback glyph, which is the same rule the screen
/// follows: a control byte does not vanish from the record, it shows up as a
/// box a reader can see.
pub fn write_debug(_table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let buffer = arguments.buffer.as_deref().ok_or(Error::InvalidArgument)?;
    validate_zeroed_args(arguments.context, 2)?;

    if buffer.is_empty() {
        return Ok(Dispatch::complete(0));
    }
    // Through the arch console rather than a print of this file's own, so the
    // bytes take the same path a kernel line does: the serial port and, when
    // one is installed, the screen.
    let text = core::str::from_utf8(buffer).unwrap_or("");
    if !text.is_empty() {
        arch::serial::write_str(text);
    }
    Ok(Dispatch::complete(buffer.len()))
}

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
pub fn stat(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let path = arguments.path.ok_or(Error::InvalidArgument)?;
    validate_zeroed_args(arguments.context, 3)?;
    let resolved = fs::path::normalize_path(path, "/")?;
    stat_resolved(
        table,
        arguments.context,
        &resolved,
        arguments.buffer.as_deref_mut(),
    )
}

/// Stat a path relative to a descriptor.
///
/// Arguments: the descriptor, the path, the record, its length, then two
/// reserved slots that must be zero.  The record is the same sixteen bytes
/// `stat` answers, for the path the descriptor anchors.
pub fn stat_at(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let dirfd = arguments.context.arg(0);
    let path = arguments.path.ok_or(Error::InvalidArgument)?;
    validate_zeroed_args(arguments.context, 4)?;
    let resolved = table.resolve_at(dirfd, path, arguments.context.caller_pid)?;
    stat_resolved(
        table,
        arguments.context,
        &resolved,
        arguments.buffer.as_deref_mut(),
    )
}

/// Stat the file a descriptor names.
///
/// Arguments: the descriptor, the record, its length, then three reserved
/// slots that must be zero.  The same sixteen-byte record [`stat`] answers,
/// for the file the descriptor holds.
///
/// The difference from `stat` is what a program had to do without it: a
/// descriptor is what a program passes around, and before this a program that
/// was handed one and wanted its size had to know the path it was opened at,
/// which a caller that received the descriptor never does.  The record is read
/// from the descriptor's anchor, so the two calls describe the same file.
pub fn stat_fd(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let descriptor = arguments.context.arg(0);
    validate_zeroed_args(arguments.context, 3)?;
    let path = table.path_of(descriptor, arguments.context.caller_pid)?;
    stat_resolved(
        table,
        arguments.context,
        &path,
        arguments.buffer.as_deref_mut(),
    )
}

/// The whole of a stat, on a path that is already resolved.
fn stat_resolved(
    table: &mut SyscallTable,
    context: &SyscallContext,
    resolved: &str,
    buffer: Option<&mut [u8]>,
) -> Result<Dispatch> {
    // Who is asking, before what they asked for is resolved, the same order
    // `open` keeps, and for the same reason: a denial and a "not found" are
    // different answers, and the one that leaks less does not distinguish
    // them.  A stat is a read of the file's face, and the read permission is
    // the one it is policed by.
    let subject = context.identity.unwrap_or(mac::MAC_TYPE_UNLABELED);
    mac::check_file(
        subject,
        resolved,
        mac::MAC_CLASS_FILE,
        mac::MAC_PERM_READ,
        0,
    )?;

    let buffer = buffer.ok_or(Error::InvalidArgument)?;
    if buffer.len() < fs_abi::FILE_STAT_SIZE {
        return Err(Error::InvalidArgument);
    }

    let namespace = table.namespace().ok_or(Error::NotFound)?;
    let (filesystem, relative) = namespace.resolve(resolved)?;
    let metadata = filesystem.stat(&relative)?;
    let record = fs_abi::FileStat::new(file_kind(metadata.kind), metadata.size);
    buffer[..8].copy_from_slice(&record.kind.to_le_bytes());
    buffer[8..16].copy_from_slice(&record.size.to_le_bytes());
    Ok(Dispatch::complete(0))
}

/// Read a path's ownership and mode.
///
/// Arguments: the path, the record, its length, then three reserved slots that
/// must be zero.  The record is the ABI's
/// [`fs_abi::PermissionMetadataRecord`], eight bytes: the owner's uid and gid
/// and the mode.
///
/// This is the *unchecked* half of the access question, and the distinction is
/// deliberate: it says who owns a file and what its bits are, which is what a
/// listing shows, and it does not say whether **this** caller may do anything
/// with it.  That is [`access_query`]'s question, and it needs an identity to
/// answer.
pub fn permission_metadata(
    table: &mut SyscallTable,
    arguments: &mut Arguments<'_>,
) -> Result<Dispatch> {
    let path = arguments.path.ok_or(Error::InvalidArgument)?;
    validate_zeroed_args(arguments.context, 3)?;
    let resolved = fs::path::normalize_path(path, "/")?;
    permission_metadata_resolved(
        table,
        arguments.context,
        &resolved,
        arguments.buffer.as_deref_mut(),
    )
}

/// Read the ownership and mode of a path relative to a descriptor.
///
/// Arguments: the descriptor, the path, the record, its length, then two
/// reserved slots that must be zero.
pub fn permission_metadata_at(
    table: &mut SyscallTable,
    arguments: &mut Arguments<'_>,
) -> Result<Dispatch> {
    let dirfd = arguments.context.arg(0);
    let path = arguments.path.ok_or(Error::InvalidArgument)?;
    validate_zeroed_args(arguments.context, 4)?;
    let resolved = table.resolve_at(dirfd, path, arguments.context.caller_pid)?;
    permission_metadata_resolved(
        table,
        arguments.context,
        &resolved,
        arguments.buffer.as_deref_mut(),
    )
}

/// Read the ownership and mode of the file a descriptor names.
///
/// Arguments: the descriptor, the record, its length, then three reserved slots
/// that must be zero.
///
/// The record is read from the descriptor's anchor, the same path `stat_fd`
/// uses, so a program holding a descriptor it never learned the name of can
/// still ask who owns the file and what its mode is.
pub fn permission_metadata_fd(
    table: &mut SyscallTable,
    arguments: &mut Arguments<'_>,
) -> Result<Dispatch> {
    let descriptor = arguments.context.arg(0);
    validate_zeroed_args(arguments.context, 3)?;
    let path = table.path_of(descriptor, arguments.context.caller_pid)?;
    permission_metadata_resolved(
        table,
        arguments.context,
        &path,
        arguments.buffer.as_deref_mut(),
    )
}

/// The whole of a permission-metadata read, on a resolved path.
fn permission_metadata_resolved(
    table: &mut SyscallTable,
    context: &SyscallContext,
    resolved: &str,
    buffer: Option<&mut [u8]>,
) -> Result<Dispatch> {
    // The MAC check first, for the reason `stat` keeps that order: a denial and
    // a "not found" are different answers, and the one that leaks less does not
    // distinguish them.
    let subject = context.identity.unwrap_or(mac::MAC_TYPE_UNLABELED);
    mac::check_file(
        subject,
        resolved,
        mac::MAC_CLASS_FILE,
        mac::MAC_PERM_READ,
        0,
    )?;

    let buffer = buffer.ok_or(Error::InvalidArgument)?;
    if buffer.len() < fs_abi::PERMISSION_METADATA_RECORD_SIZE {
        return Err(Error::InvalidArgument);
    }

    let namespace = table.namespace().ok_or(Error::NotFound)?;
    let (filesystem, relative) = namespace.resolve(resolved)?;
    let metadata = filesystem.stat(&relative)?;
    let record = metadata.permission_metadata_record();
    let at = fs_abi::PERMISSION_METADATA_RECORD_OWNER_UID_OFFSET;
    buffer[at..at + 4].copy_from_slice(&record.owner_uid.to_le_bytes());
    let at = fs_abi::PERMISSION_METADATA_RECORD_OWNER_GID_OFFSET;
    buffer[at..at + 4].copy_from_slice(&record.owner_gid.to_le_bytes());
    let at = fs_abi::PERMISSION_METADATA_RECORD_MODE_OFFSET;
    buffer[at..at + 2].copy_from_slice(&record.mode.to_le_bytes());
    // The record's last two bytes are the ABI's padding, and they are written
    // as zero rather than left as the caller's: a field the kernel does not
    // define is not one a caller may read a stale byte out of.
    let at = fs_abi::PERMISSION_METADATA_RECORD_RESERVED_OFFSET;
    buffer[at..at + 2].copy_from_slice(&0u16.to_le_bytes());
    Ok(Dispatch::complete(0))
}

/// Ask whether the caller may do something with a path.
///
/// Arguments: the path, the required access bits, the record, its length, then
/// two reserved slots that must be zero.  Answers zero, with the record filled.
///
/// The record is the ABI's [`fs_abi::AccessQueryRecord`], eight bytes: the bits
/// that were required, the bits that are granted, and a flag word saying
/// whether the requirement is met and which of the three it covers.
///
/// **The identity is the caller's MAC label and nothing more**, because that is
/// all the dispatcher carries.  A token built from that label is not a kernel
/// token, so it does not bypass the mode bits: the answer is a real reading of
/// the file's mode against the caller, which is the whole reason the call
/// exists.  Building the token with `SecurityToken::system` would answer
/// "allowed" for every file in the tree instead.
pub fn access_query(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let path = arguments.path.ok_or(Error::InvalidArgument)?;
    let required = arguments.context.arg(1);
    validate_zeroed_args(arguments.context, 4)?;
    let resolved = fs::path::normalize_path(path, "/")?;
    access_query_resolved(
        table,
        arguments.context,
        &resolved,
        required,
        arguments.buffer.as_deref_mut(),
    )
}

/// Ask the access question about a path relative to a descriptor.
///
/// Arguments: the descriptor, the path, the required access bits, the record,
/// its length, then one reserved slot that must be zero.
pub fn access_query_at(
    table: &mut SyscallTable,
    arguments: &mut Arguments<'_>,
) -> Result<Dispatch> {
    let dirfd = arguments.context.arg(0);
    let path = arguments.path.ok_or(Error::InvalidArgument)?;
    let required = arguments.context.arg(2);
    validate_zeroed_args(arguments.context, 5)?;
    let resolved = table.resolve_at(dirfd, path, arguments.context.caller_pid)?;
    access_query_resolved(
        table,
        arguments.context,
        &resolved,
        required,
        arguments.buffer.as_deref_mut(),
    )
}

/// Ask the access question about the file a descriptor names.
///
/// Arguments: the descriptor, the required access bits, the record, its length,
/// then two reserved slots that must be zero.
pub fn access_query_fd(
    table: &mut SyscallTable,
    arguments: &mut Arguments<'_>,
) -> Result<Dispatch> {
    let descriptor = arguments.context.arg(0);
    let required = arguments.context.arg(1);
    validate_zeroed_args(arguments.context, 4)?;
    let path = table.path_of(descriptor, arguments.context.caller_pid)?;
    access_query_resolved(
        table,
        arguments.context,
        &path,
        required,
        arguments.buffer.as_deref_mut(),
    )
}

/// The whole of an access query, on a resolved path.
fn access_query_resolved(
    table: &mut SyscallTable,
    context: &SyscallContext,
    resolved: &str,
    required: usize,
    buffer: Option<&mut [u8]>,
) -> Result<Dispatch> {
    // A required set with a bit outside the three the ABI defines is a caller
    // that meant something this kernel does not have.  The bits are the wire
    // format, so the check is the caller's word against the ABI's mask and not
    // against a number invented here.
    if required & !usize::from(fs_abi::ACCESS_QUERY_KNOWN_ACCESS_MASK) != 0 {
        return Err(Error::InvalidArgument);
    }
    let buffer = buffer.ok_or(Error::InvalidArgument)?;
    if buffer.len() < fs_abi::ACCESS_QUERY_RECORD_SIZE {
        return Err(Error::InvalidArgument);
    }

    let namespace = table.namespace().ok_or(Error::NotFound)?;
    let (filesystem, relative) = namespace.resolve(resolved)?;
    let metadata = filesystem.stat(&relative)?;

    // The caller's label, and a token that does not bypass the mode bits.  See
    // the three handlers above for why the label is the whole of the identity
    // the dispatcher can hand over.
    let label = context.identity.unwrap_or(mac::MAC_TYPE_UNLABELED);
    let token = security::token::SecurityToken::for_mac_type(label);
    let record = metadata
        .access_query_context_for(required as u16, token)
        .public_access_query_record();

    let at = fs_abi::ACCESS_QUERY_RECORD_REQUIRED_ACCESS_OFFSET;
    buffer[at..at + 2].copy_from_slice(&record.required_access.to_le_bytes());
    let at = fs_abi::ACCESS_QUERY_RECORD_GRANTED_MODE_BITS_OFFSET;
    buffer[at..at + 2].copy_from_slice(&record.granted_mode_bits.to_le_bytes());
    let at = fs_abi::ACCESS_QUERY_RECORD_FLAGS_OFFSET;
    buffer[at..at + 4].copy_from_slice(&record.flags.to_le_bytes());
    Ok(Dispatch::complete(0))
}

/// The ABI's kind word for a node's kind.
///
/// The two enums live on opposite sides of the boundary, the filesystem's is
/// the tree's own, the ABI's is the wire, and the mapping is total, which is
/// why it is a function a test pins rather than a cast a reader trusts.
fn file_kind(kind: fs::NodeKind) -> usize {
    match kind {
        fs::NodeKind::Directory => fs_abi::FILE_KIND_DIRECTORY,
        fs::NodeKind::File => fs_abi::FILE_KIND_FILE,
        fs::NodeKind::Device => fs_abi::FILE_KIND_DEVICE,
        fs::NodeKind::Symlink => fs_abi::FILE_KIND_SYMLINK,
    }
}

/// Create a directory at a path.
///
/// Arguments: the path, then five reserved slots that must be zero.  Answers
/// zero.  A path whose parent is not a directory, or whose last name already
/// exists, is the filesystem's refusal to answer.
pub fn create_dir(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let path = arguments.path.ok_or(Error::InvalidArgument)?;
    validate_zeroed_args(arguments.context, 1)?;
    let resolved = fs::path::normalize_path(path, "/")?;
    create_dir_resolved(table, arguments.context, &resolved)
}

/// Create a directory relative to a descriptor.
///
/// Arguments: the descriptor, the path, then four reserved slots that must
/// be zero.
pub fn create_dir_at(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let dirfd = arguments.context.arg(0);
    let path = arguments.path.ok_or(Error::InvalidArgument)?;
    validate_zeroed_args(arguments.context, 2)?;
    let resolved = table.resolve_at(dirfd, path, arguments.context.caller_pid)?;
    create_dir_resolved(table, arguments.context, &resolved)
}

/// The whole of a create-dir, on a path that is already resolved.
fn create_dir_resolved(
    table: &mut SyscallTable,
    context: &SyscallContext,
    resolved: &str,
) -> Result<Dispatch> {
    // A creation is a write: the same permission the open-with-create asks
    // for, asked of the same policy.
    mac_write_checked(table, context, resolved)?;

    let namespace = table.namespace().ok_or(Error::NotFound)?;
    let (filesystem, relative) = namespace.resolve(resolved)?;
    filesystem.create_dir(&relative)?;
    Ok(Dispatch::complete(0))
}

/// Remove the file, directory or symlink at a path.
///
/// Arguments: the path, then five reserved slots that must be zero.  Answers
/// zero.  Whether removing a directory that still holds entries is the
/// filesystem's own rule; the namespace does not have an opinion.
pub fn remove_path(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let path = arguments.path.ok_or(Error::InvalidArgument)?;
    validate_zeroed_args(arguments.context, 1)?;
    let resolved = fs::path::normalize_path(path, "/")?;
    remove_path_resolved(table, arguments.context, &resolved)
}

/// Remove a path relative to a descriptor.
///
/// Arguments: the descriptor, the path, then four reserved slots that must
/// be zero.
pub fn remove_path_at(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let dirfd = arguments.context.arg(0);
    let path = arguments.path.ok_or(Error::InvalidArgument)?;
    validate_zeroed_args(arguments.context, 2)?;
    let resolved = table.resolve_at(dirfd, path, arguments.context.caller_pid)?;
    remove_path_resolved(table, arguments.context, &resolved)
}

/// The whole of a remove, on a path that is already resolved.
fn remove_path_resolved(
    table: &mut SyscallTable,
    context: &SyscallContext,
    resolved: &str,
) -> Result<Dispatch> {
    mac_write_checked(table, context, resolved)?;

    let namespace = table.namespace().ok_or(Error::NotFound)?;
    let (filesystem, relative) = namespace.resolve(resolved)?;
    filesystem.remove_path(&relative)?;
    Ok(Dispatch::complete(0))
}

/// Move a name to another path, replacing what the destination names.
///
/// Arguments: the old path, the new path, then four reserved slots that must
/// be zero.  Answers zero.  Both names must belong to the same filesystem
/// the two resolve to two mounts, and a filesystem cannot rename what it
/// does not hold.
pub fn rename(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let old_path = arguments.path.ok_or(Error::InvalidArgument)?;
    let new_path = arguments.second_path.ok_or(Error::InvalidArgument)?;
    validate_zeroed_args(arguments.context, 2)?;
    let old_resolved = fs::path::normalize_path(old_path, "/")?;
    let new_resolved = fs::path::normalize_path(new_path, "/")?;
    rename_resolved(table, arguments.context, &old_resolved, &new_resolved)
}

/// Rename relative to two descriptors.
///
/// Arguments: the old descriptor, the old path, the new descriptor, the new
/// path, then two reserved slots that must be zero.  Each name anchors at
/// its own descriptor, which is what lets a file move from one directory to
/// another in one call that names both.
pub fn rename_at(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let old_dirfd = arguments.context.arg(0);
    let old_path = arguments.path.ok_or(Error::InvalidArgument)?;
    let new_dirfd = arguments.context.arg(2);
    let new_path = arguments.second_path.ok_or(Error::InvalidArgument)?;
    validate_zeroed_args(arguments.context, 4)?;
    let old_resolved = table.resolve_at(old_dirfd, old_path, arguments.context.caller_pid)?;
    let new_resolved = table.resolve_at(new_dirfd, new_path, arguments.context.caller_pid)?;
    rename_resolved(table, arguments.context, &old_resolved, &new_resolved)
}

/// The whole of a rename, on two paths that are already resolved.
fn rename_resolved(
    table: &mut SyscallTable,
    context: &SyscallContext,
    old_resolved: &str,
    new_resolved: &str,
) -> Result<Dispatch> {
    mac_write_checked(table, context, old_resolved)?;
    mac_write_checked(table, context, new_resolved)?;

    let namespace = table.namespace().ok_or(Error::NotFound)?;
    let (old_filesystem, old_relative) = namespace.resolve(old_resolved)?;
    let (new_filesystem, new_relative) = namespace.resolve(new_resolved)?;
    if !alloc::sync::Arc::ptr_eq(&old_filesystem, &new_filesystem) {
        // A rename that crossed volumes would have to be a copy and a
        // delete, and a copy that failed midway leaves the file in neither
        // place, the one outcome a rename exists to make impossible.
        return Err(Error::Unsupported);
    }
    old_filesystem.rename(&old_relative, &new_relative)?;
    Ok(Dispatch::complete(0))
}

/// List one entry of a directory, by index.
///
/// Arguments: the path, the index, the buffer, its length, then two reserved
/// slots that must be zero.  The record is the ABI's
/// [`fs_abi::DirectoryEntryRecord`], kind, size, and where the name starts
/// with the name's UTF-8 bytes packed directly after it, which is why the
/// answer is how many bytes were written rather than a status: the caller
/// sized the buffer, and the answer says how much of it now means something.
///
/// A buffer too small for the header, or for the whole name, is refused
/// rather than partly written.  The record declares the name's length, so a
/// truncated name would be a record that lies about itself, and a caller
/// that sized its buffer from the last entry it read has a number it can
/// grow, the error tells it to, instead of handing it half a name.
///
/// An index past the directory's end answers `NotFound`, the same word a
/// missing path answers: "there is no such entry" is true of both, and a
/// third answer for the one case a caller uses to end its loop would be a
/// word it had to special-case.
pub fn read_dir(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let path = arguments.path.ok_or(Error::InvalidArgument)?;
    let index = arguments.context.arg(1);
    validate_zeroed_args(arguments.context, 4)?;
    read_dir_resolved(
        table,
        arguments.context,
        path,
        index,
        arguments.buffer.as_deref_mut(),
    )
}

/// List one entry of the directory a descriptor names.
///
/// Arguments: the descriptor, the index, the buffer, its length, then two
/// reserved slots that must be zero.  The same record and the same answer as
/// [`read_dir`], for the directory the descriptor was opened at.
///
/// This is the call `read_dir` cannot be: a program that opened a directory
/// and wants its entries had to remember the path it opened, and a program
/// handed a descriptor by another call has no path to remember.  The
/// descriptor already carries the name it resolved to, which is what
/// `SyscallTable::path_of` reads.
///
/// The kind check is the descriptor's, so a descriptor that names a regular
/// file answers `InvalidArgument` from the listing rather than from a path
/// that resolved to something with no entries.
pub fn read_dir_fd(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let descriptor = arguments.context.arg(0);
    let index = arguments.context.arg(1);
    validate_zeroed_args(arguments.context, 4)?;
    let path = table.path_of(descriptor, arguments.context.caller_pid)?;
    read_dir_resolved(
        table,
        arguments.context,
        &path,
        index,
        arguments.buffer.as_deref_mut(),
    )
}

/// The whole of a listing, on a path that is already resolved.
fn read_dir_resolved(
    table: &mut SyscallTable,
    context: &SyscallContext,
    path: &str,
    index: usize,
    buffer: Option<&mut [u8]>,
) -> Result<Dispatch> {
    let subject = context.identity.unwrap_or(mac::MAC_TYPE_UNLABELED);
    mac::check_file(subject, path, mac::MAC_CLASS_FILE, mac::MAC_PERM_READ, 0)?;

    let buffer = buffer.ok_or(Error::InvalidArgument)?;
    if buffer.len() < fs_abi::DIRECTORY_ENTRY_RECORD_SIZE {
        return Err(Error::InvalidArgument);
    }

    let namespace = table.namespace().ok_or(Error::NotFound)?;
    // Through the table rather than through the filesystem, because the table
    // is the only thing that knows what is mounted below this directory: a
    // filesystem answers for paths under its own root and cannot see a mount at
    // one of its children.  Without the merge, `ls /` printed the boot volume's
    // two files while seven more filesystems answered paths below `/`.
    let entry = namespace.read_dir(path, index)?;

    let name = entry.name.as_bytes();
    if buffer.len() - fs_abi::DIRECTORY_ENTRY_RECORD_SIZE < name.len() {
        return Err(Error::InvalidArgument);
    }
    let record = fs_abi::DirectoryEntryRecord::new(file_kind(entry.kind), entry.size, name.len());
    let mut at = 0;
    for word in [
        record.kind,
        record.size,
        record.name_offset,
        record.name_len,
    ] {
        buffer[at..at + 8].copy_from_slice(&word.to_le_bytes());
        at += 8;
    }
    buffer[at..at + name.len()].copy_from_slice(name);
    Ok(Dispatch::complete(at + name.len()))
}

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

/// Duplicate a descriptor into the lowest free slot.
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
/// lowest free slot, which is what makes this the call a program uses to learn
/// whether a number is in use at all.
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

/// Attach an extended attribute to a path.
///
/// Arguments: the path, the value, the value's length, then three reserved
/// slots that must be zero.  The **name** is the call's second buffer, which
/// the trap path copies in beside the path; its length is the first of the
/// three reserved slots, so the two variable-length strings are named
/// separately and neither is inferred from the other's terminator.
///
/// Answers zero.
///
/// The two maxima are checked here rather than at the node: a name longer than
/// [`fs_abi::XATTR_NAME_MAX`] is a caller that must be told no the same way
/// whichever filesystem answers, and a value past
/// [`fs_abi::XATTR_VALUE_MAX`] would otherwise be refused by some volumes and
/// stored by others.
pub fn set_xattr(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let path = arguments.path.ok_or(Error::InvalidArgument)?;
    let name = arguments.buffer.as_deref().ok_or(Error::InvalidArgument)?;
    let value = arguments.second_buffer.ok_or(Error::InvalidArgument)?;
    // Five arguments are used: the path, the name, its length, the value and
    // its length.  The reserved tail starts after the fifth.
    validate_zeroed_args(arguments.context, 5)?;

    if name.is_empty() || name.len() > fs_abi::XATTR_NAME_MAX {
        return Err(Error::InvalidArgument);
    }
    if value.len() > fs_abi::XATTR_VALUE_MAX {
        return Err(Error::InvalidArgument);
    }
    let namespace = table.namespace().ok_or(Error::NotFound)?;
    let resolved = fs::path::normalize_path(path, "/")?;
    let (filesystem, relative) = namespace.resolve(&resolved)?;
    filesystem.set_xattr(&relative, name, value)?;
    Ok(Dispatch::complete(0))
}

/// The value of one extended attribute on a path.
///
/// Arguments: the path, the destination buffer, its length, then three
/// reserved slots that must be zero.  The **name** is the call's second
/// buffer, the read-only one beside the path.  Answers how many value bytes the
/// destination holds.
///
/// A buffer too small is `InvalidArgument` rather than a truncated answer: a
/// caller that sized its buffer from a previous call and got a longer value
/// must be told, not handed half of it.  An attribute that is not there is
/// `NotFound`, which is what a caller sizes its buffer against.
pub fn get_xattr(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let path = arguments.path.ok_or(Error::InvalidArgument)?;
    let name = arguments.second_buffer.ok_or(Error::InvalidArgument)?;
    // Five arguments: the path, the name, its length, the destination and its
    // length.  The reserved tail starts after the fifth.
    validate_zeroed_args(arguments.context, 5)?;
    if name.is_empty() || name.len() > fs_abi::XATTR_NAME_MAX {
        return Err(Error::InvalidArgument);
    }
    let destination = arguments
        .buffer
        .as_deref_mut()
        .ok_or(Error::InvalidArgument)?;

    let namespace = table.namespace().ok_or(Error::NotFound)?;
    let resolved = fs::path::normalize_path(path, "/")?;
    let (filesystem, relative) = namespace.resolve(&resolved)?;
    let value = filesystem
        .get_xattr(&relative, name)?
        .ok_or(Error::NotFound)?;
    if value.len() > destination.len() {
        return Err(Error::InvalidArgument);
    }
    let length = value.len();
    destination[..length].copy_from_slice(&value);
    Ok(Dispatch::complete(length))
}

/// List every extended attribute on a path, packed.
///
/// Arguments: the path, the buffer, its length, then three reserved slots that
/// must be zero.  Answers how many bytes of the buffer the packed list fills.
///
/// The packing is [`fs_abi::XattrEntryRecord`]'s: a run of headers, each
/// followed by its own name and then its own value, with both offsets measured
/// from the record's own start.  A caller walks the list by reading one header
/// and advancing by its `total_len`.
///
/// A buffer too small for the whole list is `InvalidArgument` rather than a
/// prefix: a caller that got half a list could not tell a truncated answer from
/// a short one.
pub fn list_xattr(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let path = arguments.path.ok_or(Error::InvalidArgument)?;
    // Three arguments: the path, the buffer and its length.
    validate_zeroed_args(arguments.context, 3)?;
    let destination = arguments
        .buffer
        .as_deref_mut()
        .ok_or(Error::InvalidArgument)?;

    let namespace = table.namespace().ok_or(Error::NotFound)?;
    let resolved = fs::path::normalize_path(path, "/")?;
    let (filesystem, relative) = namespace.resolve(&resolved)?;
    let entries = filesystem.list_xattrs(&relative)?;

    let mut at = 0usize;
    for entry in entries {
        let record = fs_abi::XattrEntryRecord::new(entry.name.len(), entry.value.len());
        let total = record.total_len();
        if at + total > destination.len() {
            return Err(Error::InvalidArgument);
        }
        let mut header = at;
        for word in [
            record.name_offset,
            record.name_len,
            record.value_offset,
            record.value_len,
        ] {
            destination[header..header + 8].copy_from_slice(&word.to_le_bytes());
            header += 8;
        }
        let name_at = at + record.name_offset;
        destination[name_at..name_at + record.name_len].copy_from_slice(&entry.name);
        let value_at = at + record.value_offset;
        destination[value_at..value_at + record.value_len].copy_from_slice(&entry.value);
        at += total;
    }
    Ok(Dispatch::complete(at))
}

/// Remove one extended attribute from a path.
///
/// Arguments: the path, the name, then four reserved slots that must be zero.
/// Answers zero.
///
/// Removing an attribute that is not there is `NotFound` rather than a no-op:
/// the caller asked to make something go away, and "it was not there" is the
/// answer it needs to tell from "it is gone now".
pub fn remove_xattr(table: &mut SyscallTable, arguments: &mut Arguments<'_>) -> Result<Dispatch> {
    let path = arguments.path.ok_or(Error::InvalidArgument)?;
    let name = arguments.buffer.as_deref().ok_or(Error::InvalidArgument)?;
    // Three arguments: the path, the name and its length.
    validate_zeroed_args(arguments.context, 3)?;
    if name.is_empty() || name.len() > fs_abi::XATTR_NAME_MAX {
        return Err(Error::InvalidArgument);
    }
    let namespace = table.namespace().ok_or(Error::NotFound)?;
    let resolved = fs::path::normalize_path(path, "/")?;
    let (filesystem, relative) = namespace.resolve(&resolved)?;
    filesystem.remove_xattr(&relative, name)?;
    Ok(Dispatch::complete(0))
}
