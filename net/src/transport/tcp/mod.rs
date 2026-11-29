//! net/src/transport/tcp/mod.rs
//!
//! TCP: the stream that a handshake opens, an acknowledgement carries, and an
//! orderly close shuts.
//!
//! ## The layout
//!
//! ```text
//! IPv4    ver|ihl, tos, total_length, … protocol=6
//! TCP     source_port[2] destination_port[2]
//!         sequence[4] acknowledgement[4]
//!         offset|reserved[1] flags[1]
//!         window[2] checksum[2] urgent[2]      20 bytes
//! data[…]
//! ```
//!
//! ## The state machine, and what it does not do
//!
//! A connection is the states a stream moves through, [`State`], from a
//! handshake to an orderly close, and each move is one of this module's
//! methods with one injected `send` callback, which is where the bytes go.
//! The callback is the module's whole output: the state machine computes the
//! segment, the caller decides what a segment is for this connection's wire.
//! That is what makes a loopback exchange and a frame through the card the
//! same state machine with two callers, and what makes every move here a
//! host test without a device in it.
//!
//! What it does not do is deliberate: **no flow control**.  A peer's window is
//! carried but never enforced, because the receive buffer is this stack's own
//! bound and a peer that sent past it is a peer whose segments the sequence
//! check already drops.
//!
//! ## Retransmission, and the clock it needs
//!
//! A segment can be lost, and a stream that never sent one again is a stream
//! that hangs forever on the first loss.  [`Connection::retransmit`] is the
//! answer: the segments this side sent and the peer has not acknowledged are
//! kept, oldest first, and one that has waited past the timeout is handed back
//! to the caller to send again with the timeout doubled, which is [RFC 6298]'s
//! exponential backoff.  Five attempts is where this stack gives up, which is
//! the same order as the retransmission count the common stacks use.
//!
//! A timeout is a duration, and a duration in ticks is a duration in a unit
//! this crate would have to guess: the kernel's clock runs at ten kilohertz,
//! and a constant written for a hundred-hertz clock is a schedule a hundred
//! times too fast.  So the unit here is **microseconds**, and the connection
//! does not read a clock at all.  [`Connection::advance`] is how it is told the
//! time, by the caller whose clock it is.  That keeps every move here a host
//! test with a clock the test owns, and it is why a lost segment is a test
//! rather than something only a bad network finds.
//!
//! [RFC 6298]: https://www.rfc-editor.org/rfc/rfc6298
//!
//! ## What a segment refuses
//!
//! The checksum is mandatory, and TCP has no zero field that means "not
//! summed".
//!
//! ## Out of order, and why it is held rather than dropped
//!
//! A wire may reorder, and a stack that dropped every segment that arrived
//! early would ask the peer to send it again and again until the gap filled,
//! which is a stream whose speed is the round trip's.  So a segment ahead of
//! the expected position is held in [`Connection::out_of_order`], answered
//! with the duplicate acknowledgement that names the hole, and the moment the
//! gap closes, every held segment that now fits is appended in sequence
//! order.  The inbox is therefore always a prefix of the peer's stream, which
//! is what lets a reader take bytes without learning that anything was
//! reordered at all.
//!
//! A segment that starts *before* the expected position and runs past it is
//! trimmed rather than dropped: that is what a peer's retransmission after a
//! partial loss looks like, and the bytes past the expected position are new.
//!
//! The bound is [`MAX_OUT_OF_ORDER`], and a full cache drops the newest
//! segment rather than growing: what fills it is a peer's word, and a peer
//! that opened sixty-four holes has already offered this stack more than a
//! stream it intends to finish.

use crate::address::Address;
use crate::ethernet::get_u16;
use crate::ethernet::put_u16;
use crate::ipv4::PROTOCOL_TCP;
use crate::ipv4::checksum_of;

/// The TCP header's length, with no options.
pub const HEADER_LEN: usize = 20;

/// `FIN`: the sender is done sending.
pub const FLAG_FIN: u8 = 0x01;
/// `SYN`: the sender is opening.
pub const FLAG_SYN: u8 = 0x02;
/// `RST`: the sender is refusing.
pub const FLAG_RST: u8 = 0x04;
/// `PSH`: the sender wants the data delivered now.
pub const FLAG_PSH: u8 = 0x08;
/// `ACK`: the acknowledgement field means something.
pub const FLAG_ACK: u8 = 0x10;

