//! net/src/transport/tcp/receive.rs
//!
//! What arrives, in order and out of it.
//!
//! One `impl Connection` block of several: Rust lets a type's inherent
//! methods be spread across a module tree, and this file is the slice a
//! reader opens when that is what they came for.  It sees the
//! connection's private fields because a child module may reach its
//! parent's items.

use super::*;

impl Connection {
    /// One segment arrived for this connection.
    ///
    /// The sequence is checked before anything else: a segment out of order
    /// is dropped silently, because there is no buffer to hold it in and no
    /// receive-side reassembly to sort it with.  The handshake's moves and
    /// the stream's data and finishes are the three things a segment can be;
    /// everything else is refused without changing the state.
    ///
    /// An acknowledgement is acted on before any of that: it is the one thing
    /// a segment says about this side's own sending, and a segment whose data
    /// is dropped still acknowledges what it acknowledges.
    pub fn receive(
        &mut self,
        segment: &Segment,
        payload: &[u8],
    ) -> (abi::Result<Event>, alloc::vec::Vec<Outgoing>) {
        // An acknowledgement may be the third duplicate that says a segment
        // was lost, in which case the answer is that segment sent again, and
        // it goes out before anything this call does with the segment's own
        // data: the gap is ahead of whatever the peer just sent.
        let fast = if segment.flags & FLAG_ACK != 0 {
            self.note_acknowledgement(segment.acknowledgement)
                .unwrap_or_default()
        } else {
            alloc::vec::Vec::new()
        };
        // The peer's own room, taken from the segment that stated it.  After
        // the acknowledgement and not before, because a fast retransmission is
        // composed from the queue the acknowledgement inspected, and the
        // window bounds what is sent *next*.
        self.note_send_move(segment);
        let (event, mut replies) = self.receive_body(segment, payload);
        // The fast retransmission goes first: it is the segment at a gap the
        // peer has already counted, and the reply this call composed is about
        // bytes that arrived after it.
        let mut all = fast;
        all.append(&mut replies);
        (event, all)
    }

