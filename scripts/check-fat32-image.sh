#!/usr/bin/env sh
# File: scripts/check-fat32-image.sh
# Purpose: Prove the FAT32 driver on a volume it did **not** build.
#
# Why this exists
# ---------------
# Every other FAT32 test mounts a fixture `fs/src/fat32/tests.rs` writes from
# this driver's own constants, so the reader and the fixture agree by
# construction.  That is the shape `check-btrfs-image.sh` was written for, and
# there it was not theoretical: the parser and the fixture omitted the same
# field, so the suite passed on a driver that could not open one volume
# `mkfs.btrfs` had ever made.
#
# This check makes a volume with `mkfs.vfat`, puts a file on it with `mcopy`
# -- a name and bytes this driver never wrote -- and hands it to the driver
# through the test `a_volume_mkfs_vfat_wrote_is_read_and_written_back`.  The
# driver reads the host's file, creates one of its own, and leaves the volume
# where `mtools` judges it: `mdir` lists the names and `mtype` reads both files
# back.  So the reader is judged by a *foreign* implementation of the format on
# a volume neither of them built.
#
# The volume is FAT32 because that is what a real stick of this size carries
# and what the driver's own module is named for.  `mkfs.vfat -F 32` on a small
# image is allowed by the tool and answers a warning about the cluster count;
# the warning is suppressed here because it describes a shape `mkfs` accepts,
# and a check that failed on it would be reporting the tool's advice.
#
# Nothing here needs root or a mount of the host's own: `mcopy`, `mdir` and
# `mtype` all work on the image file directly.  The tools are required rather
# than optional -- a check that skipped itself when they were missing would
# report nothing, which is the direction this repository does not go.
#
# The boot path is *not* what this proves: mounting a stick at boot needs the
# identify-and-mount step and a machine whose stick arrives after it, which is
# a step of its own.  What is proven here is the driver on the format.
#
# Usage:
#   sh scripts/check-fat32-image.sh [timeout-seconds]

set -eu

cd "$(dirname "$0")/.."

CARGO="${CARGO:-cargo}"

fail() {
    echo "fat32 image check: $1" >&2
    exit 1
}

for tool in mkfs.vfat mcopy mdir mtype fsck.fat; do
    command -v "$tool" >/dev/null 2>&1 ||
        fail "$tool is not installed (dosfstools and mtools); this check cannot report anything without it"
done

work="$(mktemp -d)"
cleanup() { rm -r "$work"; }
trap cleanup EXIT INT TERM

# A 64 MiB volume: `mkfs.vfat -F 32` needs more than 65525 clusters and this is
# comfortably past it, so the driver's own FAT32 branch is the one exercised.
volume="$work/volume.fat32"
dd if=/dev/zero of="$volume" bs=1048576 count=64 status=none
if ! mkfs.vfat -F 32 -n PROTOFIRE "$volume" >"$work/mkfs.log" 2>&1; then
    cat "$work/mkfs.log" >&2
    fail "mkfs.vfat could not make the volume"
fi

# The host's file, put on with `mcopy` so its name and bytes are ones this
# driver never chose.  The name is 8.3: `mcopy` writes a long-name entry for
# anything else, and a long name is a second shape this check does not need to
# prove the reader.
content='hello from the host'
printf '%s' "$content" >"$work/hello.txt"
if ! MTOOLS_SKIP_CHECK=1 mcopy -i "$volume" "$work/hello.txt" ::HELLO.TXT \
    >"$work/mcopy.log" 2>&1; then
    cat "$work/mcopy.log" >&2
    fail "mcopy could not put the host's file on the volume"
fi

# The driver's own copy, so the control image stays as `mkfs.vfat` and `mcopy`
# left it.
under_test="$work/under-test.fat32"
cp "$volume" "$under_test"
written="$work/driver-wrote.fat32"
write='written by the driver'

PROTOFIRE_FAT32_IMAGE="$under_test" \
PROTOFIRE_FAT32_CONTENT="$content" \
PROTOFIRE_FAT32_NAME="HELLO.TXT" \
PROTOFIRE_FAT32_WRITE="$write" \
PROTOFIRE_FAT32_OUT="$written" \
    "$CARGO" test --offline -p fs --lib -- \
    --ignored --exact "fat32::tests::a_volume_mkfs_vfat_wrote_is_read_and_written_back" ||
    fail "the driver did not read the volume mkfs.vfat made, or did not write it back"

[ -f "$written" ] || fail "the driver left no volume to judge"

# `mtools`' own reader, on the volume the driver wrote.  `mdir` lists the
# names; `mtype` reads the bytes; neither shares a line with this driver.
if ! MTOOLS_SKIP_CHECK=1 mdir -i "$written" ::/ >"$work/dir.log" 2>&1; then
    cat "$work/dir.log" >&2
    fail "mdir could not list the volume the driver wrote"
fi
grep -qi 'HELLO *TXT' "$work/dir.log" ||
    fail "mdir does not list the file that was already there"
grep -qi 'CREATED *TXT' "$work/dir.log" ||
    fail "mdir does not list the file the driver created"

if ! MTOOLS_SKIP_CHECK=1 mtype -i "$written" ::HELLO.TXT >"$work/hello-read.log" 2>&1; then
    fail "mtype could not read the file that was already there"
fi
grep -q "$content" "$work/hello-read.log" ||
    fail "the file that was already there changed"

if ! MTOOLS_SKIP_CHECK=1 mtype -i "$written" ::CREATED.TXT >"$work/created-read.log" 2>&1; then
    fail "mtype could not read the file the driver created"
fi
grep -q "$write" "$work/created-read.log" ||
    fail "mtype reads other bytes than the driver wrote"

# `fsck.fat -n` walks the metadata and writes nothing.  It is the same foreign
# judgement `e2fsck -fn` makes for ext4: a driver can produce bytes `mtools`
# lists and a checker still refuses, and the checker is the one that says the
# volume is intact rather than merely readable.  It is required, like the
# other four tools: a judge that skips its checker when dosfstools is absent
# reports a green run that judged only the names and the file bytes.
if ! fsck.fat -n "$written" >"$work/fsck.log" 2>&1; then
    cat "$work/fsck.log" >&2
    fail "fsck.fat -n does not accept the volume the driver wrote"
fi

printf 'fat32 image check passed: read a volume mkfs.vfat made, created a file, and a foreign reader accepts what the driver wrote\n'
