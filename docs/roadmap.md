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

### The distinction that matters most

Many gaps are **not** missing capabilities.  They are capabilities the kernel has
and user space cannot reach.  That difference decides how hard the work is: a
missing capability is design and code, a missing syscall is wiring.

The rows below are the ones left.  The levels that landed took every row whose
"reachable" column used to say no, which is why this table is now short.

| capability | in the kernel | reachable from a program |
|---|---|---|
| **threads** | no, one task per process | no |
| io_uring, GPU 3D, seccomp, ptrace | no | no, refused by name (the list above) |

### The syscall census, by family

The numbers that serve and the numbers that refuse are the census command's,
not this page's.  Each refusal has a branch that answers `NotImplemented`, and
they are refused for a reason rather than left unserved:
no architecture here sets a CPU's frequency, none reads a temperature, no
package manager and no shared submission ring, no debugger interface, no
syscall filter, no pager and no compactor, and the display driver speaks 2D.
The refused list is in the measurement section, and each number is asserted in
a boot.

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

### What the tree this replaced had, and this one does not

`docs/migration.md` says it is not an inventory of the old tree, and it is
right that a list of what the old tree had goes stale.  What it does not say is
that **some of the old tree's subsystems are not here at all**, and a reader
who assumes the tree is complete has no way to find out.  So this is the one
place the absence is written down, with the command that produces it rather
than a count.

The groupings below are by what the code does.  Each is a subsystem the old
tree carried and this one has no module for; none of them is a level on this
page, and none is blocked on anything above.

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

---

## The order

Most levels depend on the one above them, and where that is true the dependency
is the reason for the position.  Where it is not true, the position is a
choice, and this file says so rather than pretending otherwise.

**Levels 5 and 6 do not depend on each other.**  `net`'s manifest names no
crate and nothing in `fs/src/` mentions it; a filesystem needs `block`, and a
network stack needs `virtio_net`.  The network was first because it was smaller
and because the four layers it starts with are proved on the host without a
syscall, not because a filesystem would have been wrong to come first.

### Level 1, memory, **done**

`Mmap`, `Munmap`, `Brk` and `ReclaimPages` are served, and a program maps a page,
writes into it and reads its own break back.  Two decisions worth keeping:
reservations count down from the window's top (the image and its stack own the
bottom), and raising the ownership bound needed two stack arrays resized with
it, which is what the first attempt to raise it discovered.  What the level did
not promise: shared memory, which is Level 8's item 2, and wall time, which is
Level 4's.

### Level 2, the filesystem interface, **done**

Eleven numbers, every one reachable from ring 3: the write and stat and list,
the namespace changes, the five `*At` forms, and later the descriptor forms,
`Seek`, `Fsync`/`Fdatasync`, `Fallocate` and the two flag calls, `SetLength`
and the two access queries.  The decisions the level turned on, each because
the alternative is a failure that looks like success:

- **The descriptor's resolved path is the anchor the `*At` and descriptor forms
  share**, and `SyscallTable::path_of` is the one fact they all read.  `init`
  compares each descriptor answer against the path form's for the same
  directory, so a call that resolved a different anchor fails its own exit
  status.
- **`Seek`'s offset is signed, a position past the end is legal and stays, and
  `SEEK_DATA`/`SEEK_HOLE` are absolute positions and not distances.**  The
  first version had a negative check that no test could remove, because the
  conversion below it already refused both ends; the check is gone and the
  comment says so.
- **`Fsync` and `Fdatasync` are asserted on a counting node**, because their
  success leaves no trace on the file: `Fsync` calls `sync` once and not
  `sync_data`, `Fdatasync` the other way round.
- **A truncate does not move the descriptor's position**, so a caller that
  writes, truncates and writes again appends.

The level's first boot turned up the Level 7 flush gap: the driver never
negotiated `VIRTIO_BLK_F_FLUSH`, so an `Fsync` hung to the gate's timeout.
That record lives in Level 7's item 7.1.

### Level 3, the process model, **done**

`SpawnProcess` starts a program from a file as a child the caller can wait for
by pid, and all six signal numbers serve, with a handled signal delivered to
the program's own handler and `SigReturn` putting the interrupted context
back.  The supervisor path reaps: a named wait consumes the exit status once,
and the next spawn reuses the slot in place.  What the level did not promise:
threads (one task per process, and a thread is a decision and not wiring), and
a wait that names a timeout.

### Level 4, time and randomness, **done**

