//! net/src/transport/tcp/flow.rs
//!
//! The windows that decide how much may be in flight.
//!
//! One `impl Connection` block of several: Rust lets a type's inherent
//! methods be spread across a module tree, and this file is the slice a
//! reader opens when that is what they came for.  It sees the
//! connection's private fields because a child module may reach its
//! parent's items.

use super::*;

impl Connection {
    /// How many bytes this side has room for.
    ///
    /// The window a segment advertises.  It is [`WINDOW`] less everything the
    /// connection is holding that a reader has not taken: the inbox, and the
    /// runs held ahead of a gap, because both are bytes the peer has already
    /// sent and this side is spending memory on.  Counting only the inbox
    /// would advertise room a reordered stream would fill, which is how a
    /// window becomes a number that means nothing.
    ///
    /// The floor is zero rather than a wrapped subtraction: a peer that sent
    /// past the window is refused at `accept_payload`, so the arithmetic
    /// should not reach this, and a window that wrapped would advertise sixty
    /// kilobytes of room that does not exist.
    ///
    /// The total is `SO_RCVBUF`'s, which is [`WINDOW`] until a program sets
    /// it: a program that asked for a smaller receive buffer asks the peer to
    /// send less, and the number it read back from `GetSockOpt` is the number
    /// its peer is looking at.
    pub fn advertised_window(&self) -> u16 {
        let held = self.held();
        let total = self.options.receive_buffer().min(u16::MAX as usize);
        (total.saturating_sub(held)).min(total) as u16
    }

    /// How many bytes this side has sent and the peer has not acknowledged.
    ///
    /// The number the congestion window bounds.  It is the queue's payload,
    /// not its segment count: a window in bytes and a queue in segments would
    /// be two units for one question, and the segment count is already bounded
    /// separately by [`MAX_UNACKNOWLEDGED`].
    pub fn in_flight(&self) -> usize {
        self.unacknowledged
            .iter()
            .map(|segment| segment.end.wrapping_sub(segment.sequence) as usize)
            .sum()
    }

    /// The congestion window, in bytes.
    pub fn congestion_window(&self) -> usize {
        self.cwnd
    }

    /// The window slow start grows to.
    pub fn slow_start_threshold(&self) -> usize {
        self.ssthresh
    }

    /// How many bytes this side may put in flight right now.
    ///
    /// The smallest of three bounds: the congestion window, the peer's
    /// advertised window, and what the unacknowledged queue has room for.  A
    /// sender may send when `in_flight < min(cwnd, peer, room)`, which is
    /// [RFC 5681]'s rule with the three bounds it names: the congestion window
    /// is this side's estimate of the path, the peer's window is the peer's
    /// statement about its own buffers, and the queue is this side's copy of
    /// what the peer has not taken, bounded by [`MAX_UNACKNOWLEDGED`].
    ///
    /// The peer's window was carried and ignored until this bound existed: a
    /// segment's `window` field was parsed into [`Segment`] and every sender
    /// treated the queue's size as the whole answer.  A peer that advertised
    /// fewer bytes than `MAX_UNACKNOWLEDGED` segments were worth therefore
    /// received more than it said it had room for, which is loss it reported
    /// as a gap rather than as the window it had already named.
    ///
    /// [RFC 5681]: https://www.rfc-editor.org/rfc/rfc5681
    pub fn send_budget(&self) -> usize {
        let room = MAX_UNACKNOWLEDGED
            .saturating_sub(self.unacknowledged.len())
            .saturating_mul(self.mss());
        self.cwnd
            .min(self.peer_window)
            .saturating_sub(self.in_flight())
            .min(room)
    }

    /// The bytes the peer says its receive buffer has room for.
    ///
    /// The number its segments advertise, which [RFC 793] section 3.9 calls
    /// `SND.WND`: a receive buffer's free room, as the peer last measured it.
    /// It is kept as a number of bytes and never as a segment count, because a
    /// segment's `window` field is a byte count and the two units this stack
    /// counts in are bytes and segments, which would otherwise be confused
    /// here.
    ///
    /// It starts at the full window because a handshake that has not yet
    /// carried an ACK has not been told anything: a connection that started at
    /// zero would wait for a statement the peer makes in the same SYN that
    /// opens the stream.
    pub fn peer_window(&self) -> usize {
        self.peer_window
    }

    /// Open the window on an acknowledgement that carried new data.
    ///
    /// Two rules, and which one applies is `ssthresh`'s.  Below it the window
    /// grows by the acknowledged bytes, which doubles it per round trip: slow
    /// start is exponential because nothing has yet said the path is full.
    /// Above it the window grows by `mss * acked / cwnd`, which is one segment
    /// per round trip: congestion avoidance, because the only evidence of more
    /// room is a trickle of acknowledgements.
    ///
    /// `acked` is what this acknowledgement newly covered, not the whole of
    /// what the peer has received: counting a duplicate would make a stalled
    /// stream grow a window for repeating itself.
    pub(super) fn open_window(&mut self, acked: usize) {
        if acked == 0 {
            return;
        }
        if self.cwnd < self.ssthresh {
            self.cwnd = self.cwnd.saturating_add(acked).min(MAX_CWND);
        } else {
            // `mss * acked / cwnd`, in that order, so the multiply does not
            // lose the fraction a small acknowledgement is: a division first
            // would round a segment per round trip down to nothing.
            let growth = self.mss().saturating_mul(acked) / self.cwnd.max(1);
            self.cwnd = self.cwnd.saturating_add(growth.max(1)).min(MAX_CWND);
        }
    }

    /// Shrink the window because the path dropped something.
    ///
    /// [RFC 5681]'s two halves: a timeout is the harder evidence, so the window
    /// goes to one segment and slow start begins again; three duplicate
    /// acknowledgements are the softer one, so the window halves and the
    /// threshold is set to it, which is fast recovery.  A path that dropped
    /// nothing should not shrink, which is why this is called from the two
    /// places that know something was lost and not from an acknowledgement.
    ///
    /// [RFC 5681]: https://www.rfc-editor.org/rfc/rfc5681
    pub(super) fn close_window(&mut self, timeout: bool) {
        let flight = self.in_flight();
        // The threshold never goes below the protocol's floor: a path that
        // repeatedly collapses to two segments is a path this stack cannot
        // use, and [RFC 5681] says the threshold holds at least two segments.
        self.ssthresh = (flight / 2).max(2 * self.mss());
        if timeout {
            self.cwnd = self.mss();
            self.duplicates = 0;
        } else {
            self.cwnd = self.ssthresh;
        }
    }

    /// The room this side has left for the peer's bytes.
    ///
    /// The total is `SO_RCVBUF`'s, the same number
    /// [`Connection::advertised_window`] states to the peer.  The two agreeing
    /// is the property that makes the option real: a window a connection
    /// advertises and a room it enforces that came from two different numbers
    /// would let a peer send exactly what it was told it could and have it
    /// refused.
    pub(super) fn window_room(&self) -> usize {
        self.options.receive_buffer().saturating_sub(self.held())
    }
}
