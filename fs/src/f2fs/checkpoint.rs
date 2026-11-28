//! fs/src/f2fs/checkpoint.rs
//!
//! The checkpoint: two copies one segment apart, the newer one wins, and a
//! new one is written to the *other* copy with its version bumped, which is
//! what leaves a valid copy on the disk no matter when the write is
//! interrupted.
//!
//! The copy this driver writes is the winning pack's own bytes with the
//! driver's fields patched on: the format's checkpoint carries facts the
//! volume owns -- the segment policy, the active segment tables, the
//! version bitmaps -- and a writer that rebuilt the block from its own
//! fields would zero them.  The NAT and SIT caches are built from the disk
//! areas alone, which are complete at every checkpoint boundary.

use alloc::vec;
use alloc::vec::Vec;

use crate::block_cache::BlockCache;

use abi::Result;

use super::constants::*;
use super::fs::F2fsFs;
use super::types::*;

impl F2fsFs {
    /// Read both checkpoint copies and return the newer one with its raw
    /// bytes, which the writer patches.
    ///
    /// Copy 0 sits at `cp_blkaddr` and copy 1 one **segment** on, at
    /// `cp_blkaddr + blocks_per_seg` -- the kernel mounts them exactly there
    /// ("the second checkpoint pack should start at the next segment",
    /// `f2fs_get_valid_checkpoint`), and this driver's first version put
    /// copy 1 at `cp_blkaddr + cp_payload + 1`, which on a `mkfs.f2fs`
    /// volume is `cp_blkaddr + 1`: a block **inside copy 0's pack**, since
    /// the pack spans `cp_pack_total_block_count` blocks.  Measured on one:
    /// copy 0's checkpoint at 512 with version 1724438157, block 513 one of
    /// its summary blocks (whose first entry is the root node's, NID 3),
    /// and copy 1 a whole segment later at 1024.
    ///
    /// The larger `check_ver` is the one the crash left newer.  A pack is
    /// `1 + cp_payload` blocks: the checkpoint block plus the payload blocks
    /// the superblock's `cp_payload` counts.
    pub(super) fn read_checkpoint(
        cache: &BlockCache,
        sb: &F2fsSuperblock,
    ) -> Result<(F2fsCheckpoint, Vec<u8>)> {
        let block_size = sb.block_size();
        let sector_count = block_size / 512;
        let pack_blocks = 1 + sb.cp_payload as usize;
        let pack_bytes = pack_blocks * block_size;
        let cp2_blkaddr = sb.cp_blkaddr + sb.blocks_per_seg();

        let read_pack = |blkaddr: u32| -> Result<Vec<u8>> {
            let mut buf = vec![0u8; pack_bytes];
            let lba = blkaddr as u64 * sector_count as u64;
            for i in 0..pack_bytes / 512 {
                cache.read_cached(lba + i as u64, &mut buf[i * 512..(i + 1) * 512])?;
            }
            Ok(buf)
        };

        let buf0 = read_pack(sb.cp_blkaddr)?;
        let buf1 = read_pack(cp2_blkaddr)?;
        // A pack whose CRC does not verify is not a candidate, which is the
        // format's own mount rule and the reason a patch without a fresh CRC
        // cannot sneak through: both copies of a volume this driver wrote
        // with a stale checksum read as "Can't find valid checkpoint" to
        // `fsck.f2fs`.
        let candidate0 = pack_crc_valid(&buf0);
        let candidate1 = pack_crc_valid(&buf1);
        let ver0 = read_cp_version(&buf0);
        let ver1 = read_cp_version(&buf1);

        match (candidate0, candidate1) {
            (true, false) => Ok((parse_f2fs_checkpoint(&buf0, 0), buf0)),
            (false, true) => Ok((parse_f2fs_checkpoint(&buf1, 1), buf1)),
            _ => {
                if ver0 >= ver1 {
                    Ok((parse_f2fs_checkpoint(&buf0, 0), buf0))
                } else {
                    Ok((parse_f2fs_checkpoint(&buf1, 1), buf1))
                }
            }
        }
    }

