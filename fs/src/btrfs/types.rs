//! fs/src/btrfs/types.rs
//!
//! Btrfs on-disk structures and parsers.
//! On-disk data structures for Btrfs.
//!
//! Reference: the packed structures in the kernel's own
//! `include/uapi/linux/btrfs_tree.h`, which is what `mkfs.btrfs` writes.
//!
//! Offsets here are quoted as byte offsets into the structure and were
//! measured with `offsetof` against that header, then checked against a
//! volume `mkfs.btrfs` made.  The earlier version of this file was written
//! from prose rather than from that header and omitted `btrfs_header.flags`
//! and `btrfs_inode_item.block_group`, which shifted every field after them;
//! the test fixtures wrote the same shifted layout, so the suite could not
//! notice.  `scripts/check-btrfs-image.sh` is what now judges these offsets
//! against a volume this tree did not build.

//
// NOTE: The Btrfs driver is complete: its whole project of RFCs is closed and
// the roadmap records all ten formats writing.  This table still defines the
// whole on-disk format, and only a subset of its fields are read by the
// parser.
//
// Why: a field the parser does not read is still part of the format's
// description, and the description is what the parser is written against.
// Driver completeness and full field coverage are different things.
// When to remove: when every field here is read by the parser.
//
// To count what is left, delete the `allow` below and run
// `cargo build -p fs --all-targets 2>&1 | grep -c never`, which is the
// configuration `scripts/verify.sh` builds.  The count is deliberately not
// written down, for the reason the NTFS table's note gives: it depends on
// which targets are built, and a number here would go stale.
#![allow(dead_code)]

use alloc::vec::Vec;

// Superblock

pub const BTRFS_MAGIC: [u8; 8] = *b"_BHRfS_M";
pub const SUPERBLOCK_OFFSET: u64 = 0x10000; // 64 KiB
pub const SUPERBLOCK_SIZE: usize = 4096;
/// The mirror every volume carries at 64 MiB, when the device is that long.
///
/// Measured on a volume `mkfs.btrfs` made: the two copies differ in exactly
/// six bytes, the 4-byte checksum and the 8-byte `bytenr` that says where the
/// copy itself lives.  A commit has to write both, each with its own
/// `bytenr`, or a reader that falls back to the mirror reads a superblock
/// that names the wrong place.
pub const SUPERBLOCK_MIRROR_OFFSET: u64 = 0x400_0000;
/// `bytenr`, the field that says where this superblock copy is.
pub const SUPERBLOCK_BYTENR_OFFSET: usize = 0x30;
/// The generation a commit advances.
pub const SUPERBLOCK_GENERATION_OFFSET: usize = 0x48;

/// Where the primary superblock's device item sits; its `devid` names the
/// device the superblock was read from, which is what the chunk map needs to
/// match a stripe against it.
pub const SUPERBLOCK_DEV_ITEM_OFFSET: usize = 201;
/// `sys_chunk_array_size` and the array itself: the chunks needed to read the
/// chunk tree, which cannot be found any other way.
pub const SUPERBLOCK_SYS_ARRAY_SIZE_OFFSET: usize = 160;
pub const SUPERBLOCK_SYS_ARRAY_OFFSET: usize = 811;

#[derive(Debug, Clone)]
pub struct Superblock {
    pub fsid: [u8; 16],
    pub bytenr: u64,
    pub generation: u64,
    pub root_tree_root: u64,
    pub chunk_tree_root: u64,
    pub log_tree_root: u64,
    pub total_bytes: u64,
    pub bytes_used: u64,
    pub root_dir_objectid: u64,
    pub num_devices: u64,
    pub sector_size: u32,
    pub node_size: u32,
    pub leaf_size: u32,
    pub stripe_size: u32,
    pub chunk_root_gen: u64,
    pub compat_flags: u64,
    /// Read-only-compatible features.  Bit 0 says the volume carries a free
    /// space tree and bit 1 says that tree's cached state is current, which
    /// together are what let a writer allocate without rebuilding one.
    pub compat_ro_flags: u64,
    pub incompat_flags: u64,
    /// Checksum type: 0 = CRC32C (the only type currently verified).
    pub csum_type: u16,
    /// The root tree's level, which the superblock states because the root
    /// tree is not named by an item in itself.
    pub root_level: u8,
    /// This device's id, from the superblock's own `dev_item`.
    pub devid: u64,
    /// The superblock's system chunk array: `(key_offset, length, stripes)`
    /// pairs, where a stripe is `(devid, physical offset)`.
    pub system_chunks: Vec<SystemChunk>,
}

