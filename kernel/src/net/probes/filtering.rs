//! kernel/src/net/probes/filtering.rs
//!
//! The filtering probes: boot-time exchanges that prove this layer on a
//! machine.
//!
//! One group per file, because a probe is an exchange a reader follows
//! end to end, and twenty-three of them in one file was a list rather
//! than a document.

use alloc::sync::Arc;

use super::card::CountingCard;
use super::card::RecordingCard;
use crate::net::core::INTERFACE;
use crate::net::core::bind_udp;
use crate::net::core::create_raw_socket;
use crate::net::core::send_raw_packet;
use crate::net::demux4::demux;
use crate::net::filter::filter_add;
use crate::net::filter::filter_remove;
use crate::net::filter::filter_status;
use crate::net::filter::submit_filtered;
use crate::net::multicast::MULTICAST;
use crate::net::multicast::multicast_add_mfc;
use crate::net::multicast::multicast_done;
use crate::net::multicast::multicast_init;

/// Prove that a multicast packet is forwarded, with its hop count spent.
///
/// The claim multicast routing has to earn is not "the entry was stored": it is
/// "a packet the entry names was sent on".  Forwarding state with no caller in
/// the data path describes a stream nothing reads, which is the same shape the
/// packet filter's `enabled` flag had.
///
/// The exchange is a frame this machine hands the demux, carrying a multicast
/// destination and an entry that forwards it, and the assertion is what the
/// **card** was told: QEMU's user-mode network is not what this is about, so
/// the frame's TTL and its destination are read from the outgoing frame the
/// interface recorded rather than from a counter.
///
/// Three things are measured, and each fails a different broken forwarding:
/// the packet was forwarded at all (a table nothing reads sends nothing), the
/// copy left with one hop fewer (a forwarder that did not decrement would loop
/// forever), and its payload is the sender's (a copy that rebuilt the payload
/// would forward bytes nobody sent).
pub fn multicast_probe() -> bool {
    const GROUP: [u8; 4] = [239, 1, 2, 3];
    const SENDER: [u8; 4] = [10, 0, 2, 2];
    const ARRIVING_TTL: u8 = 5;

    let local = match INTERFACE.lock().as_ref() {
        Some(interface) => interface.protocol,
        None => return false,
    };

    // Routing on, which installs the local interface and one link.
    if multicast_init().is_err() {
        return false;
    }
    let found = {
        let state = MULTICAST.lock();
        state
            .interfaces
            .entries()
            .iter()
            .find(|(_, entry)| entry.vif == net::multicast::Vif::Link)
            .map(|(index, _)| *index)
    };
    let Some(link) = found else {
        return false;
    };
    if multicast_add_mfc(&abi::network::MrtMfcDef {
        source: SENDER,
        group: GROUP,
        in_vif: net::multicast::VIF_LOCAL,
        num_out_vifs: 1,
        out_vifs: [
            abi::network::MrtOutVif { vif: link, ttl: 1 },
            abi::network::MrtOutVif { vif: 0, ttl: 0 },
            abi::network::MrtOutVif { vif: 0, ttl: 0 },
            abi::network::MrtOutVif { vif: 0, ttl: 0 },
        ],
    })
    .is_err()
    {
        let _ = multicast_done();
        return false;
    }

    // The frame, built the way a sender would: UDP to the group, with a TTL
    // this machine never sends, so the copy's count can only be the arriving
    // one minus a hop.
    let payload = b"multicast";
    let udp_len = net::udp::datagram_len(payload.len());
    let frame_len = netdev::ETHERNET_HEADER_LEN + net::ipv4::HEADER_LEN + udp_len;
    let mut frame = alloc::vec![0; frame_len];
    net::ethernet::write_header(
        &mut frame,
        net::ipv4::multicast_mac(GROUP),
        [0x02; 6],
        net::ethernet::ETHERTYPE_IPV4,
    );
    net::ipv4::write_header(
        &mut frame[netdev::ETHERNET_HEADER_LEN..],
        SENDER,
        GROUP,
        net::ipv4::PROTOCOL_UDP,
        udp_len,
    );
    // The arriving hop count, and the sum the change invalidates.  A frame
    // from a router is one this stack parses, and `parse` refuses a header
    // whose checksum does not verify, so the sum is recomputed here.
    frame[netdev::ETHERNET_HEADER_LEN + 8] = ARRIVING_TTL;
    net::udp::write_datagram(
        &mut frame[netdev::ETHERNET_HEADER_LEN + net::ipv4::HEADER_LEN..],
        SENDER,
        GROUP,
        4_000,
        9_107,
        payload,
    );
    let header_end = netdev::ETHERNET_HEADER_LEN + net::ipv4::HEADER_LEN;
    frame[netdev::ETHERNET_HEADER_LEN + 10..netdev::ETHERNET_HEADER_LEN + 12]
        .copy_from_slice(&[0, 0]);
    let sum = net::ipv4::checksum(&frame[netdev::ETHERNET_HEADER_LEN..header_end]);
    frame[netdev::ETHERNET_HEADER_LEN + 10..netdev::ETHERNET_HEADER_LEN + 12]
        .copy_from_slice(&sum.to_be_bytes());

    // The card is swapped for one that records, so what the forwarding path
    // hands a device is what the probe reads.  The interface's own card is put
    // back before the probe returns.
    let recorded = Arc::new(RecordingCard::new());
    let original = {
        let mut interface = INTERFACE.lock();
        let Some(interface) = interface.as_mut() else {
            let _ = multicast_done();
            return false;
        };
        let original = interface.card.clone();
        interface.card = recorded.clone();
        original
    };

    demux(&frame, local);

    // And back, before anything else sends.
    {
        let mut interface = INTERFACE.lock();
        if let Some(interface) = interface.as_mut() {
            interface.card = original;
        }
    }

    let sent = recorded.frames();
    let forwarded = !sent.is_empty();
    let ttl = sent
        .first()
        .map(|frame| frame[netdev::ETHERNET_HEADER_LEN + 8])
        .unwrap_or(0);
    let carried = sent
        .first()
        .map(|frame| frame[frame.len() - payload.len()..].to_vec())
        .unwrap_or_default();

    let _ = multicast_done();

    let correct = forwarded && ttl == ARRIVING_TTL - 1 && carried == payload;
    arch::serial::write_str("protofire: multicast forwarded ");
    arch::serial::write_u32(sent.len() as u32);
    arch::serial::write_str(" frame(s), ttl ");
    arch::serial::write_u32(ARRIVING_TTL as u32);
    arch::serial::write_str(" -> ");
    arch::serial::write_u32(ttl as u32);
    arch::serial::write_str(", payload ");
    arch::serial::write_str(if carried == payload {
        "intact"
    } else {
        "ALTERED"
    });
    arch::serial::write_str(if correct { "\n" } else { ", MISMATCH\n" });
    correct
}

