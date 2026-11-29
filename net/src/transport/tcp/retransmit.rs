//! net/src/transport/tcp/retransmit.rs
//!
//! What was sent and not acknowledged, and sending it again.
//!
//! One `impl Connection` block of several: Rust lets a type's inherent
//! methods be spread across a module tree, and this file is the slice a
//! reader opens when that is what they came for.  It sees the
//! connection's private fields because a child module may reach its
//! parent's items.

use super::*;

impl Connection {
    /// The segments this side sent and the peer has not acknowledged.
    pub fn unacknowledged(&self) -> usize {
        self.unacknowledged.len()
    }

    /// Whether a retransmission is due at the time this connection was last
    /// told, and if so, what to send.
    ///
    /// The check is a comparison and not a timer: nothing here schedules
    /// anything, and the caller decides how often to ask.  Ask it from
    /// whatever already runs periodically, which for this kernel is the pump
    /// the receive path calls.
    ///
    /// An attempt count that reaches [`MAX_ATTEMPTS`] abandons the stream:
    /// the oldest segment has been offered every way this stack offers one,
    /// and the state goes to [`State::Closed`] so a caller's next read or
    /// write learns the stream ended instead of waiting forever on it.
    pub fn retransmit(&mut self) -> Retransmission {
        // The queue is read once, into values: what follows borrows the
        // connection mutably, and a borrow of the queue would be a second one.
        let (sequence, flags, payload) = {
            let Some(oldest) = self.unacknowledged.first() else {
                return Retransmission::Idle;
            };
            if self.now.wrapping_sub(oldest.sent_at) < self.timeout {
                return Retransmission::Idle;
            }
            (oldest.sequence, oldest.flags, oldest.payload.clone())
        };
        if self.attempts >= MAX_ATTEMPTS {
            self.unacknowledged.clear();
            self.state = State::Closed;
            return Retransmission::Abandoned;
        }
        // A timer that fired is the harder evidence of loss, so the window
        // goes back to one segment and slow start begins again.
        self.close_window(true);
        let acknowledgement = self.acknowledgement;
        self.attempts += 1;
        // [RFC 6298]'s backoff, capped: a stream that answers nothing must
        // not hold a caller for the sum of unbounded doublings.
        self.timeout = self.timeout.saturating_mul(2).min(RTO_MAX_MICROS);
        let sent = alloc::vec![Outgoing {
            sequence,
            acknowledgement,
            flags,
            window: self.advertised_window(),
            payload,
        }];
        self.unacknowledged[0].sent_at = self.now;
        // Karn's rule: this copy cannot measure a round trip, so any
        // acknowledgement that retires it contributes no sample.
        self.unacknowledged[0].retransmitted = true;
        Retransmission::Again(sent)
    }

    /// Build one segment and remember it until its acknowledgement arrives.
    ///
    /// A segment that carries nothing but an acknowledgement is not
    /// remembered: it is not retransmitted, because a lost pure ACK is
    /// recovered by the peer retransmitting the data it acknowledged, and
    /// queueing every ACK would make a stream's memory follow its
    /// conversation rather than its unacknowledged bytes.
    pub(super) fn take_outgoing(
        &mut self,
        sequence: u32,
        acknowledgement: u32,
        flags: u8,
        payload: &[u8],
    ) -> alloc::vec::Vec<Outgoing> {
        let carried = !payload.is_empty() || flags & (FLAG_SYN | FLAG_FIN) != 0;
        let mut end = sequence.wrapping_add(payload.len() as u32);
        // A SYN and a FIN each occupy one sequence number.
        if flags & FLAG_SYN != 0 {
            end = end.wrapping_add(1);
        }
        if flags & FLAG_FIN != 0 {
            end = end.wrapping_add(1);
        }
        if carried {
            self.unacknowledged.push(Unacknowledged {
                sequence,
                end,
                flags,
                payload: alloc::vec::Vec::from(payload),
                sent_at: self.now,
                retransmitted: false,
            });
        }
        // The window this side advertises is the room its buffers still have,
        // read **here**, where the connection knows what it is holding.  A
        // writer that restated a constant would advertise room the inbox has
        // already filled.
        alloc::vec![Outgoing {
            sequence,
            acknowledgement,
            flags,
            window: self.advertised_window(),
            payload: alloc::vec::Vec::from(payload),
        }]
    }

