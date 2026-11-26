//! fs/src/volume.rs
//!
//! Open a device as whichever filesystem its own bytes name.
//!
//! ## Why this exists
//!
//! The ten drivers disagree about two things and agree about one.  Six take an
//! `Arc<dyn QueuedBlockDevice>` (`ext4`, `fat32`, `exfat`, `erofs`, `f2fs`,
//! `pyrofs`), three take an `Arc<dyn BlockDevice>` (`squashfs`, `xfs`,
//! `iso9660`), and `btrfs` takes a `Vec` of them.  Four answer `Arc<Self>` and
//! five answer `Self`.  What they agree on is that every one of them
//! implements [`FileSystem`], which is what a mount needs.
//!
//! A caller that already knows which filesystem it has can name the driver
//! directly and pay nothing.  A caller that does **not** know -- a volume that
//! arrived after the boot, whose format is whatever the stick was formatted
//! with -- cannot: it has a byte device and a [`Format`], and the nine
//! signatures are nine different ways to say "read this volume".
//!
//! This module is that one way, and it is the only place the nine are named.
//!
//! ## Why the match is exhaustive and not a table
//!
//! A `Format` the identifier learns to recognise has to be given an open, and a
//! match that must name every variant is a compile error the moment it is not.
//! A table of `Format -> fn` would be a table that quietly answers `None` for
//! the new one, which is a format the tree claims to read and does not.
//!
//! ## What it does not do
//!
//! It does not identify.  The caller asks [`crate::identify`] for the format
//! and passes the answer here, because the two questions are answered from
//! different data: identification reads a prefix and can say "this is not a
//! format I know", and opening reads the whole volume's metadata and can fail
//! for a reason the format's driver states.  One function that did both would
//! answer one error for two failures.
//!
//! It does not mount.  Where a volume goes is
//! [RFC 0020](../../docs/rfcs/
//! 0020-mount-a-volume-the-machine-found-after-it-booted.md)'s question, and
//! the answer belongs to the kernel, which is the only layer that
//! knows the device and the namespace at the same time.

use alloc::sync::Arc;
use alloc::vec;

use abi::Result;

use crate::FileSystem;
use crate::identify::Format;

/// Open `device` as `format`, answering the filesystem a mount can hold.
///
/// The device is queued because six of the ten drivers require it and the other
/// four accept one: [`QueuedBlockDevice`](block::QueuedBlockDevice) is a
/// refinement of [`BlockDevice`](block::BlockDevice), so a queued device is
/// handed to the four by upcasting, which needs no conversion and no copy.
/// A driver whose device cannot queue is wrapped by
/// `block::SynchronousDevice` before it arrives here, so this function never
/// has to know which side of that a device is on.
///
/// `pyrofs` is opened case-sensitively, which is what every boot site in this
/// tree passes.
///
/// The format's own `open` decides what a usable volume is.  A volume whose
/// signature matched and whose body is corrupt is identified and then refused
/// here, with the driver's error rather than a second validation this module
/// would have to keep in step with ten others.
pub fn open(
    format: Format,
    device: Arc<dyn block::QueuedBlockDevice>,
) -> Result<Arc<dyn FileSystem>> {
    // The four drivers that take a plain device.  `Arc<dyn QueuedBlockDevice>`
    // coerces to `Arc<dyn BlockDevice>` because the trait refines it, so the
    // same handle is handed on rather than a second one built.
    let plain: Arc<dyn block::BlockDevice> = device.clone();

    match format {
        Format::PyroFs => Ok(Arc::new(crate::pyrofs::PyroFsVolume::new(
            crate::pyrofs::PyroFs::open(device, true)?,
        ))),
        Format::Ext4 => Ok(crate::ext4::Ext4Volume::open(device)? as Arc<dyn FileSystem>),
        Format::Fat32 => Ok(crate::fat32::FatVolume::open(device)? as Arc<dyn FileSystem>),
        Format::ExFat => Ok(crate::exfat::ExfatVolume::open(device)? as Arc<dyn FileSystem>),
        Format::F2fs => Ok(crate::f2fs::F2fsVolume::open(device)? as Arc<dyn FileSystem>),
        Format::Erofs => Ok(Arc::new(crate::erofs::EroFsVolume::open(device)?)),
        Format::Squashfs => Ok(Arc::new(crate::squashfs::SquashfsVolume::open(plain)?)),
        Format::Xfs => Ok(crate::xfs::XfsVolume::open(plain)? as Arc<dyn FileSystem>),
        Format::Iso9660 => Ok(crate::iso9660::Iso9660Volume::open(plain)? as Arc<dyn FileSystem>),
        // A multi-device Btrfs volume is a shape this tree does not construct:
        // the boot builds one device's worth, and a stick is one device.  The
        // `Vec` is what the driver's own signature asks for.
        Format::Btrfs => Ok(crate::btrfs::BtrfsVolume::open(vec![plain])? as Arc<dyn FileSystem>),
        // NTFS answers a `FileSystem` directly and takes a plain device.
        Format::Ntfs => Ok(Arc::new(crate::ntfs::NtfsFs::new(plain)?)),
    }
}

#[cfg(test)]
mod tests;
