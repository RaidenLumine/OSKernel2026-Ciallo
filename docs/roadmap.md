# Roadmap

What the tree can do, what it cannot, and which gap blocks which.  This file
exists because the answer was being re-derived by hand every time somebody asked
"what is left", and a number found by hand is a number that will be wrong the
next time it is asked.

`docs/status.md` is the per-machine census: what runs, on which machine, with
the boot line that proves it.  This file is the other axis, what is missing,
and in what order the missing pieces depend on each other.  When a level
lands, its evidence moves to the census and this file keeps only the state
and the decision the level turned on.

## Where the levels stand

| level | subject | state |
|---|---|---|
| 1 | memory | **done** |
| 2 | the filesystem interface | **done** |
| 3 | the process model | **done** |
| 4 | time and randomness | **done** |
| 5 | the network | **done** |
| 6 | the filesystems | **done**: all ten formats moved, all ten write; the four that were readers write in the scopes [RFC 0009](rfcs/0009-let-erofs-write-on-the-volumes-it-can-read.md) through [RFC 0012](rfcs/0012-let-btrfs-write-into-an-uncompressed-extent.md) decided |
| 7 | the drivers | **done but for two placeholders** (VIRGL has no machine to prove; `e1000` and `sound` are reserved, not blocked) |
| 7.5 | the defects a contributor found | **done**, every one closed with a test that fails without the fix |
| 8 | the mechanisms the numbers name | **done but for three rows**: introspection seven of nine per [RFC 0007](rfcs/0007-give-the-kernel-a-log-ring-and-a-call-that-reads-it.md), io_uring refused, power, audit and policy five of eleven |
| 9 | the programs | **done** |
| 10 | the device model | **done for this tree**: a handle opens, submits and moves per [RFC 0005](rfcs/0005-let-a-program-give-a-handle-to-another-process.md), the boot's block device is behind the trait per [RFC 0006](rfcs/0006-put-a-device-behind-the-service-trait.md), and the narrowing both named is [RFC 0008](rfcs/0008-narrow-a-handle-before-it-is-given-away.md) |

The one line to read if reading one line: **nothing on these levels is left to
build, and the three rows Level 8 still shows are each a decision not to**:
`Ptrace` needs a debugger interface, `Seccomp` a filter, and io_uring a second
way to do what every call above already does; power, audit and the policy's
row refuses a hardware interface and a package format this tree does not have.
Btrfs's checksum tree is the one piece of work the levels name as outstanding,
and RFC 0012 is where it is named.  Everything else on this page is history
that says why the state above is the state.

## The measurement, and when it was taken

Everything below is measured, not remembered.  The counts are cheap to re-take:

```sh
# Which syscall numbers are served: a branch in `process/`, or a registry entry.
# Both halves are needed for different calls, so the set is their union, and
# the sort is byte order because `comm` requires both sides in the same one.
grep -rhoE 'SyscallNumber::\w+' kernel/src/process/ kernel/src/boot.rs \
  | sed 's/.*:://' | LC_ALL=C sort -u > /tmp/served.txt

# The ABI's own list, in the same order, so `comm` can compare them.
grep -oE '^[[:space:]]{4}[A-Z][A-Za-z0-9]*[[:space:]]*=[[:space:]]*[0-9]+' \
  abi/src/number.rs | sed 's/[[:space:]]*=.*//; s/^[[:space:]]*//' \
  | LC_ALL=C sort -u > /tmp/declared.txt

echo "declared $(wc -l < /tmp/declared.txt)"
echo "served   $(comm -12 /tmp/served.txt /tmp/declared.txt | wc -l)"
echo "missing  $(comm -13 /tmp/served.txt /tmp/declared.txt | wc -l)"

# Crate sizes and layers
grep -E '^[0-9]+ ' scripts/layering.txt
```

Four machines boot, and **every number the ABI declares has a branch**.  That
is what the census command above answers, and it is the answer to take from the
command rather than from this page: the numbers were 109 before shared memory
landed and 102 before that, and the drift is why this paragraph names its
command and states no count.  A count written here has been wrong three times.

