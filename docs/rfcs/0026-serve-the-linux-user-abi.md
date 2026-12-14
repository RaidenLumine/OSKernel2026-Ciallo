# RFC 0026: Serve the Linux user ABI

- **Status:** Implemented
- **Author(s):** Raiden Lumine <2557597107@qq.com>
- **Date:** 2026-12-12
- **Supersedes:** none

## Summary

The contest runner boots a kernel with a precompiled EXT4 image whose test
points are static RISC-V ELF files built against the Linux syscall ABI.  This
tree serves only its own syscall numbering, so those programs start and then
fail at their first `ecall`.  This RFC adds a per-task ABI mode and a Linux
translation layer that serves the contest's basic test points (hello, sleep,
yield, fopen, brk and their neighbours) without changing the native ABI.  A
new process started for a contest ELF is marked Linux; its calls are translated
to the native handlers and its errors back to Linux errno values.

## Motivation

`kernel/src/contest.rs` mounts the runner's volume, lists its test scripts
(the ones whose names end in a testcode suffix) and prints the group markers,
but reports every point as `not executed`.  The gate in `kernel/src/contest.rs` names the reason: the runner's
programs use Linux numbers (`write=64`, `read=63`, `openat=56`, `brk=214`) while
`abi/src/number.rs` assigns `write=6`, `read=5`, `openat=32`, `brk=92`.  The
registers agree (`a7` for the number, `a0..a5` for arguments, `a0` for the
result), so the mismatch is a translation problem rather than a trap one.

The runner's programs are not general Linux binaries.  Early local fixtures
were hand-built with `-nostdlib -static -Ttext 0x1000`, but the real image
built by the runner's CMake path is different: 30 of the 32 basic ELFs have a
single writable/executable LOAD segment, and the other two are `ET_DYN` with
a `PT_INTERP` header whose dynamic section asks for no relocation.  None needs
an interpreter, auxv walk or TLS setup to run its basic point.  That is why a
contest-only loader policy plus a translation layer is enough, and why this
RFC does not promise the thread, mutex or LTP groups.

Without this, the code score is limited to the markers: the runner sees the
groups and scores every point inside them as zero.

## Current state

- **Trap path.** `arch/riscv64/src/trap.rs` reads the call number from `a7`
  (`:181`), six arguments from `a0..a5` (`:186`) and writes the result to `a0`
  (`:195`); `serve_user_call` (`:416`) dispatches through `CALL_SINK`, installed
  by `kernel/src/programs.rs:55` to `process::serve`.
- **One dispatch choke point.** `kernel/src/process/mod.rs:165` `serve_inner`
  tries each call family in turn and falls through to `NotImplemented` at
  `:234`.  Every ring-3 call passes here, which is where a translation branch
  can be added once.
- **Native ABI.** `abi/src/number.rs` is the single source of truth for the
  native numbers and is append-only.  `abi/src/error.rs` maps error variants
  to wire values `usize::MAX - discriminant`; `abi/src/syscall.rs:55` encodes
  them, so an error is a negative machine word whose magnitude is a small
  native code, not a Linux errno.  Only `NotFound` (`1`) and `InvalidArgument`
  happen to agree with Linux.
- **Handlers exist.** `kernel/src/boot.rs:318` registers 99 native handlers.
  Fork with copy-on-write (`kernel/src/scheduler/mod.rs:1652`), `brk`
  (`kernel/src/syscall/handlers/memory.rs:333`), anonymous `mmap` (`:23`),
  sleep and yield, and file read/write/openat all exist and are served on the
  ring-3 path, so translation needs no new kernel primitive for the basic
  group.
- **Startup stack.** `kernel/src/scheduler/core/life.rs:494` writes a native
  exec block: `[sp]` is a path pointer, `[sp+8]` an argument count, `[sp+16]`
  an argument pointer, `[sp+24]` an environment pointer.  A contest ELF reads
  `[sp]` as `argc` and `[sp+8]` as `argv[0]`; the native block would hand it a
  pointer as an argument count.  The stack layout must follow the task's ABI.
