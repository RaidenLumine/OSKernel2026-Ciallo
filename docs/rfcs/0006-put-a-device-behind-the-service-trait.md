# RFC 0006: Put a device behind the service trait

- **Status:** Implemented
- **Author(s):** Raiden Lumine <2557597107@qq.com>
- **Date:** 2026-11-21
- **Supersedes:** none

## Summary

Give the service table its second entry, and its first device: the boot's own
block device, served under the name `block`, read from ring 3 through the
handle mechanism
[RFC 0005](0005-let-a-program-give-a-handle-to-another-process.md) landed.
One new syscall number carries the words a byte transfer needs, the bytes
travel in kernel memory the submit path owns -- copied in at submit, copied
out at completion, never a user pointer inside a request -- and the submit
parks until the transfer finishes, which makes the block service the first
service that completes later than the call that asked.

Two of the questions
[RFC 0005](0005-let-a-program-give-a-handle-to-another-process.md) left
unresolved are decided here, because this is the change they were waiting
for: where a request's bytes live, and where a pending service's poll runs.

## Motivation

[`docs/async_io.md`](../async_io.md) has said what the larger half is since the
service table landed: "a **device** behind the trait", and it names the
candidate -- the block device, whose `unsafe` buffer contract "has to be
described in a request that carries only two words".  [RFC
0005](0005-let-a-program-give-a-handle-to-another-process.md) landed the handle
mechanism and then scoped its own submit to the two words "for exactly that
reason": a request whose bytes are a buffer needs a borrowing discipline this
document now states.

What forces it now rather than later is the shape of what exists.  The handle
mechanism serves, and its first consumer is the clock, which answers in the
call and carries no bytes; a submit that always answers in the call proves the
routing and proves nothing about waiting.  The service table's own header says
the table is parked until "everything is a service" is decided, and the handle
is half of that decision; a table whose every entry answers immediately is a
table drifting toward decoration, and the device is the half that makes the
trait's one obligation -- a service that accepted a request must eventually
complete it -- something a boot can watch the whole of.

The block device is the right first device for the reason
[`docs/async_io.md`](../async_io.md) gave: it is real.  Every machine the gate
runs has the card, the volume every boot mounts is read through it, and the
driver's contract for a queued transfer is written down and enforced by the
trait that declares it.  A console service would be a second path to
`sys_write_debug`; a block service is the first path to a device that was not
built to be a service.

## Current state

The parts this decision has to fit into, by file.

**The request already says where the bytes go.**
[`async_io/src/request.rs`](../../async_io/src/request.rs) defines the request
as a token, two opaque words and a state, and its own comment names the shape a
block transfer takes: "a block transfer puts a buffer address here and a
length".  [`async_io/src/block.rs`](../../async_io/src/block.rs) is the working
version of that shape: `BlockOp` packs the operation -- read or write, sector,
count -- into the token the caller submits under, the two words carry the
buffer address and the byte count, and `MemoryBlockService` accepts, refuses
`Busy` when the completions it still owes would fill its queue, and completes
out of order.  Every piece of this is tested on the host.

**The device and its contract exist.**
[`devices/block/src/queue.rs`](../../devices/block/src/queue.rs) declares
`QueuedBlockDevice`, whose `submit_read` is the `unsafe` half of this RFC: the
buffer "must stay live and must not move until a poll of the returned ticket
answers `Done`", and no other read may name it.
[`drivers/virtio/block/src/device.rs`](../../drivers/virtio/block/src/device.rs)
implements it over a virtio ring, and the boot attaches it in
[`kernel/src/volume.rs`](../../kernel/src/volume.rs) whenever the bus has the
card, falling back to `MemoryBlockDevice` -- the same trait over bytes in
memory -- when it does not.  The volume mounts on whichever answered, so both
paths serve one trait object of one type.

**The table is installed once, after the mount.**
[`kernel/src/service/mod.rs`](../../kernel/src/service/mod.rs) installs the
clock and freezes the table, and the boot calls it after
`mount_everything`, so the device the mount attached is already built when the
table closes; what is missing is only a way for the install to reach it, which
this RFC supplies by recording the attached device beside the block list the
boot already keeps.

