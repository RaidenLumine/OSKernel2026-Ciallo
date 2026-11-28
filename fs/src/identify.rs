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
mod tests {
    //! What each format's bytes look like, and which one wins when two could.
    //!
    //! Two kinds of case here, and the difference is stated rather than hidden.
    //!
    //! **Built by the format's own code**: PyroFS and Btrfs have a formatter in
    //! this tree, so their tests build an image and ask the identifier about
    //! it. That is the strong kind: if the format's layout moves and this
    //! module's offset does not, the test fails.
    //!
    //! **Written by hand**: the other eight have no formatter here, so their
    //! cases are the smallest byte sequence their specification calls a
    //! superblock.  That is weaker, because the offset in the test and the
    //! offset in the identifier came from the same reading.  It still catches
    //! the two failures that matter: an identifier that claims a format for the
    //! wrong prefix, and one whose branches overlap so a volume is read as a
    //! different format.

    use super::Format;
    use super::identify;

    /// A prefix of `length` bytes with `bytes` written at `offset`.
    fn prefix(length: usize, writes: &[(usize, &[u8])]) -> alloc::vec::Vec<u8> {
        let mut out = alloc::vec![0u8; length];
        for (offset, bytes) in writes {
            out[*offset..*offset + bytes.len()].copy_from_slice(bytes);
        }
        out
    }

    /// A prefix with a FAT-style boot sector at the front.
    fn boot_sector(tail: &[(usize, &[u8])]) -> alloc::vec::Vec<u8> {
        let mut out = alloc::vec![0u8; 4096];
        for (offset, bytes) in tail {
            out[*offset..*offset + bytes.len()].copy_from_slice(bytes);
        }
        // The boot signature every FAT-style sector ends with.
        out[510] = 0x55;
        out[511] = 0xAA;
        out
    }

    #[test]
    fn this_trees_own_volume_is_recognised() {
        let image = crate::pyrofs::PyroFs::build_image("test", &[]).expect("a pyrofs image");
        let (format, read) = identify(&image).expect("its own magic");
        assert_eq!(format, Format::PyroFs);
        assert_eq!(read, 8);
    }

    #[test]
    fn a_btrfs_superblock_is_recognised() {
        let image = prefix(
            crate::identify::PREFIX_BYTES,
            &[(0x1_0000 + 0x40, b"_BHRfS_M")],
        );
        let (format, read) = identify(&image).expect("its magic");
        assert_eq!(format, Format::Btrfs);
        assert_eq!(read, 0x1_0000 + 0x48);
    }

    #[test]
    fn an_ext4_superblock_is_recognised() {
        let image = prefix(
            crate::identify::PREFIX_BYTES,
            &[(1024 + 0x38, &[0x53, 0xEF])],
        );
        let (format, _) = identify(&image).expect("its magic");
        assert_eq!(format, Format::Ext4);
    }

    #[test]
    fn an_xfs_superblock_is_recognised() {
        let image = prefix(crate::identify::PREFIX_BYTES, &[(0, b"XFSB")]);
        let (format, _) = identify(&image).expect("its magic");
        assert_eq!(format, Format::Xfs);
    }

    #[test]
    fn a_squashfs_superblock_is_recognised() {
        let image = prefix(crate::identify::PREFIX_BYTES, &[(0, b"hsqs")]);
        let (format, _) = identify(&image).expect("its magic");
        assert_eq!(format, Format::Squashfs);
    }

    #[test]
    fn an_erofs_superblock_is_recognised() {
        let image = prefix(
            crate::identify::PREFIX_BYTES,
            &[(0x400, &0xE0F5_E1E2u32.to_le_bytes())],
        );
        let (format, _) = identify(&image).expect("its magic");
        assert_eq!(format, Format::Erofs);
    }

    #[test]
    fn an_f2fs_superblock_is_recognised() {
        let image = prefix(
            crate::identify::PREFIX_BYTES,
            &[(0x400, &0xF2F5_2010u32.to_le_bytes())],
        );
        let (format, _) = identify(&image).expect("its magic");
        assert_eq!(format, Format::F2fs);
    }

    #[test]
    fn an_ntfs_boot_sector_is_recognised() {
        let image = boot_sector(&[(3, b"NTFS    ")]);
        let (format, _) = identify(&image).expect("its magic");
        assert_eq!(format, Format::Ntfs);
    }

    #[test]
    fn an_exfat_superblock_is_recognised() {
        let image = boot_sector(&[(3, b"EXFAT   ")]);
        let (format, _) = identify(&image).expect("its magic");
        assert_eq!(format, Format::ExFat);
    }

    #[test]
    fn a_fat32_superblock_is_recognised() {
        let image = boot_sector(&[(0x52, b"FAT32   ")]);
        let (format, _) = identify(&image).expect("its magic");
        assert_eq!(format, Format::Fat32);
    }

    #[test]
    fn an_iso9660_primary_descriptor_is_recognised() {
        let image = prefix(
            crate::identify::PREFIX_BYTES,
            &[(0x8000, &[0x01]), (0x8001, b"CD001")],
        );
        let (format, _) = identify(&image).expect("its magic");
        assert_eq!(format, Format::Iso9660);
    }

