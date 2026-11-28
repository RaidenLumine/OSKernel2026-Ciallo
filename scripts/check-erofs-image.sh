#!/usr/bin/env sh
# File: scripts/check-erofs-image.sh
# Purpose: Prove the EROFS driver on a volume it did **not** build.
#
# Why this exists
# ---------------
# Every other EROFS test mounts a fixture `fs/src/erofs/tests.rs` builds by hand
# from the specification's field offsets.  That is honest -- the builder does
# not call the reader -- but it is one reading of one document serving as both
# sides of the question.  `check-btrfs-image.sh` was written for exactly this
# shape and found a parser whose fixtures omitted the same field it did;
# `check-fat32-image.sh` found two writer defects on its first run;
# `check-exfat-image.sh` found nine.
#
# This check makes a volume with `mkfs.erofs`, the tool the format's own project
# maintains, and hands it to the driver through two tests.  The tree it records
# has the shapes a hand-built fixture does not: a nested directory, a file
# larger than one block, a symlink, and lowercase names with dots.
#
# Both compressions the driver decodes are named explicitly (`-z lz4` and
# `-z deflate`) rather than left to the tool's default.  EROFS stores its data
# compressed unless it is told not to, and the driver's own supported set is
# what the check should exercise: naming the algorithms is what makes these
# tests the lz4 and deflate paths on every host, rather than whatever the
# installed `mkfs.erofs` happens to prefer.
#
# Nothing here needs root or a mount of the host's own.  The tool is required
# rather than optional -- a check that skipped itself when it was missing would
# report nothing, which is the direction this repository does not go.
#
# The boot path is *not* what this proves: no machine mounts an EROFS volume at
# boot.  What is proven here is the driver on the format, as another
# implementation of it wrote it.
#
# Usage:
#   sh scripts/check-erofs-image.sh [timeout-seconds]

set -eu

cd "$(dirname "$0")/.."

CARGO="${CARGO:-cargo}"

fail() {
    echo "erofs image check: $1" >&2
    exit 1
}

command -v mkfs.erofs >/dev/null 2>&1 ||
    fail "mkfs.erofs is not installed (erofs-utils); this check cannot report anything without it"

work="$(mktemp -d)"
cleanup() { rm -r "$work"; }
trap cleanup EXIT INT TERM

mkdir -p "$work/tree/sub"
printf 'hello from mkfs.erofs' >"$work/tree/hello.txt"
printf 'nested' >"$work/tree/sub/deep.txt"
ln -s hello.txt "$work/tree/link.txt"

# Past the 4 KiB block, so the driver has to follow a second extent rather than
# read the one the inode names first.  The bytes are a pattern, not a
# repetition: a wrong extent gives the same length and different bytes.
python3 - "$work/tree/big.bin" <<'PY'
import sys
with open(sys.argv[1], 'wb') as out:
    out.write(bytes((at * 37 + 11) & 0xFF for at in range(20000)))
PY
big_fold="$(python3 - "$work/tree/big.bin" <<'PY'
import sys
data = open(sys.argv[1], 'rb').read()
print(sum(byte * (at % 251 + 1) for at, byte in enumerate(data)))
PY
)"

# Pin every timestamp to the same sub-second value.  `mkfs.erofs` writes
# 32-byte compact inodes for whole-second mtimes and 64-byte extended inodes
# when nanoseconds are present; leaving the host's clock in charge made this
# judge flip between two on-disk forms.  The fixed value makes the extended
# form the one this check exercises on every machine.
python3 - "$work/tree" <<'PY'
import os
import sys
root = sys.argv[1]
stamp = 1_700_000_000_123_456_789
for path in (
    root,
    os.path.join(root, 'sub'),
    os.path.join(root, 'hello.txt'),
    os.path.join(root, 'big.bin'),
    os.path.join(root, 'link.txt'),
    os.path.join(root, 'sub', 'deep.txt'),
):
    os.utime(path, ns=(stamp, stamp), follow_symlinks=False)
PY

volume="$work/volume.erofs"
if ! mkfs.erofs -z lz4 "$volume" "$work/tree" >"$work/mkfs.log" 2>&1; then
    cat "$work/mkfs.log" >&2
    fail "mkfs.erofs could not make the volume"
fi

# The tool's own listing of its own volume, taken here so a tool that stopped
# writing the shapes this check needs is reported as that rather than as a
# driver failure one step later.
if ! dump.erofs -s "$volume" >"$work/dump.log" 2>&1; then
    cat "$work/dump.log" >&2
    fail "dump.erofs could not read the volume mkfs.erofs made"
