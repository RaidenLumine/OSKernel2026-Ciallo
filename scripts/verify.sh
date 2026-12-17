#!/usr/bin/env sh
# File: scripts/verify.sh
# Purpose: Run the tiered verification gate.
#
# ## The tiers
#
# p0 is the daily floor and the default.  It runs the format, document and
# commit checks, every crate's tests, the ratchets, and one bare-metal build.
# It is deliberately cheap enough to run on every change.
#
# p1 is the static release tier.  It adds rustdoc, clippy in every configuration
# the tree builds, and the remaining kernel target builds.  CI runs this tier.
#
# p2 is the boot release tier.  It adds a QEMU boot of every machine with an
# image and the x86_64 hotplug run.  A tree that compiles and never runs is a
# tree whose boot path has not been exercised since the last change to it.
#
# p3 is the full release tier.  It adds the foreign judges: one per format,
# each mounting a volume the format's own tool made and handing the result to
# that tool's checker.
#
# RFC 0028 records why the expensive steps moved up.  A gate nobody runs is a
# gate that rots, and a gate that always runs everything is a gate people learn
# to skip.  The tiers keep every assertion; they only decide when it is asked.
#
# Usage:
#   sh scripts/verify.sh            # p0, the daily floor
#   sh scripts/verify.sh p1         # p0 + the static release checks
#   sh scripts/verify.sh p2         # p1 + the boots
#   sh scripts/verify.sh p3         # p2 + the foreign judges
#   VERIFY_NO_BOOT=1 sh scripts/verify.sh p2   # the boot tier without an image
#   VERIFY_NO_JUDGES=1 sh scripts/verify.sh p3 # the full tier without a judge
#   VERIFY_TIMING=1 sh scripts/verify.sh p3    # print elapsed seconds at each step

set -eu

cd "$(dirname "$0")/.."

VERIFY_TIER="${1:-${VERIFY_TIER:-p0}}"

case "$VERIFY_TIER" in
    p0|P0) VERIFY_TIER="p0" ;;
    p1|P1) VERIFY_TIER="p1" ;;
    p2|P2) VERIFY_TIER="p2" ;;
    p3|P3) VERIFY_TIER="p3" ;;
    *)
        printf 'unsupported tier: %s (one of p0, p1, p2, p3)\n' "$VERIFY_TIER" >&2
        exit 1
        ;;
esac

# The machines every tier builds.  A kernel that compiles for one architecture
# and not the others is a kernel whose architecture split is not finished, and
# the failure is cheapest to find here.
MACHINES="x86_64-unknown-none aarch64-unknown-none loongarch64-unknown-none riscv64gc-unknown-none-elf"

# The machines with an image that boots, which is a subset of the ones that
# build.  A machine is added here when `cargo xtask check --machine` has
# required lines for it, and not before: `xtask` refuses a machine with no
# expected lines rather than passing a check that asserted nothing.
# riscv64 is in because its image boots: the OpenSBI hand-off, the device
# tree, the kernel's own page table and the heap are all exercised, and the
# machine's required lines are the evidence.
# `riscv64-aia` is the same image on a tree that names an APLIC and an IMSIC
# instead of a PLIC: the APLIC, the IMSIC and a PCI device's message are only
# exercised there, and a gate that booted only the PLIC machine called the
# whole AIA path implemented rather than verified.
#
# `loongarch64` joined when its entry stopped depending on where the loader
# put it.  QEMU 10.0.2, the runner's, enters the ELF at its DMW1 link address
# and 10.2.x enters the same ELF at the low physical one; `_start` now jumps
# into the window from either, and both print every required line.
BOOTABLE_MACHINES="x86_64 aarch64 riscv64 riscv64-aia loongarch64"

# A caller can decline the boot, and the line p2 prints when it does is the
# difference between "the boot passed" and "the boot did not run".  A gate that
# boots has to keep that distinction visible: a log with no image in it and a
# log with a passing image in it otherwise read the same, and the second is the
# one a reader assumes.  A runner without QEMU or `/dev/kvm` sets this; a
# development host running the boot release tier does not.
NO_BOOT="${VERIFY_NO_BOOT:-0}"

# The foreign judges are declined the same way the boot is, and for the same
# reason: they need tools a runner does not install.  The variable is read here
# so `run_p3` can name it.  CI does not reach p3, so no caller in this tree sets
# it by default.
NO_JUDGES="${VERIFY_NO_JUDGES:-0}"

# Optional timing: every step line names how many seconds have passed since the
# run started, so the gap between adjacent lines is the previous step's cost.
# The default output stays byte-for-byte what a log reader already expects.
VERIFY_STARTED="$(date +%s)"
timing_enabled() {
    [ "${VERIFY_TIMING:-0}" = "1" ]
}

