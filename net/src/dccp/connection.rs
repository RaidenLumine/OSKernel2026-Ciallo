//! net/src/dccp/connection.rs
//!
//! One DCCP connection: its state and the arithmetic that moves it.

use super::*;
use crate::address::Address;
use abi::Error;
use abi::Result;
use alloc::vec::Vec;

/// Why a sequence number is out of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SequenceError {
    /// Before the window's low edge: already received, or too old to tell.
    TooOld,
    /// Past the window's high edge: further ahead than the window allows.
    TooFar,
}

/// A connection's state ([RFC 4340] §8).
///
/// Nine states, and the two that matter to a reader are named by what they
/// wait for: `RequestSent` waits for a Response, `RespondSent` waits for the
/// Ack that opens the connection, and `Open` is the only state application data
/// crosses in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Nothing is open.
    Closed,
    /// Bound and waiting for a Request.
    Listen,
    /// A Request was sent; waiting for a Response.
    RequestSent,
    /// A Response was sent; waiting for the Ack.
    ResponseSent,
    /// A Response arrived and the Ack is owed; the peer may already be open.
    PartOpen,
    /// Data crosses.
    Open,
    /// A `CloseReq` arrived; the peer wants the connection gone.
    CloseReq,
    /// A `Close` was sent.
    Closing,
    /// Closed, and held so a duplicate of the last packet is answered rather
    /// than refused.
    TimeWait,
}

/// One connection: which stream it is, where it is, and the two sequence
/// numbers that bound each direction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    /// The id this connection was given in its table.
    ///
    /// Stored and not a position, because a connection is removed when it
    /// finishes: a position that shifted would make an id name the next
    /// connection, which is the defect the packet filter's rule ids had.
    pub(super) id: usize,
    /// This machine's port.
    local_port: u16,
    /// The peer's address and port.
    peer: Address,
    peer_port: u16,
    state: State,
    /// The service code the connection was opened with.
    service_code: u32,
    /// The next sequence number this side sends.
    next_sequence: u64,
    /// The highest sequence number this side has sent.
    greatest_sent: u64,
    /// The highest sequence number the peer has sent.
    greatest_received: u64,
    /// The window's low and high edges, as the peer acknowledged and as this
    /// side's own buffer allows.
    ///
    /// `None` before the peer's first sequence number is known, which is the
    /// state a client is in between its Request and the Response: there is no
    /// window to compare against, and a comparison against a made-up one
    /// refuses the packet that would have set it.
    window: Option<(u64, u64)>,
    /// Datagrams that have arrived and not been read, oldest first.
    inbox: Vec<Vec<u8>>,
    /// How many bytes the inbox holds, so the bound is bytes and not datagrams.
    held: usize,
    /// How many datagrams the inbox may hold.
    inbox_limit: usize,
    /// The largest datagram this connection accepts.
    max_datagram: usize,
}

impl Connection {
    /// A connection a client opened with a Request.
    ///
    /// The first sequence number is the caller's: [RFC 4340] §5.1 wants it
    /// unpredictable, and this module takes it rather than making one, because
    /// the generator belongs to the boot and not to a transport.
    pub fn connecting(
        local_port: u16,
        peer: Address,
        peer_port: u16,
        service_code: u32,
        first_sequence: u64,
    ) -> Self {
        // The window opens `WINDOW` ahead of the first number, which is what
        // the peer is allowed to send before an acknowledgement comes back.
        let first = first_sequence & SEQUENCE_MASK;
        // The window is **wide open** before the first Response arrives: a
        // client does not know the peer's initial sequence number until the
        // Response carries it, and a window that started at zero would refuse
        // every Response whose number was above the window's edge, which is
        // every real one.  The Response is what sets both edges.
        Self {
            id: 0,
            local_port,
            peer,
            peer_port,
            state: State::RequestSent,
            service_code,
            next_sequence: first.wrapping_add(1) & SEQUENCE_MASK,
            greatest_sent: first,
            greatest_received: 0,
            window: None,
            inbox: Vec::new(),
            held: 0,
            inbox_limit: INBOX_LIMIT,
            max_datagram: MAX_DATAGRAM,
        }
    }

