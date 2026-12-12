# Design and Analysis for the OS Kernel Contest

This document is the contest-facing design and analysis statement.  It points
to the developer documents in `docs/` rather than repeating them; where this
document and the code disagree, the code is the authority.

## Scope and current status

The submitted tree implements a `no_std` kernel for RISC-V 64.  It has a memory
manager, a process model, a filesystem layer with ten filesystem drivers, a
network stack, a virtio PCI driver set, a syscall ABI, and two user programs
built into the boot image.  The build produces `kernel-rv` from `Makefile`.

The LoongArch image, `kernel-la`, is a placeholder ELF only.  The port is not
implemented.  This is stated here so that the delivered files are not read as
a claim of a second working machine.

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

The contest runner mounts an EXT4 image containing precompiled ELF test
programs and test scripts whose names end in _testcode.sh on a virtio block
device.  The kernel
must scan that image, run the test points in series, print the group markers
and results, then shut down.  The RISC-V machine now discovers the runner's
virtio MMIO functions from the device tree, drives a legacy MMIO block device,
mounts the external EXT4 volume at `/contest`, lists its scripts, and prints
the group markers around what it could do with each one.

Execution is now wired.  The scan records the static ELF programs it finds;
once the scheduler is installed, each is started as a Linux-mode task.  The
image is relocated from its `0x1000` link address into the user window, its
initial stack is written as `argc`/`argv`, and its `ecall`s pass through a
translation layer that maps the Linux number and errno and serves stdout
writes from the serial console.  A QEMU boot with the runner's own device
arguments shows a precompiled static ELF print its output, which is the
evidence that this path ran rather than merely compiled.

The scope is the basic calls: read, write, openat, close, brk, mmap, exit,
yield, sleep, getpid, clone-as-fork and their neighbours.  Thread and mutex
points that need true clone semantics and user TLS are not served, and an
unmapped number answers the Linux `ENOSYS` rather than a fabricated result.
`docs/rfcs/0026-serve-the-linux-user-abi.md` records what is covered and what
remains open.

`docs/contest/ai-usage.md` records the AI tools used and how they were used.
`sh scripts/verify.sh p3` is the gate a change has to pass.
