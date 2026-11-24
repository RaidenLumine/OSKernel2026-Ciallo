# RFC 0019: Let Btrfs grow a chunk when a group fills

- **Status:** Proposed
- **Author(s):** Raiden Lumine <2557597107@qq.com>
- **Date:** 2026-11-24
- **Supersedes:** none

## Summary

Give the Btrfs driver a way to make a **new chunk** when the group an
allocation would use has no room, so that a full volume grows instead of
answering `NoSpace`.  This is the last item [RFC
0014](0014-let-btrfs-allocate-a-metadata-block.md) names as owed, and it is
what a driver needs before it can be told to write more than one chunk was
sized for.

## Motivation

RFC 0014's allocator is complete for the volume it was given: it reads the
free space tree, picks a block, and commits it.  What it cannot do is make
room.  `choose_metadata_block` walks the metadata groups' free ranges and
answers `Err(Error::NoSpace)` when none holds a `node_size` block
(`fs/src/btrfs/fs.rs`), and `plan_claim` has no branch that would give it a
new group to choose from.

On the volumes this tree builds that is invisible: RFC 0016's formatter sizes
each chunk to the volume, and the boot's volume holds one file.  It stops
being invisible the moment a program writes enough.  The measured ceiling is
the mixed chunk's metadata group: on a 64 MiB volume it is 6684672 bytes, and
every metadata block a write commits consumes 4096 of it and frees 4096
elsewhere, so the group's free space stays near constant until fragmentation
eats it.  A volume whose data outgrows its chunk is the case that answers
`NoSpace`, and it is a legitimate request, not a corrupt volume.

`docs/status.md` records the allocator as implemented and `docs/roadmap.md`
does not list this; the honest place for it is RFC 0014's "what stays owed",
which names it as "the third document this path needs".  This is that
document.

## Current state

Measured on a volume `mkfs.btrfs -b 256M` made, with `nodesize` 16384.

**A chunk is one `CHUNK_ITEM` in the chunk tree.**  Key
`(FIRST_CHUNK_TREE_OBJECTID = 256, CHUNK_ITEM = 228, logical_start)`; payload
is 80 bytes for one stripe and 112 for two, laid out as:

| offset | field |
|---|---|
| 0 | `length` (u64) |
| 8 | `owner` (u64), which is 2 on every chunk measured |
| 16 | `stripe_len` (u64), 65536 |
| 24 | `type` (u64): `DATA` 1, `SYSTEM` 2, `METADATA` 4, `DUP` 32, `RAID1` 64 |
| 32 | `io_align` (u32), 4096 |
| 36 | `io_width` (u32), 4096 |
| 40 | `sector_size` (u32), 4096 |
| 44 | `num_stripes` (u16) |
| 46 | `sub_stripes` (u16) |
| 48 | `num_stripes` × 32-byte `{devid: u64, offset: u64, dev_uuid: [u8; 16]}` |

Measured types on that volume: a `DATA|single` chunk, a `SYSTEM|DUP` chunk and
a `METADATA|DUP` chunk.  `DUP` means **two stripes on the same device**, and
that is why the device's own accounting is twice the logical size.

