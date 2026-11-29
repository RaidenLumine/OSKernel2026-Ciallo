//! kernel/src/net/probes/path.rs
//!
//! The path probes: boot-time exchanges that prove this layer on a machine.
//!
//! One group per file, because a probe is an exchange a reader follows
//! end to end, and twenty-three of them in one file was a list rather
//! than a document.

use crate::net::core::INTERFACE;
use crate::net::core::TCP;
use crate::net::core::hardware_for_v4;
use crate::net::demux4::demux;
use crate::net::demux6::demux_ipv6;
use crate::net::tcp::tcp_accept;
use crate::net::tcp::tcp_close;
use crate::net::tcp::tcp_connect;
use crate::net::tcp::tcp_listen;

/// Prove that the longest match decides where a frame goes.
///
/// The stack had one gateway and every off-link frame went to it, which is a
/// table with one entry.  A table is only worth having if a **second** entry
/// wins where it should, so the probe adds a route to a prefix that contains a
/// destination the default route also covers, and reads which hardware address
/// the frame is addressed to.
///
/// The two hardware addresses are both in the ARP cache and both are fake: the
/// cache is this stack's own table, and what is under test is which entry a
/// lookup picks, not whether a wire answers.
///
/// The line names how many routes exist and which address the frame went to,
/// and the second number is the assertion: the specific route's hardware
/// address and not the default's.
pub fn route_probe() -> bool {
    // A destination the default route covers and the specific one does not
    // have to win for.
    const DESTINATION: [u8; 4] = [203, 0, 113, 7];
    const DEFAULT_HARDWARE: [u8; 6] = [0x02, 0, 0, 0, 0, 0x01];
    const SPECIFIC_HARDWARE: [u8; 6] = [0x02, 0, 0, 0, 0, 0x02];
    const SPECIFIC_GATEWAY: [u8; 4] = [192, 0, 2, 1];

    let before = {
        let mut interface = INTERFACE.lock();
        let Some(interface) = interface.as_mut() else {
            return false;
        };
        // The default route's gateway, resolved to a hardware address the
        // probe made up: what a send to DESTINATION would look like without
        // the specific route.
        let gateway = interface.gateway;
        let count = interface.routes.len();
        interface.arp.learn(gateway, DEFAULT_HARDWARE);
        // The specific route, and the gateway it names.
        interface.routes.add(net::route::Route {
            prefix: net::address::Address::V4([203, 0, 113, 0]),
            length: 24,
            gateway: Some(net::address::Address::V4(SPECIFIC_GATEWAY)),
        });
        interface.arp.learn(SPECIFIC_GATEWAY, SPECIFIC_HARDWARE);
        (count, interface.routes.len())
    };

    let chosen = {
        let interface = INTERFACE.lock();
        let Some(interface) = interface.as_ref() else {
            return false;
        };
        hardware_for_v4(interface, DESTINATION)
    };

    // Put the table back the way the boot found it, so the rest of the boot's
    // exchanges route as they did before this probe ran.
    let restored = {
        let mut interface = INTERFACE.lock();
        let Some(interface) = interface.as_mut() else {
            return false;
        };
        interface
            .routes
            .remove(net::address::Address::V4([203, 0, 113, 0]), 24)
            && interface.routes.len() == before.0
    };

    let correct = chosen == Ok(SPECIFIC_HARDWARE) && restored && before.1 == before.0 + 1;
    arch::serial::write_str("protofire: routes ");
    arch::serial::write_u32(before.0 as u32);
    arch::serial::write_str(" -> ");
    arch::serial::write_u32(before.1 as u32);
    arch::serial::write_str(", and the longer prefix chose ");
    match chosen {
        Ok(hardware) => {
            arch::serial::write_u32(hardware[5] as u32);
        }
        Err(_) => arch::serial::write_str("nothing"),
    }
    arch::serial::write_str(if correct { "\n" } else { ", MISMATCH\n" });
    correct
}