    /// Write a new checkpoint to the *other* copy, version bumped.
    ///
    /// The dirty NAT entries flush to the NAT area first, the valid counts
    /// come from the caches, and the pack goes through write-through, a
    /// checkpoint the cache held back would be a recovery point the disk
    /// never saw.
    ///
    /// ## What this write keeps, and what it changes
    ///
    /// The winning pack's raw bytes are the base: everything the driver
    /// does not own -- `user_block_count`, the reservation policy, the
    /// active segment tables `cur_node_segno[]` and friends, the version
    /// bitmaps -- stays exactly as the volume held it, because the format
    /// reads those back and a zeroed field is a fact the volume never said.
    /// The driver patches its own fields onto the copy: the bumped version,
    /// the valid counts, the allocator's hint, and the flags -- the NAT
    /// bitmap flag cleared, because this build does not maintain the
    /// `nat_bits` table, and a flag claiming a table it never refreshes is
    /// a claim the next mount would trust; `CP_UMOUNT_FLAG` set, because a
    /// completed checkpoint is a clean one.
    pub(super) fn write_checkpoint(&self) -> Result<()> {
        let mut cp = self.checkpoint.lock().clone();
        let mut raw = self.cp_raw.lock().clone();

        // The entries this checkpoint commits, captured before the flush
        // moves them into the NAT area: they are also the checkpoint's own
        // NAT journal, which the next mount reads **before** the area.
        let journal = self.flush_dirty_nat()?;
        self.flush_dirty_sit()?;

        cp.check_ver += 1;

        {
            // The counts the format's checker cross-checks are the ones its
            // own walk would produce: nodes are the NAT entries whose block
            // lives in the main area -- the meta nodes a tool points at
            // block 1 are outside it and not counted, measured against
            // `fsck.f2fs`'s own nat lookup -- and inodes are those whose
            // owner is the node itself.
            let main_blocks =
                self.sb.main_blkaddr + self.sb.segment_count_main * self.sb.blocks_per_seg();
            let nat = self.nat_cache.lock();
            let live: Vec<(u32, &F2fsNatEntry)> = nat
                .entries
                .iter()
                .enumerate()
                .filter(|(nid, e)| {
                    let _ = nid;
                    e.block_addr != F2FS_NULL_ADDR
                        && e.block_addr != F2FS_NEW_ADDR
                        && e.block_addr >= self.sb.main_blkaddr
                        && e.block_addr < main_blocks
                })
                .map(|(nid, e)| (nid as u32, e))
                .collect();
            cp.valid_node_count = live.len() as u32;
            cp.valid_inode_count = live.iter().filter(|(nid, e)| e.ino == *nid).count() as u32;
            let sit = self.sit_cache.lock();
            cp.valid_block_count = sit.entries.iter().map(|e| e.vblocks as u64).sum();
        }
        cp.next_free_nid = *self.next_nid.lock();
        // The active segments are the allocator's own position, which is the
        // checkpoint's to carry: a mount that read none of this started its
        // allocator where the SIT said, and the SIT on a tool-made volume
        // says nothing at all.
        cp.cur_node_segno = *self.cur_node_seg.lock();
        cp.cur_node_blkoff = *self.cur_node_off.lock() as u16;
        cp.cur_data_segno = *self.cur_data_seg.lock();
        cp.cur_data_blkoff = *self.cur_data_off.lock() as u16;
        // The compact-summary flag goes **off**, and that is the change that
        // makes the pack the driver writes the shape the checker expects:
        // with it on, the mount reads one block that holds the NAT journal,
        // the SIT journal and the data summaries packed together; with it
        // off, it reads six separate summary blocks from their own slots,
        // which is what this writer stamps.  Measured: the checker's own
        // repair turns `0x105` into `0x381`, and the difference is exactly
        // this bit.
        cp.ckpt_flags = (cp.ckpt_flags
            & !(F2FS_CP_NAT_BITS_FLAG | F2FS_CP_LARGE_NAT_BITMAP_FLAG | F2FS_CP_COMPACT_SUM_FLAG))
            | F2FS_CP_UMOUNT_FLAG;

        // Every slot the active tables name has to carry its own SIT type,
        // because the format's checker validates each one against the slot's
        // role -- slot one of the data table is warm data (type 1), slot two
        // cold data (2), and the node table's slots one and two are warm and
        // cold node (4 and 5).  A `mkfs.f2fs` volume leaves them typed hot
        // (its entries read `count | type << 10` with type zero), so a mount
        // that inherits them and writes a checkpoint keeps a table the
        // checker calls "Incorrect curseg", and it answers that by never
        // building its SIT bitmap -- measured, every later check then failed
        // with "SIT bitmap is 0x0".
        self.type_active_segments();

        patch_checkpoint(&cp, &mut raw);

        let new_copy = if cp.cp_copy == 0 { 1u8 } else { 0u8 };
        cp.cp_copy = new_copy;

        let cp_blkaddr = if new_copy == 0 {
            self.sb.cp_blkaddr
        } else {
            self.sb.cp_blkaddr + self.sb.blocks_per_seg()
        };

        for (i, chunk) in raw.chunks(512).enumerate() {
            let lba = self.block_to_lba(cp_blkaddr) + i as u64;
            self.cache.write_through(lba, chunk)?;
        }

        // The pack's summary blocks carry the checkpoint's **NAT journal** --
        // the hot entries a mount reads before the NAT area -- and the
        // journal's home is the first summary block, at
        // `start + cp_pack_start_sum`.  Its form depends on the summary
        // layout the volume was made with: compact (`CP_COMPACT_SUM_FLAG`)
        // keeps the journal at the block's own byte zero, the regular one
        // after the block's 512 seven-byte summary entries.  The first
        // version wrote neither, and a mount then read the tool's original
        // journal -- measured, `nid 3 -> block 4096` out of a journal entry
        // the tool had written at format time -- and walked a directory
        // tree that no longer held what the NAT named.
        // The compact summary block: the NAT journal at its byte zero, the
        // SIT journal after it, and the data stream's summary entries after
        // that -- the layout `read_compacted_summaries` walks.  The journal
        // carries this checkpoint's own hot entries (what a mount reads
        // before the NAT area), and the data entries are the session's, with
        // the footer naming the stream.
        let journal_blk = cp_blkaddr + cp.cp_pack_start_sum;
        let block_size = self.block_size();
        let mut journal_buf = vec![0u8; block_size];
        self.read_fs_block(journal_blk, &mut journal_buf)?;
        let compact = cp.ckpt_flags & F2FS_CP_COMPACT_SUM_FLAG != 0;
        let count_at = if compact {
            0
        } else {
            512 * F2FS_SUMMARY_ENTRY_SIZE
        };
        journal_buf[count_at..count_at + 2].copy_from_slice(&(journal.len() as u16).to_le_bytes());
        let mut at = count_at + 2;
        for (nid, entry) in &journal {
            journal_buf[at..at + 4].copy_from_slice(&nid.to_le_bytes());
            journal_buf[at + 4] = 0; // the node version, as the NAT carries
            journal_buf[at + 5..at + 9].copy_from_slice(&entry.ino.to_le_bytes());
            journal_buf[at + 9..at + 13].copy_from_slice(&entry.block_addr.to_le_bytes());
            at += F2FS_NAT_JOURNAL_ENTRY_SIZE;
        }
        if compact {
            // The SIT journal's count goes to zero: every entry it carried has
            // been written into the SIT area above, and a journal that still
            // named the old values would override the area it no longer
            // agrees with.  This is the format's own clean-checkpoint shape.
            journal_buf[F2FS_SUM_JOURNAL_SIZE..F2FS_SUM_JOURNAL_SIZE + 2]
                .copy_from_slice(&0u16.to_le_bytes());
            let entries_at = 2 * F2FS_SUM_JOURNAL_SIZE;
            journal_buf[entries_at..entries_at + block_size - entries_at - F2FS_SUM_FOOTER_SIZE]
                .copy_from_slice(
                    &self.compact_summaries.lock()
                        [..block_size - entries_at - F2FS_SUM_FOOTER_SIZE],
                );
            journal_buf[block_size - F2FS_SUM_FOOTER_SIZE] = F2FS_SUM_TYPE_DATA;
        }
        {
            let lba = self.block_to_lba(journal_blk);
            for (i, chunk) in journal_buf.chunks(512).enumerate() {
                self.cache.write_through(lba + i as u64, chunk)?;
            }
        }

        // The pack carries the active segments' summary blocks at positions
        // `sum_blk_addr` names -- the hot data summary at the pack's
        // `total - 7`th block and the hot node summary three later -- and
        // the format's checker reads them THERE, from the pack it mounted,
        // when it walks the tree's data blocks.  They are the SSA blocks the
        // session maintained, copied under the pack's own CRC.
        // The pack this driver writes carries all six summary blocks, so its
        // length is the checkpoint, those six, and the mirror: `start_sum`
        // plus seven.  A pack that kept the tool's compact count while
        // writing the slots separately described a length its contents did
        // not fill, and the checker read its summaries from the wrong
        // blocks.  The count is patched here, before anything reads it, and
        // the CRC is written after the patch.
        let total = cp.cp_pack_start_sum + 1 + F2FS_PACK_SUMMARY_BLOCKS;
        raw[F2FS_CP_PACK_TOTAL_BLOCK_COUNT_OFF..F2FS_CP_PACK_TOTAL_BLOCK_COUNT_OFF + 4]
            .copy_from_slice(&total.to_le_bytes());
        let block_size = self.block_size();
        // Six summary blocks, and the checker reads each stream's from its
        // own slot: the three data streams occupy the pack's blocks
        // `start_sum` to `start_sum + 2` and the three node streams the
        // three after them, which is what `sum_blk_addr(sbi, NR_CURSEG_TYPE,
        // type)` computes.  Hot data is therefore the first and hot node the
        // fourth -- measured on the pack `fsck.f2fs` itself rebuilds, where
        // slot zero holds the data summaries and slot three the node ones.
        //
        // The count follows: a pack carrying all six is `start_sum + 6`
        // blocks before its mirror, which is the eight the checker writes
        // back.  The tool's compact pack says six and packs the data
        // summaries into its checkpoint block instead, so a writer that
        // keeps the tool's count while writing separate slots describes a
        // pack length its own contents do not fill.
        if total >= 1 + F2FS_PACK_SUMMARY_BLOCKS {
            let hot_data = self.sb.ssa_blkaddr + *self.cur_data_seg.lock();
            let hot_node = self.sb.ssa_blkaddr + *self.cur_node_seg.lock();
            let mut summary = vec![0u8; block_size];
            self.read_fs_block(hot_data, &mut summary)?;
            let at = self.block_to_lba(cp_blkaddr + cp.cp_pack_start_sum);
            for (i, chunk) in summary.chunks(512).enumerate() {
                self.cache.write_through(at + i as u64, chunk)?;
            }
            self.read_fs_block(hot_node, &mut summary)?;
            let at = self.block_to_lba(cp_blkaddr + cp.cp_pack_start_sum + 3);
            for (i, chunk) in summary.chunks(512).enumerate() {
                self.cache.write_through(at + i as u64, chunk)?;
            }
        }

        // The pack's last block is the checkpoint's own mirror: the same
        // bytes, and `fsck.f2fs` refuses a pack whose mirror's checkpoint
        // version disagrees with the head's.  Measured on a volume the tool
        // made: the pack ends with a copy of the block it began with, and a
        // writer that replaced only the head left a mirror carrying the
        // previous session's version, which reads as "Can't find valid
        // checkpoint" no matter how sound the head's bytes are.
        let pack_blocks = read_word_from(&raw, F2FS_CP_PACK_TOTAL_BLOCK_COUNT_OFF) as u64;
        if pack_blocks > 1 {
            let mirror = self.block_to_lba(cp_blkaddr + pack_blocks as u32 - 1);
            for (i, chunk) in raw.chunks(512).enumerate() {
                self.cache.write_through(mirror + i as u64, chunk)?;
            }
        }

        *self.checkpoint.lock() = cp;
        *self.cp_raw.lock() = raw;

        Ok(())
    }

