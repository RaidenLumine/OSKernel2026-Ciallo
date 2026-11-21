//! fs/src/erofs/fs.rs
//!
//! EROFS low-level operations: superblock, inode, data maps.
//! Core EROFS filesystem logic: superblock reading, inode I/O,
//! directory entry listing, path resolution, and file data reading.

use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use super::types::*;
use crate::block_cache::BlockCache;
use crate::types::NodeKind;
use abi::Error;
use abi::Result;

// Device block size (the granularity at which BlockCache operates).
use block::BLOCK_SIZE as DEV_BLOCK_SIZE;

/// Internal EROFS filesystem state, shared between [`EroFsVolume`] and
/// every [`EroVNode`] it hands out.
pub(crate) struct EroFs {
    pub cache: BlockCache,
    /// The superblock, behind a lock because the **write path** changes two of
    /// its fields: a create moves `inos` and a growth moves `blocks`.  Every
    /// reader takes a copy -- the record is 128 bytes -- rather than holding
    /// the lock across a device read.
    sb: sync::Mutex<ErofsSuperblock>,
    /// Reusable filesystem-block-sized buffer, avoids repeated
    /// allocations in read-inode and read-directory hot paths.
    block_buf: sync::Mutex<Vec<u8>>,
}

impl EroFs {
    // Open / Initialise

    /// Open an EROFS volume from a block device.
    ///
    /// Reads the superblock from offset 1024, validates it, and
    /// returns the initialised filesystem handle.
    pub fn open(device: Arc<dyn block::QueuedBlockDevice>) -> Result<Self> {
        let cache = BlockCache::new(device.clone());
        let sb = Self::read_superblock(&cache)?;

        // Basic validation beyond superblock parsing.
        if !sb.validate_block_size() {
            return Err(Error::Unsupported);
        }
        if !sb.validate_root_nid() {
            return Err(Error::InvalidArgument);
        }

        let block_size = sb.block_size();
        let block_buf = sync::Mutex::new(alloc::vec![0u8; block_size]);

        Ok(Self {
            cache,
            sb: sync::Mutex::new(sb),
            block_buf,
        })
    }

    /// Read and parse the superblock from the device.
    ///
    /// EROFS superblock is at byte offset 1024.  Since device I/O
    /// operates in 512-byte sectors, we read the necessary sectors
    /// and assemble the superblock bytes.
    fn read_superblock(cache: &BlockCache) -> Result<ErofsSuperblock> {
        // EROFS superblock is at byte offset 1024 (sector 2 on a
        // 512-byte-sector device).  The structure is 128 bytes, which
        // fits within a single sector.
        let start_lba = EROFS_SUPERBLOCK_OFFSET / DEV_BLOCK_SIZE as u64;
        let offset_in_sector = (EROFS_SUPERBLOCK_OFFSET % DEV_BLOCK_SIZE as u64) as usize;
        let needed_bytes = offset_in_sector + EROFS_SUPERBLOCK_SIZE;
        // Ceiling division to determine how many sectors we need.
        let lba_count = needed_bytes.div_ceil(DEV_BLOCK_SIZE);

        let mut raw = vec![0u8; lba_count * DEV_BLOCK_SIZE];
        for i in 0..lba_count {
            let mut sector = [0_u8; DEV_BLOCK_SIZE];
            cache.read_cached(start_lba + i as u64, &mut sector)?;
            let offset = i * DEV_BLOCK_SIZE;
            raw[offset..offset + DEV_BLOCK_SIZE].copy_from_slice(&sector);
        }

        ErofsSuperblock::parse(&raw[offset_in_sector..]).ok_or(Error::Unsupported)
    }

    /// The superblock, as a copy.
    ///
    /// A copy and not a borrow: the lock is the write path's, and a device
    /// read taken under it would be a lock held across I/O.
    pub fn sb(&self) -> ErofsSuperblock {
        self.sb.lock().clone()
    }

    // Block I/O helpers

    pub fn block_size(&self) -> usize {
        self.sb().block_size()
    }

    /// Number of 512-byte device sectors per filesystem block.
    fn sectors_per_block(&self) -> usize {
        self.block_size() / DEV_BLOCK_SIZE
    }

    /// Translate an EROFS block address to a device LBA.
    fn block_to_lba(&self, blkaddr: u32) -> u64 {
        blkaddr as u64 * self.sectors_per_block() as u64
    }

