# RFC 0029: Require only Signed-off-by

- **Status:** Implemented
- **Author(s):** Raiden Lumine <2557597107@qq.com>
- **Date:** 2026-12-14
- **Supersedes:** none

## Summary

A commit in this tree carries one mandatory attribution trailer,
`Signed-off-by:`.  `Assisted-by:` stops being required: a contributor may add
it, and the hook still refuses a message that puts it above the signer, but no
document asks for it and no gate can check it.

## Motivation

This tree was copied from the author's Protofire kernel, and the per-commit
`Assisted-by:` trailer is a Protofire convention that came with the copy, not a
decision this contest made.  It is stated in three places here: the "Always"
list in `AGENTS.md`, the attribution table in `CONTRIBUTING.md`, and the review
checklist in `docs/fmts/commits.md` section 9.

The contest asks for one thing in this area: the AI tool statement in
[`docs/contest/ai-usage.md`](../contest/ai-usage.md), which the technical
proposal scores.  That statement names each tool, its versions, what it was
used for, and how the result was reviewed.  A trailer on every commit states
the same fact a second time, at the resolution of a commit rather than a
submission, and the model string churns faster than the history: two vendors
are already recorded in it.

The decisive fact is that the requirement was never machine-enforced.
`scripts/hooks/commit-msg` step 10 requires `Signed-off-by:` and nothing
requires `Assisted-by:`, so a commit that omits it passes every gate, and
`docs/fmts/commits.md` says so itself in the section on what the hook does not
check.  A rule the documents state and no gate can check is a rule that drifts.
This tree already has commits signed off without the trailer, which is why
`docs/contest/ai-usage.md` had to call its trailer count a lower bound.

## Current state

- `CONTRIBUTING.md`, section "Attribution", opens with "Three roles, and they
  never cross" and lists `Assisted-by:` as required "when a tool wrote or
  shaped the change".
- `AGENTS.md`, section "Boundaries", says a message ends with
  `Signed-off-by:` and then `Assisted-by:`.
- `docs/fmts/commits.md` section 6 shows the trailer block of an AI-assisted
  commit, section 7 argues the trailer is "deliberately kept", and section 9
  asks for it in the checklist.
- `scripts/hooks/commit-msg` requires only `Signed-off-by:` (step 10) and
  checks the order of the recognised trailers that are present (step 11).
- `docs/contest/ai-usage.md` derives its tool list from the trailers in the
  history and calls the resulting count a lower bound.

## Design

`Signed-off-by:` stays what it is: the Developer's Certificate of Origin, added
by `git commit -s`, naming a person.  `Co-authored-by:` keeps its usual git
meaning for a human co-author.  `Assisted-by:` becomes optional, keeps its form
(`AGENT:MODEL [TOOLS]`, no address, naming a tool), and stays after the
signature when a contributor writes one.  No trailer ever names a tool as the
signer, and no trailer names a person as the tool.

The tool disclosure lives in `docs/contest/ai-usage.md`, which becomes the
authority rather than a summary of the log.  It says what it is, lists the
tools and versions, and states how the work was reviewed.

Nothing in the gate changes.  Step 11 of the hook keeps checking order, so the
one thing a tool trailer can still break, a message that reads as though a tool
took responsibility, is still refused.  The published history is not rewritten:
its trailers stay, and they still pass `scripts/check-commits.sh`.

## Alternatives

- **Keep the trailer required.**  It duplicates a statement the contest already
  scores, it cannot be checked, and its model string ages faster than the
  commits it annotates.
- **Remove the trailer from the vocabulary and refuse it in the hook.**  The
  published history carries it, so a range check would reject commits already
  on `master`, and a contributor who wanted the note would have no form to
  write it in.
- **Have the hook require the trailer when a tool was involved.**  The hook sees
  a message, not the process that produced the diff.  This is the option
  `docs/fmts/commits.md` already rejects when it lists what the hook cannot
  check.

## Drawbacks

The log no longer says which commits a tool touched, so provenance is per
submission instead of per commit.  The trailer count in
[`docs/contest/ai-usage.md`](../contest/ai-usage.md) becomes a historical
measurement rather than a maintained one.  A reader who wants to audit a single
commit has to trust the statement instead of reading a trailer.

## Compatibility and migration

No history is rewritten, and no commit message changes.  The documents change
in one commit and the hook does not change at all, so a tree with the new prose
and the old hook behaves exactly as before for both shapes of message: one with
only `Signed-off-by:` passes today and passes after, and one with the tool
trailer after the signer passes both ways.  The half-deployed state is the
current one, where the hook already accepts a message without the trailer and
only the documents disagreed.

## How this is proven

`scripts/hooks/commit-msg` was run on three messages on 2026-12-14:

- only `Signed-off-by:`: exit 0.
- `Assisted-by:` above `Signed-off-by:`: exit 1, with the out-of-order trailer
  and the trailer-order refusal printed.
- both, signer first: exit 0.

The document edits are covered by the quick gate, `sh scripts/verify.sh`:
`scripts/check-docs.sh` refuses a cited path the tree does not have,
`scripts/check-rfcs.sh` regenerates the index in `docs/rfcs/README.md` from the
documents themselves, and `scripts/check-commits.sh` applies the hook to the
commits in the range, where the inherited trailers must keep passing.
