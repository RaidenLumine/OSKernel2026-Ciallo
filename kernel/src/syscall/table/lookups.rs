//! kernel/src/syscall/table/lookups.rs
//!
//! Reading an object back out of the table.
//!
//! One `impl SyscallTable` block of several: Rust lets a type's inherent
//! methods be spread across a module tree, and this file is the slice a
//! reader opens when that is what they came for.  It sees the table's
//! private fields because a child module may reach its parent's items.

use super::*;

impl SyscallTable {
    /// The port a bound DCCP descriptor names.
    pub(crate) fn dccp_bound_port(&self, descriptor: usize, caller: Option<u32>) -> Option<u16> {
        let descriptor = self.slot_of(descriptor, caller).ok()?;
        match self.descriptors.get(descriptor)? {
            Some(Descriptor::DccpBound { port, .. }) => Some(*port),
            _ => None,
        }
    }

    /// The port a DCCP listener descriptor names.
    pub(crate) fn dccp_listener_port(&self, descriptor: usize, caller: Option<u32>) -> Option<u16> {
        let descriptor = self.slot_of(descriptor, caller).ok()?;
        match self.descriptors.get(descriptor)? {
            Some(Descriptor::DccpListener { port, .. }) => Some(*port),
            _ => None,
        }
    }

    /// The connection id a DCCP connection descriptor names.
    pub(crate) fn dccp_connection(&self, descriptor: usize, caller: Option<u32>) -> Option<usize> {
        let descriptor = self.slot_of(descriptor, caller).ok()?;
        match self.descriptors.get(descriptor)? {
            Some(Descriptor::DccpConnection { connection, .. }) => Some(*connection),
            _ => None,
        }
    }

    /// The raw socket a descriptor names, cloned, if it names one and the
    /// caller owns it.
    pub(crate) fn raw_socket(
        &self,
        descriptor: usize,
        caller: Option<u32>,
    ) -> Option<Arc<crate::net::RawSocket>> {
        let descriptor = self.slot_of(descriptor, caller).ok()?;
        match self.descriptors.get(descriptor)? {
            Some(Descriptor::Raw { socket, .. }) => Some(Arc::clone(socket)),
            _ => None,
        }
    }

    /// The halves of the local end a descriptor names, cloned.
    ///
    /// A clone, for the same reason [`Self::pipe_end`] is one: a borrow held
    /// across a read or a write would hold the registry's lock for a call that
    /// may park.  Each cloned half raises its pipe's handle count, so the pipe
    /// stays alive while the caller works and its own drop takes the count
    /// back.
    pub(crate) fn local_halves(
        &self,
        descriptor: usize,
        caller: Option<u32>,
    ) -> Option<crate::local::Halves> {
        let descriptor = self.slot_of(descriptor, caller).ok()?;
        match self.descriptors.get(descriptor)? {
            Some(Descriptor::Local { halves, .. }) => Some(halves.clone()),
            _ => None,
        }
    }

    /// The name a listener's descriptor carries, for the accept called on it
    /// and for the release its exit performs.
    pub(crate) fn local_name(
        &self,
        descriptor: usize,
        caller: Option<u32>,
    ) -> Option<alloc::string::String> {
        let descriptor = self.slot_of(descriptor, caller).ok()?;
        match self.descriptors.get(descriptor)? {
            Some(Descriptor::LocalListener { name, .. }) => Some(name.clone()),
            _ => None,
        }
    }

    /// Every name the process `owner` holds a listener for, for its exit's
    /// release.
    pub(crate) fn local_names_of(&self, owner: u32) -> alloc::vec::Vec<alloc::string::String> {
        self.descriptors
            .iter()
            .filter_map(|slot| match slot {
                Some(Descriptor::LocalListener { name, owner: held }) if *held == owner => {
                    Some(name.clone())
                }
                _ => None,
            })
            .collect()
    }

    /// The pipe end a descriptor names, cloned, if it names one.
    ///
    /// A clone, because the table owns its entries and a caller that borrowed
    /// one would hold the registry's lock across a call that may block.  The
    /// `Arc` inside is what makes the clone cheap and what keeps the pipe
    /// alive while the caller works.
    pub(crate) fn pipe_end(&self, descriptor: usize, caller: Option<u32>) -> Option<pipe::End> {
        let descriptor = self.slot_of(descriptor, caller).ok()?;
        match self.descriptors.get(descriptor)? {
            Some(Descriptor::Pipe { end, .. }) => Some(end.clone()),
            _ => None,
        }
    }

    /// The datagram socket a descriptor names, cloned, if it names one and
    /// the caller owns it.
    ///
    /// A clone, for the same reason [`Self::pipe_end`] is: the table owns its
    /// entries, and a caller that borrowed one would hold the registry's
    /// lock across a call that may block.  The `Arc` inside is what makes the
    /// clone cheap and what keeps the socket's port routable while the
    /// caller works.
    pub(crate) fn udp_socket(
        &self,
        descriptor: usize,
        caller: Option<u32>,
    ) -> Option<Arc<crate::net::UdpSocket>> {
        let descriptor = self.slot_of(descriptor, caller).ok()?;
        match self.descriptors.get(descriptor)? {
            Some(Descriptor::UdpSocket { socket, .. }) => Some(Arc::clone(socket)),
            _ => None,
        }
    }

    /// The listener a descriptor names, if it names one and the caller owns
    /// it.
    pub(crate) fn tcp_listener(&self, descriptor: usize, caller: Option<u32>) -> Option<usize> {
        let descriptor = self.slot_of(descriptor, caller).ok()?;
        match self.descriptors.get(descriptor)? {
            Some(Descriptor::TcpListener { listener, .. }) => Some(*listener),
            _ => None,
        }
    }

    /// The stream a descriptor names, if it names one and the caller owns
    /// it.
    pub(crate) fn tcp_stream(&self, descriptor: usize, caller: Option<u32>) -> Option<usize> {
        let descriptor = self.slot_of(descriptor, caller).ok()?;
        match self.descriptors.get(descriptor)? {
            Some(Descriptor::TcpStream { stream, .. }) => Some(*stream),
            _ => None,
        }
    }
}