/// One chunk in the superblock's system chunk array.
#[derive(Debug, Clone)]
pub struct SystemChunk {
    /// The logical address the chunk starts at (the chunk item's key offset).
    pub logical_start: u64,
    pub size: u64,
    pub stripes: Vec<(u64, u64)>,
}

impl Superblock {
    /// Parse from the 4096 bytes at [`SUPERBLOCK_OFFSET`].
    ///
    /// Offsets are `offsetof` against `struct btrfs_super_block`, which is
    /// packed; the four fields before `magic` are `csum[32]`, `fsid[16]`,
    /// `bytenr` and `flags`, which is why `magic` is at 0x40 and every tree
    /// root is 8 bytes past where a structure without `flags` would put it.
    pub fn parse(buf: &[u8; SUPERBLOCK_SIZE]) -> Option<Self> {
        if buf[0x40..0x48] != BTRFS_MAGIC {
            return None;
        }
        let sys_size = get_u32(buf, SUPERBLOCK_SYS_ARRAY_SIZE_OFFSET) as usize;
        let mut system_chunks = Vec::new();
        if sys_size > 0 {
            let end = SUPERBLOCK_SYS_ARRAY_OFFSET.checked_add(sys_size)?;
            if end > SUPERBLOCK_SIZE {
                return None;
            }
            let mut at = SUPERBLOCK_SYS_ARRAY_OFFSET;
            while at < end {
                // A `btrfs_disk_key` (17 bytes) then a `btrfs_chunk`
                // (48 bytes + 32 per stripe).
                if at + 17 + 48 > end {
                    return None;
                }
                let logical_start = get_u64(buf, at + 9);
                let head = at + 17;
                let size = get_u64(buf, head);
                let num_stripes = get_u16(buf, head + 44) as usize;
                let stripes_at = head + 48;
                let chunk_end = stripes_at.checked_add(num_stripes.checked_mul(32)?)?;
                if num_stripes == 0 || chunk_end > end {
                    return None;
                }
                let mut stripes = Vec::with_capacity(num_stripes);
                for i in 0..num_stripes {
                    let s = stripes_at + i * 32;
                    stripes.push((get_u64(buf, s), get_u64(buf, s + 8)));
                }
                system_chunks.push(SystemChunk {
                    logical_start,
                    size,
                    stripes,
                });
                at = chunk_end;
            }
        }
        let node_size = get_u32(buf, 0x94);
        Some(Self {
            fsid: buf[0x20..0x30].try_into().ok()?,
            bytenr: get_u64(buf, 0x30),
            generation: get_u64(buf, 0x48),
            root_tree_root: get_u64(buf, 0x50),
            chunk_tree_root: get_u64(buf, 0x58),
            log_tree_root: get_u64(buf, 0x60),
            total_bytes: get_u64(buf, 0x70),
            bytes_used: get_u64(buf, 0x78),
            root_dir_objectid: get_u64(buf, 0x80),
            num_devices: get_u64(buf, 0x88),
            sector_size: get_u32(buf, 0x90),
            node_size,
            // The header's `__unused_leafsize` has been unused since the
            // format's beginning: every consumer uses `nodesize` for both.
            leaf_size: node_size,
            stripe_size: get_u32(buf, 0x9C),
            chunk_root_gen: get_u64(buf, 0xA4),
            compat_flags: get_u64(buf, 0xAC),
            compat_ro_flags: get_u64(buf, 0xB4),
            incompat_flags: get_u64(buf, 0xBC),
            csum_type: get_u16(buf, 0xC4),
            root_level: buf[0xC6],
            devid: get_u64(buf, SUPERBLOCK_DEV_ITEM_OFFSET),
            system_chunks,
        })
    }
}