**The two-word submit refuses to wait.**
[`kernel/src/process/service.rs`](../../kernel/src/process/service.rs) submits,
polls a bounded eight times, and answers `TimedOut` past the bound, its own
comment naming the first deferring service as what lands the park.  The park
mechanism itself exists: `ReceiveHandle` parks through
[`kernel/src/scheduler/core/wait.rs`](../../kernel/src/scheduler/core/wait.rs)
and its call restarts on the wake, and the keyed wake
([RFC 0003](0003-name-the-object-a-waiter-waits-on.md),
[RFC 0004](0004-fan-a-wake-out-to-registered-waiters.md)) gives every waitable
object a key a wake can name.  A pipe and a timerfd are waitable objects
today; a service is not yet.

**The tick and the idle loop are the two loops the kernel owns.**
`preempt` runs on every timer interrupt and `idle_until_woken` runs when no
task is runnable, and neither polls anything today.  The device's own
interrupt is wired and counts its messages in
[`kernel/src/lib.rs`](../../kernel/src/lib.rs); it drains nothing.

## Design

### The device, and the name it answers to

The boot installs a second service, `block`, alongside `clock`: a wrapper that
holds the `Arc<dyn QueuedBlockDevice>` the mount attached and implements
`Service` over it.  The name is `BLOCK_NAME = "block"`, a `&'static str` like
`CLOCK_NAME`, and both mount sources install it -- on a machine without the
card the name answers the memory device, which is the same trait, so a program
that opens `block` asks for a device and gets one either way.

The attach records the device the way it already records the block list, and
`install_all` installs the block service over the record before the freeze.
The boot's own line changes from `services installed = 1` to `2`; the gate's
line for it is a prefix and holds.

### The call

One new number, additive above `ReceiveHandle`:

    ServiceSubmitBytes = 202

with five of the six argument registers every machine's call frame carries:

    ServiceSubmitBytes(descriptor, direction, sector, buffer, length)

- `descriptor` names a service handle, the way `ServiceSubmit`'s does.
- `direction` is `0` for read and `1` for write.  **Reads serve; writes are
  refused `AccessDenied`.**  The volume is the boot's, a raw write under a
  mounted filesystem is a policy this tree has not decided, and the decision
  it would need -- a rights mask on the handle -- is the narrowing question
  [RFC 0005](0005-let-a-program-give-a-handle-to-another-process.md) already
  has open.  The refusal is the answer a caller can act on today.
- `sector` is the first sector of the transfer; the service validates it
  against the device's own range.
- `buffer` is the caller's buffer, and `length` its size in bytes: nonzero, a
  multiple of the 512-byte sector, and at most `SERVICE_BYTES_MAX = 4096` --
  eight sectors, a page's worth on every machine this tree builds for, and a
  bound that makes the bounce below an allocation the submit path can afford
  to refuse.  A bigger transfer is the caller's loop of submits.

The existing two-word `ServiceSubmit` is unchanged.  It stays the right call
for a service whose request carries no bytes, and widening its meaning per
service would put the shape of the buffer inside a call that cannot name one.

### The request the kernel builds

The caller never builds a request.  The kernel's submit path builds it, from
the words the call carried and nothing else:

- the token is `BlockOp::Read { sector, count }.token(sequence)`, the encoding
  [`async_io/src/block.rs`](../../async_io/src/block.rs) already defines and
  tests, with the sequence taken from a kernel counter;
- the first word is the **bounce buffer's kernel address**;
- the second word is the byte count.

This is exactly the shape `request.rs` says a block transfer takes, with one
owner changed: the buffer address is kernel memory, not the caller's, and the
reason is the next section.

### The bounce, and the borrowing discipline

The discipline
[RFC 0005](0005-let-a-program-give-a-handle-to-another-process.md) sketched is
stated here as the rule the implementation follows:

1. **A user pointer never enters a request.**  The service sees kernel memory
   and nothing else, so a service can be driven from any context -- an
   interrupt, another CPU -- without the caller's pages being a question.
