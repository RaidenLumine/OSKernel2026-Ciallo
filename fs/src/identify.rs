//! fs/src/identify.rs
//!
//! What filesystem a volume carries, read from its own bytes.
//!
//! ## Why this exists
//!
//! Every filesystem this tree opens is one whose type the boot already knew: it
//! built the image, or it found the disc while mounting.  A device that arrives
//! after the boot -- a stick plugged into a port -- has no such answer, and
//! nothing in the tree could produce one.  This is the missing question:
//! given the first bytes of a volume, which of the ten formats is it.
//!
//! It is a pure function over a byte slice, so every case below is a host test
//! that builds the bytes and asks.  That matters more than it looks: the
//! alternative is a probe reachable only by plugging a stick into a running
//! machine, which is a probe nobody runs twice.
//!
//! ## Why a fixed prefix and not a scan
//!
//! Each format's identifier sits at a fixed offset, and none of them requires
//! reading past the first 64 KiB.  A scan of the whole device would be slower
//! and would also be wrong: an arbitrary block in the middle of a disk holds
//! arbitrary bytes, and a signature found there says nothing about the volume.
//!
//! ## What it does not do
//!
//! It does not validate.  A volume whose magic matches and whose body is
//! corrupt is identified and then fails to open, which is the caller's problem
//! and the right division: this answers "which driver should look at this", and
//! the driver's own `open` answers "is it usable".  Two places that both
//! validated would be two places to keep in step.

use alloc::vec::Vec;

/// The bytes a caller must hand this module: enough for every signature below.
///
/// The largest offset is Btrfs's superblock at 64 KiB plus the eight bytes of
/// its magic, and reading past that is wasted work on every probe.
pub const PREFIX_BYTES: usize = 0x1_0000 + 0x100;

/// A filesystem this tree can open.
///
/// The names are the mount table's own strings, because the answer to this
/// question is used as one: a caller that identifies a volume passes the name
/// to `MountTable::mount` and the boot line reads the same word a static mount
/// does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// This tree's own volume.
    PyroFs,
    Ext4,
    Fat32,
    ExFat,
    Ntfs,
    Btrfs,
    Erofs,
    Squashfs,
    F2fs,
    Xfs,
    Iso9660,
}

impl Format {
    /// The name a mount line uses.
    pub const fn name(self) -> &'static str {
        match self {
            Self::PyroFs => "pyrofs",
            Self::Ext4 => "ext4",
            Self::Fat32 => "fat32",
            Self::ExFat => "exfat",
            Self::Ntfs => "ntfs",
            Self::Btrfs => "btrfs",
            Self::Erofs => "erofs",
            Self::Squashfs => "squashfs",
            Self::F2fs => "f2fs",
            Self::Xfs => "xfs",
            Self::Iso9660 => "iso9660",
        }
    }
}

