//! fs/src/erofs/types.rs
//!
//! EROFS on-disk structures and parsers.
//! On-disk data structures for EROFS (Enhanced Read-Only File System).
//!
//! EROFS is a read-only filesystem format published with its kernel driver's
//! documentation; the layout described here is that on-disk format, the
//! superblock's magic and offsets, the inode variants and the compression
//! cluster headers, and every field is named where the format names it.
//!
//! All multi-byte fields are little-endian unless noted otherwise.

// Constants

/// EROFS magic number ("\xE2\xF5\xE1\xE0" stored little-endian).
pub const EROFS_MAGIC: u32 = 0xE0F5E1E2;

/// Offset (in bytes) of the superblock from the start of the device.
/// On a standard 4-KiB-block device the superblock lives at LBA 0,
/// offset 1024.
pub const EROFS_SUPERBLOCK_OFFSET: u64 = 1024;

/// Size of the on-disk superblock structure (128 bytes used).
pub const EROFS_SUPERBLOCK_SIZE: usize = 128;

/// Size of a compact inode (32 bytes).
pub const EROFS_COMPACT_INODE_SIZE: usize = 32;

/// Size of an extended inode (64 bytes).
///
/// The NID still names a 32-byte slot: an extended inode occupies two slots.
/// `i_format`'s low bit, not the slot arithmetic, says which form an inode is.
pub const EROFS_EXTENDED_INODE_SIZE: usize = 64;

/// `i_format` bit 0 selects the 64-byte extended form.
pub const EROFS_I_VERSION_EXTENDED: u16 = 1;

// Inode format field masks:
//   i_format[15]: inline, data is stored inside the inode itself
//   i_format[14]: extent, data uses an extent list
//   i_format[13]: compress, data is compressed
//   i_format[11:0] → remaining bits for the actual layout variant

/// Inode mode constants (same values as ext2/ext3).
pub const EROFS_S_IFMT: u16 = 0o170000;
pub const EROFS_S_IFDIR: u16 = 0o040000;
pub const EROFS_S_IFREG: u16 = 0o100000;
pub const EROFS_S_IFLNK: u16 = 0o120000;
pub const EROFS_S_IFCHR: u16 = 0o020000;
pub const EROFS_S_IFBLK: u16 = 0o060000;

/// Directory-entry file-type codes (same as ext2/ext3).
pub const EROFS_FT_REG_FILE: u8 = 1;
pub const EROFS_FT_DIR: u8 = 2;
pub const EROFS_FT_CHRDEV: u8 = 3;
pub const EROFS_FT_BLKDEV: u8 = 4;
pub const EROFS_FT_SYMLINK: u8 = 7;

/// Feature flag: device supports the `NID` lookup table.
/// Feature flag: device uses data mapping in `i_frags` (chunk index).
pub const EROFS_FEATURE_INCOMPAT_CHUNKED_FILE: u32 = 1 << 5;

// On-disk Superblock

/// EROFS superblock, always at byte offset 1024 of the device.
///
/// The structure is packed with `repr(C)` so it maps directly to the
/// on-disk layout.
#[derive(Debug, Clone)]
#[repr(C)]
pub(crate) struct ErofsSuperblock {
    /// Magic number: `0xE0F5E1E2` (EROFS_MAGIC).
    pub magic: u32,
    /// CRC32 checksum of the superblock (excluding `checksum` itself).
    pub checksum: u32,
    /// Compatible feature flags.
    pub feature_compat: u32,
    /// Block size = 2 ^ blkszbits (most commonly 12 → 4096).
    pub blkszbits: u8,
    /// Reserved (originally used for extra slots in multi-device setups).
    pub extslots: u8,
    /// NID of the root inode (16-bit).
    pub root_nid: u16,
    /// Total number of inodes in the volume.
    pub inos: u64,
    /// Build time (seconds since UNIX epoch).
    pub build_time: u64,
    /// Build-time nanoseconds.
    pub build_time_nsec: u32,
    /// Total number of blocks in the filesystem.
    pub blocks: u32,
    /// Start block address of the metadata area (inode table).
    pub meta_blkaddr: u32,
    /// Start block address of the shared xattr area.
    pub xattr_blkaddr: u32,
    /// 128-bit UUID.
    pub uuid: [u8; 16],
    /// Volume name (may not be NUL-terminated if exactly 16 bytes).
    pub volume_name: [u8; 16],
    /// Incompatible feature flags.
    pub feature_incompat: u32,
}

// SAFETY: the superblock is read from a byte buffer.
unsafe impl Send for ErofsSuperblock {}
// SAFETY: as the `Send` impl above, a plain `#[repr(C)]` superblock record
// with no interior mutability.
unsafe impl Sync for ErofsSuperblock {}

