//! net/src/transport/tcp/send.rs
//!
//! Putting bytes on the wire, one segment at a time.
//!
//! One `impl Connection` block of several: Rust lets a type's inherent
//! methods be spread across a module tree, and this file is the slice a
//! reader opens when that is what they came for.  It sees the
//! connection's private fields because a child module may reach its
//! parent's items.

use super::*;

impl Connection {
    /// Send data on the stream.
    ///
    /// Answering zero for a closed half is the caller's signal, not an
    /// error: a stream whose send side is finished has nothing to carry,
    /// and a caller that writes after closing wrote to a stream it ended.
    ///
    /// A queue that is full answers zero too, and for the same reason: what it
    /// holds is a peer's unacknowledged bytes, and a peer that stopped
    /// acknowledging must not be able to spend this machine's memory by
    /// letting a program keep writing.
    pub fn send_data(&mut self, bytes: &[u8]) -> (usize, alloc::vec::Vec<Outgoing>) {
        if self.finished || bytes.is_empty() {
            return (0, alloc::vec::Vec::new());
        }
        let open = matches!(self.state, State::Established | State::CloseWait);
        if !open {
            return (0, alloc::vec::Vec::new());
        }

        // Nagle's rule, and `TCP_NODELAY` is what turns it off.  A small write
        // with bytes already in flight is **held**, not sent: the first small
        // segment goes out at once and the ones after it wait for the
        // acknowledgement, so a program that writes a byte at a time costs one
        // segment per round trip rather than one per byte.  [RFC 1122] section
        // 4.2.3.4 states it, and the option is the caller's way out: `some
        // writes are late and want to be` is a real property, which is why the
        // standard has the switch at all.
        //
        // A write at least a segment long is sent whatever the rule says: the
        // rule is about small writes, and holding a full segment would be
        // holding data the path is waiting for.
        //
        // [RFC 1122]: https://www.rfc-editor.org/rfc/rfc1122
        if !self.options.no_delay() && bytes.len() < self.mss() && !self.unacknowledged.is_empty() {
            return (0, alloc::vec::Vec::new());
        }

        // A write becomes a run of segments, each no larger than the path's
        // payload, and as many of them as the queue has room for.  A write
        // that cannot be split into what fits is a partial write: the count
        // answers how much was carried, which is the same answer a pipe gives
        // when its buffer fills, and the caller writes the rest.
        //
        // The loop stops on the queue's bound for the reason that bound
        // exists: what is queued is bytes nobody has acknowledged, and a peer
        // that stopped acknowledging must not be able to make one write cost
        // unbounded memory.
        // The congestion window bounds this write as well as the queue does:
        // a sender may have only `min(cwnd, peer window, queue room)` in
        // flight, so a write that would exceed it is a partial write.  This is
        // the rule that makes slow start mean something: an empty stream
        // starts with ten segments of room and earns the rest.
        let budget = self.send_budget();
        if budget == 0 {
            return (0, alloc::vec::Vec::new());
        }
        let mss = self.mss();
        let mut carried = 0;
        let mut segments = alloc::vec::Vec::new();
        while carried < bytes.len()
            && carried < budget
            && self.unacknowledged.len() < MAX_UNACKNOWLEDGED
        {
            // The segment is clamped to what the budget has left, not just to
            // what the bytes have.  A budget is a number of bytes and an MSS is
            // a number of bytes, and the two are only equal when the budget is
            // a whole number of segments: a first version tested `carried <
            // budget` and then appended a whole MSS, which put up to one
            // segment more in flight than the window allows.  A window of 8192
            // against segments of 1460 carried 8760, and the test that names
            // the number is the one that found it.
            let allowance = (budget - carried).min(mss);
            let end = (carried + allowance).min(bytes.len());
            let chunk = &bytes[carried..end];
            segments.extend(self.take_outgoing(
                self.sequence,
                self.acknowledgement,
                FLAG_ACK | FLAG_PSH,
                chunk,
            ));
            self.sequence = self.sequence.wrapping_add(chunk.len() as u32);
            carried = end;
        }
        (carried, segments)
    }

    /// The largest payload one segment may carry on this connection.
    ///
    /// The path's own limit when discovery has found one, and [`MSS_DEFAULT`]
    /// otherwise.  A connection that learns the path is smaller never sends a
    /// larger segment again, which is what makes one lost oversized segment
    /// enough to fix every later write.
    ///
    /// The floor is [`MIN_MSS`]: a report claiming less than that is a path a
    /// peer stated wrongly, and a stream that shrank to a handful of bytes per
    /// segment would be a header per handful.
    pub(super) fn mss(&self) -> usize {
        self.path_mss.clamp(MIN_MSS, MSS_DEFAULT)
    }

    /// Tell this connection the largest payload the path carries.
    ///
    /// The caller learns it from a packet-too-big report or from its own
    /// interface, and the number is a payload rather than an MTU so the
    /// headers do not have to be subtracted twice.  It only ever shrinks: a
    /// path that was found small does not become large again because a later
    /// measurement says so, and a connection that grew its segment size would
    /// repeat the loss that taught it.
    pub fn limit_segment(&mut self, payload: usize) {
        self.path_mss = self.path_mss.min(payload);
    }

    /// The largest payload this connection may put in one segment.
    pub fn segment_limit(&self) -> usize {
        self.mss()
    }
}