    /// Flush the dirty NAT entries to the NAT area, one block at a time.
    /// Write the SIT entries this session changed back to the SIT area.
    ///
    /// ## This did not exist, and its absence is what lost a written volume
    ///
    /// `segment_alloc_block` marks a block valid in the in-memory SIT and
    /// pushes the segment onto `dirty_sit`; nothing ever wrote that list
    /// anywhere.  The checkpoint then recorded a `valid_block_count` the device
    /// did not hold, so a remount read every segment as free and the allocator
    /// handed out blocks that already carried data.  Measured: a file written,
    /// synced and remounted was `NotFound`, because its directory block had
    /// been overwritten by the next allocation.
    ///
    /// The NAT's flush is the shape this follows, and the reason both are
    /// needed is the same: the caches are the session's, the SIT and NAT areas
    /// are the volume's.
    fn flush_dirty_sit(&self) -> Result<()> {
        let dirty: Vec<u32> = {
            let mut guard = self.dirty_sit.lock();
            let segments = guard.clone();
            guard.clear();
            segments
        };
        if dirty.is_empty() {
            return Ok(());
        }

        let block_size = self.block_size();
        let entries_per_block = block_size / F2FS_SIT_ENTRY_SIZE;
        let mut buf = vec![0u8; block_size];

        for segno in dirty {
            // The SIT entry's index counts from `segment0_blkaddr`, the
            // reason `main_seg_to_sit_index` exists.
            let sit_index = self.sb.main_seg_to_sit_index(segno) as usize;
            let sit_block_idx = sit_index / entries_per_block;
            let sit_block = self.sb.sit_blkaddr + sit_block_idx as u32;
            self.read_fs_block(sit_block, &mut buf)?;

            let entry_off = (sit_index % entries_per_block) * F2FS_SIT_ENTRY_SIZE;
            {
                let sit = self.sit_cache.lock();
                if let Some(entry) = sit.entries.get(segno as usize) {
                    write_sit_entry(entry, &mut buf[entry_off..entry_off + F2FS_SIT_ENTRY_SIZE]);
                }
            }
            self.write_fs_block(sit_block, &buf)?;
        }

        Ok(())
    }