2. **Nothing is borrowed across a wait.**  The bounce is allocated by the
   submit path, owned by the submitter's in-flight record, and lives until the
   completion is taken.  A caller that exits, or a transfer that outlives the
   call that made it, never leaves the service holding a name for memory
   nobody owns.
3. **The queue's fixed entries hold no pages.**  A pending entry holds one
   address and a length.  The pages behind the address belong to the
   submitter's record, which is where the copy-back finds them.

For a read -- the only direction that serves -- the flow is: the kernel admits
the user range as writable, allocates the bounce, submits, and on completion
copies bounce to the caller's buffer and answers the byte count.  For a write,
the same path in reverse: the caller's bytes are copied into the bounce before
the submit, which is what "copied at submit" means.  The copy is the price of
the discipline, and at 4096 bytes it is the small one.

A task that exits with a request in flight cancels it first, in the teardown
stage where descriptor release runs and with no scheduler lock held, and
drains its own cancel completion before the record drops: a service that
accepted a request must eventually complete it, and a completion no one takes
is the leak the queue's accounting exists to make visible.

### The record, and the park

The task carries one in-flight record, the way it carries the handle mailbox:
the token, the bounce, the caller's buffer address, the length, and the
descriptor.  One submit per task is the bound today; the call is
synchronous-parking, so a task can have at most one, and a deeper record is a
measured later change.

The call runs once and restarts on the wake, the idiom `ReceiveHandle` uses:

- **First entry.**  Validate; allocate the bounce; lock the service; submit.
  A completion in the call -- a device of depth one, or a transfer the device
  finished inside the kick -- is copied back and answered now.  Otherwise the
  record is stored and the task parks on the service's key.
- **Restart.**  The record is the re-entry discriminator, so a restarted call
  never re-submits.  The task takes the service's completion; not ready, it
  parks again; ready and the token matches, the bounce is copied back, the
  record cleared, and the call answers the byte count.

Before it parks the task re-checks under the service's lock, the same
discipline the pipe's waiter and the network frame's use: a completion that
arrived between the submit and the park is answered, not slept through.

### The service is a waitable object

The wrapper carries a `WaitKey` of its own, the way a pipe does, and the
parked submitter parks on it.  This is what "the parked submitter is woken by
the completion's key"
([RFC 0005](0005-let-a-program-give-a-handle-to-another-process.md)) meant:
the key names the service, the completion is the state change, and the wake
names the key.  The coarse `wake_blocked` stays what it is for the paths that
already use it; a transfer that finished should not wake every waiter on the
machine when a keyed wake exists for exactly this.

### Where the poll runs

Three pollers, each with its reason, and no executor:

1. **The submit path, bounded.**  The eight polls a submit already affords are
   the in-call fast path; a device of depth one answers here and never parks.
2. **The timer's tick.**  The tick polls the table's services, one lock per
   entry, and a poll that reports completions ready fires the service's key.
   This is the candidate
   [RFC 0005](0005-let-a-program-give-a-handle-to-another-process.md) named
   first, taken: the devices this table serves are slower than a tick, and a
   poll that costs one lock acquisition per service per tick is a price the
   boot can watch the whole of.
3. **The idle loop.**  The same poll between waits, because a boot whose every
   task is parked has no user-context tick to do it, and a kernel that stops
   polling when its last task parks is a kernel that never wakes.

The lock order is one-directional and stated so it can be checked: the tick
takes the service lock and then the scheduler's, for the wake; no path takes
the scheduler's and then the service's -- the record's cancel runs in teardown
with no scheduler lock held, and the park is taken with no lock held at all.

The device's own interrupt stays what it is today, a count.  Moving the drain
into the handler is the per-driver rule
[`docs/async_io.md`](../async_io.md) states, and it is a later slice taken
when a workload's latency needs better than a tick -- measured, not scheduled.

### The wrapper

`BlockService`, over the device:

- `submit` decodes the token (`None` is an `Err(InvalidArgument)` completion),
  refuses a write token with `Err(AccessDenied)` -- the same answer ring 3
  gets, one policy in one place -- validates the sector range against the
  device, refuses `Busy` by the rule
  [`async_io/src/block.rs`](../../async_io/src/block.rs) measured: the
  completions it still owes plus the pending must fit the queue, then hands
  the transfer to `submit_read` with the bounce.