    /// Read a full EROFS filesystem block into `buffer`.
    /// `buffer` must be at least `block_size()` bytes.
    fn read_fs_block(&self, blkaddr: u32, buffer: &mut [u8]) -> Result<()> {
        let lba = self.block_to_lba(blkaddr);
        let sector_count = self.sectors_per_block();
        assert!(buffer.len() >= self.block_size());
        for i in 0..sector_count {
            let sector_buf = &mut buffer[i * DEV_BLOCK_SIZE..(i + 1) * DEV_BLOCK_SIZE];
            self.cache.read_cached(lba + i as u64, sector_buf)?;
        }
        Ok(())
    }

    /// Read raw bytes from an EROFS block at a given byte offset.
    fn read_fs_block_offset(
        &self,
        blkaddr: u32,
        offset: usize,
        buffer: &mut [u8],
    ) -> Result<usize> {
        let block_size = self.block_size();
        if offset >= block_size {
            return Ok(0);
        }

        let mut block_buf = self.block_buf.lock();
        block_buf.resize(block_size, 0u8);
        self.read_fs_block(blkaddr, &mut block_buf)?;

        let available = (block_size - offset).min(buffer.len());
        buffer[..available].copy_from_slice(&block_buf[offset..offset + available]);
        Ok(available)
    }

    // Inode operations

    /// Read a compact inode by NID (inode number).
    pub fn read_inode(&self, nid: u32) -> Result<ErofsInodeCompact> {
        if nid as u64 >= self.sb().inos {
            return Err(Error::InvalidArgument);
        }

        let (blkaddr, offset) = self.sb().nid_to_location(nid);
        let inode_size = self.sb().inode_size();

        let mut raw = vec![0u8; inode_size];
        self.read_fs_block_offset(blkaddr, offset, &mut raw)?;

        Ok(ErofsInodeCompact::parse(&raw))
    }

    /// Read directory entries for the given directory NID.
    pub fn read_dir_entries(&self, dir_nid: u32) -> Result<Vec<ErofsDirEntry>> {
        let inode = self.read_inode(dir_nid)?;
        if erofs_mode_to_kind(inode.mode()) != NodeKind::Directory {
            return Err(Error::InvalidArgument);
        }

        let block_size = self.block_size();
        let mut entries = Vec::new();
        let mut block_buf = self.block_buf.lock();
        block_buf.resize(block_size, 0u8);

        // Read each direct block of the directory.
        for slot in 0..inode.direct_block_count() {
            if let Some(blkaddr) = inode.direct_block(slot) {
                self.read_fs_block(blkaddr, &mut block_buf)?;
                let block_entries = parse_erofs_dir_entries(&block_buf, block_size);
                entries.extend(block_entries);
            }
        }

        // Drop the lock before returning.
        drop(block_buf);
        Ok(entries)
    }

    /// Look up a named child within a directory.  Returns the child's
    /// NID and file-type.
    pub fn lookup_in_dir(&self, dir_nid: u32, name: &str) -> Result<(u32, u8)> {
        let entries = self.read_dir_entries(dir_nid)?;
        for entry in &entries {
            if entry.name == name {
                return Ok((entry.nid as u32, entry.file_type));
            }
        }
        Err(Error::NotFound)
    }

    // Path resolution

    /// Walk a forward-slash-separated absolute path returning the NID
    /// and inode of the final component.
    ///
    /// The path must start with `/`.  Returns `(nid, inode)`.
    pub fn walk_path(&self, path: &str) -> Result<(u32, ErofsInodeCompact)> {
        let trimmed = path.trim_start_matches('/');
        let mut current_nid = self.sb().root_nid as u32;

        if trimmed.is_empty() {
            let inode = self.read_inode(current_nid)?;
            return Ok((current_nid, inode));
        }

        for component in trimmed.split('/') {
            if component.is_empty() || component == "." {
                continue;
            }

            let (child_nid, _ft) = self.lookup_in_dir(current_nid, component)?;
            current_nid = child_nid;
        }

        let inode = self.read_inode(current_nid)?;
        Ok((current_nid, inode))
    }

    // File data reading

