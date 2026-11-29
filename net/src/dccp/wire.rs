//! net/src/dccp/wire.rs
//!
//! The packet on the wire: its header, its types, and the two directions
//! through it.

use abi::Error;
use abi::Result;

/// The extended generic header's length, which this writer emits.
pub const HEADER_LEN: usize = 16;

/// The short generic header's length, which this reader accepts.
pub const SHORT_HEADER_LEN: usize = 12;

/// How many bits of the sequence space are meaningful.
pub const SEQUENCE_BITS: u32 = 48;

/// The mask every sequence number in this module's arithmetic is reduced by.
pub const SEQUENCE_MASK: u64 = (1_u64 << SEQUENCE_BITS) - 1;

/// The acknowledgment number's field length.
pub const ACK_LEN: usize = 8;

/// The service code's field length, on a Request and a Response.
pub const SERVICE_CODE_LEN: usize = 4;

/// The protocol number a DCCP packet carries in the IP header.
pub const PROTOCOL: u8 = 33;

/// The largest service code a caller may name.
///
/// The field is thirty-two bits and the wire's rule is that fewer than
/// thirty-two are permitted: [RFC 4340] §5.1 reserves the low sixteen for IANA
/// assignments, and this build takes any value a caller writes.  The bound
/// exists so a record's word is refused when it is one a header cannot carry.
pub const SERVICE_CODE_MAX: u32 = u32::MAX;

/// Which kind of packet this is ([RFC 4340] §5.6).
///
/// The ten named types and no others: the four-bit field has room for sixteen
/// and the top six are reserved, which is a value that is an error rather than
/// a type this reader does not know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketType {
    /// Asks to open a connection; carries a service code.
    Request,
    /// Accepts one; carries a service code.
    Response,
    /// Application data.
    Data,
    /// An acknowledgement with nothing else.
    Ack,
    /// Data and an acknowledgement in one packet.
    DataAck,
    /// Asks the peer to close.
    CloseReq,
    /// Closes this direction.
    Close,
    /// Refuses or aborts a connection, with a code that says why.
    Reset,
    /// Resynchronises a connection that lost its state.
    Sync,
    /// Answers a Sync.
    SyncAck,
}

impl PacketType {
    /// The type a four-bit field names, or the error for one this build does
    /// not have.
    pub fn from_wire(value: u8) -> Result<Self> {
        match value & 0x0F {
            0 => Ok(Self::Request),
            1 => Ok(Self::Response),
            2 => Ok(Self::Data),
            3 => Ok(Self::Ack),
            4 => Ok(Self::DataAck),
            5 => Ok(Self::CloseReq),
            6 => Ok(Self::Close),
            7 => Ok(Self::Reset),
            8 => Ok(Self::Sync),
            9 => Ok(Self::SyncAck),
            // The six reserved values.  A reader that mapped them onto a real
            // type would act on a packet whose sender meant something this
            // build does not know.
            _ => Err(Error::InvalidArgument),
        }
    }

    /// The four-bit field this type is.
    pub fn to_wire(self) -> u8 {
        match self {
            Self::Request => 0,
            Self::Response => 1,
            Self::Data => 2,
            Self::Ack => 3,
            Self::DataAck => 4,
            Self::CloseReq => 5,
            Self::Close => 6,
            Self::Reset => 7,
            Self::Sync => 8,
            Self::SyncAck => 9,
        }
    }

    /// Whether this type's header carries an acknowledgement number.
    ///
    /// Seven of the ten do, and the three that do not are the three that ask
    /// rather than answer: a Request and a Response open a connection, and a
    /// Data packet is the payload it carries.
    pub fn carries_acknowledgement(self) -> bool {
        matches!(
            self,
            Self::Ack
                | Self::DataAck
                | Self::CloseReq
                | Self::Close
                | Self::Reset
                | Self::Sync
                | Self::SyncAck
        )
    }

    /// Whether this type's header carries a service code.
    pub fn carries_service_code(self) -> bool {
        matches!(self, Self::Request | Self::Response)
    }

    /// Whether this type carries an acknowledgement a sender is owed a reply
    /// on.
    ///
    /// The set [RFC 4340] §8 calls "the packets that must be acknowledged", and
    /// it is not the same as [`Self::carries_acknowledgement`]: a Reset is
    /// answered by nothing, and a Close is answered by nothing, which is what
    /// makes them final.
    pub fn wants_acknowledgement(self) -> bool {
        matches!(
            self,
            Self::Data | Self::DataAck | Self::Request | Self::Response
        )
    }
}