    /// A connection a listener made when a Request arrived.
    pub fn accepted(
        local_port: u16,
        peer: Address,
        peer_port: u16,
        service_code: u32,
        first_sequence: u64,
        peer_sequence: u64,
    ) -> Self {
        let first = first_sequence & SEQUENCE_MASK;
        let peer_sequence = peer_sequence & SEQUENCE_MASK;
        Self {
            id: 0,
            local_port,
            peer,
            peer_port,
            state: State::ResponseSent,
            service_code,
            next_sequence: first.wrapping_add(1) & SEQUENCE_MASK,
            greatest_sent: first,
            greatest_received: peer_sequence,
            window: Some((
                peer_sequence,
                peer_sequence.wrapping_add(WINDOW) & SEQUENCE_MASK,
            )),
            inbox: Vec::new(),
            held: 0,
            inbox_limit: INBOX_LIMIT,
            max_datagram: MAX_DATAGRAM,
        }
    }

    /// The id this connection was given in its table.
    pub fn id(&self) -> usize {
        self.id
    }

    /// The state this connection is in.
    pub fn state(&self) -> State {
        self.state
    }

    /// This machine's port.
    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    /// The peer this connection is to.
    pub fn peer(&self) -> (Address, u16) {
        (self.peer, self.peer_port)
    }

    /// The service code the connection was opened with.
    pub fn service_code(&self) -> u32 {
        self.service_code
    }

    /// The sequence number the next send will use.
    pub fn next_sequence(&self) -> u64 {
        self.next_sequence
    }

    /// Whether application data crosses: only in [`State::Open`].
    pub fn is_open(&self) -> bool {
        self.state == State::Open
    }

    /// Whether the connection is finished, which a reader turns into end of
    /// file rather than a wait.
    pub fn is_finished(&self) -> bool {
        matches!(self.state, State::Closed | State::TimeWait)
    }

    /// How many datagrams are waiting to be read.
    pub fn inbox_len(&self) -> usize {
        self.inbox.len()
    }

    /// Take one datagram into `into`, answering how many bytes were written.
    ///
    /// `Ok(None)` is an empty inbox and a connection still open, which is a
    /// caller's signal to wait.  A datagram longer than `into` is refused with
    /// the datagram **kept**, the same rule every receive in this tree follows:
    /// a caller learns from the refusal to ask again with room, and a take that
    /// truncated would make the loss permanent.
    ///
    /// A finished connection with an empty inbox answers `Some(0)`, which is
    /// end of file: the difference between "nothing yet" and "nothing ever" is
    /// the one a reader's loop turns on.
    pub fn read(&mut self, into: &mut [u8]) -> Result<Option<usize>> {
        if let Some(datagram) = self.inbox.first() {
            if datagram.len() > into.len() {
                return Err(Error::InvalidArgument);
            }
            let count = datagram.len();
            into[..count].copy_from_slice(datagram);
            self.held -= count;
            self.inbox.remove(0);
            return Ok(Some(count));
        }
        if self.is_finished() {
            return Ok(Some(0));
        }
        Ok(None)
    }

    /// Send one datagram, answering the sequence number it went out with.
    ///
    /// Refused unless the connection is open and the datagram fits
    /// [`MAX_DATAGRAM`]: a datagram larger than the bound is one the peer's
    /// reader would refuse, and sending it is spending a sequence number on a
    /// packet that cannot be delivered whole.
    pub fn send(&mut self, bytes: &[u8]) -> Result<u64> {
        if self.state != State::Open {
            return Err(Error::InvalidArgument);
        }
        if bytes.len() > self.max_datagram {
            return Err(Error::InvalidArgument);
        }
        let sequence = self.next_sequence;
        self.next_sequence = sequence.wrapping_add(1) & SEQUENCE_MASK;
        self.greatest_sent = sequence;
        Ok(sequence)
    }