/// The timeout a first retransmission waits, in microseconds.
///
/// [RFC 6298] section 2.1's initial value is one second, and this stack keeps
/// it rather than measuring a round trip: one exchange per boot is not a
/// sample, and a smoothed estimate from a single measurement is a number that
/// looks measured and is not.
///
/// [RFC 6298]: https://www.rfc-editor.org/rfc/rfc6298
pub const RTO_INITIAL_MICROS: u64 = 1_000_000;

/// The floor a measured round trip may set the timeout to, in microseconds.
///
/// [RFC 6298] section 2.4's: a measured round trip is at least a millisecond,
/// because a smaller number is a measurement of the clock rather than of the
/// path and would make the timeout so short that every segment is
/// retransmitted before its acknowledgement could arrive.
///
/// [RFC 6298]: https://www.rfc-editor.org/rfc/rfc6298
pub const RTO_FLOOR_MICROS: u64 = 1_000;

/// The longest a retransmission may wait, in microseconds.
///
/// The same section's ceiling, sixty seconds.  Without it, five doublings
/// would put the last attempt half an hour away, and a stream that is not
/// going to work would hold its caller for most of a boot.
pub const RTO_MAX_MICROS: u64 = 60_000_000;

/// How many times one segment is sent before the stream is abandoned.
///
/// Five attempts at one, two, four, eight and sixteen seconds is thirty-one
/// seconds before giving up, which is the order the common stacks' longer
/// schedules land at.  A stream that cannot carry a segment in half a minute
/// is not going to, and a caller waiting longer has been told nothing.
pub const MAX_ATTEMPTS: u8 = 5;

/// How many unacknowledged segments one connection holds.
///
/// This stack has no send window, so the queue is the only thing standing
/// between a peer that stopped acknowledging and a program that keeps
/// writing: every byte written before an acknowledgement is a byte this
/// connection keeps a copy of.  Sixteen segments is the bound, and a full
/// queue refuses the write with a zero rather than growing, which is the same
/// "nothing was carried, ask again" a full pipe answers with.
pub const MAX_UNACKNOWLEDGED: usize = 16;

/// The congestion window a stream starts with, in bytes.
///
/// [RFC 6928] raises the initial window to ten segments, which is what a
/// modern sender uses: it is large enough that a short transfer finishes
/// without waiting for an acknowledgement to grow it, and small enough that ten
/// segments of a link are not a burst a router notices.  Ten of [`MSS_DEFAULT`]
/// is what this is written as, because the number the RFC states is segments
/// and the number this stack counts in is bytes.
///
/// [RFC 6928]: https://www.rfc-editor.org/rfc/rfc6928
pub const INITIAL_CWND: usize = 10 * MSS_DEFAULT;

/// The largest congestion window this stack grows to, in bytes.
///
/// A window is a sender's estimate of a path's capacity, and this stack's
/// exchanges are a loopback and a user-mode network: without a ceiling, a long
/// transfer to a peer that acknowledges everything would grow the window to a
/// number that describes nothing.  Sixty-four kilobytes is past any exchange
/// this tree carries and inside what the receive side can hold.
pub const MAX_CWND: usize = 64 * 1024;

/// How many duplicate acknowledgements a loss is assumed at.
///
/// [RFC 5681]'s three: a peer that has received a segment past a gap sends the
/// same acknowledgement again, and three of them is what a single lost segment
/// produces while a reordered pair produces two.
///
/// [RFC 5681]: https://www.rfc-editor.org/rfc/rfc5681
pub const DUPLICATE_ACKS: u8 = 3;

/// How many segments ahead of the expected position one connection holds.
///
/// A peer that opens holes in its own stream is choosing how much of this
/// machine's memory to spend, so the number is this stack's and not the
/// peer's.  Sixty-four is far more than any window this stack advertises can
/// produce on a wire that reorders a little, and a cache that is full drops
/// the newest segment, which the peer will send again when its own
/// retransmission timer fires.
pub const MAX_OUT_OF_ORDER: usize = 64;

/// The window this stack advertises.
///
/// Carried, never enforced: the receive buffer a connection keeps is this
/// stack's own bound, and a peer that sent past it would be a peer whose
/// segments this stack already drops by sequence.  Eight kilobytes is room
/// for every exchange this stack carries and a number a reader can compare
/// against the buffer it advertises for.
pub const WINDOW: u16 = 8192;