/// Prove that a path report reaches the stream it names, and that the report
/// is the one the wire would have delivered.
///
/// A wire this gate boots never sends a fragmentation-needed report: the
/// loopback is one machine and QEMU's user-mode network is a proxy that
/// forwards small datagrams without a router on the path.  So the probe builds
/// the report itself, quoting a packet whose four-tuple is a stream it just
/// opened, and hands the whole frame to **the same `demux` a received frame
/// goes through**.
///
/// The line's two numbers are the stream's segment size before and after.  A
/// stack that parsed the report and did nothing with it prints the same number
/// twice, which is exactly the state this change found: `demux` had no ICMP
/// branch at all, so every report about this machine was dropped unread.
pub fn path_mtu_probe() -> bool {
    let listener = match tcp_listen(9103) {
        Ok(id) => id,
        Err(_) => {
            arch::serial::write_str("protofire: PMTU step listen\n");
            return false;
        }
    };
    let (protocol, hardware, gateway_hardware) = {
        let mut interface = INTERFACE.lock();
        let Some(interface) = interface.as_mut() else {
            arch::serial::write_str("protofire: PMTU step interface\n");
            return false;
        };
        let gateway = interface.gateway;
        let hardware = interface.hardware;
        let protocol = interface.protocol;
        let gateway_hardware = interface.arp.hardware_for(gateway).unwrap_or_default();
        (protocol, hardware, gateway_hardware)
    };
    let client = match tcp_connect(net::address::Address::V4(protocol), 9103) {
        Ok(id) => id,
        Err(_) => {
            arch::serial::write_str("protofire: PMTU step connect\n");
            return false;
        }
    };
    let accepted = match tcp_accept(listener) {
        Ok(Some(id)) => id,
        _ => {
            arch::serial::write_str("protofire: PMTU step accept\n");
            return false;
        }
    };

    let before = match TCP.lock().connection(client) {
        Some(connection) => connection.segment_limit(),
        None => return false,
    };
    let client_port = match TCP.lock().local_port_of(client) {
        Some(port) => port,
        None => return false,
    };

    // The report quotes a TCP segment this machine would have sent: the
    // client's own four-tuple, both ports and neither of the headers
    // pretending to be longer than they are.
    // Written with the header writer rather than field by field: `ipv4::parse`
    // verifies the checksum, and a quoted header whose sum was never computed
    // is one the reader refuses, which is how the first version of this probe
    // reported no change at all.
    let mut quoted_header = [0_u8; net::ipv4::HEADER_LEN];
    net::ipv4::write_header(
        &mut quoted_header,
        protocol,
        protocol,
        net::ipv4::PROTOCOL_TCP,
        // Eight bytes of transport, which is what a report quotes: the
        // original's total length field says so, and a reader that took the
        // sender's word for a larger payload would read past the quotation.
        net::icmp::QUOTED_PAYLOAD,
    );
    let mut quoted_payload = [0_u8; 8];
    quoted_payload[0..2].copy_from_slice(&client_port.to_be_bytes());
    quoted_payload[2..4].copy_from_slice(&9103u16.to_be_bytes());

    // The report: destination unreachable, fragmentation needed, and the
    // next hop's MTU.  The MTU is chosen so the payload it implies is a round
    // number a reader can check against the line: 576 less both headers is
    // 536, which is the classic minimum every IPv4 host must accept.
    const NEXT_HOP_MTU: u16 = 576;
    let mut message = [0_u8; 64];
    net::icmp::write_unreachable_with_mtu(
        &mut message,
        net::icmp::FRAGMENTATION_NEEDED,
        NEXT_HOP_MTU,
        &quoted_header,
        &quoted_payload,
    );
    let message_len = net::icmp::error_len(quoted_header.len(), quoted_payload.len());

    // The frame the wire would have carried, handed to the demux a received
    // one goes through.  Its source is the gateway, because a report comes
    // from the party that could not forward the packet.
    let mut frame =
        alloc::vec![0_u8; netdev::ETHERNET_HEADER_LEN + net::ipv4::HEADER_LEN + message_len];
    net::ethernet::write_header(
        &mut frame,
        hardware,
        gateway_hardware,
        net::ethernet::ETHERTYPE_IPV4,
    );
    net::ipv4::write_header(
        &mut frame[netdev::ETHERNET_HEADER_LEN..],
        protocol,
        protocol,
        net::ipv4::PROTOCOL_ICMP,
        message_len,
    );
    frame[netdev::ETHERNET_HEADER_LEN + net::ipv4::HEADER_LEN..][..message_len]
        .copy_from_slice(&message[..message_len]);
    demux(&frame, protocol);

    let after = match TCP.lock().connection(client) {
        Some(connection) => connection.segment_limit(),
        None => {
            arch::serial::write_str("protofire: path mtu probe lost its stream\n");
            return false;
        }
    };

    let expected = NEXT_HOP_MTU as usize - net::ipv4::HEADER_LEN - net::tcp::HEADER_LEN;
    let shrank = before == net::tcp::MSS_DEFAULT && after == expected;

    let _ = tcp_close(client);
    let _ = tcp_close(accepted);

    arch::serial::write_str("protofire: path mtu ");
    arch::serial::write_u32(before as u32);
    arch::serial::write_str(" -> ");
    arch::serial::write_u32(after as u32);
    arch::serial::write_str(if shrank {
        ", the report reached the stream\n"
    } else {
        ", MISMATCH\n"
    });
    shrank
}