- **Loading.** `kernel/src/loader.rs` has a `Policy`: the native path keeps
  requiring W^X and no interpreter, while `load_relocated` ignores `PT_INTERP`
  and accepts a writable/executable LOAD when the contest image asks for it.
  Both paths require the entry inside an executable segment.  This matches the
  real image's two ELF shapes; a binary that actually needs relocation or an
  interpreter is still refused rather than run by accident.
- **stdio.** There is no `/dev/console` (`kernel/src/devfs.rs:16`) and the
  boot's native `Write` prints a fixed string without reading a pointer
  (`kernel/src/process/mod.rs:676`).  A contest program's `write(1, buf, len)`
  needs a real buffer and a destination.
- **Process metadata.** `kernel/src/scheduler/task.rs:217` `Task` holds the
  fields an ABI mode would sit beside: `pid`, `status`, `handler`, and the
  address space.  No ABI field exists yet.

## Design

### One ABI bit per task

Add `enum AbiMode { Native, Linux }` to `abi` and a field of that type to
`Task`.  It is inherited on `fork` and set explicitly when a process is
started for a contest ELF.  It is not a global: two processes with different
ABIs can run in one boot, and a flag outside the task would translate the
wrong call after a context switch.

`kernel/src/contest.rs` starts each point through a new
`scheduler::spawn_contest_process(path)` that builds the image with a Linux
stack and sets `AbiMode::Linux` on the new task.  The existing
`spawn_process` keeps the native stack and mode, so no native program changes.

### Translation at one point

`serve_inner` asks the current task's mode first.  For `AbiMode::Native`,
nothing changes.  For `AbiMode::Linux`, `process/linux_abi.rs::serve_linux`
maps the incoming number and arguments onto a native `CallFrame`, then calls
the same family chain.  The translation is a pure function of the call; the
families, handlers and locks are untouched.

The basic group needs this table (Linux number to native number, with the
argument reshape written beside it):

| Linux | Call | Native | Reshape |
|---|---|---|---|
| 63 | `read(fd, buf, len)` | `Read(5)` | native reads `a1=offset, a2=buf, a3=len`; pass a current-offset sentinel in `a1`, shift buf and len from `a1,a2` into `a2,a3` |
| 64 | `write(fd, buf, len)` | `Write(6)` | arguments already in native order; stdout `fd 1` is served by a serial branch |
| 56 | `openat(dirfd, path, flags, mode)` | `OpenAt(32)` | translate Linux `O_*` to native flags, clear the mode argument the native handler requires to be zero |
| 57 | `close(fd)` | `Close(7)` | none |
| 214 | `brk(addr)` | `Brk(92)` | an address the libc cut to an `int` gets its upper half back from the current break; a refused break answers the current one, never an errno |
| 215 | `munmap(addr, len)` | `Munmap(68)` | none |
| 222 | `mmap(addr, len, prot, flags, fd, off)` | `Mmap(67)` | drop `fd` and `off`, which native mmap requires to be zero |
| 93 | `exit(code)` | `Exit(3)` | none |
| 94 | `exit_group(code)` | `Exit(3)` | none |
| 124 | `sched_yield()` | `Yield(0)` | none |
| 101 | `nanosleep(ts, rem)` | `Sleep(49)` | convert the timespec to microseconds |
| 172 | `getpid()` | `GetPid(81)` | none |
| 173 | `getppid()` | `GetPpid(82)` | none |
| 260 | `wait4(pid, status, opts, rusage)` | served in the Linux layer | reap by parent and pid, return the child pid and write `wstatus` |
| 220 | `clone(flags, stack, ...)` | `Fork(62)` for `SIGCHLD` | a process clone resumes the child on the supplied stack; a thread clone is refused |
| 98 | `futex(uaddr, op, val, ts)` | `Futex(106)` | translate the timeout word to the native form |
| 169 | `gettimeofday(tv, tz)` | `GetTimeOfDay(70)` | parse the two pointers as a buffer window |

A Linux number with no mapping returns `-ENOSYS` (`usize::MAX - 38`) rather
than the native `NotImplemented`, so a program that branches on errno sees the
answer Linux would give.

### errno in both directions