**A branch is not a service, and this paragraph says which is which.**  Some
numbers have a branch that answers `NotImplemented` by name, because this build
has no meaning for them: `Ptrace`, `Seccomp`,
`IoUringSetup`, `IoUringEnter`, `AppId`, `AppVersion`, `ManifestPath`,
`CompactMemory`, `Mlock`, `Munlock`, `Madvise`, `RestartSyscall`,
`RepairVolume`, `FuseMount`, the seven 3D `Gpu*` calls, `CpufreqSet`,
`CpufreqSetGovernor`, `CpufreqGetTemp` and `InstallPackage`.  `KernelLog`
was on this list until RFC 0007 gave it a ring to read.  The list is written
here rather than derived, because a script that guessed which branches refuse
was measured doing it wrong: a first attempt reported `GetPid`, `Sleep` and
`AcceptTcp` as refusals, all three of which serve.  **The list above is the
claim, and it is not tallied**: how many serve and how many refuse is the
census command's answer, taken on the day it is asked.

A refusal is a decision, and what makes it one is the comment beside it: the
family comment says which mechanism is missing, and a later commit that turned
the refusal into a success without that mechanism would be a call answering
about work nothing did.  Each refusal is also asserted by a boot -- the
exercises that call one and require an error -- so the list has evidence
behind it rather than only prose.  What it does **not** have is a mechanical
count: a script that guessed which branches refuse was measured doing it
wrong, and a hand count written here is a number that has been wrong every
time it was edited.

The boot's own line, `syscall table installed, <n> number(s) served`, counts
only the registry's half, the numbers whose handler functions live in
`boot.rs`'s table.  The rest are the ones `process/` serves itself: the
scheduler's, the pipe's, and the ones that need a ring-3 address turned into a
borrow before a handler can see it.  The two halves are not nested, and the
numbers are in the census command's three answers rather than restated here,
which is what keeps this paragraph from drifting the way it did before.

---

## What exists

The inventory, by what a crate is for.  **No line counts here**: a table of
sizes maintained by hand is wrong within a month, and this one was.  Two
commands answer what it used to:

```sh
sh scripts/check-crate-tests.sh            # every crate, its lines, its tests
sh scripts/check-layering.sh               # the crates and their layers
```

The tree is 212,520 lines of Rust across 47 crates, which is
`find . -name '*.rs' -not -path './target/*' -not -path './vendor/*' | xargs cat | wc -l`
and not the census's sum: that one walks each crate's directory and so counts
the three machine crates twice, inside `arch/` and on their own.

### The foundation

| crate | what it is |
|---|---|
| `cell` | a `Sync`-capable `UnsafeCell` |
| `profiler` | operation counters, compiled out when off |
| `unicode` | character conversion and normalisation |
| `rights` | two constants and **no consumer**, reserved for Level 10's decision |
| `audit` | an audit record and its ring |
| `abi` | error codes, the syscall numbers, the wire records, boot information |

### Tools a host can test

| crate | what it is |
|---|---|
| `crypto` | SHA-256/512, CRC, ChaCha20, Poly1305, AES, GCM, XTS, HMAC, HKDF, PBKDF2, X25519, ECDSA, RSA |
| `fdt` | the flattened device tree |
| `paging` | a page table and the arithmetic that walks one |
| `irq` | the handler table |
| `ipc` | the pipe's ring buffer |
| `power` | a frequency governor |
| `async_io` | the request/completion model, **parked**, see `docs/async_io.md` |
| `user_abi` | the ring-3 side of the ABI: the numbering, one call gate per machine, the wrappers |

### The machines

| crate | what it is |
|---|---|
| `arch_x86_64`, `arch_aarch64`, `arch_riscv64` | three real ports: boot, traps, timers, SMP, ring 3 |
| `arch` | the route between them |
| `block` | `BlockDevice` and `QueuedBlockDevice` |
| `memory` | the frame pool and the region pools |

### The subsystems

