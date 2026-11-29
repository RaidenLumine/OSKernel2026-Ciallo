//! kernel/src/net/probes/lookup.rs
//!
//! The lookup probes: boot-time exchanges that prove this layer on a machine.
//!
//! One group per file, because a probe is an exchange a reader follows
//! end to end, and twenty-three of them in one file was a list rather
//! than a document.

/// The boot's name exchange: one lookup through the server a lease named.
///
/// QEMU's user-mode network carries a name server that answers for the names
/// its own resolver knows, and the boot asks it for one.  The lookup is the
/// whole path: a query this stack built, a datagram through the card, the
/// server's answer parsed back, and the address the answer carried.
///
/// A network with no name server answers the probe with a line and no
/// address, which is not a failure of the stack: the line says which of the
/// two happened.
pub fn dns_probe() -> bool {
    // The name QEMU's resolver answers for on every user-mode network: the
    // host's own name for the guest's gateway.  Asking a name that does not
    // exist would prove the parser's refusal rather than the exchange.
    const NAME: &str = "example.com";

    match crate::net::dhcp::resolve_why(NAME, net::dns::TYPE_A) {
        Ok(net::address::Address::V4(address)) => {
            arch::serial::write_str("protofire: dns resolved ");
            arch::serial::write_str(NAME);
            arch::serial::write_str(" to ");
            arch::serial::write_u32(address[0] as u32);
            arch::serial::write_str(".");
            arch::serial::write_u32(address[1] as u32);
            arch::serial::write_str(".");
            arch::serial::write_u32(address[2] as u32);
            arch::serial::write_str(".");
            arch::serial::write_u32(address[3] as u32);
            arch::serial::write_str("\n");
            true
        }
        Ok(net::address::Address::V6(_)) => {
            arch::serial::write_str("protofire: dns answered the wrong family\n");
            false
        }
        Err(why) => {
            // The reason is the diagnosis, and there are five of them.  The
            // first version of this line said "got no answer" for all five,
            // which made a boot that failed on the wire read the same as one
            // whose server refused the name.
            arch::serial::write_str("protofire: dns ");
            arch::serial::write_str(match why {
                crate::net::dhcp::Why::NoServer => "had no server to ask",
                crate::net::dhcp::Why::NoPort => "could not bind a port",
                crate::net::dhcp::Why::NotSent => "could not send the query",
                crate::net::dhcp::Why::NoReply => "got no reply inside the wait",
                crate::net::dhcp::Why::Unreadable => "got a reply that did not parse",
                crate::net::dhcp::Why::NoSuchName => "was told the name does not exist",
            });
            arch::serial::write_str("\n");
            false
        }
    }
}
