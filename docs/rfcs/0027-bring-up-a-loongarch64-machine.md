# RFC 0027: Bring up a LoongArch64 machine

- **Status:** Accepted
- **Author(s):** Raiden Lumine <2557597107@qq.com>
- **Date:** 2026-12-13
- **Supersedes:** none

## Summary

The contest submission must produce both `kernel-rv` and `kernel-la`, and the
public ranking scores both machines across the suite, libc and architecture
matrix.  Today `kernel-la` boots and prints a serial handshake, but it does
not yet reach a contest marker.  This RFC decides to build a real, minimal
LoongArch64 machine path on a separate `la-impl` branch, reusing the existing
architecture-independent kernel, contest loader, virtio and EXT4 code.  The
RISC-V path stays frozen at its measured basic-group result while this work
is isolated.

## Motivation

`README.md` and `docs/contest/design-and-analysis.md` used to call `kernel-la`
a placeholder.  That was honest when only the RISC-V machine was expected to
carry the score.  The public ranking lists the same suites with both glibc
and musl on both RISC-V and LoongArch, plus a rank column, so LoongArch is a
real scoring gap rather than an acceptable limit.

The first placeholder test produced zero `START` and zero `END` markers under
`qemu-system-loongarch64` 10.0.2.  The bring-up proof in this branch now
boots the same machine and emits one serial handshake line.  A machine that
never reaches `kernel/src/contest.rs` still cannot run a test point, whatever
the RISC-V side has already proved.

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
  the programs by the runner's run-all script, and prints the group markers.
  The virtio
  core already has both `MmioTransport` and `PciTransport`, and the block
  device accepts either.  The missing piece on LoongArch is discovering the
  device, not the driver.
- `kernel/src/loader.rs` checks `e_machine` against `arch::ELF_MACHINE`, so
  a LoongArch kernel must answer `EM_LOONGARCH` and can only execute ELFs
  actually built for that machine.
- `scripts/verify.sh` builds three kernel targets and boots the machines
  whose boot contracts exist in `tools/xtask`.  It has no LoongArch64 row
  yet.

## Bring-up evidence

`make kernel-la` now builds a real LoongArch ELF from `contest/kernel-la.rs`
with the existing `contest/loongarch/linker.ld`.  The entry installs a stack
from `.bss` in inline assembly before entering Rust, and the Rust side writes
a handshake line to the NS16550A at `0x1fe001e0`.  That address and the PCIe
ECAM window at `0x20000000` were read from the device tree of QEMU's
LoongArch virt machine in the official image, not assumed from another port.

The observed log is `/tmp/realdisk/la-bringup.log`:

```
Ciallo LoongArch bring-up
PCI bus 0: dev 00000000 id 00081b36 dev 00000001 id 10001af4 dev 00000002 id 10011af4
```

The same ELF also walks PCI bus 0 through ECAM and prints each live function's
configuration ID.  Device 2 reports vendor `1af4` and device `1001`, the
transitional virtio block function produced by the runner's
`-device virtio-blk-pci`.  This proves the host bridge window and the config
read path.

`contest/kernel-la.rs` now goes one step further and reads the runner's
volume.  The device's BAR4 reads back a type-only value, so no firmware
assigned it an address: the image probes the BAR's size (`0x4000`), assigns
an address inside the device-tree PCI memory window at `0x40000000`, and sets
the command register's memory-space and bus-master bits.  It then walks the
virtio capability list (all four types in BAR4, notify multiplier `4`),
negotiates `VIRTIO_F_VERSION_1`, sizes queue 0 at 256 entries, and submits one
read for LBA 2, where EXT4 puts its superblock.  The observed log is
`/tmp/realdisk/la-readsb.log`:

```
blk bar4 size=0000000000004000
blk bar4=000000004000000c cmd=00100006
virtio caps=07 common_bar=04 notify_mult=00000004
blk features=00000101:30006e54
blk features_ok=0b
blk sectors=0000000000010000
blk queue_size=0100 notify_off=0000
blk used=0001 spins=000000000000026a status=00
ext4 magic=ef53
```

The device reports `status=00` for the request and the two bytes at the
superblock's magic offset read `ef53`, little-endian `0xEF53`, matching
`fs/src/ext4/constants.rs`.  Every constant used here was measured on this
machine: UART and ECAM from the device tree, BAR and capability offsets from
the device's own configuration space.  Queue buffers are page aligned, which
the first attempt lacked: that one published a descriptor table at an
unaligned address and the device never completed the request.

## Mount, ELF load and markers

The next step keeps the virtio transport but moves the volume onto the tree's
own `fs` crate, so directory enumeration and file reads are the code the
filesystem's own tests exercise rather than a second reader.  Two shared
crates needed a LoongArch answer first: `abi::ELF_MACHINE` gained its fourth
arm, `258`, beside the three the fanout baseline already records; and `sync`'s
spinlock needs `arch::interrupts`, so `arch/loongarch64` implements
`save_and_disable` and `restore` from `CRMD.IE`, bit 2 of CSR 0x0, with a
host no-op arm the crate's test can run.  The `la-kernel` binary owns the
bring-up ELF, its own virtio driver, its `syscall` trap handler and the marker
lines; `Makefile` builds it with the same cargo family as `kernel-rv`.

Three defects were found and fixed in the same boots that proved the path.
The queue buffer was one page while the code writes its available and used
rings at `+0x1000` and `+0x2000`: the linker put `CAPACITY` at `+0x1000`, and
the device reported `virtio: zero sized buffers are not allowed` until the
buffer covered three pages.  The available ring's `idx` and the used ring's
`idx` are cumulative, so every request after the first returned immediately
with the previous request's status; each request now advances the available
index and waits for the used index to move.  The assembled selftest's first
`PT_LOAD` carried the ELF header at its `e_entry`, so the CPU executed
`\x7fELF` and raised `EXCCODE_INE` (13) until `p_offset` skipped the header and
program header.

The observed log is `.workbuddy/tmp/la-elf-run9.log`, from the official image's
`qemu-system-loongarch64` 10.0.2 against a fresh EXT4 disk with `/basic`:

```
ext4 mounted at /contest
no native loongarch elf on this disk; using assembled selftest
========== START la-selftest ==========
LA userspace hello
========== END loongarch ==========
```

`START` is emitted only after an ELF's `PT_LOAD` segments are copied into the
direct-mapping window and control reaches its entry; `LA userspace hello` is
the program's own `write(1, ...)` arriving through the `syscall` trap; `END` is
the handler's response to `exit(93)`.  None of the three lines is a
precomputed string.  `sh scripts/verify.sh p3` passes with both new crates and
the LoongArch build target in the tree.

This is still a bring-up proof, not the final architecture and not a contest
result.  The virtio transport here is a minimal in-file implementation that
proves the machine can drive the disk; the `Design` section below keeps the
decision to reuse the tree's `PciTransport` and shared EXT4 code once the new
architecture crate exists.  QEMU exits only because the observation timeout
kills it.  No marker is printed and none is claimed.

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

- Does the official runner supply native LoongArch ELFs?  The public ranking
  shows scored LoongArch entries across the suite and libc matrix, which is
  strong evidence that it does.  The local image still carries RISC-V ELFs,
  so a full local marker run needs a LoongArch-built volume.  The branch
  proceeds on that inference and records the local limitation honestly.
- What are the exact LoongArch virt UART, PCI ECAM and interrupt answers
  under the runner's QEMU version?  These are measured on the branch before
  they are written as constants.
- Does the ranking weight LoongArch equal to RISC-V?  This decides how much
  further work the branch justifies after the first boot passes.
