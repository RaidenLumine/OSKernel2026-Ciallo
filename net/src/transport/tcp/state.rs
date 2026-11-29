//! net/src/transport/tcp/state.rs
//!
//! The connection's life: opening, closing, and where it is now.
//!
//! One `impl Connection` block of several: Rust lets a type's inherent
//! methods be spread across a module tree, and this file is the slice a
//! reader opens when that is what they came for.  It sees the
//! connection's private fields because a child module may reach its
//! parent's items.

use super::*;

impl Connection {
    /// The client's end of a handshake: open the stream and send the SYN.
    pub fn connect(
        local_port: u16,
        remote: (Address, u16),
        initial_sequence: u32,
    ) -> (Self, alloc::vec::Vec<Outgoing>) {
        let mut connection = Self {
            state: State::SynSent,
            local_port,
            remote,
            sequence: initial_sequence,
            acknowledgement: 0,
            inbox: alloc::vec::Vec::new(),
            finished: false,
            unacknowledged: alloc::vec::Vec::new(),
            now: 0,
            timeout: RTO_INITIAL_MICROS,
            attempts: 0,
            srtt: None,
            rttvar: 0,
            time_wait_since: None,
            out_of_order: alloc::vec::Vec::new(),
            path_mss: MSS_DEFAULT,
            peer_window: WINDOW as usize,
            // The congestion window a write starts with, which `SO_SNDBUF`
            // may have changed: the option's value is a ceiling and this is
            // the start, so the smaller of the two is what slow start begins
            // at.  A program that named a larger send buffer than
            // `INITIAL_CWND` keeps the RFC 6928 initial window, because slow
            // start is a rule about the path and not about the buffer.
            cwnd: INITIAL_CWND,
            options: crate::options::Options::new(),
            ssthresh: MAX_CWND,
            duplicates: 0,
        };
        let sent = connection.take_outgoing(connection.sequence, 0, FLAG_SYN, &[]);
        connection.sequence += 1;
        (connection, sent)
    }

    /// The server's end of a handshake: a SYN arrived for a listener's port,
    /// and this connection answers it.
    ///
    /// The connection starts in [`State::SynReceived`], and it is the
    /// listener's to hand out, a caller accepts it as soon as it exists,
    /// because the handshake finishes on the segments themselves and data
    /// that arrives before the accept queues in this connection's inbox.
    pub fn accept_syn(
        local_port: u16,
        remote: (Address, u16),
        initial_sequence: u32,
        client_sequence: u32,
    ) -> (Self, alloc::vec::Vec<Outgoing>) {
        let mut connection = Self {
            state: State::SynReceived,
            local_port,
            remote,
            sequence: initial_sequence,
            acknowledgement: client_sequence.wrapping_add(1),
            inbox: alloc::vec::Vec::new(),
            finished: false,
            unacknowledged: alloc::vec::Vec::new(),
            now: 0,
            timeout: RTO_INITIAL_MICROS,
            attempts: 0,
            srtt: None,
            rttvar: 0,
            time_wait_since: None,
            out_of_order: alloc::vec::Vec::new(),
            path_mss: MSS_DEFAULT,
            peer_window: WINDOW as usize,
            // The congestion window a write starts with, which `SO_SNDBUF`
            // may have changed: the option's value is a ceiling and this is
            // the start, so the smaller of the two is what slow start begins
            // at.  A program that named a larger send buffer than
            // `INITIAL_CWND` keeps the RFC 6928 initial window, because slow
            // start is a rule about the path and not about the buffer.
            cwnd: INITIAL_CWND,
            options: crate::options::Options::new(),
            ssthresh: MAX_CWND,
            duplicates: 0,
        };
        let sent = connection.take_outgoing(
            connection.sequence,
            connection.acknowledgement,
            FLAG_SYN | FLAG_ACK,
            &[],
        );
        connection.sequence += 1;
        (connection, sent)
    }

    /// The state the connection is in.
    pub fn state(&self) -> State {
        self.state
    }

    /// The port this side answers on.
    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    /// The peer this stream runs to.
    pub fn remote(&self) -> (Address, u16) {
        self.remote
    }