fi

PROTOFIRE_EROFS_IMAGE="$volume" \
PROTOFIRE_EROFS_BIG="$big_fold" \
    "$CARGO" test --offline -p fs --lib -- \
    --ignored "erofs::tests::a_volume_mkfs_erofs_wrote_is_read" \
    "erofs::tests::a_multi_block_file_mkfs_erofs_wrote_reads_whole" ||
    fail "the driver did not read the lz4 volume mkfs.erofs made"

# The second compressor is named explicitly as well.  `mkfs.erofs` writes
# big pclusters for deflate and its compact index then stores a CBLKCNT in
# the first NONHEAD, which is a different block walk from lz4's; a driver
# that only knows the lz4 walk reads the superblock instead of the file.
deflate_volume="$work/volume-deflate.erofs"
if ! mkfs.erofs -z deflate "$deflate_volume" "$work/tree" >"$work/mkfs-deflate.log" 2>&1; then
    cat "$work/mkfs-deflate.log" >&2
    fail "mkfs.erofs could not make the deflate volume"
fi
if ! dump.erofs -s "$deflate_volume" >"$work/dump-deflate.log" 2>&1; then
    cat "$work/dump-deflate.log" >&2
    fail "dump.erofs could not read the deflate volume mkfs.erofs made"
fi
PROTOFIRE_EROFS_IMAGE="$deflate_volume" \
PROTOFIRE_EROFS_BIG="$big_fold" \
    "$CARGO" test --offline -p fs --lib -- \
    --ignored "erofs::tests::a_volume_mkfs_erofs_wrote_is_read" \
    "erofs::tests::a_multi_block_file_mkfs_erofs_wrote_reads_whole" ||
    fail "the driver did not read the deflate volume mkfs.erofs made"

# The codecs this reader does not decode, named by the volumes that use them.
#
# `Unsupported` was a statement nothing could check: the driver said it answered
# that for lzma and zstd, and no volume in the gate carried either, so a driver
# that fed lzma bytes to the lz4 walk would have printed the same sentence.  The
# two volumes below are made by the same tool from the same tree, so the only
# thing that differs is the compressor the map header names.
#
# zstd is built but not required.  `mkfs.erofs` writes it only when the build
# has zstd support, and a host whose erofs-utils lacks it would make this check
# fail for a reason the tree cannot fix.  lzma is required: `mkfs.erofs` has
# carried it since before the version this tree's judge was written against.
lzma_volume="$work/volume-lzma.erofs"
if ! mkfs.erofs -z lzma "$lzma_volume" "$work/tree" >"$work/mkfs-lzma.log" 2>&1; then
    cat "$work/mkfs-lzma.log" >&2
    fail "mkfs.erofs could not make the lzma volume"
fi
if ! dump.erofs -s "$lzma_volume" >"$work/dump-lzma.log" 2>&1; then
    cat "$work/dump-lzma.log" >&2
    fail "dump.erofs could not read the lzma volume mkfs.erofs made"
fi
PROTOFIRE_EROFS_LZMA="$lzma_volume" \
    "$CARGO" test --offline -p fs --lib -- \
    --ignored "erofs::tests::a_lzma_volume_is_refused_by_its_map_header" ||
    fail "the driver did not refuse a lzma volume at its map header"

zstd_volume="$work/volume-zstd.erofs"
if mkfs.erofs -z zstd "$zstd_volume" "$work/tree" >"$work/mkfs-zstd.log" 2>&1; then
    PROTOFIRE_EROFS_UNSUPPORTED="$zstd_volume" \
        "$CARGO" test --offline -p fs --lib -- \
        --ignored "erofs::tests::a_volume_naming_a_codec_with_no_decoder_is_refused" ||
        fail "the driver did not refuse a zstd volume whose file is compressed"
    zstd_note="lzma and zstd"
else
    # Say so rather than skipping in silence: a check that quietly declined one
    # volume would read as one that judged both.
    printf 'erofs: this mkfs.erofs has no zstd, so only lzma was refused\n'
    zstd_note="lzma"
fi

printf 'erofs image check passed: read lz4 and deflate volumes mkfs.erofs made with 64-byte inodes, their names, a nested file, a symlink and a multi-block file, and refused the %s volumes it also made\n' "$zstd_note"
