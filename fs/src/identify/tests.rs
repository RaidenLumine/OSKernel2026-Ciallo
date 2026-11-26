//! fs/src/identify/tests.rs
//!
//! What each format's bytes look like, and which one wins when two could.
//!
//! Two kinds of case here, and the difference is stated rather than hidden.
//!
//! **Built by the format's own code**: PyroFS and Btrfs have a formatter in
//! this tree, so their tests build an image and ask the identifier about it.
//! That is the strong kind: if the format's layout moves and this module's
//! offset does not, the test fails.
//!
//! **Written by hand**: the other eight have no formatter here, so their cases
//! are the smallest byte sequence their specification calls a superblock.  That
//! is weaker, because the offset in the test and the offset in the identifier
//! came from the same reading.  It still catches the two failures that matter:
//! an identifier that claims a format for the wrong prefix, and one whose
//! branches overlap so a volume is read as a different format.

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
/// first would claim a volume whose driver is not the one that should look at
/// it.  exFAT's OEM field at offset 3 is fixed text; FAT's is whatever the
/// formatter wrote, and an exFAT volume's would not read `FAT32`.
#[test]
fn an_exfat_volume_is_not_read_as_fat() {
    let image = boot_sector(&[(3, b"EXFAT   "), (0x52, b"FAT32   ")]);
    let (format, _) = identify(&image).expect("its magic");
    assert_eq!(format, Format::ExFat, "the more specific signature wins");
}

/// A FAT-style boot sector with no FAT32 type string is not claimed.
///
/// A FAT12 or FAT16 volume has the same boot signature and does not say FAT32.
/// Claiming it would hand a volume to a driver that cannot read it, and the
/// answer `None` -- "a format not here" -- is the honest one.
#[test]
fn an_unsigned_fat_boot_sector_is_not_claimed() {
    let image = boot_sector(&[]);
    assert_eq!(identify(&image).map(|(format, _)| format), None);
}

/// An ISO 9660 terminator is not a volume.
///
/// `CD001` appears in the terminator descriptor (`0xFF`) and in the
/// supplementary one (`0x02`), and only the primary (`0x01`) names a volume
/// this tree mounts.  A check without the type byte would claim an image whose
/// last descriptor is a terminator.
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
/// A caller probing a small device, or a read that returned fewer bytes than
/// asked for, must not be told the volume is ext4 because two bytes at some
/// offset happened to be zero.  Every branch bounds-checks, and this walks a
/// spread of lengths to say so.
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
/// The answer to `identify` is passed to `MountTable::mount` as the filesystem
/// name, so two formats sharing one would be two drivers a mount line cannot
/// tell apart.  A name that matched its driver's exactly is checked where the
/// mount is made, in the kernel; what a host can say is that the set has no
/// duplicates and no blanks.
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
/// `identify_device` first asked the device for `PREFIX_BYTES` outright, which
/// is right for a disk and wrong for a small volume: `PyroFs::build_image`
/// makes a two-kilobyte image, the read covered sixty-four and failed, and the
/// wrapper answered `None` for a volume whose first eight bytes are this
/// tree's own magic.  [`identify`] answered correctly all along, because it
/// bounds-checks every branch instead of trusting its caller's buffer.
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
/// `MemoryBlockDevice::new` rounds a zero-length image to zero blocks, so this
/// is the empty device: no read can say anything about it, and a wrapper that
/// asked for a block anyway would take the device's error and report it as a
/// format it does not know.
#[test]
fn an_empty_device_answers_nothing() {
    let device: alloc::sync::Arc<dyn block::BlockDevice> =
        block::MemoryBlockDevice::new("empty", alloc::vec::Vec::new(), true);
    assert_eq!(crate::identify::identify_device(device.as_ref()), None);
}
