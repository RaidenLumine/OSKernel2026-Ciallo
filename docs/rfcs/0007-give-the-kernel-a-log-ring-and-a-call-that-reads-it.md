# RFC 0007: Give the kernel a log ring, and a call that reads it

- **Status:** Implemented
- **Author(s):** Raiden Lumine <2557597107@qq.com>
- **Date:** 2026-11-21
- **Supersedes:** none

## Summary

Serve `KernelLog` (52), the last refusal in Level 8's introspection row that
is a missing mechanism rather than a missing device.  The kernel gains a fixed
ring of the lines it already prints, a hook in each machine's console writer
fills it, and the call reads it back into a caller's buffer: an offset, a
pointer and a length, with a length of zero naming the ring's current size.
The ring is the kernel's own memory, written by the one path every log line
already takes, so a program asking what happened reads the same bytes the
serial port received.

Two numbers are not spent: the call is the one the ABI already reserved, and
its shape is the reference tree's, which this document states and argues.

## Motivation

[`docs/status.md`](../status.md) records `KernelLog` as refused **by name**,
with the reason: "this kernel writes its log to the serial port and keeps no
ring of it in memory, so there is nothing to answer with.  A call that
answered zero bytes would be indistinguishable from a log that is empty, which
is a different fact."  The reason is right, and it names the work: the tree
has no log ring, so the honest answer today is a refusal.

Why it is worth building now rather than leaving refused.  Every other
refusal in the row needs something this tree has decided not to have --
`Ptrace` a debugger interface, `Seccomp` a filter, `io_uring` a second way to
do what every call already does.  `KernelLog` needs only a buffer and a copy.
And the tree already has the value the call would deliver: a boot's whole
argument is its log, every `protofire:` line is the evidence its gates read,
and a ring is what lets a *program* read that evidence instead of a host
reading it off a socket.

The cost of the refusal is the one that shows up every time a program is
debugged here: the only reader of the log is whoever is attached to the
serial port.  A shell command that showed the last lines would be a
one-syscall addition on top of this call, and the tree's own defect hunt --
the pipe's offset slot, the HID make transition, the riscv64 copy-back -- each
began with a human reading `protofire:` lines over a socket.

## Current state

The parts this decision has to fit into, by file.

**One writer, three implementations, one shape.**
`arch/x86_64/src/serial.rs`, `arch/aarch64/src/serial.rs` and
`arch/riscv64/src/serial.rs` each define `write_str`, and each is the same
six lines: `for byte in text.bytes() { push(byte) }`.  `push` appends to a
**per-CPU** line buffer and flushes it to the device at a newline, which is
what makes a line atomic and a CPU's own output ordered.  Every console
function goes through `push`, including `write_u32` and `write_hex`, so
"everything the boot prints" is exactly "everything that reaches `push`".

**`arch` cannot name the kernel.**
[`scripts/layering.txt`](../../scripts/layering.txt) puts `arch` below the
kernel and states the rule the kernel's own half keeps: the parts of `ipc`
and `power` that need a machine "reach the kernel through an injected hook
rather than by pulling the crate up here".  A ring defined in the kernel
therefore cannot be filled by `arch` naming it; the machine has to be told
where the hook is.

**The hook pattern already exists, three times over.**
`arch/src/lib.rs` re-exports `set_call_sink`, `set_fault_sink` and
`set_preempt_sink` from each machine, and
[`kernel/src/programs.rs`](../../kernel/src/programs.rs) installs the kernel's
own functions into them before any program runs.  A log sink is the fourth of
that family and the cheapest: it takes one `&[u8]`, it may be called from an
interrupt, and it may not allocate or block.

**The refusal is written where the call is served.**
[`kernel/src/process/introspect.rs`](../../kernel/src/process/introspect.rs)
refuses the number with the paragraph above as its reason, and
[`user_abi/src/lib.rs`](../../user_abi/src/lib.rs) carries the number
(`SYS_KERNEL_LOG`) and a comment saying the kernel keeps no ring.  Both move
in the change that serves it, which is where a reader looks.

**The ABI has a number and no record.**
`KernelLog = 52` is declared in [`abi/src/number.rs`](../../abi/src/number.rs)
and nothing else in `abi` names it.  The reference tree's call is the shape,
and it is not a record: see the decision below.

**A ring already exists in the tree.**  `libs/audit`'s `AuditBuffer` is a
lock-free ring of fixed-size records with a producer, a publish index and a
consumer, and `AuditReadLog` drains it.  It is the wrong shape here -- its
entries are audit events, not text, and its consumer is a drain rather than a
positional read -- and this document says why rather than reusing it.

## Design

### The call

The number and the words are the reference tree's, unchanged:

    kernel_log(offset, buffer, length)

