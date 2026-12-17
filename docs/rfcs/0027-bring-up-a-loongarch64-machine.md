# RFC 0027: Bring up a LoongArch64 machine

- **Status:** Implemented
- **Author(s):** Raiden Lumine <2557597107@qq.com>
- **Date:** 2026-12-13
- **Supersedes:** none

## Summary

The contest submission must produce both `kernel-rv` and `kernel-la`, and the
public ranking scores both machines across the suite, libc and architecture
matrix.  This RFC decided to build a real LoongArch64 machine path on a
separate `la-impl` branch, reusing the architecture-independent kernel,
contest loader, virtio and EXT4 code.  The branch has since moved `kernel-la`
from a serial handshake to that shared kernel: it mounts EXT4, loads native
LoongArch ELFs and enters user mode.  Current status and the remaining score
gap are recorded in `docs/status.md`, not in this decision record.

## Motivation

`README.md` and `docs/contest/design-and-analysis.md` used to call `kernel-la`
a placeholder.  That was honest when only the RISC-V machine was expected to
carry the score.  The public ranking lists the same suites with both glibc
and musl on both RISC-V and LoongArch, plus a rank column, so LoongArch is a
real scoring gap rather than an acceptable limit.

The first placeholder test produced zero `START` and zero `END` markers under
`qemu-system-loongarch64` 10.0.2.  The branch has since reached
`kernel/src/contest.rs`, native ELF entry and all 32 `END` markers locally.
A machine that never
reaches the contest scanner cannot run a test point, whatever the RISC-V side
has already proved.

## Current state

This decision was written when LoongArch was only a serial handshake.  The
tree has since implemented it (merged into `master` on 2026-12-15):

- `Makefile` builds both `kernel-rv` and `kernel-la` with
  `cargo build -p bootloader --target <triple>`.  The old single-file image
  is out of the build; both file names now come from the shared kernel.
- `arch/src/lib.rs` is a routing layer of `cfg(target_arch)` re-exports and
  selects implementation crates for x86_64, aarch64, riscv64 and
  LoongArch64.  The hooks a machine must answer are listed there, and
  `arch/Cargo.toml` registers the choice.
- `bootloader/src/main.rs` calls `kernel::kernel_main()` without naming a
  machine.  The architecture census keeps that file free of `target_arch`
  gates, so the new machine belongs under `arch/`, not in the bootloader.
- `kernel/src/boot.rs` is architecture-independent once the serial writer,
  boot information, paging root and halt hooks exist.
- `kernel/src/contest.rs` mounts the runner's EXT4 volume through the
  virtio-MMIO search first and a PCI virtio-block fallback second, scans
  `/contest/basic`, orders programs by the runner's run-all script, and
  prints the group markers.  Discovery is answer-driven, not
  architecture-named.
- `kernel/src/loader.rs` checks `e_machine` against `arch::ELF_MACHINE`, so
  the LoongArch kernel answers `EM_LOONGARCH` and only executes ELFs built
  for that machine.
- `scripts/verify.sh` builds four kernel targets and boots the machines
  whose boot contracts exist in `tools/xtask`.  LoongArch64 has an xtask
  machine contract and a required-line list, and is in `BOOTABLE_MACHINES`.

## Historical bring-up evidence

The following two logs are the historical bring-up evidence from the early
single-file image.  They are kept because the hardware facts they measured
still hold: that image installed a stack from `.bss` in inline assembly and
wrote a handshake line to the NS16550A at `0x1fe001e0`; the UART and the PCIe
ECAM window at `0x20000000` were read from QEMU's LoongArch virt device tree
in the official image, not assumed from another port.  `make kernel-la` no
longer uses that image; the current build is the shared kernel described
below.

The observed log was `/tmp/realdisk/la-bringup.log`:

```
Ciallo LoongArch bring-up
PCI bus 0: dev 00000000 id 00081b36 dev 00000001 id 10001af4 dev 00000002 id 10011af4
```

The same ELF also walks PCI bus 0 through ECAM and prints each live function's
configuration ID.  Device 2 reports vendor `1af4` and device `1001`, the
transitional virtio block function produced by the runner's
`-device virtio-blk-pci`.  This proves the host bridge window and the config
read path.

That early image then read the runner's volume.  The device's BAR4 reads back
a type-only value, so no firmware
assigned it an address: the image probes the BAR's size (`0x4000`), assigns
an address inside the device-tree PCI memory window at `0x40000000`, and sets
the command register's memory-space and bus-master bits.  It then walks the
virtio capability list (all four types in BAR4, notify multiplier `4`),
negotiates `VIRTIO_F_VERSION_1`, sizes queue 0 at 256 entries, and submits one
read for LBA 2, where EXT4 puts its superblock.  The observed log was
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

