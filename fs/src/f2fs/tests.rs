//! fs/src/f2fs/tests.rs
//!
//! The f2fs tests, on a host: a volume this module's own formatter makes on
//! an in-memory device, mounted, written, checkpointed, and **reopened from
//! the raw bytes**, which is the round trip a boot actually runs, and the
//! one a parser that agreed with its own writer could never catch.

use alloc::sync::Arc;
use alloc::vec::Vec;

use block::MemoryBlockDevice;

use super::F2fsVolume;
use crate::filesystem::FileSystem as _;
use crate::types::NodeKind;

/// How many blocks a test volume has: the formatter's geometry, mirrored.
///
/// The superblock's leading segment, a segment per checkpoint copy, two for
/// the SIT, two for the NAT, one for the SSA, and the main area's two
/// segments: the same areas `format.rs` lays down, ten segments of 512
/// blocks.
const TEST_BLOCKS: usize = 512 * (1 + 1 + 1 + 2 + 2 + 1) + 512 * 2;

/// A freshly formatted volume, as its raw bytes on an in-memory device.
fn formatted() -> Arc<MemoryBlockDevice> {
    let device = MemoryBlockDevice::new("f2fs-test", alloc::vec![0_u8; TEST_BLOCKS * 4096], false);
    F2fsVolume::make(device.clone()).expect("a formatted volume");
    device
}

/// A volume, opened on the device itself: the first mount after a format.
fn mounted(device: &Arc<MemoryBlockDevice>) -> Arc<F2fsVolume> {
    F2fsVolume::open(device.clone()).expect("a mounted volume")
}

/// A volume, mounted from the bytes the device now holds, the round trip
/// a boot runs, with nothing surviving in memory the first volume holds.
fn remounted(device: &Arc<MemoryBlockDevice>) -> Arc<F2fsVolume> {
    let mut image = Vec::with_capacity(TEST_BLOCKS * 4096);
    for sector in 0..(TEST_BLOCKS * 4096 / 512) as u64 {
        let mut chunk = [0_u8; 512];
        block::BlockDevice::read_blocks(device.as_ref(), sector, &mut chunk)
            .expect("read the formatted image back");
        image.extend_from_slice(&chunk);
    }
    let device = MemoryBlockDevice::new("f2fs-remount", image, false);
    F2fsVolume::open(device).expect("a mounted volume")
}

/// A fresh volume opens, and is a directory at its root.
#[test]
fn a_formatted_volume_opens_and_its_root_is_a_directory() {
    let device = formatted();
    let volume = mounted(&device);
    assert!(
        volume.name().starts_with("f2fs:"),
        "the volume names itself"
    );
    let root = volume.lookup("/").expect("the root");
    assert_eq!(root.kind(), NodeKind::Directory);
    assert_eq!(root.name(), "root");
}