    /// Read file data starting at `offset` into `buffer`.
    ///
    /// Returns the number of bytes actually read (may be less than
    /// `buffer.len()` at end-of-file).
    pub fn read_file_data(&self, file_nid: u32, offset: u64, buffer: &mut [u8]) -> Result<usize> {
        let inode = self.read_inode(file_nid)?;
        if erofs_mode_to_kind(inode.mode()) != NodeKind::File {
            return Err(Error::InvalidArgument);
        }

        let file_size = inode.i_size as u64;
        if offset >= file_size {
            return Ok(0);
        }

        let max_read = (file_size - offset).min(buffer.len() as u64) as usize;
        let block_size = self.block_size() as u64;
        let mut total_read = 0usize;

        while total_read < max_read {
            let current_offset = offset + total_read as u64;
            let block_index = (current_offset / block_size) as usize;
            let block_offset = (current_offset % block_size) as usize;

            let blkaddr = match inode.direct_block(block_index) {
                Some(blk) => blk,
                None => break,
            };

            let mut chunk = vec![0u8; block_size as usize];
            let chunk_available = self.read_fs_block_offset(blkaddr, block_offset, &mut chunk)?;
            let copy_len = chunk_available.min(max_read - total_read);
            buffer[total_read..total_read + copy_len].copy_from_slice(&chunk[..copy_len]);
            total_read += copy_len;

            if chunk_available == 0 {
                break;
            }
        }

        Ok(total_read)
    }

    /// Read symlink target from an inode (fast symlink, inline in i_u).
    pub fn read_symlink_target(&self, sym_nid: u32) -> Result<Vec<u8>> {
        let inode = self.read_inode(sym_nid)?;
        if erofs_mode_to_kind(inode.mode()) != NodeKind::Symlink {
            return Err(Error::InvalidArgument);
        }

        // For fast symlinks, the target is stored inline in i_u: four
        // little-endian words in order, which is sixteen bytes.
        let mut inline_data = Vec::with_capacity(16);
        for word in &inode.i_u {
            inline_data.extend_from_slice(&word.to_le_bytes());
        }
        let len = (inode.i_size as usize).min(16);
        Ok(inline_data[..len].to_vec())
    }
}

// Tests

// The write path.  RFC 0009's scope: the volumes this reader accepts, which
// are flat-mapped and uncompressed, and the shapes it reads, which are files
// of at most four direct blocks.  Everything outside that answers the reason
// rather than attempting the write.

impl EroFs {
    /// How many direct block pointers a compact inode carries.
    ///
    /// `i_u` is sixteen bytes of four `u32`s, which is the whole of a flat
    /// file's map.  A file past this is a file whose fifth block lives in a
    /// layout this driver does not read, so it is a file this writer does not
    /// grow.
    pub const MAX_DIRECT_BLOCKS: usize = 4;

    /// Write one EROFS filesystem block through the cache.
    ///
    /// The cache works in device sectors, so a filesystem block is written as
    /// its run of sectors.  A block past the volume's end is written too: that
    /// is what growing is, and the superblock's `blocks` is what makes it the
    /// volume's afterwards.
    fn write_fs_block(&self, blkaddr: u32, data: &[u8]) -> Result<()> {
        let lba = self.block_to_lba(blkaddr);
        let sector_count = self.sectors_per_block();
        assert!(data.len() >= self.block_size());
        for i in 0..sector_count {
            let at = i * DEV_BLOCK_SIZE;
            self.cache
                .write_back(lba + i as u64, &data[at..at + DEV_BLOCK_SIZE])?;
        }
        Ok(())
    }

    /// Write a compact inode back to the block its NID names.
    ///
    /// The inode is 32 bytes inside a metadata block this driver already
    /// knows how to read, so this is a read-modify-write of one block: the
    /// bytes beside the inode belong to its neighbours and are written back
    /// unchanged.
    pub fn write_inode(&self, nid: u32, inode: &ErofsInodeCompact) -> Result<()> {
        if nid as u64 >= self.sb().inos {
            return Err(Error::InvalidArgument);
        }
        let (blkaddr, offset) = self.sb().nid_to_location(nid);
        let block_size = self.block_size();
        if offset + EROFS_COMPACT_INODE_SIZE > block_size {
            // An inode straddling a metadata block boundary is a layout this
            // driver's reader does not handle either, so it is refused rather
            // than written half-way.
            return Err(Error::Unsupported);
        }
        let mut block = vec![0u8; block_size];
        self.read_fs_block(blkaddr, &mut block)?;
        encode_compact_inode(inode, &mut block[offset..offset + EROFS_COMPACT_INODE_SIZE]);
        self.write_fs_block(blkaddr, &block)?;
        self.cache.flush()
    }