/// Prove that a rule changes what the demux does with a packet.
///
/// The claim a filter has to earn is not "the rule was stored", it is "the
/// packet was dropped", and the difference is the whole of the shape to avoid:
/// a filter that keeps rules and has an `enabled` flag no call ever sets takes
/// the allow path for every packet and consults the rules by nothing.  This
/// probe measures the delivery instead of the table.
///
/// The exchange is a datagram this machine sends **itself** through the demux,
/// which is the loopback path and the one path that reaches the filter without
/// a wire: a bound port, a send to it, and the queue read afterwards.  Under a
/// deny rule the queue must stay empty and the drop counter must move; with the
/// rule removed the same send must fill the queue.  Both halves are asserted
/// because either one alone is passed by a filter that always drops or one that
/// never does.
///
/// The rule is removed and the counts restored before the probe returns, so the
/// boot's later exchanges run under the filter they started with.
pub fn filter_probe() -> bool {
    const PORT: u16 = 9_106;

    let (local, hardware) = {
        let interface = INTERFACE.lock();
        let Some(interface) = interface.as_ref() else {
            return false;
        };
        (interface.protocol, interface.hardware)
    };

    // A port of its own, so the probe's datagrams cannot land in a queue the
    // rest of the boot is reading.
    let Ok(socket) = bind_udp(PORT) else {
        return false;
    };

    // The frame is built once and sent twice: the two halves have to differ in
    // the rule and in nothing else, or the second delivery proves nothing about
    // the first.
    let payload = b"filter";
    let udp_len = net::udp::datagram_len(payload.len());
    let frame_len = netdev::ETHERNET_HEADER_LEN + net::ipv4::HEADER_LEN + udp_len;
    let mut frame = alloc::vec![0; frame_len];
    net::ethernet::write_header(
        &mut frame,
        hardware,
        hardware,
        net::ethernet::ETHERTYPE_IPV4,
    );
    net::ipv4::write_header(
        &mut frame[netdev::ETHERNET_HEADER_LEN..],
        local,
        local,
        net::ipv4::PROTOCOL_UDP,
        udp_len,
    );
    net::udp::write_datagram(
        &mut frame[netdev::ETHERNET_HEADER_LEN + net::ipv4::HEADER_LEN..],
        local,
        local,
        PORT,
        PORT,
        payload,
    );

    // One rule, denying this port inbound, installed through the same call a
    // program uses.
    let rule = abi::network::FilterRuleDef {
        action: abi::network::FILTER_ACTION_DENY,
        protocol: u32::from(net::ipv4::PROTOCOL_UDP),
        family: abi::network::FILTER_FAMILY_IPV4,
        direction: abi::network::FILTER_DIRECTION_INBOUND,
        stateful: 0,
        source_prefix: 0,
        destination_prefix: 0,
        source_port_start: 0,
        source_port_end: 0,
        destination_port_start: PORT as u32,
        destination_port_end: PORT as u32,
        reserved: 0,
        source_address: [0; abi::network::FILTER_ADDRESS_BYTES],
        destination_address: [0; abi::network::FILTER_ADDRESS_BYTES],
    };
    let id = match filter_add(&rule) {
        Ok(id) => id,
        Err(_) => return false,
    };

    let refused = {
        // Index four is the drop counter, not the allow counter: the tuple is
        // `(default, rules, flows, allowed, dropped)`, and a probe that read
        // the allowed count would see it unchanged by a refused packet and
        // conclude the rule had not run.
        let before = filter_status().4;
        demux(&frame, local);
        let after = filter_status().4;
        // The queue is what the sender's bytes would have filled, and a rule
        // that ran is a rule that kept them out of it.
        let held = socket.try_recv(&mut [0_u8; 32]).ok().flatten().is_none();
        held && after == before + 1
    };

    // The same frame with the rule gone: the delivery that did not happen has
    // to happen now, or the first half proved only that the port answers
    // nothing.
    let removed = filter_remove(id);
    let delivered = {
        demux(&frame, local);
        socket
            .try_recv(&mut [0_u8; 32])
            .ok()
            .flatten()
            .is_some_and(|(_, _, count)| count == payload.len())
    };
    // A second read that answers nothing is the queue drained, which is what
    // makes the next probe's port free of this one's bytes.
    let _ = socket.try_recv(&mut [0_u8; 32]);

    // The outbound half, and a separate rule because the two directions are
    // two decisions: a filter that consulted its rules on the way in and not
    // on the way out would pass the whole exchange above.  The frame is handed
    // to the same `submit_filtered` the three senders call, against a card
    // that records what reached it: the assertion is that a refused send
    // reaches the card **nothing**, which is what the error alone cannot say,
    // a handler that returned `PermissionDenied` *after* submitting would look
    // identical from the caller's side.
    let probe_card = CountingCard::new();
    let outbound = abi::network::FilterRuleDef {
        action: abi::network::FILTER_ACTION_DENY,
        direction: abi::network::FILTER_DIRECTION_OUTBOUND,
        ..rule
    };
    let outbound_id = match filter_add(&outbound) {
        Ok(id) => id,
        Err(_) => return false,
    };
    let refused_out = {
        let before = filter_status().4;
        let answer = submit_filtered(
            &probe_card,
            &frame,
            &net::filter::Packet::v4(
                local,
                local,
                net::ipv4::PROTOCOL_UDP,
                &frame[netdev::ETHERNET_HEADER_LEN + net::ipv4::HEADER_LEN..],
            ),
        );
        answer.is_err() && probe_card.count() == 0 && filter_status().4 == before + 1
    };
    let _ = filter_remove(outbound_id);
    let allowed_out = {
        let answer = submit_filtered(
            &probe_card,
            &frame,
            &net::filter::Packet::v4(
                local,
                local,
                net::ipv4::PROTOCOL_UDP,
                &frame[netdev::ETHERNET_HEADER_LEN + net::ipv4::HEADER_LEN..],
            ),
        );
        answer.is_ok() && probe_card.count() == 1
    };

    let correct = refused && removed && delivered && refused_out && allowed_out;
    arch::serial::write_str("protofire: filter dropped the datagram under a rule: ");
    arch::serial::write_str(if refused { "yes" } else { "no" });
    arch::serial::write_str(", delivered it once removed: ");
    arch::serial::write_str(if delivered { "yes" } else { "no" });
    arch::serial::write_str(", and an outbound rule kept a frame off the card: ");
    arch::serial::write_str(if refused_out && allowed_out {
        "yes"
    } else {
        "no"
    });
    arch::serial::write_str(if correct { "\n" } else { ", MISMATCH\n" });
    correct
}