| crate | what it is |
|---|---|
| `pci` | ECAM and ports, capability walks, BARs, MSI-X |
| `sync` | a spinlock that masks interrupts |
| `syscall` | numbering, the call context, the validators |
| `security` | the MAC policy: rules, types, denials |
| `virtio_core` | queue, feature negotiation, the PCI modern transport |
| `fs` | the VFS, PyroFS, tmpfs, and the ten Level 6 formats |
| `virtio_block` | the block driver |
| `virtio_net` | the network card: two queues, ARP in and out |
| `net` | the protocol stack: Ethernet, ARP, IPv4 and IPv6, ICMP, UDP, TCP, DNS, TLS, X.509, IPsec, DCCP, the packet filter and multicast forwarding |
| `kernel/src/service/table.rs` | a name-to-service table, **parked**: Level 10's first consumer is the change that gives it one |
| `allocator` | the TLSF heap |
| `sound` | **an empty placeholder**: audio, reserved until a machine has a device worth driving |
| `e1000` | **an empty placeholder**: a card this tree does not boot with, so no gate could exercise a driver for it |
| `virt` | a header and no code: which half of the guest/host question comes first, and why neither is written |

### The kernel and the image

| crate | what it is |
|---|---|
| `kernel` | boot, scheduler, processes, COW, pipes, the address space, the syscall registry, device discovery |
| `bootloader` | the image entry: one symbol, a panic handler, and `kernel_main` |
| `init` | the first program: the filesystem interface, memory, spawn, signals, the clock, the two records, and the declaration that starts the supervisor |
| `shell` | the second program: a command loop over the console, with quoting, both redirections, a pipe, history, an environment and a prompt |
| `service_manager` | the supervisor: starts the service `init` declares, answers its announcement, restarts it under a bounded policy, and gives up on the record |
| `xtask` | the build and the gate |

---

## What is missing

One rule decides what belongs here: **a gap is work, a refusal is a decision,
and an absence is neither**.  The three are kept apart because they are acted
on differently: work is scheduled, a decision is revisited only by a new RFC
that argues against the old one, and an absence is a fact a reader should know
before assuming the tree is complete.

### Work owed

Three items, and each names where it is written down rather than restating it.

- **Btrfs's checksum tree.**  Btrfs checksums every data block in a
  `KEY_EXTENT_CSUM` item in a tree the driver never parses, so
  `BtrfsVNode::write_unverified` leaves the checksum stale.  Building the tree
  is a copy-on-write update: locate the tree by its root, find the leaf that
  holds the address's checksums, rewrite the leaf with a new generation, fix
  every parent to the root, and update the superblock's tree roots.  RFC 0012
  names it as the project that would make `write` servable.  It is a COW
  update, so it is a document and then a change, not a patch.
  **Two documents now stand in front of it, and each was measured.**  RFC 0013
  shows the checksum leaf cannot be rewritten without a bytenr no tree names,
  and RFC 0014 is the allocator that names one: the volume carries a free
  space tree, so the allocator reads one rather than rebuilding it, and a
  change there is three tree updates rather than one.  Before either, the
  reader could not open a real volume at all -- it parsed the superblock and
  node headers one field short and its fixtures wrote the same short layout --
  which `scripts/check-btrfs-image.sh` now judges against a volume
  `mkfs.btrfs` made.
- **Threads.**  One task is one process.  Nothing needs a second thread today,
  which is why the row is a capability and not a syscall: a thread is a shape
  the scheduler, the address space and the signal record would each have to
  learn, and a program that wanted one would be the first to say what it needs
  from the others.
- **A syscall that reaches `write_unverified`.**  The call exists and no
  number reaches it; the VFS's `write` refuses on Btrfs.  A program that should
  reach it needs an ABI call whose name carries the cost, and that is an ABI
  decision for 1.0 rather than a filesystem's.

### Decisions not to

Each is a refusal with a reason, and revisiting one is a new RFC that argues
against the record -- not a commit that serves the number.

- **`Ptrace`**: this kernel has no debugger interface, and one that answered
  "attached" without reading a register or writing a word would tell a
  debugger it could work when it could not.
