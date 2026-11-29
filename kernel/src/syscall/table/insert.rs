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
        let index = self.insert(descriptor)?;
        self.descriptor_rights[index] = rights;
        Ok(index)
    }

    pub(crate) fn insert(&mut self, descriptor: Descriptor) -> Result<usize> {
        // Read before the slot takes ownership: the mask is the variant's
        // meaning, and the variant is moved into the table below.
        let mask = default_rights(&descriptor);
        for (index, slot) in self.descriptors.iter_mut().enumerate() {
            if slot.is_none() {
                *slot = Some(descriptor);
                // A fresh descriptor starts with no flags.  The cell may hold
                // a previous occupant's byte, and a new handle that inherited
                // one would be a descriptor closed on an exec it never asked
                // to be.
                self.descriptor_flags[index] = 0;
                // The mask the variant's own meaning gives it: a file's from
                // the open's flags, a service's read, and everything else the
                // full set, because a variant with no narrower meaning hands
                // the holder what it always could do.
                self.descriptor_rights[index] = mask;
                return Ok(index);
            }
        }
        Err(Error::OutOfMemory)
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