step() {
    if timing_enabled; then
        elapsed=$(( $(date +%s) - VERIFY_STARTED ))
        printf '==> verify[%s]: %s [%ss]\n' "$VERIFY_TIER" "$1" "$elapsed"
    else
        printf '==> verify[%s]: %s\n' "$VERIFY_TIER" "$1"
    fi
}

fail() {
    if timing_enabled; then
        elapsed=$(( $(date +%s) - VERIFY_STARTED ))
        printf 'verify[%s] failed after %ss: %s\n' "$VERIFY_TIER" "$elapsed" "$1" >&2
    else
        printf 'verify[%s] failed: %s\n' "$VERIFY_TIER" "$1" >&2
    fi
    exit 1
}

# The file-header rule docs/fmts/comments.md states: line 1 is `//! ` and the
# path from the repository root, line 2 is a bare `//!`, and a blank line
# separates the header block from the first body line.  The report answers
# coverage rather than a bare pass so a run that checked nothing cannot look
# the same as one that checked everything.
check_source_headers() {
    # One pass instead of four `sed` processes per file: the old loop cost three
    # minutes on a warm tree, which was more than the rest of p0 together.  The
    # rule it checks is unchanged.
    #
    # `vendor/` is excluded, and the exclusion is the exception that proves the
    # rule rather than a hole in it.  The header rule is about **this tree's**
    # files: line 1 names the file's own path so a reader who finds it in
    # isolation knows where it came from.  A vendored crate's source is cargo's,
    # and its `.cargo-checksum.json` is a hash of the bytes: rewriting it would
    # make cargo reject the source it cannot verify.
    python3 - <<'PY'
import os
import sys

path_ok = 0
blank_ok = 0
separated_ok = 0
files = []
for base, directories, names in os.walk("."):
    directories[:] = [d for d in directories if d not in (".git", "target", "vendor")]
    for name in names:
        if name.endswith(".rs"):
            files.append(os.path.join(base, name)[2:])

for file in sorted(files):
    with open(file, encoding="utf-8", errors="replace") as source:
        lines = source.read().splitlines()
    first = lines[0] if lines else ""
    second = lines[1] if len(lines) > 1 else ""
    third = lines[2] if len(lines) > 2 else ""
    if first == "//! " + file:
        path_ok += 1
    else:
        print(f'bad header path: {file} (line 1 is "{first}")', file=sys.stderr)
    if second == "//!":
        blank_ok += 1
    else:
        print(f'bad header line 2: {file} (expected a bare "//!", got "{second}")', file=sys.stderr)
    if third and not third.startswith("//!"):
        print(f'bad header line 3: {file} (expected a description line or the blank separator, got "{third}")', file=sys.stderr)
    index = 2
    while index < len(lines) and lines[index].startswith("//!"):
        index += 1
    if index < len(lines) and lines[index] == "":
        separated_ok += 1
    else:
        print(f"header runs into the body: {file}", file=sys.stderr)

total = len(files)
print(f"check_source_headers: path={path_ok} blank={blank_ok} separated={separated_ok} total={total}")
sys.exit(0 if path_ok == total and blank_ok == total and separated_ok == total else 1)
PY
}