/// The default largest payload one segment carries.
///
/// A segment is not a frame, and a stream is not a datagram: what a write
/// bytes becomes is a run of segments whose payloads fit the path, and this is
/// the payload that fits a fifteen-hundred-byte Ethernet frame with both
/// headers and no options, `1500 - 20 - 20`.  A sender that wrote a segment
/// longer than this produced a frame the card could not carry, which is the
/// defect this constant exists for: the first version sent every write as
/// **one** segment, so a hundred-kilobyte write built a hundred-kilobyte frame
/// and the driver's ring refused it with no stream-level answer at all.
pub const MSS_DEFAULT: usize = 1460;

/// The smallest segment this stack will build.
///
/// Below this the headers dominate and a stream of tiny segments is a stream
/// paying a header per few bytes.  A path that claims to carry less than this
/// is a path a peer stated wrongly, and [RFC 1122] says a host may refuse to
/// shrink past it rather than fragment into uselessness.
///
/// [RFC 1122]: https://www.rfc-editor.org/rfc/rfc1122
pub const MIN_MSS: usize = 128;

/// How long a closed four-tuple is held, in microseconds.
///
/// [RFC 793]'s `2 * MSL`, and this stack's MSL is thirty seconds, which is the
/// value [RFC 1122] states as the floor a host must assume when it does not
/// know the path.  The state exists so that a peer's retransmitted finish,
/// arriving after the close, lands on a stream that answers it instead of on a
/// port nothing owns, which this stack answers with a reset.
///
/// [RFC 793]: https://www.rfc-editor.org/rfc/rfc793
/// [RFC 1122]: https://www.rfc-editor.org/rfc/rfc1122
pub const TIME_WAIT_MICROS: u64 = 60_000_000;

/// The states a connection moves through, in the order a stream does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Nothing has happened yet, or the close has finished.
    Closed,
    /// A client's handshake is out, and the answer has not come.
    SynSent,
    /// A server's handshake is out, and the client's answer has not come.
    SynReceived,
    /// The stream is open in both directions.
    Established,
    /// This side sent its finish and the peer has not acknowledged it yet.
    ///
    /// The half of the close this stack used to fold into one state: a FIN
    /// that is still unacknowledged has to be retransmitted, and one the peer
    /// has acknowledged does not, so the two are different jobs and
    /// [RFC 793] gives them different names.
    FinWait,
    /// The peer acknowledged this side's finish, and its own has not arrived.
    ///
    /// Nothing is sent from here and nothing is retransmitted: this side is
    /// done, and what it waits for is the peer saying the same.  A stream in
    /// this state can wait indefinitely and that is correct, which is why the
    /// table's ``a stream that never moves again`` reading has to treat it as
    /// alive.
    FinWait2,
    /// The peer is done sending; this side's finish has not gone out.
    CloseWait,
    /// Both sides sent a finish, and this side's has not been acknowledged.
    ///
    /// The crossing case: the peer's finish arrived before this side's was
    /// acknowledged, so both are in flight and the stream is not done until
    /// this side's own is.  [RFC 793] calls it `CLOSING`; a stack without it
    /// treated the crossing as an ordinary [`State::FinWait`] and lost the
    /// acknowledgement it was still owed.
    Closing,
    /// Both sides are done and this side's finish is the last unacknowledged
    /// one.
    LastAck,
    /// The close is over, and the four-tuple is held so a duplicate finish is
    /// answered rather than refused.
    ///
    /// Two times the longest segment lifetime, [RFC 793]'s rule.  A stream
    /// that went straight to [`State::Closed`] would let the table forget the
    /// four-tuple, and a peer's retransmitted FIN, arriving afterwards, would
    /// be a segment for a port nothing owns: this stack answers those with a
    /// reset, which is a close the peer did not ask for.
    TimeWait,
}

/// A TCP segment, as this stack reads one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub source_port: u16,
    pub destination_port: u16,
    /// The sender's position in its own stream.
    pub sequence: u32,
    /// The sender's acknowledgement of this stream.
    pub acknowledgement: u32,
    /// The flags the segment carries: [`FLAG_SYN`], [`FLAG_ACK`], and the
    /// rest.
    pub flags: u8,
    /// The peer's advertised window, which bounds what this side may send.
    pub window: u16,
    /// How many data bytes the segment carries.
    ///
    /// The bytes **past the header**, which is not the packet's length less
    /// [`HEADER_LEN`]: a segment may carry options, and a reader that took the
    /// whole packet for data would count them as the peer's bytes and deliver
    /// a stream's first segment twenty bytes too long.  The header's own
    /// length is `data offset`, and [`parse`] subtracts it.
    pub payload_len: usize,
    /// Where the data starts in the packet, in bytes.
    ///
    /// `data offset` times four, and [`HEADER_LEN`] for a segment with no
    /// options.  A caller that hands the whole packet to
    /// [`Connection::receive`] needs this: that function's `payload` is the
    /// segment's data and not its header, and passing the packet is the defect
    /// this field exists to make visible at the call site.
    pub payload_at: usize,
    /// The largest segment the sender says it can receive, if it said.
    ///
    /// The MSS option's value from a SYN, and `None` from any segment that did
    /// not carry one.  A SYN without the option is a peer using [RFC 1122]'s
    /// default of 536 bytes for an address it does not know, which is the
    /// number a stream that learned nothing has to assume.
    ///
    /// [RFC 1122]: https://www.rfc-editor.org/rfc/rfc1122
    pub mss: Option<u16>,
}

