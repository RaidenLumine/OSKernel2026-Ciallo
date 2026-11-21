# RFC 0005: Let a program give a handle to another process

- **Status:** Proposed
- **Author(s):** Raiden Lumine <2557597107@qq.com>
- **Date:** 2026-11-21
- **Supersedes:** none

## Summary

Answer Level 10's four questions in writing, and name the first slice of
mechanism they decide: a descriptor that names a service in the kernel's
boot-frozen table, a submit that drives it from ring 3, and a transfer that
moves a handle from one process to another by an explicit send and receive.
The kernel routes and checks and answers for nothing else; which services
exist stays a user-space policy, and no distributed layer is scheduled.

Four new numbers, additive above the frozen boundary, and roughly the tens of
lines of kernel [`docs/roadmap.md`](../roadmap.md) predicted, because every
piece the mechanism needs already exists in the shape a handle wants.

## Motivation

[`docs/roadmap.md`](../roadmap.md)'s Level 10 is the one level whose first step
is a decision rather than a file, and it states the gate itself: no work on the
transfer starts before four questions are answered in writing.  This document
is that answer.

What forces the decision now rather than later: the user-space half exists.
`apps/service_manager` supervises a declared service by the process calls, and
it is the half that was possible without the decision; what it cannot do is
hold, and give away, the thing it supervises work against.  Today there is no
way for one program to name anything another program has: `spawn`'s own
comment states that the child inherits nothing, `Dup` and `Dup2` copy within
one table, and the two service calls the ABI reserves, `ServiceDeclare` (190)
and `ServiceStartAll` (191), are refused by name.

The cost of leaving it undecided is no longer only a missing feature.  The
service table exists, is boot-written and frozen, and has one kernel-internal
consumer; a registry nothing outside the kernel can reach is a mechanism
drifting toward decoration, and a decision made later than this one would be
made against a supervisor that has already grown habits around its absence.

## Current state

The parts this decision has to fit into, by file.

**A descriptor is one of eighteen variants, each carrying its owner.**
[`kernel/src/syscall/table/mod.rs`](../../kernel/src/syscall/table/mod.rs)
defines `File`, `Pipe`, the sockets, `Event`, `Timer`, `Signal`, `Epoll`, `Mq`
and the rest, and every variant records the `owner` pid so the holder's exit
can release it.  There is no object identifier shared between variants: a file
names an `Arc<dyn VNode>`, a socket names the kernel's own connection id, a
timer names its `Arc`.  A grant that wanted to name "the object" across all of
them would need a new identity space, and nothing below asks for one.

**Re-owning a handle is already written, per variant.**  `Descriptor::for_owner`
is the hand-written clone fork, `Dup` and `Dup2` all go through: the child gets
its own slot, the object's `Arc` gains a reference, and the per-variant
ownership facts (a file's offset copies, a pipe's end is shared, a timer's
deadline is shared) are the same facts a transfer needs.  Both existing callers
**copy**; nothing in the tree moves a handle, which is the gap.

**The service table is boot-written and frozen.**
[`kernel/src/service/table.rs`](../../kernel/src/service/table.rs) maps a name
to a `Shared = Arc<Mutex<Box<dyn Service + Send>>>`, written only by `install`,
closed by `freeze` after the boot installs what it has, and read by a public
`lookup(name) -> Option<Shared>`.  `MAX_SERVICES` is 8.  Its first entry is the
clock, and the boot already submits to it by name and prints the answer.  The
three rules in its header, written only during boot, read-only afterwards, no
persistence, are decisions `docs/status.md` records as deliberate, and this
document does not reopen them.

**A request is two opaque words, and the completions live in the service.**
[`async_io/src/request.rs`](../../async_io/src/request.rs) defines `Request`
as an id, two words the service defines, and a state.  The clock ignores both
words and answers `Completion::ok(id, counter)` in the call.
[`docs/async_io.md`](../../async_io.md) argues the position this RFC keeps:
the kernel supplies mechanism, and what a service does with a request is the
service's.  The same document names what is still missing: a device behind the
trait, and a request whose two words carry a buffer's address safely.

