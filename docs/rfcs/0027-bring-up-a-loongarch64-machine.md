# RFC 0027: Bring up a LoongArch64 machine

- **Status:** Accepted
- **Author(s):** Raiden Lumine <2557597107@qq.com>
- **Date:** 2026-12-13
- **Supersedes:** none

## Summary

The contest submission must produce both `kernel-rv` and `kernel-la`, and the
public ranking appears to score the two machines together.  Today `kernel-la`
is a valid ELF whose entry point loops forever, so a LoongArch boot produces
no contest marker and no score.  This RFC decides to build a real, minimal
LoongArch64 machine path on a separate `la-impl` branch, reusing the existing
architecture-independent kernel, contest loader, virtio and EXT4 code.  The
RISC-V path stays frozen at its measured basic-group result while this work
is isolated.

## Motivation

`README.md` and `docs/contest/design-and-analysis.md` state that `kernel-la`
is a placeholder and that the LoongArch port is not implemented.  That was an
honest description when only the RISC-V machine was expected to carry the
score.  The ranking now indicates that projects are measured on both
machines, so the placeholder is a real scoring gap rather than an acceptable
limit.

The current file `contest/kernel-la.rs` is only `_start() -> loop {}`.
Booting it with the official image through `qemu-system-loongarch64` 10.0.2
times out and emits zero `START` and zero `END` markers.  A machine that
never reaches `kernel/src/contest.rs` cannot run a test point, whatever the
RISC-V side has already proved.

## Current state

- `Makefile` builds `kernel-rv` from the `bootloader` crate and `kernel-la`
  from a single `rustc` invocation over `contest/kernel-la.rs` with
  `contest/loongarch/linker.ld`.  The two paths do not share a kernel.
- `arch/src/lib.rs` is a routing layer of `cfg(target_arch)` re-exports.
  It selects implementation crates for x86_64, aarch64 and riscv64, but not
  LoongArch64.  The hooks a new machine must answer are listed there, and
  `arch/Cargo.toml` is where the choice is registered.
- `bootloader/src/main.rs` calls `kernel::kernel_main()` without naming a
  machine.  The architecture census keeps that file free of `target_arch`
  gates, so the new machine belongs under `arch/`, not in the bootloader.
- `kernel/src/boot.rs` is architecture-independent once the serial writer,
  boot information, paging root and halt hooks exist.
- `kernel/src/contest.rs` mounts the runner's EXT4 volume through
  `kernel/src/virtio_mmio.rs::find_block()`, scans `/contest/basic`, orders
  the programs by `run-all.sh`, and prints the group markers.  The virtio
  core already has both `MmioTransport` and `PciTransport`, and the block
  device accepts either.  The missing piece on LoongArch is discovering the
  device, not the driver.
- `kernel/src/loader.rs` checks `e_machine` against `arch::ELF_MACHINE`, so
  a LoongArch kernel must answer `EM_LOONGARCH` and can only execute ELFs
  actually built for that machine.
- `scripts/verify.sh` builds three kernel targets and boots the machines
  whose boot contracts exist in `tools/xtask`.  It has no LoongArch64 row
  yet.

## Design

The implementation is a new machine, not a second kernel.  A new
`arch/loongarch64` crate implements the same surface the other three
architecture crates implement, and `arch/src/lib.rs` selects it only for
`target_arch = "loongarch64"`.  No `target_arch` gate goes into `bootloader`,
`kernel` or `contest`.  The minimum honest surface is:

- an entry that establishes a stack, clears BSS, preserves the boot data the
  platform passes, and calls `protofire_entry`;
- a serial writer for kernel logs and program output, with the same
  quiet/log sink split the contest scanner relies on;
- a paging root and translation flush sufficient for identity mapping and
  device memory;
- boot information, PCI window answers and port stubs, so the existing PCI
  enumerator can find a virtio block device without inventing a second
  driver stack;
- a user context, trap entry and syscall exit path, with LoongArch syscall
  instruction and register shapes confined to `user_abi` and the new arch
  crate;
- `ELF_MACHINE = 258`, `halt()` and `shutdown()`.

The build changes with it.  `Makefile` switches `kernel-la` to the same
`cargo build -p bootloader --target loongarch64-unknown-none` path `kernel-rv`
uses, with the new linker script supplied through the target configuration.
The old single-file placeholder stays out of the build; it is replaced, not
aliased.

