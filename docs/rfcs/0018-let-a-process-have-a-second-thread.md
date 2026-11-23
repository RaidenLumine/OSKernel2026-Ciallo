# RFC 0018: Let a process have a second thread

- **Status:** Proposed
- **Author(s):** Raiden Lumine <2557597107@qq.com>
- **Date:** 2026-11-23
- **Supersedes:** none

## Summary

Give a process the ability to run two tasks through **one** address space, and
make `ListThreads` report them.  Today one task is one process: every task owns
its own `AddressSpace`, and `ListThreads` answers one record per process with
the thread id equal to the pid.  That was a deliberate state, recorded in
`docs/status.md`, and this document is the change to it.

## Motivation

`docs/roadmap.md`'s "Work owed" has one item left, and this is it: "One task is
one process.  Nothing needs a second thread today, which is why the row is a
capability and not a syscall: a thread is a shape the scheduler, the address
space and the signal record would each have to learn, and a program that wanted
one would be the first to say what it needs from the others."

That last clause is the argument this document answers rather than ignores.  A
program that wants a second thread wants exactly one thing from the kernel:
**two tasks that can see each other's writes**.  Everything else -- a shared
heap, a lock, a join -- is the program's, built on that.  So the kernel's share
of threads is the address space, the identity, and the signal record, and
nothing about scheduling policy.

## Current state

Measured, by reading the scheduler and the address space.

**A task owns its space.**  `Task.space` is `Option<AddressSpace>`
(`kernel/src/scheduler/task.rs`), and `AddressSpace` holds its root frame and a
growable `frames` list by value.  `fork` builds a **second** space with
`fork_from`, sharing individual frames through the pool's co-owner count
(`kernel/src/address_space/space.rs`).  So the sharing machinery exists and is
tested; what does not exist is two tasks naming the *same* space.

**Exit takes the space away.**  On exit the scheduler does
`task.space.take()` (`kernel/src/scheduler/core/switch.rs`), and `reap_finished`
releases whatever is left.  With one owner that is right.  With two it would
free the pages out from under the survivor.

**Identity is one number.**  `Task.pid` is the process's identity and the
thread's, and `ListThreads` writes `pid` into the record's `thread_id`
(`kernel/src/process/introspect.rs`).  A second thread would either collide
with its sibling or need a number of its own.

**Signals name a task by pid.**  `send_signal_to` finds a task by `pid` and
queues into its ring.  A thread with its own identity would need a rule for
which of a process's tasks a signal reaches, and the answer a program expects
is "the process", not "whichever thread".