`GetTimeOfDay`, `GetRandom`, `SystemInfo` and `AbiInfo` are served and
reachable from ring 3; the sources are the machine's counter divided by the
rate it reports, and a ChaCha20 stream over that.  The ABI grew a `TimeRecord`,
an eight-counter `SystemInfo` under one selector, and the three-constant
`AbiInfo` a program can make before it trusts any other call.  Stated limits,
each a property of this machine and not a gap: `CLOCK_REALTIME` answers
`Unsupported` because there is no real-time clock driver, and the generator's
seed is timing because there is no hardware entropy source, so the bytes are
fit for a nonce or a salt rather than for a key an attacker is motivated to
recover.  The aarch64 stop that used to shadow this level was a software
interrupt at the GIC's reset priority, and it is fixed.

### Level 5, the network, **done**

A stack, not a driver: IPv4, ARP, ICMP, UDP, TCP, then IPv6 with NDP, then
DHCP, DNS and SLAAC, then the six protocols below it.  All **43** of the
level's numbers are served, and `virtio_net` moves frames and stops there on
purpose.  The census has no network row because of it.  The decisions and
limits worth keeping:

- **The stack landed `net`-first.**  IPv4, the ARP cache, ICMP, UDP and the
  TCP state machine were host-tested over hand-built bytes before any syscall
  existed, which put the largest and least certain part of the level on the
  host and nothing in the kernel depending on it.
- **IPv6 is a second family, not a longer address.**  The checksum moved into
  a pseudo-header, ARP is replaced by NDP, and the transports are keyed on an
  address type that carries its family.  `Ipv6Status` (197) is a new number
  above the frozen boundary, because the addresses do not fit `NetworkStatus`'s
  four-byte field and the frozen range's record layouts are contracts.
- **A zero UDP checksum is refused over IPv6**, because IPv4's zero means "not
  computed" and IPv6 has no such value.
- **Fragments are reassembled** under a bounded cache, with RFC 5722's rule
  that an overlapping piece takes the whole datagram with it, and a datagram
  for an unbound port answers `Delivery::Unbound` so the port-unreachable
  report a sender is owed can be written.
- **The machine configures itself**: DHCP for the IPv4 address, DNS against
  the lease's server, SLAAC for the global IPv6 address.  Before that the
  addresses were constants named after QEMU's user-mode network, and a machine
  that was not QEMU's could not join a network at all.
- **The machine limits, measured and stated**: QEMU's user-mode network is
  refused `ipv6=on` because it stops answering IPv4 ARP, so the boot's four
  IPv4 exchanges would pay for an NDP peer that does not answer either; and
  the receive wait has never executed on that network, because the reply is
  already in the ring when the doorbell returns.  Both records live beside the
  code they constrain, and a later change that "fixes" one of them is undoing a
  measurement.
- **Still open, and its own step**: DHCP rebinding, DHCPv6, and a TCP timeout
  that measures a round trip instead of using a constant.  Off the list:
  congestion control, out-of-order receive, path-MTU discovery and the
  IPv6 default route, each of which landed.

### Level 6, the filesystems, **done**

Ten filesystems the old tree has and this one did not: `ext4`, `fat32`,
`exfat`, `ntfs`, `btrfs`, `xfs`, `f2fs`, `erofs`, `squashfs`, and the old
`fuse` client.  **All ten are here.**  This level was about moving them, not
about completing them, and what each one can do is the old tree's answer
carried over and, where a write path was missing, built:

| format | here | what it does |
|---|---|---|
| `ext4` | `fs/src/ext4/` | reads and writes; extent tree, an indirect fallback, and the JBD2 journal replayed and written |
| `f2fs` | `fs/src/f2fs/` | reads and writes; log-structured appends, NAT/SIT caches, two checkpoint copies |
| `xfs` | `fs/src/xfs/` | B+tree extent and directory readers, journal replay, an in-place write into extents a file already has per RFC 0011, and the eight metadata mutations refused |
| `fat32` | `fs/src/fat32/` | reads and writes; FAT12 12-bit packing, FSInfo, LFN sets |
| `exfat` | `fs/src/exfat/` | reads and writes; the checksummed boot region, 32-bit FAT plus allocation bitmap, NoFatChain streams |
| `iso9660` | `fs/src/iso9660/` | reads and writes; whole write path, with path tables rebuilt from the tree |
| `ntfs` | `fs/src/ntfs/` | reads and writes; MFT and attribute lists, index trees split and merged, the cluster bitmap, LZNT1 streams, and a harness judging it against a volume `mkntfs` made |
| `squashfs` | `fs/src/squashfs/` | LZ4 and ZSTD metadata and data blocks, fragments; an in-place write into a single uncompressed block per RFC 0010 |
| `erofs` | `fs/src/erofs/` | reads and writes; compact inodes, flat block mapping, 16-byte fast symlinks, in-place overwrite and append-to-grow per RFC 0009 |
| `btrfs` | `fs/src/btrfs/` | superblock, chunk map, checksummed trees; a named `write_unverified` into an uncompressed extent per RFC 0012, whose data checksum is left stale by design |
| `fuse` client | `fs/src/fuse/` | reads and writes through the protocol; each VFS operation is a request, so what it can do is what the program on the other side does |