/// Which filesystem `prefix` carries, and the number of bytes this module
/// needed to decide.
///
/// `None` when the bytes carry no signature this tree knows, which is a volume
/// whose driver is not here rather than an error: a machine meets disks this
/// tree cannot read, and saying so is the answer.
///
/// **The order matters for two pairs.**  exFAT and FAT32 both live in a boot
/// sector with `0x55 0xAA` at its end, and exFAT's signature at offset 3
/// (`EXFAT   `) is what separates them: FAT's own field there is an OEM name a
/// formatter may leave blank.  And F2FS's magic sits at 0x400 inside a block
/// whose first bytes are a jump instruction, so nothing at offset 0 says
/// anything about it.  Each pair is checked most-specific first, and the tests
/// pin both directions.
pub fn identify(prefix: &[u8]) -> Option<(Format, usize)> {
    /// Bytes at `offset`, or `None` when the prefix is too short.
    fn at(prefix: &[u8], offset: usize, length: usize) -> Option<&[u8]> {
        prefix.get(offset..offset.checked_add(length)?)
    }

    // Btrfs puts its superblock 64 KiB in, which is why this is asked first:
    // a disk shorter than that cannot be Btrfs and every later check is cheap.
    if let Some(bytes) = at(prefix, 0x1_0000 + 0x40, 8) {
        // `_BHRfS_M` at 0x40 inside the superblock.
        if bytes == b"_BHRfS_M" {
            return Some((Format::Btrfs, 0x1_0000 + 0x48));
        }
    }

    // This tree's own, at the very front of block zero.
    if let Some(bytes) = at(prefix, 0, 8)
        && bytes == b"PYROFS1\0"
    {
        return Some((Format::PyroFs, 8));
    }

    // XFS's magic is the first four bytes of the superblock, which is block
    // zero.  Read big-endian: the format stores it as text `XFSB`.
    if let Some(bytes) = at(prefix, 0, 4)
        && bytes == b"XFSB"
    {
        return Some((Format::Xfs, 4));
    }

    // ISO 9660's primary volume descriptor is sector 16, and its type byte
    // (`0x01`) has to be checked with it: `CD001` also appears in the
    // terminator (`0xFF`) and in the supplementary descriptor (`0x02`), and
    // only the primary one names a volume this tree mounts.
    if let Some(bytes) = at(prefix, 0x8001, 5)
        && bytes == b"CD001"
        && at(prefix, 0x8000, 1) == Some(&[0x01])
    {
        return Some((Format::Iso9660, 0x8006));
    }

    // EROFS's superblock is at 1024 with an eight-byte magic whose high four
    // bytes are zero, so the little-endian word is what is compared.
    if let Some(bytes) = at(prefix, 0x400, 4)
        && bytes == 0xE0F5_E1E2u32.to_le_bytes()
    {
        return Some((Format::Erofs, 0x404));
    }

    // F2FS: also 1024 in, a different word.
    if let Some(bytes) = at(prefix, 0x400, 4)
        && bytes == 0xF2F5_2010u32.to_le_bytes()
    {
        return Some((Format::F2fs, 0x404));
    }

    // Squashfs: 0 in, the word `hsqs` little-endian.
    if let Some(bytes) = at(prefix, 0, 4)
        && bytes == b"hsqs"
    {
        return Some((Format::Squashfs, 4));
    }

    // NTFS: an `NTFS    ` signature at offset 3 of the boot sector.
    if let Some(bytes) = at(prefix, 3, 8)
        && bytes == b"NTFS    "
    {
        return Some((Format::Ntfs, 11));
    }

    // exFAT before FAT: both are boot sectors, and exFAT's OEM field at offset
    // 3 is fixed text where FAT's is a formatter's choice.
    if let Some(bytes) = at(prefix, 3, 8)
        && bytes == b"EXFAT   "
    {
        return Some((Format::ExFat, 11));
    }

    // FAT32: the filesystem type string at 0x52 is a formatter's label and not
    // authoritative, so the boot signature at 510 is checked with it.  A FAT12
    // or FAT16 volume also carries `0x55 0xAA` there and does not say FAT32 at
    // 0x52, which is what keeps this from claiming a volume whose driver is not
    // in this tree.
    if let Some(bytes) = at(prefix, 0x52, 8)
        && bytes == b"FAT32   "
        && at(prefix, 510, 2) == Some(&[0x55, 0xAA])
    {
        return Some((Format::Fat32, 0x5A));
    }

    // ext4's superblock is at 1024, and its magic is at 0x38 inside it.  ext2
    // and ext3 carry the same word, which is why this claims ext4: the driver
    // here reads the extent tree, and a volume without one fails to open with
    // the driver's own answer rather than being misidentified as a format this
    // tree cannot read.
    if let Some(bytes) = at(prefix, 1024 + 0x38, 2)
        && bytes == 0xEF53u16.to_le_bytes()
    {
        return Some((Format::Ext4, 1024 + 0x3A));
    }

    None
}

/// The format of a device, read through a reader.
///
/// A thin wrapper that owns the buffer, so a caller with a device and no
/// allocation in mind still asks one question.  The answer is the same
/// [`identify`]'s: this does not validate either.
///
/// **It reads what the device has, not what the largest signature needs.**
/// The first version asked for `PREFIX_BYTES` outright, which is right for a
/// disk and wrong for a small volume: `PyroFs::build_image` makes a two
/// kilobyte image, the read covered sixty-four and failed, and the wrapper
/// answered `None` for a volume whose first eight bytes are this tree's own
/// magic.  The test that found it is
/// `volume::tests::a_built_volume_is_identified_opened_and_listed`, which asks
/// the identifier and the opener about the same volume; [`identify`] alone
/// answered correctly all along, because it bounds-checks each branch instead
/// of trusting its caller's buffer.
pub fn identify_device(device: &dyn block::BlockDevice) -> Option<Format> {
    let block_size = device.block_size();
    if block_size == 0 {
        return None;
    }
    // A device shorter than the largest signature still has a first block, and
    // a volume whose signature is in that block is one this module can name.
    let available = device.block_count();
    if available == 0 {
        return None;
    }
    let wanted = PREFIX_BYTES.div_ceil(block_size) as u64;
    let blocks = wanted.min(available);
    let mut buffer: Vec<u8> = alloc::vec![0u8; blocks as usize * block_size];
    // The read is the device's own; a failure means there is nothing to
    // identify rather than a format this module does not know.
    device.read_blocks(0, &mut buffer).ok()?;
    identify(&buffer).map(|(format, _)| format)
}

#[cfg(test)]
mod tests;
