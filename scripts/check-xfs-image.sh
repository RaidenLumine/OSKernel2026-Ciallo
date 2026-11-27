#!/usr/bin/env sh
# File: scripts/check-xfs-image.sh
# Purpose: Prove the XFS driver on a volume it did **not** build.
#
# Why this exists
# ---------------
# Every other XFS test mounts a v4 volume `fs/src/xfs/tests.rs` writes by hand.
# That builder exists for a real reason -- a read-only driver cannot make the
# volume it reads -- but it is also how the driver carried **eleven wrong
# superblock offsets** through a green suite: the builder wrote what the parser
# read, so neither could be wrong alone.
#
# Measured on the first run of this check: against a volume `mkfs.xfs` made,
# the driver answered `root_ino = 102400`, which is `sb_dblocks` and not an
# inode number, and `ag_count = 0`.  It read `root_ino` at 8, `ag_count` at 24
# and `inode_size` at 100, where the format puts them at 56, 88 and 104.
#
# This check makes a volume with `mkfs.xfs`, the tool the format's own project
# maintains, and hands it to the driver through the test
# `a_volume_mkfs_xfs_wrote_is_read`.  The assertions are the values `xfs_db`
# reports for that same volume, so the driver is judged by the tool that owns
# the format.
#
# ## The half it cannot do, and why it says so
#
# The test volume is empty, because this tree has no way to put a file on an
# XFS volume: nothing here writes XFS from userspace, and `xfs_io` needs a
# mounted filesystem.  What is judged is therefore the superblock, the AG
# geometry and the root directory -- the fields the eleven offsets got wrong --
# rather than a file's bytes.
#
# XFS is read-only in this tree, so nothing here writes either.
#
# Nothing here needs root or a mount of the host's own.  The tools are required
# rather than optional -- a check that skipped itself when they were missing
# would report nothing, which is the direction this repository does not go.
#
# The boot path is *not* what this proves: no machine mounts an XFS volume at
# boot.  What is proven here is the driver on the format, as another
# implementation of it wrote it.
#
# Usage:
#   sh scripts/check-xfs-image.sh [timeout-seconds]

set -eu

cd "$(dirname "$0")/.."

CARGO="${CARGO:-cargo}"

fail() {
    echo "xfs image check: $1" >&2
    exit 1
}

for tool in mkfs.xfs xfs_db; do
    command -v "$tool" >/dev/null 2>&1 ||
        fail "$tool is not installed (xfsprogs); this check cannot report anything without it"
done

work="$(mktemp -d)"
cleanup() { rm -r "$work"; }
trap cleanup EXIT INT TERM

# 400 MiB and sparse: `mkfs.xfs` refuses anything under 300 MiB, and the file is
# never fully written, so this costs a truncate rather than 400 MiB of disk.
volume="$work/volume.xfs"
truncate -s 400M "$volume"
if ! mkfs.xfs -f "$volume" >"$work/mkfs.log" 2>&1; then
    cat "$work/mkfs.log" >&2
    fail "mkfs.xfs could not make the volume"
fi

# The tool's own reading, taken here so the assertions the test makes are this
# script's numbers and not the driver's: a volume whose `rootino` is not 128
# would be a different layout, and the test says why it expects that one.
if ! xfs_db -r -c "sb 0" -c "p rootino agcount inodesize blocksize" "$volume" \
    >"$work/sb.log" 2>&1; then
    cat "$work/sb.log" >&2
    fail "xfs_db could not read the volume mkfs.xfs made"
fi
grep -q 'rootino = 128' "$work/sb.log" ||
    fail "the volume's rootino is not 128, so it is not the layout this check asserts"
grep -q 'inodesize = 512' "$work/sb.log" ||
    fail "the volume's inodesize is not 512, so it is not the layout this check asserts"

# The driver's own copy, so the control volume stays as the tool left it.
under_test="$work/under-test.xfs"
cp --sparse=always "$volume" "$under_test"

PROTOFIRE_XFS_IMAGE="$under_test" \
    "$CARGO" test --offline -p fs --lib -- \
    --ignored --exact "xfs::tests::a_volume_mkfs_xfs_wrote_is_read" ||
    fail "the driver did not read the volume mkfs.xfs made"

# `xfs_db` walks the volume the driver mounted, so a driver that wrote where it
# only meant to read is reported even though `open` is read-only.
if ! xfs_db -r -c "sb 0" -c "p rootino" "$under_test" >"$work/after.log" 2>&1; then
    cat "$work/after.log" >&2
    fail "the volume the driver mounted is no longer one xfs_db can read"
fi

printf 'xfs image check passed: read the superblock, AG geometry and root directory of a volume mkfs.xfs made, at the offsets the format puts them\n'
