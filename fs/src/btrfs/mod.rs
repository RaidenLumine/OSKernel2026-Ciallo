//! fs/src/btrfs/mod.rs
//!
//! Btrfs: the superblock and the trees it names, checksummed at every level,
//! read through the chunk map the volume itself carries, and written into an
//! uncompressed extent through a call named for what that leaves stale.
//!
//! ## What the offsets are measured against
//!
//! Every structure here is `offsetof` against the packed structs in the
//! kernel's `include/uapi/linux/btrfs_tree.h`, and the reader is judged by a
//! volume `mkfs.btrfs` made -- `scripts/check-btrfs-image.sh` builds one and
//! hands it over.
//!
//! That check exists because it was needed.  The parser read
//! `btrfs_super_block` and `btrfs_header` at offsets that omitted a field,
//! and `btrfs_inode_item` at offsets that omitted `block_group`, while the
//! host fixtures wrote the same omissions -- so the suite passed on a driver
//! that could not open **any** volume `mkfs.btrfs` has made.  Four further
//! facts came out of the same measurement and none of them was in a fixture:
//! the node checksum covers the node from byte 32 on rather than the whole
//! node with the field zeroed, an item's `data_offset` counts from the end of
//! the header rather than the start of the node, a real chunk map is not the
//! identity (metadata at logical `0x1d00000` in the check's volume lies at
//! physical `0x2500000`), and a small file is stored as an **inline extent**
//! in the leaf, which this driver answered zero bytes for.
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