// B-tree structures

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    pub objectid: u64,
    pub ty: u8,
    pub offset: u64,
}

impl Key {
    pub const RAW_SIZE: usize = 17;

    pub fn parse(buf: &[u8]) -> Option<Self> {
        if buf.len() < 17 {
            return None;
        }
        Some(Self {
            objectid: get_u64(buf, 0),
            ty: buf[8],
            offset: get_u64(buf, 9),
        })
    }
}

/// One `btrfs_item`: a key, then where its data sits and how long it is.
///
/// `data_offset` is relative to the leaf's **data area**, which begins one
/// header past the node start (`btrfs_leaf_data()`), not to the node start.
/// Measured on a leaf `mkfs.btrfs` wrote: interpreting it as node-relative
/// yields inode sizes in the hundreds of terabytes and single-byte names.
#[derive(Debug, Clone)]
pub struct Item {
    pub key: Key,
    /// Relative to the end of the node header, i.e. to byte 101 of the node.
    pub data_offset: u32,
    pub data_size: u32,
}

pub const ITEM_HEADER_SIZE: usize = 25;
/// An interior node's `btrfs_key_ptr`: a key, a child address and a
/// generation.  Eight bytes longer than a leaf's `btrfs_item`, and the
/// difference matters: the two extra fields occupy the bytes a leaf uses for
/// `data_offset` and `data_size`, so one layout cannot read both.
pub const KEY_PTR_SIZE: usize = 33;

impl Item {
    pub fn parse(buf: &[u8]) -> Option<Self> {
        if buf.len() < 25 {
            return None;
        }
        Some(Self {
            key: Key::parse(buf)?,
            data_offset: get_u32(buf, 17),
            data_size: get_u32(buf, 21),
        })
    }
}

#[derive(Debug, Clone)]
pub struct NodeHeader {
    pub bytenr: u64,
    pub generation: u64,
    pub owner: u64,
    pub nritems: u32,
    pub level: u8,
}

/// The header every tree node starts with, and where a leaf's items begin.
///
/// `struct btrfs_header` is packed: `csum[32]`, `fsid[16]`, `bytenr`, `flags`,
/// `chunk_tree_uuid[16]`, `generation`, `owner`, `nritems`, `level`, 101
/// bytes in all.  Reading `generation` at 72 instead of 80, and so on, is
/// what the driver did before this was measured against the header.
pub const NODE_HEADER_SIZE: usize = 101;

/// `BTRFS_MIXED_BACKREF_REV`, and the shift that carries it in a node's flags.
///
/// The node header has **no** `backref_rev` field: the revision is
/// `header.flags >> 56`, measured as `flags 0x0100000000000001` on every node
/// of a volume `mkfs.btrfs` made -- `WRITTEN` in bit 0 and `1` in the top
/// byte.  It is load-bearing: `btrfs check` treats a block whose revision is
/// below this number as a pre-mixed-backref block and looks for a **parent**
/// ref where this format writes a **root** ref, which it reports as
/// `parent <bytenr> has no backref item` for every tree block in the volume.
pub const BTRFS_MIXED_BACKREF_REV: u64 = 1;
pub const BTRFS_BACKREF_REV_SHIFT: u32 = 56;

/// The `flags` a node on the device carries: `WRITTEN`, and the backref
/// revision in the top byte.
pub const NODE_FLAGS_WRITTEN_MIXED_BACKREF: u64 =
    (BTRFS_MIXED_BACKREF_REV << BTRFS_BACKREF_REV_SHIFT) | 1;

impl NodeHeader {
    pub fn parse(buf: &[u8]) -> Option<Self> {
        if buf.len() < NODE_HEADER_SIZE {
            return None;
        }
        Some(Self {
            bytenr: get_u64(buf, 48),
            generation: get_u64(buf, 80),
            owner: get_u64(buf, 88),
            nritems: get_u32(buf, 96),
            level: buf[100],
        })
    }
}

