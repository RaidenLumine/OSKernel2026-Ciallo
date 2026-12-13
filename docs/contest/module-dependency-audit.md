# Contest module dependency audit

Status: read-only audit. This document changes no code and no gate baseline.
It answers the second issue in the contest cleanup list, which asks for a
dependency audit before deleting modules that look unnecessary for the contest.

## Scope

The proposal was to remove the non-contest architectures and the extra
filesystem drivers, leaving a single RISC-V path and one LoongArch placeholder.
The audit below records what each module is connected to, so a deletion can be
judged against the whole tree rather than against the module directory alone.

The source of truth was the repository itself: `scripts/verify.sh`, the gate
baselines, the crate manifests, and the contest-facing documents. No claim here
depends on a leaderboard screenshot or on an unrun judge.

## Result

Do not delete any of the listed modules in this round. The deletion cost is a
set of gate-baseline and document changes that a code-pass-rate run does not
pay back, and the breadth is part of the design document that the contest
scores separately.

## Architecture modules

| Module | Code | Gate touchpoints | Document touchpoints | Verdict |
| --- | --- | --- | --- | --- |
| x86_64 | `arch/x86_64`, `bootloader/src/main.rs` | `scripts/verify.sh` boots and hotplugs it, `scripts/arch-fanout-baseline.txt`, `scripts/layering.txt`, `scripts/crate-tests-baseline.txt` | `CONTRIBUTING.md`, `docs/architecture.md`, `docs/status.md`, `docs/contest/design-and-analysis.md` | Keep |
| aarch64 | `arch/aarch64` | `scripts/verify.sh` builds and boots it, all three baselines above | `CONTRIBUTING.md`, `docs/architecture.md`, `docs/status.md`, `docs/contest/design-and-analysis.md` | Keep |
| riscv64 | `arch/riscv64` | `scripts/verify.sh` builds it, all three baselines above | `docs/status.md`, `docs/contest/design-and-analysis.md` | Keep, this is the scored path |

Deleting `arch/x86_64` is not a directory removal. The p1 boot tier starts an
x86_64 machine and runs a hotplug check against it, so `scripts/verify.sh`
would need a replacement boot machine first. The architecture census in
`scripts/arch-fanout-baseline.txt`, the dependency census in
`scripts/layering.txt` and the test census in
`scripts/crate-tests-baseline.txt` each record a count that would move. The
same is true of `arch/aarch64`, whose boot is a separate p1 case.

## Filesystem modules

Each entry below has a foreign judge in `scripts/verify.sh`: the judge mounts a
volume written by that format's own tool and checks the driver against it. A
deletion therefore has to remove the judge as well, or leave a gate that names
a tool the tree no longer satisfies.

| Module | Code | Judge | Document touchpoints | Verdict |
| --- | --- | --- | --- | --- |
| btrfs | `fs/src/btrfs` | `scripts/check-btrfs-image.sh` | `docs/status.md`, `docs/roadmap.md`, `docs/contest/design-and-analysis.md` | Keep |
| erofs | `fs/src/erofs` | `scripts/check-erofs-image.sh` | same three documents | Keep |
| exfat | `fs/src/exfat` | `scripts/check-exfat-image.sh` | same three documents | Keep |
| ext4 | `fs/src/ext4` | `scripts/check-ext4-image.sh` | same three documents | Keep, the contest image uses it |
| f2fs | `fs/src/f2fs` | `scripts/check-f2fs-image.sh` | same three documents | Keep |
| fat32 | `fs/src/fat32` | `scripts/check-fat32-image.sh` | same three documents | Keep |
| iso9660 | `fs/src/iso9660` | `scripts/check-iso9660-image.sh` | same three documents | Keep |
| ntfs | `fs/src/ntfs` | `scripts/check-ntfs-image.sh` | same three documents | Keep |
| squashfs | `fs/src/squashfs` | `scripts/check-squashfs-image.sh` | same three documents | Keep |
| xfs | `fs/src/xfs` | `scripts/check-xfs-image.sh` | same three documents | Keep |

The fs crate also shares `fs/src/block_cache.rs`, `fs/src/vnode.rs` and
`fs/src/volume.rs` across these drivers. Removing one driver does not remove
its share of the common code, so the size win is smaller than the directory
listing suggests.

## Why breadth stays

The 2026 technical proposal weights code pass rate at 40 percent, documents at
20 percent, document and comment engineering style at 20 percent, the AI
statement at 10 percent, and the demo video at 10 percent. Sixty percent is
therefore about what the submission explains and how it is presented. The
multi-architecture and multi-filesystem work is documented evidence in
`docs/contest/design-and-analysis.md`, and the gate that proves it is the
reason that document can make the claim.

Deleting a module cannot raise the code pass rate of the runner. It can only
remove a working capability and force edits to `scripts/verify.sh`, the three
census baselines, `CONTRIBUTING.md`, `docs/status.md`, `docs/roadmap.md` and
`docs/contest/design-and-analysis.md`. Each edit is a chance to break a gate
that currently passes.

## When to revisit

Revisit a module only when the official runner has shown that its path never
executes and a dedicated branch can land all of the following in one change:

- the code removal;
- the matching edits to `scripts/verify.sh` and the three census baselines;
- the matching edits to every document listed above;
- a full green `scripts/verify.sh p3` run after those edits.

Until then, the audit records the dependency map and recommends no deletion.
