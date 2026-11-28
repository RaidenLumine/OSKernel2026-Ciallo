//! kernel/src/process/io.rs
//!
//! The descriptor calls: a pipe, and the filesystem through `open`, `read`,
//! `write`, `stat`, the `*At` forms and the directory calls.
//!
//! One family of `serve`'s branches, moved out so the dispatcher reads as a
//! list of families.  `None` means this family does not serve `number` and
//! `serve` tries the next one; `Some(outcome)` is the call's answer and ends
//! the dispatch.

use super::OPEN_PATH_MAX;
use super::PROGRAM_OUTPUT;
use super::copy_user_path;
use super::stat_kind_name;
use super::through_registry;
use super::through_registry_with;

/// Show the bytes the boot's pipe reader read back, on the console and in the
/// serial log.
///
/// The gate used only to assert the wake, so a writer that sent the wrong
/// bytes passed it: x86 read its payload from `[rsp+16]` while the boot left
/// it at `[rsp+8]`, and sent four zero bytes on every boot.  Reporting what
/// the reader actually got makes that a named line rather than a wake with
/// no evidence of what woke it.
///
/// Only the boot's own demonstration pipe is reported.  `is_boot_demonstration`
/// stays true after the reader parks, unlike `needs_parked_reader`, so the
/// line survives the wake; every other pipe, including a shell's `echo | cat`,
/// keeps its bytes private.  Bytes outside printable ASCII are drawn as `.`
/// so a zero payload shows up as `....` instead of four invisible NULs.
fn report_boot_pipe_read(pipe: &crate::pipe::Pipe, bytes: &[u8]) {
    if bytes.is_empty() || !pipe.is_boot_demonstration() {
        return;
    }
    // One `write_str`, not a `write_str` prefix followed by `write_byte`s:
    // `write_str` buffers a line per CPU and flushes it at the newline, while
    // `write_byte` goes straight to the port.  Mixing them put this line's
    // bytes ahead of its prefix and spliced the next program's announcement
    // into the middle.  Assemble the whole line first and write it once.
    let prefix = b"protofire: the pipe reader read back ";
    let mut line = [0u8; 64];
    let mut at = 0;
    line[..prefix.len()].copy_from_slice(prefix);
    at += prefix.len();
    for &byte in bytes.iter().take(line.len() - at - 1) {
        line[at] = if (0x20..=0x7e).contains(&byte) {
            byte
        } else {
            b'.'
        };
        at += 1;
    }
    line[at] = b'\n';
    at += 1;
    if let Ok(text) = core::str::from_utf8(&line[..at]) {
        arch::serial::write_str(text);
    }
}