**The goal was that all ten can write, and it is met in four different
scopes.**  The four that were readers each got a write path of its own, and
the four RFCs are what say how far each one goes:

- [RFC 0009](rfcs/0009-let-erofs-write-on-the-volumes-it-can-read.md), `erofs`:
  overwrite in place and append to grow, on a flat uncompressed volume whose
  files are at most four blocks.
- [RFC 0010](rfcs/0010-let-squashfs-write-in-place-on-one-block-files.md),
  `squashfs`: one write into a single uncompressed block, changing no length,
  because SquashFS stores each block's length in a header every later block's
  position is computed from.
- [RFC 0011](rfcs/0011-let-xfs-write-into-the-extents-a-file-already-has.md),
  `xfs`: bytes inside the extents a file already has, with no allocation, no
  extent update and no journal commit -- and XFS does not journal data, so a
  write of data bytes was never one the log would see.
- [RFC 0012](rfcs/0012-let-btrfs-write-into-an-uncompressed-extent.md),
  `btrfs`: an uncompressed extent, through a call **named** for its cost,
  because Btrfs checksums every data block in a tree this driver never parses.

The order was by what each format needs rather than by size, and the last one
is the narrowest for a reason no other format has.  What remains on this level
is not a fifth format: it is the checksum tree `btrfs`'s write leaves stale,
named in RFC 0012 as the project that would make its `write` servable.

`ReadOnlyFileSystem` in `fs/src/filesystem.rs` is the blanket impl a read-only
format gets for free: it supplies every mutation as `PermissionDenied`.  It is
the right shape for a view over kernel state; it is the wrong final shape for a
storage format, which is why `fat32`, `exfat`, `iso9660` and `ntfs` implement
`FileSystem` directly, and why the four that stayed readers say so in their own
documentation rather than hiding behind the blanket.

This was one level and not ten, because they share one thing worth deciding
once: **a filesystem in this tree is a module inside `fs` that implements
`VNode` and `FileSystem`** and brings its own on-disk parser, with `fs/src/pyrofs/`
as the shape the ten ports follow.

### Level 7, the drivers, **done but for two placeholders**

Six bodies of work plus what the old tree did not have, each landed with the
boot line that proves it.  The order was by what each one unblocked, and 7.1
through 7.2b came first because a console changes what a demonstration *is*.

- **7.1, the flush.**  `VIRTIO_BLK_F_FLUSH` is negotiated, and a flush goes out
  as the two descriptors the specification names.  Found by a Level 2 `Fsync`
  that was served and unusable; the second defect behind it was a flush built
  as three descriptors, which twenty-three host tests could not see because the
  fake device read the chain with the same assumption the driver wrote with.
  The fake device walks the chain now, and the shape is assertable.
- **7.2a, the display.**  `drivers/display/vga` drives the bochs-display's
  registers, reads back the mode the **device** reports, and sets 1024x768 at
  32 bits.  One correction it made on the way: a gate line that asserted an
  exact shootdown count now says what the count is, because mapping the two
  display BARs made it four.
- **7.2b, the console.**  A character grid over the framebuffer, the font and
  the scroll in `drivers/display/text` with eighteen host tests, and the kernel
  half as a second sink beside `arch::serial`, which 767 call sites name.  It
  brought `WriteDebug` (1) and `ReadConsole` (4) with it; the keyboards and
  Level 9's shell made the second real.