impl Segment {
    /// A segment built from the fields a caller has, with the rest at their
    /// defaults.
    ///
    /// The defaults are the ones a segment with **no options** has: the data
    /// starts at [`HEADER_LEN`], nothing is stated about a receive buffer, and
    /// the payload is whatever the caller says it carried.  A caller that has
    /// a real packet should use [`parse`], which reads all of it; this exists
    /// for the caller that is composing or simulating a segment and should not
    /// have to restate four fields every time the struct grows one.
    pub const fn new(
        source_port: u16,
        destination_port: u16,
        sequence: u32,
        acknowledgement: u32,
        flags: u8,
        window: u16,
        payload_len: usize,
    ) -> Self {
        Self {
            source_port,
            destination_port,
            sequence,
            acknowledgement,
            flags,
            window,
            payload_len,
            payload_at: HEADER_LEN,
            mss: None,
        }
    }
}

/// Write a segment: header, data, and the checksum over both and the
/// pseudo-header their packet names.
///
/// The caller's buffer is the segment's: [`HEADER_LEN`] + `data.len()`
/// bytes, written at the start of `into`.
#[allow(clippy::too_many_arguments)]
pub fn write_segment(
    into: &mut [u8],
    source: [u8; 4],
    destination: [u8; 4],
    source_port: u16,
    destination_port: u16,
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
    window: u16,
    data: &[u8],
) {
    write_segment_with_mss(
        into,
        source,
        destination,
        source_port,
        destination_port,
        sequence,
        acknowledgement,
        flags,
        window,
        data,
        // A SYN states this side's largest segment, and only a SYN: the
        // option is a handshake's, and a peer that saw one on a data segment
        // would be a peer reading a header it did not expect.
        (flags & FLAG_SYN != 0).then_some(MSS_DEFAULT as u16),
    );
}

/// Write a segment, stating `mss` in the option field when it is given.
///
/// [`write_segment`] is this with the SYN's own rule; this exists so a caller
/// that is building a **fault** can put an option on a segment whose flags do
/// not say SYN, which is what a probe needs to tell "the data offset is read"
/// from "the flags happen to make the header longer".
#[allow(clippy::too_many_arguments)]
pub fn write_segment_with_mss(
    into: &mut [u8],
    source: [u8; 4],
    destination: [u8; 4],
    source_port: u16,
    destination_port: u16,
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
    window: u16,
    data: &[u8],
    mss: Option<u16>,
) {
    let header = match mss {
        Some(mss) => write_mss_option(into, mss),
        None => HEADER_LEN,
    };
    let length = fill_segment(
        into,
        header,
        source_port,
        destination_port,
        sequence,
        acknowledgement,
        flags,
        window,
        data,
    );
    let sum = checksum_of(&[
        &pseudo_header(source, destination, length),
        &into[..length as usize],
    ]);
    put_u16(into, 16, sum);
}

/// Write the MSS option into the header's option field, answering the header's
/// length.
///
/// Four bytes, which keeps the header a whole number of words: a kind, a
/// length of four, and the value.  The header then occupies six words rather
/// than five, which is why every writer takes its length from this and not
/// from [`HEADER_LEN`].
fn write_mss_option(into: &mut [u8], mss: u16) -> usize {
    into[HEADER_LEN] = OPTION_MSS;
    into[HEADER_LEN + 1] = 4;
    put_u16(into, HEADER_LEN + 2, mss);
    HEADER_LEN + 4
}