**The number is free.**  The ABI's highest number is `ServiceSubmitBytes =
202`; 203 is unused, and `docs/fmts/syscall-abi.md` says nothing is frozen
before 1.0.

## Design

### The decision

**A thread is a task that shares its process's address space; the process is
the identity, the thread is the unit of scheduling.**  Two numbers, and the
distinction is the whole design:

- a **process** owns the address space, the signal ring, the fault handler and
  the status a parent waits on;
- a **thread** owns a context, a state, a stack and a place in the run queue.

So `Task` gains the thread's own number and keeps the process's, and the space
moves from the task to the process it belongs to.

### What moves

1. **The space becomes shared.**  `Task.space: Option<AddressSpace>` becomes a
   handle to a space owned per process, reference-counted so that the last
   thread out releases it.  This is the change with the most reach: eighteen
   call sites read `task.space` today (mapping, brk, faults, the switch), and
   each either takes `&mut` through the handle or must refuse when it is shared
   and the operation cannot be.

2. **Identity splits.**  `Task` gains `tid` beside `pid`.  `GetPid` answers the
   **process** id and stays what it was.  A new call answers the thread id, and
   `ListThreads` writes `tid` where it wrote `pid`, so the call's contract -- a
   record per thread -- becomes true instead of nearly true.

3. **A thread is created by a call.**  `ThreadSpawn(entry, argument, stack)`
   starts a second task in the caller's space at `entry` with the given stack
   and argument, and answers its tid.  The program passes the stack because a
   kernel that picked one would be deciding a program's memory layout.

4. **Exit is per thread, and the process outlives the last one.**  A thread's
   `Exit` finishes that thread and wakes whoever joins it; the process's space
   is released when the **last** thread leaves.  A process's status is its main
   thread's, which is what a `WaitProcessOf` names.

5. **Signals reach the process.**  `send_signal_to` keeps taking a pid and
   queues into the **process's** ring, which is why the ring moves with the
   space rather than staying per task: a thread that took a signal another
   thread's sender meant would be a signal delivered to the wrong task.

### What does not move

- `fork`, which builds a new **process** and therefore a new space: a fork of a
  threaded process forks the calling thread, and the child has one thread.
  That is what POSIX says and what the existing `fork_from` already does.
- The scheduler's placement, preemption and migration: a thread is a task, and
  every rule that holds for a task holds for it.
- The syscall numbers that serve today, including `GetPid` and `ListThreads`.

### What it costs a program

A program that wants threads must give each one a stack and say where it
starts; there is no implicit thread-local storage, and `ThreadSpawn` does not
copy one.  A lock is the program's, built on whatever the ABI gives for
atomics.  This is stated because a caller used to `pthread_create` will look
for more and should not find it.

## Alternatives

- **Make threads a second process that shares memory through a shm region.**
  It loses because two processes with a shared region do not share a stack, a
  brk or a fault handler, and a thread that could not fault into its process's
  handler would be a thread the program cannot debug.
- **Give each thread its own copy of the space, shared frame by frame, as
  `fork` does.**  It loses on writes: `fork` demotes every page read-only and
  copies on the first write, so a thread writing a variable the other thread
  reads would write to its own copy.  Threads are the opposite requirement.
- **Keep one task and let it run two instruction streams by switching inside
  the kernel.**  It loses because that is a green-thread scheduler, which is a
  policy the kernel would be imposing on a program that has its own.
- **Do nothing, and record threads as refused.**  It is honest and it is what
  `docs/status.md` says today.  It loses because the roadmap's own condition --
  "a program that wanted one would be the first to say what it needs" -- is met
  by a boot whose programs can be given one, and because the shape it needs is
  narrow enough to state in a page, which this page is.

## Drawbacks

- **The address space's ownership is the hardest part of this change.**  A
  `take()` on exit that was correct for one owner silently frees pages a
  surviving thread is using, and the symptom is a fault in the survivor at an
  address that was valid a moment before.  The change has to be all-or-nothing:
  a half-migrated space is worse than none.
- **Two numbers where there was one is a rule a reader has to learn.**  Every
  call that takes a task id has to say which it means, and `send_signal` taking
  a pid while `ThreadJoin` takes a tid is exactly the kind of asymmetry that a
  later reader will get wrong once.
- **A per-process signal ring and a per-thread context have different
  lifetimes.**  A thread that exits must leave the ring intact, and a process
  whose last thread exits must not.

## Compatibility and migration

One new syscall number, 203, and no change to any number that serves.  A
program that never calls `ThreadSpawn` sees exactly what it saw: one thread per
process, `GetPid` unchanged, `ListThreads` answering one record.  `docs/status.md`'s
paragraph saying one task is one thread moves with the change, and
`docs/roadmap.md`'s "Work owed" loses its last item.

The census does not move: this is a new number in a range that is not frozen,
not a renumbering.

## How this is proven

**The host tests.**  The scheduler's own suite, which builds tasks without a
machine, gains: two tasks over one space; the first to exit leaves the space
alive; the last releases it once; and a signal sent to the process reaches the
ring whichever thread is running.

**The boot's line.**  A program the boot starts spawns a thread, both write to
one page, and each reads the other's value before exiting; the boot prints the
tid the call answered and the two values.  A thread that shared nothing prints
two different values and fails, which is the defect this document exists to
prevent.

**The accounting.**  The boot's existing `address spaces reaped` line must
still equal the number of **processes**, not threads, or the release counted
one space twice.

**The mutation.**  Let the first exiting thread release the space, and the
survivor faults: the boot line above goes red and the fault's address is the
page the two threads shared.

## What an attempt found

An implementation was written and reverted in the same session, and the
reasons are worth keeping because they are this design's real cost.

**The space table worked, and the boot proved it on x86_64.**  Moving
`AddressSpace` out of `Task` into a per-process slot table with an owner count
took sixteen call sites, the exit path, the reap path and `exec`, and x86_64
booted through it with all 230 lines: a thread spawned, wrote a page the main
thread read, and `ListThreads` named it by its own id.  That half is real and
this document's design is sound.

**Two things it exposed that the design did not predict:**

- **A thread's first argument needs setting.**  `starting_context` builds a
  program entry context and leaves the argument registers zero, so a thread
  entry that reads its argument writes address zero.  Measured as
  `fault at 0x0, write` on the thread's first instruction.  The fix is
  `arch::set_argument(context, 0, argument)`, which is now part of this
  design rather than an implementation detail.
- **A finished task's slot may be reused by a thread**, so a listing's
  **count** is not the measure of whether a thread was admitted: the total can
  stay the same while the record is new.  The proof is the record's tid, and
  a check on the count measures the slot table instead.

**And it broke aarch64, which is why it was reverted.**  After the change
aarch64's `init` faulted at `rsp 0x8040007b00` writing a page the kernel had
left read-only, at `rip 0x8040000234` -- within the first 0x50 bytes of the
image, before any of the thread exercise ran.  Three variants of the `exec`
path were tried (new slot, in-place replace, replace-then-release-after-switch)
and none recovered it; reverting the whole change did.  The defect is in how
the space table interacts with `exec` on that machine and it was not found in
the time the attempt had.

So the implementation is **not** landed.  What this leaves the next attempt:
the x86_64 half is a worked design; the aarch64 `exec` interaction is the open
question, and a probe that prints an address space's page permissions
immediately after `exec` on aarch64 is where to start.

## Unresolved questions

- **What a `fork` from a threaded process does with the other threads.**  This
  document takes the POSIX answer, which is that the child has only the calling
  thread, and does not copy their stacks.  Whether the kernel should refuse a
  fork when other threads exist -- because a child with a lock held and no
  thread to release it is a deadlock -- is a decision this document leaves to
  the first program that does it.
- **Whether a thread may exit without joining.**  A detached thread is a thread
  whose exit frees its stack and not its process's space.  This document
  requires a join, because the alternative is a stack nobody can say when to
  reclaim.
- **The stack's guard.**  A caller passes a stack range; whether the kernel
  maps a guard page below it is a memory-layout decision this document does not
  make.