/// A file created, written, checkpointed, and read back **after a
/// remount**, the write path's own proof, through the log-structured
/// append and the checkpoint that commits it.
#[test]
fn a_written_file_is_the_disks_own_bytes_after_a_remount() {
    let device = formatted();
    {
        let volume = mounted(&device);
        let node = volume.create_file("/hello.txt").expect("a create");
        let written = node
            .write(0, b"hello from the f2fs write path")
            .expect("a write");
        assert_eq!(written, 30);
        // The live volume reads its own write back through the cache.
        let mut live = [0_u8; 64];
        let live_read = node.read(0, &mut live).expect("a live read");
        assert_eq!(&live[..live_read], b"hello from the f2fs write path");
        // A write rides the cache; the sync is what commits it, the same
        // call a program's fsync makes, and the reason the remount below
        // sees the bytes at all.
        volume.sync().expect("a flush");
    }
    // The checkpoint versions on the device, both copies: the sync's
    // checkpoint is the third (format, create, sync).  Copy 0 sits one
    // segment in, copy 1 the segment after it, at the addresses a
    // `mkfs.f2fs` volume uses.
    let mut cp0 = [0_u8; 512];
    let mut cp1 = [0_u8; 512];
    block::BlockDevice::read_blocks(device.as_ref(), 512 * 8, &mut cp0).expect("a raw read");
    block::BlockDevice::read_blocks(device.as_ref(), 1024 * 8, &mut cp1).expect("a raw read");
    let ver0 = u64::from_le_bytes([
        cp0[0], cp0[1], cp0[2], cp0[3], cp0[4], cp0[5], cp0[6], cp0[7],
    ]);
    let ver1 = u64::from_le_bytes([
        cp1[0], cp1[1], cp1[2], cp1[3], cp1[4], cp1[5], cp1[6], cp1[7],
    ]);
    assert_eq!(
        (ver0, ver1),
        (3, 2),
        "checkpoint versions after format(1/0), create(→copy1 ver2), sync(→copy0 ver3)"
    );

    // The NAT area, by the superblock's own addresses, and one entry read the
    // way the format lays it out: `version`(1) `ino`(4) `block_addr`(4).
    let mut superblock = [0_u8; 3024];
    for i in 0..(3024usize).div_ceil(512) {
        let mut chunk = [0_u8; 512];
        block::BlockDevice::read_blocks(device.as_ref(), (2 + i) as u64, &mut chunk)
            .expect("a raw read");
        let end = (i * 512 + 512).min(3024);
        superblock[i * 512..end].copy_from_slice(&chunk[..end - i * 512]);
    }
    let nat_blkaddr = u32::from_le_bytes([
        superblock[84],
        superblock[85],
        superblock[86],
        superblock[87],
    ]);
    let mut nat = [0_u8; 4096];
    for i in 0..8usize {
        block::BlockDevice::read_blocks(
            device.as_ref(),
            nat_blkaddr as u64 * 8 + i as u64,
            &mut nat[i * 512..(i + 1) * 512],
        )
        .expect("a raw read");
    }
    // NID 4 is the file the create made: nid 1 is the node inode, 2 the meta
    // inode and 3 the root, so the first identifier the allocator hands out is
    // four.
    let entry_at = 4 * 9;
    let entry_addr = u32::from_le_bytes([
        nat[entry_at + 5],
        nat[entry_at + 6],
        nat[entry_at + 7],
        nat[entry_at + 8],
    ]);
    assert_ne!(entry_addr, 0, "nid 4 names a block");

    // Where the payload landed, by scan.
    let mut data_sector = None;
    for sector in 0..(TEST_BLOCKS * 8) as u64 {
        let mut chunk = [0_u8; 512];
        block::BlockDevice::read_blocks(device.as_ref(), sector, &mut chunk).expect("a raw read");
        if chunk.windows(19).any(|w| w == b"hello from the f2fs") {
            data_sector = Some(sector);
            break;
        }
    }
    let data_sector = data_sector.expect("the payload is on the device somewhere");

    // The inode block the NAT names, straight off the device: its size
    // field is at offset 16, eight bytes little-endian.
    let mut inode_block = [0_u8; 4096];
    for i in 0..8usize {
        block::BlockDevice::read_blocks(
            device.as_ref(),
            (entry_addr as usize * 8 + i) as u64,
            &mut inode_block[i * 512..(i + 1) * 512],
        )
        .expect("a raw read");
    }
    let size = u64::from_le_bytes([
        inode_block[16],
        inode_block[17],
        inode_block[18],
        inode_block[19],
        inode_block[20],
        inode_block[21],
        inode_block[22],
        inode_block[23],
    ]);
    assert_eq!(
        size, 30,
        "the inode block at {entry_addr} holds the size; data at sector {data_sector:?}"
    );

    let volume = remounted(&device);
    let node = volume
        .lookup("/hello.txt")
        .expect("the file, after remount");
    assert_eq!(node.size(), 30);
    let mut buffer = [0_u8; 64];
    let read = node.read(0, &mut buffer).expect("a read");
    assert_eq!(
        &buffer[..read],
        b"hello from the f2fs write path",
        "the bytes are the ones written, read back through a fresh open"
    );
}

/// The checkpoint copy the mount wins decides where the next one lands.
///
/// The copies sit one segment apart, and a mount that reads the wrong
/// address for copy 1 reads a zero version and takes copy 0 even when copy 1
/// is the newer fact -- this is the mistake the first reader made, reading
/// copy 1 at `cp_blkaddr + cp_payload + 1`, which on this geometry is inside
/// copy 0's own pack.  Three flushes put version four on copy 1; the next
/// mount has to take it and land its own on copy 0, which the device's two
/// versions then show.
#[test]
fn a_checkpoint_that_lands_second_wins_the_next_mount() {
    let device = formatted();
    {
        let volume = mounted(&device);
        volume.create_file("/first.txt").expect("a create"); // copy 1, ver 2
        volume.sync().expect("a flush"); // copy 0, ver 3
        volume.sync().expect("a flush"); // copy 1, ver 4
    }

    let volume = mounted(&device);
    volume.create_file("/second.txt").expect("a create"); // copy 0, ver 5

    let mut cp0 = [0_u8; 512];
    let mut cp1 = [0_u8; 512];
    block::BlockDevice::read_blocks(device.as_ref(), 512 * 8, &mut cp0).expect("a raw read");
    block::BlockDevice::read_blocks(device.as_ref(), 1024 * 8, &mut cp1).expect("a raw read");
    let ver = |raw: &[u8; 512]| {
        u64::from_le_bytes([
            raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
        ])
    };
    assert_eq!(
        (ver(&cp0), ver(&cp1)),
        (5, 4),
        "copy 1 won the mount, so the next checkpoint landed on copy 0"
    );
}