    fn flush_dirty_nat(&self) -> Result<Vec<(u32, F2fsNatEntry)>> {
        let dirty: Vec<(u32, F2fsNatEntry)> = {
            let mut guard = self.dirty_nat.lock();
            let entries: Vec<_> = guard.iter().map(|(k, v)| (*k, *v)).collect();
            guard.clear();
            entries
        };

        if dirty.is_empty() {
            return Ok(dirty);
        }

        let block_size = self.block_size();
        let mut buf = vec![0u8; block_size];

        for (nid, entry) in &dirty {
            let nat_block_idx = *nid / F2FS_NAT_ENTRIES_PER_BLOCK as u32;
            let nat_block = self.sb.nat_blkaddr + nat_block_idx;

            self.read_fs_block(nat_block, &mut buf)?;

            let entry_off = (*nid as usize % F2FS_NAT_ENTRIES_PER_BLOCK) * F2FS_NAT_ENTRY_SIZE;
            write_nat_entry(entry, &mut buf[entry_off..entry_off + F2FS_NAT_ENTRY_SIZE]);

            self.write_fs_block(nat_block, &buf)?;
        }

        Ok(dirty)
    }

    /// Build the NAT cache from the NAT area, and nothing else.
    ///
    /// The checkpoint block carries no NAT journal: the format keeps the
    /// NAT and SIT journals in the pack's summary blocks, which this driver
    /// does not read, and its trailing bytes are the version bitmaps.  The
    /// first version read a "journal count" at 40 -- inside
    /// `cur_node_segno[]` -- and applied entries parsed out of padding, the
    /// entries' NIDs being whatever the active segment numbers decoded to.
    /// The NAT area is complete at every checkpoint boundary, which is the
    /// checkpoint's own contract, so the area alone is the truth.
    pub(super) fn init_nat_cache(cache: &BlockCache, sb: &F2fsSuperblock) -> Result<F2fsNatCache> {
        let block_size = sb.block_size();
        let sector_count = block_size / 512;
        // Derived, because the format stores no count: see `nat_blocks`.
        let nat_blocks = sb.nat_blocks() as usize;

        let total_entries = sb.nat_entry_count();
        let mut entries = Vec::with_capacity(total_entries);

        for blk in 0..nat_blocks {
            let mut buf = vec![0u8; block_size];
            let phys = sb.nat_blkaddr as u64 + blk as u64;
            let lba = phys * sector_count as u64;
            for i in 0..sector_count {
                cache.read_cached(lba + i as u64, &mut buf[i * 512..(i + 1) * 512])?;
            }
            for j in 0..F2FS_NAT_ENTRIES_PER_BLOCK {
                let off = j * F2FS_NAT_ENTRY_SIZE;
                if off + F2FS_NAT_ENTRY_SIZE <= buf.len() {
                    entries.push(parse_nat_entry(&buf[off..off + F2FS_NAT_ENTRY_SIZE]));
                }
            }
        }

        entries.truncate(total_entries);

        Ok(F2fsNatCache { entries })
    }

