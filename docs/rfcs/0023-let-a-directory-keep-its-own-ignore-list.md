# RFC 0023: Let a directory keep its own ignore list

- **Status:** Implemented
- **Author(s):** Raiden Lumine <2557597107@qq.com>
- **Date:** 2026-12-08
- **Supersedes:** none

## Summary

A directory that writes an artifact of its own may carry a `.gitignore`
for that artifact.  The root list keeps every rule that applies at any
depth, and a nested list may not repeat one.  This changes the rule from
"one ignore list for the tree" to "one rule at the level that writes it".

## Motivation

The root `.gitignore` says it must stay the tree's only ignore list, and
`scripts/check-repo-integrity.sh` explains why: this build writes one
root `target/`, so a directory-scoped copy looked like drift.  PR #4 adds
`tools/rag`, a Python tool whose SQLite index and environment file are
written under `tools/rag/` only.  Its `.gitignore` mixes three root rules
with one new rule for `*.db*`.  Refusing the whole file because one line
is new is wrong; accepting the whole file would let root rules be copied
into every tool directory.

Linux was considered and is the opposite precedent: its top-level
`.gitignore` tells writers to put subdirectory artifacts in that
subdirectory's `.gitignore`.  Protofire copied that header and inverted
it.  This RFC changes the inversion deliberately.

## Current state

- `.gitignore` holds rules that apply everywhere: `.*`, `*.py[cod]`,
  `__pycache__/`, and the root-anchored `/target/` and `/target-elf/`.
- It also holds the negations that keep `.github/`, `vendor/` and the
  lock files visible despite `.*`.
- `scripts/check-repo-integrity.sh` asks two questions: no tracked file
  is ignored, and no tracked file has a build product's extension.  It
  does not inspect nested ignore files.
- No `.gitignore` below the root is tracked today.  PR #4 is the first
  candidate and is why the rule is being decided now.

## Design

**Root rules stay global.**  A pattern that applies at any depth belongs
in `.gitignore` and nowhere else.  The root negations stay authoritative;
a nested list cannot un-ignore what the root list hides.

**A nested list is local and ignore-only.**  A tracked `.gitignore` below
the root may add patterns for artifacts written only in that subtree.
Its patterns are relative to its own directory, as git defines them.  It
contains no `!` rules and no pattern already covered by the root list.
A file with no pattern that survives those two checks is refused, because
it adds nothing and invites someone to paste a root rule into it.

**The duplicate question is mechanical.**  `scripts/check-repo-integrity.sh`
builds a root-only git view from `.gitignore`, then asks `git check-ignore`
about a representative path for each nested pattern.  A pattern that the
root list already ignores is a failure naming the file, the line and the
pattern.  The two existing integrity checks are unchanged and keep
answering different questions.

**The reason stays in the change.**  A commit that adds a nested ignore
list has to say which command writes the artifact and why the artifact is
local to that directory.  The gate sees the pattern, not the reason.

## Decision

Accept the design above.  This supersedes the NOTE in `.gitignore` and the
prose in `scripts/check-repo-integrity.sh` that described a single ignore
list.  RFC 0023 is the record of why the inversion was made, so a later
reader does not "restore" the old NOTE as if it were an oversight.

## Alternatives

- **Keep one list, and ask PR #4 to delete its ignore file.**  The `*.db*`
  rule could be added to the root list.  Rejected: it makes every future
  Python tool edit the root list for a file only that tool writes, and it
  hides the fact that the artifact is local.
- **Copy Linux's rule with no duplicate check.**  Rejected: it reintroduces
  exactly the drift the root NOTE was written to stop, with one copy of
  `.*` and `__pycache__/` per directory.
- **Write `/tools/rag/*.db*` in the root list and stop there.**  Rejected
  for the same reason as the first option; it solves one tool, not the
  shape of the tree.

## Drawbacks

A reader now has to look in two places to answer "is this ignored".  The
gate's representative-path check handles ordinary names and globs; an
unusually shaped pattern may need the probe builder taught, and that
teaching belongs in the gate with an argument in its own prose.  Root
negations can no longer be overridden from below, which is deliberate and
may surprise someone used to Linux's more permissive nesting.

## Compatibility and migration

No tracked file becomes ignored by this decision: the new check only
refuses nested rules, it does not change which paths git hides.  The root
negations keep their current meaning.  The first nested list to land must
drop the patterns the root already covers; PR #4's list keeps only its
`*.db*` rules.  Code and documents that say "the tree's only ignore list"
are updated in the change that implements this RFC.

## How this is proven

`sh scripts/check-repo-integrity.sh` gains a third check with a root-only
git view.  Against PR #4's current file it fails on `.rag/`, `.env`,
`__pycache__/` and `*.pyc`, and passes once those lines are removed while
`*.db*` remains.  The full `sh scripts/verify.sh p3` runs that gate, so a
nested rule that copies a root rule cannot land.  No boot line or syscall
number changes, so no new machine evidence is required.

## Implementation

- `.gitignore` now states the split between global and local rules and points
  at this RFC.
- `scripts/check-repo-integrity.sh` asks the third question with a root-only
  git view and reports the file, line and pattern when a nested list copies a
  root rule or adds a negation.
- `sh scripts/check-rfcs.sh --record` moves the index row to Implemented.