pub(crate) fn serve_io(
    call: arch::CallFrame,
    frame: &mut arch::Context,
    number: usize,
    caller: Option<u32>,
) -> Option<arch::CallOutcome> {
    use arch::CallOutcome;
    use syscall::SyscallNumber;
    let _ = (&call, &*frame, number, caller);
    // A write to a local-domain connection: the writer half of the
    // descriptor's two.  The wake is the pipe's, and the count is what the
    // pipe carried: a full pipe answers a short write, which is the contract a
    // program's loop already handles.
    if number == SyscallNumber::Write as usize
        && call.arguments[2] != 0
        && crate::syscall::local_halves_for(call.arguments[0], caller).is_some()
    {
        let descriptor = call.arguments[0];
        let buffer = call.arguments[1];
        let length = call.arguments[2];
        if !crate::address_space::user_range(buffer, length, false) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let Some(halves) = crate::syscall::local_halves_for(descriptor, caller) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        let pipe = halves.writer.pipe().clone();
        // SAFETY: the range was validated above and the page tables are the
        // ones this task runs through, so the buffer is readable from here.
        let source = unsafe { core::slice::from_raw_parts(buffer as *const u8, length) };
        let progress = match halves.writer.try_write(&pipe, source) {
            Ok(progress) => progress,
            Err(error) => return Some(CallOutcome::Return(abi::syscall::encode_error(error))),
        };
        return Some(match progress {
            crate::pipe::Progress::Done(count) => {
                if count > 0 {
                    let woken = crate::scheduler::wake_blocked();
                    // The same event through the second wake, so a task parked
                    // on the pipe's own key is released too.  Both are kept
                    // because both kinds of waiter exist: a broadcast is
                    // correct where the waiter re-checks, a key where it
                    // cannot, and a pipe's reader can be either.
                    // The one call: the keyed wake and the fan-out to the
                    // instances registered on this pipe together, the fold
                    // RFC 0004 states, because either half alone would leave
                    // a reader or a waiter asleep through the write.
                    let keyed = crate::epoll::notify(pipe.key());
                    arch::serial::write_str("protofire: a local write woke ");
                    arch::serial::write_u32(woken as u32);
                    arch::serial::write_str(" blocked and ");
                    arch::serial::write_u32(keyed as u32);
                    arch::serial::write_str(" keyed task(s)\n");
                    if woken + keyed > 0 {
                        // SAFETY: the boot's own IPI path, installed before
                        // any program ran.
                        // SAFETY: the boot's own IPI path, installed before
                        // any program ran.
                        unsafe { arch::send_ipi_to_others() };
                    }
                }
                CallOutcome::Return(count)
            }
            // A full pipe with a reader: this boot does not park a writer, for
            // the reason the plain pipe's branch gives, and zero says the
            // bytes did not go.
            crate::pipe::Progress::Block => CallOutcome::Return(0),
        });
    }
    // A write to a pipe, recognised by the descriptor naming one.
    //
    // The test is the table, not the argument: a program's `Write` is also how
    // it announces which program it is, and that call passes a small number
    // where a pipe's descriptor would be.  A range check could not tell the two
    // apart, aarch64's `x0` holds the stack top for every program, and the
    // first version's did exactly that, so the announcement was served as a
    // pipe write and the program printed once.
    // A pipe write is a write *with a length*, which the announcing `Write`
    // never has.
    //
    // The descriptor test alone is not enough, and this is the defect that
    // showed it: a program's first instructions have no reason to set `edi`, so
    // it holds whatever the boot left, zero, and zero is a valid descriptor
    // once a pipe exists.  The announcement was then served as a pipe write and
    // the program printed nothing.  A length is what the announcing call
    // genuinely lacks and a real write genuinely has.
    if number == SyscallNumber::Write as usize
        && call.arguments[2] != 0
        && crate::pipe::lookup_for(call.arguments[0], caller).is_some()
    {
        // `Write(descriptor, buffer, length)`, where the descriptor names a
        // pipe's write end.
        //
        // The same validation the read uses, for the same reason: an address
        // from ring 3 is a number, and reading it because a program said so is
        // the one thing the kernel must not do.
        let descriptor = call.arguments[0];
        let buffer = call.arguments[1];
        let length = call.arguments[2];
        if !crate::address_space::user_range(buffer, length, false) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let Some(end) = crate::pipe::lookup_for(descriptor, caller) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        let pipe = end.pipe().clone();
        // The boot demonstration's ordering, and only its ordering.
        //
        // `needs_parked_reader` is false for every pipe in the system but the
        // one `kernel/src/programs.rs` marks, so this branch is dead on a
        // shell's `echo | cat` and on every other pipe a program makes.  That
        // confinement is what the two attempts before this one got wrong: a
        // wait on every write ordered the boot's pair and also changed when
        // every other writer ran.
        //
        // ## Why `None` for the deadline, and what that costs
        //
        // The wait ends on the reader's park and on nothing else, so there is
        // no duration to give it.  What a deadline would buy is a writer that
        // recovers when the reader never parks -- and the reader can fail to
        // park two ways, both of which this boot cannot reach:
        //
        // * It exits before its `Read`.  A `Drop` on the read end decrements
        //   `readers` and does **not** wake `writer_key`, so this park would
        //   never end.  The boot's reader is a fixed image whose first call is
        //   the `Read`, and the writer is started after it.
        // * It never exists.  Same shape: the count goes nowhere.
        //
        // Both are real boundaries of this mechanism rather than of this call,
        // and neither is reachable from the boot that uses it.  A change that
        // marks a second pipe this way, or that makes a marked pipe's reader
        // something other than a fixed image, has to give `close_reader` the
        // wake this park needs -- the fix belongs there, in the drop, because
        // that is the moment the reader's promise stops being true.  Writing
        // a deadline here instead would hide the same defect behind a timeout
        // that reports a park as a write.
        if pipe.needs_parked_reader() {
            match crate::scheduler::block_on_object(pipe.writer_key(), None, frame, || {
                if !pipe.needs_parked_reader() {
                    Some(())
                } else {
                    None
                }
            }) {
                Some(()) => {}
                None => {
                    // Parked.  The frame was rewound to this call, so the wake
                    // re-enters it and the re-check above answers then; the
                    // switch is the `without_saving` kind for the reason the
                    // keyboard's is, a saving switch would resume the program
                    // after the call.
                    //
                    // `idle_until_woken` runs only when nothing else can: with
                    // the reader still runnable this switch finds it, and the
                    // reader's park is what wakes this task.
                    if !crate::scheduler::has_selectable() {
                        crate::scheduler::idle_until_woken();
                    }
                    return Some(crate::scheduler::switch_without_saving(frame));
                }
            }
        }
        // SAFETY: the range was validated above and the page tables are this
        // task's, so the buffer is readable from here.
        let source = unsafe { core::slice::from_raw_parts(buffer as *const u8, length) };

        let progress = match end.try_write(&pipe, source) {
            Ok(progress) => progress,
            Err(error) => return Some(CallOutcome::Return(abi::syscall::encode_error(error))),
        };
        return Some(match progress {
            crate::pipe::Progress::Done(count) => {
                // A writer that put bytes in is what a blocked reader was
                // waiting for, so this is where the wake belongs.  Waking
                // before answering means the reader is selectable by the time
                // the next scheduling decision looks.
                if count > 0 {
                    let woken = crate::scheduler::wake_blocked();
                    // The second wake, for a reader parked on the pipe's key
                    // rather than in a broadcast re-check.  Both are kept: a
                    // pipe's reader can be either kind, and releasing only one
                    // would leave the other parked with the bytes in the ring.
                    // The one call, for the reason the local write's gives:
                    // the keyed wake and the fan-out together, or the half
                    // forgotten is a reader or a waiter asleep.
                    let keyed = crate::epoll::notify(pipe.key());
                    // Reported **whether or not a task was blocked**.  The
                    // count is the fact, and zero is a fact: the reader was
                    // already awake, or had not yet reached its wait, and the
                    // bytes it asked for are in the pipe either way.  Printing
                    // only the non-zero case made the line a function of an
                    // interleaving, and the gate requires it, 2 of 100 runs
                    // found the reader awake when the write landed and failed
                    // a boot that did everything right.
                    arch::serial::write_str("protofire: a write woke ");
                    arch::serial::write_u32(woken as u32);
                    arch::serial::write_str(" blocked and ");
                    arch::serial::write_u32(keyed as u32);
                    arch::serial::write_str(" keyed task(s)\n");
                    if woken + keyed > 0 {
                        // The task that woke may be held by another CPU, and
                        // that CPU is parked in a wait whose own clock may not
                        // move: without this, the woken task stays Runnable
                        // and unclaimed for ever, and both cores end up
                        // waiting.
                        // SAFETY: the boot's own IPI path, installed before
                        // any program ran.
                        unsafe { arch::send_ipi_to_others() };
                    }
                }
                CallOutcome::Return(count)
            }
            // A full pipe with a reader: the writer could block here, and this
            // boot does not make it.  Answering zero says the bytes did not go,
            // which is a fact the program can act on; blocking instead would be
            // a second place a task can park and a second place to get wrong,
            // and no program in this tree fills a pipe.
            crate::pipe::Progress::Block => CallOutcome::Return(0),
        });
    }

    // A write to a stream: the bytes go out as one segment, and the answer
    // is the count.  Reached only when the pipe branch above did not
    // return, so the descriptor names a stream the table holds, or it
    // names nothing, and the branch's own test refuses it before a byte is
    // read.
    if number == SyscallNumber::Write as usize
        && call.arguments[2] != 0
        && crate::syscall::tcp_stream_for(call.arguments[0], caller).is_some()
    {
        let descriptor = call.arguments[0];
        let buffer = call.arguments[1];
        let length = call.arguments[2];
        if !crate::address_space::user_range(buffer, length, false) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let Some(stream) = crate::syscall::tcp_stream_for(descriptor, caller) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        // SAFETY: the range is inside the user window and not empty, which
        // `user_range` checked, and the pages behind it are mapped in the
        // calling task's own root.  The stream's send
        // reads the bytes; a copy-on-write page demoted by an earlier write
        // faults into the resolver like any other access.
        let source = unsafe { core::slice::from_raw_parts(buffer as *const u8, length) };
        return Some(match crate::net::tcp_write(stream, source) {
            Ok(count) => {
                arch::serial::write_str("protofire: process ");
                arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
                arch::serial::write_str(" wrote ");
                arch::serial::write_u32(count as u32);
                arch::serial::write_str(" byte(s) to a stream\n");
                CallOutcome::Return(count)
            }
            Err(error) => CallOutcome::Return(abi::syscall::encode_error(error)),
        });
    }
    if number == SyscallNumber::WriteDebug as usize {
        // `WriteDebug(buffer, length)`: a program's bytes into the kernel's own
        // log.  The buffer is a ring-3 address, so it is validated before it is
        // read, the same rule every buffer-taking call keeps.
        //
        // The call exists for a program that has opened nothing yet: `Write`
        // needs a descriptor, and a boot's first program uses this to say what
        // it is before it has anything to write through.
        let buffer = call.arguments[0];
        let length = call.arguments[1];
        if !crate::address_space::user_range(buffer, length, false) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        // SAFETY: the range is inside the user window and mapped in the calling
        // task's own root, which `user_range` checked.  The bytes are read and
        // nothing is written.
        let source = unsafe { core::slice::from_raw_parts(buffer as *const u8, length) };
        // Through the arch console and not the registry.  The registry's
        // `Arguments` carries a `&mut [u8]`, which is right for a call that
        // writes into a caller's buffer and a lie for one that only reads it:
        // the handler would need a shared reference cast to an exclusive one,
        // which is exactly the aliasing `Arguments` exists to make impossible.
        // A read-only call goes straight to the sink instead.
        if let Ok(text) = core::str::from_utf8(source) {
            arch::serial::write_str(text);
        }
        let _ = &mut context;
        return Some(CallOutcome::Return(length));
    }
    if number == SyscallNumber::IoUringSetup as usize
        || number == SyscallNumber::IoUringEnter as usize
    {
        // io_uring is a **shared-memory submission and completion ring**: a
        // caller writes entries into a mapping the kernel polls, and the kernel
        // writes completions back into another.  This kernel has neither the
        // ring nor the per-opcode execution path behind it, and what it does
        // have are the blocking calls that already do each operation.  A
        // `Setup` that answered a descriptor for a ring nothing maintains, and
        // an `Enter` that accepted submissions it never ran, would be a caller
        // believing it had a second I/O path when it had a number.  Both are
        // refused by name, which is the answer a caller can act on.
        return Some(CallOutcome::Return(abi::syscall::encode_error(
            abi::Error::NotImplemented,
        )));
    }
    if number == SyscallNumber::ListBlockDevices as usize {
        // `ListBlockDevices(index, record, length)`: one disk this boot found,
        // described into the caller's buffer.  The buffer is a ring-3 address,
        // so the range is checked before the registry sees it.
        let buffer = call.arguments[1];
        let length = call.arguments[2];
        if length == 0 || !crate::address_space::user_range(buffer, length, true) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        // SAFETY: the range is inside the user window and mapped in the calling
        // task's own root, which `user_range` checked.  The handler writes the
        // record and nothing past it.
        let destination = unsafe { core::slice::from_raw_parts_mut(buffer as *mut u8, length) };
        let outcome = through_registry(&mut context, None, None, Some(destination));
        if let CallOutcome::Return(answer) = outcome
            && !abi::syscall::is_error_status(answer)
        {
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" listed block device ");
            arch::serial::write_u32(call.arguments[0] as u32);
            arch::serial::write_str("\n");
        }
        return Some(outcome);
    }
    if number == SyscallNumber::Sync as usize {
        // `Sync()`: every mounted filesystem flushed to its device.  No
        // pointer, so the registry is reached directly, and the reserved slots
        // are the handler's to refuse.
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        let outcome = through_registry(&mut context, None, None, None);
        if let CallOutcome::Return(answer) = outcome
            && !abi::syscall::is_error_status(answer)
        {
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" flushed every mounted filesystem\n");
        }
        return Some(outcome);
    }
    if number == SyscallNumber::ReadConsole as usize {
        // `ReadConsole(buffer, length)`: the bytes a reader typed.
        //
        // This is a **blocking** read when the queue is empty.  It used to
        // answer zero and return, on the argument that a machine with no
        // keyboard had nothing to give; once two keyboards existed that answer
        // became a program spinning a core, because a shell has no other way to
        // wait for a key.  Parking here is the pipe's and the event counter's
        // shape: the queue's own key names the wait, and the producer wakes it.
        //
        // What a program gets is the bytes the driver put there, unchanged.
        // The kernel does not interpret them: a PS/2 scancode from the USB
        // keyboard and an evdev code from the virtio one are different numbers
        // for the same key, and a translation in here would be this kernel
        // choosing a keyboard layout on behalf of every program.  A program
        // that wants characters carries its own table, which is where a layout
        // decision belongs.
        let buffer = call.arguments[0];
        let length = call.arguments[1];
        // The timeout, in microseconds, where zero waits for ever.  Without it
        // a reader has no way to say "wait a little and then tell me nothing
        // came", which is a shape every console is read in: a shell waiting for
        // a line blocks, and one that wants to check a flag between keys polls.
        // A caller that asks for a byte and gets none has to be able to return.
        let timeout_us = call.arguments[2];
        if length == 0 {
            return Some(CallOutcome::Return(0));
        }
        if !crate::address_space::user_range(buffer, length, true) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        // A machine with no keyboard has no key coming, so the answer is zero
        // and it is immediate.  This is the difference between "nothing typed"
        // and "nothing can be typed", and only the machine can draw it: parking
        // here would wait for an event no device on this machine can raise, and
        // the caller's deadline would be a guess about a schedule it cannot
        // see.
        //
        // The queue is drained first, because a byte already in it came from a
        // keyboard that has since gone away, and dropping it would lose a key
        // the program was told about.
        if !crate::xhci::KeyboardQueue::present() {
            let mut read = 0usize;
            // SAFETY: the range was admitted writable above for `length` bytes,
            // and `read` never passes it.
            unsafe {
                let destination = core::slice::from_raw_parts_mut(buffer as *mut u8, length);
                while read < length {
                    match crate::xhci::KeyboardQueue::take() {
                        Some(byte) => {
                            destination[read] = byte;
                            read += 1;
                        }
                        None => break,
                    }
                }
            }
            return Some(CallOutcome::Return(read));
        }
        // The deadline, and the re-entry's problem with it.
        //
        // A wait is the rewinding kind: parking stores the frame with its
        // resume point moved back to this call, and the wake re-executes it.  A
        // *relative* timeout recomputed on that second pass is a **new** wait,
        // so a reader asking for one second would park for one second, wake,
        // compute one more, and never see its deadline expire.  Measured: the
        // command loop this serves spun park/wake/park until the boot's window
        // ran out.
        //
        // So the first entry converts once and stores the reading; the re-entry
        // takes it and asks whether it has passed.  That slot is `Task`'s, the
        // same one the epoll wait and the futex use, and `docs/status.md`
        // records the measurement that made it necessary.
        let stored = crate::scheduler::take_wait_deadline();
        let deadline = match stored {
            Some(until) => {
                // The second pass: the wait that produced this re-entry is
                // over, and what matters is whether it ended because the
                // deadline passed or because a key arrived.  The queue is asked
                // first, which is the whole recheck, and it answered nothing
                // above.
                let now = crate::scheduler::clock_now().unwrap_or(until);
                if now >= until {
                    crate::scheduler::clear_wait_deadline();
                    arch::serial::write_str(
                        "protofire: console read answered nothing on its deadline\n",
                    );
                    return Some(CallOutcome::Return(0));
                }
                Some(until)
            }
            None if timeout_us == 0 => None,
            None => match crate::scheduler::deadline_in_microseconds(timeout_us as u64) {
                Some(until) => {
                    crate::scheduler::store_wait_deadline(until);
                    Some(until)
                }
                // A build with no clock cannot honour a timeout, the answer
                // `Sleep` gives on the same build.
                None => {
                    return Some(CallOutcome::Return(abi::syscall::encode_error(
                        abi::Error::NotImplemented,
                    )));
                }
            },
        };
        let key = crate::xhci::KeyboardQueue::key();
        // The question runs inside the scheduler's lock, so a key cannot arrive
        // between the answer and the park.  The wait is the **rewinding** kind:
        // when the wake fires the task re-enters this call, and the second time
        // the queue has the byte, or the deadline has passed and the answer is
        // zero.  Taking the first byte here and the rest after is deliberate:
        // one byte is a keystroke, and a caller asking for more than the queue
        // holds gets what is there rather than a wait for the rest of a buffer
        // nobody promised to fill.
        let Some(first) = crate::scheduler::block_on_object(key, deadline, frame, || {
            crate::xhci::KeyboardQueue::take()
        }) else {
            // Parked, and the pipe's shape from here: **switch without
            // saving**.  `advance` would save the frame it is given over the
            // rewound copy `block_on_object` made, and the wake would resume
            // the program after the call instead of at it, which is a read that
            // never completes.
            arch::serial::write_str("protofire: console parked a reader on its key\n");
            if !crate::scheduler::has_selectable() {
                crate::scheduler::idle_until_woken();
            }
            return Some(crate::scheduler::switch_without_saving(frame));
        };
        // The wait is answered, so the slot it used is cleared: a later wait in
        // this same task must not take a deadline that belonged to this one.
        crate::scheduler::clear_wait_deadline();
        // SAFETY: the range was admitted writable above for `length` bytes, and
        // `read` never passes it.
        unsafe {
            let destination = core::slice::from_raw_parts_mut(buffer as *mut u8, length);
            destination[0] = first;
            let mut read = 1usize;
            while read < length {
                match crate::xhci::KeyboardQueue::take() {
                    Some(byte) => {
                        destination[read] = byte;
                        read += 1;
                    }
                    None => break,
                }
            }
            return Some(CallOutcome::Return(read));
        }
    }
    if number == SyscallNumber::Write as usize
        && crate::syscall::table::event_at(call.arguments[0], caller).is_some()
    {
        // `Write(descriptor, buffer, length)`: eight little-endian bytes added
        // to the counter.
        //
        // The wake is the whole point: a reader parked on this event's key is
        // released by name.  It fires **after** the addition, so a reader that
        // takes the lock in between sees the value rather than a wake for
        // something it cannot see.
        let descriptor = call.arguments[0];
        let buffer = call.arguments[1];
        let length = call.arguments[2];
        if length != 8 {
            // A write of anything but one `u64` is a caller whose shape does
            // not fit the object, and accepting a shorter one would have to
            // decide what the missing bytes mean.
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        if !crate::address_space::user_range(buffer, 8, false) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let Some(event) = crate::syscall::table::event_at(descriptor, caller) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        // SAFETY: eight readable bytes were admitted above.
        let amount = u64::from_le(unsafe { core::ptr::read_volatile(buffer as *const u64) });
        if event.add(amount).is_none() {
            // The counter would pass its maximum, and a wrapped counter is a
            // value the reader was waiting for arriving again from a direction
            // nobody expected.
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let key = event.key();
        let woken = crate::epoll::notify(key);
        if woken > 0 {
            // SAFETY: the boot's own IPI path, installed before any program
            // ran.
            unsafe { arch::send_ipi_to_others() };
        }
        arch::serial::write_str("protofire: event write added ");
        arch::serial::write_u32(amount as u32);
        arch::serial::write_str(", key ");
        arch::serial::write_hex(key.value());
        arch::serial::write_str(", woke ");
        arch::serial::write_u32(woken as u32);
        arch::serial::write_str(" keyed task(s)\n");
        return Some(CallOutcome::Return(8));
    }

    if number == SyscallNumber::Write as usize && call.arguments[2] != 0 {
        // `Write(descriptor, buffer, length)` to a file, through the registry.
        //
        // Reached only when the pipe branch above did not return, so the
        // descriptor names no pipe of this caller's: it names a file the table
        // holds, or it names nothing, and the registry answers the same
        // refusal for both, the answer that does not tell a caller which
        // numbers exist.  The length is what distinguishes a write from the
        // announcement below, the same distinction the pipe branch reads, and
        // the validation is the read's, for the same reason: an address from
        // ring 3 is a number until something checks it.
        let buffer = call.arguments[1];
        let length = call.arguments[2];
        if !crate::address_space::user_range(buffer, length, false) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        // SAFETY: the range is inside the user window and not empty, which
        // `user_range` checked, and the pages behind it are mapped in the
        // calling task's own root.  The handler reads the
        // bytes; a copy-on-write page demoted by an earlier write faults into
        // the resolver like any other access.
        let source = unsafe { core::slice::from_raw_parts_mut(buffer as *mut u8, length) };
        let outcome = through_registry(&mut context, None, None, Some(source));
        if let CallOutcome::Return(count) = outcome
            && !abi::syscall::is_error_status(count)
        {
            // The evidence, printed by the kernel because a program has no
            // other way into this log: a count is only a proof of writing if
            // someone can read it next to the file that holds the bytes.
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" wrote ");
            arch::serial::write_u32(count as u32);
            arch::serial::write_str(" byte(s) to a file\n");
        }
        return Some(outcome);
    }
    if number == SyscallNumber::SetLength as usize {
        // `SetLength(descriptor, length)`: the one call of the descriptor
        // family that takes no pointer, so nothing here has to turn a word
        // into a borrow and the registry is reached directly.  The reserved
        // slots are the handler's to refuse, which is where every other
        // word-shaped call leaves them.
        //
        // The line is the evidence the call ran rather than the fallthrough
        // answering `NotImplemented`, and it names the length because a
        // truncate that answered zero without doing one would otherwise print
        // the same thing the successful one does.
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        let outcome = through_registry(&mut context, None, None, None);
        if let CallOutcome::Return(answer) = outcome
            && !abi::syscall::is_error_status(answer)
        {
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" set descriptor ");
            arch::serial::write_u32(call.arguments[0] as u32);
            arch::serial::write_str(" to ");
            arch::serial::write_u32(call.arguments[1] as u32);
            arch::serial::write_str(" byte(s)\n");
        }
        return Some(outcome);
    }
    if number == SyscallNumber::Seek as usize {
        // `Seek(descriptor, offset, whence)`: the second call of this family
        // that takes no pointer.  The offset is a **signed** word, which is
        // the ABI's shape and not this branch's choice, so it is passed
        // through as the caller sent it and the handler reads the sign.
        //
        // The line names both the initial position the caller asked for and
        // the one the call answered, because a seek's answer **is** the new
        // position: a line that printed only zero would be indistinguishable
        // from a call that did nothing, and the two differ by the whole of
        // what the call is for.
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        let outcome = through_registry(&mut context, None, None, None);
        if let CallOutcome::Return(answer) = outcome
            && !abi::syscall::is_error_status(answer)
        {
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" seeked descriptor ");
            arch::serial::write_u32(call.arguments[0] as u32);
            arch::serial::write_str(" to ");
            arch::serial::write_u32(answer as u32);
            arch::serial::write_str("\n");
        }
        return Some(outcome);
    }
    if number == SyscallNumber::Fsync as usize || number == SyscallNumber::Fdatasync as usize {
        // The two flushes, one branch because they differ only in how much of
        // the file they wait for and the handler reads which from the number.
        // Neither takes a pointer.
        //
        // The line is the evidence a refusal cannot give: the answer is zero
        // either way, so a program that flushed nothing and one that flushed
        // everything print the same status.  Naming which of the two ran is
        // what the log can say, and "the file is on the device" is not a fact
        // this boot can observe from ring 3 at all.
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        let outcome = through_registry(&mut context, None, None, None);
        if let CallOutcome::Return(answer) = outcome
            && !abi::syscall::is_error_status(answer)
        {
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(if number == SyscallNumber::Fsync as usize {
                " flushed descriptor "
            } else {
                " flushed the data of descriptor "
            });
            arch::serial::write_u32(call.arguments[0] as u32);
            arch::serial::write_str("\n");
        }
        return Some(outcome);
    }
    if number == SyscallNumber::Fallocate as usize
        || number == SyscallNumber::GetFileFlags as usize
        || number == SyscallNumber::SetFileFlags as usize
    {
        // The punch and the two data-reduction flags.  One branch because none
        // of the three takes a pointer: a descriptor and words, which the
        // handler reads and validates.
        //
        // The line prints the call's own answer rather than a fixed word,
        // because the three answers mean different things: the punch answers
        // zero, the get answers the flags word, and the set answers zero.  A
        // line that printed "zero" for all three would hide the get's, which
        // is the only one of them with anything to report.
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        let outcome = through_registry(&mut context, None, None, None);
        match outcome {
            CallOutcome::Return(answer) if !abi::syscall::is_error_status(answer) => {
                arch::serial::write_str("protofire: process ");
                arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
                arch::serial::write_str(" asked ");
                arch::serial::write_str(if number == SyscallNumber::Fallocate as usize {
                    "for a hole in descriptor "
                } else if number == SyscallNumber::GetFileFlags as usize {
                    "for the flags of descriptor "
                } else {
                    "to change the flags of descriptor "
                });
                arch::serial::write_u32(call.arguments[0] as u32);
                arch::serial::write_str(", answered ");
                arch::serial::write_u32(answer as u32);
                arch::serial::write_str("\n");
            }
            _ => {
                // A refusal is reported too, and with the same words: a punch
                // the volume does not implement and a punch that happened are
                // the two outcomes a reader of this log has to tell apart, and
                // the answer's encoding is what does it.
                arch::serial::write_str("protofire: process ");
                arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
                arch::serial::write_str(" was refused a call on descriptor ");
                arch::serial::write_u32(call.arguments[0] as u32);
                arch::serial::write_str("\n");
            }
        }
        return Some(outcome);
    }
    if number == SyscallNumber::Write as usize {
        // The no-length case: a `Write` whose third argument is zero names no
        // bytes, so it is not a write, and it is the announcement.
        //
        // The program's number is the one value it passes, and it is what makes
        // two programs distinguishable in one log.
        arch::serial::write_str("program ");
        arch::serial::write_u32(call.arguments[1] as u32);
        arch::serial::write_str(" says hello\n");

        // A `Write` does **not** switch.  The first version did, and the bug
        // was invisible in the log and fatal underneath: `advance` replaced the
        // frame with the other task's context, and then this function wrote its
        // own answer into `x0` of *that* context and returned `Return`, so the
        // program resumed was the other one, with its `x0` overwritten by a
        // value meant for this one.  Both printed, and the exit never happened.
        //
        // Switching on exit only is also the honest scheduling policy: a
        // program that made a call and got its answer has no reason to lose the
        // CPU, and nothing here preempts.
        return Some(CallOutcome::Return(PROGRAM_OUTPUT));
    }
    // A read from a local-domain connection: the reader half of the
    // descriptor's two.
    //
    // The slots are a **stream's**, `a1` the offset, `a2` the buffer and `a3`
    // its length, because that is how `sys_read` packs one: the wrapper sends
    // the read-from-here sentinel in `a1` and the address after it.  The pipe
    // branch below reads `a1` and `a2`, which is right only for the boot's own
    // calls, whose arguments are built by hand, and this branch started as a
    // copy of it: every ring-3 read of a local end was therefore refused for a
    // range whose "buffer" was the sentinel `0xffff_ffff_ffff_ffff`.  Both
    // halves of the exchange failed that way, and the exit statuses 243 and
    // 245 are what found it.
    if number == SyscallNumber::Read as usize
        && crate::syscall::local_halves_for(call.arguments[0], caller).is_some()
    {
        let descriptor = call.arguments[0];
        let buffer = call.arguments[2];
        let length = call.arguments[3];
        if length == 0 {
            return Some(CallOutcome::Return(0));
        }
        if !crate::address_space::user_range(buffer, length, true) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let Some(halves) = crate::syscall::local_halves_for(descriptor, caller) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        let pipe = halves.reader.pipe().clone();
        // SAFETY: the range was validated above and the page tables are the
        // ones this task runs through, so the buffer is writable from here.
        let destination = unsafe { core::slice::from_raw_parts_mut(buffer as *mut u8, length) };
        let progress = match halves.reader.try_read(&pipe, destination) {
            Ok(progress) => progress,
            Err(error) => return Some(CallOutcome::Return(abi::syscall::encode_error(error))),
        };
        return Some(match progress {
            crate::pipe::Progress::Done(count) => CallOutcome::Return(count),
            crate::pipe::Progress::Block => {
                // The re-check inside the park is the pipe's own, for the
                // reason its branch gives: a write on another CPU between the
                // `Block` above and the park would otherwise wake a task that
                // had not parked yet, and that task would wait for ever.
                match crate::scheduler::block_unless(frame, || {
                    match halves.reader.try_read(&pipe, destination) {
                        Ok(crate::pipe::Progress::Done(count)) => Some(count),
                        Ok(crate::pipe::Progress::Block) => None,
                        Err(error) => Some(abi::syscall::encode_error(error)),
                    }
                }) {
                    Some(answer) => CallOutcome::Return(answer),
                    None => {
                        arch::serial::write_str("protofire: a program blocks on a local socket\n");
                        if !crate::scheduler::has_selectable() {
                            crate::scheduler::idle_until_woken();
                        }
                        crate::scheduler::switch_without_saving(frame)
                    }
                }
            }
        });
    }
    if number == SyscallNumber::Read as usize
        && crate::pipe::lookup_for(call.arguments[0], caller).is_some()
    {
        // `Read(descriptor, buffer, length)`, where the descriptor names a
        // pipe.
        //
        // The buffer is the third word and its length the fourth, the layout
        // every other `Read` branch takes, because the second word is the
        // offset slot and a ring-3 caller passes `READ_OFFSET_CURRENT` there,
        // which is `usize::MAX` and a pointer no window contains.  Measured:
        // this branch read the buffer from the offset slot, the boot's own
        // reader never noticed because its frames are hand-built, and the
        // first ring-3 `Read` on a pipe was refused with
        // `refused a pointer outside the user window at 0xffffffffffffffff`.
        //
        // `try_read` answers `Block` only when the pipe could still fill, no
        // bytes now, and a writer alive.  That is the one case where waiting is
        // right: a drained pipe whose writers are gone answers `Done(0)` and a
        // program's loop ends, which is what end-of-file is.
        let descriptor = call.arguments[0];
        let buffer = call.arguments[2];
        let length = call.arguments[3];
        if !crate::address_space::user_range(buffer, length, true) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let Some(end) = crate::pipe::lookup_for(descriptor, caller) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        let pipe = end.pipe().clone();
        // SAFETY: the range was validated above and the page tables are the
        // ones this task runs through, so the buffer is writable from here.
        let destination = unsafe { core::slice::from_raw_parts_mut(buffer as *mut u8, length) };

        // The pipe is behind an `Arc` the descriptor table holds, and its
        // buffer is a cell, so this reads it through the shared reference
        // rather than needing to own it.
        let progress = match end.try_read(&pipe, destination) {
            Ok(progress) => progress,
            Err(error) => return Some(CallOutcome::Return(abi::syscall::encode_error(error))),
        };
        return Some(match progress {
            crate::pipe::Progress::Done(count) => {
                report_boot_pipe_read(&pipe, &destination[..count]);
                CallOutcome::Return(count)
            }
            crate::pipe::Progress::Block => {
                // Park, but let the park ask the question once more under
                // the scheduler's own lock.  Between the `Block` above and
                // the park, a writer on another CPU can put bytes in or
                // close its write end, and the wake that fact sends can fire
                // into the gap: a task parked after the wake it was waiting
                // for is a task parked for ever.  The re-check and the park
                // are one critical section, so the wake has only two orders
                // to find, the fact first, and this call answers it here,
                // or the task first, and the wake ends the wait.
                match crate::scheduler::block_unless(frame, || {
                    match end.try_read(&pipe, destination) {
                        Ok(crate::pipe::Progress::Done(count)) => {
                            report_boot_pipe_read(&pipe, &destination[..count]);
                            Some(count)
                        }
                        Ok(crate::pipe::Progress::Block) => None,
                        Err(error) => Some(abi::syscall::encode_error(error)),
                    }
                }) {
                    // The wait answered itself: bytes arrived, or the write
                    // end closed, in the deciding moment.  The answer is the
                    // read's.
                    Some(answer) => CallOutcome::Return(answer),
                    None => {
                        // Parked.  Resume something else; the frame was
                        // saved, so a wake returns here and the call is
                        // retried by the program, which is what makes this a
                        // short read rather than a lost one.
                        arch::serial::write_str("protofire: a program blocks on a pipe\n");
                        if pipe.note_reader_parked() {
                            crate::scheduler::wake_object(pipe.writer_key(), 1);
                        }
                        if !crate::scheduler::has_selectable() {
                            // Nothing else can run: wait for the wake the
                            // same way a sleep waits for its deadline.
                            crate::scheduler::idle_until_woken();
                        }
                        // Install whatever can run next and answer with it.
                        // This task's frame was saved by the park, so the
                        // wake resumes the read.  The answer is the switch's,
                        // not `Exit` on a frame still describing this task:
                        // that shape resumed the reader at the instruction
                        // after its `svc` with the previous call's answer in
                        // its register, which is a read that never happened.
                        crate::scheduler::switch_without_saving(frame)
                    }
                }
            }
        });
    }

    if number == SyscallNumber::Pipe as usize {
        // `Pipe()`: make one and answer the read end's descriptor.  The write
        // end is the next number, because a call answers one word and two
        // descriptors do not fit in one.
        //
        // A file can be read at an offset and answered from memory; the answer
        // is there before the call.  A pipe's answer may not exist yet, and
        // that is the whole difference this call exists to make real.
        let pipe = alloc::sync::Arc::new(crate::pipe::Pipe::new(ipc::DEFAULT_PIPE_CAPACITY));
        // Two handles on one buffer, and the pipe's own counts follow: it is
        // created with one reader and one writer, which is exactly the pair
        // this makes.
        // The caller owns both ends: a program that makes a pipe and exits
        // without closing it leaves nothing behind, and the reader of the end
        // it wrote to sees end-of-file.
        let owner = crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS);
        let Some(read) = crate::pipe::attach(crate::pipe::End::reader(pipe.clone()), owner) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::OutOfMemory,
            )));
        };
        let Some(write) = crate::pipe::attach(crate::pipe::End::writer(pipe), owner) else {
            // The read end is already in the table, and a call that answered an
            // error has no descriptor to give back: leaving it there is a slot
            // a program can never name or close, and a program that retried
            // would leak one per attempt.  `Close` is the same release the
            // caller would have made.
            let mut context =
                syscall::SyscallContext::new(SyscallNumber::Close as usize, [read, 0, 0, 0, 0, 0])
                    .with_identity(security::mac::MAC_TYPE_SYSTEM)
                    .with_caller(
                        crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS),
                    );
            let _ = through_registry(&mut context, None, None, None);
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::OutOfMemory,
            )));
        };
        arch::serial::write_str("protofire: pipe made, read ");
        arch::serial::write_u32(read as u32);
        arch::serial::write_str(", write ");
        arch::serial::write_u32(write as u32);
        arch::serial::write_str("\n");
        // The read end goes in `rax` and the write end above it: the ABI
        // answers one word, and a program reads both from one number rather
        // than making a second call that could not know which pipe it meant.
        return Some(CallOutcome::Return(read | (write << 16)));
    }

    if number == SyscallNumber::WriteDebug as usize {
        // nothing
    }
    if number == SyscallNumber::EventFd as usize {
        // `EventFd(initial)`: a counter and a descriptor that names it.
        //
        // The argument is the counter's starting value.  Zero is the ordinary
        // case and the only one the boot uses; a non-zero start is admitted
        // because a program that makes an event to mean "already happened" is
        // one this call has no reason to refuse.
        let initial = call.arguments[0] as u64;
        let owner = crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS);
        let event = alloc::sync::Arc::new(crate::eventfd::EventFd::new());
        if initial != 0 && event.add(initial).is_none() {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let Some(descriptor) = crate::syscall::table::attach_event(event.clone(), owner) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::OutOfMemory,
            )));
        };
        arch::serial::write_str("protofire: event made, descriptor ");
        arch::serial::write_u32(descriptor as u32);
        arch::serial::write_str(", key ");
        arch::serial::write_hex(event.key().value());
        arch::serial::write_str("\n");
        return Some(CallOutcome::Return(descriptor));
    }

    if number == SyscallNumber::Read as usize
        && crate::syscall::table::event_at(call.arguments[0], caller).is_some()
    {
        // `Read(descriptor, offset, buffer, length)`: the whole counter, moved
        // into the buffer as eight little-endian bytes.
        //
        // The read **parks** when the counter is empty, and this is the branch
        // the whole `WaitKey` layer exists for: the waiter is released by a
        // write that names the event's key, not by a broadcast it would have to
        // re-check.  A pipe can re-check because its condition is in the
        // kernel; a program's event is not, so the wake has to name it.
        let descriptor = call.arguments[0];
        let buffer = call.arguments[2];
        let length = call.arguments[3];
        if length < 8 {
            // An event is one `u64`, and a buffer too small to hold it would be
            // a read that took the counter and lost part of it.
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        if !crate::address_space::user_range(buffer, 8, true) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let Some(event) = crate::syscall::table::event_at(descriptor, caller) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        let key = event.key();
        // The question runs inside the scheduler's lock, so a write cannot
        // land between the answer and the park.  The wait is the **rewinding**
        // kind: when the wake fires, the task re-enters this call, and the
        // `take` below is the one that succeeds.  That is the pipe's shape
        // with a named wake, and it is why the counter can be re-read where a
        // futex word's cannot: the counter is kernel memory.
        let Some(value) = crate::scheduler::block_on_object(key, None, frame, || event.take())
        else {
            // Parked, and the pipe's shape from here: **switch without
            // saving**.  `advance` would save the frame it is given into the
            // task that just parked, over the rewound copy `block_on_object`
            // made, and the wake would then resume the program after the call
            // instead of at it, which is a read that never completes.  The
            // frame is already saved; that is what makes the retry the wake
            // produces land back in this branch.
            arch::serial::write_str("protofire: event parked one reader on its key\n");
            if !crate::scheduler::has_selectable() {
                crate::scheduler::idle_until_woken();
            }
            return Some(crate::scheduler::switch_without_saving(frame));
        };
        // SAFETY: eight bytes were admitted writable above.
        unsafe {
            core::ptr::write_volatile(buffer as *mut u64, value.to_le());
        }
        arch::serial::write_str("protofire: event read took ");
        arch::serial::write_u32(value as u32);
        arch::serial::write_str(", key ");
        arch::serial::write_hex(key.value());
        arch::serial::write_str("\n");
        return Some(CallOutcome::Return(8));
    }

    if number == SyscallNumber::TimerFd as usize {
        // `TimerFd(microseconds, flags)`: a timer and a descriptor that names
        // it, armed once when a duration came with the call and left disarmed
        // when the duration was zero, for the caller that means to arm it
        // through `TimerSetTime`.  The flags must be zero: a non-blocking
        // timer and a close-on-exec one are meanings this ABI has not taken
        // up, and a flag word that meant nothing would be a caller whose
        // request was ignored rather than served.
        let microseconds = call.arguments[0] as u64;
        let flags = call.arguments[1];
        if flags != 0 {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let owner = crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS);
        let timer = alloc::sync::Arc::new(crate::timer::Timer::new());
        if microseconds != 0 {
            match crate::scheduler::deadline_in_microseconds(microseconds) {
                Some(until) => timer.arm(until),
                // A build with no clock cannot honour a duration, the answer
                // `Sleep` gives on the same build.
                None => {
                    return Some(CallOutcome::Return(abi::syscall::encode_error(
                        abi::Error::NotImplemented,
                    )));
                }
            }
        }
        let Some(descriptor) = crate::syscall::table::attach_timer(timer.clone(), owner) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::OutOfMemory,
            )));
        };
        arch::serial::write_str("protofire: timer made, descriptor ");
        arch::serial::write_u32(descriptor as u32);
        arch::serial::write_str(", key ");
        arch::serial::write_hex(timer.key().value());
        arch::serial::write_str("\n");
        return Some(CallOutcome::Return(descriptor));
    }

    if number == SyscallNumber::SignalFd as usize {
        // `SignalFd(mask, flags)`: a descriptor that reads this process's
        // signals, the mask one bit per signal and the reader's own
        // selection.  A bit outside the signals the ABI defines names a
        // signal no send can carry, and a mask of zero names none, so a read
        // through it could never answer: both are refused rather than
        // accepted, the rule a futex operation nobody defines follows.  The
        // flags must be zero, a meaning this ABI has not taken up.
        let mask = call.arguments[0];
        let flags = call.arguments[1];
        if flags != 0
            || mask == 0
            || mask & !super::SIGNAL_KNOWN_MASK != 0
            || syscall::validate_known_flags(flags, abi::process::PROCESS_SIGNAL_KNOWN_FLAGS)
                .is_err()
        {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let owner = crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS);
        let Some(descriptor) = crate::syscall::table::attach_signalfd(mask as u32, owner) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::OutOfMemory,
            )));
        };
        arch::serial::write_str("protofire: signalfd made, descriptor ");
        arch::serial::write_u32(descriptor as u32);
        arch::serial::write_str(", mask ");
        arch::serial::write_hex(mask as u64);
        arch::serial::write_str("\n");
        return Some(CallOutcome::Return(descriptor));
    }

    if number == SyscallNumber::Read as usize
        && crate::syscall::table::timer_at(call.arguments[0], caller).is_some()
    {
        // `Read(descriptor, offset, buffer, length)`: the expiry count, one,
        // moved into the buffer as eight little-endian bytes.
        //
        // The read **parks** until the deadline, and this is the wait whose
        // wake is the clock: the deadline rides the park, and `wake_expired`,
        // the pass that ends every `Sleep`, ends this one in the same walk.
        // The park is still the rewinding kind, so a re-arm that lands between
        // the park and the deadline wakes the key and the retried read parks
        // on the new deadline instead of sleeping to the old one.
        let descriptor = call.arguments[0];
        let buffer = call.arguments[2];
        let length = call.arguments[3];
        if length < 8 {
            // A timer answers one `u64`, and a buffer too small to hold it
            // would be a read that took the expiry and lost part of it.
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        if !crate::address_space::user_range(buffer, 8, true) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let Some(timer) = crate::syscall::table::timer_at(descriptor, caller) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        let key = timer.key();
        let deadline = timer.deadline();
        // A disarmed timer parks with no deadline and waits for the arming; an
        // armed one parks with its deadline and waits for the clock.
        let wait_until = if deadline == 0 { None } else { Some(deadline) };
        // The question runs inside the scheduler's lock, so a re-arm cannot
        // land between the answer and the park.
        let Some(count) = crate::scheduler::block_on_object(key, wait_until, frame, || {
            crate::scheduler::clock_now().and_then(|now| timer.take_expired(now))
        }) else {
            arch::serial::write_str("protofire: timer parked one reader until counter ");
            arch::serial::write_u32(deadline as u32);
            arch::serial::write_str("\n");
            // The pipe's shape from here: **switch without saving**.  The
            // rewound copy `block_on_object` made is the only resume the wake
            // can retry, and `advance` would overwrite it with the frame as
            // it stands, which resumes after the call and loses the read.
            if !crate::scheduler::has_selectable() {
                crate::scheduler::idle_until_woken();
            }
            return Some(crate::scheduler::switch_without_saving(frame));
        };
        // SAFETY: eight bytes were admitted writable above.
        unsafe {
            core::ptr::write_volatile(buffer as *mut u64, count.to_le());
        }
        arch::serial::write_str("protofire: timer fired, its reader took one expiry\n");
        return Some(CallOutcome::Return(8));
    }

    if number == SyscallNumber::Read as usize
        && crate::syscall::table::signalfd_mask_at(call.arguments[0], caller).is_some()
    {
        // `Read(descriptor, offset, buffer, length)`: the ABI's
        // `ProcessSignalRecord`, signal, sender, payload, taken from this
        // process's ring under the descriptor's mask.
        //
        // The read **parks** when the ring holds nothing the mask names, and
        // this is `WaitSignal`'s shape, not the event's: the state is the
        // task's own ring, the wake that fills it is a send's broadcast, and
        // the park rewinds so the retried read is the one that takes the
        // record.  The mask is the descriptor's, not the task's, for the
        // reason `take_signal_in` gives: holding a signal back from delivery
        // is why the program reads it through a descriptor at all.
        let descriptor = call.arguments[0];
        let buffer = call.arguments[2];
        let length = call.arguments[3];
        let Some(mask) = crate::syscall::table::signalfd_mask_at(descriptor, caller) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        if length < super::SIGNAL_RECORD_BYTES {
            // A record shorter than the record is a take that loses its tail,
            // the refusal `WaitSignal` makes for the same reason.
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        if !crate::address_space::user_range(buffer, length, true) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        // SAFETY: the range is inside the user window and not empty, which
        // `user_range` checked, and the pages behind it are mapped in the
        // calling task's own root.  The write puts the record and nothing
        // past it.
        let destination = unsafe { core::slice::from_raw_parts_mut(buffer as *mut u8, length) };
        match crate::scheduler::wait_signal_in(frame, mask) {
            Some((signal, sender_pid, payload)) => {
                super::write_signal_record(destination, signal, sender_pid, payload);
                arch::serial::write_str("protofire: signalfd answered signal ");
                arch::serial::write_u32(signal as u32);
                arch::serial::write_str(" from process ");
                arch::serial::write_u32(sender_pid);
                arch::serial::write_str("\n");
                return Some(CallOutcome::Return(super::SIGNAL_RECORD_BYTES));
            }
            // Parked: the send's wake resumes the call for a retry, the
            // `WaitSignal` shape from here too, a switch **without** saving
            // because the frame `block` saved is the one the retry lands on.
            None => {
                if !crate::scheduler::has_selectable() {
                    crate::scheduler::idle_until_woken();
                }
                return Some(crate::scheduler::switch_without_saving(frame));
            }
        }
    }

    // The registry's calls, from a program that has no borrow to hand anyone.
    //
    // The registry's handlers take `Arguments`, whose address-shaped fields are
    // *borrows*, a shape that exists precisely so no handler ever turns a
    // word into a pointer.  A program cannot hand over a borrow: it hands over
    // words, and this is the one place that turns them back, behind the check
    // that makes the turn sound.  `user_range` asks two questions: the range is
    // one a program of this kernel could have mapped, and every page of it is
    // mapped in the calling task's own root, for reading or for writing as the
    // call needs.  A write into a page copy-on-write demoted is admitted
    // because the resolver can serve that fault, which is why that path exists.
    if number == SyscallNumber::Open as usize {
        // `Open(path, flags)`: the path is a NUL-terminated string in the
        // caller's memory, the flags are the ABI's own open flags, and the two
        // reserved slots stay zero.  A NUL-terminated path needs no length
        // slot, which is what keeps the kernel-side shape, path as a borrow,
        // flags in the first argument, and the ring-3 shape one shape.
        let flags = call.arguments[1];
        let mut path_bytes = [0u8; OPEN_PATH_MAX];
        let Ok(path) = copy_user_path(call.arguments[0], &mut path_bytes) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };

        // **A relative path resolves against the caller's directory.**  The
        // registry normalises against `/`, which is right for the boot and
        // wrong for a program that changed its directory: `SetCurrentDir`
        // would then be a call that answered success while every later
        // relative open landed somewhere else.  The path is made absolute
        // here, where the scheduler is reachable, and the registry sees one
        // path either way.
        // A second buffer for the resolved path: the caller's bytes are still
        // borrowed by `path`, and rewriting the array it points into would be
        // two live borrows of one buffer.
        let mut resolved_bytes = [0u8; OPEN_PATH_MAX];
        let path = if path.starts_with('/') {
            path
        } else {
            let base = crate::scheduler::current_dir()
                .and_then(|bytes| alloc::string::String::from_utf8(bytes).ok())
                .unwrap_or_else(|| alloc::string::String::from("/"));
            match fs::path::normalize_path(path, &base) {
                Ok(resolved) => {
                    let bytes = resolved.as_bytes();
                    let length = bytes.len().min(resolved_bytes.len());
                    resolved_bytes[..length].copy_from_slice(&bytes[..length]);
                    match core::str::from_utf8(&resolved_bytes[..length]) {
                        Ok(text) => text,
                        Err(_) => {
                            return Some(CallOutcome::Return(abi::syscall::encode_error(
                                abi::Error::InvalidArgument,
                            )));
                        }
                    }
                }
                Err(_) => {
                    return Some(CallOutcome::Return(abi::syscall::encode_error(
                        abi::Error::InvalidArgument,
                    )));
                }
            }
        };

        // The caller's identity is the boot's own label.  A program this boot
        // started speaks with the boot's voice; there is no per-process label
        // yet, and the change that introduces one is the change that decides
        // what a program is allowed to be.
        let mut context = syscall::SyscallContext::new(number, [0, flags, 0, 0, 0, 0])
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        let outcome = through_registry(&mut context, Some(path), None, None);
        if let CallOutcome::Return(descriptor) = outcome {
            // **Only a descriptor is an open.**  The registry answers an error
            // the same way it answers a value, the ABI's error encoding is a
            // number near `usize::MAX`, so a caller that printed the line
            // without asking printed "opened /greeting.txt" for a path the
            // namespace had refused.  The gate's own evidence then said the
            // mechanism ran when what ran was the refusal, which is the failure
            // mode this tree's rules name: a claim no gate exercises.
            if !abi::syscall::is_error_status(descriptor) {
                arch::serial::write_str("protofire: process ");
                arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
                arch::serial::write_str(" opened ");
                arch::serial::write_str(path);
                arch::serial::write_str("\n");
            }
            return Some(CallOutcome::Return(descriptor));
        }
        return Some(outcome);
    }
    if number == SyscallNumber::Read as usize
        && crate::pipe::lookup_for(call.arguments[0], caller).is_none()
        && crate::syscall::tcp_stream_for(call.arguments[0], caller).is_none()
        // A local end's read is `(descriptor, buffer, length)`, which is the
        // pipe's shape and not this branch's `(descriptor, offset, buffer,
        // length)`.  Without this test the call fell through to here, which
        // read `a2` as a pointer and `a3` as a length: the buffer was the
        // length word and the length was whatever the program's register held,
        // so the read was refused for a range the program never named.  Both
        // halves of this exchange failed that way, and the exit statuses, 243
        // and 245, are what found it.
        && crate::syscall::local_halves_for(call.arguments[0], caller).is_none()
    {
        // `Read(descriptor, offset, buffer, length)`: a file descriptor in the
        // registry's table, the buffer a range of the caller's own memory.  A
        // pipe descriptor never reaches here, the branch above answered it
        // and a stream descriptor never does either, because its read is the
        // stream's to park on.  The registry answers `InvalidArgument` for
        // both anyway, because their reads are not the file's to serve.
        let buffer = call.arguments[2];
        let length = call.arguments[3];
        if length == 0 {
            return Some(CallOutcome::Return(0));
        }
        if !crate::address_space::user_range(buffer, length, true) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let mut context = syscall::SyscallContext::new(
            number,
            [call.arguments[0], call.arguments[1], buffer, length, 0, 0],
        )
        .with_identity(security::mac::MAC_TYPE_SYSTEM)
        .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        // SAFETY: the range is inside the user window and not empty, which
        // `user_range` checked, and the pages behind it are mapped in the
        // calling task's own root.  The handler writes only
        // what the filesystem read.
        let destination = unsafe { core::slice::from_raw_parts_mut(buffer as *mut u8, length) };
        return Some(through_registry(
            &mut context,
            None,
            None,
            Some(destination),
        ));
    }
    if number == SyscallNumber::Close as usize {
        // `Close(descriptor)`: the registry returns the slot, whether it named
        // a file or a pipe's end.  Dropping the end is the pipe's own
        // accounting moving, which is what makes a reader's end-of-file real.
        //
        // The end is recognised **before** the close: afterwards the descriptor
        // is gone and no answer could tell a pipe's write end from a file's.
        // A write end going away is the fact a blocked reader is parked waiting
        // to learn, no bytes are ever coming, so the close wakes what a
        // write would have woken.  Waking a reader whose pipe still has
        // another write handle is harmless: it retries its read, sees a
        // writer, and parks again.
        // The key has to be taken **before** the close, for the reason the
        // comment above gives about the end itself: afterwards the descriptor
        // is gone and nothing can tell one pipe from a file.
        // The keys have to be taken **before** the close, for the reason the
        // comment above gives about the end itself: afterwards the descriptor
        // is gone and nothing can tell one pipe from a file, or an event from
        // nothing.  Three kinds carry a key, and a close of any of them is
        // the fact a parked waiter on its key is waiting to learn.
        let closing_end = crate::pipe::lookup_for(call.arguments[0], caller);
        let closes_a_write_end = closing_end
            .as_ref()
            .is_some_and(|end| end.kind() == crate::pipe::Kind::Write);
        let closing_keys = [
            closing_end.as_ref().map(|end| end.pipe().key()),
            crate::syscall::table::event_at(call.arguments[0], caller).map(|event| event.key()),
            crate::syscall::table::timer_at(call.arguments[0], caller).map(|timer| timer.key()),
        ];
        let mut context = syscall::SyscallContext::new(number, [call.arguments[0], 0, 0, 0, 0, 0])
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        let outcome = through_registry(&mut context, None, None, None);
        if matches!(outcome, CallOutcome::Return(0)) {
            // The keyed wake is now the fan-out too: the instances registered
            // on what closed wake once, re-scan, and the one whose descriptor
            // answers `POLL_ERR` drops its entry itself, which is the wake
            // that means **gone**.  The write end keeps its broadcast, for
            // the reader whose re-check is the EOF fact.
            let woken = if closes_a_write_end {
                crate::scheduler::wake_blocked()
            } else {
                0
            };
            let mut keyed = 0;
            for key in closing_keys.into_iter().flatten() {
                keyed += crate::epoll::notify(key);
            }
            // Reported whether or not anyone was blocked, for the reason the
            // write's wake is: the count is the fact, and a zero means the
            // reader was already awake.  A line printed only on the non-zero
            // case would depend on an interleaving rather than on the close
            // having happened.
            if closes_a_write_end {
                arch::serial::write_str("protofire: a close woke ");
                arch::serial::write_u32(woken as u32);
                arch::serial::write_str(" blocked and ");
                arch::serial::write_u32(keyed as u32);
                arch::serial::write_str(" keyed task(s)\n");
            }
            if woken + keyed > 0 {
                // The task that woke may be held by another CPU parked in a
                // wait, and only the IPI ends that wait.
                // SAFETY: the boot's own IPI path, installed before any
                // program ran.
                unsafe { arch::send_ipi_to_others() };
            }
        }
        return Some(outcome);
    }
    if number == SyscallNumber::Dup as usize {
        // `Dup(descriptor)`: a second handle on the same thing, on the lowest
        // free number.  No pointer, so the registry is reached directly and the
        // five reserved slots are the handler's to refuse.
        //
        // The line is the new number, which is a fact only this path can
        // report: a program's descriptor numbers are its own and it prints none
        // of them, and a `Dup` that answered without making a handle would be
        // indistinguishable from one that worked.
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        let outcome = through_registry(&mut context, None, None, None);
        if let CallOutcome::Return(answer) = outcome
            && !abi::syscall::is_error_status(answer)
        {
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" duplicated descriptor ");
            arch::serial::write_u32(call.arguments[0] as u32);
            arch::serial::write_str(" as ");
            arch::serial::write_u32(answer as u32);
            arch::serial::write_str("\n");
        }
        return Some(outcome);
    }
    if number == SyscallNumber::Dup2 as usize {
        // `Dup2(descriptor, target)`: the copy lands on the number the caller
        // named, and whatever that number held is closed first.  The line says
        // where it landed and that the answer was that target, which is the one
        // property separating this call from `Dup`.
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        let outcome = through_registry(&mut context, None, None, None);
        if let CallOutcome::Return(answer) = outcome
            && !abi::syscall::is_error_status(answer)
        {
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" placed descriptor ");
            arch::serial::write_u32(call.arguments[0] as u32);
            arch::serial::write_str(" on ");
            arch::serial::write_u32(answer as u32);
            arch::serial::write_str("\n");
        }
        return Some(outcome);
    }
    if number == SyscallNumber::Fcntl as usize {
        // `Fcntl(descriptor, command, argument)`: seven commands over one
        // number, none of which takes a user pointer, so the registry is
        // reached directly.
        //
        // The line names the command and its answer.  A command word is a
        // number the program chose, so a boot that printed only the answer
        // could not say which command produced it -- and `F_GETFL` answering
        // three and `F_DUPFD` answering three are two very different facts.
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        let outcome = through_registry(&mut context, None, None, None);
        if let CallOutcome::Return(answer) = outcome
            && !abi::syscall::is_error_status(answer)
        {
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" fcntl command ");
            arch::serial::write_u32(call.arguments[1] as u32);
            arch::serial::write_str(" on descriptor ");
            arch::serial::write_u32(call.arguments[0] as u32);
            arch::serial::write_str(" answered ");
            arch::serial::write_u32(answer as u32);
            arch::serial::write_str("\n");
        }
        return Some(outcome);
    }
    if number == SyscallNumber::SetXattr as usize {
        // `SetXattr(path, name, name_len, value, value_len)`: three user
        // windows in one call, which is why this is the branch that names both
        // of the registry's buffer slots.  The name goes in the mutable slot
        // and the value in the read-only one; the handler reads the name and
        // never writes either.
        let mut path_bytes = [0u8; OPEN_PATH_MAX];
        let Ok(path) = copy_user_path(call.arguments[0], &mut path_bytes) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        let name = call.arguments[1];
        let name_length = call.arguments[2];
        if !crate::address_space::user_range(name, name_length, false) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let value = call.arguments[3];
        let value_length = call.arguments[4];
        if !crate::address_space::user_range(value, value_length, false) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        // SAFETY: both ranges are inside the user window, which
        // `user_range` checked, and the pages behind them are mapped in the
        // calling task's own root.  The handler reads both
        // and writes neither.
        // SAFETY: both ranges passed `user_range` above, which walks the
        // calling task's own root; the handler reads the name and writes the
        // value, each inside the length it was given.
        let name = unsafe { core::slice::from_raw_parts_mut(name as *mut u8, name_length) };
        // SAFETY: as above; the value range was validated with the read flag.
        let value = unsafe { core::slice::from_raw_parts(value as *const u8, value_length) };
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        let outcome =
            through_registry_with(&mut context, Some(path), None, Some(name), Some(value));
        if matches!(outcome, CallOutcome::Return(0)) {
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" set an attribute, ");
            arch::serial::write_u32(name_length as u32);
            arch::serial::write_str(" byte name, ");
            arch::serial::write_u32(value_length as u32);
            arch::serial::write_str(" byte value\n");
        }
        return Some(outcome);
    }
    if number == SyscallNumber::GetXattr as usize {
        // `GetXattr(path, name, name_len, buffer, length)`: the name is the
        // read-only second slot and the destination is the mutable first one.
        let mut path_bytes = [0u8; OPEN_PATH_MAX];
        let Ok(path) = copy_user_path(call.arguments[0], &mut path_bytes) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        let name = call.arguments[1];
        let name_length = call.arguments[2];
        if !crate::address_space::user_range(name, name_length, false) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let destination = call.arguments[3];
        let length = call.arguments[4];
        if !crate::address_space::user_range(destination, length, true) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        // SAFETY: both ranges are inside the user window and mapped in the
        // calling task's own root, which `user_range` checked.  The handler
        // writes the destination and reads the name.
        let name = unsafe { core::slice::from_raw_parts(name as *const u8, name_length) };
        // SAFETY: the destination passed `user_range` above with the write
        // flag, so every page of it is writable in this task's own root.
        let destination =
            unsafe { core::slice::from_raw_parts_mut(destination as *mut u8, length) };
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        let outcome = through_registry_with(
            &mut context,
            Some(path),
            None,
            Some(destination),
            Some(name),
        );
        if let CallOutcome::Return(read) = outcome
            && !abi::syscall::is_error_status(read)
        {
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" read attribute, ");
            arch::serial::write_u32(read as u32);
            arch::serial::write_str(" byte value\n");
        }
        return Some(outcome);
    }
    if number == SyscallNumber::ListXattr as usize {
        // `ListXattr(path, buffer, length)`: the packed list goes into one
        // buffer, and its length is the answer.
        let mut path_bytes = [0u8; OPEN_PATH_MAX];
        let Ok(path) = copy_user_path(call.arguments[0], &mut path_bytes) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        let buffer = call.arguments[1];
        let length = call.arguments[2];
        if !crate::address_space::user_range(buffer, length, true) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        // SAFETY: the range is inside the user window and mapped in the calling
        // task's own root, which `user_range` checked.  The handler writes the
        // packed list and nothing past it.
        let destination = unsafe { core::slice::from_raw_parts_mut(buffer as *mut u8, length) };
        let outcome = through_registry(&mut context, Some(path), None, Some(destination));
        if let CallOutcome::Return(filled) = outcome
            && !abi::syscall::is_error_status(filled)
        {
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" listed attributes, ");
            arch::serial::write_u32(filled as u32);
            arch::serial::write_str(" packed byte(s)\n");
        }
        return Some(outcome);
    }
    if number == SyscallNumber::RemoveXattr as usize {
        // `RemoveXattr(path, name, name_len)`: the name is the only buffer.
        let mut path_bytes = [0u8; OPEN_PATH_MAX];
        let Ok(path) = copy_user_path(call.arguments[0], &mut path_bytes) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        let name = call.arguments[1];
        let name_length = call.arguments[2];
        if !crate::address_space::user_range(name, name_length, false) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        // SAFETY: the range is inside the user window and the handler only
        // reads it.
        let name = unsafe { core::slice::from_raw_parts_mut(name as *mut u8, name_length) };
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        let outcome = through_registry(&mut context, Some(path), None, Some(name));
        return Some(outcome);
    }
    if number == SyscallNumber::PermissionMetadata as usize
        || number == SyscallNumber::PermissionMetadataFd as usize
    {
        // Both write an eight-byte record into the caller's buffer.  The path
        // form names it in argument 0, the descriptor form in argument 1, and
        // the record and its length follow.
        let (path_argument, record_argument) =
            if number == SyscallNumber::PermissionMetadata as usize {
                (0, 1)
            } else {
                // The descriptor form has no path, so the first argument is the
                // descriptor and the path comes from the table.
                (usize::MAX, 1)
            };
        let record = call.arguments[record_argument];
        let length = call.arguments[record_argument + 1];
        if !crate::address_space::user_range(record, length, true) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let mut path_bytes = [0u8; OPEN_PATH_MAX];
        let path = if path_argument == usize::MAX {
            None
        } else {
            match copy_user_path(call.arguments[path_argument], &mut path_bytes) {
                Ok(path) => Some(path),
                Err(_) => {
                    return Some(CallOutcome::Return(abi::syscall::encode_error(
                        abi::Error::InvalidArgument,
                    )));
                }
            }
        };
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        // SAFETY: the range is inside the user window and mapped in the calling
        // task's own root, which `user_range` checked.  The handler writes the
        // record and nothing past it.
        let destination = unsafe { core::slice::from_raw_parts_mut(record as *mut u8, length) };
        let outcome = through_registry(&mut context, path, None, Some(destination));
        if matches!(outcome, CallOutcome::Return(0)) && length >= 8 {
            // The mode, in decimal, which is the field a reader can compare
            // against what the filesystem created.  The uid and gid are the
            // root's on every volume this boot mounts, so the mode is the
            // number that varies.  Decimal rather than octal because the
            // serial writer has no octal form, and a `0o` prefix in front of a
            // decimal number would be a line that lies about its own base.
            // The mode's offset is the ABI's, not a number read off the
            // struct: the record is `u32, u32, u16, u16` and the mode is the
            // third field, at eight.  Reading `[6]` and `[7]` gave the high
            // half of the gid, and the line said `mode 0`.
            let offset = abi::fs::PERMISSION_METADATA_RECORD_MODE_OFFSET;
            let mode = u16::from_le_bytes([destination[offset], destination[offset + 1]]);
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" permission metadata, mode ");
            arch::serial::write_u32(u32::from(mode & 0o7777));
            arch::serial::write_str("\n");
        }
        return Some(outcome);
    }
    if number == SyscallNumber::PermissionMetadataAt as usize {
        // The anchored form: the descriptor, the path, the record, its length.
        let mut path_bytes = [0u8; OPEN_PATH_MAX];
        let Ok(path) = copy_user_path(call.arguments[1], &mut path_bytes) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        let record = call.arguments[2];
        let length = call.arguments[3];
        if !crate::address_space::user_range(record, length, true) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        // SAFETY: as above.
        let destination = unsafe { core::slice::from_raw_parts_mut(record as *mut u8, length) };
        let outcome = through_registry(&mut context, Some(path), None, Some(destination));
        return Some(outcome);
    }
    if number == SyscallNumber::AccessQuery as usize
        || number == SyscallNumber::AccessQueryAt as usize
        || number == SyscallNumber::AccessQueryFd as usize
    {
        // The three access queries: the path (or descriptor) first, the
        // required bits next, then the record and its length.  Which argument
        // is the record depends on whether the form carries a path.  The
        // required bits need no handling here: the context carries the whole
        // argument row, and the handler reads them where the ABI puts them.
        let record_argument = if number == SyscallNumber::AccessQueryAt as usize {
            3
        } else {
            2
        };
        let record = call.arguments[record_argument];
        let length = call.arguments[record_argument + 1];
        if !crate::address_space::user_range(record, length, true) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let mut path_bytes = [0u8; OPEN_PATH_MAX];
        let path = if number == SyscallNumber::AccessQueryFd as usize {
            None
        } else {
            let at = if number == SyscallNumber::AccessQueryAt as usize {
                1
            } else {
                0
            };
            match copy_user_path(call.arguments[at], &mut path_bytes) {
                Ok(path) => Some(path),
                Err(_) => {
                    return Some(CallOutcome::Return(abi::syscall::encode_error(
                        abi::Error::InvalidArgument,
                    )));
                }
            }
        };
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        // SAFETY: as above.
        let destination = unsafe { core::slice::from_raw_parts_mut(record as *mut u8, length) };
        let outcome = through_registry(&mut context, path, None, Some(destination));
        if matches!(outcome, CallOutcome::Return(0)) && length >= 8 {
            let granted = u16::from_le_bytes([destination[2], destination[3]]);
            let flags = u32::from_le_bytes([
                destination[4],
                destination[5],
                destination[6],
                destination[7],
            ]);
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" access query, granted ");
            arch::serial::write_u32(u32::from(granted));
            arch::serial::write_str(" of a possible 7, allowed=");
            arch::serial::write_u32(u32::from(flags & abi::fs::ACCESS_QUERY_FLAG_ALLOWED != 0));
            arch::serial::write_str("\n");
        }
        return Some(outcome);
    }
    if number == SyscallNumber::Poll as usize {
        // `Poll(array, count, timeout)`: the array is the caller's records and
        // the answer is how many came out ready.  The timeout is accepted and
        // not acted on, which the handler's comment states: parking needs the
        // scheduler and this path holds the registry's lock.
        let array = call.arguments[0];
        let count = call.arguments[1];
        let length = match count.checked_mul(abi::fs::POLL_FD_SIZE) {
            Some(length) => length,
            None => {
                return Some(CallOutcome::Return(abi::syscall::encode_error(
                    abi::Error::InvalidArgument,
                )));
            }
        };
        if !crate::address_space::user_range(array, length, true) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        // SAFETY: the range is inside the user window and mapped in the calling
        // task's own root, which `user_range` checked.  The handler writes each
        // record's `revents` and nothing past the array.
        let records = unsafe { core::slice::from_raw_parts_mut(array as *mut u8, length) };
        let outcome = through_registry(&mut context, None, None, Some(records));
        if let CallOutcome::Return(ready) = outcome
            && !abi::syscall::is_error_status(ready)
        {
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" polled ");
            arch::serial::write_u32(count as u32);
            arch::serial::write_str(" descriptor(s), ");
            arch::serial::write_u32(ready as u32);
            arch::serial::write_str(" ready\n");
        }
        return Some(outcome);
    }
    if number == SyscallNumber::SetFdFlags as usize {
        // `SetFdFlags(descriptor, flags)`: no pointer, so the registry is
        // reached directly.  Without this branch the call falls through to the
        // unregistered answer, and a program that set a flag would be told its
        // number does not exist.
        let descriptor = call.arguments[0];
        let flags = call.arguments[1];
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        let outcome = through_registry(&mut context, None, None, None);
        if matches!(outcome, CallOutcome::Return(0)) {
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" set descriptor ");
            arch::serial::write_u32(descriptor as u32);
            arch::serial::write_str(" flags to ");
            arch::serial::write_u32(flags as u32);
            arch::serial::write_str("\n");
        }
        return Some(outcome);
    }
    if number == SyscallNumber::Stat as usize {
        // `Stat(path, record, length)`: the path is a NUL-terminated string in
        // the caller's memory, the record is where the kernel writes the ABI's
        // sixteen-byte `FileStat`, and the length is how much room the caller
        // made.  The copy is the `Open` branch's, and so is the reason for it.
        let mut path_bytes = [0u8; OPEN_PATH_MAX];
        let Ok(path) = copy_user_path(call.arguments[0], &mut path_bytes) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        let record = call.arguments[1];
        let length = call.arguments[2];
        if !crate::address_space::user_range(record, length, true) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        // SAFETY: the range is inside the user window and not empty, which
        // `user_range` checked, and the pages behind it are mapped in the
        // calling task's own root.  The handler writes the
        // record and nothing past it.
        let destination = unsafe { core::slice::from_raw_parts_mut(record as *mut u8, length) };
        let outcome = through_registry(&mut context, Some(path), None, Some(destination));
        if let CallOutcome::Return(answer) = outcome
            && !abi::syscall::is_error_status(answer)
            && let (Ok(kind), Ok(size)) = (
                destination[..8].try_into().map(usize::from_le_bytes),
                destination[8..16].try_into().map(usize::from_le_bytes),
            )
        {
            // The record reached the caller's memory, and the borrow that
            // carried it can be read back here: the line is the kernel
            // reporting what it answered, so the boot log carries the fact
            // without trusting the program to report it.
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" stat'd ");
            arch::serial::write_str(path);
            arch::serial::write_str(", kind ");
            arch::serial::write_str(stat_kind_name(kind));
            arch::serial::write_str(", size ");
            arch::serial::write_u32(size as u32);
            arch::serial::write_str("\n");
        }
        return Some(outcome);
    }

    // The path mutations: make a directory, take a name away, move a name.
    // They take paths the same way `Open` and `Stat` do, and the rename's
    // second path is the one call whose path borrow arrives in a second slot.
    if number == SyscallNumber::CreateDir as usize || number == SyscallNumber::RemovePath as usize {
        let mut path_bytes = [0u8; OPEN_PATH_MAX];
        let Ok(path) = copy_user_path(call.arguments[0], &mut path_bytes) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        let outcome = through_registry(&mut context, Some(path), None, None);
        if let CallOutcome::Return(answer) = outcome
            && !abi::syscall::is_error_status(answer)
        {
            let verb = if number == SyscallNumber::CreateDir as usize {
                "created directory"
            } else {
                "removed"
            };
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" ");
            arch::serial::write_str(verb);
            arch::serial::write_str(" ");
            arch::serial::write_str(path);
            arch::serial::write_str("\n");
        }
        return Some(outcome);
    }
    if number == SyscallNumber::Rename as usize {
        let mut old_bytes = [0u8; OPEN_PATH_MAX];
        let Ok(old_path) = copy_user_path(call.arguments[0], &mut old_bytes) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        let mut new_bytes = [0u8; OPEN_PATH_MAX];
        let Ok(new_path) = copy_user_path(call.arguments[1], &mut new_bytes) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        let outcome = through_registry(&mut context, Some(old_path), Some(new_path), None);
        if let CallOutcome::Return(answer) = outcome
            && !abi::syscall::is_error_status(answer)
        {
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" renamed ");
            arch::serial::write_str(old_path);
            arch::serial::write_str(" to ");
            arch::serial::write_str(new_path);
            arch::serial::write_str("\n");
        }
        return Some(outcome);
    }
    if number == SyscallNumber::ReadDir as usize {
        // `ReadDir(path, index, buffer, length)`: one entry of the directory
        // at the path, written into the caller's buffer as the ABI's record
        // with the name packed after it.  The answer is the bytes written,
        // and the evidence line names the path and the index, the entry's
        // name is in the record the caller now holds.
        let mut path_bytes = [0u8; OPEN_PATH_MAX];
        let Ok(path) = copy_user_path(call.arguments[0], &mut path_bytes) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        let buffer = call.arguments[2];
        let length = call.arguments[3];
        if !crate::address_space::user_range(buffer, length, true) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        // SAFETY: the range is inside the user window and not empty, which
        // `user_range` checked, and the pages behind it are mapped in the
        // calling task's own root.  The handler writes the
        // record and the name, and nothing past either.
        let destination = unsafe { core::slice::from_raw_parts_mut(buffer as *mut u8, length) };
        let outcome = through_registry(&mut context, Some(path), None, Some(destination));
        if let CallOutcome::Return(answer) = outcome
            && !abi::syscall::is_error_status(answer)
        {
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" read ");
            arch::serial::write_str(path);
            arch::serial::write_str(" entry ");
            arch::serial::write_u32(call.arguments[1] as u32);
            arch::serial::write_str("\n");
        }
        return Some(outcome);
    }
    if number == SyscallNumber::StatFd as usize || number == SyscallNumber::ReadDirFd as usize {
        // The two readings asked of a descriptor instead of a path:
        // `StatFd(descriptor, record, length)` and
        // `ReadDirFd(descriptor, index, buffer, length)`.
        //
        // One branch because the two differ only in where the buffer sits and
        // what the handler does with it, which is the same reading the
        // socket-option pair gets: the record is `a1` and `a2` for the stat,
        // `a2` and `a3` for the listing, and the index the listing reads in
        // between is a word the stat does not have.
        //
        // Neither copies a path: the descriptor already resolved one, and the
        // handler reads it from the table.  What this branch does owe the
        // registry is the buffer's validation, because a ring-3 address is a
        // number until something checks it.
        let is_stat = number == SyscallNumber::StatFd as usize;
        let (buffer, length) = if is_stat {
            (call.arguments[1], call.arguments[2])
        } else {
            (call.arguments[2], call.arguments[3])
        };
        if !crate::address_space::user_range(buffer, length, true) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        // SAFETY: the range is inside the user window and not empty, which
        // `user_range` checked, and the pages behind it are mapped in the
        // calling task's own root.  The stat writes the
        // sixteen-byte record and the listing writes the record and the name,
        // nothing past either.
        let destination = unsafe { core::slice::from_raw_parts_mut(buffer as *mut u8, length) };
        let outcome = through_registry(&mut context, None, None, Some(destination));
        if let CallOutcome::Return(answer) = outcome
            && !abi::syscall::is_error_status(answer)
        {
            // The line names the descriptor rather than a path, because the
            // descriptor is all this call was given: a program that never knew
            // the path is the reason the call exists, and a line that printed
            // one would be the kernel reporting a fact it was not told.
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(if is_stat {
                " stat'd descriptor "
            } else {
                " listed descriptor "
            });
            arch::serial::write_u32(call.arguments[0] as u32);
            arch::serial::write_str("\n");
        }
        return Some(outcome);
    }

    // The `*At` calls: the same five operations their plain twins serve, with
    // the path anchored at a descriptor instead of at the root.  The
    // descriptor travels in the first argument, the path in the second
    // including for the rename, whose second name brings its own anchor in
    // the third.
    if number == SyscallNumber::OpenAt as usize
        || number == SyscallNumber::CreateDirAt as usize
        || number == SyscallNumber::RemovePathAt as usize
    {
        let mut path_bytes = [0u8; OPEN_PATH_MAX];
        let Ok(path) = copy_user_path(call.arguments[1], &mut path_bytes) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        let outcome = through_registry(&mut context, Some(path), None, None);
        if let CallOutcome::Return(answer) = outcome
            && !abi::syscall::is_error_status(answer)
        {
            let verb = match number {
                n if n == SyscallNumber::OpenAt as usize => "opened",
                n if n == SyscallNumber::CreateDirAt as usize => "created directory",
                _ => "removed",
            };
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" ");
            arch::serial::write_str(verb);
            arch::serial::write_str(" ");
            arch::serial::write_str(path);
            arch::serial::write_str(" via descriptor ");
            arch::serial::write_u32(call.arguments[0] as u32);
            arch::serial::write_str("\n");
        }
        return Some(outcome);
    }
    if number == SyscallNumber::StatAt as usize {
        let mut path_bytes = [0u8; OPEN_PATH_MAX];
        let Ok(path) = copy_user_path(call.arguments[1], &mut path_bytes) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        let record = call.arguments[2];
        let length = call.arguments[3];
        if !crate::address_space::user_range(record, length, true) {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        // SAFETY: the range is inside the user window and not empty, which
        // `user_range` checked, and the pages behind it are mapped in the
        // calling task's own root.  The handler writes the
        // record and nothing past it.
        let destination = unsafe { core::slice::from_raw_parts_mut(record as *mut u8, length) };
        let outcome = through_registry(&mut context, Some(path), None, Some(destination));
        if let CallOutcome::Return(answer) = outcome
            && !abi::syscall::is_error_status(answer)
            && let (Ok(kind), Ok(size)) = (
                destination[..8].try_into().map(usize::from_le_bytes),
                destination[8..16].try_into().map(usize::from_le_bytes),
            )
        {
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" stat'd ");
            arch::serial::write_str(path);
            arch::serial::write_str(" via descriptor ");
            arch::serial::write_u32(call.arguments[0] as u32);
            arch::serial::write_str(", kind ");
            arch::serial::write_str(stat_kind_name(kind));
            arch::serial::write_str(", size ");
            arch::serial::write_u32(size as u32);
            arch::serial::write_str("\n");
        }
        return Some(outcome);
    }
    if number == SyscallNumber::RenameAt as usize {
        let mut old_bytes = [0u8; OPEN_PATH_MAX];
        let Ok(old_path) = copy_user_path(call.arguments[1], &mut old_bytes) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        let mut new_bytes = [0u8; OPEN_PATH_MAX];
        let Ok(new_path) = copy_user_path(call.arguments[3], &mut new_bytes) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        let mut context = syscall::SyscallContext::new(number, call.arguments)
            .with_identity(security::mac::MAC_TYPE_SYSTEM)
            .with_caller(crate::scheduler::current_pid().unwrap_or(crate::programs::BOOT_PROCESS));
        let outcome = through_registry(&mut context, Some(old_path), Some(new_path), None);
        if let CallOutcome::Return(answer) = outcome
            && !abi::syscall::is_error_status(answer)
        {
            arch::serial::write_str("protofire: process ");
            arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
            arch::serial::write_str(" renamed ");
            arch::serial::write_str(old_path);
            arch::serial::write_str(" via descriptor ");
            arch::serial::write_u32(call.arguments[0] as u32);
            arch::serial::write_str(" to ");
            arch::serial::write_str(new_path);
            arch::serial::write_str(" via descriptor ");
            arch::serial::write_u32(call.arguments[2] as u32);
            arch::serial::write_str("\n");
        }
        return Some(outcome);
    }

    // A read from a stream: the bytes the peer sent that this side has not
    // taken, or a park until some arrive.  The park is the pipe reader's
    // and the datagram receiver's shape, with the same re-check under the
    // scheduler's lock; the card's ring is drained first, so a frame the
    // card is holding is bytes in the stream's inbox rather than a wait
    // that answers nothing.
    //
    // End of file is the read that answers zero, and it comes from a stream
    // whose connection is gone, which an orderly close's last
    // acknowledgement leaves behind.  A read that never answered zero would
    // be a reader parked on a writer that said it was done.
    if number == SyscallNumber::Read as usize
        && crate::syscall::tcp_stream_for(call.arguments[0], caller).is_some()
    {
        // The slots a file read takes, because a stream is a descriptor the
        // same wrapper packs the same way: `a1` the offset, `a2` the buffer,
        // `a3` its length.  A stream has no position to seek, so the offset
        // slot is refused unless it is the read-from-here sentinel, an
        // explicit offset on a stream would be a position neither side
        // tracks.
        let descriptor = call.arguments[0];
        let offset = call.arguments[1];
        let buffer = call.arguments[2];
        let length = call.arguments[3];
        if offset != crate::syscall::READ_OFFSET_CURRENT
            || !crate::address_space::user_range(buffer, length, true)
        {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        }
        let Some(stream) = crate::syscall::tcp_stream_for(descriptor, caller) else {
            return Some(CallOutcome::Return(abi::syscall::encode_error(
                abi::Error::InvalidArgument,
            )));
        };
        // SAFETY: the range is inside the user window and not empty, which
        // `user_range` checked, and the pages behind it are mapped in the
        // calling task's own root.  The stream's receive
        // writes the buffer and nothing past it.
        let destination = unsafe { core::slice::from_raw_parts_mut(buffer as *mut u8, length) };

        crate::net::pump();
        let mut answer = crate::net::tcp_read(stream, destination);
        if answer == Ok(None) {
            match crate::scheduler::block_unless(frame, || {
                match crate::net::tcp_read(stream, destination) {
                    Ok(None) => None,
                    other => Some(other),
                }
            }) {
                Some(retried) => answer = retried,
                None => {
                    arch::serial::write_str("protofire: a program blocks on a stream\n");
                    if !crate::scheduler::has_selectable() {
                        crate::scheduler::idle_until_woken();
                    }
                    return Some(crate::scheduler::switch_without_saving(frame));
                }
            }
        }
        return Some(match answer {
            Ok(Some(count)) => {
                arch::serial::write_str("protofire: process ");
                arch::serial::write_u32(crate::scheduler::current_pid().unwrap_or(0));
                arch::serial::write_str(" read ");
                arch::serial::write_u32(count as u32);
                arch::serial::write_str(" byte(s) from a stream\n");
                CallOutcome::Return(count)
            }
            Ok(None) => CallOutcome::Return(0),
            Err(error) => CallOutcome::Return(abi::syscall::encode_error(error)),
        });
    }

    None
}
