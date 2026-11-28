#!/usr/bin/env sh
# File: scripts/check-squashfs-image.sh
# Purpose: Prove the SquashFS driver on a volume it did **not** build.
#
# Why this exists
# ---------------
# Every other SquashFS test mounts a fixture `fs/src/squashfs/tests.rs` builds
# by hand from the specification's field offsets.  That is honest -- the builder
# does not call the reader -- but it is still one reading of one document
# serving as both sides of the question.  `check-btrfs-image.sh` was written for
# exactly this shape and found a parser whose fixtures omitted the same field it
# did; `check-fat32-image.sh` found two writer defects on its first run;
# `check-exfat-image.sh` found nine.
#
# This check makes a volume with `mksquashfs`, the tool the format's own project
# maintains, and hands it to the driver through two tests.  The tree it records
# has the shapes a hand-built fixture does not: a nested directory, a file with
# no bytes, a symlink, names a case-folded 8.3 identifier cannot spell, and a
# file large enough that the block list answers rather than the inode header.
#
# SquashFS is read-only by design, so this is a reader's judge and nothing here
# writes.  That is why there is no `unsquashfs` comparison of a volume the
# driver wrote: the driver does not write one, and a check that pretended it did
# would be judging a path that does not exist.
#
# The compression is named explicitly (`-comp gzip`) rather than left to the
# tool's default: the driver reads gzip, lz4, xz and zstd, and a check that
# followed whatever the installed `mksquashfs` happened to prefer would change
# what it tests when the host's tool is upgraded.  gzip is the one every
# `mksquashfs` ever built supports.
#
# Nothing here needs root or a mount of the host's own: `mksquashfs` and
# `unsquashfs` work on the image file directly.  The tools are required rather
# than optional -- a check that skipped itself when they were missing would
# report nothing, which is the direction this repository does not go.
#
# The boot path is *not* what this proves: no machine mounts a SquashFS volume
# at boot.  What is proven here is the driver on the format, as another
# implementation of it wrote it.
#
# Usage:
#   sh scripts/check-squashfs-image.sh [timeout-seconds]

set -eu

cd "$(dirname "$0")/.."

CARGO="${CARGO:-cargo}"

fail() {
    echo "squashfs image check: $1" >&2
    exit 1
}

for tool in mksquashfs unsquashfs; do
    command -v "$tool" >/dev/null 2>&1 ||
        fail "$tool is not installed (squashfs-tools); this check cannot report anything without it"
done

work="$(mktemp -d)"
cleanup() { rm -r "$work"; }
trap cleanup EXIT INT TERM

# The tree the volume carries.  Every name and every shape is one the driver
# has to get right, and none of them is something the hand-built fixture has: a
# lowercase name with a dot, a nested directory, a file with no bytes, a
# symlink, and a file past one data block.
mkdir -p "$work/tree/sub"
printf 'hello from mksquashfs' >"$work/tree/hello.txt"
printf 'nested' >"$work/tree/sub/deep.txt"
: >"$work/tree/empty.txt"
ln -s hello.txt "$work/tree/link.txt"

# A file of 300000 bytes, which is past the 128 KiB default block size, so the
# reader has to walk the block list and the fragment tail rather than read one
# extent.  The bytes are a pattern rather than a repetition: a block list read
# in the wrong order gives the same length and different bytes.
big_bytes=300000
python3 - "$work/tree/big.bin" "$big_bytes" <<'PY'
import sys
path, size = sys.argv[1], int(sys.argv[2])
with open(path, 'wb') as out:
    out.write(bytes((at * 31 + 7) & 0xFF for at in range(size)))
PY
big_fold="$(python3 - "$work/tree/big.bin" <<'PY'
import sys
data = open(sys.argv[1], 'rb').read()
print(sum(byte * (at % 251 + 1) for at, byte in enumerate(data)))
PY
)"

