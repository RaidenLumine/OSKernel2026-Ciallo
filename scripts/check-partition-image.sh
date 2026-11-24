#!/usr/bin/env sh
# File: scripts/check-partition-image.sh
# Purpose: Prove the partition reader on tables `sfdisk` wrote.
#
# Why this exists
# ---------------
# `fs/src/partition.rs` reads a disk's MBR or GPT so a filesystem can be found
# at an offset.  Its unit tests build the tables they read, which is the
# weakness `scripts/check-ntfs-image.sh` names in its own header: a reader and
# a writer that agree with each other.  This check makes both kinds of table
# with `sfdisk` -- the host tool -- and hands each to the driver, comparing what
# it answers with what `sfdisk -d` printed.
#
# Both tables are checked because they are different formats and the driver
# reads both: an MBR's entries are a type byte, a start LBA and a **count**,
# while a GPT's are GUIDs with an **inclusive** last LBA.  A reader that used
# one arithmetic for both would be wrong by one sector on every GPT partition.
#
# Nothing here needs root: `sfdisk` writes an image file directly.
#
# Usage:
#   sh scripts/check-partition-image.sh [timeout-seconds]

set -eu

cd "$(dirname "$0")/.."

CARGO="${CARGO:-cargo}"

fail() {
    echo "partition image check: $1" >&2
    exit 1
}

for tool in sfdisk; do
    command -v "$tool" >/dev/null 2>&1 ||
        fail "$tool is not installed (util-linux); this check cannot report anything without it"
done

work="$(mktemp -d)"
cleanup() { rm -r "$work"; }
trap cleanup EXIT INT TERM

# Read `start=` and `size=` for the one partition `sfdisk -d` printed.
field() {
    sed -n 's/.*'"$1"'=[[:space:]]*\([0-9]*\).*/\1/p' "$2"
}

check_one() {
    label="$1"
    disk="$2"
    layout="$work/$label.layout"

    sfdisk -d "$disk" >"$layout" 2>/dev/null || fail "sfdisk could not describe the $label disk"
    start="$(field start "$layout")"
    sectors="$(field size "$layout")"
    [ -n "$start" ] || fail "the $label layout names no partition"
    [ -n "$sectors" ] || fail "the $label layout gives no size"

    PROTOFIRE_PARTITION_IMAGE="$disk" \
    PROTOFIRE_PARTITION_START="$start" \
    PROTOFIRE_PARTITION_SECTORS="$sectors" \
        "$CARGO" test --offline -p fs --lib -- \
        --ignored --exact "partition::real_tables::a_table_sfdisk_wrote_is_read_as_sfdisk_describes_it" ||
        fail "the driver did not read the $label table as sfdisk describes it"
    printf 'partition image check: %s read, partition at sector %s for %s sectors\n' \
        "$label" "$start" "$sectors"
}

# A GPT: one partition starting at the conventional 2048.
gpt="$work/gpt.img"
dd if=/dev/zero of="$gpt" bs=512 count=131072 status=none
printf 'label: gpt\n,,L\n' | sfdisk "$gpt" >/dev/null 2>&1 ||
    fail "sfdisk could not make the GPT disk"
check_one gpt "$gpt"

# An MBR: the same shape, and the reader has to use the count arithmetic for it
# rather than the GPT's inclusive one.
mbr="$work/mbr.img"
dd if=/dev/zero of="$mbr" bs=512 count=131072 status=none
printf 'label: dos\n,,83\n' | sfdisk "$mbr" >/dev/null 2>&1 ||
    fail "sfdisk could not make the MBR disk"
check_one mbr "$mbr"

printf 'partition image check passed: read an MBR and a GPT sfdisk wrote, each at the start and size sfdisk printed\n'