- **`Seccomp`**: one privilege level for programs and no filter.  A `Seccomp`
  that accepted a filter and installed nothing would be a program believing it
  had been confined.
- **io_uring**: a second way to do what every call above already does, and
  nothing needs it.
- **The two frequency setters and `CpufreqGetTemp`**: no architecture in this
  tree has an interface that sets a CPU's frequency, and none reads a
  temperature.
- **`InstallPackage`**: it names a package format this tree does not have.
- **The seven 3D `Gpu*` calls**: the display driver speaks 2D commands.  A
  `GpuCtxCreate` that answered a context id would be a caller holding a number
  for a context nothing created.
- **`ServiceDeclare` and `ServiceStartAll`**: the table's freeze is a decision
  and a supervisor's runbook is user space's; RFC 0005 records both.

### Not in this tree

The old tree carried subsystems this one has no module for.  None is a level
on this page and none is blocked on anything above; they are listed because a
reader who assumes the tree is complete has no other way to find out.

The groupings below are by what the code does, and the command that finds
candidates is at the end of them.

**Storage-adjacent machinery**, in `fs/` of the old tree and absent here:
partition-table parsing, an installer, LUKS2 and the crypto device it opens,
a device filesystem, and the image-layout and write-location arithmetic the
installer used.  What this tree has instead is one volume the boot builds and
formats through PyroFS; what it does not have is anything that would manage a
disk an installer had laid out.

**Network protocols**, in `network/` and absent here: SCTP, multipath routing,
WireGuard, PPP and PPPoE, mDNS, NTP, and the network profiler.  What this tree
has is Ethernet through TCP and UDP, TLS and X.509, IPsec, DCCP, DHCP, DNS and
the filter, which is the set its levels needed; what it does not have is the
long tail of protocols the old tree carried.

**Kernel services**, in `kernel/` and absent here: `procfs` and `servicefs`
(the two synthetic filesystems the old tree exposed state through), an OOM
handler, a maintenance loop, NMI handling, softirqs, CPU topology, a heartbeat,
a workload generator and a performance baseline harness.  What this tree does
instead of the synthetic filesystems is `ListProcesses`, `ListThreads`,
`ListProcessFaults` and `KernelLog` as calls; what it does not have is a
`/proc`-shaped namespace.

**Drivers**, in `drivers/` and absent here: Intel HDA audio, and the separate
keyboard and mouse drivers the old tree had before its USB input path.  The
`e1000` and `sound` crates here are placeholders with no device to drive, which
`docs/status.md` records.

**How to re-take this list.**  The old tree is at a fixed path and its modules
are named; the comparison is a `comm` of the two listings, and the absences are
the old side's names that nothing in this tree matches after the reorganisation
(`tcp`/`udp` moved into `net/src/transport/`, `virtio_net` into
`drivers/virtio/net/`, and so on, which is why a name match alone reports false
misses and the list above was read rather than diffed):

```sh
# Names the old tree had under fs/, network/ and kernel/.
for d in fs network kernel; do ls ../protofire/src/$d | sed 's/\.rs$//'; done \
  | LC_ALL=C sort -u > /tmp/old.txt
# Every file name in this tree, for a name that still exists somewhere.
find . -name '*.rs' -not -path './target/*' | sed 's|.*/||; s/\.rs$//' \
  | LC_ALL=C sort -u > /tmp/new.txt
comm -23 /tmp/old.txt /tmp/new.txt
```

`LC_ALL=C` is not optional: `comm` needs both sides in one byte order, and with
the host's locale the command above prints `comm: not in sorted order` and
answers garbage.

The output is a starting point and **not** a verdict.  Run on the tree as it
stands, it names sixty old modules, and most are false misses: `btrfs`, `ext4`
and `xfs` are here under `fs/src/`, `tls` and `sctp`-era names moved into
`net/src/`, and `scheduler` is a directory.  That is why the five groups above
were read by hand rather than taken from the command's output: the command
finds the candidates, and the reading is what says which are gone.

### The syscall census, by family