    /// The data the peer has sent that this side has not taken.
    pub fn inbox_len(&self) -> usize {
        self.inbox.len()
    }

    /// Take up to `into.len()` bytes the peer sent, answering how many.
    pub fn take(&mut self, into: &mut [u8]) -> usize {
        let count = into.len().min(self.inbox.len());
        let rest = self.inbox.split_off(count);
        into[..count].copy_from_slice(&self.inbox);
        self.inbox = rest;
        count
    }

    /// End the stream because the wire said it is over.
    ///
    /// This is what an ICMP error acts on, and it is not a close: a close is
    /// two ends agreeing, and this is a third party reporting that the path
    /// does not exist.  The state goes straight to [`State::Closed`] with no
    /// segment sent, because sending a FIN to a peer a router could not reach
    /// is a segment asking for the same error again.
    ///
    /// The two states an error may end are the handshake and an open stream.
    /// [RFC 1122] says a host must not abort a connection whose segments are
    /// merely being lost, and an error is different: it is a report about
    /// this four-tuple, from a party on the path, and the only two things a
    /// stack can do with it are abort or ignore.  This aborts.
    ///
    /// [RFC 1122]: https://www.rfc-editor.org/rfc/rfc1122
    pub fn abort(&mut self) {
        self.state = State::Closed;
        self.finished = true;
        self.unacknowledged.clear();
        self.out_of_order.clear();
    }

    /// Say this side is done sending: one FIN, and the state that waits for
    /// the peer's.
    ///
    /// A close of a half the peer already finished is the stream's last
    /// move: the state goes to [`State::Closed`], because both halves have
    /// said their piece and the acknowledgements have crossed.
    pub fn close(&mut self) -> alloc::vec::Vec<Outgoing> {
        if self.finished {
            return alloc::vec::Vec::new();
        }
        self.finished = true;
        match self.state {
            State::Established => {
                let sent = self.take_outgoing(
                    self.sequence,
                    self.acknowledgement,
                    FLAG_ACK | FLAG_FIN,
                    &[],
                );
                self.sequence += 1;
                self.state = State::FinWait;
                sent
            }
            State::CloseWait => {
                // The peer finished first; this side's finish is the last
                // move a handshake of finishes has.
                let sent = self.take_outgoing(
                    self.sequence,
                    self.acknowledgement,
                    FLAG_ACK | FLAG_FIN,
                    &[],
                );
                self.sequence += 1;
                self.state = State::LastAck;
                sent
            }
            _ => alloc::vec::Vec::new(),
        }
    }

    /// Enter [`State::TimeWait`], recording when the hold began.
    ///
    /// The one move that takes two fields at once, which is why it is a
    /// function: a state set without its deadline would be a hold that never
    /// ends, and a deadline set without the state would be a timer on an open
    /// stream.
    pub(super) fn enter_time_wait(&mut self) {
        self.state = State::TimeWait;
        self.time_wait_since = Some(self.now);
        // Nothing is owed from here: the queue is what a closed stream would
        // otherwise retransmit at a peer that has already finished.
        self.unacknowledged.clear();
    }

    /// Whether the hold has run out at the time this connection was last told.
    ///
    /// The caller's clock, the same one `retransmit` reads, and the answer a
    /// table needs before it drops an entry: a four-tuple is held for
    /// [`TIME_WAIT_MICROS`] and not for ever.
    pub fn time_wait_elapsed(&self) -> bool {
        self.state == State::TimeWait
            && self
                .time_wait_since
                .is_some_and(|since| self.now.wrapping_sub(since) >= TIME_WAIT_MICROS)
    }

    /// Tell the connection what time it is, in microseconds.
    ///
    /// The caller's clock, which is the only clock there is: this module has
    /// none, because a crate that read a timer could not be a host test.  A
    /// connection that is never told the time still works, and never
    /// retransmits, which is exactly what a loopback wire and a test that does
    /// not care about loss want.
    pub fn advance(&mut self, now: u64) {
        self.now = now;
    }
}