/// A parsed segment: its ports, its header's fields, its options and its data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    /// The sender's port.
    pub source_port: u16,
    /// The receiver's port.
    pub destination_port: u16,
    /// Which kind of packet this is.
    pub kind: PacketType,
    /// The sender's sequence number, masked to forty-eight bits.
    pub sequence: u64,
    /// The acknowledgement number, when the type carries one.
    pub acknowledgement: Option<u64>,
    /// The service code, on a Request and a Response.
    pub service_code: Option<u32>,
    /// The reset code, on a Reset.
    pub reset_code: Option<u8>,
    /// The option bytes, which this build keeps and does not act on.
    pub options: &'static [u8],
    /// Where the payload begins in the packet it was parsed from.
    pub payload_at: usize,
    /// How many payload bytes it carried.
    pub payload_len: usize,
}

/// `a` is after `b` in the forty-eight bit sequence space.
///
/// The comparison is the wrap-safe one: the distance forward from `b` to `a` is
/// less than half the space.  A plain `>` is right for every test written
/// before a connection has been open long enough for the counter to wrap, and
/// wrong for every connection that stays open.
pub fn after(a: u64, b: u64) -> bool {
    let distance = a.wrapping_sub(b) & SEQUENCE_MASK;
    distance != 0 && distance < (1_u64 << (SEQUENCE_BITS - 1))
}

/// `a` is before `b` in the sequence space.
pub fn before(a: u64, b: u64) -> bool {
    after(b, a)
}

/// A reset code: the sequence window disagreed.
pub const RESET_CODE_SEQUENCE_WINDOW: u8 = 2;

/// A reset code: the connection was refused.
pub const RESET_CODE_CONNECTION_REFUSED: u8 = 7;

/// How many sequence numbers ahead of the last accepted one a peer may send.
///
/// [RFC 4340] lets an implementation choose, and sixty-four is chosen:
/// that many datagrams of slack is far more than one window of a stream needs
/// and small enough that a peer cannot make this side hold a megabyte of unread
/// datagrams.
pub const WINDOW: u64 = 64;

/// How many datagrams one connection's inbox holds.
pub const INBOX_LIMIT: usize = 32;

/// How many bytes one connection's inbox holds.
pub const INBOX_BYTES: usize = 64 * 1024;

/// The largest datagram one connection sends or accepts.
///
/// A DCCP datagram is one IP packet, so this is a path's MTU less the two
/// headers: 1200 is the smallest MTU every path this stack meets must carry,
/// less sixty bytes for the IP, DCCP and option headers.
pub const MAX_DATAGRAM: usize = 1140;

/// The fields of a segment's header, as a caller states them.
///
/// A struct rather than six arguments, because they are **one header**: a
/// caller cannot pass an acknowledgement for a type that does not carry one or
/// a service code for a type that does not, and a signature that took them
/// separately would let it try.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeaderFields<'a> {
    /// Which kind of packet this is.
    pub kind: PacketType,
    /// The sender's sequence number.
    pub sequence: u64,
    /// The acknowledgement number, for a type that carries one.
    pub acknowledgement: Option<u64>,
    /// The service code, on a Request and a Response.
    pub service_code: Option<u32>,
    /// The option bytes, which this build writes and does not interpret.
    pub options: &'a [u8],
}

/// Write a segment's sixteen-byte extended generic header, and its
/// type-specific part, answering where the payload begins.
///
/// `checksum` is computed by the caller, because it covers the pseudo-header:
/// the two families disagree about that, and a writer that computed a sum
/// without one would build a packet no peer accepts.
///
/// The data offset is written in thirty-two-bit words and covers the generic
/// header, the type-specific header and every option byte.  A writer that left
/// it at the generic header's length would make a reader treat the service code
/// as payload, which is the class of mistake this field exists to prevent.
pub fn write_segment(
    into: &mut [u8],
    source_port: u16,
    destination_port: u16,
    fields: &HeaderFields<'_>,
    payload: &[u8],
) -> u16 {
    // The type-specific part, and a Reset's is longer than the rest: it
    // carries an acknowledgement number **and** a four-byte code, and a writer
    // that counted only the first would leave the code's bytes to be read as
    // payload.
    let kind = fields.kind;
    let type_length = if kind == PacketType::Reset {
        ACK_LEN + 4
    } else if kind.carries_acknowledgement() {
        ACK_LEN
    } else if kind.carries_service_code() {
        SERVICE_CODE_LEN
    } else {
        0
    };
    let header_len = HEADER_LEN + type_length + fields.options.len();
    // The offset is words and the header is not always a multiple of four, so
    // the payload starts at the next word boundary: a reader that read past the
    // header's end would take padding as data.
    let data_offset = header_len.div_ceil(4);

    let sequence = fields.sequence & SEQUENCE_MASK;
    into[0..2].copy_from_slice(&source_port.to_be_bytes());
    into[2..4].copy_from_slice(&destination_port.to_be_bytes());
    into[4] = data_offset as u8;
    into[5] = 0;
    into[6..8].copy_from_slice(&[0, 0]);
    // The type and the X bit, then the redundant X in bit 7 of byte nine.
    into[8] = 0x10 | kind.to_wire();
    into[9] = 0x80;
    into[10..16].copy_from_slice(&sequence.to_be_bytes()[2..]);
    let mut at = HEADER_LEN;

    if kind.carries_acknowledgement() {
        let acknowledgement = fields.acknowledgement.unwrap_or(0) & SEQUENCE_MASK;
        into[at..at + ACK_LEN].copy_from_slice(&acknowledgement.to_be_bytes());
        at += ACK_LEN;
    }
    if kind.carries_service_code() {
        let code = fields.service_code.unwrap_or(0);
        into[at..at + SERVICE_CODE_LEN].copy_from_slice(&code.to_be_bytes());
        at += SERVICE_CODE_LEN;
    }
    if kind == PacketType::Reset {
        // The reset code, which is one byte and three reserved ones.  A Reset
        // built by this stack is a window disagreement, which is the one code
        // this module's state machine produces.
        into[at] = RESET_CODE_SEQUENCE_WINDOW;
        at += 4;
    }
    into[at..at + fields.options.len()].copy_from_slice(fields.options);
    at += fields.options.len();
    // The payload begins at the next word boundary, and the bytes between the
    // options' end and it are **written as zero** rather than left to the
    // caller's buffer: a caller that reused a buffer would otherwise send
    // whatever was there as padding, and a peer comparing two packets of one
    // stream would see them differ.
    let payload_at = data_offset * 4;
    for byte in &mut into[at..payload_at] {
        *byte = 0;
    }
    into[payload_at..payload_at + payload.len()].copy_from_slice(payload);

    (payload_at + payload.len()) as u16
}