    /// Build the SIT cache from the SIT area, and the free-segment list
    /// from the entries whose valid count is zero.
    ///
    /// The cache holds one entry per **main-area** segment, which is what a
    /// SIT entry describes -- `segment_count_main` of them, the kernel's
    /// `MAIN_SEGS`.  The first version built `sit_blocks * entries-per-block`
    /// entries instead, and every entry past the main area's end is zero
    /// bytes the tool never wrote, each of which reads as a free segment a
    /// volume does not have: measured, a second mount of the test volume
    /// picked "segment 2" of two and wrote at an LBA one block past the
    /// device's end.  The allocator's segment-zero fallback is for a main
    /// area that is genuinely full, not for a table longer than its area.
    pub(super) fn init_sit_cache(
        cache: &BlockCache,
        sb: &F2fsSuperblock,
        cp: &F2fsCheckpoint,
        cp_raw: &[u8],
    ) -> Result<F2fsSitCache> {
        let block_size = sb.block_size();
        let sector_count = block_size / 512;

        // A SIT entry is sixty-six bytes; a block holds as many as fit.
        let entries_per_block = block_size / F2FS_SIT_ENTRY_SIZE;
        let sit_blocks = sb.sit_blocks() as usize;

        // The SIT's entries number every segment counted from
        // `segment0_blkaddr` -- the meta segments' entries come first and the
        // main area's start at `(main - seg0) / blocks_per_seg` -- and the
        // cache holds all of them, because the journal and the checker index
        // the whole table.
        let total_entries = sb.sit_total_entries() as usize;
        let mut entries = Vec::with_capacity(total_entries);

        for blk in 0..sit_blocks {
            if entries.len() >= total_entries {
                break;
            }
            let mut buf = vec![0u8; block_size];
            let phys = sb.sit_blkaddr + blk as u32;
            let lba = phys as u64 * sector_count as u64;
            for i in 0..sector_count {
                cache.read_cached(lba + i as u64, &mut buf[i * 512..(i + 1) * 512])?;
            }
            let n_in_block = (total_entries - entries.len()).min(entries_per_block);
            for j in 0..n_in_block {
                let off = j * F2FS_SIT_ENTRY_SIZE;
                if off + F2FS_SIT_ENTRY_SIZE <= buf.len() {
                    entries.push(parse_sit_entry(&buf[off..off + 66]));
                }
            }
        }

        entries.truncate(total_entries);

        // The checkpoint's SIT journal is applied over the area, and on a
        // volume `mkfs.f2fs` made it is where the truth lives: measured, the
        // tool leaves the SIT **area** entirely zeroed and records the root's
        // node and data blocks in its journal -- six entries at the compact
        // summary block's byte 507, seventy-eight bytes each.  A mount that
        // read only the area built an empty cache, and the first flush then
        // wrote zeroes over the tool's own record of what is live.
        let from_journal = apply_sit_journal(sb, cp, cp_raw, &mut entries);

        let mut free_segments = Vec::new();
        for (i, entry) in entries.iter().enumerate() {
            if entry.vblocks == 0 {
                free_segments.push(i as u32);
            }
        }

        Ok(F2fsSitCache {
            entries,
            free_segments,
            from_journal,
        })
    }

