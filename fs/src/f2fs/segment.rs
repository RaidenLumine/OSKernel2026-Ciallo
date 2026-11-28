//! fs/src/f2fs/segment.rs
//!
//! Segment management: the append-only allocation a log-structured volume
//! writes through, and the SIT invalidation that stands in for freeing.

use alloc::vec;

use abi::Error;
use abi::Result;

use super::constants::*;
use super::fs::F2fsFs;

/// Which of the format's two streams an allocation belongs to: a node block
/// appends to the active **node** segment, a data or directory block to the
/// active **data** segment -- the checkpoint keeps a table for each, which is
/// why the two never share a cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AllocKind {
    Node,
    Data,
}

impl F2fsFs {
    /// Allocate the next block of the active segment for `kind` and write
    /// `data` to it, recording `summary` -- the owner's NID and the block's
    /// index in that owner's pointer list -- in the SSA, where the format's
    /// own checker looks up every block a tree reaches.
    ///
    /// A full segment hands the writer the next free one, from the SIT's
    /// free list but never one the checkpoint named as the other stream's
    /// active segment.  The address the call answers is where the data now
    /// lives, the caller's pointer moves there, because nothing is
    /// overwritten.
    pub(super) fn segment_alloc_block(
        &self,
        data: &[u8],
        kind: AllocKind,
        summary: (u32, u16),
    ) -> Result<u32> {
        self.check_writable()?;

        let blocks_per_seg = self.sb.blocks_per_seg();
        let (seg, off) = match kind {
            AllocKind::Node => (&self.cur_node_seg, &self.cur_node_off),
            AllocKind::Data => (&self.cur_data_seg, &self.cur_data_off),
        };
        let mut cur_seg = seg.lock();
        let mut cur_off = off.lock();

        if *cur_off >= blocks_per_seg {
            let mut sit = self.sit_cache.lock();
            let next = sit
                .free_segments
                .iter()
                .position(|c| !self.reserved_segments.contains(c) && *c != *cur_seg)
                .ok_or(Error::DeviceError)?;
            let new_seg = sit.free_segments.remove(next);
            drop(sit);
            *cur_seg = new_seg;
            *cur_off = 0;
            if kind == AllocKind::Data {
                // The new segment's summaries start dense from zero again:
                // the compact form carries this segment's own blocks.
                self.compact_summaries.lock().fill(0);
            }
        }

        // The main area's first segment, not the volume's first segment.
        //
        // `segment0_blkaddr` is where the **checkpoint** area begins, and the
        // main area begins at `main_blkaddr`; the segments a SIT entry numbers
        // are the main area's, so the physical address is
        // `main_blkaddr + segno * blocks_per_seg`.  The kernel spells the same
        // arithmetic as `SEG0_BLKADDR + SEGS_TO_BLKS(segno + start_segno)` with
        // `start_segno = (main_blkaddr - segment0_blkaddr) / blocks_per_seg`,
        // which is the same number.
        //
        // Measured on a `mkfs.f2fs` volume: `segment0_blkaddr` is 512 and
        // `main_blkaddr` 4096, so a writer using `segment0_blkaddr` put data in
        // the checkpoint area and the two disagreed about where block zero of
        // the main area was.
        let phys = self.sb.main_blkaddr + *cur_seg * blocks_per_seg + *cur_off;

        self.write_fs_block(phys, data)?;

        {
            let mut sit = self.sit_cache.lock();
            let sit_index = self.sb.main_seg_to_sit_index(*cur_seg) as usize;
            if sit_index < sit.entries.len() {
                let entry = &mut sit.entries[sit_index];
                // The segment's type follows the stream that owns it: the
                // type bits are the word's high six, and a data segment
                // carrying a node's type is a summary footer mismatch to
                // every foreign reader.
                // The format's own numbering, `enum CURSEG_*`: hot data is
                // zero and hot node is three.  The first version had the two
                // the other way round, and `fsck.f2fs` corrected both
                // segments on the volume the writer left behind.
                entry.set_type(match kind {
                    AllocKind::Node => F2FS_CURSEG_HOT_NODE,
                    AllocKind::Data => F2FS_CURSEG_HOT_DATA,
                });
                entry.mark_valid(*cur_off as u16);
            }
            let mut dirty = self.dirty_sit.lock();
            if !dirty.contains(&*cur_seg) {
                dirty.push(*cur_seg);
            }
        }

        self.write_summary(*cur_seg, *cur_off, kind, summary)?;

        *cur_off += 1;

        Ok(phys)
    }

