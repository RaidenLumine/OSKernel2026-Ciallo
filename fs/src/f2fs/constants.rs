//! fs/src/f2fs/constants.rs
//!
//! f2fs's on-disk constants: the superblock's field offsets, the inode's
//! contiguous layout, and the structural numbers the format fixes
//! segment geometry, the NAT's entry size, the root's node id, and the two
//! sentinel block addresses a hole and a fresh allocation read as.

// The inode's field offsets, contiguous from zero.

/// Offset of `i_mode` within the inode block (u16).
pub(super) const F2FS_INODE_MODE_OFF: usize = 0;
/// Offset of `i_uid` (u32).
pub(super) const F2FS_INODE_UID_OFF: usize = 4;
/// Offset of `i_gid` (u32).
pub(super) const F2FS_INODE_GID_OFF: usize = 8;
/// Offset of `i_links` (u32).
pub(super) const F2FS_INODE_LINKS_OFF: usize = 12;
/// Offset of `i_size` (u64).
pub(super) const F2FS_INODE_SIZE_OFF: usize = 16;
/// Offset of `i_blocks` (u64, in 512-byte sectors).
pub(super) const F2FS_INODE_BLOCKS_OFF: usize = 24;
/// Offset of `i_atime` (u64 seconds).
pub(super) const F2FS_INODE_ATIME_OFF: usize = 32;
/// Offset of `i_ctime` (u64 seconds).
pub(super) const F2FS_INODE_CTIME_OFF: usize = 40;
/// Offset of `i_mtime` (u64 seconds).
pub(super) const F2FS_INODE_MTIME_OFF: usize = 48;
/// Offset of `i_atime_nsec` (u32).
pub(super) const F2FS_INODE_ATIME_NSEC_OFF: usize = 56;
/// Offset of `i_ctime_nsec` (u32).
pub(super) const F2FS_INODE_CTIME_NSEC_OFF: usize = 60;
/// Offset of `i_mtime_nsec` (u32).
pub(super) const F2FS_INODE_MTIME_NSEC_OFF: usize = 64;
/// Offset of `i_xattr_nid` (u32), which is in the union `i_current_depth`
/// shares with `i_gc_failures`.
pub(super) const F2FS_INODE_XATTR_NID_OFF: usize = 76;
/// Offset of `i_flags`.
pub(super) const F2FS_INODE_FLAGS_OFF: usize = 80;
/// Start of the `i_addr` block-pointer array.
///
/// ## It is 360, and the first version read 80
///
/// Everything before `i_addr` is
/// `i_mode`(2) `i_advise`(1) `i_inline`(1) `i_uid`(4) `i_gid`(4)
/// `i_links`(4) `i_size`(8) `i_blocks`(8) the three 8-byte times, four
/// four-byte nano fields, `i_current_depth`(4) `i_xattr_nid`(4) `i_flags`(4)
/// `i_pino`(4) `i_namelen`(4) **`i_name`(255)** `i_dir_level`(1) and
/// `i_ext`(12), which is 360 bytes exactly.
///
/// The first version read 80, where `i_flags` is, and a directory's data block
/// therefore came from the file's own name bytes: measured on a `mkfs.f2fs`
/// volume, the root inode's pointer is 5632 at offset 360 and whatever sat at
/// 80 was this driver's answer.
pub(super) const F2FS_INODE_ADDR_OFF: usize = 360;

// The mode word's file-type mask and the types this driver reads.

pub(super) const F2FS_S_IFMT: u16 = 0xF000;
pub(super) const F2FS_S_IFREG: u16 = 0x8000;
pub(super) const F2FS_S_IFDIR: u16 = 0x4000;
pub(super) const F2FS_S_IFCHR: u16 = 0x2000;
pub(super) const F2FS_S_IFBLK: u16 = 0x6000;
pub(super) const F2FS_S_IFLNK: u16 = 0xA000;

// Directory-entry file-type codes.

pub(super) const F2FS_FT_REG_FILE: u8 = 1;
pub(super) const F2FS_FT_DIR: u8 = 2;
pub(super) const F2FS_FT_CHRDEV: u8 = 3;
pub(super) const F2FS_FT_BLKDEV: u8 = 4;
pub(super) const F2FS_FT_SYMLINK: u8 = 7;