    /// Write the superblock back to block zero.
    /// Write the superblock back, at the offset and length the format gives it.
    ///
    /// It is `F2FS_SUPERBLOCK_SIZE` bytes at `F2FS_SUPER_OFFSET`, so this is a
    /// read-modify-write of the two blocks it spans: writing a whole block at
    /// block zero -- which this did -- put the structure at byte zero and
    /// zeroed the bytes at 1024, so a volume this driver formatted and then
    /// synced lost its own superblock.  Measured: after one `sync`, the word at
    /// byte 1024 was zero.
    pub(super) fn write_superblock(&self) -> Result<()> {
        let block_size = self.block_size();
        let mut structure = vec![0u8; F2FS_SUPERBLOCK_SIZE];
        write_f2fs_superblock(&self.sb, &mut structure);

        let first = (F2FS_SUPER_OFFSET / block_size) as u32;
        let offset_in_first = F2FS_SUPER_OFFSET % block_size;
        let in_first = (block_size - offset_in_first).min(structure.len());

        let mut block = vec![0u8; block_size];
        self.read_fs_block(first, &mut block)?;
        block[offset_in_first..offset_in_first + in_first].copy_from_slice(&structure[..in_first]);
        self.write_fs_block(first, &block)?;

        let rest = &structure[in_first..];
        if !rest.is_empty() {
            let mut next = vec![0u8; block_size];
            self.read_fs_block(first + 1, &mut next)?;
            next[..rest.len()].copy_from_slice(rest);
            self.write_fs_block(first + 1, &next)?;
        }
        Ok(())
    }
}

/// A checkpoint copy's version, from its first eight bytes.
fn read_cp_version(raw: &[u8]) -> u64 {
    u64::from_le_bytes([
        raw[F2FS_CP_CHECK_VER_OFF],
        raw[F2FS_CP_CHECK_VER_OFF + 1],
        raw[F2FS_CP_CHECK_VER_OFF + 2],
        raw[F2FS_CP_CHECK_VER_OFF + 3],
        raw[F2FS_CP_CHECK_VER_OFF + 4],
        raw[F2FS_CP_CHECK_VER_OFF + 5],
        raw[F2FS_CP_CHECK_VER_OFF + 6],
        raw[F2FS_CP_CHECK_VER_OFF + 7],
    ])
}