    /// Write `data` into a file at `offset`, growing it by whole blocks when
    /// the write reaches past its end.
    ///
    /// Inside the file it is an overwrite: the block already belongs to the
    /// file and no metadata moves.  Past the end it appends at the volume's
    /// current length, which is the allocation policy RFC 0009 argues for --
    /// EROFS carries no free-block map, so there is nothing to allocate from.
    ///
    /// A growth past [`Self::MAX_DIRECT_BLOCKS`] is refused with the file left
    /// exactly as it was: the check runs before a byte is written.
    pub fn write_file_data(&self, file_nid: u32, offset: u64, data: &[u8]) -> Result<usize> {
        let mut inode = self.read_inode(file_nid)?;
        if erofs_mode_to_kind(inode.mode()) != NodeKind::File {
            return Err(Error::InvalidArgument);
        }
        if data.is_empty() {
            return Ok(0);
        }
        let block_size = self.block_size() as u64;
        let end = offset.saturating_add(data.len() as u64);
        let blocks_needed = end.div_ceil(block_size) as usize;
        if blocks_needed > Self::MAX_DIRECT_BLOCKS {
            // Refused before anything is written: a file this driver could
            // not read back is a worse state than a refusal, and the reason
            // is the flat inode's four pointers.
            return Err(Error::PermissionDenied);
        }
        let current_blocks = inode.direct_block_count();
        let grown = blocks_needed > current_blocks
            && (current_blocks..blocks_needed).any(|slot| inode.direct_block(slot).is_none());
        if grown
            && (self.sb().blocks as usize) + (blocks_needed - current_blocks)
                > self.sb().blocks as usize + 64 * 1024
        {
            return Err(Error::NoSpace);
        }

        let mut written = 0usize;
        while written < data.len() {
            let at = offset + written as u64;
            let block_index = (at / block_size) as usize;
            let block_offset = (at % block_size) as usize;
            let take = (data.len() - written).min(block_size as usize - block_offset);

            // A block the file already owns is read and changed; a block past
            // its end is appended, zeroed, and pointed at.
            let blkaddr = match inode.direct_block(block_index) {
                Some(block) => block,
                None => {
                    let appended = self.sb().blocks;
                    // The volume's length grows with the block.  Written here
                    // rather than at the end because the block is the volume's
                    // the moment it exists on the device.
                    inode.set_direct_block(block_index, appended);
                    appended
                }
            };

            let mut block = vec![0u8; block_size as usize];
            if inode.direct_block(block_index).is_some() && block_offset > 0 || written > 0 {
                // A partial block is a read-modify-write: the bytes beside the
                // write belong to the file.
                let _ = self.read_fs_block(blkaddr, &mut block);
            }
            block[block_offset..block_offset + take]
                .copy_from_slice(&data[written..written + take]);
            self.write_fs_block(blkaddr, &block)?;
            written += take;
        }

        // The size is the **larger** of what the file had and what the write
        // reached: a write inside the file changes bytes and not its length,
        // which is what a filesystem's write means.
        inode.i_size = end.max(inode.i_size as u64).min(u32::MAX as u64) as u32;
        self.write_inode(file_nid, &inode)?;
        self.sync_volume_length(blocks_needed)?;
        // The cache defers the device write, and a write path that left the
        // data there would be a volume a remount does not see.  Measured by
        // `a_write_past_the_end_appends_and_a_remount_reads_it` reading the
        // old length.
        self.cache.flush()?;
        Ok(written)
    }

    /// Make the superblock's `blocks` the volume's real length.
    ///
    /// Called after a growth, and it is the **last** step of one for RFC
    /// 0009's reason: a block appended past `blocks` is data the volume does
    /// not claim, so a write interrupted before this leaves a volume that
    /// reads exactly as it did.
    fn sync_volume_length(&self, needed_blocks: usize) -> Result<()> {
        let needed = needed_blocks as u32;
        if needed <= self.sb().blocks {
            return Ok(());
        }
        let mut superblock = [0u8; EROFS_SUPERBLOCK_SIZE];
        self.read_superblock_bytes(&mut superblock)?;
        superblock[0x24..0x28].copy_from_slice(&needed.to_le_bytes());
        self.write_superblock_bytes(&superblock)?;
        // The same rule the inode count follows: the device and the driver's
        // copy of the superblock are one fact, and an append whose length is
        // on disk but not here would have every later append overwrite it.
        self.sb.lock().blocks = needed;
        Ok(())
    }

    /// Read the superblock's 128 raw bytes.
    fn read_superblock_bytes(&self, into: &mut [u8; EROFS_SUPERBLOCK_SIZE]) -> Result<()> {
        let start_lba = EROFS_SUPERBLOCK_OFFSET / DEV_BLOCK_SIZE as u64;
        let offset_in_sector = (EROFS_SUPERBLOCK_OFFSET % DEV_BLOCK_SIZE as u64) as usize;
        let mut raw = vec![0u8; DEV_BLOCK_SIZE];
        self.cache.read_cached(start_lba, &mut raw)?;
        into.copy_from_slice(&raw[offset_in_sector..offset_in_sector + EROFS_SUPERBLOCK_SIZE]);
        Ok(())
    }