- The `unsafe` contract `submit_read` states -- the buffer stays live until a
  poll answers `Done`, and no other read names it -- holds because the bounce
  is kernel memory owned by the submitter's record, alive until the completion
  is taken, and named by one transfer only.  The argument is written at the
  `unsafe` block, per the tree's rule.
- `poll` polls the outstanding tickets, retires the finished ones, and reports
  whether completions are ready -- the trait's word, not "something changed".
- `cancel` completes the request as cancelled; `take_completion` forwards to
  the queue.

### What ring 3 sees

`user_abi` grows `SYS_SERVICE_SUBMIT_BYTES` and a wrapper taking the five
words, and the ABI's mirror gate keeps the two sides honest as it does for the
four numbers [RFC 0005](0005-let-a-program-give-a-handle-to-another-process.md)
added.  The answer is the byte count on success and the tree's error codes
otherwise: `InvalidArgument` for a bad direction, count, or bound;
`AccessDenied` for a write; `NotFound` for a descriptor that is not a service;
`Busy` when the service owes more completions than its queue holds.

## Alternatives

- **Let `ServiceSubmit` carry the buffer: the caller names the address the
  request takes.**  It loses because the request's buffer address would then
  be a user word, and a user word in the slot `request.rs` reserves for the
  buffer is the borrow this RFC exists to forbid: the service would hold the
  caller's pages across a wait, with nothing but the caller's good behaviour
  keeping them mapped.
- **Pack the operation into the ABI and let ring 3 build the token, the way
  `BlockOp::token` packs it at layer 2.**  It loses because the mirror gate
  would keep a second encoder honest for no gain -- the kernel builds the
  token for the same reason it already owns the two-word submit's token -- and
  every bit of the packed word becomes a pattern the kernel defends instead of
  five plain words it validates.
- **DMA into user pages: pin them for the transfer.**  It loses because a pin
  across a wait is the borrow the discipline refuses, and the machinery it
  needs -- pinned ranges, a lifetime the device agrees to -- is the pager's
  question, which a machine with no swap has not answered.  The copy is the
  price of not having that argument, and at one page it is cheap.
- **Drive the service synchronously: spin in the submit until the ticket
  answers.**  It loses because it makes the device behind the trait a clock
  with bytes: the trait's point is a service that completes later than the
  call, the park is the mechanism
  [RFC 0005](0005-let-a-program-give-a-handle-to-another-process.md) designed
  for exactly this, and a boot that never waits proves nothing about the half
  the trait exists to carry.
- **Wake the parked submitter with the coarse `wake_blocked`.**  It loses
  because the keyed wake exists
  ([RFC 0003](0003-name-the-object-a-waiter-waits-on.md),
  [RFC 0004](0004-fan-a-wake-out-to-registered-waiters.md)) and the coarse set
  is what it replaced: one finished transfer would wake every waiter on the
  machine, and the wake would cost more than the transfer.

## Drawbacks

- **A read copies twice**: device to bounce, bounce to caller.  That is the
  price of "a user pointer never enters a request", paid at 4096 bytes; the
  zero-copy design is the pager's question, listed above and not answered
  here.
- **A second park family** beside the receive park.  The idiom is the same
  one -- save, switch, restart -- and the record is the same shape as the
  mailbox: state the task owns that survives the switch.  A reader may ask why
  the two do not share a mechanism, and the answer is the one
  [RFC 0005](0005-let-a-program-give-a-handle-to-another-process.md) gave for
  the mailbox beside the signal ring: the states are different shapes, and
  coupling them would couple two wake paths to one lock.
- **The tick polls every service, every tick.**  Two services today, and the
  clock's poll returns immediately; the cost is one lock acquisition per
  service per tick.  The table's own cap is eight, and a table that grew past
  a handful of devices would want the poll to name which services have work
  in flight -- a refinement this table's size does not need yet.
