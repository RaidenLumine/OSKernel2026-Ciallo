# RFC 0012: Let Btrfs write into a file's existing, uncompressed extent

- **Status:** Implemented
- **Author(s):** Raiden Lumine <2557597107@qq.com>
- **Date:** 2026-11-21
- **Supersedes:** none

## Summary

Give `fs/src/btrfs` a write path for the one shape whose address **and** whose
checksum story this driver can state: a write inside a file's existing,
uncompressed, extent-mapped run, where the driver translates the address
through the chunk map and writes the bytes.

It does **not** update the data checksums, and that is the load-bearing
limitation this document is written to state plainly: the driver does not
know where the checksum tree is, because its reader verifies B-tree nodes and
never verifies file data.  A volume written this way is one this driver reads
and one Btrfs's own tools would report a checksum error on.  That is why the
path is refused by default and served only when the caller says it accepts
that -- see the decision below.

## Motivation

Level 6's remainder is four read-only formats, and three have landed:
[RFC 0009](0009-let-erofs-write-on-the-volumes-it-can-read.md) `erofs`,
[RFC 0010](0010-let-squashfs-write-in-place-on-one-block-files.md) `squashfs`,
[RFC 0011](0011-let-xfs-write-into-the-extents-a-file-already-has.md) `xfs`.
This is the fourth, and its module header is the most cautious of the four:
"the write path is the last of the ten, a copy-on-write tree is a project of
its own, and this driver is the reader the roadmap ordered before it."

That caution is right, and it is right about a **full** write path: a COW
tree update is a project, and the checksum tree is half of it.  But the same
question the previous three RFCs asked applies: does a **partial** write path
exist that the driver can honestly serve?  For Btrfs the answer is narrower
than for the other three, and the narrowness is the format's, not this
driver's:

- The **address** is reachable: `ExtentData` carries `disk_bytenr`, the
  extent's logical address, and `read_file` already translates it through the
  chunk map to a physical device offset.
- The **checksum** is not: Btrfs checksums every data block, and the checksum
  lives in a `KEY_EXTENT_CSUM` item in a tree this driver's reader never
  looks at.  It verifies B-tree **nodes** with CRC32C and never verifies file
  data.

So a write into an existing extent produces bytes that this reader returns and
that Btrfs's own tools reject.  That is not a detail to bury; it is the
decision this document has to make, and it makes it below.

## Current state

The parts this decision has to fit into, by file.

**The extent names a logical address, and the chunk map translates it.**
[`fs/src/btrfs/types.rs`](../../fs/src/btrfs/types.rs)'s `ExtentData` is
`{ extent_type, compression, ram_bytes, disk_bytenr, disk_num_bytes,
num_bytes, offset }`, and `read_file` in
[`fs/src/btrfs/fs.rs`](../../fs/src/btrfs/fs.rs) computes
`ext_logical = disk_bytenr + (seg_start - offset)`, then
`chunk_map.translate(ext_logical) -> (dev_index, physical)`.  The write path
needs exactly that arithmetic.

**Only uncompressed extents are simple to write.**  A compressed extent
(`compression != 0`) is a blob the driver decompresses; writing into one would
need the compressor **and** a checksum over the recompressed blob.  This
document refuses them.

**The reader verifies nodes, not data.**  `read_node` checks a CRC32C over
each B-tree node with the checksum field zeroed.  `read_file` performs no
checksum at all: it copies from the device.  `KEY_EXTENT_CSUM` does not
appear anywhere in the driver, so the tree that holds data checksums is not
addressed by this code.

**Every mutation is refused in the volume's own impl.**
[`fs/src/btrfs/volume.rs`](../../fs/src/btrfs/volume.rs) refuses creates,
removals, renames and writes, as the read-only driver it is.

**Btrfs is copy-on-write, and that is why a checksum fix is not small.**  A
data block's checksum is not stored beside the block: it is an item in the
checksum tree, found by the block's logical address.  Writing a checksum means
locating the tree, locating the leaf for that address, and rewriting the leaf
-- a COW update, which is the project the header names.

## Design

### The decision: served only where the caller accepts the checksum gap

The write path is **off by default and on only for a caller that says so**.
That is the one honest way to serve it: a silent write that Btrfs's own tools
would reject is a volume that lied, and a write that is refused outright is
the state the tree is in today.

Two shapes could carry "the caller says so":

- A new `FileSystem` method, `write_unverified(offset, buffer)`, whose name
  states the cost.  It is additive, it names the gap in the call, and no
  existing program reaches it by accident.
- A flag on `write` itself.  It loses because `write` is the common path and
  every program that calls it would silently opt in.

So: **`write` stood aside** and a separate method served the write with its
caveat in its name.  A caller that wanted it wrote `write_unverified`, and a
reader of that call saw why.  Measured against the alternative: a flag on
`write` is the common path, and every program that calls it would silently opt
in.

`write` serves that path itself now, because [RFC
0015](0015-let-a-btrfs-write-answer-through-write.md) removed the
`PermissionDenied` this document's separation protected: the caveat the name
carried is gone once the checksums are kept, so the narrow name is no longer
the honest one.  What this document refused still is refused, by the list
below.

### What is written

`write_unverified(offset, buffer)` on a file whose extent is
`extent_type == 1` (regular), `compression == 0`, and where
`offset + buffer.len()` is at most the file's size.  The bytes go to the
physical address the chunk map gives for `disk_bytenr + (offset -
extent.offset)`, split at extent boundaries.