/// Fill in every field of a segment whose options have already been written,
/// answering the segment's length.
///
/// The checksum is **not** computed here: the two families' pseudo-headers
/// differ in length and content, so a body that summed one of them would be a
/// body that silently wrote an IPv4 sum into an IPv6 segment.  It leaves the
/// field zero, which is what the computation reads it as, and each writer sums
/// its own.
#[allow(clippy::too_many_arguments)]
fn fill_segment(
    into: &mut [u8],
    header: usize,
    source_port: u16,
    destination_port: u16,
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
    window: u16,
    data: &[u8],
) -> u16 {
    let length = (header + data.len()) as u16;
    put_u16(into, 0, source_port);
    put_u16(into, 2, destination_port);
    into[4..8].copy_from_slice(&sequence.to_be_bytes());
    into[8..12].copy_from_slice(&acknowledgement.to_be_bytes());
    // The data offset is the header's length in four-byte words, which is what
    // lets a reader find the data past an option.
    into[12] = ((header / 4) as u8) << 4;
    into[13] = flags;
    put_u16(into, 14, window);
    put_u16(into, 16, 0);
    put_u16(into, 18, 0);
    into[header..header + data.len()].copy_from_slice(data);
    length
}

/// Write a segment over IPv6, with its checksum over the forty-byte
/// pseudo-header.
///
/// Every field but the checksum is the same as [`write_segment`]'s; the sum
/// is a different one because IPv6's pseudo-header is forty bytes where
/// IPv4's is twelve, and a segment written with the wrong one has a checksum
/// every peer on its wire discards.
#[allow(clippy::too_many_arguments)]
pub fn write_segment6(
    into: &mut [u8],
    source: crate::ipv6::Addr,
    destination: crate::ipv6::Addr,
    source_port: u16,
    destination_port: u16,
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
    window: u16,
    data: &[u8],
) {
    let header = if flags & FLAG_SYN != 0 {
        write_mss_option(into, MSS_DEFAULT as u16)
    } else {
        HEADER_LEN
    };
    let length = fill_segment(
        into,
        header,
        source_port,
        destination_port,
        sequence,
        acknowledgement,
        flags,
        window,
        data,
    );
    let sum = crate::ipv6::checksum_with_pseudo(
        source,
        destination,
        crate::ipv6::NEXT_TCP,
        &into[..length as usize],
    );
    put_u16(into, 16, sum);
}

/// Read the segment at the start of an IPv6 packet's payload.
///
/// The checksum is verified over IPv6's pseudo-header, and like
/// [`write_segment6`] this is a second function rather than the IPv4 one with
/// a flag: the bytes the two sums cover differ in length and content, and a
/// reader that guessed which to use would accept a segment no peer sent.
pub fn parse6(
    packet: &[u8],
    source: crate::ipv6::Addr,
    destination: crate::ipv6::Addr,
) -> Option<Segment> {
    let data_offset = header_len(packet)?;
    // Over IPv6 the packet is exactly the segment: the header's payload
    // length says so, and nothing pads it the way Ethernet pads a short
    // frame, which is why the whole slice is what the sum covers.
    if crate::ipv6::checksum_with_pseudo(source, destination, crate::ipv6::NEXT_TCP, packet) != 0 {
        return None;
    }
    Some(Segment {
        source_port: get_u16(packet, 0),
        destination_port: get_u16(packet, 2),
        sequence: u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]),
        acknowledgement: u32::from_be_bytes([packet[8], packet[9], packet[10], packet[11]]),
        flags: packet[13],
        window: get_u16(packet, 14),
        payload_len: packet.len() - data_offset,
        payload_at: data_offset,
        mss: mss_option(&packet[HEADER_LEN..data_offset]),
    })
}

/// The twelve bytes the checksum sums before the segment: both addresses, a
/// zero byte, the protocol, and the segment's length.
fn pseudo_header(source: [u8; 4], destination: [u8; 4], length: u16) -> [u8; 12] {
    let mut header = [0_u8; 12];
    header[0..4].copy_from_slice(&source);
    header[4..8].copy_from_slice(&destination);
    header[8] = 0;
    header[9] = PROTOCOL_TCP;
    header[10..12].copy_from_slice(&length.to_be_bytes());
    header
}

/// Read the segment at the start of an IPv4 packet's payload, or `None`
/// when it is not one this stack can interpret.
///
/// The checksum is mandatory here, UDP's zero field has no TCP twin, and
/// the data offset is checked against the packet's length, because a header
/// that claimed more words than the packet holds is a segment that ends
/// before it begins.
/// How many bytes a SYN's header occupies, MSS option included.
///
/// A SYN carries the option and every other segment does not, so a caller that
/// reserves room for a **segment** has to know which it is building.  The
/// number is [`HEADER_LEN`] plus the option's four bytes, and it is a constant
/// rather than arithmetic at each call site because a buffer one byte short is
/// an out-of-bounds write and not a short segment.
pub const SYN_HEADER_LEN: usize = HEADER_LEN + 4;