/// A write into a file's middle keeps the bytes around it: the
/// log-structured write copies the old block and overlays the written
/// range, and the inode's pointer moves to the fresh one.
#[test]
fn a_write_in_the_middle_keeps_the_bytes_around_it() {
    let device = formatted();
    {
        let volume = mounted(&device);
        let node = volume.create_file("/middle.txt").expect("a create");
        node.write(0, b"AAABBBCCC").expect("the first write");
        node.write(3, b"xy").expect("the overwrite");
        volume.sync().expect("a flush");
    }

    let volume = remounted(&device);
    let node = volume.lookup("/middle.txt").expect("the file");
    let mut buffer = [0_u8; 9];
    let read = node.read(0, &mut buffer).expect("a read");
    assert_eq!(
        &buffer[..read],
        b"AAAxyBCCC",
        "only the written bytes moved"
    );
}

/// Directories: created, listed, a file made inside one, and the listing
/// answers with the names the volume holds, after a remount.
#[test]
fn a_directory_holds_what_was_made_in_it() {
    let device = formatted();
    {
        let volume = mounted(&device);
        volume.create_dir("/notes").expect("a directory");
        let file = volume.create_file("/notes/todo.txt").expect("a create");
        file.write(0, b"buy milk").expect("a write");
        volume.sync().expect("a flush");
    }

    let volume = remounted(&device);
    let entry = volume.read_dir("/notes", 0).expect("the first entry");
    assert_eq!(entry.name, "todo.txt");
    assert_eq!(entry.kind, NodeKind::File);
    assert_eq!(entry.size, 8);
    assert!(volume.read_dir("/notes", 1).is_err(), "one entry, no more");

    let node = volume.lookup("/notes/todo.txt").expect("the file inside");
    let mut buffer = [0_u8; 8];
    let read = node.read(0, &mut buffer).expect("a read");
    assert_eq!(&buffer[..read], b"buy milk");
}

/// A rename moves the file, its bytes and nothing else.
#[test]
fn a_rename_moves_the_file_and_its_bytes() {
    let device = formatted();
    {
        let volume = mounted(&device);
        let node = volume.create_file("/draft.txt").expect("a create");
        node.write(0, b"final v2").expect("a write");
        volume.rename("/draft.txt", "/sent.txt").expect("a rename");
    }

    let volume = remounted(&device);
    assert!(volume.lookup("/draft.txt").is_err(), "the old name is gone");
    let node = volume.lookup("/sent.txt").expect("the new name");
    let mut buffer = [0_u8; 8];
    let read = node.read(0, &mut buffer).expect("a read");
    assert_eq!(&buffer[..read], b"final v2", "the bytes moved with it");
}

/// A removal takes the file and invalidates its blocks: the SIT's bits go
/// to zero, and the listing answers nothing for the name afterwards.
#[test]
fn a_removal_takes_the_file() {
    let device = formatted();
    {
        let volume = mounted(&device);
        let node = volume.create_file("/gone.txt").expect("a create");
        node.write(0, b"soon forgotten").expect("a write");
        volume.remove_path("/gone.txt").expect("a remove");
    }

    let volume = remounted(&device);
    assert!(volume.lookup("/gone.txt").is_err());
}

/// The same name twice is the create's own refusal.
#[test]
fn a_second_create_of_one_name_is_refused() {
    let device = formatted();
    let volume = mounted(&device);
    volume.create_file("/once.txt").expect("the first create");
    volume.sync().expect("a flush");
    assert!(
        matches!(
            volume.create_file("/once.txt"),
            Err(abi::Error::AlreadyExists)
        ),
        "the second create of one name is the create's own refusal"
    );
}

/// Symlinks resolve: a fast symlink to a file, walked through the link.
#[test]
fn a_symlink_resolves_to_its_target() {
    let device = formatted();
    {
        let volume = mounted(&device);
        let node = volume.create_file("/target.txt").expect("a create");
        node.write(0, b"behind the link").expect("a write");
        volume
            .create_symlink("/target.txt", "/link")
            .expect("a link");
    }

    let volume = remounted(&device);
    let node = volume.lookup("/link").expect("the link resolves");
    let mut buffer = [0_u8; 16];
    let read = node.read(0, &mut buffer).expect("a read through the link");
    assert_eq!(&buffer[..read], b"behind the link");
}