// Key types

pub const KEY_INODE_ITEM: u8 = 1;
pub const KEY_EXTENT_DATA: u8 = 108;
pub const KEY_DIR_ITEM: u8 = 84;
pub const KEY_ROOT_ITEM: u8 = 132;
pub const KEY_ROOT_BACKREF: u8 = 144;
pub const KEY_ROOT_REF: u8 = 156;
pub const KEY_DEV_ITEM: u8 = 216;
pub const KEY_CHUNK_ITEM: u8 = 228;
/// The objectid every `CHUNK_ITEM` carries, which is
/// `BTRFS_FIRST_CHUNK_TREE_OBJECTID` and the `chunk_objectid` in a device
/// extent and a block group.
pub const CHUNK_OBJECTID: u64 = 256;
/// A data extent's record in the extent tree.
pub const KEY_EXTENT_ITEM: u8 = 168;
/// A tree block's record in the extent tree.  Its key's `offset` is the
/// block's level, not its length, and it carries no `tree_block_info`; both
/// are what the volume's `SKINNY_METADATA` flag means.
pub const KEY_METADATA_ITEM: u8 = 169;
/// A block group's used count, in the extent tree.
pub const KEY_BLOCK_GROUP_ITEM: u8 = 192;
/// One chunk's physical span on one device, in the device tree.  Its key is
/// `(devid, DEV_EXTENT, physical_offset)` and its payload is 48 bytes:
/// `chunk_tree` 8, `chunk_objectid` 8, `chunk_offset` 8 (the chunk's logical
/// start), `length` 8, `chunk_tree_uuid` 16.  Measured on a volume
/// `mkfs.btrfs` made; `format.rs` already writes these, and this driver had
/// never read one.
pub const KEY_DEV_EXTENT: u8 = 204;
/// Per block group, how many free ranges it has and whether they are bitmaps.
pub const KEY_FREE_SPACE_INFO: u8 = 198;
/// One free range in a block group.  Its **length is the key's `offset`** and
/// its data size is zero; see [`FreeSpaceInfo`] for how the measured volume
/// proves it.
pub const KEY_FREE_SPACE_EXTENT: u8 = 199;
/// A block group's free space kept as bitmaps instead of extents.
pub const KEY_FREE_SPACE_BITMAP: u8 = 200;
/// A tree block's only reference: the root that owns it.
pub const KEY_TREE_BLOCK_REF: u8 = 176;
/// A data block's checksums.  The key's objectid is `EXTENT_CSUM_OBJECTID`
/// (`-10`) and its offset is the data's logical address; the payload is one
/// CRC32C per sector, in sector order.
pub const KEY_EXTENT_CSUM: u8 = 128;
/// The objectid every `EXTENT_CSUM` item carries: `-10`, the largest `u64`.
pub const EXTENT_CSUM_OBJECTID: u64 = u64::MAX - 9;

/// `EXTENT_FLAG_TREE_BLOCK`: the item describes a tree block, not file data.
pub const EXTENT_FLAG_TREE_BLOCK: u64 = 1 << 1;

// Object IDs

pub const DEV_TREE_OBJECTID: u64 = 4;
pub const FS_TREE_OBJECTID: u64 = 5;
pub const ROOT_TREE_OBJECTID: u64 = 1;
pub const EXTENT_TREE_OBJECTID: u64 = 2;
pub const CSUM_TREE_OBJECTID: u64 = 7;
pub const FREE_SPACE_TREE_OBJECTID: u64 = 10;

// Superblock feature flags

/// The volume carries a free space tree (`compat_ro_flags` bit 0).
pub const FEATURE_COMPAT_RO_FREE_SPACE_TREE: u64 = 1 << 0;
/// That tree's cached state is current (`compat_ro_flags` bit 1), which is
/// what lets a writer trust it instead of rebuilding it from the extent tree.
pub const FEATURE_COMPAT_RO_FREE_SPACE_TREE_VALID: u64 = 1 << 1;
/// A tree block's extent item is the skinny shape: no `tree_block_info`, and
/// the key's offset is the level (`incompat_flags` bit 8).
pub const FEATURE_INCOMPAT_SKINNY_METADATA: u64 = 1 << 8;

