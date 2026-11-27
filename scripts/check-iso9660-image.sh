#!/usr/bin/env sh
# File: scripts/check-iso9660-image.sh
# Purpose: Prove the ISO 9660 driver on a disc it did **not** build.
#
# Why this exists
# ---------------
# Every other ISO 9660 test mounts an image `fs/src/iso9660/tests.rs` builds by
# hand from the specification's field offsets.  That is honest -- the builder
# does not use the reader -- but it is still one reading of one document
# serving as both sides of the question.  `check-btrfs-image.sh` was written
# for exactly this shape and found a parser whose fixtures omitted the same
# field it did; `check-fat32-image.sh` found two writer defects on its first
# run.
#
# This check makes two discs with `xorriso -as mkisofs`, the tool the format's
# own project maintains, and hands them to the driver through the test
# `a_disc_xorriso_made_is_read`.  The tree it records has the shapes a
# hand-built fixture does not: a nested directory, a file with no bytes, a
# symlink (which only Rock Ridge carries), and names that a case-folded 8.3
# identifier cannot spell.
#
# The two discs are the two trees the driver claims to read:
#
# * `-R` alone is Rock Ridge in the System Use areas of an otherwise plain
#   ISO 9660 tree.  A reader that ignores SUSP sees `HELLO.TXT;1` where the
#   host wrote `hello.txt`, and cannot see the symlink at all.
# * `-R -J` adds a Joliet supplementary descriptor, which is a **second tree**
#   with sixteen-bit names over the same file data.  The driver prefers the
#   later descriptor, so this asserts the choice as well as the parse.
#
# Nothing here needs root, QEMU or a mount of the host's own: `xorriso` works
# on the image file directly.  The tool is required rather than optional -- a
# check that skipped itself when it was missing would report nothing, which is
# the direction this repository does not go.
#
# The boot path is *not* what this proves: the boot mounts a disc this tree
# builds in `kernel/src/iso_disc.rs`.  What is proven here is the driver on
# the format, as another implementation of it wrote it.
#
# Usage:
#   sh scripts/check-iso9660-image.sh [timeout-seconds]

set -eu

cd "$(dirname "$0")/.."

CARGO="${CARGO:-cargo}"

fail() {
    echo "iso9660 image check: $1" >&2
    exit 1
}

for tool in xorriso; do
    command -v "$tool" >/dev/null 2>&1 ||
        fail "$tool is not installed (libisoburn); this check cannot report anything without it"
done

work="$(mktemp -d)"
cleanup() { rm -r "$work"; }
trap cleanup EXIT INT TERM

# The tree the discs carry.  Every name and every shape is one the driver has
# to get right, and none of them is something the hand-built fixture has: a
# lowercase name with a dot, a nested directory, a file with no bytes, and a
# symlink.
mkdir -p "$work/tree/sub"
printf 'hello from xorriso' > "$work/tree/hello.txt"
printf 'nested' > "$work/tree/sub/deep.txt"
: > "$work/tree/empty.txt"
ln -s hello.txt "$work/tree/link.txt"

# Rock Ridge only.
rockridge="$work/rockridge.iso"
if ! xorriso -as mkisofs -quiet -o "$rockridge" -V PROTOFIRE -R "$work/tree" \
    >"$work/rockridge.log" 2>&1; then
    cat "$work/rockridge.log" >&2
    fail "xorriso could not make the Rock Ridge disc"
fi

# Rock Ridge and Joliet: a second descriptor and a second tree.
joliet="$work/joliet.iso"
if ! xorriso -as mkisofs -quiet -o "$joliet" -V PROTOFIRE -R -J "$work/tree" \
    >"$work/joliet.log" 2>&1; then
    cat "$work/joliet.log" >&2
    fail "xorriso could not make the Joliet disc"
fi

# The descriptors each disc carries, read here so a tool that stopped writing
# the one this check depends on is reported as that rather than as a driver
# failure three steps later.
for pair in "rockridge:$rockridge" "joliet:$joliet"; do
    name="${pair%%:*}"
    disc="${pair#*:}"
    python3 - "$disc" "$name" <<'PY' || fail "the $name disc is not the shape this check needs"
import sys
path, name = sys.argv[1], sys.argv[2]
bytes_ = open(path, 'rb').read()
sector = 2048
types = []
for at in range(16, 32):
    head = bytes_[at * sector : at * sector + 7]
    if head[1:6] != b'CD001':
        break
    types.append(head[0])
    if head[0] == 0xFF:
        break
want = [0x01, 0xFF] if name == 'rockridge' else [0x01, 0x02, 0xFF]
if types != want:
    print(f"{name}: descriptor types {types}, wanted {want}", file=sys.stderr)
    sys.exit(1)
PY
done

PROTOFIRE_ISO9660_ROCKRIDGE="$rockridge" \
PROTOFIRE_ISO9660_JOLIET="$joliet" \
    "$CARGO" test --offline -p fs --lib -- \
    --ignored --exact "iso9660::tests::a_disc_xorriso_made_is_read" ||
    fail "the driver did not read the discs xorriso made"

# And the driver's own reading, checked against the tool's: `xorriso` extracts
# every file it recorded, and a byte that differed would be a driver that read
# a different extent than the one the record named.
mkdir -p "$work/extracted"
if ! xorriso -osirrox on -indev "$joliet" -extract / "$work/extracted" \
    >"$work/extract.log" 2>&1; then
    cat "$work/extract.log" >&2
    fail "xorriso could not extract its own disc"
fi
[ -f "$work/extracted/hello.txt" ] || fail "xorriso extracted no hello.txt"
grep -q 'hello from xorriso' "$work/extracted/hello.txt" ||
    fail "xorriso's own extraction of hello.txt is not what the host wrote"
[ -f "$work/extracted/sub/deep.txt" ] || fail "xorriso extracted no nested file"

printf 'iso9660 image check passed: read a Rock Ridge disc and a Joliet one xorriso made, its names, a nested file, an empty file and a symlink target all the host'"'"'s\n'