The next step moved the volume onto the tree's own `fs` crate, so directory
enumeration and file reads are the code the filesystem's own tests exercise
rather than a second reader.  Two shared crates needed a LoongArch answer
first: `abi::ELF_MACHINE` gained its fourth arm, `258`, beside the three the
fanout baseline already records; and `sync`'s spinlock needs
`arch::interrupts`, so `arch/loongarch64` implements `save_and_disable` and
`restore` from `CRMD.IE`, bit 2 of CSR 0x0, with a host no-op arm the crate's
test can run.  The first implementation put the virtio driver, trap handler
and marker lines in the `la-kernel` binary; that implementation has since
been replaced by the shared `bootloader` + `kernel` path recorded in
"Current state".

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
precomputed string.  `VERIFY_NO_BOOT=1 sh scripts/verify.sh p3` passes with both
new crates and the LoongArch build target in the tree, including the eleven
foreign format judges.  At that point the full boot tier was still red on
x86_64's greeting read; "How this is proven" records how that was closed.

To answer the unresolved question about native LoongArch programs, the
upstream `2025_multiarch` branch was sparse-fetched and its `basic/user`
built for `ARCH=loongarch64` with the runner image's
`loongarch64-linux-musl` 13.2.0 toolchain.  It makes 36 ELFs, all
`EM_LOONGARCH` with the tree's expected syscall numbers.  Copying the real
`write` program into `/basic` and booting the same image gives
`.workbuddy/tmp/la-real-write.log`:

```
ext4 mounted at /contest
basic/write size=00008b68
running native elf /basic/write
========== START write ==========
========== START test_write ==========
Hello operating system contest.
========== END test_write ==========
========== END loongarch ==========
```

Those four inner lines are the contest program's own output: its `TEST_START`
and `TEST_END` markers and its `write(1, ...)` body, not strings from the
bring-up image.  Running `getpid` from the same build reaches its
`TEST_START` and then asserts, because the trap handler answers only
`write(64)` and `exit(93)`; the log is `.workbuddy/tmp/la-real-getpid.log`.
That measured boundary is why this is still a bring-up proof and not a
contest result: one real test point executes, and the remaining tests need
the Linux syscall layer ported behind the trap rather than a second
precomputed marker.

That early image used a minimal in-file virtio transport to prove the machine
could drive the disk.  The shared kernel now uses the tree's `PciTransport`
with LoongArch DMA translation and the same EXT4 code as the other machines,
as the `Design` section below decided.  Those observation runs ended on the
timeout rather than by guest shutdown.

## Timer and wait contract

The LoongArch timer is a **clockevent only**.  `timer_frequency()` reports
QEMU's fixed 100 MHz constant timer, and `arm_timer()` writes a one-shot
countdown.  Periodic reload was tried first: QEMU reloaded `TVAL` immediately
after the handler's `TINTCLR`, so the boot took a continuous storm of timer
traps.  The line's
`raise_interrupt()` therefore answers `false`: this bring-up has no
software-injected external interrupt to raise, and `tick::bring_up()` proves
the timer by reading the countdown rather than by injecting a trap into
kernel mode.

`TCFG` holds the count in place, with its low two bits read as zero because
the enable and periodic bits sit there.  The first version shifted the count
left by two.  Read back from `TVAL`, a request for 10,000,000 ticks had armed
40,000,000, so every slice and every scheduler tick was four times too long.

The two clock roles are separate.  `TVAL` (CSR 0x42) counts **down** and
reloads, so it is only the clockevent's countdown.  The shared deadline code
asks whether `now >= deadline` and needs a counter that counts up; QEMU's
`rdtime.d` provides one at the same fixed 100 MHz and is not reloaded when the
clockevent is re-armed.  `clock_frequency()` therefore answers
`Some(100_000_000)` and `timer_counter()` reads that stable counter, so
monotonic-time calls have real units and deadlines remain reachable.  The
bounded turn fallback stays as a ceiling for a probe whose condition never
becomes true, not because the machine has no clocksource.

`wait_for_a_wakeup()` enables interrupts, executes `idle 0` and masks them
again.  An interrupt already pending is taken between the enable and the
`idle`, and a plain return would then wait for the next one, so the trap path
moves an interrupt that landed in that region to the region's end, as Linux's
`__arch_cpu_idle` does.

A bounded spin of 20,000 turns stood here first, because boots had been seen to
stop at `waits=1` with `IDLE 0`.  That stop was not reproduced: on commit
`a154a676`, which still had the spin, putting `idle 0` back boots to the end on
QEMU 10.0.2.  Nor does leaving the region unguarded hang, even with the wait
delayed until the timer is pending, because the scheduler's tick ends it one
slice later.  The guard removes that delay; it is not the repair of a deadlock,
and what stopped the early boots is not known.