impl ErofsSuperblock {
    /// Parse a superblock from a raw byte slice.
    pub fn parse(data: &[u8]) -> Option<Self> {
        if data.len() < EROFS_SUPERBLOCK_SIZE {
            return None;
        }

        let magic = u32::from_le_bytes([data[0x00], data[0x01], data[0x02], data[0x03]]);
        if magic != EROFS_MAGIC {
            return None;
        }

        // Reject feature combinations we don't support yet.
        let feature_incompat = u32::from_le_bytes([data[0x50], data[0x51], data[0x52], data[0x53]]);

        // The NID table is **optional**, and requiring it refused every volume
        // `mkfs.erofs` makes.
        //
        // `EROFS_FEATURE_INCOMPAT_NID_TABLE` (bit 2) chooses where an inode's
        // address comes from: with the bit set, a separate table translates a
        // NID to a block; with it clear -- which is what `mkfs.erofs` writes by
        // default -- the NID *is* the address, and `nid_to_location` already
        // computes it as `meta_blkaddr + nid * inode_size / block_size`.
        //
        // This function used to return `None` unless the bit was set, so a
        // volume whose `feature_incompat` was `0x0` -- measured on a volume
        // `mkfs.erofs` made, root nid 36 at byte 1152 carrying a directory
        // inode with mode `0o40775` -- failed to open with `Unsupported`.  The
        // address arithmetic was right the whole time; only this guard was
        // wrong.
        //
        // What is still refused is a layout the driver's reader cannot follow,
        // and chunked files are that: their extents are addressed differently
        // and `read_file` does not implement the mapping.
        if feature_incompat & EROFS_FEATURE_INCOMPAT_CHUNKED_FILE != 0 {
            return None;
        }

        let sb = ErofsSuperblock {
            magic,
            checksum: u32::from_le_bytes([data[0x04], data[0x05], data[0x06], data[0x07]]),
            feature_compat: u32::from_le_bytes([data[0x08], data[0x09], data[0x0A], data[0x0B]]),
            blkszbits: data[0x0C],
            extslots: data[0x0D],
            root_nid: u16::from_le_bytes([data[0x0E], data[0x0F]]),
            inos: u64::from_le_bytes([
                data[0x10], data[0x11], data[0x12], data[0x13], data[0x14], data[0x15], data[0x16],
                data[0x17],
            ]),
            build_time: u64::from_le_bytes([
                data[0x18], data[0x19], data[0x1A], data[0x1B], data[0x1C], data[0x1D], data[0x1E],
                data[0x1F],
            ]),
            build_time_nsec: u32::from_le_bytes([data[0x20], data[0x21], data[0x22], data[0x23]]),
            blocks: u32::from_le_bytes([data[0x24], data[0x25], data[0x26], data[0x27]]),
            meta_blkaddr: u32::from_le_bytes([data[0x28], data[0x29], data[0x2A], data[0x2B]]),
            xattr_blkaddr: u32::from_le_bytes([data[0x2C], data[0x2D], data[0x2E], data[0x2F]]),
            uuid: data[0x30..0x40].try_into().unwrap_or([0u8; 16]),
            volume_name: data[0x40..0x50].try_into().unwrap_or([0u8; 16]),
            feature_incompat,
        };

        Some(sb)
    }

    /// Block size in bytes.
    pub fn block_size(&self) -> usize {
        1usize << self.blkszbits
    }

    /// Check whether the underlying block size matches expectations.
    pub fn validate_block_size(&self) -> bool {
        self.blkszbits >= 9 && self.blkszbits <= 16
    }

    /// Validate that root NID is within bounds.
    /// Whether the root NID names an inode inside the volume.
    ///
    /// ## `inos` is a count, and this used to treat it as a NID bound
    ///
    /// `s_inos` is how many inodes the volume holds; a NID is not an index into
    /// them.  Without the NID table, a NID *is* a byte offset into the metadata
    /// area divided by `inode_size`, so it runs to `blocks * block_size /
    /// inode_size` and has nothing to do with the count.  Measured on a volume
    /// `mkfs.erofs` made with five inodes: `root_nid` was 36 and `s_inos` was
    /// 5, so `36 < 5` was false and every such volume was refused with
    /// `InvalidArgument` even after the NID-table guard was fixed.
    ///
    /// The question that means something is whether the inode the NID names
    /// lies inside the volume, which is the block's address against `blocks`.
    pub fn validate_root_nid(&self) -> bool {
        let (blkaddr, offset) = self.nid_to_location(self.root_nid as u32);
        // A NID of zero is the "no inode" spelling, and an inode whose last
        // byte is past the volume's end is a record nothing can read back.
        self.root_nid > 0
            && blkaddr < self.blocks
            && offset + EROFS_COMPACT_INODE_SIZE <= self.block_size()
    }
}