// The superblock's field offsets.  These match the f2fs superblock layout
// up to `F2FS_SB_META_INO_OFF`; the trailing fields use the packed layout
// this driver's own parser reads.

/// The superblock's magic.
pub(super) const F2FS_MAGIC: u32 = 0xF2F5_2010;

pub(super) const F2FS_SB_MAGIC_OFF: usize = 0;
pub(super) const F2FS_SB_MAJOR_VER_OFF: usize = 4;
pub(super) const F2FS_SB_MINOR_VER_OFF: usize = 6;
pub(super) const F2FS_SB_LOG_SECTORSIZE_OFF: usize = 8;
pub(super) const F2FS_SB_LOG_SECTORS_PER_BLOCK_OFF: usize = 12;
pub(super) const F2FS_SB_LOG_BLOCKSIZE_OFF: usize = 16;
pub(super) const F2FS_SB_LOG_BLOCKS_PER_SEG_OFF: usize = 20;
pub(super) const F2FS_SB_SEGS_PER_SEC_OFF: usize = 24;
pub(super) const F2FS_SB_SECS_PER_ZONE_OFF: usize = 28;
pub(super) const F2FS_SB_CHECKSUM_OFFSET_OFF: usize = 32;
pub(super) const F2FS_SB_BLOCK_COUNT_OFF: usize = 36;
pub(super) const F2FS_SB_SECTION_COUNT_OFF: usize = 44;
pub(super) const F2FS_SB_SEGMENT_COUNT_OFF: usize = 48;
pub(super) const F2FS_SB_SEGMENT_COUNT_CKPT_OFF: usize = 52;
pub(super) const F2FS_SB_SEGMENT_COUNT_SIT_OFF: usize = 56;
pub(super) const F2FS_SB_SEGMENT_COUNT_NAT_OFF: usize = 60;
pub(super) const F2FS_SB_SEGMENT_COUNT_SSA_OFF: usize = 64;
pub(super) const F2FS_SB_SEGMENT_COUNT_MAIN_OFF: usize = 68;
pub(super) const F2FS_SB_SEGMENT0_BLKADDR_OFF: usize = 72;
pub(super) const F2FS_SB_CP_BLKADDR_OFF: usize = 76;
pub(super) const F2FS_SB_SIT_BLKADDR_OFF: usize = 80;
pub(super) const F2FS_SB_NAT_BLKADDR_OFF: usize = 84;
pub(super) const F2FS_SB_SSA_BLKADDR_OFF: usize = 88;
pub(super) const F2FS_SB_MAIN_BLKADDR_OFF: usize = 92;
pub(super) const F2FS_SB_ROOT_INO_OFF: usize = 96;
pub(super) const F2FS_SB_NODE_INO_OFF: usize = 100;
pub(super) const F2FS_SB_META_INO_OFF: usize = 104;
/// `uuid[16]` at 108, `volume_name` is `__le16[512]` so 1024 bytes at 124,
/// `extension_count` at 1148, `extension_list[64][8]` at 1152.
pub(super) const F2FS_SB_CP_PAYLOAD_OFF: usize = 1664;
/// `version[256]` at 1668 and `init_version[256]` at 1924, so the feature
/// word is at 2180.
pub(super) const F2FS_SB_FEATURE_OFF: usize = 2180;

/// The superblock's whole on-disk size, from `magic` to `crc`.
///
/// It is 3024 bytes, which is past a 1024-byte sector and past the 2048 at
/// the halfway mark of a 4096-byte block: a reader that took one sector read
/// `magic` alone and a reader that took the first 1024 read nothing after
/// `root_ino`.  This is the bound both the parser and the writer use.
pub(super) const F2FS_SUPERBLOCK_SIZE: usize = 3024;

/// The superblock's byte offset in the volume.
///
/// `F2FS_SUPER_OFFSET` in the kernel's own `f2fs_fs.h`, and the driver's first
/// version read it at zero: measured, the bytes at zero are the start of a
/// zero-filled block and the superblock's `magic` is the first word of the
/// block at 1024.
pub(super) const F2FS_SUPER_OFFSET: usize = 1024;