**The rights crate has two constants and no consumer.**
[`libs/rights/src/rights.rs`](../../libs/rights/src/rights.rs) holds
`HANDLE_RIGHT_READ` and `HANDLE_RIGHT_WRITE` at layer 0, waiting for exactly
this level.  Today a descriptor's rights live in the variant's own fields
(`File`'s `readable` and `writable`), and the mask is not re-checked anywhere a
grant would need.

**The numbers.**  `ServiceDeclare` (190) and `ServiceStartAll` (191) are
reserved and refused.  `Ipv6Status` (197) is the enum's tail and
`PUBLIC_SYSCALL_COUNT` is 198, so new numbers are additive by construction and
the table's size follows the count.

## Design

The four questions, answered in the order the roadmap states them, then the
interface they decide.

### Question 1: what a handle names

**A service in the kernel's table, and nothing else yet.**  `Descriptor` gains
one variant:

```text
Service {
    service: table::Shared,   // the Arc the lookup answered
    name: &'static str,       // the name the boot installed it under
    owner: u32,
}
```

The variant holds the `Shared` itself, the way `Pipe` holds its `End` and a
socket holds its `Arc`: the handle does not need the table after the open, so
the table's freeze cannot strand a live handle, and re-owning is one
`Arc::clone` in `for_owner` like every other variant.

A program acquires one by name:

```text
ServiceOpen = 198:  ServiceOpen(name, length) -> descriptor
```

The name is read with the same bound and the same user-range check every
caller string takes; a name nothing answers is `NotFound`, and the table's
freeze is why neither answer can change under the caller.

**It does not generalise to the other seventeen variants yet.**  A capability
over "any object" needs an object identity the descriptor table does not have,
and building one for eighteen variants with a single consumer is the bloat
[`docs/async_io.md`](../../async_io.md) warns about.  The service is the one
object that already carries an identity and already has a caller waiting.
When a second object kind needs a grant, this variant becomes a
`(kind, object, rights)` and the change is mechanical; this document decides
the shape, not the day.

### Question 2: how a handle crosses a process boundary

**By an explicit transfer, and not by inheritance, not through a channel's
byte stream, and not by a copy.**  Two numbers:

```text
SendHandle    = 199:  SendHandle(descriptor, peer_pid) -> ()
ReceiveHandle = 200:  ReceiveHandle() -> descriptor
```

`SendHandle` takes the descriptor **out of the donor's table** and puts it, as
`for_owner(peer)` built it, into the peer's pending mailbox.  Taking and not
copying is the point: `Dup` is the copy, and a send that also left the
original in place would be `Dup` with a pid, a second spelling of a mechanism
the table already has.  A descriptor the caller does not own is `NotFound`; a
peer that does not exist is `InvalidArgument`; a peer that is the caller is
refused for the same reason.

`ReceiveHandle` answers the oldest pending handle, or parks on the mailbox's
own `WaitKey` until one arrives, with the deadline slot the console read and
the epoll wait use: the first entry converts a relative timeout, the re-entry
takes the stored reading.  A process that exits with a full mailbox releases
it, and each moved handle's own drop runs exactly as an unclosed descriptor's
does at exit, which is why a pipe end moved to a process that never reads it
closes rather than leaks.

Fork keeps copying, and `spawn` keeps inheriting nothing.  The transfer is the
one explicit act between them, which is what makes it auditable: a handle the
child holds after a spawn got there through this call or through fork, and the
log can say which.

### Question 3: what the kernel guarantees about a handle it did not create

**The kernel routes and checks, and answers for nothing else.**  For a service
handle, the submitting call is:

```text
ServiceSubmit = 201:  ServiceSubmit(descriptor, argument, length) -> value
```

The two words are the request's own two words, and the answer is the
completion's value: the clock answers the machine's counter in the call.  A
service that leaves the request pending parks the caller on the service's
completion key, with the same deadline slot, and the driver's `poll` is what
ends the wait; which driver polls, and when, is the implementation's to place
in the tick, and the queue's own accounting is what makes a service that never
completes visible instead of silent.

What the kernel guarantees: the holder is the holder, the request reaches the
service's queue with the caller's token, and a completion comes back to the
caller that submitted, or the caller's park ends by its own deadline.  What it
does not guarantee: that the service accepts, how fast it answers, or that it
is still running.  A dead service is a completion that never comes, and the
remedy is the supervisor's, in user space, where a service that crashes can be
restarted; the kernel growing "discovery", "migration" or "shared state" is
the bloat [`docs/async_io.md`](../../async_io.md) refuses.

One consequence worth stating plainly: **a grant is not revocable.**  The
kernel holds the object exactly as it held the donor's, and there is no
mechanism by which the donor takes it back.  For the service handle this is
the table's freeze already: the entry lives for the boot.  A revocable grant
is a fourth mechanism, a re-check of the grantor's live state on every call,
and nothing below needs it; if one ever does, it is its own RFC and this
document's transfer does not block it.

### Question 4: whether a distributed layer ever exists

**The records are wire-shaped now, and no distributed code is scheduled.**
Every value this RFC puts on the wire is a number or a byte string with an
explicit length: a service's name, a request's two words, a completion's value,
a peer's pid.  There is no in-kernel pointer, no borrow across a wait, and no
field whose meaning is "whatever the sending kernel's table says".  That is
the same discipline the syscall numbering passes, and it is the test the
roadmap names for whether two implementations could ever talk.  Whether one
ever does is not this document's decision to make, and nothing outside `abi`
and `kernel` is planned for it.

### What the two reserved numbers become

`ServiceDeclare` (190) and `ServiceStartAll` (191) **stay refused**, and this
document is the reason recorded where the refusal lives.  The kernel's table
is the mechanism's name space, boot-written and frozen, and a call that wrote
it at runtime would reopen the rule the table's header argues: a table
anything can write at any time is a table whose contents nobody can state.
Which services *should* exist, in what order they start, and when a crashed
one is restarted, is the supervisor's runbook, and the supervisor holds it in
user space where a restart is possible.

## Alternatives

- **A capability over all eighteen variants, with a kernel-wide object id
  table.**  The general design, and the one a textbook would reach for.  It
  loses because its cost is a new identity space spanning every `VNode`, pipe,
  socket, event and queue in the kernel, its consumer is one service handle,
  and the grant this tree needs first names an object that already has an
  identity.  The variant generalises mechanically when a second kind needs a
  grant; building the registry first would be deciding the general case with
  no second case in sight.
- **Handles through pipes, as control messages in the byte stream.**  The
  Unix shape, and it loses twice here: the tree's pipes are deliberately
  bytes-only, the kernel does not encode, and a control message would be the
  first kernel-interpreted byte pattern on a ring; and the transfer would
  inherit the ring's blocking and capacity behaviour, which is the pipe's
  policy and not the transfer's.  A mailbox is a smaller mechanism with its
  own key, and it cannot corrupt a byte stream.
- **Copy on send, keeping the donor's handle.**  It loses because `Dup` is
  already the copy, and a second copy that also names a peer is `Dup` with an
  argument.  The transfer's whole value is that the donor's slot goes, which
  is what makes "giving away" a state the table can state.
- **Inheritance at spawn: the spawner lists the descriptors the child starts
  with.**  It loses because `spawn`'s comment states the reading least
  privilege needs: the child inherits nothing, and a program the caller chose
  but did not vouch for byte for byte starts with an empty table.  A transfer
  after the child has started is the explicit, auditable act.
- **Opening the service table to runtime declaration, so `ServiceDeclare`
  serves.**  It loses because it reopens a decision `docs/status.md` records
  as deliberate, and because the supervisor's runbook is user space: a
  service that crashes must be restartable by the thing that declared it, and
  a kernel table that absorbed that list would have absorbed a policy
  [`docs/async_io.md`](../../async_io.md) places outside the kernel.

## Drawbacks

- **The first consumer is narrow.**  A submit carries two words and answers
  one value, which fits the clock and fits nothing with a buffer.  The device
  services this design is aimed at need the request-with-bytes question
  answered first, and that question is open below.
- **The mailbox is a second per-task queue beside the signal ring.**  Two
  structures of the same shape, a pending set a peer fills and the owner
  drains, and a reader may reasonably ask why the signal ring did not carry
  handles.  The answer is that a signal's record is three words the kernel
  defines, and a handle's is a descriptor the kernel must install; sharing the
  ring would couple the signal delivery path to the descriptor table's lock.
- **No narrowing.**  A file handle transferred today arrives with the rights
  it left with, because `for_owner` copies them and this RFC adds no mask.  A
  holder that wants to give read-only cannot yet, and must wait for the
  narrowing decision flagged below.
- **Grants are irrevocable.**  Stated under Question 3 as a consequence and
  repeated here as a cost: a donor that changes its mind has no recourse, and
  the remedy is at the service, not at the descriptor.

## Compatibility and migration

Every number this RFC adds sits above 197, where `Ipv6Status` set the pattern:
additive by construction, and nothing below the frozen boundary moves.  The
programs that never call the four see nothing, and a program that calls one on
today's kernel is told `NotImplemented`, which is the answer the refusal list
already records for 190 and 191.

The service table changes in nothing but its callers: `install`, `freeze` and
`lookup` keep their rules, and the boot keeps writing and closing it.  The
manager keeps supervising by pid; nothing in
[`apps/service_manager`](../../apps/service_manager) depends on a handle, so
the change is half-landed safely at every point: numbers reserved, then served
one at a time, with the refused answer the coherent state in between.

## How this is proven

The mechanism's home is the kernel's table and the process layer, and the
proof has three layers, each named so a reader can re-run it.

**Host tests** for the two pure pieces: the mailbox, a send that moves, a
receive that parks and answers in order, a mailbox released at exit; and the
service-open lookup against a table the test installs and freezes, so a name
after the freeze is `NotFound` and a name before it is a handle.

**The boot** exercises the whole chain from ring 3, in `init`, where every
other level's exercise lives: open the clock by name, submit once and read the
counter, fork, send the handle to the child, and have the child receive and
submit its own.  Two submissions of the same counter must both be readings and
must not go backwards, which is the same weaker, true claim the clock's own
check makes.  The parent's descriptor is gone after the send, and the
program's own assertion is that its next submit is refused a descriptor.  The
gate's required lines:

```
protofire: service handle opened for "clock"
protofire: a handle moved to process N
protofire: a handle received from process N
protofire: service submit answered the counter
```

**The mutation**: deleting the take from `SendHandle`, so the send copies
instead of moving, must fail the program's own gone-after-send assertion; and
deleting the park from `ReceiveHandle`, so an empty mailbox answers at once,
must fail the ordering the child's receive asserts.  A claim either mutation
survives is a claim about a mechanism nothing exercised, which is the failure
this tree keeps relearning.

## Unresolved questions

- **Narrowing on transfer.**  The wire record can grow a rights mask the day a
  variant has rights worth narrowing; the donor's mask bounds the recipient's,
  and `File` is the first variant that would care.  Until a program needs it,
  the mask does not travel.
- **A request whose bytes are a buffer.**  The two words carry an address and
  a length, and a device-backed service, the thing
  [`docs/async_io.md`](../../async_io.md) calls the larger half, needs the
  borrowing discipline settled: copied at submit, never borrowed across a
  wait, and the queue's fixed entries do not hold pages.  This RFC's submit is
  scoped to the two words for exactly that reason, and the clock is the
  service that proves the path without it.
- **Where a pending service's poll runs.**  The clock answers in the call, so
  no driver polls today.  A device behind the trait brings the question of
  which loop calls `poll`, and the answer is per driver, the same way
  [`docs/async_io.md`](../../async_io.md) states it; this document only fixes
  that the parked submitter is woken by the completion's key, and the tick is
  the first candidate the implementation should measure.
