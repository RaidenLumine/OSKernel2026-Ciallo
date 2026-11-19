//! abi/src/introspect.rs
//!
//! The wire records the introspection calls answer with: a process, a
//! thread, and a fault.
//!
//! ## Why these are fixed records and not text
//!
//! A listing call answers **many** records into one buffer, and a program
//! walks them.  A fixed header with the state encoded as a number is what lets
//! that walk be arithmetic rather than parsing, and what lets a caller that
//! was built against an older kernel still read the fields it knows.
//!
//! ## What a thread is here
//!
//! One process is one task in this kernel, so `ListThreads` answers the
//! process's single thread.  The call exists because the ABI has the number,
//! and answering it honestly means writing one record per process with the
//! thread id equal to the task's pid.  A build that grew threads would write
//! more records and change nothing else.
//!
//! ## What is not here
//!
//! There is no field for a process's command line, its open files or its
//! memory map.  Each is a state this kernel holds in a shape a fixed record
//! cannot carry, and a field that answered zero for all of them would be a
//! promise the record could not keep.

/// How many bits a process's CPU-affinity mask may name.
///
/// Bounded by the **error encoding** rather than by the machine: an affinity
/// mask is answered as a call's return word, and the ABI's error codes begin
/// fifteen words below `usize::MAX`.  A mask naming every bit would be read
/// back as `InvalidArgument` by every caller, which is what the first version
/// of the affinity exercise found.  Forty-eight leaves room below that floor
/// for any machine this kernel could start.
pub const AFFINITY_MASK_BITS: u32 = 48;

/// A process may be in one of these states, as a listing reports it.
pub const PROCESS_STATE_RUNNABLE: usize = 0;
/// Waiting for a deadline.
pub const PROCESS_STATE_SLEEPING: usize = 1;
/// Waiting for a wake that names an object, with no deadline.
pub const PROCESS_STATE_BLOCKED: usize = 2;
/// Waiting for a wake that names a word or an object's key.
pub const PROCESS_STATE_WAITING: usize = 3;
/// Exited, and never selected again.
pub const PROCESS_STATE_FINISHED: usize = 4;

/// Whether `state` is one this build defines.
pub const fn process_state_known(state: usize) -> bool {
    state <= PROCESS_STATE_FINISHED
}

/// One process, as `ListProcesses` and `ListThreads` answer it.
///
/// Ten words, which is what makes the walk arithmetic: a caller reads the
/// count the call answered, then indexes `record_size * n` into its buffer.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessRecord {
    /// The process id the kernel assigned.
    pub pid: usize,
    /// The process that started this one.
    pub parent: usize,
    /// One of the `PROCESS_STATE_*` constants.
    pub state: usize,
    /// The user this process runs as.
    pub uid: usize,
    /// Its primary group.
    pub gid: usize,
    /// The exit status, or zero while it runs.
    pub status: usize,
    /// Whether a wait has already consumed the status.
    pub status_reported: usize,
    /// The CPU slot it last ran on, or `usize::MAX` before its first run.
    pub last_cpu: usize,
    /// The thread id, which for this kernel is the process id.
    pub thread_id: usize,
    /// Reserved, and zero: a field a later record grows into without moving
    /// the ones before it.
    pub reserved: usize,
}

impl ProcessRecord {
    #[allow(clippy::too_many_arguments)]
    pub const fn new(
        pid: usize,
        parent: usize,
        state: usize,
        uid: usize,
        gid: usize,
        status: usize,
        status_reported: usize,
        last_cpu: usize,
        thread_id: usize,
    ) -> Self {
        Self {
            pid,
            parent,
            state,
            uid,
            gid,
            status,
            status_reported,
            last_cpu,
            thread_id,
            reserved: 0,
        }
    }
}

/// How many bytes one process record occupies.
pub const PROCESS_RECORD_SIZE: usize = core::mem::size_of::<ProcessRecord>();

/// One fault a process took and the kernel reported.
///
/// A fault is a fact about a moment, so this record is appended rather than
/// overwritten: a program that reads the listing twice and sees one more
/// record knows a process faulted between the two calls.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FaultRecord {
    /// The process that faulted.
    pub pid: usize,
    /// The vector the machine named.
    pub vector: usize,
    /// The address the fault named.
    pub address: usize,
    /// The instruction pointer, as the frame held it.
    pub instruction_pointer: usize,
    /// The stack pointer, as the frame held it.
    pub stack_pointer: usize,
    /// Whether a program's own handler took it rather than the kernel.
    pub handled_by_program: usize,
    /// Reserved, and zero for the reason `ProcessRecord::reserved` gives.
    pub reserved: usize,
}

impl FaultRecord {
    #[allow(clippy::too_many_arguments)]
    pub const fn new(
        pid: usize,
        vector: usize,
        address: usize,
        instruction_pointer: usize,
        stack_pointer: usize,
        handled_by_program: bool,
    ) -> Self {
        Self {
            pid,
            vector,
            address,
            instruction_pointer,
            stack_pointer,
            handled_by_program: if handled_by_program { 1 } else { 0 },
            reserved: 0,
        }
    }
}

/// How many bytes one fault record occupies.
pub const FAULT_RECORD_SIZE: usize = core::mem::size_of::<FaultRecord>();

#[cfg(test)]
mod tests {
    use super::*;

    /// The states are the numbers a caller reads, and they are pinned.
    #[test]
    fn the_states_are_pinned() {
        assert_eq!(PROCESS_STATE_RUNNABLE, 0);
        assert_eq!(PROCESS_STATE_SLEEPING, 1);
        assert_eq!(PROCESS_STATE_BLOCKED, 2);
        assert_eq!(PROCESS_STATE_WAITING, 3);
        assert_eq!(PROCESS_STATE_FINISHED, 4);
        assert!(process_state_known(PROCESS_STATE_FINISHED));
        assert!(!process_state_known(5), "past the list");
    }

    /// A process record is ten words, and every field lands where the walk
    /// expects it.
    #[test]
    fn a_process_record_is_ten_words() {
        assert_eq!(PROCESS_RECORD_SIZE, 80);
        let record = ProcessRecord::new(7, 1, PROCESS_STATE_RUNNABLE, 0, 0, 0, 0, 2, 7);
        assert_eq!(record.pid, 7);
        assert_eq!(record.parent, 1);
        assert_eq!(record.thread_id, 7, "one task, one thread");
        assert_eq!(record.reserved, 0);
    }

    /// A fault record carries whether a program's handler took it, as a
    /// number a caller can branch on.
    #[test]
    fn a_fault_record_says_who_took_it() {
        assert_eq!(FAULT_RECORD_SIZE, 56);
        let kernel = FaultRecord::new(3, 14, 0x1000, 0x2000, 0x3000, false);
        assert_eq!(kernel.handled_by_program, 0);
        let program = FaultRecord::new(3, 14, 0x1000, 0x2000, 0x3000, true);
        assert_eq!(program.handled_by_program, 1);
        assert_eq!(program.address, 0x1000);
    }
}