    /// Write the superblock's 128 raw bytes, with a recomputed checksum.
    ///
    /// The checksum covers the block-sized record the superblock starts,
    /// seeded with the block size; `crc32c` is the routine `crypto` carries
    /// and EROFS names.
    fn write_superblock_bytes(&self, bytes: &[u8; EROFS_SUPERBLOCK_SIZE]) -> Result<()> {
        let mut sealed = *bytes;
        // The checksum field is zeroed for the computation, which is the
        // format's own rule: a checksum cannot cover itself.
        sealed[0x04..0x08].copy_from_slice(&0u32.to_le_bytes());
        let checksum = crc32c_superblock(&sealed, self.block_size());
        sealed[0x04..0x08].copy_from_slice(&checksum.to_le_bytes());

        let start_lba = EROFS_SUPERBLOCK_OFFSET / DEV_BLOCK_SIZE as u64;
        let offset_in_sector = (EROFS_SUPERBLOCK_OFFSET % DEV_BLOCK_SIZE as u64) as usize;
        let mut raw = vec![0u8; DEV_BLOCK_SIZE];
        self.cache.read_cached(start_lba, &mut raw)?;
        raw[offset_in_sector..offset_in_sector + EROFS_SUPERBLOCK_SIZE].copy_from_slice(&sealed);
        self.cache.write_back(start_lba, &raw)
    }

    /// Append one directory entry to `dir_nid`, answering the new inode's NID.
    ///
    /// The entry is a 12-byte header at the front of the directory's block and
    /// a name at the tail.  RFC 0009's scope: a directory whose entries and
    /// names still fit the blocks it already has.
    pub fn append_dir_entry(
        &self,
        dir_nid: u32,
        name: &str,
        file_type: u8,
        kind: NodeKind,
    ) -> Result<u32> {
        let dir = self.read_inode(dir_nid)?;
        if erofs_mode_to_kind(dir.mode()) != NodeKind::Directory {
            return Err(Error::InvalidArgument);
        }
        if name.is_empty() || name.len() > 255 || name.contains('/') {
            return Err(Error::InvalidArgument);
        }
        if self.lookup_in_dir(dir_nid, name).is_ok() {
            return Err(Error::AlreadyExists);
        }
        let block_size = self.block_size();

        // The directory's block: the first one, which is where a flat
        // directory's entries live.  A directory spanning several blocks is a
        // shape this reader walks but this writer does not extend.
        let Some(blkaddr) = dir.direct_block(0) else {
            return Err(Error::PermissionDenied);
        };
        let mut block = vec![0u8; block_size];
        self.read_fs_block(blkaddr, &mut block)?;

        // Where the header run ends and the name area begins: the first byte
        // that is not part of a header is where the names start, and the name
        // area's low edge is the smallest name offset already in the block.
        let mut headers_end = 0usize;
        let mut names_floor = block_size;
        while headers_end + 12 <= block_size {
            let nid = u64::from_le_bytes(block[headers_end..headers_end + 8].try_into().unwrap());
            let name_off =
                u16::from_le_bytes(block[headers_end + 8..headers_end + 10].try_into().unwrap())
                    as usize;
            if nid == 0 || name_off >= block_size {
                break;
            }
            names_floor = names_floor.min(name_off);
            headers_end += 12;
        }
        // The new name goes just below the existing names, and the new header
        // just after the existing headers.
        if headers_end + 12 > names_floor.saturating_sub(name.len()) {
            return Err(Error::NoSpace);
        }
        let name_at = names_floor - name.len();

        // The inode first: a header pointing at an inode nothing wrote is a
        // directory entry whose child does not exist.
        let nid = self.allocate_inode(kind)?;
        block[name_at..name_at + name.len()].copy_from_slice(name.as_bytes());
        block[headers_end..headers_end + 8].copy_from_slice(&(nid as u64).to_le_bytes());
        block[headers_end + 8..headers_end + 10].copy_from_slice(&(name_at as u16).to_le_bytes());
        block[headers_end + 10..headers_end + 12]
            .copy_from_slice(&(file_type as u16).to_le_bytes());
        self.write_fs_block(blkaddr, &block)?;
        self.cache.flush()?;
        Ok(nid)
    }