/// The kind number of the MSS option, [RFC 9293]'s.
///
/// Two bytes of kind and length, then the value: the peer's receive buffer's
/// largest segment, which is what a sender's segment size must not exceed.
///
/// [RFC 9293]: https://www.rfc-editor.org/rfc/rfc9293
pub const OPTION_MSS: u8 = 2;

/// How many bytes a segment's header occupies, from the data offset.
///
/// The `data offset` field is the high nibble of byte twelve, counted in
/// **four-byte words**, so the header's length in bytes is that number times
/// four.  A value below five is a header shorter than the fixed part, which is
/// a segment no peer sent; a value past the packet is a header that claims
/// bytes the packet does not have.  Both are refused, because a reader that
/// took either would index past what it was given.
fn header_len(packet: &[u8]) -> Option<usize> {
    if packet.len() < HEADER_LEN {
        return None;
    }
    let words = (packet[12] >> 4) as usize;
    let length = words * 4;
    if length < HEADER_LEN || length > packet.len() {
        return None;
    }
    Some(length)
}

/// The MSS option's value, if `options` carries one.
///
/// Every option is a kind byte alone (end, no-op) or a kind, a length and the
/// bytes between; a length below two would make the walk step nowhere and a
/// kind of zero ends the list.  Both are [RFC 9293]'s rules, and both are why
/// this cannot be a search for the byte `2`: a value byte of an earlier option
/// may be `2` itself, and reading it as the kind would report a segment size
/// from a number that means something else entirely.
///
/// [RFC 9293]: https://www.rfc-editor.org/rfc/rfc9293
fn mss_option(options: &[u8]) -> Option<u16> {
    let mut at = 0;
    while at < options.len() {
        match options[at] {
            // End of the option list, and the no-op that pads an alignment.
            0 => return None,
            1 => {
                at += 1;
                continue;
            }
            kind => {
                let length = *options.get(at + 1)? as usize;
                // A length below two is a walk that never advances; one past
                // the buffer is an option the sender did not finish.
                if length < 2 || at + length > options.len() {
                    return None;
                }
                if kind == OPTION_MSS && length == 4 {
                    return Some(get_u16(options, at + 2));
                }
                at += length;
            }
        }
    }
    None
}

/// Read the segment at the start of an IPv4 packet's payload.
pub fn parse(packet: &[u8], source: [u8; 4], destination: [u8; 4]) -> Option<Segment> {
    let data_offset = header_len(packet)?;
    if checksum_of(&[
        &pseudo_header(source, destination, packet.len() as u16),
        packet,
    ]) != 0
    {
        return None;
    }

    Some(Segment {
        source_port: get_u16(packet, 0),
        destination_port: get_u16(packet, 2),
        sequence: u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]),
        acknowledgement: u32::from_be_bytes([packet[8], packet[9], packet[10], packet[11]]),
        flags: packet[13],
        window: get_u16(packet, 14),
        // The bytes past the **header**, which is not the packet less
        // [`HEADER_LEN`]: a segment that carried options would otherwise count
        // them as the peer's data, and the first segment of a stream would
        // arrive with a header's worth of bytes in front of its payload.
        payload_len: packet.len() - data_offset,
        payload_at: data_offset,
        mss: mss_option(&packet[HEADER_LEN..data_offset]),
    })
}

/// What one received segment meant to the connection it arrived for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Nothing a caller acts on: an acknowledgement, or a state move the
    /// connection made on its own.
    None,
    /// The handshake completed, or the last acknowledgement of a close
    /// landed: the connection is [`State::Established`] or [`State::Closed`].
    Settled,
    /// The peer sent `usize` data bytes, now in the connection's inbox.
    Data(usize),
    /// The peer is done sending, and the data before its finish is in the
    /// inbox.
    PeerFinished,
}

/// One segment the state machine computed, waiting for its wire.
///
/// The state machine's whole output is a list of these: a move returns what
/// it sent, and the caller, a loopback exchange that delivers to the
/// peer's own state machine, or a frame through the card, decides where a
/// segment goes.  Returning them rather than sending them from inside is
/// what keeps the machine pure: no callback, no re-entry into a caller's
/// own lock, and every byte a connection emitted is a value the caller can
/// carry, drop, or test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub sequence: u32,
    pub acknowledgement: u32,
    pub flags: u8,
    /// The receive window this side advertised in the segment.
    ///
    /// Carried rather than restated by the writer, because the number is a
    /// fact about this connection's buffers at the moment the segment was
    /// built: a writer that put a constant there would advertise room it may
    /// not have, and the peer would fill it.
    pub window: u16,
    pub payload: alloc::vec::Vec<u8>,
}