// Items

#[derive(Debug, Clone)]
pub struct InodeItem {
    pub generation: u64,
    pub transid: u64,
    pub size: u64,
    pub nbytes: u64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub nlink: u32,
    pub flags: u64,
}

impl InodeItem {
    /// Parse a `btrfs_inode_item` (160 bytes).
    ///
    /// Packed layout: `generation`, `transid`, `size`, `nbytes`,
    /// `block_group`, `nlink` (u32 at 40), `uid` (44), `gid` (48), `mode`
    /// (52), `rdev`, `flags` (64).  The omitted `block_group` is why every
    /// field from `nlink` on used to be read 8 bytes late.
    pub fn parse(buf: &[u8]) -> Option<Self> {
        if buf.len() < 160 {
            return None;
        }
        Some(Self {
            generation: get_u64(buf, 0),
            transid: get_u64(buf, 8),
            size: get_u64(buf, 16),
            nbytes: get_u64(buf, 24),
            mode: get_u32(buf, 52),
            uid: get_u32(buf, 44),
            gid: get_u32(buf, 48),
            nlink: get_u32(buf, 40),
            flags: get_u64(buf, 64),
        })
    }

    pub fn is_dir(&self) -> bool {
        self.mode & 0o040000 != 0
    }
    pub fn is_file(&self) -> bool {
        self.mode & 0o100000 != 0
    }
    pub fn is_symlink(&self) -> bool {
        self.mode & 0o120000 == 0o120000
    }
}

#[derive(Debug, Clone)]
pub struct DirEntry {
    pub inode: u64,
    pub file_type: u8,
    pub name: Vec<u8>,
}

pub fn parse_dir_entry(buf: &[u8]) -> Option<DirEntry> {
    // btrfs_dir_item layout:
    //   location key (17) + transid (8) + data_len (2) + name_len (2) + type
    // (1)   = 30 bytes before the name.
    if buf.len() < 31 {
        return None;
    }
    let child_key = Key::parse(buf)?;
    let name_len = get_u16(buf, 27) as usize;
    if 30 + name_len > buf.len() {
        return None;
    }
    let name = buf[30..30 + name_len].to_vec();
    let file_type = buf[29];
    Some(DirEntry {
        inode: child_key.objectid,
        file_type,
        name,
    })
}

#[derive(Debug, Clone)]
pub struct ExtentData {
    /// 0 = inline, 1 = regular, 2 = prealloc.
    pub extent_type: u8,
    /// Compression algorithm: 0 = none, 1 = zlib, 2 = lzo, 3 = zstd.
    pub compression: u8,
    /// Uncompressed size (ram_bytes in the on-disk item).
    pub ram_bytes: u64,
    /// Byte address of the on-disk data.
    pub disk_bytenr: u64,
    /// Size of the on-disk data (compressed size when compression != 0).
    pub disk_num_bytes: u64,
    /// Number of uncompressed bytes this extent contributes.
    pub num_bytes: u64,
    /// Logical offset within the file.
    pub offset: u64,
    /// An inline extent's bytes, which live in the leaf rather than on the
    /// device.  Empty for every other type.
    ///
    /// A file `mkfs.btrfs` wrote with a few hundred bytes or less is stored
    /// this way, so a reader that skipped it would answer zero bytes for
    /// every small file on a real volume -- which is exactly what this driver
    /// did before the volume was measured.
    pub inline: Vec<u8>,
}