run_p0() {
    step "cargo fmt --check"
    cargo fmt --all -- --check || fail "formatting"

    # The headers, before anything that reads them: a file whose first line
    # names a path it is not at is a reader already lost, and the split that
    # moved crates around moved several without moving their headers.
    step "check_source_headers"
    check_source_headers || fail "a Rust file's header does not name its own path, or does not end where the header block ends"

    # Documents before code: a citation that does not resolve is cheaper to find
    # than to follow, and the check costs a fraction of a build.
    # The punctuation `docs/fmts/comments.md` names as not used: an em dash,
    # and a rule line of box-drawing characters.  The rule is prose and stayed
    # prose until the tree held 1,600 lines that broke it, which is the case
    # `AGENTS.md`'s "a rule that can be a gate belongs in a gate" describes.
    step "scripts/check-comment-punctuation.sh"
    sh scripts/check-comment-punctuation.sh \
        || fail "a comment or a document uses punctuation the style refuses"

    # The markers `docs/fmts/comments.md` refuses, the debug probe and
    # `TEMPORARY` marker `AGENTS.md` forbids, and the file-level
    # `#![allow(dead_code)]` that `docs/fmts/code-style.md` requires to
    # carry a removal condition.  The rules were prose; this gate reads
    # them from the tree.
    step "scripts/check-markers.sh"
    sh scripts/check-markers.sh \
        || fail "a named debug marker or an unconditional file-level dead_code suppression is present"

    step "scripts/check-docs.sh"
    sh scripts/check-docs.sh || fail "a document cites a file the tree does not have"

    # The licence split is a file-type rule, and RFC 0025's proof that the
    # six published declarations agree was a search nobody ran.  The search
    # is now a gate, with the one historical mention tied to the commit it
    # records.
    step "scripts/check-licences.sh"
    sh scripts/check-licences.sh \
        || fail "a licence declaration does not state the tree's current choice"

    # The human map says how many crates each shelf holds.  A prose count went
    # stale once already; the table in `docs/tree.md` is what this reads.
    step "scripts/check-docs-inventory.sh"
    sh scripts/check-docs-inventory.sh \
        || fail "a shelf count in docs/tree.md does not match its manifests"

    # An entry naming nobody in `AUTHORS` or a path the tree does not track
    # is worse than no entry: it reads as review coverage and answers
    # nothing.
    step "scripts/check-maintainers.sh"
    sh scripts/check-maintainers.sh \
        || fail "a MAINTAINERS entry does not name a person and a real path"

    # The design record's own invariants: one decimal number per RFC, a status
    # from the fixed set, supersede links that agree at both ends, and an index
    # generated from the documents rather than maintained beside them.  It runs
    # here and not in a later tier because a document that disagrees with itself
    # is the same class of failure as a citation that does not resolve, and it
    # costs a fraction of a build.
    step "scripts/check-rfcs.sh"
    sh scripts/check-rfcs.sh || fail "the RFC directory and its index disagree with themselves"

    # The commit message is part of the change, and until this step nothing in
    # the gate read `git log`: `scripts/hooks/commit-msg` runs at `git commit`
    # only if a contributor installed it by hand, so a message could break every
    # rule in `docs/fmts/commits.md` and this tier stayed green.  The script
    # pipes each commit through that same hook rather than restating its rules,
    # so the check at commit time and the check here cannot disagree.  It also
    # reads the graph: RFC 0030 lets a merge land, but only with its source,
    # signature, strategy declaration and a tree that builds.
    step "scripts/check-commits.sh"
    sh scripts/check-commits.sh \
        || fail "a commit message or merge breaks the rules in docs/fmts/commits.md"

    # The justfile is an alias table.  Its rule was prose in its own header
    # and in CONTRIBUTING.md, and the `verify` recipe carried a parameter and
    # `{{tier}}` interpolation the rule refuses.  The check lives beside the
    # CLI it reads, so its refusal paths are host tests and a new xtask
    # subcommand or machine needs no edit to the check.
    step "cargo xtask check-justfile"
    cargo run --offline --quiet -p xtask -- check-justfile \
        || fail "the justfile breaks its one-line alias rule or names an unknown xtask command or machine"

    step "cargo test --workspace"
    # `--workspace` runs each crate's own tests, which is the point of the
    # crate split: a failure names the crate that caused it.  It also compiles
    # every workspace member, so a separate host build would be a second mode
    # answering the same question.
    cargo test --offline --workspace || fail "a crate's tests failed"

    # One bare-metal build keeps the daily floor honest without paying for all
    # three targets.  The other two join at p1; none is dropped.
    step "cargo build -p kernel --target x86_64-unknown-none"
    cargo build --offline -p kernel --target x86_64-unknown-none \
        || fail "the kernel does not build for x86_64-unknown-none"

    # The ratchets were p2 in the old layout.  They are cheap compared with a
    # doc or clippy rebuild, and a census that only runs in a release tier is a
    # census a contributor can break for weeks before anyone sees it.
    step "scripts/check-arch-fanout.sh"
    sh scripts/check-arch-fanout.sh || fail "an architecture gate outside arch/"

    step "scripts/check-layering.sh"
    sh scripts/check-layering.sh || fail "a dependency that crosses a layer upward"

    step "scripts/check-crate-tests.sh"
    sh scripts/check-crate-tests.sh || fail "a crate with no tests, or one whose tests fell"

    step "scripts/check-repo-integrity.sh"
    sh scripts/check-repo-integrity.sh \
        || fail "an ignored file is tracked, or a product is"

    step "scripts/check-ignored-files.sh"
    sh scripts/check-ignored-files.sh \
        || fail "an ignore rule hides a file that is not a build product"

    step "scripts/check-absent-list.sh"
    sh scripts/check-absent-list.sh \
        || fail "docs/roadmap.md sizes a module as absent that this tree has"
}