/// One end of a stream: the states, the sequence numbers, and the data the
/// peer has sent that this side has not taken.
///
/// The connection is the state machine and its buffers in one, and every
/// move takes the `send` callback, which is why nothing here can send a
/// segment the caller did not see.
pub struct Connection {
    state: State,
    local_port: u16,
    remote: (Address, u16),
    /// The position this side sends from: advanced by every byte the peer's
    /// acknowledgement covers, with SYN and FIN each counting as one.
    sequence: u32,
    /// The position this side expects the peer to send from.
    acknowledgement: u32,
    inbox: alloc::vec::Vec<u8>,
    /// Whether this side has said it is done sending.
    finished: bool,
    /// The segments this side sent and the peer has not acknowledged, oldest
    /// first.
    ///
    /// A sent segment that is forgotten cannot be sent again, so the queue is
    /// the retransmission: an entry leaves when an acknowledgement covers its
    /// last byte, and one that waits past its deadline is handed back to the
    /// caller.  The queue is bounded by [`MAX_UNACKNOWLEDGED`] because a
    /// connection that keeps every unacknowledged segment is a connection a
    /// peer's silence spends memory on.
    unacknowledged: alloc::vec::Vec<Unacknowledged>,
    /// The time this side was last told, in microseconds.
    ///
    /// [`Connection::advance`] sets it.  A move that needs a deadline reads
    /// it rather than calling a clock, which is what lets a test own the
    /// time: the module has no clock and asks for none.
    now: u64,
    /// The timeout the next retransmission waits, which doubles with each
    /// attempt at the same position.
    timeout: u64,
    /// The smoothed round trip, in microseconds.
    ///
    /// [RFC 6298] section 2's `SRTT`: an exponential moving average whose
    /// weight is seven eighths, so one slow round trip moves the estimate a
    /// little and a path that changed moves it within a few.  `None` until a
    /// measurement exists, because the first one is the estimate rather than a
    /// sample to average.
    ///
    /// [RFC 6298]: https://www.rfc-editor.org/rfc/rfc6298
    srtt: Option<u64>,
    /// The smoothed round trip's variance, in microseconds.
    ///
    /// Section 2's `RTTVAR`, the mean deviation.  The timeout is `SRTT + 4 *
    /// RTTVAR` with a floor, which is what makes it track a path that got
    /// noisier rather than only one that got slower.
    rttvar: u64,
    /// How many times the oldest unacknowledged segment has been sent.
    attempts: u8,
    /// When the [`State::TimeWait`] hold began, in the caller's clock.
    ///
    /// `None` everywhere else, and the one place a connection's deadline is
    /// about a state rather than about a segment: the close is over, and the
    /// entry stays so a late finish is answered.
    time_wait_since: Option<u64>,
    /// The segments the peer sent ahead of the position this side expects,
    /// held until the gap before them fills.
    ///
    /// Sorted by sequence and never overlapping the inbox: an entry here is a
    /// run of the peer's stream that starts after the gap.  When the gap
    /// fills, [`Connection::deliver_in_order`] moves every entry that now
    /// touches the inbox into it, so the inbox stays a prefix of the peer's
    /// stream and a reader never learns that anything was reordered.
    out_of_order: alloc::vec::Vec<Held>,
    /// The congestion window: how many bytes this side may have in flight.
    ///
    /// This side's estimate of the path's capacity, in bytes, which is the
    /// number [`Connection::in_flight`] is compared against.  It starts at
    /// [`INITIAL_CWND`] and moves on the two events a sender learns from: an
    /// acknowledgement, which says the path carried what was sent, and a loss,
    /// which says it did not.
    cwnd: usize,
    /// The window slow start grows to before it switches to congestion
    /// avoidance.
    ///
    /// [RFC 5681]'s `ssthresh`: below it the window doubles per round trip,
    /// because a path that has not lost anything yet is one with room to
    /// spare; above it the window grows by one segment per round trip, because
    /// the only evidence of more room is a slow trickle of acknowledgements.
    ///
    /// [RFC 5681]: https://www.rfc-editor.org/rfc/rfc5681
    ssthresh: usize,
    /// How many acknowledgements in a row named the same position.
    ///
    /// Three of them without new data is a gap the peer has counted, which is
    /// [RFC 5681]'s fast retransmit: the sender knows a segment is lost without
    /// waiting for its timer, and retransmits at once.
    ///
    /// [RFC 5681]: https://www.rfc-editor.org/rfc/rfc5681
    duplicates: u8,
    /// The largest payload the path is known to carry, in bytes.
    ///
    /// Path-MTU discovery's answer, and [`MSS_DEFAULT`] until something says
    /// otherwise.  It lives on the connection rather than on the table
    /// because a path is a property of one four-tuple: a stream to one peer
    /// may cross a link a stream to another does not.
    path_mss: usize,
    /// How many bytes the peer says its receive buffer has room for.
    ///
    /// The window its segments advertise, kept because it is a bound on this
    /// side's sending and not a fact about this side's buffers.  The two
    /// numbers were one constant for a while, [`WINDOW`] carried out and
    /// never read in, and a sender that ignores this one sends past what the
    /// peer said it would take.
    peer_window: usize,
    /// What a program changed about this socket, by `SetSockOpt`.
    ///
    /// Two of the four options act on a stream and two on a bind; the two that
    /// act here are [`crate::options::Options::receive_buffer`], which is the
    /// window every segment advertises, and
    /// [`crate::options::Options::send_buffer`], which is the congestion
    /// window a write starts with.  Held on the connection and not on the
    /// table because a socket is one connection: two streams to two peers may
    /// be told different buffer sizes by the same program.
    options: crate::options::Options,
}

