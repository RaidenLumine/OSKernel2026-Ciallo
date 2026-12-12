//! kernel/src/process/stdout_line.rs
//!
//! Per-task stdout line assembly for Linux-mode contest programs.
//!
//! The serial console buffers program output per CPU and flushes it at a
//! newline.  Contest boots run one CPU, so a parent and its freshly forked
//! child share that one buffer.  A contest libc's `printf` is several
//! `write(1, ...)` calls for one line; with only the console's buffer the
//! fragments of two tasks splice into a single line such as
//! `cpid: cpid: 250`, which the `pipe` point reads as a failure.
//!
//! This module keeps the fragments per task instead.  A newline closes a line
//! and the whole line is handed to the caller in one `emit` call, so the
//! console writes it as one atomic burst and no other task can land inside
//! it.  The runner runs one program at a time and only a program and the
//! children it forked can print together, so a small table of slots is
//! enough.  The logic lives in a host-buildable module so its tests run in
//! the crate's gate rather than only on a boot.

/// How many tasks may hold an unfinished stdout line at once.
const STDOUT_LINE_SLOTS: usize = 8;

/// The most bytes held for one task before the line is flushed anyway.
///
/// Contest lines are short; the cap keeps a program that never prints a
/// newline from growing the buffer without bound.
const STDOUT_LINE_CAP: usize = 256;

/// One task's unfinished stdout line.
struct PendingLine {
    /// The pid that owns the line, or `None` for a free slot.
    owner: Option<u32>,
    bytes: [u8; STDOUT_LINE_CAP],
    len: usize,
}

impl PendingLine {
    const fn new() -> Self {
        Self {
            owner: None,
            bytes: [0; STDOUT_LINE_CAP],
            len: 0,
        }
    }
}

#[cfg(target_os = "none")]
static PENDING_LINES: spin::Mutex<[PendingLine; STDOUT_LINE_SLOTS]> =
    spin::Mutex::new([const { PendingLine::new() }; STDOUT_LINE_SLOTS]);

/// Append `bytes` to `pid`'s pending line and hand each completed line to
/// `emit` whole.
///
/// A newline closes a line, and the whole line is passed in one `emit` call so
/// the console writes it as one atomic burst.  That is what keeps a second
/// task's fragments out of the middle of this line even when both run on the
/// same CPU.  A line that fills the buffer without a newline is emitted as it
/// stands rather than dropped.
fn push_pending_line(
    slots: &mut [PendingLine; STDOUT_LINE_SLOTS],
    pid: u32,
    bytes: &[u8],
    emit: &mut dyn FnMut(&[u8]),
) {
    let index = slots
        .iter()
        .position(|slot| slot.owner == Some(pid))
        .or_else(|| slots.iter().position(|slot| slot.owner.is_none()))
        .unwrap_or_else(|| {
            // Every slot is held by a task with an unfinished line.  Flush
            // them all rather than lose the tail of any of them, then reuse
            // the first slot for this caller.
            for slot in slots.iter_mut() {
                if slot.len != 0 {
                    emit(&slot.bytes[..slot.len]);
                    slot.len = 0;
                }
                slot.owner = None;
            }
            0
        });
    let slot = &mut slots[index];
    slot.owner = Some(pid);
    for &byte in bytes {
        if slot.len == slot.bytes.len() {
            emit(&slot.bytes[..slot.len]);
            slot.len = 0;
        }
        slot.bytes[slot.len] = byte;
        slot.len += 1;
        if byte == b'\n' {
            emit(&slot.bytes[..slot.len]);
            slot.len = 0;
        }
    }
    if slot.len == 0 {
        // A whole line landed in this call; free the slot for another task.
        slot.owner = None;
    }
}

/// Emit `pid`'s unfinished line, if any, through `emit` and free its slot.
fn flush_pending_line(
    slots: &mut [PendingLine; STDOUT_LINE_SLOTS],
    pid: u32,
    emit: &mut dyn FnMut(&[u8]),
) {
    for slot in slots.iter_mut().filter(|slot| slot.owner == Some(pid)) {
        if slot.len != 0 {
            emit(&slot.bytes[..slot.len]);
            slot.len = 0;
        }
        slot.owner = None;
    }
}

/// Hand `bytes` to `pid`'s pending line, emitting completed lines whole.
#[cfg(target_os = "none")]
pub(crate) fn push<F>(pid: u32, bytes: &[u8], emit: F)
where
    F: FnMut(&[u8]),
{
    let mut emit = emit;
    let mut slots = PENDING_LINES.lock();
    push_pending_line(&mut slots, pid, bytes, &mut emit);
}

