#!/usr/bin/env sh
# File: scripts/check-exfat-image.sh
# Purpose: Prove the exFAT driver on a volume it did **not** build.
#
# Why this exists
# ---------------
# Every other exFAT test mounts a fixture `fs/src/exfat/tests.rs` writes from
# this module's own constants, so the reader and the fixture agree by
# construction.  That is the weakness `check-btrfs-image.sh` was written for,
# and there it was not theoretical: the parser and its fixtures omitted the
# same field, so the suite passed on a driver that could not open one volume
# `mkfs.btrfs` had ever made.  `check-fat32-image.sh` found two writer defects
# on its first run.
#
# This check makes a volume with `mkfs.exfat`, has the driver mount it, create
# a file and write into it, and leaves the volume where `fsck.exfat -n` walks
# it: a foreign implementation of the format on a volume this tree did not
# build.
#
# ## The half it cannot do, and why it says so
#
# The other judges read a file the **host** put on the volume, so a read that
# answers the host's bytes came through the driver.  This one cannot, and the
# reason is the host rather than the driver: `mtools` 4.0.49 here is built
# without exFAT and answers `non DOS media`, `mkfs.exfat` has no option to seed
# a file, and `dump.exfat` lists only the root's own metadata entries.  So the
# file the driver reads back is one it wrote itself, and the foreign judgement
# is on the volume as a whole.
#
# That is still worth having, and it found the defect this check exists for:
# the boot **checksum** was the unsigned sum of the region's bytes where the
# specification rotates and adds, and no volume `mkfs.exfat` has ever made would
# open.  A fixture this module wrote agreed with the reader, which is exactly
# the weakness the other judges were written to remove.
#
# Nothing here needs root, QEMU or a mount of the host's own.  The tools are
# required rather than optional -- a check that skipped itself when they were
# missing would report nothing, which is the direction this repository does not
# go.
#
# The boot path is *not* what this proves: no machine mounts an exFAT volume at
# boot.  What is proven here is the driver on the format.
#
# Usage:
#   sh scripts/check-exfat-image.sh [timeout-seconds]

set -eu

cd "$(dirname "$0")/.."

CARGO="${CARGO:-cargo}"

fail() {
    echo "exfat image check: $1" >&2
    exit 1
}

for tool in mkfs.exfat fsck.exfat; do
    command -v "$tool" >/dev/null 2>&1 ||
        fail "$tool is not installed (exfatprogs); this check cannot report anything without it"
done

work="$(mktemp -d)"
cleanup() { rm -r "$work"; }
trap cleanup EXIT INT TERM

# A 64 MiB volume, comfortably inside what `mkfs.exfat` accepts at its
# smallest and large enough that a two-cluster file is not the whole volume.
volume="$work/volume.exfat"
dd if=/dev/zero of="$volume" bs=1048576 count=64 status=none
if ! mkfs.exfat -n PROTOFIRE "$volume" >"$work/mkfs.log" 2>&1; then
    cat "$work/mkfs.log" >&2
    fail "mkfs.exfat could not make the volume"
fi

# The driver's own copy, so the control volume stays as `mkfs.exfat` left it.
under_test="$work/under-test.exfat"
cp "$volume" "$under_test"
written="$work/driver-wrote.exfat"
write='written by the driver'

PROTOFIRE_EXFAT_IMAGE="$under_test" \
PROTOFIRE_EXFAT_WRITE="$write" \
PROTOFIRE_EXFAT_OUT="$written" \
    "$CARGO" test --offline -p fs --lib -- \
    --ignored --exact "exfat::tests::the_driver_writes_into_a_volume_mkfs_exfat_made" ||
    fail "the driver did not mount the volume mkfs.exfat made, or did not write it back"

[ -f "$written" ] || fail "the driver left no volume to judge"

# `fsck.exfat -n` walks the metadata and writes nothing.  It is the same
# foreign judgement `e2fsck -fn` makes for ext4 and `fsck.fat -n` for FAT32,
# and it is the one that says the volume is intact rather than merely
# readable.
if ! fsck.exfat -n "$written" >"$work/fsck.log" 2>&1; then
    cat "$work/fsck.log" >&2
    fail "fsck.exfat -n does not accept the volume the driver wrote"
fi

printf 'exfat image check passed: mounted a volume mkfs.exfat made, wrote a file the driver reads back after a remount, and fsck.exfat accepts the result\n'
