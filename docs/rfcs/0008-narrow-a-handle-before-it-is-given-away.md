# RFC 0008: Narrow a handle before it is given away

- **Status:** Implemented
- **Author(s):** Raiden Lumine <2557597107@qq.com>
- **Date:** 2026-11-21
- **Supersedes:** none

## Summary

Give a handle a rights mask, and let a donor say which of its rights the
recipient gets.  `SendHandle` grows a third word: the mask the donor grants,
which must be **inside** what the donor holds.  The kernel stores the
intersection on the handle the recipient receives, and every call that takes a
descriptor checks the right it needs against that mask before it does
anything.  A donor can therefore give away a read-only view of a file it can
write, and a read-only view of the block device that RFC 0006 refused to let
anyone write.

The mask is a word on one call, three checks in the table, and no new number.

## Motivation

Both RFC 0005 and RFC 0006 name this as the thing they left open.
[RFC 0005](0005-let-a-program-give-a-handle-to-another-process.md) records
that "a file handle transferred today arrives with the rights it left with,
because `for_owner` copies them and this RFC adds no mask.  A holder that
wants to give read-only cannot yet, and must wait for the narrowing decision".
[RFC 0006](0006-put-a-device-behind-the-service-trait.md) then makes the
consequence concrete: its block service refuses every write, not because a
write is unrepresentable, but because "a raw write under a mounted filesystem
is a policy this tree has not decided", and the thing that would decide it is
"a rights mask on the handle".

What forces it beyond the two documents: `libs/rights` has been at layer 0
since the tree was organised, with two constants, no consumer, and a header
that says in as many words that it is "a reserved plot" for exactly this
mechanism.  A crate that exists to hold a decision the tree has not made is a
crate that is either about to earn its place or about to be deleted; this
document is the first.

## Current state

The parts this decision has to fit into, by file.

**A file descriptor already carries two rights, as booleans.**
[`kernel/src/syscall/table/mod.rs`](../../kernel/src/syscall/table/mod.rs)'s
`Descriptor::File` has `readable` and `writable`, set by the open and copied
by `for_owner`.  Its own comment states the rule: "the right is the open's,
not the node's, a node the filesystem would accept bytes for is still not
writable *through a descriptor* that opened it for reading".  The mask this
RFC adds is those two bits generalised to a word, so a file can be narrowed
today without waiting for anything.

**The other variants carry no rights at all.**  A pipe, a socket, an event, a
timer, a signal, an epoll instance, a message queue, a raw device and a
service name an object and an owner and nothing about what the holder may do
with it.  That is the honest state: their calls either have one operation or
their permission is the object's own, and inventing rights for them now would
be flags with a single value.

**`SendHandle` takes two words and moves.**
[`kernel/src/process/service.rs`](../../kernel/src/process/service.rs)'s
`send_handle` takes the descriptor, checks the peer is not the caller, takes
the slot owner-checked, and hands the descriptor to the peer's mailbox, where
`insert_unowned` re-owns it.  Both failures hand the handle back.  Nothing in
that path can change what the handle means.

**`libs/rights` is loaded and unused.**
[`libs/rights/src/rights.rs`](../../libs/rights/src/rights.rs) defines
`HANDLE_RIGHT_READ` and `HANDLE_RIGHT_WRITE`, pins their values, and checks
that they do not overlap.  `scripts/layering.txt` puts the crate at layer 0
precisely so that `fs`, `process` and `device` can all name the flags without
naming each other.

**The refusal in RFC 0006 is one branch.**
`service_submit_bytes` answers `PermissionDenied` for `direction == 1` before
it validates anything else, and the service's own `submit` refuses a write
token for the same reason.  That is the single place the new rule lands.

## Design

### The word

`SendHandle(descriptor, peer, rights)`:

- `rights` is a mask of the `libs/rights` flags the donor grants.
- It must be **inside** what the donor holds: `rights & !held == 0`, or the
  call is `InvalidArgument` before anything is taken.  A donor cannot give
  what it does not have, and a move that failed must not have moved.
