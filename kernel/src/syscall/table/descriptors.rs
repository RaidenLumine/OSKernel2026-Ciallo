//! kernel/src/syscall/table/descriptors.rs
//!
//! Closing, duplicating, and describing a descriptor.
//!
//! One `impl SyscallTable` block of several: Rust lets a type's inherent
//! methods be spread across a module tree, and this file is the slice a
//! reader opens when that is what they came for.  It sees the table's
//! private fields because a child module may reach its parent's items.

use super::*;

impl SyscallTable {
    /// Close a descriptor, returning its slot to the table.
    ///
    /// Refused for a descriptor another process opened: a `Close` a program did
    /// not own would end a reader's wait in a process it never touched, which
    /// is the same cross-process reach a bad pointer would give it.
    pub fn close_for(&mut self, descriptor: usize, caller: Option<u32>) -> Result<()> {
        self.check_owner(descriptor, caller)?;
        let slot = self
            .descriptors
            .get_mut(descriptor)
            .ok_or(Error::InvalidArgument)?;
        let taken = slot.take().map(|_| ()).ok_or(Error::InvalidArgument);
        // The flags are the descriptor's, so closing it clears them.  A slot
        // that kept them would hand the next occupant an `FD_CLOEXEC` nobody
        // set, which `insert` also guards against and this makes redundant
        // rather than merely unlikely.
        self.descriptor_flags[descriptor] = 0;
        // The rights go with the slot, for the reason the flags do: a number
        // a later open reuses must not arrive carrying a stranger's mask.
        self.descriptor_rights[descriptor] = 0;
        taken
    }

    /// Close a descriptor with no ownership check.
    ///
    /// The kernel's own release paths, which already know whose slot they are
    /// taking: `release_owned` walks by owner and the pipe's error path closes
    /// a descriptor it just made.
    pub fn close(&mut self, descriptor: usize) -> Result<()> {
        self.close_for(descriptor, None)
    }

    /// The number of descriptors in use, for a boot line that reports it.
    pub fn open_descriptors(&self) -> usize {
        self.descriptors
            .iter()
            .filter(|slot| slot.is_some())
            .count()
    }

    /// Close every descriptor owned by `owner` that carries `FD_CLOEXEC`, and
    /// answer how many went.
    ///
    /// `exec`'s operation, and the whole point of the flag: a descriptor a
    /// program marked close-on-exec does not survive the image that replaces
    /// it. It is a **close**, not a hide, so a pipe's end count drops and a
    /// reader on the other side sees end-of-file, which is what a descriptor
    /// that is gone means.
    ///
    /// A build that never closed one would make `FD_CLOEXEC` a bit nothing acts
    /// on, which is the state `F_SETFD` used to refuse to enter.  This is that
    /// refusal's replacement: the bit is accepted *because* something closes
    /// it.
    pub fn close_on_exec(&mut self, owner: u32) -> usize {
        let mut closed = 0;
        for index in 0..MAX_DESCRIPTORS {
            if self.descriptor_flags[index] & fs_abi::FD_CLOEXEC as u8 == 0 {
                continue;
            }
            if self.descriptors[index].is_none() || self.owner_of(index) != Some(owner) {
                continue;
            }
            self.descriptors[index] = None;
            self.descriptor_flags[index] = 0;
            closed += 1;
        }
        closed
    }

    /// Duplicate a descriptor into the lowest free slot, and answer its number.
    ///
    /// `Dup`'s whole operation.  The caller keeps the original; the table gains
    /// a second handle on the same thing, which for a file is the same node at
    /// the same offset and for a pipe is the same end with its count raised.
    /// That is the difference the descriptor's own copy already carries,
    /// because a duplicate and a `fork`'s inherited copy are the same operation
    /// on the table and only the owner differs.
    ///
    /// The owner is the caller's, not the original's: a descriptor a process
    /// duplicates is that process's, and a table that kept the original's owner
    /// would hand the copy to a process that no longer exists.
    pub fn duplicate_for(&mut self, descriptor: usize, caller: Option<u32>) -> Result<usize> {
        self.check_owner(descriptor, caller)?;
        let source = self
            .descriptors
            .get(descriptor)
            .and_then(|slot| slot.as_ref())
            .ok_or(Error::InvalidArgument)?;
        let owner = caller.unwrap_or(crate::programs::BOOT_PROCESS);
        let copy = source.for_owner(owner);
        // The mask travels with the copy.  `insert` derives a mask from the
        // variant, which for a narrowed handle is the **wider** one it was
        // narrowed from: a `Dup` of a read-only view would hand back the
        // writable right it was granted away from, measured by
        // `a_duplicate_copies_the_mask` failing with 3 where it wanted 1.
        let mask = self.descriptor_rights[descriptor];
        self.insert_with_rights(copy, mask)
    }