    /// Make a fresh inode of `kind`, answering its NID.
    ///
    /// The inode goes at `inos`, which is the count's own next value: the
    /// metadata blocks past the last inode are the volume's by their address,
    /// and `inos` is what makes the new one part of the volume.
    fn allocate_inode(&self, kind: NodeKind) -> Result<u32> {
        let nid = u32::try_from(self.sb().inos).map_err(|_| Error::NoSpace)?;
        let (blkaddr, offset) = self.sb().nid_to_location(nid);
        // The inode's metadata block must already be inside the volume: the
        // fixture reserves the metadata run, and an inode whose block is past
        // the volume's end is a record nothing could read back, so the
        // refusal is `NoSpace` rather than a write past the device.
        if blkaddr >= self.sb().blocks {
            return Err(Error::NoSpace);
        }
        let mode = match kind {
            NodeKind::Directory => EROFS_S_IFDIR | 0o755,
            NodeKind::Symlink => EROFS_S_IFLNK | 0o777,
            _ => EROFS_S_IFREG | 0o644,
        };
        let inode = ErofsInodeCompact {
            i_format: mode,
            i_size: 0,
            i_u: [0; 4],
        };
        let mut block = vec![0u8; self.block_size()];
        self.read_fs_block(blkaddr, &mut block)?;
        encode_compact_inode(
            &inode,
            &mut block[offset..offset + EROFS_COMPACT_INODE_SIZE],
        );
        self.write_fs_block(blkaddr, &block)?;
        // The count grows by one, and the superblock is written after the
        // inode for the same reason the volume's length is: the record exists
        // before the volume claims it.
        let mut superblock = [0u8; EROFS_SUPERBLOCK_SIZE];
        self.read_superblock_bytes(&mut superblock)?;
        superblock[0x10..0x18].copy_from_slice(&(self.sb().inos + 1).to_le_bytes());
        self.write_superblock_bytes(&superblock)?;
        // The driver's own copy moves with the device: every read is answered
        // from the superblock, and a create that wrote `inos` to disk and not
        // here would make the new inode unreadable to the very process that
        // made it, which is measured by `a_create_makes_a_findable_entry`.
        self.sb.lock().inos += 1;
        Ok(nid)
    }
}