### What is refused

- **`PermissionDenied`** for a compressed extent: writing one needs a
  compressor and a checksum over its output.
- **`PermissionDenied`** for an inline extent (`extent_type == 0`): its bytes
  live in the tree node, which is checksummed as a node -- a write would have
  to rewrite the leaf and recompute its node checksum, which is a COW tree
  update.
- **`PermissionDenied`** for a prealloc extent (`extent_type == 2`): the
  blocks exist but the file does not name them as data.
- **`PermissionDenied`** for a write past the size: growth is an allocation
  and a tree update.
- **`PermissionDenied`** for every metadata mutation, unchanged.

### Why the checksum gap is stated and not papered over

A write that leaves a stale checksum is a write with a **known defect** that
the caller has accepted.  The tree's rule is that a claim no gate exercises is
"implemented", not "verified"; the same rule applied to a defect is that a
defect stated is one a reader can decide about, and one hidden is a defect a
reader discovers later on a volume that failed a scrub.

The size of the fix is what makes stating it the right answer rather than
doing it: the checksum tree is a COW update, and a COW update is the project
the module header names.  This RFC refuses to pretend the project is a
paragraph.

## Alternatives

- **Update the checksum tree too, and serve `write`.**  It loses because it is
  the COW project: locate the checksum tree by its root, find the leaf that
  holds the address's checksums, rewrite the leaf with a new generation, fix
  every parent up to the root, and update the superblock's tree roots.  That
  is a document of its own, and it is the one the header already named.
- **Write the checksum in place, into the existing leaf.**  It loses because
  Btrfs's nodes are copy-on-write and checksummed as nodes: changing a leaf in
  place makes every ancestor's bytenr stale and the node's own checksum wrong.
  An in-place leaf write is a corrupt tree, which is worse than a stale data
  checksum.
- **Serve `write` and disclose the gap in the file header.**  It loses
  because a program that calls `write` did not read the file header; the
  disclosure has to be at the call.
- **Refuse everything, as the header argues.**  It loses narrowly: the header
  argued about a COW write path, and the address arithmetic for an in-place
  data write is already in the reader.

## Drawbacks

- **A write that Btrfs's own tools reject.**  This is the cost, and it is why
  the call is named for it.  A volume written this way passes this driver's
  reads and fails a scrub.  A reader who needs a volume `btrfs check` accepts
  does not have one.
- **One more `FileSystem` method.**  It is a permanent shape with one
  implementation, and the alternative -- a flag on `write` -- is worse because
  it makes the gap invisible.
- **The narrowest of the four write paths.**  EROFS writes whole volumes,
  SquashFS one block, XFS extents; Btrfs writes an uncompressed extent and
  leaves a stale checksum.  The four RFCs are not equal, and this one is the
  smallest for the format's own reason.

## Compatibility and migration

`write` on a Btrfs file still answers `PermissionDenied`, so every existing
program sees exactly what it saw.  `write_unverified` is a new method; no
syscall reaches it, because the VFS's write path calls `write`.  Reaching it
from ring 3 would need a syscall, and that is a decision this document does
not make: the method exists for the host suite and for a later ABI that names
the gap.

The census does not move.

## How this is proven

The host suite, which is how this tree proves every filesystem.

**The tests**: a write inside an uncompressed extent reads back through a
fresh mount, and a `write` on the same file still answers `PermissionDenied`
-- the two together are the contract, since the served call and the refusal
are one decision.  Six tests carry it: the refusal, the write and its
remount, the compressed refusal, a past-the-size refusal, a directory, and
the metadata mutations.  A compressed extent, an inline extent, and a write past the
size are refused.  The write lands at the chunk map's physical address, read
back from the device rather than through the reader.

**The mutation**: serve `write` as well as `write_unverified`, so the
refusal's test fails; and skip the compression check, so a compressed extent
takes bytes the reader would then fail to decompress.

**What is not proven, named**: the stale checksum.  No test here reads the
checksum tree, because the driver cannot.  The gap is the format's and the
document states it; a test that "proved" it would be a test comparing against
a tree this code cannot parse.

## Unresolved questions

- **The checksum tree.**  It is the COW project.  A later RFC that builds it
  makes `write` servable and retires `write_unverified`.
  [RFC 0013](0013-let-btrfs-update-the-checksum-tree.md) is that later
  document, and its measurement found that the project starts one level
  earlier than this paragraph assumed: a COW update needs a bytenr no tree
  names, so an allocator over the extent tree comes before the checksum tree.
  **The condition this question names has been met**: the checksum update, the
  allocator and the four-leaf transaction are in the tree, and
  `btrfs check` accepts the volume a served write leaves.  Serving `write`
  itself was [RFC 0015](0015-let-a-btrfs-write-answer-through-write.md), and
  it is **implemented**: `write` serves an existing uncompressed extent and
  keeps the data checksums current, while `write_unverified` stays as the
  narrow call this document named, with the same signature and the same cost.
- **Compression on write.**  It needs a compressor and the checksum tree
  both, so it comes after the checksum tree and not before.
- **A syscall that names the gap.**  If a program should reach
  `write_unverified`, the ABI would need a call whose name carries the cost,
  and that is an ABI decision for 1.0 rather than a filesystem's.
