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
        let ver0 = read_cp_version(&buf0);
        let buf1 = read_pack(cp2_blkaddr)?;
        let ver1 = read_cp_version(&buf1);

        if ver0 >= ver1 {
            Ok((parse_f2fs_checkpoint(&buf0, 0), buf0))
        } else {
            Ok((parse_f2fs_checkpoint(&buf1, 1), buf1))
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

        self.flush_dirty_nat()?;
        self.flush_dirty_sit()?;

        cp.check_ver += 1;

        {
            let nat = self.nat_cache.lock();
            let sit = self.sit_cache.lock();
            cp.valid_node_count = nat
                .entries
                .iter()
                .filter(|e| e.block_addr != F2FS_NULL_ADDR)
                .count() as u32;
            cp.valid_block_count = sit.entries.iter().map(|e| e.vblocks as u64).sum();
            cp.valid_inode_count = cp.valid_node_count;
        }
        cp.next_free_nid = *self.next_nid.lock();
        cp.ckpt_flags = (cp.ckpt_flags & !(F2FS_CP_NAT_BITS_FLAG | F2FS_CP_LARGE_NAT_BITMAP_FLAG))
            | F2FS_CP_UMOUNT_FLAG;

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
            let sit_block_idx = segno as usize / entries_per_block;
            let sit_block = self.sb.sit_blkaddr + sit_block_idx as u32;
            self.read_fs_block(sit_block, &mut buf)?;

            let entry_off = (segno as usize % entries_per_block) * F2FS_SIT_ENTRY_SIZE;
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

    fn flush_dirty_nat(&self) -> Result<()> {
        let dirty: Vec<(u32, F2fsNatEntry)> = {
            let mut guard = self.dirty_nat.lock();
            let entries: Vec<_> = guard.iter().map(|(k, v)| (*k, *v)).collect();
            guard.clear();
            entries
        };

        if dirty.is_empty() {
            return Ok(());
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

        Ok(())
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
    pub(super) fn init_sit_cache(cache: &BlockCache, sb: &F2fsSuperblock) -> Result<F2fsSitCache> {
        let block_size = sb.block_size();
        let sector_count = block_size / 512;

        // A SIT entry is sixty-six bytes; a block holds as many as fit.
        let entries_per_block = block_size / F2FS_SIT_ENTRY_SIZE;
        let sit_blocks = sb.sit_blocks() as usize;

        let total_entries = sb.segment_count_main as usize;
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

        let mut free_segments = Vec::new();
        for (i, entry) in entries.iter().enumerate() {
            if entry.vblocks == 0 {
                free_segments.push(i as u32);
            }
        }

        Ok(F2fsSitCache {
            entries,
            free_segments,
        })
    }

    /// The first free segment, for the append writes to land in.
    pub(super) fn find_first_free_segment(sit_cache: &F2fsSitCache) -> (u32, u16) {
        if let Some(&segno) = sit_cache.free_segments.first() {
            (segno, 0)
        } else {
            // No fully free segment: fall back to segment zero's start,
            // whose write fails the way a full volume should.
            (0, 0)
        }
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

/// Patch the driver's own checkpoint fields into a pack's raw bytes, leaving
/// every byte the driver does not own exactly as it was.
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
    ];
    for (off, value) in words {
        raw[off..off + 4].copy_from_slice(&value.to_le_bytes());
    }
}