    /// The receive path proper, with the fast retransmission already decided.
    fn receive_body(
        &mut self,
        segment: &Segment,
        payload: &[u8],
    ) -> (abi::Result<Event>, alloc::vec::Vec<Outgoing>) {
        // The one segment the handshake's answer is: the SYN with this
        // side's own acknowledgement in it.  The client's move from
        // [`State::SynSent`], on the server's SYN with ACK.
        if self.state == State::SynSent
            && segment.flags & FLAG_SYN != 0
            && segment.flags & FLAG_ACK != 0
        {
            self.state = State::Established;
            self.acknowledgement = segment.sequence.wrapping_add(1);
            let sent = self.take_outgoing(self.sequence, self.acknowledgement, FLAG_ACK, &[]);
            return (Ok(Event::Settled), sent);
        }

        // The one segment the handshake's last move is: the client's ACK on
        // the server's SYN with ACK.  The server's move from
        // [`State::SynReceived`].
        if self.state == State::SynReceived
            && segment.flags & FLAG_ACK != 0
            && segment.flags & FLAG_SYN == 0
            && segment.acknowledgement == self.sequence
        {
            self.state = State::Established;
            return (Ok(Event::Settled), alloc::vec::Vec::new());
        }

        // A stream in `TimeWait` answers a retransmitted finish and nothing
        // else.  This is the whole reason the state exists: the peer sent a
        // FIN, this side acknowledged it, and the acknowledgement was lost, so
        // the peer sends the same FIN again.  Answering it again is the
        // protocol; a `Closed` entry would have been pruned and the segment
        // would reach a port nothing owns, which this stack answers with a
        // reset.
        if self.state == State::TimeWait {
            if segment.flags & FLAG_FIN != 0
                && segment.sequence.wrapping_add(1) == self.acknowledgement
            {
                let sent = self.take_outgoing(self.sequence, self.acknowledgement, FLAG_ACK, &[]);
                return (Ok(Event::None), sent);
            }
            // Anything else is a peer that did not hear the close: a segment
            // after both sides finished is answered with the acknowledgement
            // that says so, which is what ends the peer's retransmissions.
            if segment.flags & FLAG_ACK != 0 {
                return (Ok(Event::None), alloc::vec::Vec::new());
            }
            return (Ok(Event::None), alloc::vec::Vec::new());
        }

        // Everything after the handshake needs the stream open in this
        // direction.
        // Every state from `Established` to `LastAck` accepts segments: a
        // half-closed stream still reads, and a stream waiting for a finish
        // still has to acknowledge what arrives.  `TimeWait` is deliberately
        // **not** here: it answers the peer's finish and nothing else, which
        // the arm below does.
        let open = matches!(
            self.state,
            State::Established
                | State::FinWait
                | State::FinWait2
                | State::CloseWait
                | State::Closing
                | State::LastAck
        );
        if !open {
            return (Ok(Event::None), alloc::vec::Vec::new());
        }

        let mut event = Event::None;

        // The peer's acknowledgement of this side's finish.  What it means
        // depends on whether the peer has said its own finish:
        //
        // * In `FinWait` this side is done and the peer has not said it is, so
        //   the stream waits, which is `FinWait2`.
        // * In `Closing` both finishes were sent and crossed, so the
        //   acknowledgement is the moment both are done, which is `TimeWait`.
        // * In `LastAck` the peer's finish came first and this side's is the
        //   last unacknowledged one, so the close is over and the entry enters
        //   `TimeWait` with the others.
        //
        // The three used to be one arm that went straight to `Closed`, which
        // was right for `LastAck` and wrong for the other two: a stream whose
        // peer had not finished was forgotten, and the peer's own finish, when
        // it came, found no connection and was answered with a reset.
        if segment.flags & FLAG_ACK != 0 {
            match self.state {
                State::FinWait => {
                    self.state = State::FinWait2;
                    return (Ok(Event::Settled), alloc::vec::Vec::new());
                }
                State::Closing | State::LastAck => {
                    self.enter_time_wait();
                    return (Ok(Event::Settled), alloc::vec::Vec::new());
                }
                _ => {}
            }
        }

        // A segment ahead of the position this side expects is held rather
        // than dropped: a wire may reorder, and a stack that dropped every
        // early segment would ask the peer to send it again until the gap
        // filled, which is a stream whose speed is the round trip's.  The
        // answer is the duplicate acknowledgement that names the hole.
        //
        // The test is the segment's **start**, not its end: a segment whose
        // first byte is past the gap begins a run that cannot be delivered
        // until the gap closes, whether or not the run is longer than the
        // gap.  Comparing the gap against the segment's length instead reads
        // a short run just past the gap as a retransmission of the bytes
        // before it, which is how a probe's second half became nine bytes of
        // "already seen" and reached the inbox as the first half.
        //
        // The direction is `seq_before`'s and not a subtraction, because a
        // segment that starts before the expected position makes
        // `sequence - acknowledgement` wrap to a huge number.
        if !payload.is_empty() && seq_before(self.acknowledgement, segment.sequence) {
            self.hold(segment.sequence, payload);
            // Through `take_outgoing` rather than `one`, because the window
            // this acknowledgement advertises is the room the buffers have,
            // and only the connection knows it.  A pure ACK is not queued for
            // retransmission either way.
            let sent = self.take_outgoing(self.sequence, self.acknowledgement, FLAG_ACK, &[]);
            return (Ok(Event::None), sent);
        }

        if (self.state == State::FinWait2 || self.state == State::Closing)
            && segment.flags & FLAG_FIN != 0
            && segment.sequence == self.acknowledgement
        {
            // The peer's finish, answering this side's own acknowledging one:
            // both halves are done, and the entry stays in `TimeWait` so a
            // retransmitted finish is answered rather than reset.
            self.acknowledgement = segment.sequence.wrapping_add(1);
            let sent = self.take_outgoing(self.sequence, self.acknowledgement, FLAG_ACK, &[]);
            self.enter_time_wait();
            return (Ok(Event::Settled), sent);
        }

        if payload.is_empty() && segment.flags & FLAG_FIN == 0 {
            // An empty segment carries nothing to sequence; its
            // acknowledgement was acted on above.
            return (Ok(Event::None), alloc::vec::Vec::new());
        }
        if seq_before(segment.sequence, self.acknowledgement) {
            // Behind the expected position.  Any bytes past it are new, and
            // the rest is a retransmission of what is already here: the trim
            // is `accept_payload`'s, which is also the path an early segment
            // takes once the gap closes.
            let seen = self.acknowledgement.wrapping_sub(segment.sequence) as usize;
            if seen >= payload.len() {
                return (Ok(Event::None), alloc::vec::Vec::new());
            }
        }

        if !payload.is_empty() {
            let growth = self.accept_payload(segment.sequence, payload);
            if growth > 0 {
                event = Event::Data(growth);
            }
        }
        if segment.flags & FLAG_FIN != 0 && segment.sequence == self.acknowledgement {
            self.acknowledgement += 1;
            let sent = self.take_outgoing(self.sequence, self.acknowledgement, FLAG_ACK, &[]);
            self.state = if self.finished {
                // This side's finish is out and the peer's has just arrived.
                // Whether the peer has acknowledged this side's is the
                // difference between `Closing` (it has not, so an
                // acknowledgement is still owed) and `TimeWait` (it has, so
                // only the hold is left).
                match self.state {
                    State::FinWait2 => {
                        self.enter_time_wait();
                        State::TimeWait
                    }
                    _ => State::Closing,
                }
            } else {
                State::CloseWait
            };
            return (Ok(Event::PeerFinished), sent);
        }
        // The acknowledgement is empty: a data segment is answered with the
        // position it moved this side to, and carrying the data back would
        // be the wire echoing to itself.
        let sent = if payload.is_empty() {
            alloc::vec::Vec::new()
        } else {
            self.take_outgoing(self.sequence, self.acknowledgement, FLAG_ACK, &[])
        };
        (Ok(event), sent)
    }

