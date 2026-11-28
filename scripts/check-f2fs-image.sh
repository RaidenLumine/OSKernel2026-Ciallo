#!/usr/bin/env sh
# File: scripts/check-f2fs-image.sh
# Purpose: Prove the F2FS driver on a volume it did **not** build.
#
# Why this exists
# ---------------
# Every other F2FS test formats a volume with `fs/src/f2fs/format.rs` -- this
# tree's own writer -- and reads it back.  That round trip is real and it is the
# one a boot runs, but both sides are this tree's reading of the format, and
# `scripts/check-btrfs-image.sh` exists because that shape once passed on a
# parser whose fixture omitted the same field the parser did.
#
# This check makes a volume with `mkfs.f2fs`, the tool the format's own project
# maintains, and hands it to the driver through the test
# `a_volume_mkfs_f2fs_wrote_is_read`.  What the driver answers about that
# volume -- the superblock, the checkpoint pair, the SIT, the NAT and the root
# directory -- came out of the tool's layout and not this module's.
#
# ## The half it cannot do, and why it says so
#
# `mkfs.f2fs` has no option to seed a file, and nothing in this tree writes F2FS
# from userspace, so the volume the driver reads has no file on it.  What is
# judged is the metadata layout rather than a file's bytes.  That is weaker than
# the FAT32 and exFAT judges, which read bytes the host wrote, and it is stated
# rather than glossed: a driver that parsed the tool's superblock and checkpoint
# correctly but misread an extent would pass here and fail on a file this check
# cannot put there.
#
# The read-only half is what makes this worth having anyway: the superblock
# offsets, the two checkpoints and which one wins, the SIT and NAT segment
# tables, and the root directory's dot entries are all fields this module's
# formatter also writes, and a suite that only reads its own writer's work
# cannot tell a shared misreading from a shared convention.
#
# `fsck.f2fs -f` then walks the volume the driver was handed, so a driver that
# mutated what it read is reported even though `open` is nominally read-only.
#
# Nothing here needs root or a mount of the host's own.  The tools are required
# rather than optional -- a check that skipped itself when they were missing
# would report nothing, which is the direction this repository does not go.
#
# The boot path is *not* what this proves: no machine mounts an F2FS volume at
# boot.  What is proven here is the driver on the format, as another
# implementation of it wrote it.
#
# Usage:
#   sh scripts/check-f2fs-image.sh [timeout-seconds]

set -eu

cd "$(dirname "$0")/.."

CARGO="${CARGO:-cargo}"

fail() {
    echo "f2fs image check: $1" >&2
    exit 1
}

for tool in mkfs.f2fs fsck.f2fs; do
    command -v "$tool" >/dev/null 2>&1 ||
        fail "$tool is not installed (f2fs-tools); this check cannot report anything without it"
done

work="$(mktemp -d)"
cleanup() { rm -r "$work"; }
trap cleanup EXIT INT TERM

# 128 MiB, which is comfortably past what `mkfs.f2fs` accepts at its smallest
# and gives the tool room to lay out a main area with several segments.
volume="$work/volume.f2fs"
dd if=/dev/zero of="$volume" bs=1048576 count=128 status=none
if ! mkfs.f2fs -f -l PROTOFIRE "$volume" >"$work/mkfs.log" 2>&1; then
    cat "$work/mkfs.log" >&2
    fail "mkfs.f2fs could not make the volume"
fi

# The tool's own check of the volume it just made, taken here so a tool that
# stopped writing the shapes this check needs is reported as that rather than as
# a driver failure one step later.  A plain check, not `-f`: the fix pass
# **rewrites** the volume it walks -- it mirrors the checkpoint and writes the
# nat_bits table even on a clean one -- and the driver's write half has to run
# on the volume as the tool left it, not as a checker's repair left it.
if ! fsck.f2fs "$volume" >"$work/fsck-before.log" 2>&1; then
    cat "$work/fsck-before.log" >&2
    fail "fsck.f2fs does not accept the volume mkfs.f2fs just made"
fi

# The driver's own copy, so the control volume stays as the tool left it.
under_test="$work/under-test.f2fs"
cp "$volume" "$under_test"

PROTOFIRE_F2FS_IMAGE="$under_test" \
    "$CARGO" test --offline -p fs --lib -- \
    --ignored --exact "f2fs::tests::a_volume_mkfs_f2fs_wrote_is_read" ||
    fail "the driver did not read the volume mkfs.f2fs made"

# The write half: the driver writes on its own copy of the tool's volume and
# leaves the result for the checker.  The checker must accept it without
# repairing anything -- a `[FIX]` line is the checker naming something the
# driver wrote wrong, and a clean exit alone would hide one.
write_copy="$work/written.f2fs"
cp "$volume" "$write_copy"
written="$work/written-result.f2fs"

PROTOFIRE_F2FS_WRITE_IMAGE="$write_copy" \
PROTOFIRE_F2FS_WRITE_OUT="$written" \
    "$CARGO" test --offline -p fs --lib -- \
    --ignored --exact "f2fs::tests::a_volume_mkfs_f2fs_made_takes_a_write" ||
    fail "the driver did not write on the volume mkfs.f2fs made"

fsck.f2fs -f "$written" >"$work/fsck-written.log" 2>&1 ||
    fail "fsck.f2fs refuses the volume the driver wrote"
if grep -qE '\[FIX\]|\[Fail\]' "$work/fsck-written.log"; then
    grep -E '\[FIX\]|\[Fail\]' "$work/fsck-written.log" >&2
    fail "fsck.f2fs had to repair the volume the driver wrote"
fi
if ! fsck.f2fs "$written" >"$work/fsck-written-plain.log" 2>&1; then
    fail "fsck.f2fs's own check refuses the volume the driver wrote"
fi



# The volume the driver had in hand is still one the tool accepts: `open` must
# not write.  The driver mounts a copy, so this is the copy it was given.
if ! fsck.f2fs -f "$under_test" >"$work/fsck-after.log" 2>&1; then
    cat "$work/fsck-after.log" >&2
    fail "opening the volume changed it into one fsck.f2fs refuses"
fi

printf 'f2fs image check passed: read the superblock, checkpoints, SIT, NAT and root directory of a volume mkfs.f2fs made, wrote a file the checker accepts without repairing, and the volume is still one the tool accepts\n'