`kernel/src/contest.rs` gains a device-discovery fallback: keep the present
virtio-MMIO search first, then ask the architecture for a PCI virtio block
when MMIO reports none.  This is an answer-driven branch, not a
`target_arch` branch, so a machine that provides neither still reports the
volume as absent.  Loader policy, marker assembly, stdout line buffering and
process scheduling stay shared with the RISC-V path.

Work lands only on `la-impl`.  `master` is not merged into until the new
machine has its own build, boot, real-image and gate evidence.  A failure on
the branch is reverted there; it is never used to widen an existing gate.

## Alternatives

- **Keep the placeholder and accept the LoongArch score loss.**  This was
  reasonable when the scoring surface was believed to be RISC-V only.  The
  ranking evidence removes that premise, so it is no longer the cheaper
  option.
- **Print precomputed markers from `kernel-la`.**  Rejected.  It would not
  run a test point, would bypass every real path in `contest.rs` and
  `linux_abi.rs`, and is exactly the kind of claim this tree refuses to call
  verified.
- **Emulate the RISC-V test ELFs inside a LoongArch kernel.**  Rejected as a
  separate interpreter project with a much larger correctness surface.  The
  contest provides precompiled ELFs, and this RFC does not assume control
  over how they are built.
- **Wait for official clarification before touching the tree.**  Rejected as
  a total response.  The compile and boot path is independent of that answer
  and can be built and measured now; the scoring consequence remains an
  explicit unresolved question below.

## Drawbacks

This adds a fourth architecture crate and a fourth set of gate baselines.
Every new hook is another place where a plausible-looking implementation can
exist without being executed, which is the recurring failure this tree gates
against.  The LoongArch boot contract, UART and PCI discovery must be proved
from QEMU output rather than inferred from the RISC-V machine.

The RISC-V path stays untouched, but the shared `kernel` and `contest` code
gains one device-discovery fallback.  That fallback must be covered by a test
that fails when it is removed, or it becomes an unmeasured branch in the
满分 path.

## Compatibility and migration

No on-disk format, syscall number or existing machine behaviour changes.
`kernel-rv`, the EXT4 volume, the basic group marker grammar and the Linux
translation layer stay as they are.  The only build-visible change is that
`kernel-la` becomes a real bootloader-built ELF; the file name and the
`make all` contract remain identical.

Documents that currently call LoongArch a placeholder must move in the same
change that makes the claim false.  `docs/status.md` records the new machine
with its boot evidence, and `docs/roadmap.md` keeps only the state and the
decision.  The gate baselines move in the commits that add the code they
count, with their argument in the baseline prose.

## How this is proven

The branch is complete only when each of the following has been observed:

1. `cargo build -p bootloader --target loongarch64-unknown-none` succeeds,
   and `make all` produces both `kernel-rv` and `kernel-la` from the same
   build rule family.
2. `qemu-system-loongarch64 -kernel kernel-la ...` reaches the shared kernel
   handshake line and a serial line that only the new serial hook can emit.
3. The LoongArch kernel mounts the runner volume and reaches
   `contest::mount_and_scan()` on the real EXT4 image; a log line from that
   function is the evidence.
4. The basic programs produce whole `========== START ... ==========` and
   `========== END ... ==========` marker pairs through `linux_abi.rs`, not
   from a precomputed string.
5. The official image is used for a full 32-point run, with a saved log and
   score file named in the branch's closing document.
6. `sh scripts/verify.sh p3` passes with the new build target.  A boot row is
   added to `p1` only after an xtask machine contract has real required
   lines, so the gate never calls an unbooted machine green.

Anything short of item 4 is a bring-up result, not a contest result.

## Unresolved questions

- Does the official runner supply a LoongArch-built `fs.img`, or the same
  RISC-V ELFs used for the local image?  The local image contains UCB
  RISC-V ELFs, which a LoongArch kernel cannot execute.  If the runner does
  not supply native LoongArch ELFs, no kernel-only change can score those
  points, and this RFC's implementation still stops honestly at the mount
  and machine-evidence stage.
- What are the exact LoongArch virt UART, PCI ECAM and interrupt answers
  under the runner's QEMU version?  These are measured on the branch before
  they are written as constants.
- Does the ranking weight LoongArch equal to RISC-V?  This decides how much
  further work the branch justifies after the first boot passes.