    /// Whether `sequence` is inside this connection's window.
    ///
    /// The two edges are different answers: before the low edge the packet is
    /// too old, past the high edge it is ahead of what this side's buffer
    /// allows, and only the middle is a packet to take.
    ///
    /// A window that does not exist yet accepts everything, which is the state
    /// a client is in before the Response names the peer's first number: there
    /// is nothing to compare against, and a made-up window would refuse the
    /// packet that was going to set it.
    pub fn sequence_status(&self, sequence: u64) -> core::result::Result<(), SequenceError> {
        let Some((low, high)) = self.window else {
            return Ok(());
        };
        let sequence = sequence & SEQUENCE_MASK;
        if before(sequence, low) {
            return Err(SequenceError::TooOld);
        }
        if after(sequence, high) {
            return Err(SequenceError::TooFar);
        }
        Ok(())
    }

    /// Set the window onto a peer's first number.
    fn open_window(&mut self, sequence: u64) {
        let sequence = sequence & SEQUENCE_MASK;
        self.window = Some((sequence, sequence.wrapping_add(WINDOW) & SEQUENCE_MASK));
    }

    /// Move the window's low edge past a sequence this side took.
    ///
    /// Past, and not onto: the number that just arrived is exactly the one a
    /// duplicate would carry, so a window whose low edge was the number itself
    /// would accept the duplicate.  The low edge is the next number this side
    /// will take, which is what makes "before the low edge" mean "already
    /// seen".
    fn advance_window(&mut self, sequence: u64) {
        let low = sequence.wrapping_add(1) & SEQUENCE_MASK;
        self.window = Some((low, low.wrapping_add(WINDOW) & SEQUENCE_MASK));
    }