- **7.3, `nvme`.**  The wire format as `drivers/storage/nvme` with twenty host
  tests, which caught the old tree's `IdentifyController` reading the serial
  number as a namespace count because nothing checked an offset.  The
  controller completes a read and the namespace is a block device.  Three
  specification errors were found and fixed on the way, each recorded so the
  next attempt does not rediscover them: a queue's base address must be page
  aligned (the first version handed the controller a `Vec`'s addresses and the
  controller answered `CFS`, "I am fatal"); `Create I/O Submission Queue` has no
  enable bit, and setting `DW11` bit 1 made the queue urgent rather than
  enabled, which QEMU never noticed because it validates only `PC`; and the
  completion queue's doorbell must be written after the queue is created.  The
  fourth error, the one that had looked like a controller defect, was this
  driver's own doorbell layout: queue 1's submission tail sat where queue 0's
  completion head is, so the driver rang a completion nobody awaited and the
  command sat in a ring nothing read.
- **7.4, `ahci`.**  Worth stating precisely, because an earlier version of this
  page implied it was not landed: it is, and the boot's AHCI controller
  exercises it.
- **7.5, `xhci` and USB.**  The wire format as `drivers/usb/xhci`, the
  controller, the HID keyboard and the mass-storage device, with the bus scan
  finding them and the interrupt wiring delivering their reports.
- **7.6, `virtio_gpu` and `virtio_input`.**  Both devices on the virtio
  transport: the display paints a band and the screendump is checked from
  outside the guest, which is the half a serial log cannot carry; the keyboard
  delivers its events through the queue Level 9's shell reads.
- **7.7, `pcspkr`.**  PIT channel 2 in mode 3, played and silenced, with the
  write as the evidence a serial line can carry.

The two placeholders are `e1000` and `sound`: reserved crates with no device
this tree boots with, and no gate that could drive one.  VIRGL is stated as
absent rather than open: the machine this host can configure does not offer it.

### Level 7.5, the defects a contributor found, **done**

A contributor read the tree and reported five kernel defects and three
engineering ones.  All were real, and every one was a case the gates could not
see: the boot's programs are this tree's own, and nothing in it ever passed the
kernel a pointer, an ELF or a fault it did not mean.  The full record with each
code site and severity is `docs/status.md`'s "Known defects"; what this page
keeps is the list and the rule.

- A user pointer's **value** was checked and its **mapping** was not, so a
  number inside the window and outside the mappings faulted in the kernel.
  Fixed by `address_space::user_range`, which walks the running task's own root
  one page at a time, sharing the leaf walk with the fault handler so the
  validator and the handler cannot disagree.
- The other four kernel defects and the three engineering findings, each with
  its own test that fails without the fix; the retired-space bound that
  followed them is fixed too.
- The one item that is open is the class and not an instance: nothing here runs
  a hostile program, so the next defect of this kind will also survive a green
  gate.  `docs/status.md` records it under Open.

The rule the level leaves behind: a test that fails without the fix is the only
thing that makes a green gate mean the defect is gone.

### Level 8, the mechanisms the numbers name, **done but for three rows**

The syscall gap restated as work: roughly twenty mechanisms, ordered by what
each unblocks rather than by size.  Seven are done whole, and their decisions
live in `docs/status.md` and the RFCs; what this page keeps is the state of
each row and the decision behind it.

1. **Descriptors and the file interface.  Done.**  `Dup`, `Dup2`, `Fcntl`,
   `Poll`, `SetFdFlags`, the four extended-attribute calls, the six access and
   permission calls and the two file-flag calls.  The decisions inside it: a
   duplicate is a second **handle** on one thing, not a second file; `FD_CLOEXEC`
   lives in `SetFdFlags` because this tree's `exec` keeps every descriptor and
   closes what it marks, so accepting the bit in `F_SETFD` would record a
   promise nothing keeps; and an access query is computed from a token the
   task's MAC label builds, because a kernel token bypasses the discretionary
   check and would answer "allowed" for every file in the tree.
2. **Shared memory.  Done.**  `ShmGet`, `ShmAt`, `ShmDt` and `ShmCtl`, on the
   decision in [`docs/rfcs/0001`](rfcs/0001-name-a-memory-region-two-processes-both-map.md):
   a table from a key to a run of frames, owned by no address space, where an
   attach maps writable and marks nothing copy-on-write.  The evidence is the
   fork whose child's write the parent reads back.
3. **Synchronisation, `Futex`.  Done.**  One number over the scheduler's own
   park, with the comparison under the same lock the wake takes; RFC 0002 is
   the argument.
4. **Timers and notifications.  Done.**  Seven numbers over one mechanism, the
   object's `WaitKey` from RFC 0003.
