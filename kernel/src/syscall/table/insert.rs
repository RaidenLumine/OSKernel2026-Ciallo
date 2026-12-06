//! kernel/src/syscall/table/insert.rs
//!
//! Putting a new object into the table.
//!
//! One `impl SyscallTable` block of several: Rust lets a type's inherent
//! methods be spread across a module tree, and this file is the slice a
//! reader opens when that is what they came for.  It sees the table's
//! private fields because a child module may reach its parent's items.

use super::*;

impl SyscallTable {
    /// Install a descriptor with an explicit mask, `ReceiveHandle`'s door.
    ///
    /// The mask is the donor's grant rather than the variant's default, which
    /// is why this exists beside [`Self::insert`]: everything else in the
    /// table derives its rights from what the object is, and a moved handle
    /// carries what the move was allowed to carry.
    pub(crate) fn insert_with_rights(
        &mut self,
        descriptor: Descriptor,
        rights: u32,
    ) -> Result<usize> {
        let owner = handle_owner(&descriptor);
        let caller = (owner != crate::programs::BOOT_PROCESS).then_some(owner);
        let number = self.insert(descriptor)?;
        // `insert` answers a number, and the rights sit beside a slot.  A
        // process whose table has diverged from the pool has a number that is
        // not its slot, so writing the grant beside the number would give it
        // to whichever descriptor happens to hold that slot.
        let slot = self.slot_of(number, caller)?;
        self.descriptor_rights[slot] = rights;
        Ok(number)
    }

    pub(crate) fn insert(&mut self, descriptor: Descriptor) -> Result<usize> {
        // Read before the slot takes ownership: the mask and the owner are
        // the variant's meaning, and the variant moves into the table below.
        let mask = default_rights(&descriptor);
        let owner = handle_owner(&descriptor);
        let caller = (owner != crate::programs::BOOT_PROCESS).then_some(owner);
        let (number, slot) = self.reserve(caller)?;
        self.descriptors[slot] = Some(descriptor);
        // A fresh descriptor starts with no flags.  The cell may hold a
        // previous occupant's byte, and a new handle that inherited one would
        // be a descriptor closed on an exec it never asked to be.
        self.descriptor_flags[slot] = 0;
        self.descriptor_rights[slot] = mask;
        Ok(number)
    }

    /// Register one end of a pipe and answer its descriptor.
    ///
    /// The same table, the same first-free-slot rule, one numbering: a pipe
    /// end a caller holds by descriptor 3 and a file a caller holds by
    /// descriptor 3 cannot both exist, which is the whole property two tables
    /// could not give.
    pub(crate) fn insert_pipe(&mut self, end: pipe::End, owner: u32) -> Result<usize> {
        self.insert(Descriptor::Pipe { end, owner })
    }

    /// Register a bound datagram socket and answer its descriptor.
    ///
    /// The same table, the same first-free-slot rule, one numbering: a
    /// socket a caller holds by descriptor 3 and a file a caller holds by
    /// descriptor 3 cannot both exist, which is the property that makes a
    /// descriptor a descriptor.
    pub(crate) fn insert_udp_socket(
        &mut self,
        socket: Arc<crate::net::UdpSocket>,
        owner: u32,
    ) -> Result<usize> {
        self.insert(Descriptor::UdpSocket { socket, owner })
    }

    /// Register a listening port and answer its descriptor.
    ///
    /// The same table, the same first-free-slot rule: a listener a caller
    /// holds by descriptor 3 and a file a caller holds by descriptor 3
    /// cannot both exist.
    pub(crate) fn insert_tcp_listener(&mut self, listener: usize, owner: u32) -> Result<usize> {
        self.insert(Descriptor::TcpListener { listener, owner })
    }

    /// Register one end of a stream and answer its descriptor.
    pub(crate) fn insert_tcp_stream(&mut self, stream: usize, owner: u32) -> Result<usize> {
        self.insert(Descriptor::TcpStream { stream, owner })
    }

    /// Register one end of a local connection and answer its descriptor.
    pub(crate) fn insert_local(
        &mut self,
        halves: crate::local::Halves,
        owner: u32,
    ) -> Result<usize> {
        self.insert(Descriptor::Local { halves, owner })
    }

    /// Register a raw socket and answer its descriptor.
    pub(crate) fn insert_raw(
        &mut self,
        socket: Arc<crate::net::RawSocket>,
        owner: u32,
    ) -> Result<usize> {
        self.insert(Descriptor::Raw { socket, owner })
    }

    /// Insert a bound DCCP port, answering its descriptor.
    pub(crate) fn insert_dccp_bound(&mut self, port: u16, owner: u32) -> Result<usize> {
        self.insert(Descriptor::DccpBound { port, owner })
    }

    /// Insert a DCCP listening port, answering its descriptor.
    pub(crate) fn insert_dccp_listener(
        &mut self,
        port: u16,
        listener: usize,
        owner: u32,
    ) -> Result<usize> {
        self.insert(Descriptor::DccpListener {
            port,
            listener,
            owner,
        })
    }

    /// Insert one end of a DCCP connection, answering its descriptor.
    pub(crate) fn insert_dccp_connection(
        &mut self,
        connection: usize,
        owner: u32,
    ) -> Result<usize> {
        self.insert(Descriptor::DccpConnection { connection, owner })
    }

    /// Register a bound name and answer the descriptor an accept is called on.
    pub(crate) fn insert_local_listener(
        &mut self,
        name: alloc::string::String,
        owner: u32,
    ) -> Result<usize> {
        self.insert(Descriptor::LocalListener { name, owner })
    }
}

/// The process a new handle belongs to, read before the handle is moved in.
fn handle_owner(descriptor: &Descriptor) -> u32 {
    match descriptor {
        Descriptor::File { owner, .. }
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
        | Descriptor::Service { owner, .. } => *owner,
    }
}
