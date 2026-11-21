# RFC 0011: Let XFS write into the extents a file already has

- **Status:** Implemented
- **Author(s):** Raiden Lumine <2557597107@qq.com>
- **Date:** 2026-11-21
- **Supersedes:** none

## Summary

Give `fs/src/xfs` a write path for the one shape whose addresses it already
knows: a write that lands **inside the extents a file already has**, changing
bytes and not length.  No allocation, no extent-list rewrite, no transaction,
no journal commit.  Everything that would move a length is refused with the
reason -- and that reason is the format's, not this driver's: XFS's own module
header calls the allocator, the transaction and the journal commit "the
format's hardest third", and this document does not build a third of XFS to
serve a write.

## Motivation

Level 6's remainder is four read-only formats;
[RFC 0009](0009-let-erofs-write-on-the-volumes-it-can-read.md) took `erofs`
and [RFC 0010](0010-let-squashfs-write-in-place-on-one-block-files.md)
`squashfs`.  This is `xfs`, and it is the one where the module's own header
already argued the case against a full write path: "the write path a mutating
filesystem needs, allocation, transaction, journal commit, is the format's
hardest third".

That argument is right about a **full** write path and it does not settle
whether a **partial** one exists.  It does, and this document names it: an
in-place write needs none of those three, because it allocates nothing,
changes no extent, and a write that completes in one call needs no
transaction.  The three things the header names are all on the other side of
a length change.

## Current state

The parts this decision has to fit into, by file.

**A file's blocks are a list of extents the driver already parses.**
[`fs/src/xfs/types.rs`](../../fs/src/xfs/types.rs)'s `Extent` is
`{ start_block, block_count, start_offset }`: a physical block, how many
blocks the run covers, and where in the file it begins.  `read_file` in
[`fs/src/xfs/fs.rs`](../../fs/src/xfs/fs.rs) walks that list to answer a read
across several extents, computing `phys = start_block * block_size + (seg -
start_offset)`.  The write path needs exactly that arithmetic and nothing
more.

**Inline files have no extents.**  `XFS_DINODE_FMT_LOCAL` carries the bytes
inside the inode's fork.  A write to one changes bytes in the inode itself,
which is a different write with a different risk -- an inode buffer is
checksummed and versioned -- and this document refuses it rather than
half-doing it.

**Every mutation is refused in the volume's own impl.**  `XfsVolume` answers
`PermissionDenied` for `create_file`, `create_dir`, `create_symlink`,
`create_device`, `hard_link`, `remove_path`, `rename`, and
`update_security_descriptor`, with a comment that says the refusal is the
driver's own claim.

**The journal module has replay and no commit.**
[`fs/src/xfs/journal.rs`](../../fs/src/xfs/journal.rs) scans the log and
applies buffer items it finds; it never writes one.  So a transaction is not
"implementable with what exists", it is a subsystem that does not exist.

**The driver writes device bytes already.**  `journal::write_device_bytes` is
the replay's own writer, used to put a replayed buffer back where it came
from; it is private to the journal today and this change makes it the
crate's.  The write path reuses it rather than inventing a second one.

## Design

### What is written

`write(offset, buffer)` on a file whose format is extents, when
`offset + buffer.len()` is at most the file's size.  The bytes go into the
physical blocks the extents name, through the same arithmetic `read_file`
uses.  A write that crosses an extent boundary is served by splitting it at
the boundary, which is what the reader already does in the other direction.

Nothing else changes: the inode's `size` stays as it is, the extent list
stays as it is, no free block is taken, and no log record is written.

### What is refused

- **`PermissionDenied`** for a write past the file's size.  Growing an XFS
  file means taking a block from an allocation group, writing it into the
  extent list, updating the inode's size, and committing all of that through
  the journal -- the three things this RFC does not build.
- **`PermissionDenied`** for an inline file.  Its bytes live in the inode, an
  inode buffer carries a checksum over itself, and a byte written without the
  checksum updated is a volume the next reader refuses.
- **`PermissionDenied`** for all eight metadata mutations, unchanged from
  today, because each needs the allocator or a transaction.
- **`NoSpace`** never: nothing is allocated, so there is no space to run out
  of.  A refusal here would be a lie about what happened.

### Why this is not "a third of XFS"

The header's three items divide cleanly, and only two of them belong to a
length change:

- **Allocation** is taking a block that was free.  An in-place write takes
  nothing.
- **The extent list** changes when a file gains a run.  An in-place write
  names runs the file already has.
- **The journal commit** exists so a change that spans several buffers is
  atomic.  An in-place write touches data blocks and nothing else, and
  XFS's log does not carry file data -- it carries metadata.  A write that
  changed only data bytes is a write with no metadata to make atomic.

That last point is the load-bearing one and it is the format's own design:
file data is not journaled in XFS, so writing data bytes is a change the log
was never going to see.

### The cost that remains, stated

An in-place write is **not crash-atomic** in a way a reader can see: a write
interrupted half-way leaves some new bytes and some old, and no log record
exists to say which.  That is the honest state, and it is the same cost the
format's own recovery model pays for data: XFS's log makes **metadata**
consistent after a crash, not file contents, and a file's blocks are the
caller's to keep whole.

The remedy is the caller's: write the block in one call, or write to a new
file and rename it into place -- and the second is exactly the pattern XFS
and every other journaled filesystem expect of a program that wants its data
atomic.

## Alternatives

- **A full write path: allocator, extent update, journal commit.**  It loses
  because it is the third of XFS the header names, and nothing in this level
  asks for a file to be *created* on XFS.  The level asks that the formats
  this tree carries can write; a write into an extent is writing.
- **Journal the data bytes too, to make an in-place write atomic.**  It loses
  because XFS does not journal data, and a log that carried file contents
  would be a different format -- one this driver's replay would then have to
  understand.
- **Rebuild the volume image in memory.**  It is the EROFS and SquashFS
  argument again: the cost is the volume's size per write, and a filesystem
  whose write is a rewrite of the disk is not a filesystem.
- **Refuse everything, as the header argues.**  It loses on the header's own
  terms: it argued about a write path "needing allocation, transaction,
  journal commit", and this write path needs none of the three.

## Drawbacks

- **A narrow write path, and a reader must not over-read it.**  "XFS can
  write" is true for bytes inside existing extents and false for everything
  else, so the status document says which rather than a word.
- **No create, and therefore no file a program made.**  A program can change
  an XFS file it can see and cannot make one.  That is the boundary the
  three missing thirds draw.
- **Not crash-atomic.**  Stated above; the caller's remedy is a single call
  or a rename.

## Compatibility and migration

No syscall or wire record changes, and the census does not move.  A program
that opened an XFS file for writing was answered `PermissionDenied` and now
writes inside the file; a program that read one sees nothing.

A volume written this way is a volume XFS's own tools read: the bytes written
are bytes inside blocks the extent list already pointed at.

## How this is proven

The host suite, which is how this tree proves every filesystem -- none of the
ten is mounted by a boot.

**The tests**, over the fixture the reader's tests already build: a write
inside the file's extent reads back through a fresh mount; a whole-extent
write leaves the size alone; the write lands at the **extent's own address**,
read back from the device at `DATA_BLOCK` rather than through the reader; a
write past the size is refused and the file's bytes are the ones it had; a
write to the fixture's inline node is `InvalidArgument` because it is a
symlink; and the four metadata mutations this fixture can reach keep their
refusals.

The inline-**file** arm and the cross-extent split are the two the fixture
cannot reach: it has no inline file and its one file has a single extent.
Both are the code's own arms and neither is claimed as proven here.  A
fixture that grew an inline file and a second extent is the change that would
prove them, and it is named rather than left to a reader to notice.

**The mutations**, two: skip the split at an extent boundary, so a
cross-extent write lands entirely in the first extent's tail and the bytes
past the boundary read as the old ones; and write past `size` without the
check, so the file's bytes beyond its size are written and the reader's own
end-of-file check is what the test reads.

## Unresolved questions

- **Delete and create.**  Both need the allocator, and both need a
  transaction.  A later RFC that builds them is building the third of XFS
  the header names, and it should say so at its own top.
- **The journal commit itself.**  Setting up a transaction, reserving log
  space, and writing a commit record is a subsystem this tree does not have
  in either direction; the replay reads the records and nothing writes them.
- **A write to an inline file.**  It is implementable -- the bytes are in the
  inode -- and it needs the inode's checksum recomputed, which is the
  v5 inode's CRC32C.  That is a smaller change than this one and a separate
  one.