5. **Multiplexing.  Done.**  Three numbers over the registration table RFC
   0004 decides.
6. **Message queues.  Done.**  Six numbers over a named queue whose send and
   receive park on one key.
7. **Identity.  Done.**  Six numbers, with the password stored as a per-write
   salt and a `pbkdf2` hash.  No call in this ABI verifies a password, which
   `docs/status.md` records.
8. **Introspection.  Seven of nine.**  The three listings, `Prctl`'s two
   name options, the two affinity calls and `KernelLog` work.
   [RFC 0007](rfcs/0007-give-the-kernel-a-log-ring-and-a-call-that-reads-it.md)
   is the decision that served the log: a ring of the lines the kernel
   already prints, filled by a sink in each machine's console writer, and a
   call that reads it at an offset or probes its size.  `Ptrace` and
   `Seccomp` stay refused, and they are the row's honest remainder: one
   needs a debugger interface and one a filter, and this tree has decided
   against both.
9. **The app's own calls.  Thirteen of twenty-three.**  `ImagePath`,
   `ArgCount`, `ArgValue`, `EnvCount`, `EnvValue`, `CurrentDir`,
   `SetCurrentDir`, `Yield`, the three mount calls, `ListBlockDevices` and
   `Sync`.  Refused: `AppId`, `AppVersion`, `ManifestPath`, `RestartSyscall`,
   `CompactMemory`, `Mlock`, `Munlock`, `Madvise`, `RepairVolume` and
   `FuseMount`.
10. **io_uring.  Refused.**  A second way to do what every call above already
    does, and nothing needs it.
11. **Power, audit and the policy's path rule.  Five of nine.**
    `CpufreqGet`, `CpufreqGetRange`, `AuditSetEnable`, `AuditReadLog` and
    `MacSetPathType` work.  Refused: the two frequency setters and
    `CpufreqGetTemp`, because there is no interface and no sensor; and
    `InstallPackage`, because it names a package format this tree does not
    have.  `ServiceDeclare` and `ServiceStartAll` were on this row and came
    off it: the service family serves a handle and a submit instead, on the
    decision RFC 0005 records, and the runbook stays user space's.

The GPU calls are two served and seven refused: `GpuDeviceInfo` and
`GpuSetScanout` are real because Level 7's `virtio_gpu` is; the other seven
describe a VIRGL context, and this kernel's display driver speaks 2D commands
only.  They are named one by one because "and its seven siblings" is what let
them fall off a list the first time.

### Level 9, the programs, **done**

The old tree's shell was 2,639 lines and its command set 528 more.  This
tree's version grew into the same shape by increments, each one a commit with
its own gate line, and the full record with every evidence line is
`docs/status.md`'s Level 9 section.  What the level landed:

- **A command loop**, over `ReadConsole` parking with a deadline, and six
  commands: `help`, `echo`, `pwd`, `ls`, `cat` and `exit`.
- **Arguments**: the kernel does not split what a spawner passes, and the
  exec block carries it to `ArgCount` and `ArgValue`.
- **Shift, punctuation and a layout table** the program owns, because the
  kernel hands over scancodes and a layout is a program's decision.
- **A redirection both ways** and **a pipe**: `<`, `>`, `>>` and `|` over one
  output sink and one input sink, the pipe through the kernel's own `Pipe`
  with the write end closed before the read.  The line is walked as segments
  between unquoted operators, and the parser is `apps/shell/src/line.rs`,
  host-tested.
- **Quoting**, additive rather than a second language: a quoted run keeps
  every byte inside it, an unterminated one is refused, and the defect it
  fixed was a redirection that read `>` inside quotes as its own.
- **A prompt**, on a line of its own, because the console's output is the
  kernel's log.
- **History and the kill**: the last eight lines, `up` and `down` walking
  them, Ctrl-U forgetting the line being typed; the walk is
  `apps/shell/src/history.rs`, host-tested.  There is no cursor and no
  insert, because the console is an append-only log.
- **An environment**: one record, `PATH=/bin`, written into every exec block,
  because there is nothing to inherit and no call to set one.  A
  spawner-passed environment is a third word on the spawn calls, an ABI
  decision for 1.0.
- **A supervisor**: `apps/service_manager` starts the service `init` declares,
  answers its announcement, restarts it once under a bounded policy, and gives
  up on the record.  It uses only the process calls Level 3 served; it does
  not touch Level 10's questions.

