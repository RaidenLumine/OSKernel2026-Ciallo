# Design and Analysis for the OS Kernel Contest

This document is the contest-facing design and analysis statement.  It points
to the developer documents in `docs/` rather than repeating them; where this
document and the code disagree, the code is the authority.

## Scope and current status

The submitted tree implements a `no_std` kernel for RISC-V 64 and LoongArch
64.  It has a memory manager, a process model, a filesystem layer with ten
filesystem drivers, a network stack, a virtio PCI driver set, a syscall ABI,
and three user programs built into the boot image (`init`, `shell` and
`service_manager`).
The build produces `kernel-rv` and `kernel-la` from `Makefile`.

The LoongArch image, `kernel-la`, is now the shared kernel built for
`loongarch64-unknown-none`, not a second syscall handler beside it.  An
`arch/loongarch64` crate supplies the entry, UART, page walker and TLB refill,
trap frame, one-shot timer and DMA address translation; the machine-neutral
kernel, filesystem and virtio drivers are the same crates the other three
architectures use.  On QEMU's LoongArch virt machine it finds the virtio
block function on PCI, assigns its BAR, mounts the runner's EXT4 image and
loads native LoongArch ELFs into user mode.  Its xtask machine contract passes
31 required boot lines under the contest image's QEMU 10.0.2 and under 10.2.2.
On a local EXT4 disk with the published image's features, `metadata_csum`
among them, all 32 official basic programs
reach their `END` marker; `docs/status.md` states what that does not cover.
[RFC 0027](../rfcs/0027-bring-up-a-loongarch64-machine.md) records the
measured decisions and the evidence.

## Design decisions

One rule governs the shape of the tree: a crate may depend only on crates in a
lower layer.  `docs/architecture.md` gives the reasons and
`scripts/layering.txt` is the measured list the gate enforces.  The cost of
that rule is many small crates; the return is that a driver, a filesystem, and
the scheduler can be tested without booting a machine, which is how the
kernel's defects were found.

Three decisions are worth naming for a reader of the submission.

- The boot image is an ELF, not a raw binary.  QEMU's RISC-V `virt` machine
  loads the ELF segments at their physical addresses and OpenSBI enters the
  kernel in S mode with the device tree in `a1`.  The linker script is
  `arch/riscv64/linker-riscv64.ld`.
- Dependencies are vendored.  `vendor/` holds the sources of every registry
  crate and `docs/status.md` records the offline build check.  The contest
  clone drops hidden files, so `Makefile` restores the cargo configuration
  from `cargo-config.toml` and the checksum files from `vendor-checksums/`.
- The syscall ABI is the tree's own, defined in `abi/src/number.rs`.  A
  per-task mode and a translation layer let a second class of task speak the
  Linux riscv64 ABI the contest's precompiled programs use; the two share the
  trap path and the handlers.  RFC 0026 records the decision.

## Implementation focus

`docs/status.md` is the per-machine census of what runs and the boot lines
that prove it.  `docs/parity.md` explains why each subsystem has its current
shape.  The areas that received the most work are the scheduler and its
address-space handling, the filesystem drivers and their foreign-tool
checks, and the serial log that the gate reads line by line.

The foreign-tool checks matter to the design: each filesystem image is built
by that format's own tool and then read by that tool's checker, so the driver
is not tested only against fixtures the kernel made itself.  The scripts are
named `scripts/check-btrfs-image.sh` through `scripts/check-squashfs-image.sh`.

## Problems and solutions

The full record is in `docs/status.md` under its defect sections.  Three
examples show the method.

- An offline build failed on a fresh clone because the registry cache was
  assumed warm.  The sources were vendored and the gate was changed to build
  with an empty cargo home.
- Several filesystem drivers passed their own fixtures while misreading
  volumes made by other tools.  The foreign judges were added, and each
  caught a real layout defect.
- A machine that booted and printed four lines could pass a gate that only
  checked the first line.  The gate now boots every machine with an image and
  asserts each machine's own lines.

## Contest interface and what remains

The contest runner mounts an EXT4 image on a virtio block device.  The
image holds one directory per C library, `musl/` and `glibc/`, and each holds
a `<group>_testcode.sh` per test group beside the group's programs.  The
kernel must scan that image, run the test points in series, print the group
markers and results, then shut down.  The RISC-V machine discovers the
runner's virtio-MMIO functions from the device tree, drives a legacy MMIO
block device, and mounts the external EXT4 volume at `/contest`.  The scan
looks for basic_testcode.sh at the volume's root and in each directory
directly below it.  It reads the group's name from that script's own `GROUP
START` line (`basic-musl`, `basic-glibc`), because the runner scores each
group under that name.  It then queues the group's START marker, the ELFs in
the group's `basic/` directory in the order its run-all.sh lists them, and
the END marker.  Every other group's script needs a shell, so those groups are
not run and get no markers.  Before the first program starts, the volume is
also mounted at `/`, because the runner's programs expect its paths:
`test_chdir` reads `/glibc/basic/test_chdir` into a 30-byte buffer, and the
same path under `/contest` did not fit.  The queue is serial, so one program's
marker cannot interleave with another's output.  Kernel log writes are muted
while a point runs; only program output and the group markers reach the
runner's serial reader.
When the queue empties, the boot powers off through SBI SRST and QEMU exits
with status 0.

Execution is wired end to end.  Each test ELF is started as a Linux-mode task
with its working directory set to the image's directory and descriptors 0, 1
and 2 reserved as standard streams.  The loader has a contest policy because
the real image does not match the hand-built fixture used at first: 30 of the
32 basic ELFs have a single writable/executable LOAD segment, and the other
two carry a `PT_INTERP` header although their dynamic section needs no
relocation.  Strict native loading keeps refusing both shapes; the contest
path accepts them and relocates the `0x1000` link address into the user window.
The program's `ecall`s pass through a translation layer that maps Linux
numbers and errno, reshapes argument tails the contest libc leaves stale,
and serves stdout, `fstat`, `getdents64`, `brk` and `munmap` with Linux answer
shapes.  A corrupted TLSF free-block size found while scanning the image is
now rejected inside the allocator rather than masked by the scan filter.

A complete run with the runner's own toolchain and device arguments executed
all 32 points and scored 76/102 on the fix9 image; restoring an empty `mnt/`
directory raised it to 80/102, serving Linux `wait4` with a written `wstatus`
plus restoring a fork's pre-existing RWE page raised it to 92/102, per-task
stdout line buffering raised it to 96/102, a process `clone` that resumes on
the caller's stack raised it to 100/102, and a heap fd number space with stdout
aliases raised it to 102/102.  A `clone` that shares memory or a TLS still
answers `ENOSYS`; threads remain out of scope.  The descriptor slot pool stays
at 64 while the per-process number space is a heap table, which is how
`dup2(1, 100)` works without the boot-stack regression an inline enlargement
caused.  `docs/rfcs/0026-serve-the-linux-user-abi.md` records the ABI decision.

`docs/contest/ai-usage.md` records the AI tools used and how they were used.
`sh scripts/verify.sh` is the daily gate a change has to pass; `p2` and `p3`
are the release tiers with boots and foreign judges.