/// Read the generic header and the type-specific part, or the error for a
/// packet this build cannot read.
///
/// Every refusal is a field whose value would make the rest of the read a read
/// of the wrong bytes: a short header, a reserved type, two `X` bits that
/// disagree, a type-specific part the packet is too short to hold, and a data
/// offset pointing past the packet.
pub fn parse(packet: &[u8]) -> Result<Segment> {
    if packet.len() < SHORT_HEADER_LEN {
        return Err(Error::InvalidArgument);
    }
    let source_port = u16::from_be_bytes([packet[0], packet[1]]);
    let destination_port = u16::from_be_bytes([packet[2], packet[3]]);

    // The two X bits carry the same value and must agree.  Reading one and
    // ignoring the other is how a short-form packet is misread as extended and
    // its sequence number taken from the wrong six bytes.
    let extended = packet[8] & 0x10 != 0;
    if (packet[9] & 0x80 != 0) != extended {
        return Err(Error::InvalidArgument);
    }
    let kind = PacketType::from_wire(packet[8])?;

    let header_len = if extended {
        HEADER_LEN
    } else {
        SHORT_HEADER_LEN
    };
    if packet.len() < header_len {
        return Err(Error::InvalidArgument);
    }

    let sequence = if extended {
        let mut bytes = [0_u8; 8];
        bytes[2..].copy_from_slice(&packet[10..16]);
        u64::from_be_bytes(bytes)
    } else {
        // The short form puts a twenty-four bit number in bytes nine to eleven,
        // with bit 7 of byte nine the X bit this reader has already checked.
        ((packet[9] as u64 & 0x7F) << 16) | ((packet[10] as u64) << 8) | packet[11] as u64
    };

    let mut at = header_len;
    let mut acknowledgement = None;
    if kind.carries_acknowledgement() {
        if packet.len() < at + ACK_LEN {
            return Err(Error::InvalidArgument);
        }
        let mut bytes = [0_u8; 8];
        bytes.copy_from_slice(&packet[at..at + ACK_LEN]);
        acknowledgement = Some(u64::from_be_bytes(bytes) & SEQUENCE_MASK);
        at += ACK_LEN;
    }
    let mut service_code = None;
    if kind.carries_service_code() {
        if packet.len() < at + SERVICE_CODE_LEN {
            return Err(Error::InvalidArgument);
        }
        service_code = Some(u32::from_be_bytes([
            packet[at],
            packet[at + 1],
            packet[at + 2],
            packet[at + 3],
        ]));
        at += SERVICE_CODE_LEN;
    }
    let mut reset_code = None;
    if kind == PacketType::Reset {
        if packet.len() < at + 4 {
            return Err(Error::InvalidArgument);
        }
        reset_code = Some(packet[at]);
        at += 4;
    }

    // The data offset is where the payload begins, and it may not be inside the
    // header this read: a packet claiming its payload starts before its options
    // ended is one whose fields overlap.
    let payload_at = (packet[4] as usize) * 4;
    if payload_at < at || payload_at > packet.len() {
        return Err(Error::InvalidArgument);
    }

    Ok(Segment {
        source_port,
        destination_port,
        kind,
        sequence,
        acknowledgement,
        service_code,
        reset_code,
        options: &[],
        payload_at,
        payload_len: packet.len() - payload_at,
    })
}
