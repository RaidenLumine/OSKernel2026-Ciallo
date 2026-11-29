//! net/src/transport/tcp/measure.rs
//!
//! The round-trip estimate and the timer it feeds.
//!
//! One `impl Connection` block of several: Rust lets a type's inherent
//! methods be spread across a module tree, and this file is the slice a
//! reader opens when that is what they came for.  It sees the
//! connection's private fields because a child module may reach its
//! parent's items.

use super::*;

impl Connection {
    /// Note the room the peer's segment says its receive buffer has.
    ///
    /// The peer states a window in every segment it sends, including the ones
    /// that carry data and the bare acknowledgements, so this reads the field
    /// and does not wait for an acknowledgement to carry new bytes: a peer
    /// whose buffer is full says so on the acknowledgement that emptied its
    /// inbox, which is exactly the segment this needs to read.
    ///
    /// The statement is taken only from a segment whose acknowledgement is in
    /// the range [RFC 793] section 3.9 calls acceptable, `SND.UNA <= SEG.ACK
    /// <= SND.NXT`.  A duplicate acknowledgement sits at the low end of that
    /// range and its window **is** read, which is the case that matters: a
    /// peer filling its buffer answers three times with the same position and a
    /// window that shrinks with each one, and a sender that skipped duplicate
    /// acknowledgements would keep the largest number it had ever seen.  A
    /// segment acknowledging something already acknowledged carries a window
    /// from before the last update, and that is the one this refuses.
    ///
    /// A zero is a real value and not a refusal: [RFC 793]'s `SND.WND` may be
    /// zero, and a sender that treated zero as "nothing was said" would ignore
    /// the one statement that matters.  What a zero produces is a budget of
    /// zero, which is the sender waiting for the peer to reopen, and the reopen
    /// arrives as a later segment with a larger number in the same field.
    /// Take the move the segment makes to this side's **sending**, which is
    /// two statements: the room the peer's buffer has, and the largest segment
    /// it can receive.
    ///
    /// A SYN states the second and a segment without the option states
    /// nothing, so an absent option leaves the limit where it was rather than
    /// resetting it to a default: a data segment that carried no option is a
    /// peer repeating no news, not a peer retracting what its handshake said.
    pub(super) fn note_send_move(&mut self, segment: &Segment) {
        self.note_window(segment);
        if let Some(mss) = segment.mss {
            self.limit_segment(mss as usize);
        }
    }

    fn note_window(&mut self, segment: &Segment) {
        // A SYN has no acknowledgement to compare, and its window is the
        // peer's statement about a stream that has carried nothing.
        if segment.flags & FLAG_ACK != 0 {
            // The low end of the range is the oldest queued segment's first
            // byte, and with an empty queue the two ends of the range are one
            // position, which only an acknowledgement of exactly that position
            // is current at.
            let oldest = self
                .unacknowledged
                .first()
                .map(|segment| segment.sequence)
                .unwrap_or(self.sequence);
            if seq_before(segment.acknowledgement, oldest)
                || seq_before(self.sequence, segment.acknowledgement)
            {
                return;
            }
        }
        self.peer_window = segment.window as usize;
    }

    /// Note an acknowledgement that covered nothing new.
    ///
    /// Three in a row is [RFC 5681]'s fast retransmit: the peer has received
    /// something past a gap, so the segment at the gap is lost and waiting for
    /// its timer would wait a second for news this acknowledgement already
    /// carries.  The answer is the segment at the gap, sent at once.
    ///
    /// [RFC 5681]: https://www.rfc-editor.org/rfc/rfc5681
    pub(super) fn note_duplicate(&mut self) -> Option<alloc::vec::Vec<Outgoing>> {
        self.duplicates = self.duplicates.saturating_add(1);
        if self.duplicates != DUPLICATE_ACKS {
            return None;
        }
        // Read what the retransmission needs before anything borrows the queue
        // mutably: the position, the flags and the bytes.
        let (sequence, flags, payload) = {
            let oldest = self.unacknowledged.first()?;
            (oldest.sequence, oldest.flags, oldest.payload.clone())
        };
        // Fast recovery: the window halves before the retransmission, because
        // the path has just said it dropped something and sending the whole
        // window again would offer it the same burst.
        self.close_window(false);
        let segment = Outgoing {
            sequence,
            acknowledgement: self.acknowledgement,
            flags,
            window: self.advertised_window(),
            payload,
        };
        self.unacknowledged[0].sent_at = self.now;
        Some(alloc::vec![segment])
    }

    /// Fold one round-trip measurement into the estimate.
    ///
    /// [RFC 6298]'s section on the estimator, and its two cases.  The
    /// **first** measurement is the estimate itself: `SRTT = R` and `RTTVAR =
    /// R / 2`.  That case exists because there is nothing to average a first
    /// sample against, and a formula that assumed a zero estimate would spend
    /// several round trips recovering from it.
    ///
    /// After that the deviation moves a quarter of the way toward how far the
    /// sample was from the estimate, and then the estimate moves an eighth of
    /// the way toward the sample.  The order is the standard's and it matters:
    /// the deviation is measured against the estimate **before** this sample
    /// moved it, which makes it a measure of how far the sample was from what
    /// was expected rather than of how far the estimate had already moved.
    ///
    /// The shifts are exact because the weights are powers of two: a division
    /// would round a small change to nothing on a path whose round trip is
    /// tens of microseconds.
    ///
    /// [RFC 6298]: https://www.rfc-editor.org/rfc/rfc6298
    pub(super) fn measure(&mut self, round_trip: u64) {
        match self.srtt {
            None => {
                self.srtt = Some(round_trip);
                self.rttvar = round_trip / 2;
            }
            Some(srtt) => {
                let difference = srtt.abs_diff(round_trip);
                self.rttvar = (self.rttvar * 3 + difference) / 4;
                self.srtt = Some((srtt * 7 + round_trip) / 8);
            }
        }
    }

    /// The timeout the estimate calls for, in microseconds.
    ///
    /// [RFC 6298] section 2.3's `SRTT + 4 * RTTVAR`, floored and capped.
    /// Before any measurement it is [`RTO_INITIAL_MICROS`], which is what the
    /// stack used for every stream until this existed.
    ///
    /// [RFC 6298]: https://www.rfc-editor.org/rfc/rfc6298
    pub fn rto(&self) -> u64 {
        match self.srtt {
            None => RTO_INITIAL_MICROS,
            Some(srtt) => (srtt + 4 * self.rttvar).clamp(RTO_FLOOR_MICROS, RTO_MAX_MICROS),
        }
    }

    /// The smoothed round trip, if anything has been measured.
    ///
    /// `None` is a stream that has not had an acknowledgement worth
    /// measuring, which is a real state and not a zero: a zero would be a
    /// measurement of no time at all.
    pub fn smoothed_round_trip(&self) -> Option<u64> {
        self.srtt
    }

    /// The smoothed round trip's variance, in microseconds.
    pub fn round_trip_variance(&self) -> u64 {
        self.rttvar
    }
}
