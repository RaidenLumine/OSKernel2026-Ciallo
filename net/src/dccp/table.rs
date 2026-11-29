//! net/src/dccp/table.rs
//!
//! The connections and listeners one machine holds.

use super::*;
use crate::address::Address;
use abi::Error;
use abi::Result;
use alloc::vec::Vec;

/// How many connections one machine holds.
///
/// Bounded because each one is an inbox and a pair of sequence numbers, which
/// is memory a peer's traffic fills.
pub const CONNECTION_LIMIT: usize = 64;

/// How many listeners one machine holds.
pub const LISTENER_LIMIT: usize = 16;

/// How many Requests one listener queues before it refuses.
///
/// A Request is a connection waiting for an accept, and a listener that was not
/// accepting would otherwise make the kernel hold every Request that arrived.
pub const BACKLOG: usize = 8;

/// One listening port, and the Requests waiting at it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listener {
    /// The port this listener answers on.
    pub port: u16,
    /// The service code it accepts, or `None` for any.
    ///
    /// A service code is what a Request names, and a listener that named one
    /// refuses a Request for another: that is the field's purpose, and ignoring
    /// it would make two services on one port one service.
    pub service_code: Option<u32>,
    /// The Requests waiting to be accepted, oldest first.
    pub waiting: Vec<PendingRequest>,
}

/// A Request a listener has answered and not yet been accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRequest {
    /// The connection this Request opened, in `Responseed` state.
    pub connection: Connection,
}

/// The connections and listeners one machine holds.
///
/// A value, like every other table in this crate: the kernel holds it behind
/// its own lock and this module does arithmetic over it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Table {
    connections: Vec<Connection>,
    listeners: Vec<Listener>,
    /// The next connection id, never reused.
    next_id: usize,
}

impl Table {
    /// An empty table.
    pub const fn new() -> Self {
        Self {
            connections: Vec::new(),
            listeners: Vec::new(),
            next_id: 1,
        }
    }