- **One submit in flight per task.**  A program pipelining block reads
  serializes.  The record is a slot today; a deeper record is a measured
  later change, and nothing in the discipline above depends on the depth.

## Compatibility and migration

The number sits above 201, additive by the construction every number since
`Ipv6Status` followed, and nothing below the frozen boundary moves.  A program
that never calls it sees nothing; a program that calls it on today's kernel is
told `NotImplemented`, which is the coherent state between the numbers being
declared and served.

The table gains its second entry at install, and the boot's line says `2`.
The service descriptor variant is unchanged -- the handle is the same object
`ServiceOpen` already returns -- and `readiness_of` keeps answering `POLL_ERR`
for it: whether a service ever reports readiness to epoll is a later decision,
and a false ready today would be a lie the poller pays for.

The write direction is refused, not absent: the call, the wrapper and the
token encoding all name it, so the day the narrowing decision lands, serving
writes is a mask check at the call and a filled bounce, not a new interface.

## How this is proven

Three layers, each named so a reader can re-run it.

**Host tests**, where the trait's logic lives:

- the wrapper over `MemoryBlockDevice`, which the block crate already builds
  on the host: a read answers the device's bytes, a range past the end is an
  `Err` completion, a write token is refused `AccessDenied`, and the token's
  round trip is the one `async_io`'s own tests already check;
- the pending arm, over a depth-bounded fake device of the kind the block
  crate's tests already build: the submit leaves the request pending, `poll`
  completes it, the completion carries the token, and `Busy` is refused by
  the counted rule;
- the record, in the scheduler tests' home where the mailbox tests live: a
  submit against a service the test controls parks, the wake restarts it, the
  restart takes the completion and answers, and an exit with a request in
  flight cancels it and drains the cancel completion.

**The boot**, in `init`, where every other level's exercise lives: open
`block` twice -- two handles over one service -- submit a read of sector 0
through each, and assert both readings agree and neither is all zeros, because
sector 0 is the primary superblock and begins with the volume format's own
magic ([`fs/src/pyrofs/constants.rs`](../../fs/src/pyrofs/constants.rs)).  A
read that answered zeros, or answered twice with different bytes, is a read
that did not happen.  The gate's required lines:

    protofire: service handle opened for "block"   (twice)
    protofire: a block read answered 512
    protofire: the two block reads agree

and the boot prints which path the transfer took -- answered in the call, or
parked and woken -- so the log names it whether the device was fast or not.
The reaped count rises from 25 to 26.

**The mutations**, two, because a claim either survives is a claim about a
mechanism nothing exercised:

- delete the copy-back, so the submit answers without moving the bounce to the
  caller's buffer: both readings then read whatever the buffer held, the magic
  check fails, and the boot stops;
- delete the tick's poll, so nothing drives a pending transfer: a boot whose
  device deferred hangs in the park, and the run window turns red.  Whether
  the gate machines' device defers is measured, N of M, before the gate
  records the parked line as required -- the tree's own rule for a probe that
  must fire -- and if the device answers inside the submit's own polls on a
  machine, the host test carries the park's proof there and the boot's line
  says which path ran.

## Unresolved questions

- **Raw writes from ring 3.**  Absorbed by
  [RFC 0005](0005-let-a-program-give-a-handle-to-another-process.md)'s
  narrowing question: the day a handle carries a rights mask, a write-capable
  block handle is a mask bit, and this call's direction refusal becomes a mask
  check.  Until then the volume has one writer, the kernel's own filesystem.
- **The interrupt-driven drain.**  When a workload's latency needs better than
  a tick, the block message handler polls the service it belongs to, per the
  per-driver rule [`docs/async_io.md`](../async_io.md) states.  Measured when
  a workload exists, not scheduled now.
- **More than one submit in flight per task, and a submit with a deadline.**
  The record is a slot today and the park is unbounded; a service that never
  completes is a hang the trait's obligation already names, and a deadline
  would be policy the kernel has not decided to hold.
- **A completion whose value is more than a count.**  The device contract
  completes whole runs, so there is no short read to name; the day a service
  has one, the completion's status carries it and this call answers it
  unchanged.