// On-disk Inode (compact, 32-byte)

/// Compact EROFS inode (32 bytes).
///
/// The `i_format` field encodes the inode version and the data-layout; the
/// **mode** is a separate field the driver used to read as this one.
///
/// ## The layout, and the two fields the first version had swapped
///
/// A compact inode's first sixteen bytes are
/// `i_format`(2) `i_xattr_icount`(2) `i_mode`(2) `i_nlink`(2)
/// `i_size`(4) `i_reserved`(4).  `i_format`'s bit 0 is the inode version and
/// bits 1..=3 are the data layout; `i_mode` is the POSIX mode at **offset 4**.
///
/// This struct used to read `i_mode` from offset 0, which is `i_format`, and
/// the mistake survived because `i_format`'s low bits for an inline inode are
/// `0b100` -- so `mode & S_IFMT` answered zero for every real inode and the
/// directory check passed only on the fixture's own spelling.  Measured on a
/// volume `mkfs.erofs` made: byte 0 was `0x04` and the mode was `0o40775` at
/// offset 4.
///
/// The data layout matters for the same reason.  `mkfs.erofs` writes
/// `FLAT_INLINE` (2) for every inode it can, which means the file's or the
/// directory's bytes are stored **immediately after the 32-byte inode** in the
/// same metadata block rather than behind a block pointer.  This driver only
/// knew the block-pointer form, so a real volume's root directory read as no
/// entries.
#[derive(Debug, Clone)]
pub(crate) struct ErofsInodeCompact {
    /// `i_format`: bit 0 is the inode version, bits 1..=3 the data layout.
    pub i_format: u16,
    /// Whether `i_format`'s version bit names the 64-byte extended form.
    pub extended: bool,
    /// `i_mode` at offset 4: the POSIX mode, `S_IFMT` in its top four bits.
    pub i_mode: u16,
    pub i_size: u32,
    /// Format-specific union data (16 bytes).
    pub i_u: [u32; 4],
}

/// The data layouts `i_format`'s bits 1..=3 can name.
pub(crate) const EROFS_INODE_LAYOUT_MASK: u16 = 0x000E;
pub(crate) const EROFS_INODE_LAYOUT_FLAT_PLAIN: u16 = 0;
pub(crate) const EROFS_INODE_LAYOUT_COMPRESSION_LEGACY: u16 = 1 << 1;
pub(crate) const EROFS_INODE_LAYOUT_FLAT_INLINE: u16 = 2 << 1;
pub(crate) const EROFS_INODE_LAYOUT_COMPRESSION: u16 = 3 << 1;

impl ErofsInodeCompact {
    /// Parse a compact inode from 32 bytes at `offset` within `block`.
    pub fn parse(data: &[u8]) -> Self {
        let i_format = u16::from_le_bytes([data[0x00], data[0x01]]);
        ErofsInodeCompact {
            i_format,
            extended: i_format & EROFS_I_VERSION_EXTENDED != 0,
            // `i_mode` at 4 in both forms, not `i_format` at 0.
            i_mode: u16::from_le_bytes([data[0x04], data[0x05]]),
            i_size: u32::from_le_bytes([data[0x08], data[0x09], data[0x0A], data[0x0B]]),
            i_u: [
                u32::from_le_bytes([data[0x10], data[0x11], data[0x12], data[0x13]]),
                u32::from_le_bytes([data[0x14], data[0x15], data[0x16], data[0x17]]),
                u32::from_le_bytes([data[0x18], data[0x19], data[0x1A], data[0x1B]]),
                u32::from_le_bytes([data[0x1C], data[0x1D], data[0x1E], data[0x1F]]),
            ],
        }
    }

    /// The POSIX mode, which is `i_mode`'s own field.
    pub fn mode(&self) -> u16 {
        self.i_mode
    }

    /// This inode's own on-disk size, which decides where its inline data
    /// and compression index begin.  The NID's 32-byte slot size is a
    /// different question and stays compact in both forms.
    pub fn inode_size(&self) -> usize {
        if self.extended {
            EROFS_EXTENDED_INODE_SIZE
        } else {
            EROFS_COMPACT_INODE_SIZE
        }
    }

    /// The data layout this inode names.
    pub fn layout(&self) -> u16 {
        self.i_format & EROFS_INODE_LAYOUT_MASK
    }