Two kernel defects the level's boots found on the way, both fixed and both
recorded where they live: the pipe branch of `Read` took the caller's buffer
from the offset slot, and the HID report processor injected a make code on
every report that carried its key, so a held key was one keystroke read as
two.

### Level 10, the device model, and what "everything is a service" would mean, **not started**

**Deliberately last.**  A handle a program can give away is a design decision
about what a descriptor *is*, and making it before the filesystems, the drivers
and the mechanisms have landed would decide it against an incomplete set of
things a descriptor has to name.  It is also the one level whose *size* is small
and whose *consequence* is large: `abi` would grow a wire record and a
numbering, `kernel` the transfer itself and nothing about what is transferred,
and everything above it, what a service is and how it is found, is user space.

Every other level on this page is code.  This one is a decision.  Today a
`Descriptor` is a `File` or a `Pipe`, both of which are things the kernel
implements; a service handle is a third thing the kernel only has to *route*.

What the level would have to decide, in the order the decisions depend:

1. **What a handle names.**  A service, a capability, or a right over an object
   the kernel already has.  `rights` is a crate with two constants and no
   consumer; it was put at layer 0 for exactly this, and this is the change
   that would give it one.
2. **How a handle crosses a process boundary.**  The same call that makes
   `Fork` copy descriptors is the one that would have to *transfer* one, and
   the difference between copying and transferring is what
   `Descriptor::for_owner` is written by hand to get right today.
3. **What the kernel guarantees about a handle it did not create.**  This is
   the part that decides whether the tree stays a monolithic kernel or grows a
   distributed one.  `docs/async_io.md` argues the position: the kernel
   supplies mechanism, a name-to-service table and a submit/complete queue,
   and the *policy* of what services exist stays in user space, where a
   service that crashes can be restarted.  A kernel that grew "discovery",
   "migration" and "shared state" of its own would be the bloat the same
   document warns about, because every device type adds kernel code and the
   set of device types has no bound.
4. **Whether a distributed layer ever exists on top of the mechanism.**  The
   test of whether it can is whether `abi`'s records are stable enough that
   two implementations of them can talk, which is the same test the syscall
   numbering already passes.

So the intended shape of Level 10 is **not** a distributed bus in the kernel.
It is: `abi` grows wire records and a numbering for capability transfer;
`kernel` grows the transfer itself and nothing about what is transferred; and
the kernel's service table gains its first real consumer.  The supervisor
body Level 9 landed is the user-space half that was already possible without
the decision, and it is the reason the remaining shape is narrower than this
page once claimed.

**The transfer is served, and it is the part the four questions decided.**
[RFC 0005](rfcs/0005-let-a-program-give-a-handle-to-another-process.md) is the
decision the implementation follows, and its status is **Implemented**: a
handle opens by name, submits, and moves between processes, which is the
mechanism the four questions were asked to shape.  What the level does not
have is the thing the RFC names as the larger half, a **device** behind the
service trait, whose request carries bytes safely; that decision is now
written as [RFC 0006](rfcs/0006-put-a-device-behind-the-service-trait.md),
status **Implemented** -- the boot's block device under the name `block`, a
byte submit that copies into kernel memory and parks, and the tick as the
poller that wakes it.  The level's own open question is the narrowing both
RFCs name, and it is written as
[RFC 0008](rfcs/0008-narrow-a-handle-before-it-is-given-away.md), status
**Implemented**: a handle carries a rights mask, the donor narrows it at the
move, and every path that multiplies a handle copies rather than grants.
A write-capable block handle is now expressible; whether it should reach the
volume is the volume's policy, not the absence of a mask.

### In parallel, the drivers

`e1000` and `sound` are placeholders: a doc comment and `#![no_std]`, with no
device to drive and no gate that could drive one.  `virt` is not: it is a
header that states the guest/host question and which half comes first, and it
has no code because nothing has needed one.  None of the three blocks a level
above; each is an independent piece of work with its own gate line.  No counts
are given here for the reason this file's inventory section gives: a size
maintained by hand is wrong within a month.

---

## What this file is not

Not a schedule.  Not a claim that the levels are the only order, a driver could
come first, or the filesystem interface before memory if `Write` were wired to
a buffered file.  It is the order the dependencies impose, which is the part
that cannot be chosen.

Not a census.  When a level lands, its line moves to `docs/status.md` with the
boot line that proves it, and this file keeps the state and the decision, the
same rule `docs/status.md` states about itself, one document over.