    /// Take one segment's data, answering how many bytes reached the inbox.
    ///
    /// The return value is what a caller reports as [`Event::Data`], and it
    /// counts everything this call put in the inbox: the segment's own bytes
    /// plus whatever held segments the gap closing released.  A caller that
    /// was told only the segment's length would take fewer bytes than it was
    /// promised.
    ///
    /// The caller has already refused a segment that is entirely ahead of the
    /// gap, so the segment here starts at or before the expected position.
    /// That is what makes `seen` a real count and not a wrapped one: the
    /// caller's `seq_before` test is the guarantee, and this function's
    /// arithmetic depends on it.
    fn accept_payload(&mut self, sequence: u32, payload: &[u8]) -> usize {
        // A peer may send no more than the window this side advertised.  The
        // check is on what the connection would **hold** after taking the
        // bytes, not on the segment's length: a stream that accepted whatever
        // arrived would let a peer choose this machine's memory use, which is
        // the whole reason a window exists.
        //
        // The bytes past the window are dropped rather than the whole segment:
        // at the edge the segment's first bytes may be exactly what fits, and
        // a sender that learns nothing would send the same segment again.
        let room = self.window_room();
        let payload = if payload.len() > room {
            &payload[..room]
        } else {
            payload
        };
        if payload.is_empty() {
            return 0;
        }
        let before = self.inbox.len();
        let seen = self.acknowledgement.wrapping_sub(sequence) as usize;
        let fresh = if seen >= payload.len() {
            // Everything it carries is already in the inbox.
            &payload[..0]
        } else {
            // The bytes before the expected position are a retransmission of
            // what is already here; only the rest is new.
            &payload[seen..]
        };
        if fresh.is_empty() {
            return 0;
        }
        self.inbox.extend_from_slice(fresh);
        self.acknowledgement = self.acknowledgement.wrapping_add(fresh.len() as u32);
        self.deliver_in_order();
        self.inbox.len() - before
    }

    /// Hold a segment that starts after the position this side expects.
    ///
    /// A duplicate of something already held is dropped rather than stored
    /// twice, and a full cache refuses the newest: what fills it is a peer's
    /// word, and a peer that opened sixty-four holes has already offered this
    /// stack more than a stream it intends to finish.
    fn hold(&mut self, sequence: u32, payload: &[u8]) {
        if self.out_of_order.len() >= MAX_OUT_OF_ORDER {
            return;
        }
        // A run held ahead of a gap is memory this side is spending on the
        // peer's word, so it is bounded by the same room the inbox is: a peer
        // that opened a hole and then sent past the window would otherwise
        // hold two buffers' worth.
        if payload.len() > self.window_room() {
            return;
        }
        if self
            .out_of_order
            .iter()
            .any(|held| held.sequence == sequence && held.data == payload)
        {
            return;
        }
        self.out_of_order.push(Held {
            sequence,
            data: alloc::vec::Vec::from(payload),
        });
    }

    /// Move every held segment that now fits into the inbox, in order.
    ///
    /// The loop repeats because each append may make the next held segment
    /// fit: a cache filled from the far end backwards becomes a whole stream
    /// the moment the first hole closes.
    fn deliver_in_order(&mut self) {
        loop {
            let Some(index) = self
                .out_of_order
                .iter()
                .position(|held| held.sequence == self.acknowledgement)
            else {
                return;
            };
            let held = self.out_of_order.remove(index);
            self.acknowledgement = self.acknowledgement.wrapping_add(held.data.len() as u32);
            self.inbox.extend_from_slice(&held.data);
            // A held segment the inbox has caught up with is trimmed or
            // dropped rather than stored twice, which a peer's retransmission
            // may produce.
            self.trim_held();
        }
    }

    /// Drop or trim held segments the inbox has caught up with.
    ///
    /// The comparison is the sequence's own and not a subtraction cast to
    /// `usize`: a held segment that starts *after* the inbox makes
    /// `inbox_end - sequence` wrap to a huge number, and a subtraction would
    /// read that as "entirely covered" and delete a segment that has not been
    /// delivered at all.  That defect cost a test four bytes of a sixteen
    /// byte run, and it is why this is `seq_before` and not arithmetic.
    fn trim_held(&mut self) {
        let inbox_end = self.acknowledgement;
        self.out_of_order.retain_mut(|held| {
            if seq_before(held.sequence, inbox_end) {
                let covered = inbox_end.wrapping_sub(held.sequence) as usize;
                if covered >= held.data.len() {
                    return false;
                }
                held.data.drain(..covered);
                held.sequence = inbox_end;
            }
            true
        });
    }

    /// How many segments are held ahead of a gap.
    pub fn out_of_order(&self) -> usize {
        self.out_of_order.len()
    }
}
