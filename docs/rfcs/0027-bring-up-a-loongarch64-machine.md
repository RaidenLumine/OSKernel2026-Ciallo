# RFC 0027: Bring up a LoongArch64 machine

- **Status:** Accepted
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
`kernel/src/contest.rs`, native ELF entry and 21 of 32 `END` markers locally;
the 64/102 baseline is still below RISC-V's 102/102.  A machine that never
reaches the contest scanner cannot run a test point, whatever the RISC-V side
has already proved.

## Current state

This decision was written when LoongArch was only a serial handshake.  The
working tree on `la-impl` has since implemented it:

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
  machine contract and a required-line list, but it is deliberately not in
  `BOOTABLE_MACHINES`: the runner's QEMU 10.0.2 and the host's QEMU 10.2.1
  load the same `-kernel` ELF at different addresses, so the local gate
  cannot reproduce the official boot without weakening its rows.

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
foreign format judges.  The full boot tier is still red on x86_64's greeting
read, which was reproduced on clean `master` and is not a LoongArch change.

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

The two clock roles are separate.  `TVAL` (CSR 0x42) counts **down** and
reloads, so it is only the clockevent's countdown.  The shared deadline code
asks whether `now >= deadline` and needs a counter that counts up; QEMU's
`rdtime.d` provides one at the same fixed 100 MHz and is not reloaded when the
clockevent is re-armed.  `clock_frequency()` therefore answers
`Some(100_000_000)` and `timer_counter()` reads that stable counter, so
monotonic-time calls have real units and deadlines remain reachable.  The
bounded turn fallback stays as a ceiling for a probe whose condition never
becomes true, not because the machine has no clocksource.

`wait_for_a_wakeup()` is a **bounded interrupt-delivery window**, not a park.
With `IDLE 0`, the boot's ARP and UDP waits stopped at `waits=1` until QEMU had
to be killed; a short IRQ-enabled spin gives TCG translation blocks in which
the pending virtio or timer interrupt can be taken, and the probe proceeds.
The wait opens `CRMD.IE` only for that window and restores the kernel's mask
on return.  It is finite so a caller that receives no wake returns to its own
deadline or turn ceiling; `wait_one_turn()` adds a 123-turn ceiling for a
machine whose condition never becomes true and prints the probe name when it
is exhausted.  Callers loop and recheck their condition, so the scheduler
polls in short slices on LoongArch instead of parking the core.  That is
acceptable for the one-hart contest image but is explicitly **not** a
power-saving idle; a proven `IDLE` wake can replace the window without
changing those callers.  The stable counter does not change this wait: QEMU
TCG still needs a translation block in which to deliver the interrupt.

The formalised wait is verified in `.workbuddy/tmp/la-la04-net.log`: DHCP
leases `10.0.2.15`, ARP, ICMP, UDP, IPv6, DNS, SLAAC, TCP, TLS and DCCP all
continue, the guest ends the boot with its own shutdown, and the timer-storm
marker `DBG irq pending` occurs zero times.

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

Measured, the local gate and the official image do not load this ELF the same
way.  QEMU 10.0.2 in `zhouzhouyi/os-contest:20260510` loads the image through
DMW1 and the kernel reports `heap at 0x9000000000c9b0e0..`; the host's QEMU
10.2.1 loads the same file at the low physical address and the kernel reports
`heap at 0x0000000000c9b0e0..`.  The pointer/DMA arithmetic is written for the
first contract: on the second, the boot reaches `block devices listed 1` and
then trips the allocator's own TLSF check
(`.workbuddy/tmp/la06-local-qemu-mismatch.log`).  The same image in the
official container reaches all three user programs and the final `exit
statuses 1 -> 0, 2 -> 0, 3 -> 0` line
(`.workbuddy/tmp/la06-official-gate.log`).  With the runner's QEMU binaries put
on `PATH`, `cargo xtask check --machine loongarch64 --timeout 180` itself passes
on the first contract: `printed 31 required line(s) and reached its heap`
(`.workbuddy/tmp/la06-xtask-la-check.log`).  So LoongArch is built by `p0/p3`
but deliberately absent from the host's `BOOTABLE_MACHINES`; the official
image's log and the official-QEMU xtask check are the boot evidence, and the
gate neither reports an emulator difference as a kernel defect nor deletes a
row to make it pass.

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
6. `VERIFY_NO_BOOT=1 sh scripts/verify.sh p3` passes with the new build target.
   The xtask machine contract and its required lines pass with the official
   QEMU's binary on the host, but the boot row joins the host's
   `BOOTABLE_MACHINES` only if the host QEMU loads the ELF the way the official
   image does; until then the official image's own log is the boot evidence and
   the gate never calls an unbooted machine green.  The boot-on p3 tier must
   also be green before merge; its current x86_64 greeting failure is a known
   baseline defect, not a LoongArch result.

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