/// A device node answers the number it was made with.
#[test]
fn a_device_node_answers_its_number() {
    let device = formatted();
    let volume = mounted(&device);
    volume
        .create_device("/console", 4, 7)
        .expect("a device node");
    let node = volume.lookup("/console").expect("the node");
    assert_eq!(node.device_id().expect("a device number"), (4, 7));
}

/// A file truncated to a shorter length reads nothing past it, and its
/// blocks are invalidated, the one direction of `set_len` the
/// log-structured model takes without a garbage collector.
#[test]
fn a_truncated_file_reads_nothing_past_its_new_end() {
    let device = formatted();
    {
        let volume = mounted(&device);
        let node = volume.create_file("/cut.txt").expect("a create");
        node.write(0, b"all of this goes").expect("a write");
        node.set_len(4).expect("a truncation");
        volume.sync().expect("a flush");
    }

    let volume = remounted(&device);
    let node = volume.lookup("/cut.txt").expect("the file");
    assert_eq!(node.size(), 4);
    let mut buffer = [0_u8; 16];
    let read = node.read(0, &mut buffer).expect("a read");
    assert_eq!(&buffer[..read], b"all ", "and nothing past the new end");
}

/// Many small files: the NAT hands out distinct NIDs, every file reads
/// back its own bytes, and no file sees another's, the collision the
/// node-id scan exists to prevent.
#[test]
fn many_files_read_back_their_own_bytes() {
    let device = formatted();
    {
        let volume = mounted(&device);
        for index in 0..12u32 {
            let path = alloc::format!("/file{index}.txt");
            let node = volume.create_file(&path).expect("a create");
            let payload = alloc::format!("contents of file {index}");
            node.write(0, payload.as_bytes()).expect("a write");
        }
        volume.sync().expect("a flush");
    }

    let volume = remounted(&device);
    for index in 0..12u32 {
        let path = alloc::format!("/file{index}.txt");
        let node = volume.lookup(&path).expect("the file");
        let mut buffer = [0_u8; 32];
        let read = node.read(0, &mut buffer).expect("a read");
        let expected = alloc::format!("contents of file {index}");
        assert_eq!(&buffer[..read], expected.as_bytes(), "file {index} moved");
    }
}

/// Open a volume `mkfs.f2fs` made and read it.
///
/// The tests above format a volume with this module's own formatter and read
/// it back, which is a real round trip and the one a boot runs -- but both
/// sides are this tree's reading of the format.  `scripts/check-btrfs-image.sh`
/// exists because that shape once passed on a parser whose fixture omitted the
/// same field, and `scripts/check-exfat-image.sh` found nine defects behind a
/// green suite of exactly this shape.
///
/// This one mounts a volume `mkfs.f2fs` wrote and asks the driver what is in
/// it.  The volume has no file on it -- `mkfs.f2fs` cannot seed one, and
/// nothing in this tree writes f2fs from userspace -- so what is judged is the
/// layout: the superblock, the checkpoint pair one segment apart, the NAT, and
/// the root directory.  The dot entries themselves are checked against the
/// image's raw bytes, at offsets taken from the format's own definitions, not
/// through the driver: a listing answers the names a caller made and the
/// volume's convention filters the dots out, so an empty listing is the
/// *correct* answer for a childless root, and the judge's job is to prove it
/// is empty because the tool wrote only dots, not because the walk broke.
#[ignore = "needs a volume mkfs.f2fs wrote; scripts/check-f2fs-image.sh drives it"]
#[test]
fn a_volume_mkfs_f2fs_wrote_is_read() {
    let path = std::env::var("PROTOFIRE_F2FS_IMAGE").expect("the volume path");
    let image = std::fs::read(&path).expect("read the volume");
    let device = MemoryBlockDevice::new("mkfs-f2fs", image.clone(), false);
    let volume = F2fsVolume::open(device).expect("open a volume mkfs.f2fs wrote");

    // The root is a directory, and the NAT walks to it: mount, superblock,
    // checkpoint pair and NAT area all had to parse for the walk to land.
    let root = volume.lookup("/").expect("lookup the root");
    assert_eq!(root.kind(), NodeKind::Directory);

    // A childless root lists nothing: the dot entries are the format's own
    // bookkeeping and the listing does not answer them.
    assert!(
        volume.read_dir("/", 0).is_err(),
        "the root lists an entry the volume has no name for"
    );

    // A name the tool cannot have written is `NotFound`, which proves the
    // lookup walked the directory rather than answering the first entry.
    assert!(volume.lookup("/definitely-not-there").is_err());

    // The tool's own bytes, at offsets the kernel's f2fs_fs.h fixes and this
    // module's constants do not carry: the NAT area's address is superblock
    // word 84, the root's NAT entry is nine bytes at `nat_blkaddr + 3*9`
    // with the block address last, the node block's first data pointer is at
    // inode offset 360, and a dentry block's names sit in their own table
    // eight bytes per slot after the slot table's 2354 bytes.  The two dot
    // entries have to be there, in slots 0 and 1, or the empty listing above
    // would be a broken walk answering a broken volume.
    let word = |off: usize| {
        u32::from_le_bytes([image[off], image[off + 1], image[off + 2], image[off + 3]])
    };
    let block = 4096usize;
    let nat_blkaddr = word(1024 + 84) as usize;
    let nat_entry = nat_blkaddr * block + 3 * 9;
    let node_block = word(nat_entry + 5) as usize;
    let root_data_block = word(node_block * block + 360) as usize;
    let data = &image[root_data_block * block..(root_data_block + 1) * block];

    let bits = |index: usize| data[index / 8] >> (index % 8) & 1 == 1;
    assert!(
        bits(0) && bits(1),
        "the tool's dot entries are in slots 0 and 1"
    );
    for (slot, expected) in [(0usize, &b"."[..]), (1usize, &b".."[..])] {
        let name_at = 2384 + slot * 8;
        assert_eq!(
            &data[name_at..name_at + expected.len()],
            expected,
            "slot {slot}'s name is the tool's"
        );
        let at = 30 + slot * 11;
        let namelen = u16::from_le_bytes([data[at + 8], data[at + 9]]) as usize;
        assert_eq!(namelen, expected.len(), "slot {slot}'s name length");
    }
}