    /// Retire every segment an acknowledgement covers, and start its clock
    /// over.
    ///
    /// The range is checked first, and the check is the one [RFC 793] section
    /// 3.9 states: an acknowledgement is meaningful only between the oldest
    /// byte this side has not had acknowledged and the next byte it will send.
    /// Without it a segment carrying any number at all would retire data the
    /// peer never received, which is silent loss rather than a slow stream:
    /// the sender would stop offering bytes nothing had acknowledged.
    ///
    /// "Covers" is `end <= ack` in the sequence's own arithmetic, which is the
    /// one comparison a wrapping number allows.  Progress resets the attempt
    /// count and the timeout together: [RFC 6298] measures a round trip from a
    /// segment that was sent once, and a doubling that survived an
    /// acknowledged segment would make the next loss wait on a schedule the
    /// previous one earned.
    ///
    /// [RFC 793]: https://www.rfc-editor.org/rfc/rfc793
    /// [RFC 6298]: https://www.rfc-editor.org/rfc/rfc6298
    pub(super) fn note_acknowledgement(
        &mut self,
        acknowledgement: u32,
    ) -> Option<alloc::vec::Vec<Outgoing>> {
        let oldest = self.unacknowledged.first()?;
        // `SND.UNA <= SEG.ACK <= SND.NXT`, each comparison in the sequence's
        // own arithmetic so a stream that crossed the wrap is not refused.
        if seq_before(acknowledgement, oldest.sequence)
            || seq_before(self.sequence, acknowledgement)
        {
            return None;
        }
        // What this acknowledgement newly covers, which is what the congestion
        // window grows by: counting the whole of what the peer has received
        // would grow it again for a segment already counted.
        //
        // Only the **data** counts.  A SYN and a FIN each occupy one sequence
        // number and neither occupies a link, so a window that grew by them
        // would be measuring the handshake rather than the path: the first
        // version of this added one byte for the SYN and left the initial
        // window at ten segments and one byte, which is a number no rule
        // produces and a test that compared against ten segments found.
        let covered: usize = self
            .unacknowledged
            .iter()
            .filter(|segment| acknowledges(acknowledgement, segment.end))
            .map(|segment| segment.payload.len())
            .sum();
        // Whether this acknowledgement covers any segment at all.  A segment
        // that carries only a SYN or a FIN occupies no link but does leave the
        // queue, so the test is on coverage and not on the byte count: a
        // connection that kept a handshake's SYN because it carried no data
        // would hold it until the stream was abandoned.
        let retires = self
            .unacknowledged
            .iter()
            .any(|segment| acknowledges(acknowledgement, segment.end));
        if !retires {
            // Nothing covered: a duplicate, which says the peer is waiting at
            // a gap.  Three of them is a lost segment, and the answer is the
            // segment at the gap.
            return self.note_duplicate();
        }
        // The round trip this acknowledgement measures, if it can measure
        // one.  The newest segment it retires is the one whose send time is
        // the sample's: an acknowledgement covering several segments says the
        // peer received all of them, and the one that was sent last is the
        // round trip that just ended.  A segment that was retransmitted is
        // skipped, because its acknowledgement cannot say which copy it means
        // and a sample from the wrong copy is a measurement of the timeout
        // rather than of the path.
        let sample = self
            .unacknowledged
            .iter()
            .filter(|segment| acknowledges(acknowledgement, segment.end) && !segment.retransmitted)
            .max_by_key(|segment| segment.sent_at)
            .map(|segment| self.now.saturating_sub(segment.sent_at));

        self.unacknowledged
            .retain(|segment| !acknowledges(acknowledgement, segment.end));
        self.attempts = 0;
        self.duplicates = 0;
        match sample {
            // A measurement replaces the backoff: the path has just answered,
            // and the timeout it earned by answering is the one the next
            // segment waits, not the doubled one a silence produced.
            Some(measured) => {
                self.measure(measured);
                self.timeout = self.rto();
            }
            // Nothing measured, so the backoff survives: an acknowledgement of
            // a retransmitted segment says the peer is alive and says nothing
            // about how long the path takes.
            None => {
                if self.attempts == 0 {
                    self.timeout = self.rto();
                }
            }
        }
        self.open_window(covered);
        None
    }
}