- A mask of zero grants nothing, which is legal and useful: a handle that is
  a name and no permission is the shape a caller uses to say "this object
  exists and you may not touch it", and a `ReceiveHandle` still returns it.

All three words are the call's, so no number is spent.  The ABI's numbering
rules allow this: the call is above the frozen boundary, its third word was
reserved zero, and a program that passed zero under the old reading now
grants nothing rather than everything -- which is why the mask of zero being
legal matters, and why the RFC states that the old default changes meaning
rather than pretending it does not.

### Where the mask is stored

On the handle, in the descriptor table, as one `u32` per entry: a field on
`Descriptor` would have to be repeated in nineteen variants, and the table is
where a descriptor's identity already lives.  The slot a descriptor occupies
gains `rights: u32` beside the variant, and `for_owner` copies it.

The table's own methods read it:

- `attach_file` computes it from the open's flags: `READ` for a read open,
  `WRITE` for a write open, both for a read-write one.  That is what
  `readable` and `writable` mean today, expressed as a mask instead of two
  booleans, and the two booleans stay because the filesystem's calls read
  them -- the mask is a second statement of one fact until the variants agree
  on a shape, and this document says so rather than leaving a reader to find
  two sources.
- `attach_service` gives `READ`, because a service handle today can read and
  nothing else.  `ServiceSubmit` with no bytes needs no right;
  `ServiceSubmitBytes` with a read direction needs `READ`.
- Every other attach gives `READ | WRITE`, which is what "the holder may use
  the object as it always could" means for a variant with no narrower
  meaning.

### Where the mask is checked

One helper, `Descriptor::allows(rights, needed) -> bool`, and one call site
family:

- `SendHandle` checks the donor holds what it grants.
- The byte submit checks `READ` before it builds a request, which is what
  turns RFC 0006's `direction` refusal into a real rule: a handle narrowed to
  `READ` cannot write, and a handle granted `WRITE` can.
- The file calls check `READ` for `Read` and `WRITE` for `Write`, through the
  booleans they already check, which the attach now derives from the same
  mask.  So the mask and the booleans cannot disagree at a file's open.

Nothing else checks, and that is the decision: a pipe's write end is a pipe
that only one process can write, so its right is the object's, and giving a
write end away is giving the write away.

### What a recipient cannot do

It cannot get more than the donor gave, in any direction:

- `SendHandle` refuses a grant outside the donor's own mask.
- A `Dup` of a handle copies the mask, so duplication is never a widening.
- A fork's copy is `for_owner`, which copies the mask.
- A hand-back on failure reinstalls the mask the donor had, which is the
  donor's own, because the handle never left.

Those four are the ways a handle multiplies, and every one of them is a copy
rather than a grant, so none of them is a second chance to widen.

### The block device, and what this unblocks

With the mask in place, `service_submit_bytes` checks the direction against
the handle's rights instead of refusing every write.  A boot's exercise reads
through a handle narrowed to `READ`, and asserts that the same narrowed handle
is refused a write: the refusal is now a property of the handle rather than of
the build, which is a different and stronger statement.

The service's own `submit` still refuses a write token it was handed, because
a service must not trust its caller's check; the two checks are one policy in
two places, and the second is the one that matters.

Whether a write through a `WRITE`-granted block handle should then reach the
volume is the question this RFC leaves to the boot: the volume is formatted,
mounted and read by the kernel, and a program writing raw sectors under it is
a way to corrupt the filesystem the kernel is running from.  So the served
path keeps refusing, and the reason is now the volume's policy rather than
the absence of a mask -- which is the honest state, and different from the one
this tree is in today.

## Alternatives

- **Give the descriptor table a rights field on `Descriptor`.**  Nineteen
  variants would each repeat it and each `for_owner` arm would copy it, and
  the field would say nothing about the variant it sits on.  The table's slot
  is where ownership already lives.
- **A separate `ServiceGrant` call that sets rights after the move.**  It
  loses because the grant has to happen at the move: a window in which the
  recipient holds the full handle and the donor is about to narrow it is a
  window a recipient can use, and the donor cannot take a right back once it
  is handed over.