    /// Bind a port for listening, answering the listener's id.
    ///
    /// `AlreadyExists` when the port is taken, for the reason a datagram bind
    /// refuses: a listening port has one owner.  The DCCP port space is its
    /// own, so a DCCP listener on a port a UDP socket holds is not a conflict:
    /// the two are demultiplexed by the IP header's protocol number.
    pub fn listen(&mut self, port: u16, service_code: Option<u32>) -> Result<usize> {
        if self.listeners.len() >= LISTENER_LIMIT {
            return Err(Error::Busy);
        }
        if self.listeners.iter().any(|listener| listener.port == port) {
            return Err(Error::AlreadyExists);
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        self.listeners.push(Listener {
            port,
            service_code,
            waiting: Vec::new(),
        });
        Ok(id)
    }

    /// The listener bound to `port`, if one is.
    pub fn listener(&self, port: u16) -> Option<&Listener> {
        self.listeners.iter().find(|listener| listener.port == port)
    }

    /// Whether a port has a listener.
    pub fn is_listening(&self, port: u16) -> bool {
        self.listener(port).is_some()
    }

    /// Release a listening port.
    pub fn unlisten(&mut self, port: u16) -> bool {
        let before = self.listeners.len();
        self.listeners.retain(|listener| listener.port != port);
        self.listeners.len() != before
    }

    /// Start a connection, answering its id.
    ///
    /// `first_sequence` is the caller's: [RFC 4340] wants it unpredictable and
    /// the generator is the boot's, so a transport that made one would be a
    /// transport deciding a security parameter.
    pub fn connect(
        &mut self,
        local_port: u16,
        peer: Address,
        peer_port: u16,
        service_code: u32,
        first_sequence: u64,
    ) -> Result<usize> {
        if self.connections.len() >= CONNECTION_LIMIT {
            return Err(Error::Busy);
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let mut connection =
            Connection::connecting(local_port, peer, peer_port, service_code, first_sequence);
        connection.id = id;
        self.connections.push(connection);
        Ok(id)
    }

    /// One connection, by id.
    pub fn connection(&self, id: usize) -> Option<&Connection> {
        self.connections
            .iter()
            .find(|connection| connection.id == id)
    }

    /// One connection mutably, by id.
    ///
    /// By the id the connection was given, which is stored: a position would
    /// shift when an earlier connection was pruned, and an id that moved would
    /// name the next connection.
    pub fn connection_mut(&mut self, id: usize) -> Option<&mut Connection> {
        self.connections
            .iter_mut()
            .find(|connection| connection.id == id)
    }

    /// The connection a segment belongs to: its four-tuple.
    pub fn find(&self, local_port: u16, peer: Address, peer_port: u16) -> Option<&Connection> {
        self.connections.iter().find(|connection| {
            connection.local_port() == local_port && connection.peer() == (peer, peer_port)
        })
    }

    /// The connection a segment belongs to, mutably.
    pub fn find_mut(
        &mut self,
        local_port: u16,
        peer: Address,
        peer_port: u16,
    ) -> Option<&mut Connection> {
        self.connections.iter_mut().find(|connection| {
            connection.local_port() == local_port && connection.peer() == (peer, peer_port)
        })
    }

    /// Take the next Request waiting at `port`, answering the connection id it
    /// became.
    ///
    /// `Ok(None)` is nothing waiting, which a caller parks on.  The connection
    /// is pushed into the table first and its id answered, so the accept's
    /// caller holds the same kind of handle every other connection has.
    pub fn accept(&mut self, port: u16) -> Result<Option<usize>> {
        let Some(index) = self
            .listeners
            .iter()
            .position(|listener| listener.port == port)
        else {
            return Err(Error::NotFound);
        };
        if self.connections.len() >= CONNECTION_LIMIT {
            return Err(Error::Busy);
        }
        let Some(pending) = self.listeners[index].waiting.first().cloned() else {
            return Ok(None);
        };
        self.listeners[index].waiting.remove(0);
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let mut connection = pending.connection;
        connection.id = id;
        self.connections.push(connection);
        Ok(Some(id))
    }

    /// Whether a Request is waiting at `port`.
    pub fn has_pending(&self, port: u16) -> bool {
        self.listener(port)
            .is_some_and(|listener| !listener.waiting.is_empty())
    }

    /// Hand one arriving segment to the table, answering what to reply with.
    ///
    /// The three destinations, in the order they are decided: an existing
    /// connection's segment goes to it; a Request for a listening port makes a
    /// new pending connection and is answered with a Response; and anything
    /// else is a packet for a port this machine does not answer on, which is
    /// what a Reset is for.
    ///
    /// `first_sequence` is this machine's own first number for the connection a
    /// Request creates, and it is a parameter for the reason
    /// [`Table::connect`]'s is.
    pub fn receive(
        &mut self,
        segment: &Segment,
        data: &[u8],
        peer: Address,
        first_sequence: u64,
    ) -> Reply {
        if let Some(connection) = self.find_mut(segment.destination_port, peer, segment.source_port)
        {
            return connection.receive(segment, data);
        }

        if segment.kind != PacketType::Request {
            return Reply::Reset(RESET_CODE_CONNECTION_REFUSED);
        }

        let Some(index) = self
            .listeners
            .iter()
            .position(|listener| listener.port == segment.destination_port)
        else {
            return Reply::Reset(RESET_CODE_CONNECTION_REFUSED);
        };
        // A listener naming a service code refuses a Request for another one:
        // two services on one port are two services only if the code tells
        // them apart.
        let requested = segment.service_code.unwrap_or(0);
        if let Some(required) = self.listeners[index].service_code
            && required != requested
        {
            return Reply::Reset(RESET_CODE_CONNECTION_REFUSED);
        }
        if self.listeners[index].waiting.len() >= BACKLOG {
            // A full backlog refuses rather than growing: the Request is a
            // connection waiting for an accept, and a listener not accepting
            // must not make the kernel hold every one that arrives.
            return Reply::Reset(RESET_CODE_CONNECTION_REFUSED);
        }
        let connection = Connection::accepted(
            segment.destination_port,
            peer,
            segment.source_port,
            requested,
            first_sequence,
            segment.sequence,
        );
        self.listeners[index]
            .waiting
            .push(PendingRequest { connection });
        Reply::Send(PacketType::Response)
    }

    /// How many connections and listeners are held.
    pub fn counts(&self) -> (usize, usize) {
        (self.connections.len(), self.listeners.len())
    }

    /// Drop the connections that are finished.
    ///
    /// A finished connection is one a reader has already been told about, and
    /// holding it would make the table's entries outlive the conversations they
    /// describe.  `TimeWait` is the exception: a closed four-tuple is held so a
    /// duplicate of its last packet is answered rather than refused.
    pub fn prune(&mut self) {
        self.connections
            .retain(|connection| connection.state() != State::Closed);
    }
}