/// Prove that an ICMPv6 packet-too-big report reaches the stream it names.
///
/// The IPv6 half of [`path_mtu_probe`], and a separate exchange for a reason
/// the layout makes: this message's MTU word takes the four bytes an IPv4
/// error leaves unused, so the quotation starts **eight** bytes in rather than
/// four.  A reader that used the IPv4 offset would read the MTU as the first
/// four bytes of the quoted packet and find a four-tuple nothing names, which
/// is a defect that only a report of this shape can find.
///
/// The report is built here because no wire this gate boots sends one, and the
/// frame goes through the same `demux_ipv6` a received one does.
pub fn path_mtu6_probe() -> bool {
    let (local, hardware) = {
        let interface = INTERFACE.lock();
        let Some(interface) = interface.as_ref() else {
            return false;
        };
        (interface.ipv6, interface.hardware)
    };
    let listener = match tcp_listen(9104) {
        Ok(id) => id,
        Err(_) => return false,
    };
    let client = match tcp_connect(net::address::Address::V6(local), 9104) {
        Ok(id) => id,
        Err(_) => return false,
    };
    let accepted = match tcp_accept(listener) {
        Ok(Some(id)) => id,
        _ => return false,
    };

    let before = match TCP.lock().connection(client) {
        Some(connection) => connection.segment_limit(),
        None => return false,
    };
    let client_port = match TCP.lock().local_port_of(client) {
        Some(port) => port,
        None => return false,
    };

    // The report quotes a TCP segment this machine sent: its source is the
    // link-local address this machine answers from, and its destination is the
    // peer.  The peer is this machine too, which is what a loopback exchange
    // is, and the quotation is still shaped the way a router's would be.
    let mut quoted_header = [0_u8; net::ipv6::HEADER_LEN];
    net::ipv6::write_header(
        &mut quoted_header,
        local,
        local,
        net::ipv6::NEXT_TCP,
        // Eight bytes of transport, which is what a report quotes: the header's
        // payload length says so, and a reader that took a larger one would
        // read past the quotation, which is how this probe's first version
        // reported no change.
        net::icmp::QUOTED_PAYLOAD,
    );
    let mut quoted_payload = [0_u8; 8];
    quoted_payload[0..2].copy_from_slice(&client_port.to_be_bytes());
    quoted_payload[2..4].copy_from_slice(&9104u16.to_be_bytes());

    // The report: packet too big, and the path's MTU in the word every other
    // error leaves unused.  1280 is [RFC 8200]'s floor, so the payload it
    // implies is 1280 less both headers.
    //
    // [RFC 8200]: https://www.rfc-editor.org/rfc/rfc8200
    const PATH_MTU: u32 = 1_280;
    let message_len = net::icmpv6::QUOTED_AT + quoted_header.len() + quoted_payload.len();
    let mut message = alloc::vec![0_u8; message_len];
    message[0] = net::icmpv6::PACKET_TOO_BIG;
    message[1] = 0;
    message[net::icmpv6::MTU_AT..net::icmpv6::MTU_AT + 4].copy_from_slice(&PATH_MTU.to_be_bytes());
    message[net::icmpv6::QUOTED_AT..net::icmpv6::QUOTED_AT + quoted_header.len()]
        .copy_from_slice(&quoted_header);
    let payload_at = net::icmpv6::QUOTED_AT + quoted_header.len();
    message[payload_at..payload_at + quoted_payload.len()].copy_from_slice(&quoted_payload);
    // The checksum covers the pseudo-header the two addresses make, so it is
    // computed after the message is otherwise whole.
    let sum = net::ipv6::checksum_with_pseudo(local, local, net::ipv6::NEXT_ICMPV6, &message);
    message[2..4].copy_from_slice(&sum.to_be_bytes());

    let mut frame =
        alloc::vec![0_u8; netdev::ETHERNET_HEADER_LEN + net::ipv6::HEADER_LEN + message_len];
    net::ethernet::write_header(
        &mut frame,
        hardware,
        hardware,
        net::ethernet::ETHERTYPE_IPV6,
    );
    net::ipv6::write_header(
        &mut frame[netdev::ETHERNET_HEADER_LEN..],
        local,
        local,
        net::ipv6::NEXT_ICMPV6,
        message_len,
    );
    frame[netdev::ETHERNET_HEADER_LEN + net::ipv6::HEADER_LEN..][..message_len]
        .copy_from_slice(&message);
    demux_ipv6(&frame[netdev::ETHERNET_HEADER_LEN..]);

    let after = match TCP.lock().connection(client) {
        Some(connection) => connection.segment_limit(),
        None => return false,
    };

    let expected = PATH_MTU as usize - net::ipv6::HEADER_LEN - net::tcp::HEADER_LEN;
    let shrank = before == net::tcp::MSS_DEFAULT && after == expected;

    let _ = tcp_close(client);
    let _ = tcp_close(accepted);

    arch::serial::write_str("protofire: path mtu6 ");
    arch::serial::write_u32(before as u32);
    arch::serial::write_str(" -> ");
    arch::serial::write_u32(after as u32);
    arch::serial::write_str(if shrank {
        ", the report reached the stream\n"
    } else {
        ", MISMATCH\n"
    });
    shrank
}
