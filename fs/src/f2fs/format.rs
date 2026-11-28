//! fs/src/f2fs/format.rs
//!
//! Making a volume: the on-disk structures a fresh f2fs needs, written onto
//! a device so [`super::F2fsVolume::open`] can mount it.
//!
//! The layout is the geometry a `mkfs.f2fs` volume carries, shrunk only in
//! the main area's segment count: the superblock alone in the volume's
//! leading segment, then one segment per checkpoint copy, a pair of
//! segments each for the SIT and the NAT (the paired counts the format's
//! fields mean), one for the SSA, and the main area's segments after that.
//! Every area starts on a segment boundary, which is what makes the two
//! checkpoint copies one segment apart and the derived NAT and SIT sizes
//! land inside the areas that hold them.

use alloc::vec;

use crate::block_cache::BlockCache;

use abi::Result;

use super::constants::*;
use super::types::*;

/// How many NAT entries a fresh volume's table holds.
const NAT_ENTRIES: u32 = 64;
/// How many segments a fresh volume's main area has.
const SEGMENTS: u32 = 2;

/// Write a fresh f2fs volume onto `device`.
pub(super) fn format(cache: &BlockCache) -> Result<()> {
    let block_size = F2FS_DEFAULT_BLOCK_SIZE;
    let blocks_per_seg = 512u32; // 2 ^ log_blocks_per_seg
    let sectors_per_block = (block_size / 512) as u64;

    // The layout: the superblock's segment, then a segment per area.
    //
    // The segment counts below are not decoration.  The specification derives
    // the NAT area's size from `segment_count_nat >> 1` segments and the SIT's
    // from `segment_count_sit >> 1`, so a formatter that declares one segment
    // for either says its tables are **zero** blocks long, and a reader that
    // honours the format then builds an empty cache.  This formatter writes one
    // SIT and one NAT block, so it declares two segments each -- the paired
    // count the field means -- and the areas each own the segments their count
    // names, on the boundaries a `mkfs.f2fs` volume places them at.
    let sb_seg_blocks: u32 = blocks_per_seg; // the leading segment holds the superblock
    let cp0_blkaddr: u32 = sb_seg_blocks;
    let cp1_blkaddr: u32 = cp0_blkaddr + blocks_per_seg;
    let sit_blkaddr: u32 = cp1_blkaddr + blocks_per_seg;
    let nat_blkaddr: u32 = sit_blkaddr + 2 * blocks_per_seg;
    let ssa_blkaddr: u32 = nat_blkaddr + 2 * blocks_per_seg;
    let main_blkaddr: u32 = ssa_blkaddr + blocks_per_seg;
    let segment0_blkaddr: u32 = cp0_blkaddr;
    // The node stream and the data stream never share a segment: the
    // checkpoint keeps a table for each, and a tool-made volume gives the
    // node stream its own segments and the data stream theirs.  The root's
    // node is the node stream's first block and its data block the data
    // stream's first -- one segment apart here, the smallest layout that
    // keeps the two cursors from ever writing the same block.
    let root_inode_block = main_blkaddr;
    let root_data_block = main_blkaddr + blocks_per_seg;
    let total_blocks: u64 = main_blkaddr as u64 + blocks_per_seg as u64 * SEGMENTS as u64;

    let put_block = |cache: &BlockCache, blkaddr: u32, data: &[u8]| -> Result<()> {
        let lba = blkaddr as u64 * sectors_per_block;
        for i in 0..sectors_per_block as usize {
            cache.write_through(lba + i as u64, &data[i * 512..(i + 1) * 512])?;
        }
        Ok(())
    };

    // the superblock

    let sb = F2fsSuperblock {
        magic: F2FS_MAGIC,
        major_ver: 1,
        minor_ver: 0,
        log_sectorsize: 9,
        log_sectors_per_block: 3,
        log_blocksize: 12,
        log_blocks_per_seg: 9,
        segs_per_sec: 1,
        secs_per_zone: 1,
        checksum_offset: 0,
        block_count: total_blocks,
        section_count: SEGMENTS,
        segment_count: 2 + 2 + 2 + 1 + SEGMENTS,
        segment_count_ckpt: 2,
        segment_count_sit: 2,
        segment_count_nat: 2,
        segment_count_ssa: 1,
        segment_count_main: SEGMENTS,
        segment0_blkaddr,
        cp_blkaddr: cp0_blkaddr,
        sit_blkaddr,
        nat_blkaddr,
        ssa_blkaddr,
        main_blkaddr,
        root_ino: F2FS_NID_ROOT,
        node_ino: 1,
        meta_ino: 2,
        cp_payload: 0,
        feature: 0,
    };
    // The superblock is `F2FS_SUPERBLOCK_SIZE` bytes at `F2FS_SUPER_OFFSET`,
    // which is 1024 bytes into the volume and runs past block zero's end.  The
    // format writes it there and the reader looks there, so this writes the two
    // whole blocks around it.
    let mut structure = vec![0u8; F2FS_SUPERBLOCK_SIZE];
    write_f2fs_superblock(&sb, &mut structure);
    let first = (F2FS_SUPER_OFFSET / block_size) as u32;
    let in_first = (block_size - F2FS_SUPER_OFFSET % block_size).min(structure.len());
    let mut whole = vec![0u8; block_size];
    whole[F2FS_SUPER_OFFSET % block_size..F2FS_SUPER_OFFSET % block_size + in_first]
        .copy_from_slice(&structure[..in_first]);
    put_block(cache, first, &whole)?;
    let rest = &structure[in_first..];
    if !rest.is_empty() {
        let mut next = vec![0u8; block_size];
        next[..rest.len()].copy_from_slice(rest);
        put_block(cache, first + 1, &next)?;
    }

    // the checkpoints

    // The active segments name what the fresh volume already spent: the
    // root's node is main segment 0's first block and its data block the
    // second, so the node cursor continues at offset 1 and the data cursor
    // at 2 -- the same fact a `mkfs.f2fs` volume's checkpoint carries.
    let cp_winner = F2fsCheckpoint {
        check_ver: 1,
        ckpt_flags: F2FS_CP_UMOUNT_FLAG,
        valid_block_count: 2,
        valid_node_count: 1,
        valid_inode_count: 1,
        next_free_nid: F2FS_NID_ROOT + 1,
        cp_pack_start_sum: 1,
        cur_node_segno: 0,
        cur_node_blkoff: 1,
        cur_data_segno: 1,
        cur_data_blkoff: 1,
        cp_copy: 0,
    };
    {
        let mut block = vec![0u8; block_size];
        write_f2fs_checkpoint(&cp_winner, &mut block);
        put_block(cache, cp0_blkaddr, &block)?;

        let mut loser = cp_winner.clone();
        loser.check_ver = 0;
        block.fill(0);
        write_f2fs_checkpoint(&loser, &mut block);
        put_block(cache, cp1_blkaddr, &block)?;
    }

    // the SIT: one valid block per stream's own segment, each at the entry
    // index the format numbers from `segment0_blkaddr` -- the main area's
    // segment zero is entry `(main - seg0) / blocks_per_seg` here, and the
    // entries the meta segments own stay zeroed.

    {
        let meta_segments = (main_blkaddr - segment0_blkaddr) / blocks_per_seg;
        let mut block = vec![0u8; block_size];
        let mut node_entry = F2fsSitEntry {
            vblocks: 1,
            seg_type: F2FS_CURSEG_HOT_NODE,
            valid_map: [0u8; 64],
        };
        node_entry.valid_map[0] = 0x80; // the root's node block, offset zero, MSB first
        let node_at = meta_segments as usize * F2FS_SIT_ENTRY_SIZE;
        write_sit_entry(
            &node_entry,
            &mut block[node_at..node_at + F2FS_SIT_ENTRY_SIZE],
        );
        let mut data_entry = F2fsSitEntry {
            vblocks: 1,
            seg_type: F2FS_CURSEG_HOT_DATA,
            valid_map: [0u8; 64],
        };
        data_entry.valid_map[0] = 0x80; // the root's data block, offset zero, MSB first
        let data_at = (meta_segments as usize + 1) * F2FS_SIT_ENTRY_SIZE;
        write_sit_entry(
            &data_entry,
            &mut block[data_at..data_at + F2FS_SIT_ENTRY_SIZE],
        );
        put_block(cache, sit_blkaddr, &block)?;
    }

    // The SSA's summary blocks for the two active segments, at the fixed
    // positions the checkpoint's slot zero reads them from: the hot data
    // summary at ssa + 0 and the hot node summary at ssa + 3.  A summary
    // entry is seven bytes -- the owner's NID, a version, and the block's
    // index in that owner's pointer list -- and the footer's one byte names
    // the stream.  `fsck.f2fs` walks every data block a tree reaches through
    // this table, so a writer that skips it writes blocks no foreign reader
    // can attribute.
    {
        let ssa_data = vec![0u8; block_size];
        let mut data_summary = ssa_data;
        // The root's data block: segment one, offset zero, owned by the root.
        data_summary[0..4].copy_from_slice(&F2FS_NID_ROOT.to_le_bytes());
        data_summary[5..7].copy_from_slice(&0u16.to_le_bytes());
        data_summary[block_size - 5] = 0; // SUM_TYPE_DATA
        put_block(cache, ssa_blkaddr, &data_summary)?;

        let mut node_summary = vec![0u8; block_size];
        node_summary[0..4].copy_from_slice(&F2FS_NID_ROOT.to_le_bytes());
        node_summary[5..7].copy_from_slice(&0u16.to_le_bytes());
        node_summary[block_size - 5] = 1; // SUM_TYPE_NODE
        put_block(cache, ssa_blkaddr + 3, &node_summary)?;
    }

    // the NAT: the root's NID names its block

    {
        let mut block = vec![0u8; block_size];
        for nid in 0..NAT_ENTRIES {
            let entry = F2fsNatEntry {
                block_addr: if nid == F2FS_NID_ROOT {
                    root_inode_block
                } else {
                    F2FS_NULL_ADDR
                },
                ino: if nid == F2FS_NID_ROOT {
                    F2FS_NID_ROOT
                } else {
                    0
                },
            };
            let off = nid as usize * F2FS_NAT_ENTRY_SIZE;
            write_nat_entry(&entry, &mut block[off..off + F2FS_NAT_ENTRY_SIZE]);
        }
        put_block(cache, nat_blkaddr, &block)?;
    }

    // the SSA: written zeroed, and never read by this driver

    {
        let block = vec![0u8; block_size];
        put_block(cache, ssa_blkaddr, &block)?;
    }

    // the root inode, and its data block with the dot entries

    let mut root_inode = empty_root_inode();
    root_inode.i_addr[0] = root_data_block;
    let mut inode_block = vec![0u8; block_size];
    write_f2fs_inode(&root_inode, &mut inode_block);
    put_block(cache, root_inode_block, &inode_block)?;

    // The root's directory block, in the format's own layout: a bitmap, the
    // slot table, and a name table, with `.` and `..` in the first two slots.
    let mut data_block = vec![0u8; block_size];
    write_f2fs_dir_block(
        &mut data_block,
        &[
            (F2FS_NID_ROOT, ".", F2FS_FT_DIR),
            (F2FS_NID_ROOT, "..", F2FS_FT_DIR),
        ],
    );
    put_block(cache, root_data_block, &data_block)?;

    cache.flush()?;
    Ok(())
}

/// The root directory's inode, as the formatter writes it: links for the
/// dot entries, a size for the dot entries' records, one sector's worth of
/// blocks, and the data block in `i_addr[0]`.
fn empty_root_inode() -> F2fsInode {
    let mut inode = F2fsInode {
        i_mode: F2FS_S_IFDIR | 0o755,
        i_uid: 0,
        i_gid: 0,
        i_links: 2,
        i_size: F2FS_DEFAULT_BLOCK_SIZE as u64,
        i_blocks: 2, // the node's own block, plus the one the root maps
        i_atime: 0,
        i_ctime: 0,
        i_mtime: 0,
        i_atime_nsec: 0,
        i_ctime_nsec: 0,
        i_mtime_nsec: 0,
        i_xattr_nid: 0,
        i_flags: 0,
        i_addr: [F2FS_NULL_ADDR; F2FS_ADDRS_PER_INODE],
    };
    inode.i_addr[0] = F2FS_NULL_ADDR;
    inode
}