/// One segment waiting for its acknowledgement.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Unacknowledged {
    /// The sequence number of this segment's first byte, which is what an
    /// acknowledgement has to cover before it leaves the queue.
    sequence: u32,
    /// The sequence number one past its last byte, with SYN and FIN each
    /// counting as one.  An acknowledgement at or past this retires the entry.
    end: u32,
    flags: u8,
    payload: alloc::vec::Vec<u8>,
    /// The time this copy was sent, in microseconds of the caller's clock.
    sent_at: u64,
    /// Whether this copy has been sent more than once.
    ///
    /// [RFC 6298] section 3's Karn rule: an acknowledgement of a segment that
    /// was retransmitted cannot say **which** copy it acknowledges, so the
    /// round trip it appears to measure may be one that never happened.  Such
    /// a segment contributes no sample, and the timeout keeps its backoff.
    ///
    /// [RFC 6298]: https://www.rfc-editor.org/rfc/rfc6298
    retransmitted: bool,
}

/// One segment held ahead of the gap.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Held {
    /// Where this run starts in the peer's stream.
    sequence: u32,
    data: alloc::vec::Vec<u8>,
}

/// What a retransmission check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Retransmission {
    /// Nothing is due: either the queue is empty or the oldest segment has
    /// not waited its timeout.
    Idle,
    /// A segment waited past its timeout, and these are the bytes to send
    /// again.  The timeout has already doubled.
    Again(alloc::vec::Vec<Outgoing>),
    /// The oldest segment has been sent every way this stack sends it and
    /// nothing came back.  The connection is now [`State::Closed`], and a
    /// caller's next read or write sees a stream that ended rather than one
    /// that will never move.
    Abandoned,
}

/// Whether an acknowledgement covers a segment's last byte.
///
/// The comparison is the difference, so a segment that ends one past the
/// wrap is covered by an acknowledgement of zero, which is the case a plain
/// `>=` gets wrong.
fn acknowledges(acknowledgement: u32, end: u32) -> bool {
    acknowledgement.wrapping_sub(end) as i32 >= 0
}

/// Whether `a` comes before `b` in a sequence's own arithmetic.
///
/// Sequence numbers wrap, so a plain `<` is wrong at the wrap: the comparison
/// is on the difference, and [RFC 1982]'s rule is that a difference of half
/// the space or more is the other way round.  This stack never has two
/// numbers that far apart for one connection, and the wrapping difference is
/// still the honest test for the ones it has.
///
/// [RFC 1982]: https://www.rfc-editor.org/rfc/rfc1982
fn seq_before(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) < 0
}

// The connection's methods, split by what they do.  Each child adds one
// `impl Connection` block, and a child sees this module's private fields
// because a child module may reach its parent's items.
mod flow;
mod measure;
mod options;
mod positions;
mod receive;
mod retransmit;
mod send;
mod state;

#[cfg(test)]
mod tests;
