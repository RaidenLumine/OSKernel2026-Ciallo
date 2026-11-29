//! net/src/dccp/mod.rs
//!
//! [RFC 4340]'s Datagram Congestion Control Protocol: the generic header, the
//! packet types that move a connection between states, and the state machine a
//! connection is.
//!
//! ## Why a second datagram transport, and what it is for
//!
//! UDP is a datagram transport with no congestion control: a sender writes as
//! fast as its program says, and the network absorbs that or it does not.
//! DCCP is a datagram transport with **congestion control and no retransmission
//! promise**: each datagram is delivered whole or not at all, the stream is
//! acknowledged, and the sender backs off when the path does.  That is what a
//! real-time stream wants, a phone call or a playback, which wants neither the
//! latency of TCP's retransmissions nor UDP's blindness to a congested path.
//!
//! ## The header
//!
//! Sixteen bytes extended, twelve short, and this writer always emits
//! **extended**: a forty-eight-bit sequence number, because a short form's
//! twenty-four bits wrap in minutes at a stream's rate and a wrapped sequence
//! number is a connection that cannot tell a new datagram from an old one.
//! Reader accepts both, which is what makes this a peer rather than a dialect.
//!
//! The header's fields are worth naming because two of them are the checksum's
//! business and one is a trap:
//!
//! | at | field |
//! |---|---|
//! | 0, 2 | source and destination port |
//! | 4 | data offset in thirty-two-bit words |
//! | 5 | `CCVal` and `CsCov`, one nibble each |
//! | 6 | checksum, which may be zero |
//! | 8 | reserved, then `X`, then the four-bit type |
//! | 9 | the `X` bit **again** |
//! | 10 | six bytes of sequence number when `X` is set |
//!
//! The trap is the redundant `X`: bit 4 of byte 8 and bit 7 of byte 9 carry the
//! same value, and a reader that reads one and ignores the other will misread a
//! short-form packet as extended and take the sequence number from the wrong
//! bytes.  [RFC 4340] §5.1 makes disagreement an error, and so is this.
//!
//! ## The sequence space
//!
//! Forty-eight bits per direction, and every number in this module's arithmetic
//! is masked to them: `a` is after `b` when `(a - b) & MASK` is less than half
//! the space.  Comparing two numbers as `u64` would be wrong at the wrap, which
//! is a comparison that works for every test written before a connection has
//! been open long enough.
//!
//! ## What is deliberately not here
//!
//! **No CCID.**  [RFC 4340] makes congestion control a pluggable **CCID**, and
//! this module carries the field a feature negotiation names and no algorithm.
//! A CCID is a controller with its own state and its own loss response, and a
//! connection that drove one from here would be a transport whose congestion
//! control was this module's opinion.  What a connection here has is what the
//! protocol requires of every implementation: a sequence space, a window, and
//! acknowledgements.
//!
//! **No feature negotiation beyond the service code.**  The options a Request
//! and Response may carry are the negotiation ([RFC 4340] §6), and this build
//! reads the service code and ignores the rest: a feature this stack does not
//! implement and does not refuse is a peer's belief about a machine it is
//! talking to.  The reader keeps the option bytes for a caller that wants them,
//! and nothing here acts on one.
//!
//! **No retransmission of data.**  DCCP is a datagram protocol: a lost Data
//! packet stays lost, which is the whole difference from TCP.  The handshake's
//! own packets are the exception and are the caller's to repeat, because a
//! Request that is not answered is a connection that never opened.
//!
//! [RFC 4340]: https://www.rfc-editor.org/rfc/rfc4340

mod connection;
mod table;
mod wire;

#[cfg(test)]
mod tests;

pub use connection::*;
pub use table::*;
pub use wire::*;