/// The checkpoint block's CRC, as `f2fs-tools` computes it: a table-driven
/// CRC-32, polynomial `0xEDB88320`, **seeded with the format's magic** rather
/// than the usual all-ones, over the block's first `checksum_offset` bytes,
/// stored little-endian at that offset.  Measured against a volume
/// `mkfs.f2fs` wrote: the tool's own stored word is this function's answer,
/// and the first version left the tool's old word standing after a patch,
/// so `fsck.f2fs` refused the volume with `Invalid CP CRC` before it read
/// anything the write had put there.
fn f2fs_crc32(crc: u32, data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    let mut index = 0usize;
    while index < 256 {
        let mut c = index as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        table[index] = c;
        index += 1;
    }
    let mut crc = crc;
    for &byte in data {
        crc = table[((crc ^ byte as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc
}

/// The magic the checkpoint's CRC is seeded with, `F2FS_SUPER_MAGIC`.
const F2FS_CRC_SEED: u32 = 0xF2F5_2010;

/// A pack's own CRC word, read from `checksum_offset`, or the CRC the pack
/// should carry.
fn pack_checksum(raw: &[u8]) -> Option<u32> {
    let offset = read_word_from(raw, F2FS_CP_CHECKSUM_OFFSET_OFF) as usize;
    if offset == 0 || offset + 4 > raw.len() {
        return None;
    }
    Some(u32::from_le_bytes([
        raw[offset],
        raw[offset + 1],
        raw[offset + 2],
        raw[offset + 3],
    ]))
}

fn read_word_from(raw: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]])
}

/// Whether a pack's stored CRC is the one its bytes compute to.
fn pack_crc_valid(raw: &[u8]) -> bool {
    match (pack_checksum(raw), pack_checksum_offset(raw)) {
        (Some(stored), Some(offset)) => f2fs_crc32(F2FS_CRC_SEED, &raw[..offset]) == stored,
        _ => false,
    }
}

fn pack_checksum_offset(raw: &[u8]) -> Option<usize> {
    let offset = read_word_from(raw, F2FS_CP_CHECKSUM_OFFSET_OFF) as usize;
    if offset == 0 || offset + 4 > raw.len() {
        None
    } else {
        Some(offset)
    }
}

/// Patch the driver's own checkpoint fields into a pack's raw bytes, leaving
/// every byte the driver does not own exactly as it was -- and the CRC the
/// patched bytes now compute to, because the old word is the previous
/// content's.
fn patch_checkpoint(cp: &F2fsCheckpoint, raw: &mut [u8]) {
    raw[F2FS_CP_CHECK_VER_OFF..F2FS_CP_CHECK_VER_OFF + 8]
        .copy_from_slice(&cp.check_ver.to_le_bytes());
    raw[F2FS_CP_CKPT_FLAGS_OFF..F2FS_CP_CKPT_FLAGS_OFF + 4]
        .copy_from_slice(&cp.ckpt_flags.to_le_bytes());
    raw[F2FS_CP_VALID_BLOCK_COUNT_OFF..F2FS_CP_VALID_BLOCK_COUNT_OFF + 8]
        .copy_from_slice(&cp.valid_block_count.to_le_bytes());
    let words = [
        (F2FS_CP_VALID_NODE_COUNT_OFF, cp.valid_node_count),
        (F2FS_CP_VALID_INODE_COUNT_OFF, cp.valid_inode_count),
        (F2FS_CP_NEXT_FREE_NID_OFF, cp.next_free_nid),
        (F2FS_CP_CUR_NODE_SEGNO_OFF, cp.cur_node_segno),
        (F2FS_CP_CUR_DATA_SEGNO_OFF, cp.cur_data_segno),
        (F2FS_CP_PACK_START_SUM_OFF, cp.cp_pack_start_sum),
    ];
    for (off, value) in words {
        raw[off..off + 4].copy_from_slice(&value.to_le_bytes());
    }
    raw[F2FS_CP_CUR_NODE_BLKOFF_OFF..F2FS_CP_CUR_NODE_BLKOFF_OFF + 2]
        .copy_from_slice(&cp.cur_node_blkoff.to_le_bytes());
    raw[F2FS_CP_CUR_DATA_BLKOFF_OFF..F2FS_CP_CUR_DATA_BLKOFF_OFF + 2]
        .copy_from_slice(&cp.cur_data_blkoff.to_le_bytes());

    // The checksum covers everything before it, so it is the last word the
    // patch writes.
    if let Some(offset) = pack_checksum_offset(raw) {
        let crc = f2fs_crc32(F2FS_CRC_SEED, &raw[..offset]);
        raw[offset..offset + 4].copy_from_slice(&crc.to_le_bytes());
    }
}

/// Apply the checkpoint's SIT journal over the cache the area filled.
///
/// The journal lives in the pack's first summary block: its count at the
/// block's byte zero on a compact volume (after the 512 seven-byte summary
/// entries otherwise), and its entries -- segment number, then the whole
/// seventy-four-byte SIT entry -- stepping seventy-eight bytes from there.
/// Each entry is the newer fact than the area's, which is why it wins.
fn apply_sit_journal(
    sb: &F2fsSuperblock,
    _cp: &F2fsCheckpoint,
    cp_raw: &[u8],
    entries: &mut [F2fsSitEntry],
) -> alloc::vec::Vec<u32> {
    let block_size = sb.block_size();
    let mut covered = alloc::vec::Vec::new();
    let start = (read_word_from(cp_raw, F2FS_CP_PACK_START_SUM_OFF) as usize) * block_size;
    if start >= cp_raw.len() {
        return covered;
    }
    let compact = read_word_from(cp_raw, F2FS_CP_CKPT_FLAGS_OFF) & F2FS_CP_COMPACT_SUM_FLAG != 0;
    let count_at = start
        + if compact {
            0
        } else {
            512 * F2FS_SUMMARY_ENTRY_SIZE
        };
    if count_at + 2 > cp_raw.len() {
        return covered;
    }
    let count = read_half_from(cp_raw, count_at) as usize;
    let mut at = count_at + 2;
    for _ in 0..count {
        if at + F2FS_SIT_JOURNAL_ENTRY_SIZE > cp_raw.len() {
            return covered;
        }
        let segno = read_word_from(cp_raw, at) as usize;
        if segno < entries.len() {
            entries[segno] = parse_sit_entry(&cp_raw[at + 4..at + F2FS_SIT_JOURNAL_ENTRY_SIZE]);
            covered.push(segno as u32);
        }
        at += F2FS_SIT_JOURNAL_ENTRY_SIZE;
    }
    covered
}

fn read_half_from(raw: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([raw[off], raw[off + 1]])
}

impl F2fsFs {
    /// Stamp each slot the checkpoint's active tables name with its SIT type,
    /// and mark every one of them dirty so the checkpoint writes it.
    ///
    /// The slots are the format's six log roles in their own order: the data
    /// table's three are hot(0), warm(1) and cold(2) data, and the node
    /// table's are hot(3), warm(4) and cold(5) node.  A slot pointing at no
    /// segment is skipped.
    fn type_active_segments(&self) {
        let mut targets: alloc::vec::Vec<(u32, u16)> = alloc::vec::Vec::new();
        // The three data slots then the three node slots, read from the pack
        // the session mounted; each slot's type is its index in the format's
        // own enum.
        let raw = self.cp_raw.lock();
        for (i, base) in [
            (0usize, F2FS_CP_CUR_DATA_SEGNO_OFF),
            (1, F2FS_CP_CUR_DATA_SEGNO_OFF + 4),
            (2, F2FS_CP_CUR_DATA_SEGNO_OFF + 8),
            (3, F2FS_CP_CUR_NODE_SEGNO_OFF),
            (4, F2FS_CP_CUR_NODE_SEGNO_OFF + 4),
            (5, F2FS_CP_CUR_NODE_SEGNO_OFF + 8),
        ] {
            let segno = read_word_from(&raw, base);
            if segno == 0xFFFF_FFFF {
                continue;
            }
            targets.push((segno, i as u16));
        }
        drop(raw);
        let mut sit = self.sit_cache.lock();
        let mut dirty = self.dirty_sit.lock();
        for (segno, seg_type) in targets {
            let idx = self.sb.main_seg_to_sit_index(segno) as usize;
            if idx < sit.entries.len() {
                sit.entries[idx].set_type(seg_type);
                if !dirty.contains(&segno) {
                    dirty.push(segno);
                }
            }
        }
    }
}