    /// Whether the data lives immediately after this inode with no block
    /// pointer, which is the layout `mkfs.erofs` prefers.
    pub fn is_inline(&self) -> bool {
        self.layout() == EROFS_INODE_LAYOUT_FLAT_INLINE
    }

    /// Return just the permission bits (lower 12 bits of `i_mode`).
    pub fn perm(&self) -> u16 {
        self.i_mode & 0x0FFF
    }

    /// Number of direct block pointers stored in `i_u`.
    /// For flat plain inodes this is 4 (u32 × 4 = 16 bytes).
    pub fn direct_block_count(&self) -> usize {
        4
    }

    /// Set a direct block address in `i_u[slot]`.
    ///
    /// The write path's door to the map: a block the file did not have is
    /// pointed at here, and `i_size` is the caller's to keep in step.
    pub fn set_direct_block(&mut self, slot: usize, block: u32) {
        if slot < 4 {
            self.i_u[slot] = block;
        }
    }

    /// Read a direct block address from `i_u[slot]`.
    pub fn direct_block(&self, slot: usize) -> Option<u32> {
        if slot < 4 {
            let blk = self.i_u[slot];
            if blk != 0 { Some(blk) } else { None }
        } else {
            None
        }
    }
}

/// Convert a file-type code to [`super::super::vfs::NodeKind`].
pub(crate) fn erofs_ft_to_kind(ft: u8) -> crate::types::NodeKind {
    match ft {
        EROFS_FT_DIR => crate::types::NodeKind::Directory,
        EROFS_FT_REG_FILE => crate::types::NodeKind::File,
        EROFS_FT_SYMLINK => crate::types::NodeKind::Symlink,
        EROFS_FT_CHRDEV | EROFS_FT_BLKDEV => crate::types::NodeKind::Device,
        _ => crate::types::NodeKind::File,
    }
}

/// Convert a POSIX mode to [`super::super::vfs::NodeKind`].
pub(crate) fn erofs_mode_to_kind(mode: u16) -> crate::types::NodeKind {
    match mode & EROFS_S_IFMT {
        EROFS_S_IFDIR => crate::types::NodeKind::Directory,
        EROFS_S_IFREG => crate::types::NodeKind::File,
        EROFS_S_IFLNK => crate::types::NodeKind::Symlink,
        EROFS_S_IFCHR | EROFS_S_IFBLK => crate::types::NodeKind::Device,
        _ => crate::types::NodeKind::File,
    }
}

impl ErofsSuperblock {
    /// The NID slot size, which is always the compact inode's 32 bytes.
    ///
    /// An extended inode is 64 bytes and therefore occupies two slots, but
    /// the NID arithmetic still advances in 32-byte steps.  Which form a
    /// particular inode uses comes from its own `i_format`, not from here.
    pub fn inode_size(&self) -> usize {
        EROFS_COMPACT_INODE_SIZE
    }

    /// Compute the block address and byte offset for a given NID.
    /// Returns `(blkaddr, offset_within_block)`.
    pub fn nid_to_location(&self, nid: u32) -> (u32, usize) {
        let inode_bytes = (nid as u64) * (self.inode_size() as u64);
        let block_size = self.block_size() as u64;
        let blkaddr = self.meta_blkaddr as u64 + inode_bytes / block_size;
        let offset = (inode_bytes % block_size) as usize;
        (blkaddr as u32, offset)
    }
}

// On-disk Directory Entry

/// An EROFS directory entry (like ext2 `ext2_dir_entry_2`).
///
/// EROFS directory blocks are a linear sequence of variable-length entries.
#[derive(Debug, Clone)]
pub(crate) struct ErofsDirEntry {
    /// Inode number (NID) of this entry.
    pub nid: u64,
    /// Name of this entry (not NUL-terminated).
    pub name: alloc::string::String,
    /// File type code (EROFS_FT_*).
    pub file_type: u8,
}

