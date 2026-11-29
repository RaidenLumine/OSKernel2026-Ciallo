//! kernel/src/syscall/table/ownership.rs
//!
//! Who owns a descriptor, and how ownership moves.
//!
//! One `impl SyscallTable` block of several: Rust lets a type's inherent
//! methods be spread across a module tree, and this file is the slice a
//! reader opens when that is what they came for.  It sees the table's
//! private fields because a child module may reach its parent's items.

use super::*;

impl SyscallTable {
    /// The process that holds a descriptor, if one does.
    pub(crate) fn owner_of(&self, descriptor: usize) -> Option<u32> {
        match self.descriptors.get(descriptor)? {
            Some(Descriptor::File { owner, .. })
            | Some(Descriptor::Pipe { owner, .. })
            | Some(Descriptor::UdpSocket { owner, .. })
            | Some(Descriptor::TcpListener { owner, .. })
            | Some(Descriptor::TcpStream { owner, .. })
            | Some(Descriptor::Local { owner, .. })
            | Some(Descriptor::Event { owner, .. })
            | Some(Descriptor::Timer { owner, .. })
            | Some(Descriptor::Signal { owner, .. })
            | Some(Descriptor::Epoll { owner, .. })
            | Some(Descriptor::Mq { owner, .. })
            | Some(Descriptor::LocalListener { owner, .. })
            | Some(Descriptor::Raw { owner, .. })
            | Some(Descriptor::DccpBound { owner, .. })
            | Some(Descriptor::DccpListener { owner, .. })
            | Some(Descriptor::DccpConnection { owner, .. })
            | Some(Descriptor::Service { owner, .. }) => Some(*owner),
            None => None,
        }
    }

    /// Whether `caller` may use `descriptor`, or the error to answer with.
    ///
    /// A descriptor belongs to the process that opened it, so another process
    /// naming it is naming something that is not its own.  The answer is
    /// `InvalidArgument` rather than `PermissionDenied`: the number is not a
    /// **descriptor** to this caller at all, and the difference matters, a
    /// caller told "denied" learns that the slot exists and can probe for
    /// which numbers are in use.
    ///
    /// A caller with no pid is the kernel's own, which is allowed: the boot
    /// reads a file through the table before any program exists.
    pub(super) fn check_owner(&self, descriptor: usize, caller: Option<u32>) -> Result<()> {
        let Some(caller) = caller else {
            return Ok(());
        };
        match self.owner_of(descriptor) {
            Some(owner) if owner == caller => Ok(()),
            // A **child** may name a descriptor its ancestor opened, by the
            // number the ancestor held.  `fork` copies the descriptor so the
            // reference counts are right, and copies it into a free slot, so
            // the copy is not at the number the parent had: without this the
            // child would hold a descriptor it could not name, which is what a
            // boot measured before this was added.
            Some(owner) if crate::scheduler::is_ancestor_of(owner, caller) => Ok(()),
            _ => Err(Error::InvalidArgument),
        }
    }

    /// Copy every descriptor `parent` holds to `child`, answering how many.
    ///
    /// `fork`'s inheritance: a child starts with its parent's open
    /// descriptors, owned by the child, so closing or reading them is the
    /// child's own business and the parent's slots are untouched.  A pipe's
    /// count rises with each end copied, because the child holds a handle the
    /// pipe must wait for.
    ///
    /// Answers the count so the boot can report it; `0` for a parent with
    /// nothing open.
    pub(crate) fn inherit(&mut self, parent: u32, child: u32) -> usize {
        // Collected first: `insert` borrows the array mutably while the
        // sources are read from it.
        let mut inherited = alloc::vec::Vec::new();
        for (index, slot) in self.descriptors.iter().enumerate() {
            if let Some(descriptor) = slot
                && let Descriptor::File { owner, .. }
                | Descriptor::Pipe { owner, .. }
                | Descriptor::UdpSocket { owner, .. }
                | Descriptor::TcpListener { owner, .. }
                | Descriptor::TcpStream { owner, .. }
                | Descriptor::Local { owner, .. }
                | Descriptor::LocalListener { owner, .. }
                | Descriptor::Event { owner, .. }
                | Descriptor::Timer { owner, .. }
                | Descriptor::Signal { owner, .. }
                | Descriptor::Epoll { owner, .. }
                | Descriptor::Mq { owner, .. }
                | Descriptor::Raw { owner, .. }
                | Descriptor::DccpBound { owner, .. }
                | Descriptor::DccpListener { owner, .. }
                | Descriptor::DccpConnection { owner, .. }
                | Descriptor::Service { owner, .. } = descriptor
                && *owner == parent
            {
                // The mask travels with the copy, for `duplicate_for`'s
                // reason: `insert` would derive the wider default from the
                // variant and hand a child a right its parent had been
                // granted away from.
                inherited.push((
                    index,
                    descriptor.for_owner(child),
                    self.descriptor_rights[index],
                ));
            }
        }
        let mut copied = 0;
        for (_, descriptor, mask) in inherited {
            if self.insert_with_rights(descriptor, mask).is_ok() {
                copied += 1;
            } else {
                // The table is full.  What was copied stays and the count says
                // how much: a `fork` that half-succeeded is a state a program
                // can observe, and it is better reported than hidden.
                break;
            }
        }
        copied
    }