The numbers that serve and the numbers that refuse are the census command's,
not this page's.  Each refusal has a branch that answers `NotImplemented`, and
they are refused for a reason rather than left unserved:
no architecture here sets a CPU's frequency, none reads a temperature, no
package manager and no shared submission ring, no debugger interface, no
syscall filter, no pager and no compactor, and the display driver speaks 2D.
The refused list is under "Decisions not to" above, and each number is
asserted in a boot.

Every family whose numbers are all served has no row here: the filesystem
interface, the descriptors, shared memory, the extended attributes, the
network, the timers and notifications, multiplexing, the queues, identity and
the app's own calls.  What is left is one family with a partial row and one
refused pair:

| family | numbers | in the kernel today |
|---|---|---|
| introspection and scheduling (`ListProcesses`, `ListThreads`, `ListProcessFaults`, `KernelLog`, `Prctl`, `Ptrace`, `Seccomp`, `SchedSetAffinity`, `SchedGetAffinity`) | 9 | seven serve and two refuse: the three listings, `Prctl`'s two name options, the two affinity calls and `KernelLog` work; `Ptrace` has no debugger and `Seccomp` no filter (RFC 0007 served the log) |
| io_uring (`IoUringSetup`, `IoUringEnter`) | 2 | none, and it is a second way to do what the calls above already do |

The two rows sum to five, and the other twenty-one refusals are spread across
the families the measurement section names: seven 3D `Gpu*` calls, three CPU
frequency calls, one package call, three application-identity calls, four
memory calls, `RestartSyscall`, and the filesystem's own `RepairVolume` and
`FuseMount`.  Each number is assigned to one row by name, and
the census's one judgement call is that assignment.  The counts come from the
enum's names, which is how they can be re-taken: `comm -13` of the census
command's two lists is the unserved set, and sorting it by hand into these rows
is the only step that is not a command.

This table has been wrong three ways, and each is worth keeping because each is
a different failure.  It **miscounted** a row: the network row said 34 while the
enum has **43** network names.  A row's undercount is invisible in a total
another row's overcount fills, which is why the rows are asserted to sum and not
only the total.  It then went **stale**: it kept saying 51 served while the
network level served all 43 of its numbers and the rest stood still.  And it
went stale **at scale**: it still listed eighty-seven numbers as unserved after
the commits that served every one of them had landed.  The answer is not a
better table, it is a narrower table: five families came off it entirely when
they finished, which is why the two rows above are the whole of what is left.
The day a row goes from "none" to "done" it comes off this file and
`docs/status.md` gains the boot line that says so.

## The order

Ten levels, each one a body of work the level above it needed.  This section
keeps what the level **decided** and where its evidence lives; the mechanism
is `docs/kernel/`'s and the census is `docs/status.md`'s, and a level record
that repeated either would be the duplicate this page keeps deleting.

### Levels 1 to 5, the foundation

Memory, the filesystem interface, the process model, time and randomness, and
the network.  Five decision records survive:

- **Reservations count down from the window's top** and the image with its
  stack owns the bottom, so a program's `Mmap` cannot grow into its own code.
- **A descriptor is a number the table issues**, not an index into the
  process, which is why a fork copies its descriptors into free slots rather
  than handing the child the parent's numbers.
- **A clock id the machine does not have is `NotFound`**, and one the machine
  has but that is unknown is the other error: `GetTimeOfDay` separates the
  two because a caller acts differently on each.
- **The stack's signal record is the ABI's**, three words the handler reads,
  because a handler that had to parse a frame would be a handler that could
  read it wrong.
- **A lease from DHCP has three states, not two**, and the third is a
  broadcast renewal, which is why the interface holds a state machine rather
  than an address.

The evidence for each is the boot lines quoted in `docs/status.md` under the
family it belongs to.

### Level 6, the filesystems

Ten formats, and the level's decision is the one the four write paths share:
**a format writes what its driver reads, and no more**.  RFC 0009 through
RFC 0012 are that decision four times, each stating the scope its format's
own structure forces:

- `erofs`: a flat, uncompressed volume, four direct blocks per file
  ([RFC 0009](rfcs/0009-let-erofs-write-on-the-volumes-it-can-read.md)).