`abi/src/error.rs` stays the native contract.  `kernel/src/process/linux_abi.rs` owns a
`native error to Linux errno` table used when a translated call fails:
`InvalidArgument` to `EINVAL(22)`, `NotFound` to `ENOENT(2)`,
`PermissionDenied` to `EACCES(13)`, `OutOfMemory` to `ENOMEM(12)`,
`AlreadyExists` to `EEXIST(17)`, `NotImplemented` and `Unsupported` to
`ENOSYS(38)`, `WouldBlock` to `EAGAIN(11)`, and the rest to `EIO(5)`.  The
layer writes `usize::MAX - errno` into the result word, which is the shape
Linux programs decode.  No native handler or native caller changes.

### The Linux startup stack

`build_image_space` gets a mode parameter.  For `AbiMode::Linux` it writes:

```
[sp + 0]  argc
[sp + 8]  pointer to argv[0]
[sp + 16] pointer to argv[1], or 0
[sp + 24] 0                         (end of argv)
...
```

with the argument strings above the words, in the same reserved
`EXEC_BLOCK_BYTES`.  The program's `_start` needs no auxv, so none is written;
writing a partial auxv that a future libc might trust is worse than writing
none.  This is the one place where the two ABIs need different bytes.

### stdout

The translation layer answers `write(1, buf, len)` by validating the user
range with `address_space::user_range`, reading the bytes through the task's
own page table, and writing them to the serial console.  It returns `len`,
which is what the program expects from a successful write.  Other descriptors
go through the native write handler.  This is a bridge for the console a
contest program expects, not a new character device.

The console buffers output per CPU and flushes it at a newline; a contest boot
runs one CPU, so a parent and its freshly forked child share that buffer.  A
contest libc's `printf` is several `write` calls per line, and the two tasks'
fragments spliced into one line such as `cpid: cpid: 250`.  The layer now holds
each task's fragments in a per-pid line buffer (`kernel/src/process/stdout_line.rs`)
and hands a whole line to the console in one call, so the console writes it as
one locked burst.  Marker lines are assembled before this buffer and never
enter it.  A task's unfinished line is flushed at exit.

### What is not included

Thread and mutex test points need `clone` with `CLONE_VM`, a child stack and
user TLS.  The native tree has `ThreadSpawn(203)` but no `clone` semantics or
`arch_prctl`, so those points remain unexecuted and are reported honestly.
Dynamic ELF, auxv-dependent libc startup, and signal-heavy LTP points are out
of scope for this RFC.

## Alternatives

- **Renumber the native table to Linux numbers.** Rejected: the native ABI is
  append-only (`docs/fmts/syscall-abi.md` §3.1), and renumbering breaks every
  built native program and the boot gates for no benefit.
- **Serve Linux numbers as new native slots.** Rejected: it would add a second
  meaning to the shared `abi` enum and put contest-only calls in the table a
  native program compiles against.
- **A per-call heuristic on the number alone.** Rejected: Linux `write=64` is
  native `Pipe`, `read=63` is native `ReclaimPages`; without a task's mode the
  layer would misroute native calls.
- **Full Linux compatibility including threads and dynamic linking.** Rejected
  for now: it is a separate subsystem with its own RFC, and the basic group is
  the score that is within reach.

## Drawbacks

- A `Task` grows one field, and every constructor and clone site names it; a
  forgotten default would silently mark a contest process native.
- The translation table is a second description of a call's argument shape,
  and a native handler that changes shape will need its row updated here.
- Reporting `-ENOSYS` for unmapped numbers is honest but means a point that
  uses a mapped call with subtly different semantics can still fail.
- `write(1, ...)` to serial is a one-way console; a program that reads stdin
  through fd 0 sees `-ENOSYS`.  The basic group does not need stdin.

## Compatibility and migration

No native ABI number, handler or on-disk format changes.  The exec block gains
a mode: native processes keep the current four-word block and Linux processes
get the argc/argv block, so no existing program or gate changes.  A half-built
state (Linux mode but native stack) would start a program with a pointer as
its argument count; the two are set in the same `build_image_space` call so
there is no window between them.  The contest module changes from reporting
points as unexecuted to starting them; its markers and its honest "not
executed" line for unmapped points stay.

## How this is proven