    /// Record one allocation's summary.  The two streams read from different
    /// places: the node stream's summaries live in the SSA block the segment
    /// itself owns (`ssa + segno`, footer `SUM_TYPE_NODE`), and the data
    /// stream's accumulate in the **compact** summary block the checkpoint
    /// carries inside the pack -- a volume made with the compact flag is the
    /// kind every `mkfs.f2fs` here produces, and its checker walks the tree's
    /// data blocks through that block's entries.
    fn write_summary(
        &self,
        segno: u32,
        offset: u32,
        kind: AllocKind,
        summary: (u32, u16),
    ) -> Result<()> {
        match kind {
            AllocKind::Node => {
                let blk = self.sb.ssa_blkaddr + segno;
                let block_size = self.block_size();
                let mut buf = vec![0u8; block_size];
                self.read_fs_block(blk, &mut buf)?;
                let at = offset as usize * F2FS_SUMMARY_ENTRY_SIZE;
                buf[at..at + 4].copy_from_slice(&summary.0.to_le_bytes());
                buf[at + 4] = 0; // the node version, matching the NAT's own byte
                buf[at + 5..at + 7].copy_from_slice(&summary.1.to_le_bytes());
                buf[block_size - F2FS_SUM_FOOTER_SIZE] = F2FS_SUM_TYPE_NODE;
                self.write_fs_block(blk, &buf)
            }
            AllocKind::Data => {
                // Both homes, because the two readers disagree about which
                // one is the truth.  The compact block inside the checkpoint
                // pack is what a compact volume's mount reads the data
                // stream's summaries from; the SSA block at `ssa + segno` is
                // what `fsck.f2fs`'s tree walk reads for **any** data block it
                // reaches.  Measured: writing only the compact form left the
                // walk's `is_valid_ssa_data_blk` answering a zeroed entry, and
                // it dropped the file's data block -- the volume then read as
                // one valid block short of its own SIT.
                {
                    let mut compact = self.compact_summaries.lock();
                    let at = offset as usize * F2FS_SUMMARY_ENTRY_SIZE;
                    compact[at..at + 4].copy_from_slice(&summary.0.to_le_bytes());
                    compact[at + 4] = 0;
                    compact[at + 5..at + 7].copy_from_slice(&summary.1.to_le_bytes());
                }
                let blk = self.sb.ssa_blkaddr + segno;
                let block_size = self.block_size();
                let mut buf = vec![0u8; block_size];
                self.read_fs_block(blk, &mut buf)?;
                let at = offset as usize * F2FS_SUMMARY_ENTRY_SIZE;
                buf[at..at + 4].copy_from_slice(&summary.0.to_le_bytes());
                buf[at + 4] = 0;
                buf[at + 5..at + 7].copy_from_slice(&summary.1.to_le_bytes());
                buf[block_size - F2FS_SUM_FOOTER_SIZE] = F2FS_SUM_TYPE_DATA;
                self.write_fs_block(blk, &buf)
            }
        }
    }

    /// Invalidate one mapped block: the truncation path's own mark, for a
    /// block the inode's pointer has already let go of.
    pub(super) fn invalidate_mapped_block(&self, phys: u32) {
        let blocks_per_seg = self.sb.blocks_per_seg();
        // The main area's base, for the reason `segment_alloc_block` gives: a
        // SIT entry numbers a main-area segment, and this used
        // `segment0_blkaddr` -- the checkpoint area's start -- so a truncation
        // marked the wrong segment's bits on any real volume.
        let segment0 = self.sb.main_blkaddr;
        if phys < segment0 {
            return;
        }
        let rel = phys - segment0;
        let segno = rel / blocks_per_seg;
        let offset = (rel % blocks_per_seg) as u16;
        // Only a block the main area actually holds enters the SIT's books:
        // the NEW_ADDR a fresh reservation carries, and any other address
        // past the mapped segments, marks nothing -- a huge segment number
        // pushed onto the dirty list made the next flush read an SSA/SIT
        // block that does not exist.
        if segno >= self.sb.segment_count_main {
            return;
        }
        {
            let sit_index = self.sb.main_seg_to_sit_index(segno) as usize;
            let mut sit = self.sit_cache.lock();
            sit.entries[sit_index].mark_invalid(offset);
        }
        let mut dirty = self.dirty_sit.lock();
        if !dirty.contains(&segno) {
            dirty.push(segno);
        }
    }

    /// Invalidate every data block an inode still maps, the SIT's bits go
    /// to zero, the segment joins the free list when its last valid block
    /// goes.  Nothing is erased: reclamation is the garbage collector's
    /// work, and this build has none.
    pub(super) fn free_inode_blocks(&self, nid: u32) -> Result<()> {
        let inode = self.read_inode(nid)?;
        let blocks_per_seg = self.sb.blocks_per_seg();
        // The main area's base, for the reason `segment_alloc_block` gives: a
        // SIT entry numbers a main-area segment.
        let segment0 = self.sb.main_blkaddr;

        for addr in &inode.i_addr {
            if *addr == F2FS_NULL_ADDR || *addr == F2FS_NEW_ADDR {
                continue;
            }

            let phys = *addr;
            if phys < segment0 {
                continue;
            }

            let rel = phys - segment0;
            let segno = rel / blocks_per_seg;
            let offset = (rel % blocks_per_seg) as u16;

            let sit_index = self.sb.main_seg_to_sit_index(segno) as usize;
            let mut sit = self.sit_cache.lock();
            if sit_index < sit.entries.len() {
                let was_valid = sit.entries[sit_index].is_valid(offset);
                sit.entries[sit_index].mark_invalid(offset);

                if was_valid
                    && sit.entries[sit_index].vblocks == 0
                    && !sit.free_segments.contains(&segno)
                {
                    sit.free_segments.push(segno);
                }
            }

            let mut dirty = self.dirty_sit.lock();
            if !dirty.contains(&segno) {
                dirty.push(segno);
            }
        }

        Ok(())
    }
}