- `squashfs`: one uncompressed block, written in place
  ([RFC 0010](rfcs/0010-let-squashfs-write-in-place-on-one-block-files.md)).
- `xfs`: the extents a file already has, with no allocation, no extent
  update and no journal commit
  ([RFC 0011](rfcs/0011-let-xfs-write-into-the-extents-a-file-already-has.md)).
- `btrfs`: an uncompressed extent, through a call named for the data
  checksum it leaves stale
  ([RFC 0012](rfcs/0012-let-btrfs-write-into-an-uncompressed-extent.md)).

The other six answer creates, removals and renames as the old tree's did.
**Btrfs's checksum tree is the one piece of work this level names as
outstanding**: a COW tree update is the project RFC 0012 declines to call a
paragraph, and building it makes `write` servable.

### Level 7, the drivers, and Level 7.5, the defects

Every driver this tree boots with has a device behind it and a boot line that
proves it; `e1000` and `sound` are placeholders with no device to drive,
reserved rather than blocked, and VIRGL has no machine to prove it.

The 7.5 record is a rule rather than a list, and it is the one this tree keeps
re-learning: **the boot's programs are this tree's, so nothing here ever
handed the kernel a pointer, an ELF or a fault it did not mean**, and a defect
in that class survives a green gate.  The five defects and their fixes are in
`docs/status.md`'s Known defects.

### Level 8, the mechanisms the numbers name

The level is done except for three rows, and **each of the three is a
decision not to**, not missing work:

- `Ptrace` and `Seccomp` need a debugger interface and a syscall filter.
  Neither exists, and a call that answered success would tell a program it had
  been given something it had not.
- io_uring is a second way to do what every call above already does.
- Power, audit and the policy's row refuses the two frequency setters and
  `CpufreqGetTemp` because no architecture here sets a frequency and none
  reads a temperature, and `InstallPackage` because it names a package format
  this tree does not have.

`RFC 0007` served the last mechanism that was missing rather than refused: the
kernel's log in a ring, read by `KernelLog`.  The seven 3D `Gpu*` calls are
refused because the display driver speaks 2D commands, and they are named one
by one because "and its seven siblings" is what let them fall off a list once.

### Level 9, the programs

A command loop with quoting, both redirections, a pipe, history, an
environment and a prompt; a supervisor that starts the service `init`
declares and restarts it once under a bounded policy.  The decisions worth
keeping: **splitting a command line is a program's job and not the kernel's**,
**quoting is additive rather than a second language**, and **the environment
is one record the kernel writes** because there is nothing to inherit.

### Level 10, the device model

Deliberately last, and the one level whose first step was a decision rather
than a file: making it before the filesystems, the drivers and the mechanisms
had landed would have decided what a descriptor *is* against an incomplete set
of things a descriptor has to name.  Three RFCs are the decision:

- **RFC 0005**: a handle names a service in the boot-frozen table, submits,
  and moves between processes by an explicit send and receive where the
  donor's slot goes.  The kernel routes and checks; what services exist stays
  user space's.
- **RFC 0006**: the boot's block device behind the service trait, with a byte
  submit whose buffer is a kernel bounce, so a user pointer never enters a
  request.
- **RFC 0008**: a rights mask the donor narrows at the move, which is what
  made "what a handle may do" a property of the handle rather than of the
  build.

### In parallel, the drivers

`e1000` and `sound` are placeholders; `virt` is a header stating the
guest/host question with no code because nothing has needed one.  None blocks
a level, each is independent work with its own gate line, and no counts are
given for them for the reason the inventory section gives.

---
## What this file is not

Not a schedule.  Not a claim that the levels are the only order, a driver could
come first, or the filesystem interface before memory if `Write` were wired to
a buffered file.  It is the order the dependencies impose, which is the part
that cannot be chosen.

Not a census.  When a level lands, its line moves to `docs/status.md` with the
boot line that proves it, and this file keeps the state and the decision, the
same rule `docs/status.md` states about itself, one document over.