- `cargo test --offline --workspace` covers the translation table's number
  mapping, argument reshapes and errno table, including a test that every
  mapped Linux number is disjoint from the native slot it selects.
- `cargo xtask check --machine riscv64` keeps the native boot gate green; the
  native programs do not carry the Linux mode, so their calls take the old
  path and their boot lines are unchanged.
- A QEMU boot with the runner's exact `-device virtio-blk-device` arguments
  and a hand-built EXT4 image containing a static Linux-ABI ELF was run.  The
  log names the mechanism at each step:
  `loaded /contest/hello_test, 1 segment(s), entry 0x8040000078` (relocation
  into the user window), `contest: started ... as process 4` (Linux-mode task),
  and the program's own `HELLO-LINUX` line (the translated `write(1, ...)`).
  A 4824-byte image with a sparse hole in its extent tree also ran, which is
  the evidence for the ext4 sparse-read fix in the same change.  Both the
  single-block and the sparse image printed the group markers before running.
- `sh scripts/verify.sh p3` keeps the ratchets green; a new module's tests are
  recorded in `scripts/crate-tests-baseline.txt` in the same change.
- A full run with the runner's own toolchain, EXT4 layout and QEMU device
  arguments loaded all 32 basic ELFs and scored 76/102.  Restoring an empty
  `mnt/` directory raised it to 80/102, serving Linux `wait4` with a written
  `wstatus` plus a copy-on-write resolver that restores a fork's pre-existing
  RWE page raised it to 92/102, per-task stdout line buffering raised it to
  96/102, a process `clone` on a caller-supplied stack raised it to 100/102,
  and a heap fd number space with stdout aliases raised it to 102/102.  The
  group markers were complete, QEMU exited with status 0, and no allocator
  panic remained.  The measured trajectory was 29, 59, 71, 76, 80, 92, 96,
  100 and 102; each step was re-run against the same image rather than
  inferred from unit tests.

## Unresolved questions

- **Process-wait shape (resolved).** The native `WaitProcess` /
  `WaitProcessOf` handlers answer a status word in `a0`.  Linux `wait4` and
  `waitpid` need the child pid in `a0` and a written `wstatus` buffer.  The
  Linux layer now serves `wait4` directly through a per-parent, pid-filtered
  scheduler reap and leaves the native handler untouched; `wait`, `waitpid`,
  `exit` and `yield` recovered all 13 points.  Reaping a contest child also
  required the copy-on-write resolver to restore a page that was already
  writable-executable in the parent, which the trusted contest loader admits.
- **stdout line atomicity (resolved).** The contest libc's `printf` emits
  several `write(1, ...)` calls per line; after `fork`, parent and child calls
  interleaved inside one line.  A per-pid line buffer now emits each completed
  line in one console call, and an unfinished line is flushed at task exit;
  `pipe` recovered its 4 points.
- **Image contents (resolved locally).** The local test image omitted
  `/contest/basic/mnt`, so `open("./mnt")` failed and the missing `END` marker
  also hid `test_pipe` from the runner.  Adding the empty directory with
  `debugfs` recovered `openat` and the runner state machine; this is a
  disk-construction defect, not a syscall defect.  The official image is
  regenerated by the runner and is outside this tree's control.
- **Clone with a stack (resolved).** `clone(SIGCHLD, stack, ...)` is a process,
  not a thread: the libc's assembly leaves the child function and argument on
  the supplied stack.  The Linux layer now separates it from a real thread and
  has the scheduler set the child's user `sp` to that stack; `clone` recovered
  its 4 points.  A clone that shares memory or a TLS still answers `ENOSYS`,
  and thread support remains out of scope by decision.
- **Descriptor ceiling (resolved).** The machine-wide slot pool stays at 64,
  but descriptor numbers are a process's own name space: a heap `Vec` of 256
  entries per process, so growing a number costs heap and not the kernel boot
  stack.  Stdout is answered by this layer, so a per-task alias set remembers
  which `dup2` targets name stdout and routes their writes through the line
  buffer; `dup2` recovered its 2 points.
- Dynamic ELF, auxv-dependent startup and signal-heavy LTP points stay out of
  scope; unmapped numbers still answer `ENOSYS` rather than a fabricated zero.