- `length == 0` is the **probe**: the answer is the ring's current size in
  bytes, and nothing is written.  This is the one thing the refusal's own
  paragraph demands -- "a call that answered zero bytes would be
  indistinguishable from a log that is empty" -- so the way to ask how much
  there is and the way to read it are one call.
- `offset` is where to start, and the answer is the number of bytes copied.
  An offset past the end answers zero, which is the true answer for a reader
  at the end rather than an error: a caller that polls with the size it last
  read uses exactly that to learn nothing has arrived.
- `buffer` is the caller's, admitted writable with the same user-range check
  every buffer-taking call makes, and `length` is bounded by the ring's own
  size: a caller asking for more than the ring can hold is asking for bytes
  that do not exist.

`length` is one of the call's own words rather than a separate probe number,
because a probe is not a second operation: it is this one, with nothing asked
for.  That is the same reading `Read` gives a zero-length buffer.

### The ring

A `static` in the kernel: a fixed byte array, a write position, and a length,
under the scheduler-independent lock the tree uses for state a fault path may
touch.  Two properties, each argued:

**Bytes, not records.**  The log is text and its reader wants text.  A ring of
records would need a record type the kernel does not have, and the call's
answer is a byte count, so a ring of bytes is the shape the call already
assumes.  `libs/audit`'s ring is a ring of `AuditRecord` values with a
producer and a drainer; reusing it would mean either a second record type or
the audit buffer answering text it was not built for.  The two rings stay
separate for the reason RFC 0005 kept the handle mailbox apart from the signal
ring: the shapes are different and coupling them would couple two paths to
one lock.

**Overwrite the oldest, and say so once.**  A log ring that refuses a write
when full stops recording exactly when there is most to record.  The ring
overwrites its oldest bytes instead, which is what a ring is for, and the
first overwrite of a boot prints one line to the serial port saying the ring
wrapped.  That line is the evidence that a reader who started at the end did
not read the whole boot, and without it a wrapped ring would look like a
short log.

**The size is the ring's, not one boot's.**  The call's probe answers the
bytes currently held, not the bytes ever written; the ring is a window, and a
window's size is how much is behind it.

### The hook

`arch` gains one more sink beside the three it has:

```rust
pub fn set_log_sink(sink: fn(&[u8]))
```

and each machine's `push` calls it, under its own line discipline rather than
per byte: the sink is called **once per completed line**, with the line's
bytes including its newline, **after** the device has the line and the
console lock is released.  Per line and not per byte, because the sink takes a
lock and the lock is the thing a per-byte call would take once per character
of the boot's log; after the hand-over, because a sink that printed while a
line was still buffered for the device put its own announcement in the middle
of that line -- measured as `a program woke, 1 of themprotofire: the kernel log
ring wrapped`, which is why the implementation calls it where it does and not
at the point this paragraph first said.

The sink is a plain `fn(&[u8])` rather than a closure for the reason the other
three are: it is installed once, from the kernel, before any program runs, and
a sink that could be replaced at run time would be an injection point into the
one path every line takes.

A build with no sink installed prints exactly as it does today: the hook is a
function pointer that is null until the kernel installs one, and `push` checks
it the way `preempt` checks its own sink.  That is what keeps a host build and
a machine whose kernel has not reached the install point working unchanged.

### What a line is

A line is the bytes `push` accumulated up to and including the newline, which
is the unit the console already flushes.  That definition is what makes the
ring's content the log a reader saw: the kernel's `write_str` calls are
composed of whole lines and fragments, and grouping by the flush point is the
only grouping that does not guess where a caller meant a line to end.

A line longer than the per-CPU buffer is truncated by the console before this
hook sees it, which is the console's existing behaviour and not this change's
to alter; the ring records what the device would have printed.

### Where the copy runs

The read copies out of the ring into the caller's buffer under the range
check, the same discipline every buffer-taking call keeps, and the ring's lock
is taken for the copy and released after it.  The copy does not hold the lock
across the user write: the caller's buffer is the caller's, the ring is the
kernel's, and a page fault on the far side of a lock the log path needs is the
kind of coupling this tree keeps finding.

The copy resolves copy-on-write explicitly before writing, page by page, for
the reason RFC 0006's byte submit records: a fork demotes the caller's
writable pages, `user_range` admits the demoted page as the logically writable
thing it is, and a supervisor-mode fault taken to settle it is a path riscv64
measured as fatal.

## Alternatives

- **A `/system/logs/kernel` file instead of a call.**  That is the reference
  tree's other half, and it loses here because this kernel's namespace has no
  virtual files: every node `fs` serves is a real volume's, and a file whose
  reads are a syscall in disguise would add a `VNode` implementation, a
  mount, and a path a program must know -- to deliver bytes the number 52
  already reserves.