impl ExtentData {
    /// Parse a `btrfs_file_extent_item`.
    ///
    /// On-disk layout (`struct btrfs_file_extent_item`, 53 bytes for a
    /// non-inline extent):
    ///   0-7   generation
    ///   8-15  ram_bytes (uncompressed size)
    ///   16    compression  (0=none, 1=zlib, 2=lzo, 3=zstd)
    ///   17    encryption
    ///   18-19 other_encoding
    ///   20    type         (0=inline, 1=regular, 2=prealloc)
    ///, type 1 (regular) and 2 (prealloc),
    ///   21-28 disk_bytenr
    ///   29-36 disk_num_bytes
    ///   37-44 offset
    ///   45-52 num_bytes
    ///, type 0 (inline),
    ///   21..  inline data
    pub fn parse(buf: &[u8]) -> Option<Self> {
        if buf.len() < 21 {
            return None;
        }
        let _gen = get_u64(buf, 0);
        let ram_bytes = get_u64(buf, 8);
        let compression = buf[16];
        let extent_type = buf[20];
        match extent_type {
            0 => {
                // Inline data: the bytes follow directly after the header.
                let inline = buf[21..].to_vec();
                let inline_size = inline.len() as u64;
                Some(Self {
                    extent_type: 0,
                    compression,
                    ram_bytes,
                    disk_bytenr: 0,
                    disk_num_bytes: inline_size,
                    num_bytes: inline_size,
                    offset: 0,
                    inline,
                })
            }
            1 => {
                if buf.len() < 53 {
                    return None;
                }
                Some(Self {
                    extent_type: 1,
                    compression,
                    ram_bytes,
                    disk_bytenr: get_u64(buf, 21),
                    disk_num_bytes: get_u64(buf, 29),
                    offset: get_u64(buf, 37),
                    num_bytes: get_u64(buf, 45),
                    inline: Vec::new(),
                })
            }
            2 => {
                // Prealloc, no data, just a reservation.
                if buf.len() < 53 {
                    return None;
                }
                Some(Self {
                    extent_type: 2,
                    compression,
                    ram_bytes,
                    disk_bytenr: get_u64(buf, 21),
                    disk_num_bytes: get_u64(buf, 29),
                    offset: get_u64(buf, 37),
                    num_bytes: get_u64(buf, 45),
                    inline: Vec::new(),
                })
            }
            _ => None,
        }
    }
}

// Root item (subvolume metadata)

/// Parsed btrfs_root_item, key fields for subvolume traversal.
#[derive(Debug, Clone)]
pub struct RootItem {
    /// Root directory inode number for this subvolume.
    pub root_dirid: u64,
    /// Byte address of the root node of this subvolume's tree.
    pub root_bytenr: u64,
    /// Tree height (0 = leaf-only).
    pub root_level: u8,
    /// Root flags.
    pub flags: u64,
}

impl RootItem {
    /// Parse a btrfs_root_item from raw bytes.
    ///
    /// Layout (offsets within root_item, not the containing leaf):
    ///   inode (btrfs_inode_item) 0-159   (160 bytes)
    ///   generation                160-167
    ///   root_dirid                168-175
    ///   bytenr                    176-183
    ///   byte_limit                184-191
    ///   bytes_used                192-199
    ///   last_snapshot             200-207
    ///   flags                     208-215
    ///   refs                      216-219
    ///   drop_progress (disk_key)  220-236
    ///   drop_level                237
    ///   level                     238
    pub fn parse(buf: &[u8]) -> Option<Self> {
        if buf.len() < 240 {
            return None;
        }
        Some(Self {
            root_dirid: get_u64(buf, 168),
            root_bytenr: get_u64(buf, 176),
            flags: get_u64(buf, 208),
            root_level: buf[238],
        })
    }
}

/// Parsed btrfs_dev_item, describes a device in a multi-device filesystem.
///
/// On-disk layout (98 bytes):
///   0-7    devid
///   8-15   total_bytes
///   16-23  bytes_used
///   24-27  io_align
///   28-31  io_width
///   32-35  sector_size
///   36-43  type
///   44-51  generation
///   52-59  start_offset
///   60-63  dev_group
///   64     seek_speed
///   65     bandwidth
///   66-81  dev_uuid (16 bytes)
///   82-97  fsid (16 bytes)
#[derive(Debug, Clone)]
pub struct DevItem {
    pub devid: u64,
    pub total_bytes: u64,
    /// The bytes the device's **chunks** cover, with a `DUP` stripe counted
    /// twice.  Measured: a 256 MiB volume with 16, 64 and 8 MiB of spans
    /// answers 92274688, which is exactly their sum.  It is not the
    /// superblock's own `bytes_used`, which counts the trees.
    pub bytes_used: u64,
    pub dev_uuid: [u8; 16],
}

