# RFC 0024: Let the author of a new area maintain it

- **Status:** Implemented
- **Author(s):** Raiden Lumine <2557597107@qq.com>
- **Date:** 2026-12-09
- **Supersedes:** none

## Summary

A new directory or bounded file set lands with the person who introduced it
named as its maintainer. The existing three-change bar stays for joining an
area that is already owned. This changes who answers for a new path, not what
the gate accepts.

## Motivation

[`CONTRIBUTING.md`](../../CONTRIBUTING.md) has one path to maintainer status:
three landed changes to a subsystem, one substantive review of it, a
nomination, and seven days without objection. That measures judgement after
the fact. It says nothing about the person who just designed a new area and
is the only one who knows why its paths belong together.

`tools/rag` is the case that exposed this. It arrived in `481ce1ea` as a
Python indexer, MCP server and set of eval questions under `tools/rag/`.
[`docs/tree.md`](../tree.md) describes it as a reader of the tree, not a
gate, and `MAINTAINERS` names only `tools/xtask/` among tool directories.
The whole-tree fallback covers it, but a fallback is not an owner. Asking for
three more changes before naming one would make the tree less answerable,
not more.

Linux was considered and is the precedent worth naming: a new subsystem's
MAINTAINERS entry usually appears with the code that creates it. This tree
does not treat another kernel as authority, as
[`AGENTS.md`](../../AGENTS.md) says, and keeps its own nomination and
objection rule. The part being borrowed is the smaller one: responsibility
follows introduction.

## Current state

- `MAINTAINERS` says who reviews what. Its `F:` fields are file and
  directory patterns, and its most-specific-match rule already allows a
  path entry under the whole-tree fallback.
- `CONTRIBUTING.md` sets one bar for every subsystem: three changes, one
  review and a nomination by an existing maintainer, with seven days for
  objection.
- `AUTHORS` lists yeyu after `77950d44`, but that file is a record of
  contribution, not responsibility.
- No entry currently names `tools/rag/`. The tool is outside the gate, so
  adding its own tests to `verify.sh` is not part of this decision.

## Design

**A new area is a path group one change creates.** It is a directory, or a
bounded set of files with a coherent purpose, that no existing `MAINTAINERS`
entry names more specifically than the whole-tree fallback. A new directory
inside an existing subsystem is not a new area; neither is a split of an
existing entry into two. Those still use the bar in `CONTRIBUTING.md`.

**The introducing change names its maintainer.** If the author agrees to
own the area, the same change adds a `MAINTAINERS` entry with `M:` naming
that person, `F:` listing the new paths and `T:` saying what the area does
and how it relates to the gate. A person who does not agree is not listed,
and the whole-tree fallback keeps answering for the path.

**Review is unchanged.** An existing maintainer still has to accept the
change under the ordinary review rule. The entry records who answers later;
it is not a reward for past work and it does not waive the gate. The
seven-day objection window still applies to every `M:` entry, including one
added this way, and starts when the entry lands.

**The name says what the area is.** A tool directory is called a tool,
not a kernel subsystem. The `T:` line is where a reader learns whether the
path is on the gate, so a maintainer entry cannot quietly widen a gate by
implication.

## Alternatives

- **Keep the three-change bar for every path.** Rejected: it makes the
  person who designed an area wait for evidence the tree has no reason to
  demand, while leaving the area with no named reviewer in the meantime.
- **Add yeyu to `MAINTAINERS` without changing policy.** Rejected: the
  existing `CONTRIBUTING.md` rule would say the entry was invalid. A policy
  change has to be recorded before the entry that relies on it.
- **Treat `tools/rag` as a kernel subsystem.** Rejected:
  [`docs/tree.md`](../tree.md) calls it a reader of the tree, not a gate.
  Naming it otherwise would make the maintainer entry imply a review duty
  the tool does not have.
- **Let anyone declare ownership of any path.** Rejected: it would fill
  `MAINTAINERS` with entries the tree never agreed to, which the file says
  is worse than no entry.

## Drawbacks

The introducer becomes a maintainer without having first reviewed a change
to the area. That is weaker evidence of judgement than the existing bar,
which is why this path is limited to areas the change creates.

Drawing the boundary of a new area still takes a reader. A new file under
`fs/` is inside FILESYSTEMS and is not a new area; a fresh tool directory
under `tools/` is. The `T:` line is where that reading is made explicit and
can be disagreed with.

Seven days of objection remain a formality while the tree has one
maintainer. The rule is kept so a second maintainer does not have to
rewrite every entry made under this RFC.

## Compatibility and migration

No ABI, disk format, gate or baseline changes. Existing `MAINTAINERS`
entries stay as they are, and no existing maintainer loses a path. The only
migration is documentary: `CONTRIBUTING.md` states both paths to maintainer
status, and the first new-area entry under the rule is added in the same
change set.

## How this is proven

This is a policy decision, so no boot line or test count moves with it.
`sh scripts/check-rfcs.sh` checks that this document's status and the
generated index agree, and `sh scripts/check-docs.sh` checks that every
path it cites exists. Both run inside `sh scripts/verify.sh p3`. A reviewer
checks the resulting `MAINTAINERS` entry by reading its `F:` fields against
the paths the introducing change created, and by reading its `T:` line
against the tool's actual relation to the gate.

## Implementation

- `CONTRIBUTING.md` separates joining an existing subsystem from owning a
  new area, and keeps the three-change bar for the first case.
- `MAINTAINERS` gains an entry for `tools/rag/` naming yeyu, with a `T:`
  line that says the tool is a reader of the tree and not part of the gate.