/// Write on a volume `mkfs.f2fs` made, and read the bytes back after a
/// remount.
///
/// The test above is the judge's read-only half: a volume the tool made,
/// mounted, and answered about.  This one is the write half, and it is the
/// one the tool's own checker can end: the driver creates a file, syncs, and
/// the script hands the result to `fsck.f2fs`, which walks the node blocks,
/// the NAT, the SIT and the checkpoint the way the kernel would.  What the
/// driver writes has to be a volume the format's own tool accepts, not one
/// this driver can read back -- reading its own writing is the round trip
/// the fixture tests already prove.
#[ignore = "needs a volume mkfs.f2fs wrote; scripts/check-f2fs-image.sh drives it"]
#[test]
fn a_volume_mkfs_f2fs_made_takes_a_write() {
    let path = std::env::var("PROTOFIRE_F2FS_WRITE_IMAGE").expect("the volume path");
    let out = std::env::var("PROTOFIRE_F2FS_WRITE_OUT").expect("where the result goes");
    let image = std::fs::read(&path).expect("read the volume");
    // The volume's own size, not the fixture's: the tool's volume is as
    // large as its superblock says, and a dump that stopped at the fixture's
    // block count handed the checker a truncated volume.
    let volume_sectors = image.len() / 512;
    let device = MemoryBlockDevice::new("mkfs-f2fs-write", image, false);
    let volume = F2fsVolume::open(device.clone()).expect("open a volume mkfs.f2fs wrote");

    {
        let node = volume.create_file("/hello.txt").expect("a create");
        let written = node
            .write(0, b"hello from the f2fs write path")
            .expect("a write");
        assert_eq!(written, 30);
        volume.sync().expect("a flush");
    }

    // A fresh open over the same device: new caches, the bytes on the
    // device, the round trip a boot runs after a sync.
    let remounted = F2fsVolume::open(device.clone()).expect("remount");
    let node = remounted
        .lookup("/hello.txt")
        .expect("the file, after remount");
    let mut buffer = [0u8; 64];
    let read = node.read(0, &mut buffer).expect("a read");
    assert_eq!(&buffer[..read], b"hello from the f2fs write path");

    // Leave the volume where the checker that owns the format will walk it.
    let sector = 512usize;
    let sectors = volume_sectors;
    let mut whole = alloc::vec![0u8; sectors * sector];
    for lba in 0..sectors as u64 {
        let at = lba as usize * sector;
        block::BlockDevice::read_blocks(device.as_ref(), lba, &mut whole[at..at + sector])
            .expect("read the written volume back");
    }
    std::fs::write(&out, &whole).expect("leave the volume for fsck.f2fs");
}