// The checkpoint's field offsets the driver reads and writes, as `struct
// f2fs_checkpoint` in the kernel's `include/linux/f2fs_fs.h` packs them.
// The whole fixed part, for the record: `checkpoint_ver` (u64) at 0,
// `user_block_count` (u64) at 8, `valid_block_count` (u64) at 16, the three
// segment policy words at 24..36, the active node segments' numbers at 36
// and offsets at 68, the data segments' at 84 and 116, `ckpt_flags` at 132,
// `cp_pack_total_block_count` at 136, `cp_pack_start_sum` at 140, the valid
// node and inode counts at 144 and 148, `next_free_nid` at 152, the two
// version bitmap byte sizes at 156 and 160, `checksum_offset` at 164,
// `elapsed_time` (u64) at 168, `alloc_type[MAX_ACTIVE_LOGS]` at 176, and
// `sit_nat_version_bitmap` at 192.  The NAT and SIT journals are not in this
// block at all: they live in the pack's summary blocks.

pub(super) const F2FS_CP_CHECK_VER_OFF: usize = 0;
/// The active node segments' table: eight u32 segment numbers at 36 and
/// eight u16 block offsets at 68; the data segments' at 84 and 116.  The
/// mount continues appending where the last session left off, which is what
/// these tables exist to say -- the first version read none of them and
/// started its allocator at "the SIT's first free segment", which on a
/// `mkfs.f2fs` volume is the segment the root's own node lives in, because
/// the tool leaves the SIT zeroed.
pub(super) const F2FS_CP_CUR_NODE_SEGNO_OFF: usize = 36;
pub(super) const F2FS_CP_CUR_NODE_BLKOFF_OFF: usize = 68;
pub(super) const F2FS_CP_CUR_DATA_SEGNO_OFF: usize = 84;
pub(super) const F2FS_CP_CUR_DATA_BLKOFF_OFF: usize = 116;
/// A summary entry is seven bytes: the owner's NID (4), a version (1), and
/// the block's index in that owner's pointer list (2).
pub(super) const F2FS_SUMMARY_ENTRY_SIZE: usize = 7;
/// The summary block's footer is its last five bytes: a type byte -- zero
/// for data, one for node -- and a checksum the mount path here does not
/// verify.
pub(super) const F2FS_SUM_FOOTER_SIZE: usize = 5;
/// The summary block's journal region: block size, minus the footer, minus
/// the 512 seven-byte entries the region before it holds.
pub(super) const F2FS_SUM_JOURNAL_SIZE: usize =
    F2FS_DEFAULT_BLOCK_SIZE - F2FS_SUM_FOOTER_SIZE - 512 * F2FS_SUMMARY_ENTRY_SIZE;
/// `enum CURSEG_*`: the order the format numbers its log types, and what a
/// SIT entry's type bits carry.  Hot data is zero and hot node is three --
/// the two this driver's streams append to.
pub(super) const F2FS_CURSEG_HOT_DATA: u16 = 0;
pub(super) const F2FS_CURSEG_HOT_NODE: u16 = 3;

/// How many summary blocks a pack carries: one per log type, three data and
/// three node.
pub(super) const F2FS_PACK_SUMMARY_BLOCKS: u32 = 6;

/// `SUM_TYPE_DATA` and `SUM_TYPE_NODE`, the footer's two values.
pub(super) const F2FS_SUM_TYPE_DATA: u8 = 0;
pub(super) const F2FS_SUM_TYPE_NODE: u8 = 1;

/// The node footer's fields, from the end of a node block backwards:
/// `struct node_footer` is the last 24 bytes -- `nid`@-24, `ino`@-20,
/// `flag`@-16, `cp_ver`@-12 (u64), `next_blkaddr`@-4.
pub(super) const F2FS_NODE_FOOTER_NID_OFF: usize = 4072;
pub(super) const F2FS_NODE_FOOTER_INO_OFF: usize = 4076;
pub(super) const F2FS_NODE_FOOTER_CP_VER_OFF: usize = 4084;
pub(super) const F2FS_NODE_FOOTER_NEXT_OFF: usize = 4092;
pub(super) const F2FS_CP_VALID_BLOCK_COUNT_OFF: usize = 16;
pub(super) const F2FS_CP_CKPT_FLAGS_OFF: usize = 132;
pub(super) const F2FS_CP_PACK_TOTAL_BLOCK_COUNT_OFF: usize = 136;
pub(super) const F2FS_CP_PACK_START_SUM_OFF: usize = 140;
pub(super) const F2FS_CP_VALID_NODE_COUNT_OFF: usize = 144;
pub(super) const F2FS_CP_VALID_INODE_COUNT_OFF: usize = 148;
pub(super) const F2FS_CP_NEXT_FREE_NID_OFF: usize = 152;
/// `checksum_offset` at 164: where in the block the CRC word sits, and the
/// length the CRC covers.  A `mkfs.f2fs` volume puts it at 4092, the block's
/// last word.
pub(super) const F2FS_CP_CHECKSUM_OFFSET_OFF: usize = 164;