# Two files share a long value, which is the case mksquashfs writes as an
# out-of-line xattr reference, plus a private value on the first file.  The
# driver has to resolve both and keep the names' namespace prefixes.
python3 - "$work/tree" <<'PY'
import os
import sys
root = sys.argv[1]
for name, key, value in (
    ('hello.txt', 'user.judge', 'hello-xattr'),
    ('hello.txt', 'user.shared', 'shared-value-ool'),
    ('empty.txt', 'user.shared', 'shared-value-ool'),
):
    os.setxattr(os.path.join(root, name), key.encode(), value.encode())
PY

volume="$work/volume.squashfs"
if ! mksquashfs "$work/tree" "$volume" -noappend -comp gzip -quiet \
    >"$work/mksquashfs.log" 2>&1; then
    cat "$work/mksquashfs.log" >&2
    fail "mksquashfs could not make the volume"
fi

# The tool's own reading of its own volume, taken here so a tool that stopped
# writing the shapes this check needs is reported as that rather than as a
# driver failure two steps later.
mkdir -p "$work/extracted"
if ! unsquashfs -d "$work/extracted" -quiet "$volume" >"$work/unsquashfs.log" 2>&1; then
    cat "$work/unsquashfs.log" >&2
    fail "unsquashfs could not extract the volume mksquashfs made"
fi
[ -f "$work/extracted/hello.txt" ] || fail "unsquashfs extracted no hello.txt"
grep -q 'hello from mksquashfs' "$work/extracted/hello.txt" ||
    fail "unsquashfs' own extraction of hello.txt is not what the host wrote"
[ -f "$work/extracted/sub/deep.txt" ] || fail "unsquashfs extracted no nested file"

PROTOFIRE_SQUASHFS_IMAGE="$volume" \
PROTOFIRE_SQUASHFS_BIG="$big_fold" \
    "$CARGO" test --offline -p fs --lib -- \
    --ignored "squashfs::tests::a_volume_mksquashfs_wrote_is_read" \
    "squashfs::tests::a_multi_block_file_mksquashfs_wrote_reads_whole" ||
    fail "the driver did not read the volume mksquashfs made"

# The codec this tree's zstd decoder cannot read, on a volume that names it.
#
# `compress zstd` is a decision this tree states in `docs/status.md`: the decoder
# reads raw and RLE blocks and answers `Unsupported` for a compressed one.  Until
# this volume existed nothing could check it -- the driver said the sentence and
# no gate carried a zstd volume -- so a decoder that sliced a compressed block's
# bytes as raw would have printed the same sentence.
#
# `-noI` keeps the **inode table** uncompressed so the volume opens and lists.
# Without it, `mksquashfs` compresses the metadata too, `open` answers
# `Unsupported` before any data block is reached, and the test would pass while
# proving only that a zstd volume cannot be mounted at all.
zstd_volume="$work/volume-zstd.squashfs"
if ! mksquashfs "$work/tree" "$zstd_volume" -comp zstd -noI -noappend -quiet \
    >"$work/mksquashfs-zstd.log" 2>&1; then
    cat "$work/mksquashfs-zstd.log" >&2
    fail "mksquashfs could not make the zstd volume"
fi
if ! unsquashfs -ll "$zstd_volume" >"$work/unsquashfs-zstd.log" 2>&1; then
    cat "$work/unsquashfs-zstd.log" >&2
    fail "unsquashfs could not read the zstd volume mksquashfs made"
fi
PROTOFIRE_SQUASHFS_ZSTD_COMPRESSED="$zstd_volume" \
    "$CARGO" test --offline -p fs --lib -- \
    --ignored "squashfs::tests::a_compressed_zstd_block_is_unsupported_and_not_decoded" ||
    fail "the driver decoded a compressed zstd block it should have refused"

printf 'squashfs image check passed: read a gzip volume mksquashfs made, its names, a nested file, an empty file, a symlink, a multi-block file and inline and out-of-line xattrs, and refused the compressed zstd volume it also made\n'
