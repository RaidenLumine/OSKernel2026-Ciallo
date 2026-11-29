//! net/src/transport/tcp/positions.rs
//!
//! Where each side is in the byte stream.
//!
//! One `impl Connection` block of several: Rust lets a type's inherent
//! methods be spread across a module tree, and this file is the slice a
//! reader opens when that is what they came for.  It sees the
//! connection's private fields because a child module may reach its
//! parent's items.

use super::*;

impl Connection {
    /// The position this side expects the peer's next byte at.
    ///
    /// The sequence number an acknowledgement of this stream would carry, which
    /// is what a caller needs to place a segment it is building itself.
    pub fn expected_position(&self) -> u32 {
        self.acknowledgement
    }

    /// The position this side will send its next byte from.
    ///
    /// [RFC 793] section 3.9's `SND.NXT`, which is the high end of the range an
    /// incoming acknowledgement has to fall inside to be current.  A caller
    /// that composes a segment on this side's behalf needs it, and so does a
    /// test that hands this connection an acknowledgement it has to accept.
    pub fn send_position(&self) -> u32 {
        self.sequence
    }

    /// How many bytes the peer has sent that a reader has not taken.
    pub fn held(&self) -> usize {
        self.inbox.len()
            + self
                .out_of_order
                .iter()
                .map(|run| run.data.len())
                .sum::<usize>()
    }
}