/// Parse directory entries from a raw block buffer.
///
/// EROFS directory entries consist of 12-byte headers followed by
/// names packed at the tail of the block.  Names are NOT
/// NUL-terminated, each name extends from its `name_off` to the
/// start of the adjacent name (or to the end of the block for the
/// name closest to the block tail).
///
/// Returns entries in header order (not name order).
pub(crate) fn parse_erofs_dir_entries(
    data: &[u8],
    block_size: usize,
) -> alloc::vec::Vec<ErofsDirEntry> {
    let mut raw_entries: alloc::vec::Vec<(usize, u64, u8)> = alloc::vec::Vec::new();
    let mut offset = 0usize;

    // First pass: collect all entry headers.
    while offset + 12 <= data.len() && offset < block_size {
        let nid = u64::from_le_bytes([
            data[offset],
            data[offset + 1],
            data[offset + 2],
            data[offset + 3],
            data[offset + 4],
            data[offset + 5],
            data[offset + 6],
            data[offset + 7],
        ]);
        let name_off = u16::from_le_bytes([data[offset + 8], data[offset + 9]]) as usize;
        let file_type = u16::from_le_bytes([data[offset + 10], data[offset + 11]]) as u8;

        offset += 12;

        if nid == 0 || name_off >= block_size {
            continue;
        }

        raw_entries.push((name_off, nid, file_type));
    }

    // Sort name_offs in ascending order so we know where each name
    // ends: it's the start of the next-largest name_off.
    let mut sorted_offs: alloc::vec::Vec<usize> =
        raw_entries.iter().map(|(off, _, _)| *off).collect();
    sorted_offs.sort();
    sorted_offs.dedup();
    sorted_offs.push(block_size); // sentinel, end of last name

    let mut entries = alloc::vec::Vec::new();
    for (name_off, nid, file_type) in &raw_entries {
        // Find the end of this name.
        let name_end = sorted_offs
            .iter()
            .find(|&&off| off > *name_off)
            .copied()
            .unwrap_or(block_size);

        let name_bytes = &data[*name_off..name_end.min(data.len())];
        let name = match alloc::string::String::from_utf8(name_bytes.to_vec()) {
            Ok(s) => s,
            Err(_) => continue,
        };

        entries.push(ErofsDirEntry {
            nid: *nid,
            name,
            file_type: *file_type,
        });
    }

    entries
}

// Compressed inodes: the map header, the compact index, and one lcluster.

/// `Z_EROFS_ADVISE_*`: what a compressed inode's index and pcluster carry.
pub(crate) const Z_EROFS_ADVISE_BIG_PCLUSTER_1: u16 = 0x0002;

/// The `z_erofs_lcluster_index` types, which the compact index packs in two
/// bits rather than spelling as a whole field.
pub(crate) const Z_EROFS_LCLUSTER_TYPE_NONHEAD: u8 = 2;
pub(crate) const Z_EROFS_LCLUSTER_TYPE_HEAD2: u8 = 3;

/// `Z_EROFS_LI_D0_CBLKCNT`: this NONHEAD's `lo` is a compressed block count.
pub(crate) const Z_EROFS_LI_D0_CBLKCNT: u32 = 1 << 11;

/// A compressed inode's eight-byte map header.
///
/// It sits at `align8(inode + inode_size + xattr_size)`, and everything after
/// it is the index.  The fields are the specification's:
///
/// ```text
/// union { __le32 h_fragmentoff; struct { __le16 h_reserved1; __le16 h_idata_size; }; };
/// __le16 h_advise;
/// __u8   h_algorithmtype;   /* low nibble HEAD1's algorithm, high nibble HEAD2's */
/// __u8   h_clusterbits;     /* low nibble: logical cluster bits - blkszbits */
/// ```
///
/// Measured on a volume `mkfs.erofs -zlz4` made: the header read
/// `h_advise = 0x0001` (`COMPACTED_2B` alone) and both algorithm and cluster
/// bits zero, which is LZ4 in 4 KiB logical clusters.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ZErofsMapHeader {
    pub h_advise: u16,
    /// `h_algorithmtype`: the low nibble is HEAD1's compression algorithm
    /// and the high nibble HEAD2's, as `Z_EROFS_COMPRESSION_*` numbers them
    /// -- lz4 zero, lzma one, deflate two, zstd three.  A volume naming lzma
    /// is refused: there is no decoder for it here.
    pub algorithmtype: u8,
    pub clusterbits: u8,
}

/// The format's algorithm numbers, which are the nibbles of `h_algorithmtype`.
///
/// LZ4 and DEFLATE have decoders in this tree.  LZMA has none, and the ZSTD
/// decoder this tree has only reads raw and RLE blocks while `mkfs.erofs`
/// writes compressed ones: a volume naming either is refused rather than read
/// with the wrong decoder, because the four share a container and not an
/// encoding.
pub(crate) const Z_EROFS_COMPRESSION_LZ4: u8 = 0;
pub(crate) const Z_EROFS_COMPRESSION_LZMA: u8 = 1;
pub(crate) const Z_EROFS_COMPRESSION_DEFLATE: u8 = 2;
pub(crate) const Z_EROFS_COMPRESSION_ZSTD: u8 = 3;

