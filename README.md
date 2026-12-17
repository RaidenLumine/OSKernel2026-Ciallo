# 源火内核 Protofire Kernel

A `no_std` bare-metal kernel for x86_64, aarch64, loongarch64 and riscv64,
written as a workspace of crates so that every part of it can be built and
tested on its own.

It is an independent kernel.  Other systems are read for what they got right and
not treated as the authority: where this tree follows a convention, the reason
is in the file that follows it.

## Building and running

Linux, x86_64.  One development host is supported and `rust-toolchain.toml` says
why: a tree that also carries Windows and macOS on Intel pays a cost that is not
the code, it is that every measurement has three answers, every script has a
shell-difference branch, and a defect that appears on one host is found by
whoever ran the gate there.

Three things are needed, and the first two are enough to **test** the tree:

```sh
# 1. The toolchain the tree pins.  rustup reads rust-toolchain.toml.
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh

# 2. `just` runs the recipes below.  It is not a build dependency: every recipe
#    is one line naming one command, and `scripts/verify.sh` is what a gate
#    actually runs, so a reader without `just` can copy the command out.
cargo install just        # or: apt install just / dnf install just

# 3. QEMU, only for the tiers that boot something.
#    `cargo test --workspace` and `sh scripts/verify.sh p0` need neither QEMU
#    nor a boot: they build every crate and run its tests on the host.
#
#    Debian / Ubuntu
apt install qemu-system-x86 qemu-system-arm qemu-system-misc
#
#    Fedora / RHEL
dnf install qemu-system-x86 qemu-system-arm qemu-system-misc
#
#    Arch Linux
pacman -S qemu-system-x86 qemu-system-arm qemu-system-misc
```

LoongArch needs `qemu-system-loongarch64`, and the local `p1` gate boots it.
The contest image pins QEMU 10.0.2, and the 2025 contest instructions name
QEMU 9.2.1; `cargo xtask check --machine loongarch64` prints its 31 required
lines on 9.2.1, 10.0.2 and 10.2.2.  With `-smp` above one, only CPU 0 runs:
the other CPUs wait until a kernel starts them, and this port starts none.
See [RFC 0027](docs/rfcs/0027-bring-up-a-loongarch64-machine.md).

```sh
just build-x86_64     # the image, into target/x86_64-unknown-none/debug/bootloader
just run-x86_64       # boot it and keep the serial output
just check-x86_64     # boot it and require what it prints
```

`just --list` shows every recipe.  A recipe is one line naming one command;
anything with an argument or a conditional lives in `tools/xtask`, which is Rust
so that its assertions can be tested without an emulator.  `cargo xtask
check-justfile`, run by the gate, refuses a recipe that breaks that rule or
omits or misspells the xtask subcommand or machine it runs, or misnames the
recipe.  Nothing in the gate *needs* `just`, `scripts/verify.sh` is what a gate
actually runs.

### A first change

The smallest useful contribution is a document correction: `docs/status.md` and
`docs/parity.md` state what the code does, and when the two disagree the code
is right and the document is the bug.  `sh scripts/verify.sh p0` proves a
document-only change without booting anything, because `check-docs` refuses a
citation that does not resolve and `check_source_headers` refuses a header that
names a path it is not at.

`CONTRIBUTING.md` is the list a change has to satisfy, `docs/fmts/` is the
format each kind of file is written in, and `MAINTAINERS` says who reviews what.

## The gate

```sh
sh scripts/verify.sh
```

That is `p0`, the daily floor: formatting, document and commit checks, every
crate's tests, the ratchets, and one bare-metal build.  `p1` adds rustdoc,
clippy in every configuration and the remaining kernel targets.  `p2` adds the
boot of every machine that has an image, not just the first one whose console
printed, and each machine's own claims.  `p3` adds the foreign judges.  RFC
0028 records why the expensive steps moved out of the default.

A census is a ratchet: it records a number, refuses growth, and refuses a
baseline row that no longer describes the tree.  Meeting one by recording a new
number is a change that argues for it in the baseline's own prose.

## Where to read next

- **Why is the tree shaped this way, and which crate may name which?**
  [`docs/architecture.md`](docs/architecture.md).