/// Flush `pid`'s unfinished line, if any, through `emit` and free its slot.
#[cfg(target_os = "none")]
pub(crate) fn flush<F>(pid: u32, emit: F)
where
    F: FnMut(&[u8]),
{
    let mut emit = emit;
    let mut slots = PENDING_LINES.lock();
    flush_pending_line(&mut slots, pid, &mut emit);
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    /// Run `f` with a fresh table and return the lines it emitted.
    fn emitted(
        f: impl FnOnce(&mut [PendingLine; STDOUT_LINE_SLOTS], &mut dyn FnMut(&[u8])),
    ) -> Vec<Vec<u8>> {
        let mut slots = [const { PendingLine::new() }; STDOUT_LINE_SLOTS];
        let mut lines: Vec<Vec<u8>> = Vec::new();
        {
            let mut emit = |bytes: &[u8]| lines.push(bytes.to_vec());
            f(&mut slots, &mut emit);
        }
        lines
    }

    /// Interleaved `printf` fragments from a parent and its forked child land
    /// in two whole lines, not one spliced line.  This is the `pipe` point's
    /// `cpid: cpid: 250` failure reproduced without a boot.
    #[test]
    fn interleaved_tasks_emit_whole_lines() {
        let lines = emitted(|slots, emit| {
            // Parent's three writes, child's three writes, interleaved the way
            // one CPU with a context switch between syscalls produces them.
            push_pending_line(slots, 10, b"cpid: ", &mut *emit);
            push_pending_line(slots, 11, b"cpid: ", &mut *emit);
            push_pending_line(slots, 10, b"250", &mut *emit);
            push_pending_line(slots, 11, b"0", &mut *emit);
            push_pending_line(slots, 10, b"\n", &mut *emit);
            push_pending_line(slots, 11, b"\n", &mut *emit);
        });
        assert_eq!(lines, vec![b"cpid: 250\n".to_vec(), b"cpid: 0\n".to_vec()]);
    }

    /// A newline in the middle of one write closes the first line and starts
    /// the next, so a program that prints a whole line at once still works.
    #[test]
    fn a_write_with_a_newline_closes_a_line() {
        let lines = emitted(|slots, emit| {
            push_pending_line(slots, 7, b"one\ntwo\n", &mut *emit);
        });
        assert_eq!(lines, vec![b"one\n".to_vec(), b"two\n".to_vec()]);
    }

    /// A line with no newline is held, then emitted on task exit so it cannot
    /// splice into the next program's first line.
    #[test]
    fn exit_flushes_a_partial_line() {
        let mut slots = [const { PendingLine::new() }; STDOUT_LINE_SLOTS];
        let mut lines: Vec<Vec<u8>> = Vec::new();
        {
            let mut emit = |bytes: &[u8]| lines.push(bytes.to_vec());
            push_pending_line(&mut slots, 4, b"tail", &mut emit);
            flush_pending_line(&mut slots, 4, &mut emit);
        }
        assert_eq!(lines, vec![b"tail".to_vec()]);
        assert!(slots.iter().all(|slot| slot.owner.is_none()));
    }

    /// Flushing one task leaves another task's pending line untouched.
    #[test]
    fn flushing_one_pid_leaves_others_pending() {
        let mut slots = [const { PendingLine::new() }; STDOUT_LINE_SLOTS];
        let mut lines: Vec<Vec<u8>> = Vec::new();
        {
            let mut emit = |bytes: &[u8]| lines.push(bytes.to_vec());
            push_pending_line(&mut slots, 1, b"first", &mut emit);
            push_pending_line(&mut slots, 2, b"second", &mut emit);
            flush_pending_line(&mut slots, 1, &mut emit);
            push_pending_line(&mut slots, 2, b" half\n", &mut emit);
        }
        assert_eq!(lines, vec![b"first".to_vec(), b"second half\n".to_vec()]);
    }

    /// More pending tasks than slots cannot deadlock or lose output: the full
    /// table flushes what it holds and reuses the first slot.
    #[test]
    fn full_table_flushes_before_reuse() {
        let lines = emitted(|slots, emit| {
            for pid in 0..(STDOUT_LINE_SLOTS as u32) {
                push_pending_line(slots, pid, b"partial", &mut *emit);
            }
            push_pending_line(slots, 99, b"x\n", &mut *emit);
        });
        // The eight stale partials were flushed first, then the new task's
        // whole line was emitted.
        assert_eq!(lines.len(), STDOUT_LINE_SLOTS + 1);
        assert!(
            lines[..STDOUT_LINE_SLOTS]
                .iter()
                .all(|line| line == b"partial")
        );
        assert_eq!(lines.last().unwrap(), b"x\n");
    }

    /// A single line longer than the cap is emitted in pieces rather than
    /// dropped, and the final piece still closes at its newline.
    #[test]
    fn an_overlong_line_is_emitted_in_pieces() {
        let mut data = vec![b'a'; STDOUT_LINE_CAP + 10];
        data.push(b'\n');
        let lines = emitted(|slots, emit| {
            push_pending_line(slots, 3, &data, &mut *emit);
        });
        let total: usize = lines.iter().map(Vec::len).sum();
        assert_eq!(total, STDOUT_LINE_CAP + 11);
        assert_eq!(lines.last().unwrap().last(), Some(&b'\n'));
    }
}