    /// Take a descriptor **out** of the table, owner-checked, answering it.
    ///
    /// A transfer's half: the donor's slot goes when the send answers, which
    /// is what makes the send a move, and the descriptor that comes back is
    /// still the donor's until the receiver's install re-owns it.  A number
    /// the caller does not own is `InvalidArgument`, the same reading the
    /// owner check everywhere else keeps: the slot is not a descriptor to
    /// this caller at all, and saying so names nothing about which numbers
    /// are in use.
    #[cfg(target_os = "none")]
    #[cfg(target_os = "none")]
    pub(crate) fn take_owned(
        &mut self,
        descriptor: usize,
        caller: Option<u32>,
    ) -> Result<Descriptor> {
        if self.check_owner(descriptor, caller).is_err() {
            return Err(Error::InvalidArgument);
        }
        self.descriptors
            .get_mut(descriptor)
            .ok_or(Error::InvalidArgument)?
            .take()
            .ok_or(Error::InvalidArgument)
    }

    /// Release everything `owner` still holds, answering how many were closed.
    ///
    /// The exit path's release.  A process that exits without closing what it
    /// opened would otherwise leave its ends in the table for ever: a pipe's
    /// write end would keep a reader waiting for a writer that had ceased to
    /// exist, and the slot would be unreachable, a descriptor number a program
    /// could name only after it had gone.
    ///
    /// Dropping a `Descriptor` is the whole close: a pipe `End`'s drop moves
    /// the pipe's count, which is what turns a reader's "no bytes yet" into
    /// end-of-file.  So this is the same release a `Close` makes, done for
    /// every slot the process owned.
    ///
    /// Answers the count rather than nothing so the caller can report it: a
    /// boot line saying how many a process's exit released is what makes the
    /// release observable rather than assumed.
    pub(crate) fn release_owned(&mut self, owner: u32) -> usize {
        // Every name this process was listening on, taken before the slots go:
        // the name is `crate::local`'s state and not the table's, and a
        // listener's descriptor dropped without it would hold a name nothing
        // could bind again.  Collected first because the release reads the
        // slot while the loop below takes it.
        let names = self.local_names_of(owner);
        let mut released = 0;
        for slot in &mut self.descriptors {
            let owned = match slot {
                Some(Descriptor::File { owner: held, .. })
                | Some(Descriptor::Pipe { owner: held, .. })
                | Some(Descriptor::UdpSocket { owner: held, .. })
                | Some(Descriptor::TcpListener { owner: held, .. })
                | Some(Descriptor::TcpStream { owner: held, .. })
                | Some(Descriptor::Local { owner: held, .. })
                | Some(Descriptor::LocalListener { owner: held, .. })
                | Some(Descriptor::Event { owner: held, .. })
                | Some(Descriptor::Timer { owner: held, .. })
                | Some(Descriptor::Signal { owner: held, .. })
                | Some(Descriptor::Epoll { owner: held, .. })
                | Some(Descriptor::Mq { owner: held, .. })
                | Some(Descriptor::Raw { owner: held, .. })
                | Some(Descriptor::DccpBound { owner: held, .. })
                | Some(Descriptor::DccpListener { owner: held, .. })
                | Some(Descriptor::DccpConnection { owner: held, .. })
                | Some(Descriptor::Service { owner: held, .. }) => *held == owner,
                None => false,
            };
            if owned {
                slot.take();
                released += 1;
            }
        }
        for name in names {
            crate::local::release(name.as_bytes());
        }
        released
    }
}