- **A rights word on every call that takes a descriptor.**  It loses because
  the right is a property of the handle, not of the call: a program says what
  it may do once, when it hands the handle over, rather than on every read.
- **Derive the rights from the object rather than the handle.**  It loses to
  the reading `Descriptor::File`'s own comment states: the right is the open's
  and not the node's, and an object anyone could reach is not an object
  anyone may write.
- **Delete `libs/rights` and keep the two booleans.**  It is what the tree
  does today and it loses because the two booleans cannot cross a process
  boundary: a recipient has no open to take them from, and the transfer's
  whole point is that the right travels with the handle.

## Drawbacks

- **A second statement of a file's rights.**  `Descriptor::File` keeps its two
  booleans beside the table's mask, and the attach is what keeps them equal.
  The cost is a rule to keep; the alternative was rewriting every filesystem
  call's signature in the change that adds the mask, which is a larger change
  wearing this one's clothes.
- **The old third word changes meaning.**  A program that passed a nonzero
  word where the ABI reserved zero was not following the ABI; a program that
  passed zero now grants nothing where it used to move the whole handle.  The
  RFC says this plainly because it is the sort of change a reader discovers
  from a failing program otherwise.
- **Only files and services have rights that mean anything.**  Every other
  variant gets `READ | WRITE` because it has no narrower meaning, so the mask
  is a field with one value for fourteen of nineteen variants.  That is the
  same shape the tree already accepts for `rights` itself, and a variant that
  grows a narrower meaning adds it where the variant is.

## Compatibility and migration

`SendHandle`'s third word was reserved zero and is now a mask.  The call is
above the frozen boundary, so this is the kind of change
[`docs/fmts/syscall-abi.md`](../fmts/syscall-abi.md) permits there, and the
RFC records it rather than treating it as invisible.

The programs that call `SendHandle` today pass three words because
`user_abi::sys_send_handle` takes two arguments and writes a zero: that
wrapper grows a third argument, and the tree's one caller (`apps/init`) passes
the mask it means.  A program that passed zero expecting the whole handle now
grants nothing, which is a narrower reading of the same call and the one the
word's name implies.

No number moves, no variant is renamed, and the refusals that stay
(`ServiceDeclare`, `ServiceStartAll`) are untouched.

## How this is proven

Three layers.

**Host tests**, in the descriptor table's own module: a mask narrowed at a
move is the intersection; a grant outside the donor's mask is refused and the
handle comes back; a `Dup` copies the mask; a fork's `for_owner` copies it;
and `allows` answers for each right against each mask.

**The boot**, in `init`, where the transfer exercise already lives: open the
block device, read sector 0 through a handle granted `READ`, then assert the
same handle is refused a write, and assert that a handle opened for a file
with `READ` cannot be written through.  The gate's lines:

```
protofire: a handle moved with rights 1
protofire: a narrowed handle refused a write
```

**The mutation**: delete the `rights & !held` check in `SendHandle`, and the
boot's own assertion that a grant cannot exceed the donor's fails; delete the
byte submit's mask check, and a `READ`-narrowed block handle takes a write,
which the boot asserts against.  A claim either mutation survives is a claim
about a check nothing exercised.

## Unresolved questions

- **Rights for the variants that have none.**  A pipe's ends, a socket's
  direction, a message queue's send and receive each have a natural pair, and
  none is a decision this RFC can make without a caller that needs it.  The
  attach's `READ | WRITE` is the honest default until one arrives.
- **Revocation.**  A grant is irrevocable, which RFC 0005 states as a
  consequence and this document inherits: the remedy is at the service, not
  at the descriptor.  A revocable grant needs a callback the kernel does not
  have.
- **Rights on an object reached by name rather than by handle.**  A service's
  name is open to anyone who can spell it, and `ServiceOpen` grants `READ` to
  any caller.  Whether opening a service should consult a policy is the
  MAC layer's question, and it is not this RFC's.
