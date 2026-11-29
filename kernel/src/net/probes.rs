//! kernel/src/net/probes.rs
//!
//! The boot-time exchanges that prove the stack on a machine: one per layer,
//! each over a path that is real rather than simulated.
//!
//! ## Why these are their own module
//!
//! They were part of `net.rs` and they outgrew the mechanism they prove.  The
//! line between them is the one the module already drew: a probe drives the
//! stack through a recording card and reads the frames back, while everything
//! in `net/mod.rs` is the state a boot installs.  Nothing in that mechanism
//! calls a probe, the boot does, which is why this module can name
//! `crate::net::` and `net/mod.rs` cannot name this one.
//!
//! Every probe is `#[cfg(target_os = "none")]`: a host has no card to record a
//! frame on, and the arithmetic a host can check lives in the `net` crate's
//! own tests.
//!
//! ## Why it is a directory
//!
//! Twenty-three probes in one three-thousand-line file was a list rather than
//! a document: a reader looking for the one that proves TLS had to find it by
//! scrolling.  Each probe is a complete exchange with its own doc comment and
//! shares nothing with its neighbours except the two cards in [`card`], so the
//! split follows the protocols rather than the file's line count.  A reader
//! asking "what proves multicast" now opens `filtering.rs`, which holds the
//! probes that are about what reaches the wire and what does not.
//!
//! `mod.rs` here re-exports every probe, so `net::ipv6_probe` and the rest of
//! the names the boot calls did not move.

mod card;

pub mod datagram;
pub mod filtering;
pub mod ipv6;
pub mod lookup;
pub mod path;
pub mod security;
pub mod transport;

pub use self::datagram::*;
pub use self::filtering::*;
pub use self::ipv6::*;
pub use self::lookup::*;
pub use self::path::*;
pub use self::security::*;
pub use self::transport::*;
