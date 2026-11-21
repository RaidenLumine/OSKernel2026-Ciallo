//! fs/src/btrfs/mod.rs
//!
//! Btrfs: the superblock and the trees it names, checksummed at every level,
//! read through the chunk map a single device holds, and written into an
//! uncompressed extent through a call named for what that leaves stale.
//!
//! ## Why the write has its own name
//!
//! Btrfs checksums every data block in a `KEY_EXTENT_CSUM` item in a tree
//! this driver never parses -- it verifies B-tree **nodes** and never
//! verifies file data.  So a write here reads back here and fails a scrub
//! there, and the call says so: `write` answers `PermissionDenied` and
//! `BtrfsVNode::write_unverified` serves it.  RFC 0012 is the decision, and
//! the checksum tree is the project it names as the one that would make
//! `write` servable.

pub(crate) mod fs;
#[cfg(test)]
mod tests;
pub(crate) mod types;
mod volume;

pub use volume::BtrfsVNode;
pub use volume::BtrfsVolume;