    /// Duplicate a descriptor **onto** a number the caller names.
    ///
    /// `Dup2`'s whole operation, and its two departures from
    /// [`Self::duplicate_for`] are the operation rather than convenience: the
    /// target's number is the caller's choice, and if the target already names
    /// an open descriptor that descriptor is closed first -- the sequence a
    /// caller relies on to put a file on standard output without a moment in
    /// which the number is free for another thread to take.
    ///
    /// A target equal to the source is **not** an error and changes nothing:
    /// the ABI's answer is the same number, and a caller that used `Dup2` as a
    /// checked "is this descriptor mine" gets its answer without losing the
    /// descriptor it asked about.
    pub fn duplicate_onto_for(
        &mut self,
        descriptor: usize,
        target: usize,
        caller: Option<u32>,
    ) -> Result<usize> {
        self.check_owner(descriptor, caller)?;
        if target >= MAX_DESCRIPTORS {
            return Err(Error::InvalidArgument);
        }
        if target == descriptor {
            return Ok(target);
        }
        // The target is replaced, so it has to be the caller's own.  Not
        // `check_owner`'s answer, which admits an ancestor's number: a child
        // may read through what its parent opened, and that is no right to
        // close it under the parent and leave its own copy in the slot.
        if let Some(caller) = caller
            && self.owner_of(target).is_some_and(|owner| owner != caller)
        {
            return Err(Error::InvalidArgument);
        }
        // Close what the target holds before the copy is made, so a table with
        // no free slot still succeeds: the slot the target occupied is the one
        // the copy goes into, which is what makes `Dup2` usable when the table
        // is full.
        self.descriptors[target] = None;
        self.descriptor_flags[target] = 0;
        let source = self
            .descriptors
            .get(descriptor)
            .and_then(|slot| slot.as_ref())
            .ok_or(Error::InvalidArgument)?;
        let owner = caller.unwrap_or(crate::programs::BOOT_PROCESS);
        self.descriptors[target] = Some(source.for_owner(owner));
        // The copy carries the flags it was duplicated from: a caller that
        // marked a descriptor close-on-exec and then duplicated it to hand it
        // to a child's exec has marked both, which is what one handle means in
        // two slots.
        self.descriptor_flags[target] = self.descriptor_flags[descriptor];
        // A duplicate is a copy and never a grant: it carries the mask it was
        // duplicated from, which is what one handle in two slots means.
        self.descriptor_rights[target] = self.descriptor_rights[descriptor];
        Ok(target)
    }

    /// Duplicate a descriptor onto the lowest free number **at or above**
    /// `floor`.
    ///
    /// `F_DUPFD`'s operation, and the one place it differs from
    /// [`Self::duplicate_for`] is the floor: a caller that asks for the copy to
    /// be at least seven gets seven or more and never below, which is how a
    /// program reserves the low numbers for the standard streams it is about to
    /// place.
    ///
    /// A floor past the table is refused rather than clamped: a copy above the
    /// last slot does not exist, and answering a lower number instead would
    /// hand back a descriptor the caller did not ask for.
    pub fn duplicate_from_for(
        &mut self,
        descriptor: usize,
        floor: usize,
        caller: Option<u32>,
    ) -> Result<usize> {
        self.check_owner(descriptor, caller)?;
        if floor >= MAX_DESCRIPTORS {
            return Err(Error::InvalidArgument);
        }
        let source = self
            .descriptors
            .get(descriptor)
            .and_then(|slot| slot.as_ref())
            .ok_or(Error::InvalidArgument)?;
        let owner = caller.unwrap_or(crate::programs::BOOT_PROCESS);
        let copy = source.for_owner(owner);
        for (index, slot) in self.descriptors.iter_mut().enumerate().skip(floor) {
            if slot.is_none() {
                *slot = Some(copy);
                return Ok(index);
            }
        }
        Err(Error::OutOfMemory)
    }

    /// Whether a descriptor names an open file, and if so the node.
    ///
    /// The per-descriptor `fcntl` commands need the node and not only the
    /// rights: `F_GETFL` reads the node's non-blocking flag and
    /// `F_GETPIPE_SZ` its capacity, and neither is the descriptor's.  The
    /// binding that reaches the node lives here rather than in the handler so
    /// the handler names what it wants instead of reaching into a variant.
    pub(super) fn file_node(
        &self,
        descriptor: usize,
        caller: Option<u32>,
    ) -> Result<&Arc<dyn fs::VNode>> {
        self.check_owner(descriptor, caller)?;
        let slot = self
            .descriptors
            .get(descriptor)
            .ok_or(Error::InvalidArgument)?
            .as_ref()
            .ok_or(Error::InvalidArgument)?;
        let Descriptor::File { node, .. } = slot else {
            return Err(Error::InvalidArgument);
        };
        Ok(node)
    }
}
