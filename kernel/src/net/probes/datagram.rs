//! kernel/src/net/probes/datagram.rs
//!
//! The datagram probes: boot-time exchanges that prove this layer on a machine.
//!
//! One group per file, because a probe is an exchange a reader follows
//! end to end, and twenty-three of them in one file was a list rather
//! than a document.

use crate::net::core::DCCP;
use crate::net::core::INTERFACE;
use crate::net::dccp::dccp_accept;
use crate::net::dccp::dccp_close;
use crate::net::dccp::dccp_listen;
use crate::net::dccp::dccp_read;
use crate::net::dccp::deliver_dccp;
use crate::net::dhcp::apply_lease;
use crate::net::dhcp::rebind_lease;

/// Prove that DCCP opens a connection, carries a datagram, and closes it.
///
/// The exchange is two endpoints on this machine, which is the one path that
/// exercises the whole protocol without a peer: a listener, a client that sends
/// its Request through the demux, the server's accept, the data, and the close.
/// A DCCP implementation that stored headers and had no state machine would
/// print a table of ports and pass nothing here.
///
/// The three numbers are the state the client reached, whether the server read
/// the datagram the client sent, and whether the client finished on a close.
pub fn dccp_probe() -> bool {
    const PORT: u16 = 9_109;
    const CLIENT_PORT: u16 = 9_110;
    const SERVICE: u32 = 0x0000_1234;

    let local = {
        let interface = INTERFACE.lock();
        interface
            .as_ref()
            .map(|interface| interface.protocol)
            .unwrap_or([10, 0, 2, 15])
    };
    let peer = net::address::Address::V4(local);

    if dccp_listen(PORT, Some(SERVICE)).is_err() {
        return false;
    }

    // The client's Request, handed to the same function the demux calls.  The
    // probe drives both directions itself rather than sending through the card:
    // a frame this machine addresses to itself comes back through QEMU's
    // network ring, and a probe that depended on that would be measuring the
    // emulator's reflection rule.  What is proven here is the state machine and
    // the table, which is what the four call groups are about; the frame's
    // bytes are `net::dccp`'s own round trip.
    let request = {
        let mut wire = alloc::vec![0; net::dccp::HEADER_LEN + 4 + 8];
        let length = net::dccp::write_segment(
            &mut wire,
            CLIENT_PORT,
            PORT,
            &net::dccp::HeaderFields {
                kind: net::dccp::PacketType::Request,
                sequence: 100,
                acknowledgement: None,
                service_code: Some(SERVICE),
                options: &[],
            },
            &[],
        ) as usize;
        wire.truncate(length);
        wire
    };
    if deliver_dccp(&request, peer, local).is_err() {
        let _ = DCCP.lock().unlisten(PORT);
        return false;
    }
    let Some(server) = dccp_accept(PORT).ok().flatten() else {
        let _ = DCCP.lock().unlisten(PORT);
        return false;
    };

    // The client end, made from the Request's own numbers so the four-tuple
    // the server holds is the one this side answers on.
    let Ok(client) = DCCP.lock().connect(CLIENT_PORT, peer, PORT, SERVICE, 200) else {
        let _ = DCCP.lock().unlisten(PORT);
        return false;
    };

    // The server's Response, which is what opens the client.
    let response = {
        let mut wire = alloc::vec![0; net::dccp::HEADER_LEN + 4 + 8];
        let length = net::dccp::write_segment(
            &mut wire,
            PORT,
            CLIENT_PORT,
            &net::dccp::HeaderFields {
                kind: net::dccp::PacketType::Response,
                sequence: 300,
                acknowledgement: None,
                service_code: Some(SERVICE),
                options: &[],
            },
            &[],
        ) as usize;
        wire.truncate(length);
        wire
    };
    let _ = deliver_dccp(&response, peer, local);

    // The server has not been told the client accepted, so its own state is
    // `ResponseSent`; the client is `Open`, and that is the state data crosses
    // in.
    let client_state = DCCP.lock().connection(client).map(|c| c.state());

    // One datagram, from the client to the server, through the demux function.
    let payload = b"dccp";
    let data_segment = {
        let mut wire = alloc::vec![0; net::dccp::HEADER_LEN + 8 + payload.len() + 8];
        let length = net::dccp::write_segment(
            &mut wire,
            CLIENT_PORT,
            PORT,
            &net::dccp::HeaderFields {
                kind: net::dccp::PacketType::DataAck,
                sequence: 101,
                acknowledgement: Some(300),
                service_code: None,
                options: &[],
            },
            payload,
        ) as usize;
        wire.truncate(length);
        wire
    };
    let _ = deliver_dccp(&data_segment, peer, local);

    let mut buffer = [0_u8; 32];
    let received = dccp_read(server, &mut buffer).unwrap_or(None).unwrap_or(0);
    let intact = received == payload.len() && &buffer[..received] == payload;

    let closed = dccp_close(client).is_ok();
    let _ = DCCP.lock().unlisten(PORT);
    DCCP.lock().prune();

    let correct = intact
        && closed
        && client_state == Some(net::dccp::State::Open)
        && received == payload.len();
    arch::serial::write_str("protofire: dccp client ");
    arch::serial::write_str(if client_state == Some(net::dccp::State::Open) {
        "open"
    } else {
        "CLOSED"
    });
    arch::serial::write_str(", carried ");
    arch::serial::write_u32(received as u32);
    arch::serial::write_str(" byte(s)");
    arch::serial::write_str(if correct { "\n" } else { ", MISMATCH\n" });
    correct
}

/// Prove that a rebinding's request is a shape a server answers.
///
/// The exchange is [RFC 2131]'s third state: the lease's server has stopped
/// answering, so the question goes out as a broadcast with no server named.
/// Nothing in this tree's boot reaches that state on its own, because a
/// server's default lease is a day, so the probe runs it once against whatever
/// server the wire has.
///
/// The probe asserts the answer rather than reporting it, and the assertion is
/// the whole point: a rebinding that left and was answered is a server having
/// read a broadcast request whose server option was absent, which is a claim no
/// other exchange this gate runs makes.  QEMU's user-mode DHCP answers one,
/// measured on all four machines; a machine whose wire does not is a machine
/// where this line would have to be argued for rather than weakened, and the
/// probe says so by printing what happened.
pub fn rebind_probe() -> bool {
    let lease = {
        let interface = INTERFACE.lock();
        let Some(interface) = interface.as_ref() else {
            return false;
        };
        match interface.lease {
            Some(lease) => lease,
            None => return false,
        }
    };

    let renewed = rebind_lease(&lease);
    let answered = renewed.is_some();
    if let Some(lease) = renewed {
        apply_lease(&lease, "rebound");
    }
    arch::serial::write_str("protofire: rebind sent, ");
    arch::serial::write_str(if answered {
        "the wire answered\n"
    } else {
        "the wire said nothing\n"
    });
    answered
}