impl ZErofsMapHeader {
    pub fn parse(data: &[u8]) -> Option<Self> {
        if data.len() < 8 {
            return None;
        }
        Some(Self {
            h_advise: u16::from_le_bytes([data[4], data[5]]),
            algorithmtype: data[6],
            clusterbits: data[7],
        })
    }

    /// Whether a pcluster may cover more than one block.
    pub fn big_pcluster(&self) -> bool {
        self.h_advise & Z_EROFS_ADVISE_BIG_PCLUSTER_1 != 0
    }

    /// The compression algorithm byte for a HEAD1 cluster.
    pub fn algorithm_head1(&self) -> u8 {
        self.algorithmtype & 0x0F
    }

    /// The logical cluster size's shift: the block shift plus this.
    pub fn lclusterbits(&self, blkszbits: u8) -> u8 {
        blkszbits + (self.clusterbits & 0x0F)
    }
}

/// One logical cluster's decoded index entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lcluster {
    /// The first cluster of a compressed pack: `pblk` is where its compressed
    /// bytes start and `clusterofs` where this cluster's bytes go.
    Head {
        clusterofs: u16,
        pblk: u32,
        second: bool,
    },
    /// A cluster that follows the previous head: `delta` is how many clusters
    /// back its head is.
    NonHead { delta: u32 },
}

/// Decode the compact index's packed 4-byte or 2-byte entries.
///
/// The compact form is not an array of structs: it is a stream of
/// variable-width bit fields inside the index area, with the pack's base block
/// stored as one `u32` at the **end** of each pack.  The layout is the
/// specification's:
///
/// * a pack is 32 bytes holding `vcnt` entries of `encodebits` bits each, with
///   the last 4 bytes the base pblk;
/// * `encodebits = (pack_bits - 32) / vcnt`, so a 4-byte-per-entry pack holds
///   two entries of 112 bits and a 2-byte one holds sixteen of 12;
/// * each entry is `lo` in its low `lobits` bits and the type in the two above.
///
/// That bit-splitting is why this cannot be read as an array of records, and
/// why the driver refused compressed inodes outright rather than guess at it.
pub(crate) struct CompactIndex {
    /// The index area, **including** the bytes before it in its first
    /// metadata block.
    ///
    /// It starts at the metadata block's beginning rather than at the index's
    /// first entry, because the compact form's pack boundaries are measured
    /// from the block's own 32-byte alignment.  A buffer that began at the
    /// index made every `pos % 32` a different answer than the writer's.
    pub data: alloc::vec::Vec<u8>,
    /// The index's first entry, as an offset into `data`.
    pub start_pack_offset: usize,
    /// Whether the file's packs may span more than one block.
    ///
    /// The base stored at a pack's end then names the first pcluster with a
    /// valid CBLKCNT, not the first HEAD's physical block, so the walk that
    /// counts earlier packs has to use the format's other rule.
    pub big_pcluster: bool,
}