/// Prove that a raw socket hears what the internet layer carries.
///
/// The exchange is this machine sending itself a packet on a protocol nothing
/// else uses, which the demux then hands to the socket that named it.  What
/// makes it worth its own line is that the header is **the stack's** and not
/// the caller's: the program named a protocol and a payload, and the source
/// address on the packet it received is this machine's, which only a header
/// the stack composed could have put there.
///
/// The protocol is 253, [RFC 3692]'s experimental number: nothing in this
/// stack sends or receives it, so the packet the receive finds is the one the
/// send put there.
///
/// The two numbers are the bytes sent and the bytes received, and they are
/// equal by construction.  The source check is the part that could fail on its
/// own: a receive that reported the destination, or one that reported nothing,
/// would still agree on the length.
///
/// [RFC 3692]: https://www.rfc-editor.org/rfc/rfc3692
pub fn raw_probe() -> bool {
    const PROTOCOL: u8 = 253;
    const PAYLOAD: &[u8] = b"raw packet";

    let socket = match create_raw_socket(PROTOCOL) {
        Ok(socket) => socket,
        Err(_) => return false,
    };
    let address = match INTERFACE.lock().as_ref() {
        Some(interface) => interface.protocol,
        None => return false,
    };
    let sent = match send_raw_packet(PROTOCOL, net::address::Address::V4(address), PAYLOAD) {
        Ok(sent) => sent,
        Err(_) => return false,
    };
    let mut buffer = [0_u8; 32];
    let received = match socket.try_recv(&mut buffer) {
        Ok(Some((source, count))) => (source, count),
        // A send to this machine's own address is delivered through the demux,
        // which is synchronous: a receive that found nothing is the delivery
        // having gone somewhere else.
        _ => return false,
    };

    let source_ok = matches!(received.0, net::address::Address::V4(bytes) if bytes == address);
    let payload_ok = received.1 == PAYLOAD.len() && &buffer[..received.1] == PAYLOAD;
    let correct = sent == PAYLOAD.len() && payload_ok && source_ok;
    arch::serial::write_str("protofire: raw socket sent ");
    arch::serial::write_u32(sent as u32);
    arch::serial::write_str(" byte(s) as protocol ");
    arch::serial::write_u32(PROTOCOL as u32);
    arch::serial::write_str(", and received ");
    arch::serial::write_u32(received.1 as u32);
    arch::serial::write_str(if correct {
        " from this machine\n"
    } else {
        ", MISMATCH\n"
    });
    correct
}