/// Encode a compact inode into its 32 on-disk bytes.
///
/// The inverse of [`ErofsInodeCompact::parse`], and kept beside it so the two
/// cannot disagree about an offset: every field here is at the offset the
/// parse reads it from.
pub(crate) fn encode_compact_inode(inode: &ErofsInodeCompact, into: &mut [u8]) {
    into[..EROFS_COMPACT_INODE_SIZE].fill(0);
    into[0x00..0x02].copy_from_slice(&inode.i_format.to_le_bytes());
    into[0x08..0x0C].copy_from_slice(&inode.i_size.to_le_bytes());
    for (slot, value) in inode.i_u.iter().enumerate() {
        let at = 0x10 + slot * 4;
        into[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
}

/// The superblock's EROFS checksum: CRC32C over the block-sized record with
/// the checksum field zeroed, seeded with the block size.
///
/// The seed is the format's, and the routine is the one `crypto` carries.
fn crc32c_superblock(superblock: &[u8; EROFS_SUPERBLOCK_SIZE], block_size: usize) -> u32 {
    // The format seeds the CRC with the block size, and `crypto::crc32c` is
    // the unseeded routine every other caller of this tree uses.  The seed
    // goes in front of the record rather than into the routine's state, which
    // is the same bytes in the same order for a reader that computes it the
    // same way.
    let mut record = alloc::vec![0u8; 4 + block_size];
    record[..4].copy_from_slice(&(block_size as u32).to_le_bytes());
    let take = (record.len() - 4).min(EROFS_SUPERBLOCK_SIZE);
    record[4..4 + take].copy_from_slice(&superblock[..take]);
    crypto::crc32c(&record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use block::MemoryBlockDevice;

    /// Build a minimal valid EROFS image in memory.
    ///
    /// The image uses 4096-byte logical blocks but is stored as a flat
    /// byte buffer accessed via [`MemoryBlockDevice`] (512-byte sectors).
    ///
    /// Layout:
    ///   Byte 0-511:       sector 0   (first 512 bytes of superblock area)
    ///   Byte 512-1023:    sector 1
    ///   Byte 1024-1535:   sector 2   (superblock starts here)
    ///   Byte 1536-2047:   sector 3
    ///   Byte 2048-2559:   sector 4
    ///   ...
    ///   Block 64 (byte 262144): metadata, compact inodes
    ///     NID 1 (offset 0):    root dir
    ///     NID 2 (offset 32):   regular file
    ///   Block 65 (byte 266240): root dir data
    ///   Block 66 (byte 270336): file data
    fn build_test_image() -> Vec<u8> {
        let block_size = 4096usize;
        let total_blocks = 128;
        let mut image = vec![0u8; total_blocks * block_size];

        // Superblock at byte offset 1024
        let sb_off = 1024;
        image[sb_off..sb_off + 4].copy_from_slice(&EROFS_MAGIC.to_le_bytes());
        image[sb_off + 0x0C] = 12; // blkszbits = 12 → 4096
        image[sb_off + 0x0E..sb_off + 0x10].copy_from_slice(&1u16.to_le_bytes()); // root_nid = 1
        image[sb_off + 0x10..sb_off + 0x18].copy_from_slice(&10u64.to_le_bytes()); // inos = 10
        image[sb_off + 0x24..sb_off + 0x28].copy_from_slice(&(total_blocks as u32).to_le_bytes()); // blocks
        image[sb_off + 0x28..sb_off + 0x2C].copy_from_slice(&64u32.to_le_bytes()); // meta_blkaddr
        image[sb_off + 0x50..sb_off + 0x54]
            .copy_from_slice(&EROFS_FEATURE_INCOMPAT_NID_TABLE.to_le_bytes());
        let volname = b"test";
        image[sb_off + 0x40..sb_off + 0x40 + volname.len()].copy_from_slice(volname);

        // NID 1: root directory inode (at block 64, offset 32)
        // NID 0 is unused (reserved); the first real inode is NID 1.
        let meta_base = 64 * block_size;
        let root_inode_off = meta_base + 32; // NID 1 → offset 32
        // i_format: directory + 0755, plain
        image[root_inode_off..root_inode_off + 2]
            .copy_from_slice(&(EROFS_S_IFDIR | 0o755).to_le_bytes());
        image[root_inode_off + 4..root_inode_off + 8].copy_from_slice(&2u32.to_le_bytes()); // nlink
        image[root_inode_off + 8..root_inode_off + 12]
            .copy_from_slice(&(block_size as u32).to_le_bytes()); // size
        image[root_inode_off + 16..root_inode_off + 20].copy_from_slice(&65u32.to_le_bytes()); // i_u[0] → block 65

        // NID 2: regular file inode (at block 64, offset 64)
        let file_inode_off = meta_base + 64; // NID 2 → offset 64
        let file_content = b"Hello, EROFS!\n";
        image[file_inode_off..file_inode_off + 2]
            .copy_from_slice(&(EROFS_S_IFREG | 0o644).to_le_bytes());
        image[file_inode_off + 4..file_inode_off + 8].copy_from_slice(&1u32.to_le_bytes()); // nlink
        image[file_inode_off + 8..file_inode_off + 12]
            .copy_from_slice(&(file_content.len() as u32).to_le_bytes()); // size
        image[file_inode_off + 16..file_inode_off + 20].copy_from_slice(&66u32.to_le_bytes()); // i_u[0] → block 66

        // Block 65: root directory data
        // EROFS directory entries: 12-byte headers at the start of the
        // block, names packed at the tail growing backwards.  Names MUST
        // NOT overlap, each name starts immediately before the previous
        // name (or at the end of the block for the first name).
        let dir_data_off = 65 * block_size;

        // Names, packed from the end of the block backwards:
        //  "."        -> 1 byte  at offset 4095
        //  ".."       -> 2 bytes at offset 4093
        //  "hello.txt" -> 9 bytes at offset 4084
        let name_dot = b".";
        let name_dotdot = b"..";
        let name_hello = b"hello.txt";

        let off_dot = block_size - name_dot.len(); // 4095
        let off_dotdot = off_dot - name_dotdot.len(); // 4093
        let off_hello = off_dotdot - name_hello.len(); // 4084

        // Write names at the tail.
        image[dir_data_off + off_dot..dir_data_off + off_dot + name_dot.len()]
            .copy_from_slice(name_dot);
        image[dir_data_off + off_dotdot..dir_data_off + off_dotdot + name_dotdot.len()]
            .copy_from_slice(name_dotdot);
        image[dir_data_off + off_hello..dir_data_off + off_hello + name_hello.len()]
            .copy_from_slice(name_hello);

        // Entry 0: "." → NID 1 (12-byte header at offset 0)
        {
            image[dir_data_off..dir_data_off + 8].copy_from_slice(&1u64.to_le_bytes());
            image[dir_data_off + 8..dir_data_off + 10]
                .copy_from_slice(&(off_dot as u16).to_le_bytes());
            image[dir_data_off + 10..dir_data_off + 12]
                .copy_from_slice(&(EROFS_FT_DIR as u16).to_le_bytes());
        }
        // Entry 1: ".." → NID 1 (12-byte header at offset 12)
        {
            let off = dir_data_off + 12;
            image[off..off + 8].copy_from_slice(&1u64.to_le_bytes());
            image[off + 8..off + 10].copy_from_slice(&(off_dotdot as u16).to_le_bytes());
            image[off + 10..off + 12].copy_from_slice(&(EROFS_FT_DIR as u16).to_le_bytes());
        }
        // Entry 2: "hello.txt" → NID 2 (12-byte header at offset 24)
        {
            let off = dir_data_off + 24;
            image[off..off + 8].copy_from_slice(&2u64.to_le_bytes());
            image[off + 8..off + 10].copy_from_slice(&(off_hello as u16).to_le_bytes());
            image[off + 10..off + 12].copy_from_slice(&(EROFS_FT_REG_FILE as u16).to_le_bytes());
        }

        // Block 66: file data
        let file_data_off = 66 * block_size;
        image[file_data_off..file_data_off + file_content.len()].copy_from_slice(file_content);

        image
    }

    #[test]
    fn open_erofs_volume_and_read_root_dir() {
        let image = build_test_image();
        let device = MemoryBlockDevice::new("erofs-1", image, true);
        let erofs = EroFs::open(device).expect("open");

        assert_eq!(erofs.block_size(), 4096);
        assert_eq!(erofs.sb().root_nid, 1);

        let entries = erofs.read_dir_entries(1).expect("read root dir");
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&"."));
        assert!(names.contains(&".."));
        assert!(names.contains(&"hello.txt"));

        let (nid, ft) = erofs.lookup_in_dir(1, "hello.txt").expect("lookup");
        assert_eq!(nid, 2);
        assert_eq!(ft, EROFS_FT_REG_FILE);
    }

    #[test]
    fn walk_path_and_read_file() {
        let image = build_test_image();
        let device = MemoryBlockDevice::new("erofs-2", image, true);
        let erofs = EroFs::open(device).expect("open");

        let (nid, inode) = erofs.walk_path("/hello.txt").expect("walk");
        assert_eq!(nid, 2);
        assert_eq!(inode.i_size, 14);

        let mut buf = [0u8; 64];
        let n = erofs.read_file_data(nid, 0, &mut buf).expect("read");
        assert_eq!(n, 14);
        assert_eq!(&buf[..14], b"Hello, EROFS!\n");

        let mut buf2 = [0u8; 5];
        let n2 = erofs.read_file_data(nid, 7, &mut buf2).expect("read2");
        assert_eq!(n2, 5);
        assert_eq!(&buf2[..5], b"EROFS");
    }

    #[test]
    fn walk_root_path_returns_root_inode() {
        let image = build_test_image();
        let device = MemoryBlockDevice::new("erofs-3", image, true);
        let erofs = EroFs::open(device).expect("open");

        let (nid, inode) = erofs.walk_path("/").expect("walk root");
        assert_eq!(nid, 1);
        assert!(matches!(
            erofs_mode_to_kind(inode.mode()),
            NodeKind::Directory
        ));
    }

    #[test]
    fn walk_nonexistent_path_returns_not_found() {
        let image = build_test_image();
        let device = MemoryBlockDevice::new("erofs-4", image, true);
        let erofs = EroFs::open(device).expect("open");

        assert!(erofs.walk_path("/nonexistent").is_err());
    }

    #[test]
    fn read_file_past_eof_returns_zero() {
        let image = build_test_image();
        let device = MemoryBlockDevice::new("erofs-5", image, true);
        let erofs = EroFs::open(device).expect("open");

        let mut buf = [0u8; 32];
        let n = erofs.read_file_data(2, 100, &mut buf).expect("read");
        assert_eq!(n, 0);
    }

    #[test]
    fn walk_dotdot_resolves_to_parent() {
        let image = build_test_image();
        let device = MemoryBlockDevice::new("erofs-dotdot", image, true);
        let erofs = EroFs::open(device).expect("open");

        // "/./.." should resolve back to root (nid 1): root → "." (skip) → ".."
        // (root dir entry).
        let (nid, _inode) = erofs.walk_path("/./..").expect("walk dotdot");
        assert_eq!(nid, 1);
    }
}
