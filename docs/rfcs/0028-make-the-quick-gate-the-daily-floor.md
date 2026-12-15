# RFC 0028: Make the quick gate the daily floor

- **Status:** Implemented
- **Author(s):** Raiden Lumine <2557597107@qq.com>
- **Date:** 2026-12-14
- **Supersedes:** none

## Summary

`sh scripts/verify.sh p3` takes more than ten minutes on a warm tree and about
sixteen minutes when it also boots every machine and runs the foreign judges.
That cost was measured in `.workbuddy/tmp/shorten-gate-p3-static.log` and in the
full p3 log kept while finishing the Linux ABI work.  The team's report is that
a gate this slow is a gate people avoid, so this RFC makes `p0` the default
daily floor: formatting, document and commit checks, workspace tests, the
ratchets, and one architecture build.  The expensive steps remain as explicit
release tiers rather than being deleted.

## Motivation

The gate is described in `AGENTS.md`, `CONTRIBUTING.md`, `README.md` and
`scripts/verify.sh`.  All four currently name `p3` as the floor, and `p3`
accumulates `p0`, `p1` and `p2`.  A contributor who follows the rule therefore
pays for every compilation mode and every image on every change.

Measured on `master` with warm artifacts:

| Step | Time |
|------|------|
| `cargo doc --workspace` | 2 m 09 s |
| `scripts/check-crate-tests.sh` | 40 s |
| `scripts/check-docs.sh` | 23 s |
| `scripts/check-comment-punctuation.sh` | 15 s |
| `cargo test --workspace` | 15 s |
| architecture and layering censuses | 11 s |
| formatting, RFC, commit and repository checks | under 10 s combined |

`cargo build --workspace` and the three per-target kernel builds each take
under a second with warm artifacts, but the first `cargo doc` and the first
clippy run each compile the workspace into a different mode, which is where
most of the cold ten minutes goes.  The boot and the eleven foreign judges add
the rest.  A rule nobody runs is a gate that rots; the tier layout has to make
the common case cheap before it asks anyone to run the expensive one.

## Current state

`scripts/verify.sh` defines four tiers and a contributor reaches them by
argument:

- `p0` runs formatting, source headers, comment punctuation, document
  citations, RFC invariants, commit messages, `cargo doc --workspace`, a host
  workspace build, three per-target kernel builds and `cargo test --workspace`.
- `p1` adds boots of x86_64, aarch64, riscv64, riscv64-aia and the x86_64
  hotplug run.
- `p2` adds six ratchet scripts: architecture fan-out, layering, per-crate
  tests, tracked-ignored files, ignored-untracked files and the absent list.
- `p3` adds clippy on the host and each bare-metal target, then the foreign
  judges.

`scripts/ci.sh` runs `p3` with both `VERIFY_NO_BOOT=1` and
`VERIFY_NO_JUDGES=1`, so CI already omits the image and the judges while still
paying for `cargo doc` and clippy.  `justfile` exposes `just verify tier="p0"`
and its comment still calls `p3` the release floor.

## Design

### The tiers

Keep four tiers and keep them cumulative, but move the expensive steps up:

- `p0` is the **daily floor** and the default when no argument is given.  It
  runs formatting, source headers, comment punctuation, document citations,
  RFC invariants, commit messages, `cargo test --workspace`, the six ratchet
  scripts, and a kernel build for `x86_64-unknown-none`.  The workspace build is
  dropped because `cargo test --workspace` already compiles every workspace
  member; one target build keeps the bare-metal path honest without asking for
  all three on every edit.
- `p1` is the **static release tier**.  It adds `cargo doc --workspace`, clippy
  on the host and every bare-metal target, and kernel builds for aarch64 and
  riscv64.
- `p2` is the **boot release tier**.  It adds every bootable machine and the
  x86_64 hotplug run.
- `p3` is the **full release tier**.  It adds the eleven foreign judges.

`VERIFY_NO_BOOT=1` and `VERIFY_NO_JUDGES=1` stay unchanged.  They still print
the line that distinguishes a declined step from a passing one.  A caller may
also set them on a lower tier; the switches are independent of the tier number.

`scripts/ci.sh` runs `p1` plus `check-commits.sh`.  CI therefore keeps the
static release checks and declines the two steps a runner cannot be trusted to
perform.  A contributor runs `sh scripts/verify.sh` or `sh scripts/verify.sh p0`
for the daily answer, and `p1`, `p2` or `p3` before the corresponding release
claim.

### What stays a failure

Moving a check to a later tier never makes it optional or weaker.  No tolerance
is widened, no ratchet is re-recorded, and no boot assertion is removed.  A red
tier still means the product is broken for the claim that tier makes.

## Alternatives

- **Keep `p3` as the floor and only optimise individual scripts.**  Rewriting
  `check-crate-tests.sh` to read one `cargo test -- --list` would save about
  thirty seconds, and a faster header or citation scan would save another
  twenty.  The ten-minute floor would still be ten minutes because the cost is
  dominated by separate doc, test and clippy compilation modes.  Those
  optimisations can happen later and are not this decision.
- **Run only the crates changed by `git diff`.**  This would be faster still,
  but a ratchet and a cross-crate dependency are exactly the defects a
  diff-local gate misses.  Selecting the work from the diff would add a new
  policy surface that itself needs testing.
- **Drop `cargo doc` and the foreign judges entirely.**  Both have found
  defects the compiler could not: a broken intra-doc link, and five exFAT
  defects that the format's own fixture suite missed.  Removing them would buy
  speed by giving up evidence the tree already paid for.

## Drawbacks

A contributor who only runs `p0` no longer gets clippy or documentation
build failures before review.  CI still runs `p1`, so those failures are
reported on the pull request, but they arrive later than they would have on a
local `p3`.  A claim that a change is release-ready now has to name the tier
that was run; "the gate is green" alone is ambiguous.

## Compatibility and migration

The numeric tiers keep their names, so commands that already say `p3` still
request the full release gate and still pass when it passes.  Only the default
and the contents of `p0`, `p1` and `p2` move.  Every document that calls `p3`
the floor changes in the same commit as the script: `AGENTS.md`,
`CONTRIBUTING.md`, `README.md`, `scripts/ci.sh` and `justfile`.  No on-disk
format, syscall ABI or machine image is affected.

## How this is proven

`sh scripts/verify.sh p0` passed in **1 m 40 s** on `shorten-gate`, down from
10 m 20 s for the old static `p3` run and about 16 m for the old full run.  The
remaining cost is dominated by `cargo test --workspace` and
`scripts/check-crate-tests.sh`; `check_source_headers` was rewritten from one
`sed` process per file to one Python pass, which alone removed about three
minutes.  `sh scripts/verify.sh p1` passed in **3 m 34 s**, and `p3` with the
boot and judges declined still reached both decline lines and passed, so the
tier dispatch is intact.  The full `p3` log must still show every boot, every
clippy configuration and every foreign judge unless a switch explicitly
declines it.  `scripts/check-docs.sh` and `scripts/check-rfcs.sh` pass after the
prose is updated.

## Unresolved questions

None.