impl DevItem {
    pub fn parse(buf: &[u8]) -> Option<Self> {
        if buf.len() < 98 {
            return None;
        }
        let uuid: [u8; 16] = buf[66..82].try_into().ok()?;
        Some(Self {
            devid: get_u64(buf, 0),
            total_bytes: get_u64(buf, 8),
            bytes_used: get_u64(buf, 16),
            dev_uuid: uuid,
        })
    }
}

/// A single stripe within a chunk, maps to a physical device + offset.
///
/// On-disk layout (32 bytes):
///   0-7    devid
///   8-15   offset (physical byte address on the device)
///   16-31  dev_uuid (16 bytes)
#[derive(Debug, Clone)]
pub struct Stripe {
    pub devid: u64,
    pub offset: u64,
}

impl Stripe {
    pub const RAW_SIZE: usize = 32;

    pub fn parse(buf: &[u8]) -> Option<Self> {
        if buf.len() < 32 {
            return None;
        }
        Some(Self {
            devid: get_u64(buf, 0),
            offset: get_u64(buf, 8),
        })
    }
}

/// Parsed btrfs_chunk item, maps a logical address range to physical stripes.
///
/// On-disk layout (variable; header is 48 bytes + N × 32-byte stripes):
///   0-7    size (length of the chunk in bytes)
///   8-15   owner
///   16-23  stripe_length
///   24-31  type (flags: DATA, METADATA, SYSTEM, RAID levels)
///   32-35  io_align
///   36-39  io_width
///   40-43  sector_size
///   44-45  num_stripes (u16)
///   46-47  sub_stripes (u16)
///   48+    stripes[num_stripes]
#[derive(Debug, Clone)]
pub struct ChunkItemData {
    pub size: u64,
    pub stripe_length: u64,
    pub chunk_type: u64,
    pub num_stripes: u16,
    pub stripes: Vec<Stripe>,
}

impl ChunkItemData {
    pub fn parse(buf: &[u8]) -> Option<Self> {
        if buf.len() < 48 {
            return None;
        }
        let size = get_u64(buf, 0);
        let stripe_length = get_u64(buf, 16);
        let chunk_type = get_u64(buf, 24);
        let num_stripes = get_u16(buf, 44);
        let num = num_stripes as usize;
        let stripes_end = 48usize.checked_add(num.checked_mul(Stripe::RAW_SIZE)?)?;
        if stripes_end > buf.len() {
            return None;
        }
        let mut stripes = Vec::with_capacity(num);
        for i in 0..num {
            stripes.push(Stripe::parse(&buf[48 + i * Stripe::RAW_SIZE..])?);
        }
        Some(Self {
            size,
            stripe_length,
            chunk_type,
            num_stripes,
            stripes,
        })
    }
}

fn get_u16(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}
pub(crate) fn get_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}
pub(crate) fn get_u64(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        buf[off],
        buf[off + 1],
        buf[off + 2],
        buf[off + 3],
        buf[off + 4],
        buf[off + 5],
        buf[off + 6],
        buf[off + 7],
    ])
}

// Block group type bits (`btrfs_block_group_item.flags`, and the same bits in
// a chunk item's `type`).

/// The group holds file data.
pub const BLOCK_GROUP_DATA: u64 = 1 << 0;
/// The group holds the chunks needed to read the chunk tree.
pub const BLOCK_GROUP_SYSTEM: u64 = 1 << 1;
/// The group holds tree blocks.
pub const BLOCK_GROUP_METADATA: u64 = 1 << 2;
/// The group is stored twice, on two stripes of the same device.
pub const BLOCK_GROUP_DUP: u64 = 1 << 5;