**A chunk is also one `DEV_EXTENT` in the device tree.**  Key
`(devid = 1, DEV_EXTENT = 204, physical_offset)`; payload 48 bytes: `chunk_tree`
8, `chunk_objectid` 8 (`256`), `chunk_offset` 8 (the chunk's logical start),
`length` 8, `chunk_tree_uuid` 16.  RFC 0016's formatter already writes these
(`fs/src/btrfs/format.rs`, `dev_tree_items`), so the shape is in the tree and
proven by `btrfs check`.

**A chunk is also one `BLOCK_GROUP_ITEM` in the extent tree.**  Key
`(start, BLOCK_GROUP_ITEM = 192, length)`; payload 24 bytes `{used: u64,
chunk_objectid: u64, flags: u64}`, where the flags are the same `DATA`/
`SYSTEM`/`METADATA` bits.  Measured: a group's key offset is the chunk's
**length**, while its `used` is the bytes of trees inside it, and the two mean
different things.

**A chunk is also one `FREE_SPACE_INFO` plus its extents.**  A new group's
free space is the whole chunk minus what the chunk tree's own node takes.
RFC 0014's writer already produces these for a fresh volume.

**The device's `bytes_used` is the sum of chunk spans, DUP counted twice.**
Measured exactly: a 256 MiB volume with a 16 MiB `SYSTEM|DUP` span, a 64 MiB
`METADATA|DUP` span and an 8 MiB `DATA|single` span answers
`dev_item.bytes_used = 92274688`, and `16 + 64 + 8 = 88` MiB is exactly that.
The superblock's own `bytes_used` is different and smaller: it counts the
trees, not the chunks.

**The superblock's `sys_chunk_array` is what a system chunk must also enter.**
It sits at offset 811 and is read before the chunk tree exists, because the
chunk tree cannot be found without it (`ChunkMap::bootstrap`,
`fs/src/btrfs/fs.rs`).  Measured entry: a 17-byte `btrfs_disk_key` whose
objectid is `256`, type `228` and offset the chunk's start, followed by the
same 48+32·N byte chunk payload.  One `SYSTEM|DUP` chunk is 129 bytes, and
the array's size is a u32 at offset 160.

**A commit moves four leaves today.**  `plan_write_transaction`
(`fs/src/btrfs/volume.rs`) moves the extent tree's leaf, the free space
tree's, the root tree's and the checksum tree's, releases the replaced
blocks, and writes the superblock last.  Every one of them is one leaf in
every volume this driver has met, and `commit_claim` refuses a tree whose
`root_level` is not zero rather than writing a second level.

**Nothing in the driver reads the device tree.**  `DEV_TREE_OBJECTID` appears
only in `format.rs`, where the formatter writes it.  A chunk allocation is the
first code that would have to **read** a device tree leaf and rewrite it, so
it is also the first that would meet a `root_level` other than zero there.

**The chunk tree has no `ROOT_ITEM`.**  Every other tree's root is found
through the root tree, but the chunk tree's is the superblock's own
`chunk_tree_root` field: measured, a volume's root tree holds `ROOT_ITEM`s for
trees 2, 4, 5, 7, 9, 10 and the data reloc tree, and **none for 3**.  The
implementation found this by asking `root_item(CHUNK_TREE_OBJECTID)` and
getting nothing, which is the kind of assumption a document is worth
correcting in rather than leaving for the next reader to trip on.

## Design

### The decision

**A chunk allocation is one transaction that moves six leaves and the
superblock, and it happens only when the allocation that needed room is a
metadata one.**  It is not a background policy: the driver allocates a chunk
when `choose_metadata_block` would answer `NoSpace`, and it answers that
allocation with a block in the new group.

That scope is narrower than Btrfs's own and it is stated rather than
apologised for.  Btrfs grows data chunks, metadata chunks and system chunks,
weighs them against each other, and runs a background rebalancer.  This tree
serves one driver on one device for one boot; what it needs is "the write
that was refused can now happen", not a balance policy.

### What a new chunk costs

Six structures, in the order a commit must write them so that the volume is
readable at every intermediate step:

1. **The chunk tree's leaf**, gaining one `CHUNK_ITEM`, moved to a new block
   in the **system group**.  Not merely "a chunk the old map covers", which is
   how an earlier draft stated it and why the first implementation failed: a
   reader bootstraps from `sys_chunk_array`, which names only the system chunk,
   and then follows the superblock's `chunk_root`.  A leaf anywhere else is an
   address that array cannot translate, and `btrfs check` reports `No mapping
   for <bytenr>`, `cannot read chunk root`, `cannot open file system`.  So this
   is "allocate a block from the system group", a narrower question than
   `choose_metadata_block` answers.
2. **The device tree's leaf**, gaining one `DEV_EXTENT` and bumping
   `DEV_STATS` if the RFC decides it must.  Same rule: its new block comes
   from the old map.
3. **The extent tree's leaf**, gaining the new `BLOCK_GROUP_ITEM` and the
   `METADATA_ITEM` for the chunk tree's new node and the device tree's.
4. **The free space tree's leaf**, gaining the new group's `FREE_SPACE_INFO`
   and one `FREE_SPACE_EXTENT`, plus the `METADATA_ITEM`s the other trees
   gained.
5. **The root tree's leaf**, gaining the moved `ROOT_ITEM`s for the trees
   whose roots moved.
6. **The superblock**, last, naming the new root tree position -- and, when
   the new chunk is a `SYSTEM` one, carrying the appended `sys_chunk_array`
   entry.

The first thing to settle in implementation is whether steps 1 and 2 can move
their own leaves at all, since both must come from the old map while the old
map is being replaced.  The measured volumes have room in the existing system
chunk for one more node, which is what makes the answer "yes, from the old
map" and not "a second level of bootstrapping".

### What the chunk looks like

The chunk this driver makes is **one metadata chunk, `single`, sized to fit
the allocation that needed it plus room for what comes after**.  `single` and
not `DUP` because a `DUP` stripe spends twice the device's bytes for
redundancy this tree's boot volumes do not have the room to be generous
with, and because RFC 0016's formatter already writes `single` for its mixed
chunk.  The size is a rounded-up multiple of the allocation, and the number
is measured against the device's free space rather than chosen.

A **system chunk** is not made.  The one a volume ships with is what
`sys_chunk_array` describes, and growing the chunk tree into a new system
chunk is the bootstrap problem above.  A volume whose system chunk cannot
hold one more node is `NoSpace` with that reason, which is a refusal a reader
can act on rather than a silent stop.

### What happens on failure

Half a chunk is worse than none, and this is the part a design has to state:
every structure above is written only after the whole transaction is planned,
and the superblock is written **last**.  A failure before the superblock
leaves a volume whose trees hold blocks no superblock names, which the next
allocation's free space tree will hand out again, and which `btrfs check`
reports as a reference mismatch rather than as corruption.  That is the same
guarantee every existing commit here makes, extended to three more leaves.

The new chunk's blocks come from the **device's** free space, and the
device's free space is not in any tree: it is `total_bytes` minus what the
`DEV_EXTENT` items already cover.  So the driver has to compute it by
collecting the device extents and finding a gap, which is the allocation
problem one level down and the reason this is a document.

### The interface

`BtrfsVolume` gains:

```rust
/// The device's largest free span, from the device tree's own extents.
pub fn device_free_span(&self) -> Result<u64>;

/// Plan and commit one new metadata chunk, answering the group it made.
pub fn allocate_chunk(&self, length: u64) -> Result<BlockGroup>;
```

and `write_node_verified`'s failure path gains one retry: a `NoSpace` from
`plan_write_transaction` calls `allocate_chunk` once and re-plans.  A second
`NoSpace` is a refusal, so a volume with no device room answers `NoSpace`
once rather than looping.

## Alternatives

- **Allocate a new chunk always, one per allocation.**  It loses on cost: six
  leaves and a superblock write per 4 KiB node is a write amplification this
  volume cannot afford, and `btrfs check` would find a volume of thousands of
  one-block chunks.
- **Make a `DUP` chunk, matching what `mkfs.btrfs` does.**  It loses on room:
  a 256 MiB volume's `mkfs.btrfs` chunks are `DUP` and spend 80 MiB of device
  for 40 MiB of logical space; the boot's volume is 1.5 MiB.  The decision is
  recorded here so a later document can argue it for a volume with room to
  spare.
- **Find device space by trusting `dev_item.bytes_used` and appending.**  It
  loses because `bytes_used` says how much is allocated, not where: a volume
  whose chunks were freed has holes, and appending past the highest extent
  would answer `NoSpace` with the device half empty.
- **Write a second level of tree instead of growing a chunk.**  It is the
  other way to make room, and it is the one RFC 0016's formatter refuses by
  sizing its volume so a tree is one leaf.  A volume that needs both is a
  volume past what this driver is for, and the refusal is named.
- **Do nothing and record `NoSpace` as the answer.**  It is honest and it is
  where the tree is.  It loses because RFC 0014 calls this "the third
  document this path needs", and a driver that can never grow is one whose
  write path has a ceiling the format does not have.

## Drawbacks

- **Six leaves where a write moved four.**  Every chunk allocation is a
  transaction twice the reach of every other one here, and the planning code
  that keeps it one generation is correspondingly larger.
- **The device tree is read for the first time.**  It is the one tree this
  driver writes through the formatter and has never read, so its
  `root_level`, its item order and its `DEV_STATS` are facts this document
  states from measurement and implementation will have to confirm against a
  volume it did not build.
- **A `single` chunk is less durable than the `DUP` one `mkfs.btrfs`
  makes.**  On a volume whose boot has no second device this is the trade,
  and it is stated rather than hidden.
- **The retry is a policy.**  `write` answering `NoSpace` once and then
  succeeding is two different latencies for the same call, and a caller that
  timed the first would see the chunk allocation.

## Compatibility and migration

No syscall, ABI or wire record changes: this is a filesystem's own metadata.
The census does not move.  A volume this driver grows stays one `btrfs` can
check and mount, which is the condition every write here already carries.

`docs/status.md`'s allocator paragraph gains the growth path, and
`docs/roadmap.md`'s Btrfs row does not move.  RFC 0014's "what stays owed"
loses its last item.

## How this is proven

**The host suite.**  A fixture whose metadata group has no range long enough
for a node, so the write that needs one must allocate a chunk:

- the write succeeds, and the volume's `block_groups` answers one more group;
- the new group's `FREE_SPACE_INFO` count and its ranges agree with
  `length - sum(free lengths) == used`, the rule every group already obeys;
- the device's `bytes_used` grows by the new chunk's span and no more;
- a second allocation in the same group does **not** make a second chunk, so
  the retry is once per exhaustion and not once per write;
- a volume with no device room answers `NoSpace` and changes nothing.

**The foreign judge.**  `scripts/check-btrfs-image.sh` gains a volume that is
filled until a chunk is allocated, and `btrfs check` walks the result.  A
chunk item whose `DEV_EXTENT` is missing, or a block group with no free space
entry, is what that check reports.

**The mutations.**  Omit the `DEV_EXTENT` and `btrfs check` names a device
extent nothing points at; write the chunk tree's new leaf **inside the new
chunk** and the volume cannot be read back at all, which is the bootstrap
constraint this document states; forget the `BLOCK_GROUP_ITEM` and the group
is one no free space entry belongs to.

**What is not claimed**: a boot that grows a chunk.  The boot's volume is
1.5 MiB and holds one file, so a boot line for this would be a boot that
writes megabytes to prove a path the host suite can prove exactly.  If the
chunk path gets a boot line it will be because something on a boot needed it,
and this document does not invent that need.

## Where this stands

**Partly implemented: the device tree is read, and nothing writes a chunk
yet.**  The steps below are in the tree; the transaction is not.

- **Reading the device tree.**  `BtrfsVolume::device_extents` walks the tree
  and answers each chunk's physical span, and `device_free_span` answers the
  largest span no extent covers.  This was the one tree the driver wrote
  through the formatter and had never read back, and it is what the design's
  "where does the new chunk's space come from" question needs.
- **The measurement the design leans on is confirmed against a real volume.**
  A 256 MiB volume `mkfs.btrfs` made has five spans whose lengths sum to
  **92274688**, which is exactly its `dev_item.bytes_used`; its largest gap
  starts at **105906176**, which is not past the last extent.  That second
  number is the one the design's refusal of "append past the highest extent"
  rests on.
- **Planning a chunk allocation.**  `plan_chunk_allocation` computes the four
  items a grown chunk records -- a `CHUNK_ITEM`, a `DEV_EXTENT`, a
  `BLOCK_GROUP_ITEM` and a `FREE_SPACE_INFO` with its range -- from the
  device's free span, without touching a device.  It is the same split this
  path's neighbours use: `plan_claim` decides and `commit_claim` writes, so the
  arithmetic is provable on a host.  Five tests state it: the four items'
  keys and payloads, the group arithmetic `length - sum(free lengths) == used`
  with `used` zero, a chunk that does not fit the device answering `NoSpace`,
  a chunk whose logical span overlaps one already there being refused, and a
  chunk smaller than a node being refused.
- **The chunk item builder is shared.**  `chunk_item_data` moved out of
  `format.rs` and into the fs layer, so a runtime allocation and the
  formatter's own chunk cannot drift apart; `CHUNK_OBJECTID` moved to `types`
  for the same reason.
- **The volume-level entry point exists.**  `BtrfsVolume::plan_chunk` reads the
  four leaves a chunk would edit -- the chunk tree through the superblock's
  `chunk_tree_root`, and the device, extent and free space trees through their
  `ROOT_ITEM`s -- plus the device tree's extents, and answers the plan.  A real
  volume's test asserts the chunk item and the device extent it answers, and
  that the planned device span overlaps no chunk the volume already has.
- **`write_superblock` carries the chunk root.**  The chunk tree is the one
  tree whose position lives in the superblock rather than a `ROOT_ITEM`, so a
  transaction that moves its leaf has to say where.  The writer takes
  `chunk_root` as an argument now, and `0` means "unchanged", which is what
  every caller that does not move the chunk tree passes.  `tree_has_root_item`
  states the exception in one place so a transaction that moves six leaves
  cannot move a `ROOT_ITEM` that does not exist.
- **A blocker that stopped the writing half, and three rules it taught.**
  `ChunkMap` used to be a plain field behind `&self`, which a grown chunk could
  not be added to; it is behind a lock now and `NodeReader` holds a snapshot, so
  that part is done and tested.  The writing half itself was attempted and
  **reverted**, and what it found is worth more than the code was:

  1. **A chunk tree's new leaf must be in the system group**, not merely in a
     chunk the old map covers.  A reader bootstraps from `sys_chunk_array`,
     which names only the system chunk, and then follows `chunk_root`; a leaf
     in a metadata chunk makes `btrfs check` answer `No mapping for <bytenr>`,
     `cannot read chunk root`, `cannot open file system`.
  2. **The first megabyte of a device is not free.**  A gap search that began
     at byte 0 chose physical 0, and `btrfs check` answered `dev extent devid 1
     physical offset 0 len 1048576 is beyond device boundary 0`.  The
     superblock at 64 KiB and its mirror at 64 MiB live there.
  3. **A new chunk's logical address has to follow the chunks already present**,
     because `btrfs check` derives what it can address from those spans.

  4. **A chunk stripe's `dev_uuid` is the device's uuid, not the chunk tree's.**
     The planner passed `fields.chunk_tree_uuid`, so the new chunk named its
     stripe with the wrong uuid, and `btrfs check` matched no device for it:
     `device 1 is missing`, then `dev extent ... beyond device boundary 0`, then
     it stopped before checking anything.  This was found by patching the field
     in a produced image and re-running the judge: the two messages vanished
     and the check reached the extent tree.  The uuid is the superblock's
     `dev_item.uuid`, 66 bytes into the device item.

  Even with all four corrected the transaction did not produce a volume
  `btrfs check` accepts: with the uuid fixed the judge reports ref and backref
  mismatches for the leaves the transaction moved -- `ref mismatch`, `has no
  backref item in extent tree`, `owning root ... has no tree block found` --
  so the extent tree's bookkeeping for six moved leaves is the remaining work,
  not the chunk's own items.  Every structure that was
  inspected was right -- the chunk tree's five items, its `DEV_ITEM`, its
  checksum, the superblock's `chunk_root` and generations, the device tree's
  six `DEV_EXTENT`s, and `sys_chunk_array` byte for byte -- so the next attempt
  should start from that state rather than from the beginning.  The code was
  removed rather than left in the tree: a function no caller exercises is a
  claim nothing checks.
- **A claim keeps its per-group accounting straight.**  `plan_claim` used to
  take one `group_start` for the whole transaction: every block it chose was
  counted in that group, and every block it released was returned to it.  That
  is right for a claim or a write, which move leaves inside one group, and
  wrong for a transaction whose leaves span two -- the chunk tree's in the
  system group and the rest in the metadata group.  Each block's group is
  found from its own address now, for the claim, the release and the `used`
  count alike, and `a_claim_over_two_groups_puts_each_block_in_its_own` states
  it.  `choose_block` takes the group type as an argument for the same reason,
  because the chunk tree's new leaf has to come from a system group.
- **What is not done, and what that costs.**  **Nothing writes these items
  yet.**  No leaf is moved, the superblock's `chunk_root` is not advanced, and
  `btrfs check` has never seen a volume this driver grew.  The planning half
  being proven means the items are right by the format's own arithmetic as
  this tree reads it, and **not** that a volume carrying them is valid: the
  distinction is the one `check-btrfs-image.sh` exists for, and it applies here
  until the writing half hands it a grown volume.  `choose_metadata_block`
  still answers `NoSpace`.

The five host tests state the gap arithmetic a real volume cannot show: a hole
between two chunks, the tail past the last, the largest winning over the
first, a device covered end to end, and an overlapping extent that must not
underflow into a gap of nearly `u64::MAX`.  `a_device_s_extents_sum_to_its_used`
is the real-volume half and runs inside `scripts/check-btrfs-image.sh`.

## Unresolved questions

- **Whether a `single` chunk should be the only shape.**  This document makes
  `single` chunks and says why.  A second device, or a volume with room for
  `DUP`, would want the choice revisited, and nothing in this tree has either.
- **What `DEV_STATS` should say.**  Measured as 40 bytes of counters, all
  zero on a fresh volume, with no writer in this tree.  Whether a new chunk
  must touch it is a question implementation answers by writing one and
  handing the volume to `btrfs check`.
- **The chunk's size.**  This document says "a rounded-up multiple of the
  allocation, measured against the device's free space" and does not give a
  number.  Btrfs has a target size per chunk type; picking one here without a
  volume that needs it would be the kind of guess RFC 0014's own history
  keeps costing.
- **Whether the system chunk can ever grow.**  This document refuses it by
  naming the bootstrap problem.  A volume whose system chunk fills is
  `NoSpace` with that reason, and the day a volume does that is the day the
  problem is worth solving.