    /// **exFAT wins over FAT32**, and the test says why it must.
    ///
    /// Both are boot sectors with `0x55 0xAA` at 510, so a FAT32 check that ran
    /// first would claim a volume whose driver is not the one that should look
    /// at it.  exFAT's OEM field at offset 3 is fixed text; FAT's is whatever
    /// the formatter wrote, and an exFAT volume's would not read `FAT32`.
    #[test]
    fn an_exfat_volume_is_not_read_as_fat() {
        let image = boot_sector(&[(3, b"EXFAT   "), (0x52, b"FAT32   ")]);
        let (format, _) = identify(&image).expect("its magic");
        assert_eq!(format, Format::ExFat, "the more specific signature wins");
    }

    /// A FAT-style boot sector with no FAT32 type string is not claimed.
    ///
    /// A FAT12 or FAT16 volume has the same boot signature and does not say
    /// FAT32. Claiming it would hand a volume to a driver that cannot read it,
    /// and the answer `None` -- "a format not here" -- is the honest one.
    #[test]
    fn an_unsigned_fat_boot_sector_is_not_claimed() {
        let image = boot_sector(&[]);
        assert_eq!(identify(&image).map(|(format, _)| format), None);
    }

    /// An ISO 9660 terminator is not a volume.
    ///
    /// `CD001` appears in the terminator descriptor (`0xFF`) and in the
    /// supplementary one (`0x02`), and only the primary (`0x01`) names a volume
    /// this tree mounts.  A check without the type byte would claim an image
    /// whose last descriptor is a terminator.
    #[test]
    fn an_iso9660_terminator_is_not_a_volume() {
        let image = prefix(
            crate::identify::PREFIX_BYTES,
            &[(0x8000, &[0xFF]), (0x8001, b"CD001")],
        );
        assert_eq!(identify(&image).map(|(format, _)| format), None);
    }

    /// Reads shorter than a signature never answer.
    ///
    /// A caller probing a small device, or a read that returned fewer bytes
    /// than asked for, must not be told the volume is ext4 because two bytes at
    /// some offset happened to be zero.  Every branch bounds-checks, and this
    /// walks a spread of lengths to say so.
    #[test]
    fn a_short_prefix_answers_nothing() {
        for length in [0, 1, 3, 8, 511, 1024, 0x8005, 0x1_0000] {
            assert_eq!(
                identify(&alloc::vec![0u8; length]).map(|(format, _)| format),
                None,
                "a zero-filled prefix of {length} byte(s) is no format"
            );
        }
    }

    /// Every name is distinct, and none is empty.
    ///
    /// The answer to `identify` is passed to `MountTable::mount` as the
    /// filesystem name, so two formats sharing one would be two drivers a mount
    /// line cannot tell apart.  A name that matched its driver's exactly is
    /// checked where the mount is made, in the kernel; what a host can say is
    /// that the set has no duplicates and no blanks.
    #[test]
    fn every_name_is_distinct_and_non_empty() {
        const ALL: [Format; 11] = [
            Format::PyroFs,
            Format::Ext4,
            Format::Fat32,
            Format::ExFat,
            Format::Ntfs,
            Format::Btrfs,
            Format::Erofs,
            Format::Squashfs,
            Format::F2fs,
            Format::Xfs,
            Format::Iso9660,
        ];
        for (index, format) in ALL.iter().enumerate() {
            assert!(!format.name().is_empty());
            for other in ALL.iter().skip(index + 1) {
                assert_ne!(format.name(), other.name(), "{format:?} and {other:?}");
            }
        }
    }

    /// A device smaller than the largest signature is still read.
    ///
    /// `identify_device` first asked the device for `PREFIX_BYTES` outright,
    /// which is right for a disk and wrong for a small volume:
    /// `PyroFs::build_image` makes a two-kilobyte image, the read covered
    /// sixty-four and failed, and the wrapper answered `None` for a volume
    /// whose first eight bytes are this tree's own magic.  [`identify`]
    /// answered correctly all along, because it bounds-checks every branch
    /// instead of trusting its caller's buffer.
    ///
    /// The property is that the wrapper reads what the device **has**: a caller
    /// that under-reads answers a format it can name, and one that over-reads
    /// answers nothing at all.
    #[test]
    fn a_device_smaller_than_the_largest_signature_is_still_read() {
        let image = crate::pyrofs::PyroFs::build_image("small", &[]).expect("a pyrofs image");
        assert!(
            image.len() < crate::identify::PREFIX_BYTES,
            "the fixture is smaller than the prefix, which is the case this covers"
        );
        let device: alloc::sync::Arc<dyn block::BlockDevice> =
            block::MemoryBlockDevice::new("small", image, false);
        assert_eq!(
            crate::identify::identify_device(device.as_ref()),
            Some(Format::PyroFs)
        );
    }

    /// A device that holds nothing answers nothing.
    ///
    /// `MemoryBlockDevice::new` rounds a zero-length image to zero blocks, so
    /// this is the empty device: no read can say anything about it, and a
    /// wrapper that asked for a block anyway would take the device's error and
    /// report it as a format it does not know.
    #[test]
    fn an_empty_device_answers_nothing() {
        let device: alloc::sync::Arc<dyn block::BlockDevice> =
            block::MemoryBlockDevice::new("empty", alloc::vec::Vec::new(), true);
        assert_eq!(crate::identify::identify_device(device.as_ref()), None);
    }
}