run_p1() {
    run_p0

    # The two checks that need a different compiler mode.  RFC 0028 moved them
    # out of the daily floor because rustdoc and clippy each rebuild the
    # workspace, but kept them in the static release tier because each has
    # found a defect no other step here finds.
    step "cargo doc --workspace"
    RUSTDOCFLAGS="-D warnings" cargo doc --offline --workspace --no-deps \
        || fail "a doc comment links to an item the crate does not have"

    step "cargo clippy --workspace"
    cargo clippy --offline --workspace --all-targets -- -D warnings \
        || fail "clippy"

    for machine in $MACHINES; do
        step "cargo clippy -p kernel --target $machine"
        cargo clippy --offline -p kernel --target "$machine" -- -D warnings \
            || fail "clippy for $machine"
    done

    # p0 builds x86_64 once; the release answer builds every kernel the tree
    # claims, so a machine that stopped compiling aarch64 or riscv64 cannot
    # hide behind the daily floor.
    for machine in aarch64-unknown-none riscv64gc-unknown-none-elf; do
        step "cargo build -p kernel --target $machine"
        cargo build --offline -p kernel --target "$machine" \
            || fail "the kernel does not build for $machine"
    done
}

run_p2() {
    run_p1

    # Every machine whose image this tree can boot is booted here, not just the
    # one whose console printed first.  aarch64 once printed four lines and
    # stopped while a gate that booted only x86_64 called that green, so the
    # boot tier names every machine with an image and every required line.
    if [ "$NO_BOOT" = "1" ]; then
        step "boot declined (VERIFY_NO_BOOT=1)"
        printf 'verify[%s]: boot declined (VERIFY_NO_BOOT=1), this run did not start an image\n' \
            "$VERIFY_TIER"
    else
        for machine in $BOOTABLE_MACHINES; do
            step "cargo xtask check --machine $machine"
            # The check default is sixty seconds, and the boot source records
            # that window losing one run in seven (tools/xtask/src/build.rs).
            # A longer window lets this gate finish the assertions it already
            # makes; it does not make any one of them weaker.
            cargo run --offline --quiet -p xtask -- check --machine "$machine" \
                --timeout 180 \
                || fail "the $machine image did not print its required lines"
        done
        # The unplug, and the device that comes back.  It is its own boot
        # because a removal during a boot compacts the block-device list under
        # the programs that read it.  Measured both ways; `tools/xtask/src/hotplug.rs`
        # states the reason in full.
        step "cargo xtask hotplug --machine x86_64"
        cargo run --offline --quiet -p xtask -- hotplug --machine x86_64 \
            || fail "the x86_64 machine did not survive an unplug and a re-insertion"
    fi
}

run_p3() {
    run_p2

    # The foreign judges: one per format, each mounting a volume the format's
    # own tool made and handing the result to that tool's checker.
    #
    # They are here and not in an earlier tier for a measured reason.  Every
    # one of them needs a tool this tree does not vendor -- `mkfs.exfat`,
    # `mkfs.btrfs`, `mke2fs`, `xorriso` -- so a tier that ran them would fail
    # on a machine that has no exfatprogs, and a gate that fails for a reason
    # the tree cannot fix is a gate people stop reading.  p3 is the full release
    # gate on a host where those tools are installed; the next paragraph is what
    # a host without them does.
    #
    # `VERIFY_NO_JUDGES=1` declines them, the way `VERIFY_NO_BOOT=1` declines
    # the image, and it prints a line so a green run cannot be mistaken for a
    # run that judged anything.  `scripts/ci.sh` sets it: a runner installs no
    # exfatprogs, and the alternative -- a check that skipped itself quietly
    # when its tool was missing -- is the shape every one of these scripts'
    # headers argues against.
    #
    # Why they belong in a tier at all, and the reason this was not obvious:
    # `scripts/check-exfat-image.sh` found five exFAT defects that its own
    # suite could not, because the fixtures wrote what the reader expected.
    # A judge outside every gate is a judge that runs once, in the session
    # that writes it, and then rots.  The list is the eleven that exist: ten
    # formats and the partition table.  A format with no judge is
    # `docs/roadmap.md`'s to record, not this loop's.
    if [ "$NO_JUDGES" = "1" ]; then
        step "foreign judges declined (VERIFY_NO_JUDGES=1)"
        printf 'verify[%s]: foreign judges declined (VERIFY_NO_JUDGES=1), this run mounted no foreign volume\n' \
            "$VERIFY_TIER"
    else
        for judge in btrfs ext4 fat32 ntfs iso9660 partition exfat xfs erofs f2fs squashfs; do
            step "scripts/check-$judge-image.sh"
            sh "scripts/check-$judge-image.sh" \
                || fail "the $judge driver did not satisfy the tool that owns the format"
        done
    fi
}

case "$VERIFY_TIER" in
    p0) run_p0 ;;
    p1) run_p1 ;;
    p2) run_p2 ;;
    p3) run_p3 ;;
esac

if timing_enabled; then
    elapsed=$(( $(date +%s) - VERIFY_STARTED ))
    printf 'verify[%s]: passed in %ss\n' "$VERIFY_TIER" "$elapsed"
else
    printf 'verify[%s]: passed\n' "$VERIFY_TIER"
fi