    /// Take one arriving segment, answering what the caller should reply with.
    ///
    /// The state machine's whole, and the states are the return value: a caller
    /// that gets [`Reply::Send`] builds a segment of the named type, and one
    /// that gets [`Reply::None`] sends nothing.  The rules, in the order they
    /// are asked:
    ///
    /// 1. A sequence number outside the window is refused with a Reset, which
    ///    is what tells a peer that its state and this one's disagree.
    /// 2. A `Request` for a connection already open is a duplicate, and is
    ///    answered with the Response again rather than treated as new.
    /// 3. A `Response` opens the connection, and the Ack it is owed is the
    ///    caller's next send.
    /// 4. A `Data` or `DataAck` inside the window is taken, and asks for an
    ///    acknowledgement.
    /// 5. A `CloseReq` moves to `CloseReq` and asks for a `Close`.
    /// 6. A `Close` finishes this side.
    /// 7. A `Reset` closes immediately, whatever state the connection was in.
    pub fn receive(&mut self, segment: &Segment, data: &[u8]) -> Reply {
        // A Reset ends a connection from any state, and it is the one packet
        // whose sequence number does not matter: it is what a peer sends when
        // the two sides disagree about a connection, so requiring the window
        // to agree first would refuse exactly the packet that resolves the
        // disagreement.
        if segment.kind == PacketType::Reset {
            self.state = State::Closed;
            return Reply::None;
        }

        // The window.  A Request is exempt: it opens a connection and its
        // sequence number is the first one, so a window that has never been
        // set cannot decide whether it is fresh.
        if segment.kind != PacketType::Request {
            match self.sequence_status(segment.sequence) {
                Ok(()) => {}
                Err(_) => {
                    // Out of window: the peer and this side disagree, and a
                    // Reset is how DCCP says so.
                    self.state = State::Closed;
                    return Reply::Reset(RESET_CODE_SEQUENCE_WINDOW);
                }
            }
        }

        match segment.kind {
            PacketType::Request => {
                // A duplicate Request on an open connection is answered again
                // rather than treated as a new one: the peer sent it because
                // the Response it wanted did not arrive.
                if self.state == State::ResponseSent || self.state == State::Open {
                    return Reply::Send(PacketType::Response);
                }
                Reply::Send(PacketType::Response)
            }
            PacketType::Response => {
                if self.state != State::RequestSent {
                    return Reply::None;
                }
                self.state = State::Open;
                self.greatest_received = segment.sequence;
                self.open_window(segment.sequence);
                Reply::Send(PacketType::Ack)
            }
            PacketType::Data | PacketType::DataAck => {
                // A `DataAck` that acknowledges this side's own first number is
                // the packet that completes a server's handshake: the client's
                // Ack and its first datagram are one packet, and a server that
                // refused it would refuse the first thing the client ever
                // sent.  [RFC 4340] §8.1's `RESPOND` -> `OPEN` transition is
                // exactly this.
                if self.state == State::ResponseSent
                    && segment.kind == PacketType::DataAck
                    && segment.acknowledgement.is_some()
                {
                    self.state = State::Open;
                }
                if self.state != State::Open && self.state != State::PartOpen {
                    return Reply::Reset(RESET_CODE_CONNECTION_REFUSED);
                }
                // The sequence is inside the window, so it is fresh: the
                // window's low edge moves with it, which is what makes a
                // retransmitted datagram too old.
                self.greatest_received = segment.sequence;
                self.advance_window(segment.sequence);
                if data.len() > self.max_datagram {
                    return Reply::Reset(RESET_CODE_CONNECTION_REFUSED);
                }
                // A full inbox drops the newest, the same rule the datagram
                // socket's queue follows: a reader that stopped reading must
                // not make the kernel hold whatever the wire sends.
                if self.inbox.len() < self.inbox_limit
                    && self.held.saturating_add(data.len()) <= INBOX_BYTES
                {
                    self.inbox.push(Vec::from(data));
                    self.held += data.len();
                }
                // Only a DataAck acknowledges; a Data packet is answered by
                // the Ack its own arrival earns.
                if let Some(acknowledgement) = segment.acknowledgement {
                    self.acknowledge(acknowledgement);
                }
                Reply::Send(PacketType::Ack)
            }
            PacketType::Ack => {
                if let Some(acknowledgement) = segment.acknowledgement {
                    self.acknowledge(acknowledgement);
                }
                if self.state == State::ResponseSent {
                    // The Ack that answers a Response is what completes the
                    // handshake from this side.
                    self.state = State::Open;
                }
                Reply::None
            }
            PacketType::CloseReq => {
                let was = self.state;
                self.state = State::CloseReq;
                if was == State::PartOpen {
                    self.state = State::Open;
                    return Reply::Send(PacketType::Ack);
                }
                Reply::Send(PacketType::Close)
            }
            PacketType::Close => {
                self.state = State::TimeWait;
                Reply::None
            }
            PacketType::Sync => Reply::Send(PacketType::SyncAck),
            PacketType::SyncAck => Reply::None,
            PacketType::Reset => Reply::None,
        }
    }

    /// Nothing: an acknowledgement is the peer's, and this side's window is
    /// about what this side may **receive**.
    ///
    /// Kept as a named function because the call sites read better, and it
    /// says the thing a reader would otherwise have to work out: an
    /// acknowledgement moves the peer's window, not this one, and this side's
    /// own send window is the inbox the peer's acknowledgements are about.
    fn acknowledge(&mut self, acknowledgement: u64) {
        let _ = acknowledgement & SEQUENCE_MASK;
    }
}

/// What a caller does after one segment arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    /// Nothing: the packet needed no answer.
    None,
    /// Send a segment of this type.
    Send(PacketType),
    /// Send a Reset with this code.
    Reset(u8),
}