- **What is here, and why does it have the shape it has?**
  [`docs/parity.md`](docs/parity.md).
- **Which subsystems are in, which are not, and where is the code?**
  [`docs/status.md`](docs/status.md).
- **How does the asynchronous model work?**, [`docs/async_io.md`](docs/async_io.md).
- **What does a change have to satisfy?**, [`CONTRIBUTING.md`](CONTRIBUTING.md).
- **What may a contributor rely on, and what is review-only?**
  [`AGENTS.md`](AGENTS.md).
- **What does a gate refuse?**, the gate's own header comment.
- **What does the kernel enforce, and what does it not?**
  [`SECURITY.md`](SECURITY.md).
- **How is participation expected to go?**
  [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md).

## Contest submission

This copy of the tree is the submission for the 2026 OS Kernel contest,
middle-west and south China regional track.

- Design and analysis: [docs/contest/design-and-analysis.md](docs/contest/design-and-analysis.md).
- AI tool statement: [docs/contest/ai-usage.md](docs/contest/ai-usage.md).
- Module dependency audit: [docs/contest/module-dependency-audit.md](docs/contest/module-dependency-audit.md).
- Build environment: [Dockerfile](Dockerfile).
- Build entry point: [Makefile](Makefile), whose `all` target produces the
  `kernel-rv` and `kernel-la` ELFs the runner requires.  Both are the shared
  kernel now: `kernel-la` builds for `loongarch64-unknown-none` through the
  same bootloader path, with `arch/loongarch64` supplying the entry, UART,
  paging, trap frame, timer and DMA window.  On QEMU's LoongArch virt machine
  it finds the virtio block device on PCI, mounts the runner's EXT4 image,
  loads native LoongArch ELFs and reaches user mode.  The official QEMU's
  `xtask check --machine loongarch64` passes all 31 required boot lines.
  On the official full test disks, which hold `musl/` and `glibc/`, the
  kernel runs both `basic` groups and each scores 102/102 on RISC-V and on
  LoongArch.  On a local EXT4 disk holding the official basic programs all 32
  print their `START` and `END` markers and the guest powers itself off, on
  QEMU 10.0.2 and 10.2.2 alike, and the contest's judge gives LoongArch and
  RISC-V 102/102 each.  [The logs](docs/contest/evidence/README.md) are kept.
  It holds on a disk with the published contest image's EXT4 features,
  `metadata_csum` among them, and `e2fsck` finds nothing wrong with the disk
  afterwards.
  [RFC 0027](docs/rfcs/0027-bring-up-a-loongarch64-machine.md) records the
  decisions, evidence and remaining work.  Every LoongArch result here is
  single-CPU: `MAX_SECONDARY_HARTS = 0`, SMP is not implemented, and these runs
  do not cover the final's 8-core RISC-V / 12-core LoongArch BuildStorm
  workload.
- Demo video: not yet published.  The Baidu Netdisk share link and extraction
  code will be added here before the final submission.
- Official platform result record: not yet available.  The automated runner
  requires at least one complete functional and performance run; the local
  real-image result below is a self-test and does not replace that record.
- Local real-image self-test: 102/102 on each of the two basic groups
  (`basic-glibc` and `basic-musl`) on the official full disks and 102/102 on
  the local single-group disk, using the runner's toolchain, EXT4 layout and
  QEMU device arguments.  The measured trajectory
  was 76 (fix9 image), 80 (restoring an empty `mnt/` directory), 92 (Linux
  `wait4` and copy-on-write restoration of a fork's RWE page), 96 (per-task
  stdout line buffering), 100 (a process `clone` that resumes on a
  caller-supplied stack) and 102 (a heap fd number space with stdout aliases
  so `dup2(1, 100)` can be written to).  All 32 test points ran, the group
  markers were complete and QEMU exited with status 0.  This is a local
  measurement, not the official platform record.

The clone the runner makes has no hidden files.  The Makefile restores the
cargo configuration from `cargo-config.toml` and the vendor checksums from
`vendor-checksums/` before it builds.

## Licence

Source code is Apache-2.0; prose is CC BY-SA 4.0.  [`LICENSES/README.md`](LICENSES/README.md)
says which files fall on which side and why the split exists.
