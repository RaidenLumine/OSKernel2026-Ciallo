# RFC 0004: Fan a wake out to the instances that registered

- **Status:** Implemented
- **Author(s):** Raiden Lumine <2557597107@qq.com>
- **Date:** 2026-11-19
- **Supersedes:** none

## Summary

Give `epoll` its missing half: when a descriptor's object changes state, the
wake reaches not only the tasks parked on that object's key but every epoll
instance that **registered** for it, and `epoll_wait` parks on its instance's
own key until one of them fires.  This document decides the registration
table, its ownership and its reclamation, which is the part
[`docs/rfcs/0003`](0003-name-the-object-a-waiter-waits-on.md) named and left
open.

## Motivation

RFC 0003 gave every waitable object a `WaitKey` and made the wake name it.
`EventFd`, `TimerFd` and `SignalFd` are served on that mechanism, each proved
by a boot on all four machines.  What remains in the row is `Epoll*` and
`Mq*`, and epoll is the one shape the mechanism does not yet reach: an
`epoll_wait` parks on **many** objects at once, and the wake it waits for is
"any of them changed".

[`docs/rfcs/0003`](0003-name-the-object-a-waiter-waits-on.md) considered two
shapes and recommended the second: the epoll instance is itself an object with
one key, and each descriptor added to it registers so that the object's wake
also fires the instance's key.  What that needs, and what this document
decides, is the **registration list**: where an entry lives, who owns it, how
a wake finds it, and what happens when either side of it goes away.

## Current state

By file, because the decision has to fit what exists.

**The wake already names the object.**  `kernel/src/scheduler/core/wait.rs`
has `wake_key`, and the object paths call it: the pipe's write and close sites
call `wake_object(pipe.key())` beside `wake_blocked`, the event's write does,
and `TimerSetTime` does.  A site that wakes an object today answers "how many
keyed task(s) woke", and that count is the evidence the line is real.

**The readiness question already exists.**  `readiness_at(descriptor, caller)
-> u16` in `kernel/src/syscall/table/mod.rs` answers "may this descriptor be
read or written now" for every kind the table knows, honestly: an event at
zero is not `POLL_IN`, a signalfd is readable only when a matching signal is
queued, and a dead slot answers `POLL_ERR`.  An epoll scan is this function
called once per interest entry.

**The rewinding park now carries a deadline.**  `block_on_object(key,
deadline, frame, recheck)` parks with the call rewound, and the timer's read
passes its expiry.  An `epoll_wait` with a timeout is the same park with the
timeout as the deadline, and the clock's own pass ends it.

**The scheduler and the tables have one lock order.**  The futex holds the
scheduler's lock while it reads user memory, and
[`docs/rfcs/0002`](0002-wake-the-waiters-a-futex-word-names.md) records why
that is safe: the resolver of the one fault that can still fire takes the
tables' lock, not the scheduler's, "which is the order this kernel already
keeps".  A scan that asks `readiness_at` inside the park's recheck takes the
same order, and no path that holds the tables' lock takes the scheduler's:
the wake sites capture what they need, close, and wake **after** the table's
lock is back.

**`MqNotify` is the second consumer of the same mechanism.**  A message queue
that wants a signal when it turns from empty to non-empty is a registration
with one subscriber and a signal for a wake; the table this document builds
is what it would register in.  This document leaves that to the `Mq*` commit
and says only that the table must not make it impossible.

## Design

### The instance is a descriptor object, and it has a key

`kernel/src/epoll.rs` defines `Epoll`: the interest list, the instance's own
`WaitKey`, and nothing else.  `EpollCreate` makes one behind a descriptor,
the way `EventFd` and `TimerFd` do; `fork` shares the instance through the
`Arc`, for the reason the event's comment gives, because two processes on one
instance are two readers of one interest list.

The instance's key is what `epoll_wait` parks on, and the park is the
rewinding kind: the recheck runs the scan, and a wake that fires the
instance's key retries the call, which re-scans and answers what is ready
now.  A wake that fired for an entry that is no longer ready is a spurious
wakeup the scan absorbs, which is the same contract a pipe's re-check keeps.

### The registration table is one global table keyed by object key

`kernel/src/epoll.rs` holds a table keyed by `WaitKey`, whose entries are the
instances registered for that object:

    registrations: key -> Vec<Registration>

A `Registration` carries the instance's key and nothing per-object beyond
what `epoll_ctl` put there; the interest list itself lives in the instance,
because the scan needs the events and the data word and the table does not.

`fire(key)` walks the registrations for one object key and wakes each
instance's key, at most one wake per instance.  The wake sites call it beside
`wake_object` for the object they are waking, and this document states the
rule the sites keep: **a wake is `wake_object` and `fire` together**, and the
commit that serves `EpollCreate` folds the pair into one function so a site
cannot call half a wake.  `fire` on a key nobody registered answers zero and
costs one lookup, which is the price every wake pays for the fan-in the
instances want.

### The scan is `readiness_at` under the scheduler's lock

`epoll_wait`'s recheck is: walk the interest list, call
`readiness_at(descriptor, caller)` for each entry, collect the ready ones,
and answer them.  It runs inside `block_on_object`'s closure, so it holds the
scheduler's lock while it takes the tables', which is the order the futex
already keeps and no path reverses.  A lost wake needs the question and the
park under one lock, and this is where that lives: `epoll_ctl`'s ADD and DEL
wake the instance's key after they change the list, so a waiter parked
through the change wakes, re-scans, and answers what the new list says.