impl CompactIndex {
    /// Read entry `lcn`.
    ///
    /// The arithmetic is the specification's `compacted_4b_initial` split: the
    /// first few entries before the next 32-byte boundary are 4 bytes each,
    /// then as many whole 16-entry groups of 2 bytes as fit, then 4 again.
    pub fn entry(&self, lcn: usize, totalidx: usize, lclusterbits: u8) -> Option<Lcluster> {
        let mut compacted_4b_initial = ((32 - self.start_pack_offset % 32) / 4) & 7;
        if compacted_4b_initial == 0 {
            compacted_4b_initial = 8;
        }
        let mut lcn = lcn;
        let mut pos = self.start_pack_offset;
        let amortizedshift = if lcn >= compacted_4b_initial {
            pos += compacted_4b_initial * 4;
            lcn -= compacted_4b_initial;
            let compacted_2b = if totalidx > compacted_4b_initial {
                (totalidx - compacted_4b_initial) / 16 * 16
            } else {
                0
            };
            if lcn < compacted_2b {
                1
            } else {
                pos += compacted_2b * 2;
                lcn -= compacted_2b;
                2
            }
        } else {
            2
        };
        pos += lcn << amortizedshift;

        // `vcnt` is not `pack_bytes / pack`: the specification ties it to the
        // cluster shift as well.  A 4-byte entry packs **two** entries in its
        // 32-byte pack when the logical cluster is at most 14 bits, and a
        // 2-byte entry packs **sixteen** when it is at most 12.  A reader that
        // divided 32 by the entry width got eight and decoded garbage, which is
        // what the first version of this did.
        let vcnt = if amortizedshift == 2 && lclusterbits <= 14 {
            2usize
        } else if amortizedshift == 1 && lclusterbits <= 12 {
            16usize
        } else {
            return None;
        };
        let pack_bytes = vcnt << amortizedshift;
        let pack_base = pos - pos % pack_bytes;
        let lobits = core::cmp::max(lclusterbits as u32, 12);
        let encodebits = (pack_bytes - 4) * 8 / vcnt;
        let index = (pos - pack_base) >> amortizedshift;

        let bits = self.decode(pack_base, encodebits * index, lobits)?;
        let lo = bits.0;
        let kind = bits.1;
        if kind == Z_EROFS_LCLUSTER_TYPE_NONHEAD {
            return Some(Lcluster::NonHead {
                delta: if lo & Z_EROFS_LI_D0_CBLKCNT != 0 {
                    1
                } else {
                    lo
                },
            });
        }
        // The pblk is the pack's base block plus the number of packs that
        // precede this entry inside it.
        //
        // The base is one `u32` at the **end** of the pack, and it is the
        // *first* pack's starting block -- so an entry in the third pack of a
        // file has to add the two packs before it.  The specification's walk
        // counts those by stepping back through the entries: `nblk` starts at
        // one, each earlier NONHEAD's `lo` skips `lo` entries, and each entry
        // the walk lands on is another pack.
        //
        // A reader that took the base as the pblk read block zero for the first
        // pack of every file, which is the superblock; that is what this did
        // before the walk below.
        let base_at = pack_base + pack_bytes - 4;
        let base = u32::from_le_bytes([
            *self.data.get(base_at)?,
            *self.data.get(base_at + 1)?,
            *self.data.get(base_at + 2)?,
            *self.data.get(base_at + 3)?,
        ]);
        let (mut nblk, mut back) = if self.big_pcluster {
            (0u32, index)
        } else {
            (1u32, index)
        };
        while back > 0 {
            back -= 1;
            let (earlier_lo, earlier_kind) = self.decode(pack_base, encodebits * back, lobits)?;
            if earlier_kind == Z_EROFS_LCLUSTER_TYPE_NONHEAD {
                if earlier_lo & Z_EROFS_LI_D0_CBLKCNT != 0 {
                    // A CBLKCNT is the pack's own block count, not a distance
                    // back to a head.  The format consumes the entry before
                    // it as well, and adds the count to the running block.
                    if back == 0 {
                        break;
                    }
                    back -= 1;
                    nblk += earlier_lo & !Z_EROFS_LI_D0_CBLKCNT;
                    continue;
                }
                if self.big_pcluster {
                    if earlier_lo <= 1 {
                        return None;
                    }
                    back = back.saturating_sub(earlier_lo as usize - 2);
                    continue;
                }
                if earlier_lo as usize > back {
                    break;
                }
                back -= earlier_lo as usize;
            }
            nblk += 1;
        }
        Some(Lcluster::Head {
            clusterofs: lo as u16,
            pblk: base + nblk,
            second: kind == Z_EROFS_LCLUSTER_TYPE_HEAD2,
        })
    }

    /// Read `lobits + 2` bits at `bit` within the index: `(lo, type)`.
    fn decode(&self, base: usize, bit: usize, lobits: u32) -> Option<(u32, u8)> {
        let at = base + bit / 8;
        let shift = bit % 8;
        let mut word = 0u32;
        for i in 0..4usize {
            word |= u32::from(*self.data.get(at + i).unwrap_or(&0)) << (8 * i);
        }
        let value = word >> shift;
        let lo = value & ((1u32 << lobits) - 1);
        let kind = (value >> lobits) as u8 & 3;
        Some((lo, kind))
    }
}