/// The checkpoint flags the format defines, as `CP_*_FLAG` in the header.
/// The compact one changes where the pack's NAT journal sits -- the block's
/// own byte zero instead of after the summary entries -- which is why the
/// writer reads it before writing a journal.
pub(super) const F2FS_CP_UMOUNT_FLAG: u32 = 0x0000_0001;
pub(super) const F2FS_CP_COMPACT_SUM_FLAG: u32 = 0x0000_0004;
pub(super) const F2FS_CP_NAT_BITS_FLAG: u32 = 0x0000_0080;
pub(super) const F2FS_CP_LARGE_NAT_BITMAP_FLAG: u32 = 0x0000_0400;

// The structural numbers the format fixes.

/// The block size a formatted volume uses.
pub(super) const F2FS_DEFAULT_BLOCK_SIZE: usize = 4096;
/// Direct block addresses stored inline in an inode.
pub(super) const F2FS_ADDRS_PER_INODE: usize = 923;
/// A NAT entry's size: block address plus owner inode.
/// A NAT entry, as the kernel's `struct f2fs_nat_entry` packs it:
/// `version`(1) `ino`(4) `block_addr`(4), nine bytes.
///
/// The driver's first version used eight and read `block_addr` from offset 0,
/// so on a real volume every lookup answered its block address as this
/// driver's reading of the inode number.  Measured on a `mkfs.f2fs` volume:
/// nid 1's entry is `00 01000000 01000000` and nid 3's is
/// `00 03000000 00100000`, which is version, inode and block in that order.
pub(super) const F2FS_NAT_ENTRY_SIZE: usize = 9;
/// A SIT entry, as `struct f2fs_sit_entry` packs it: `vblocks`(2)
/// `valid_map[64]` `mtime`(8) -- **74 bytes**, not the 66 the first version
/// read.  The eight bytes of mtime at the end are easy to drop because the
/// driver never reads one, and the cost is silent: a SIT area written at
/// 66-byte strides misaligns every entry past the first, and `fsck.f2fs`
/// then reads the volume's own table as an entry whose count says zero
/// while its bitmap holds three bits -- measured, its self-consistency
/// assert on the very volume this driver had written.
pub(super) const F2FS_SIT_ENTRY_SIZE: usize = 74;
/// NAT entries one block holds.
/// A checkpoint's NAT journal entry: the NID (4), the node version (1), and
/// the nine-byte entry the NAT area carries -- thirteen bytes, the stride
/// both journal forms step.
pub(super) const F2FS_NAT_JOURNAL_ENTRY_SIZE: usize = 13;
/// A checkpoint's SIT journal entry: the segment number (4) and the
/// seventy-four-byte SIT entry -- seventy-eight bytes, `sizeof(struct
/// sit_journal_entry)`.
pub(super) const F2FS_SIT_JOURNAL_ENTRY_SIZE: usize = 4 + F2FS_SIT_ENTRY_SIZE;
pub(super) const F2FS_NAT_ENTRIES_PER_BLOCK: usize = F2FS_DEFAULT_BLOCK_SIZE / F2FS_NAT_ENTRY_SIZE;
/// The bytes one directory name slot covers, `F2FS_SLOT_LEN`.
pub(super) const F2FS_SLOT_LEN: usize = 8;
/// The bytes `i_name` holds, `F2FS_NAME_LEN`: the longest name the format
/// stores, across as many directory slots as it takes.
pub(super) const F2FS_NAME_LEN: usize = 255;
/// The root's NID.
pub(super) const F2FS_NID_ROOT: u32 = 3;
/// The block address a hole reads as.
pub(super) const F2FS_NULL_ADDR: u32 = 0x0000_0000;
/// The block address a freshly reserved node reads as.
pub(super) const F2FS_NEW_ADDR: u32 = 0xFFFF_FFFF;