Level-triggered, and `EPOLLET` is refused by flag rather than ignored: edge
state is per registration and nothing has asked for it.  A timeout is the
deadline the park already carries, converted once by the machine's clock, and
an expired `epoll_wait` answers zero events, the same answer an empty ring
gets.

### Reclamation runs both ways

**An instance that goes away takes its registrations with it.**  The table's
entries are owned by the instance, so the instance's `Drop` removes every
entry that names it, the way an exit releases the descriptors it owns.  A
registration left behind after its instance died would be a wake to nobody,
which is worse than a leak: it is a lookup every later wake pays for.

**A registered object that goes away fires its key once, with the meaning
"gone".**  That is RFC 0003's rule, and here it lands: the close of a
registered object fires the registrations, the woken instance re-scans, and
the entry whose descriptor now answers `POLL_ERR` is **dropped by the wait
that reports it**.  A descriptor number a later open reuses is a stranger,
and a registration that outlived its object must not greet it.

### An entry that can wait must name a key

`epoll_ctl` refuses a descriptor whose object carries no key and whose
readiness is not constant.  A `Signal` is the case that matters: its
readiness varies with its process's ring, but its wake is a broadcast that
names nothing, so an interest entry on one could park and never be woken.  A
`File` is the case that does not: the table answers it ready always, the scan
answers it at once, and no park is ever reached through it.  The rule is
about parks, not about politeness: what cannot wake a parked waiter may not
be waited on.

## Alternatives

**Match a set of keys in the scheduler.**  One task parked once per key it
waits on, `wake_key` extended to sets.  It loses for the reason RFC 0003
gave: it puts the fan-in in the scheduler every wait goes through, and it
makes the wake a function of a set where the futex path proves one key is
enough.  Every wait would pay for epoll's shape.

**A list in each object.**  Each waitable object carries the instances
registered on it, and its wake walks its own list.  It loses on ownership:
every object type grows a list, every object type grows reclamation, and the
wake path takes a lock per object kind.  One table keyed by key keeps the
fan-out in one place, and the objects stay what they are.

**`Arc<Epoll>` in each object.**  The instance registered directly in the
object's own list, strong or weak.  It loses to the cycle: the instance
refers to the object through its interest list and the object would refer
back, and a weak list is the same table with more indirection and the same
reclamation questions, answered worse.

**Edge-triggered now.**  `EPOLLET` is one flag away in the ABI and a whole
state per registration in the kernel: what fired, what was reported, and who
resets it.  Level-triggered answers the boot's need, and the flag is refused
rather than accepted-and-ignored, which is this tree's rule for a meaning it
has not taken up.

## Drawbacks

- A second global table, beside the descriptor table, and a lookup in every
  wake.  At this tree's scale the table is a short `Vec` scanned linearly and
  the lookup is the cost of the fan-in; when the tables outgrow that, the
  change is inside `kernel/src/epoll.rs`.
- Two locks in one recheck, with an order to keep.  The futex already holds
  this exact order and the audit of the wake sites is written above; a
  reversal would be a new deadlock, not a slow one.
- The registration table is invisible to the descriptor table, so `poll` of
  an epoll instance and `epoll_wait` on the same instance are two paths to
  one list.  The list lives in the object, so both read the same state; the
  hazard is a writer the scan does not expect, and `epoll_ctl` is the only
  one.
- `MqNotify` will want a signal for a wake, and this table wakes keys.  The
  queue's commit wires one to the other or grows its own; this document does
  not decide it.

## Compatibility and migration

Nothing in the ABI moves.  `EpollCreate`, `EpollCtl` and `EpollWait` are
numbers 118, 119 and 120, defined and unserved, and the commits that serve
them change no number's meaning.  The registration table is internal to
`kernel`.  A program that never calls the three numbers sees nothing.

## How this is proven

- **A host test of the table**: two instances registered on one object key,
  and `fire` wakes both; one unregistered, and `fire` wakes one; the
  instance's `Drop` removes its entries, and `fire` after it answers zero.
- **A host test of the scan**: an interest list over a ready entry and an
  unready one answers one event, and the unready one answers after the state
  changes, through the same call.
- **A boot exercise**: two processes, each with its own instance registered
  on one pipe; one write wakes both, and each `epoll_wait` answers the pipe
  ready.  The negative control is an event registered in neither instance,
  whose write must wake neither, and an `epoll_wait` with a timeout and no
  ready entry must answer zero rather than park for ever.  The wake lines are
  required on all four machines.
- **A mutation**: with `fire` removed from the write path, the parked waiters
  are never woken and the boot fails; the gate's line is what says the
  fan-out ran, not the write.

## Unresolved questions

- `MqNotify` asks for a signal when a queue turns from empty to non-empty.
  Whether it registers here and turns a wake into a signal, or keeps its own
  list, is the `Mq*` commit's decision; the table above is written so that
  either is possible.
- Whether `epoll_wait` should also serve a plain `Poll`-shaped call over the
  same scan, or the two numbers keep their own paths, is left until a caller
  asks for one.