// Tests

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// Build a minimal valid superblock in a buffer and parse it back.
    #[test]
    fn parse_minimal_superblock() {
        let mut buf = vec![0u8; 4096];
        let sb_off = EROFS_SUPERBLOCK_OFFSET as usize;

        // Magic
        buf[sb_off..sb_off + 4].copy_from_slice(&EROFS_MAGIC.to_le_bytes());
        // blkszbits = 12 (4096)
        buf[sb_off + 0x0C] = 12;
        // root_nid = 2 (non-zero)
        buf[sb_off + 0x0E..sb_off + 0x10].copy_from_slice(&2u16.to_le_bytes());
        // inos = 100
        buf[sb_off + 0x10..sb_off + 0x18].copy_from_slice(&100u64.to_le_bytes());
        // blocks = 1024
        buf[sb_off + 0x24..sb_off + 0x28].copy_from_slice(&1024u32.to_le_bytes());
        // meta_blkaddr = 64
        buf[sb_off + 0x28..sb_off + 0x2C].copy_from_slice(&64u32.to_le_bytes());
        // Feature INCOMPAT with NID_TABLE set
        buf[sb_off + 0x50..sb_off + 0x54]
            .copy_from_slice(&super::super::tests::NID_TABLE_FEATURE.to_le_bytes());

        let sb = ErofsSuperblock::parse(&buf[sb_off..]).expect("valid superblock");
        assert_eq!(sb.magic, EROFS_MAGIC);
        assert_eq!(sb.blkszbits, 12);
        assert_eq!(sb.root_nid, 2);
        assert_eq!(sb.block_size(), 4096);
        assert_eq!(sb.meta_blkaddr, 64);
        assert!(sb.validate_root_nid());
    }

    #[test]
    fn parse_superblock_rejects_wrong_magic() {
        let mut buf = vec![0u8; 128];
        buf[0x50..0x54].copy_from_slice(&super::super::tests::NID_TABLE_FEATURE.to_le_bytes());
        // Wrong magic
        buf[0x00..0x04].copy_from_slice(&0xDEADBEEFu32.to_le_bytes());
        assert!(ErofsSuperblock::parse(&buf).is_none());
    }

    /// A superblock without the NID-table bit is **accepted**, because that
    /// bit is optional and `mkfs.erofs` leaves it clear.
    ///
    /// This test used to assert the opposite -- `parse` answering `None` --
    /// and that assertion was the defect: measured on a volume `mkfs.erofs`
    /// made, `feature_incompat` was `0x0` and the driver refused it with
    /// `Unsupported`, while the root inode sat exactly where `nid_to_location`
    /// says it would, at byte 1152, carrying a directory inode with mode
    /// `0o40775`.
    ///
    /// What a reader has to keep apart is "the bit is optional" from "an
    /// unknown feature is ignored".  The bit chooses between two addressing
    /// schemes and this driver implements the inline one; a bit it does not
    /// know is a different question, and `chunked_file` below is the one that
    /// stays refused.
    #[test]
    fn parse_superblock_accepts_a_missing_nid_table() {
        let mut buf = vec![0u8; 128];
        buf[0x00..0x04].copy_from_slice(&EROFS_MAGIC.to_le_bytes());
        buf[0x0C] = 12; // 4K blocks, so `inode_size` derives
        // No NID_TABLE feature flag, which is what `mkfs.erofs` writes.
        buf[0x50..0x54].copy_from_slice(&0u32.to_le_bytes());
        let sb = ErofsSuperblock::parse(&buf).expect("the bit is optional");
        // And the addressing still computes: a NID is its own offset when the
        // table is absent, which is the scheme `nid_to_location` spells.
        assert_eq!(sb.nid_to_location(0), (0, 0));
    }

    /// A superblock that says `chunked_file` is still refused.
    ///
    /// The other half of the pair above: dropping the NID-table requirement
    /// must not drop every feature check, and chunked files are the one whose
    /// extents `read_file` cannot map.
    #[test]
    fn parse_superblock_rejects_chunked_files() {
        let mut buf = vec![0u8; 128];
        buf[0x00..0x04].copy_from_slice(&EROFS_MAGIC.to_le_bytes());
        buf[0x50..0x54].copy_from_slice(&EROFS_FEATURE_INCOMPAT_CHUNKED_FILE.to_le_bytes());
        assert!(ErofsSuperblock::parse(&buf).is_none());
    }

    #[test]
    fn nid_to_location_correct() {
        let mut buf = vec![0u8; 128];
        buf[0x00..0x04].copy_from_slice(&EROFS_MAGIC.to_le_bytes());
        buf[0x0C] = 12; // 4K blocks
        buf[0x0E..0x10].copy_from_slice(&2u16.to_le_bytes());
        buf[0x10..0x18].copy_from_slice(&100u64.to_le_bytes());
        buf[0x28..0x2C].copy_from_slice(&64u32.to_le_bytes()); // meta at block 64
        buf[0x50..0x54].copy_from_slice(&super::super::tests::NID_TABLE_FEATURE.to_le_bytes());

        let sb = ErofsSuperblock::parse(&buf).expect("valid");
        // NID 0 → block 64, offset 0
        let (blk, off) = sb.nid_to_location(0);
        assert_eq!(blk, 64);
        assert_eq!(off, 0);

        // NID 1 → block 64, offset 32
        let (blk, off) = sb.nid_to_location(1);
        assert_eq!(blk, 64);
        assert_eq!(off, 32);

        // NID 128 → block 65, offset 0 (128 * 32 = 4096 = 1 block)
        let (blk, off) = sb.nid_to_location(128);
        assert_eq!(blk, 65);
        assert_eq!(off, 0);
    }
}