- **Reuse `libs/audit`'s ring.**  It loses on shape: its entries are
  `AuditRecord` values with a producer and a drain, and the log's reader is
  positional and wants bytes.  A second consumer on one ring is the coupling
  RFC 0005 refused between the mailbox and the signal ring.
- **Let `arch` own the ring.**  It loses on layering: `arch` is below the
  kernel, the ring is kernel state with a lock and a size policy, and the
  `ipc` and `power` precedents put the machine's half behind an injected
  hook for exactly this reason.
- **A separate probe number.**  It loses because the call already has a word
  that can say "nothing asked for": `length == 0` is the probe, the same
  reading `Read` gives an empty buffer, and it costs no number.
- **Capture every byte as it is written, with a buffer per CPU.**  It loses
  because the log's whole use is a reader asking what the machine did, in one
  order, and a per-CPU ring would make that order a question the reader has
  to answer.  The line buffer is per CPU; the ring is one, and the lock is
  what makes the interleaving one order rather than two.
- **Refuse the call as today, and record the reason.**  It is what the tree
  does now, and it loses because the reason it gives -- "there is nothing to
  answer with" -- is a statement about this build, not about what the call
  should be.  The ring is a buffer and a copy; `Ptrace` and `Seccomp` are the
  refusals that need machinery this tree has decided against, and `KernelLog`
  is not among them.

## Drawbacks

- **The boot's log now takes a lock per line.**  One uncontended lock in the
  path a boot already takes a lock in (the console's own, for the device), and
  the ring's is narrower.  A boot prints a few hundred lines; the cost is not
  measured because it is not a question the ring changes -- and if it ever
  is, the sink is the one place to make it cheaper.
- **A reader of the ring reads the kernel's memory only after it wrapped.**
  The ring holds the last N bytes, and N is a bound this document picks.  A
  program that starts at zero after a wrap reads the middle of a line, which
  is honest for a window and confusing for a reader expecting a start.  The
  wrap line the ring prints once is the answer, and the call's probe plus the
  offset is the reader's tool: a program that keeps the last size it read
  never has to guess.
- **The ring is a second consumer of the log path beside the device.**  A
  ring that grew a bug would not corrupt the console, because the sink is
  called after the line is handed over, but a ring that took a lock the device
  path could wait on would be a boot that stopped printing.  The lock order is
  stated so it can be checked: the sink holds the ring's lock and nothing
  else, and the device lock is taken by `push` around the hand-over, never
  inside the sink.

## Compatibility and migration

Number 52 is served rather than refused, so a program that called it before
this change and was told `NotImplemented` now gets bytes.  That is the one
compatibility statement this document has to make, and it is the same one
every served number made: a refusal is what a caller already had to handle.

The other 26 refusals are unchanged, `Ptrace` and `Seccomp` included, and the
census moves from 175 served of 201 variants to 176.

A program that never calls 52 sees nothing but the wrap line, which prints
only if the boot filled the ring.

## How this is proven

Three layers.

**Host tests**, in the kernel's own test module where the address-space and
block-table races live: a ring that takes bytes, answers its size, reads at an
offset, answers zero past the end, wraps and keeps the newest bytes, and a
probe that writes nothing.  The sink is exercised through the same function
the boot installs, so what the tests drive is what the machine calls.

**The boot**, in `init`, where every level's program-side exercise lives:
probe the size, read a window into a buffer, and require that the bytes read
are lines the log already printed -- the ring's bytes begin with `protofire:`
if the reader started at zero, and a boot long enough to have wrapped begins
mid-line, so the assertion is on the **probe, a read, and a second read that
agrees**, not on a particular first byte.  `init` also asserts that the offset
past the end answers zero and that the probe answers a size it can read.
The gate's lines:

```
protofire: the kernel log answered
protofire: the log read answered
```

**The mutations**, two: delete the sink's install so the ring stays empty and
the probe answers zero -- the program's own check fails; and delete the
overwrite so a full ring refuses instead of wrapping -- a boot that fills the
ring then reads a size that stopped growing, which the boot's probe sequence
catches.  Whether the boot fills the ring is measured N of M before the wrap's
own evidence is required; the ring's size is chosen so that it does, since a
gate that never reaches the state it tests is a gate that tests nothing.

## Unresolved questions

- **The ring's size.**  A bound this document picks and the implementation
  states: large enough that a boot's own log fits, small enough to be a
  buffer rather than an allocation a boot must plan.  The number belongs in
  the code with its arithmetic, not here with a claim.
- **Filtering by level or caller.**  Every line the kernel prints is one
  class today, so a filter would be a field with one value.  The day the log
  grows a severity, the ring's entry carries it and the call gains a word.
- **A ring that outlives a boot.**  It does not, deliberately: the ring is
  boot memory like the frame pool, and a machine that rebooted has a new log.
  A persistent log is a storage decision, and the volume is where that
  decision would live.