## Trap frames and nesting

LoongArch switches no stack on an exception.  The entry used to restart at
`trap_stack_top` and fill one global frame whatever had been interrupted.  A
program's `nanosleep` waits for its wake **inside** the syscall handler with
interrupts on, so the timer that ended the sleep wrote over the waiting
handler's stack and over the frame it would resume from.  The log showed the
frame's `ERA` change from the program's `0x80400021f8` to the kernel's
`0x90000000003f9e48` across the wait, and then a fetch from address zero.

`trap_entry` now decides by `PRMD.PPLV`.  A trap from a program starts at the
top of the trap stack, which is empty then; a trap from the kernel goes
directly below the interrupted frames.  Each trap owns its frame, and KS0/KS1
hold two registers only until that frame is written.

## Boot gate and QEMU versions

`tools/xtask` now knows `Machine::LoongArch64`: its triple is
`loongarch64-unknown-none`, its emulator is `qemu-system-loongarch64`, and its
required lines come from
`tools/xtask/src/gate/expected/required/loongarch64.rs`.  The list
names the shared bring-up steps the machine actually prints -- page table,
frame pool, PCI virtio disk, heap, syscall table, one CPU, one-shot timer,
network exchange, three native demo programs -- and not the devices this
`virt` machine does not have: a second hart, an external interrupt
controller, audio, or the contest EXT4 volume the xtask image does not carry.

Measured, the two QEMU versions enter this ELF at different addresses.  10.0.2
in `zhouzhouyi/os-contest:20260510` enters at the DMW1 link address; 10.2.x
enters at the low physical one.  `_start` computed its jump into DMW1 with a
PC-relative `la.local`, so on the second it stayed at the low address, the
kernel's pointers were not window pointers, and the boot tripped the
allocator's check after the first mount.  The entry now puts the window's base
into the target, and `cargo xtask check --machine loongarch64` prints its 31
required lines on 9.2.1 (the version named in the 2025 contest instructions),
10.0.2 and 10.2.2.  A `-smp` count above one is safe: the other CPUs stay in
their wait loop because this port starts no secondary CPU
(`MAX_SECONDARY_HARTS = 0`).

The device tree is the same on both: RAM at `0` for 256 MiB and the rest from
`0x80000000`, the ECAM at `0x20000000` for 128 MiB, and the BAR window at
`0x40000000` for 1 GiB.  The device window the page tables use is the hole
between the two banks.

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

Work landed only on `la-impl`; `master` was not merged into until the new
machine had its own build, boot, real-image and gate evidence.  A failure on
the branch was reverted there; it was never used to widen an existing gate.
The branch was merged into `master` on 2026-12-15.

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
6. `VERIFY_NO_BOOT=1 sh scripts/verify.sh p3` passes with the new build target.
   The xtask machine contract and its required lines pass on the host's QEMU
   and on the official one.  The boot-on p3 tier must
   also be green before merge.

State on 2026-12-14, on branch `la-impl` (then named `la-fix`):

- Items 1 to 4 are observed.  All 32 basic programs print both markers on the
  shared kernel, and the guest powers itself off.
- Item 5 is observed on a local disk.  With the runner image's QEMU 10.0.2
  and the contest's judge, both machines score 102/102; the logs and the score
  are in [`docs/contest/evidence/`](../contest/evidence/README.md).  The disk
  holds the official programs and was not taken out of the runner image.
- Item 6 is observed, and the boot-on tier is green with it: the whole of
  `sh scripts/verify.sh p3` passed with nothing declined.  The x86_64 greeting
  failure was the contest scan resetting the virtio function the boot volume
  was still using, and `claim_boot_virtio_block()` gives it one owner.

Anything short of item 4 is a bring-up result, not a contest result.

## Unresolved questions

- Does the official runner supply native LoongArch ELFs?  **Answered: yes.**
  The upstream `2025_multiarch` branch builds `basic/user` for
  `ARCH=loongarch64`, and the runner image's own toolchain produces 36 native
  ELFs.  The real `write` program runs on the branch with its own markers;
  the local runner disk still ships RISC-V ELFs, so a local volume must have
  the LoongArch build copied in, as the evidence section records.
- What are the exact LoongArch virt UART, PCI ECAM and interrupt answers
  under the runner's QEMU version?  **Answered:** UART `0x1fe001e0`, ECAM
  `0x20000000`, PCI memory `0x40000000`, all read from the device tree and
  recorded above.
- Does the ranking weight LoongArch equal to RISC-V?  This decides how much
  further work the branch justifies after the first boot passes.
