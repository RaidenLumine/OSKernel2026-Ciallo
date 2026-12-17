# RFC 0030: Allow merges in the history

- **Status:** Implemented
- **Author(s):** Raiden Lumine <2557597107@qq.com>
- **Date:** 2026-12-17
- **Supersedes:** none

## Summary

Let `master` be a DAG rather than a line.  A branch may land through a merge
commit: an ordinary two-parent merge, an octopus merge with three or more
parents, or a strategy merge (`-s ours`, `-X ours`, `-X theirs`).  This
reverses the linear fast-forward-only policy stated in `docs/fmts/commits.md`
§8 and `CONTRIBUTING.md`.  The reason is collaboration: when more than one
person lands work, a linear history makes every open branch rebase and
force-push after each merge.  A merge commit records that a line of work was
integrated as a unit, with its source as the second parent.  This changes the
shape of the history and the rules that check it, not the integration
semantics.

## Motivation

A linear, fast-forward-only history is simple for one author, but with
several contributors working at once every branch has to be rebased onto the
tip before it lands.  When one branch merges, every other open branch is now
behind and is rebased again.  A merge commit keeps the integration point
visible: `git log --graph` shows where a branch entered, and a bisect can stop
at the integration itself.

This is an RFC rather than a direct script edit because the linearity rule is
stated as settled in three documents (`AGENTS.md`, `CONTRIBUTING.md` and
`docs/fmts/commits.md`).  A settled policy is changed by a decision document,
not by quietly editing a checker.

## Current state

- `docs/fmts/commits.md` §8 says a merge commit in the range is refused, and
  gives the reason: `master` lands by fast-forward and a merge cannot be
  fast-forwarded.
- `CONTRIBUTING.md` says "Rebase, do not merge", lands with
  `git merge --ff-only <branch>`, and calls `--ff-only` what makes linearity a
  fact.
- `scripts/check-commits.sh` counts parents and fails the range when it finds
  a commit with two or more parents.
- `scripts/hooks/commit-msg` step 3 exits 0 for any subject starting with
  `Merge ` or `Revert `, before the control-byte, body, `Signed-off-by:` and
  trailer-order checks.  While no merge commits are allowed this looks
  harmless; once merges are allowed it makes the one commit shape that builds
  shared history the only one that can skip the signature check.

## Design

### The shape of the history

`master` becomes a DAG rather than a line.  A landing may fast-forward when
the branch is already a descendant, and otherwise creates a two-parent merge.
The integration command changes from `git merge --ff-only <branch>` to
`git merge --signoff <branch>`: fast-forward when git can, merge commit when it
cannot.  `--signoff` supplies the `Signed-off-by:` trailer a merge commit must
carry; git adds none on its own, so a plain `git merge` is refused by the
installed hook, and a web-interface merge adds none either.
Do not add `--no-ff` to every landing; a merge whose second parent carries no
new line is an empty event, not a record of integration.

A contributor still rebases their own unpublished work before review, and
`git rebase --autosquash` still folds fixups.  Published work is different: a
branch already joined to `master` by a merge is never rewritten underneath
that merge.  `git push --force-with-lease` stays the rule for a branch that
has not been integrated yet.

### The three merge shapes

**An ordinary merge** has two parents.  Its generated subject names the branch
or pull request, for example `Merge branch 'topic' into master` or `Merge pull
request #20 from user/branch`.  It carries `Signed-off-by:` from the
integrator, as every commit does.

**An octopus merge** has three or more parents and joins several independent
topics in one commit.  Its body lists each parent branch with one
`Source: <name>` line per parent past the first, so a bisect can tell which
line a regression came from.

**A strategy merge** is where `-s ours`, `-X ours` and `-X theirs` live.  A
merge whose body names one of those options must carry a `Strategy:` line
naming the option and the reason, for example:

```
Strategy: ours: the change landed in <sha>; this merge records the branch only
```

The gate can check that the declaration is present, not that it is true.  A
declared strategy is an accountable claim a reviewer can grep, the same class
of claim as `Signed-off-by:`.

### The hook exemption becomes narrow

Today `scripts/hooks/commit-msg` exits 0 for `Merge ` and `Revert ` subjects
before the other checks.  That exemption is narrowed, not removed.  Git
generates those subjects, so the rules about words an author chooses (trailing
period, generic one-word subject, subject length) do not apply to them.
Everything else still does: subject control bytes, body checks, body wrapping,
`Signed-off-by:`, and trailer order.  A `Revert ` commit is a new commit with
an author who must sign it too.

The hook only sees one message, so a subject that merely starts with `Merge `
is not proof of two parents.  The graph check belongs to
`scripts/check-commits.sh`, which reads the parent list.

### What `scripts/check-commits.sh` checks instead

The script stops refusing `parent_count > 2` and checks the merge's
obligations:

1. Every merge carries `Signed-off-by:`.  The hook checks this too, and the
   script restates it because the gate must not depend on a hook the author
   installed by hand.
2. A two-parent merge needs a subject naming its branch or pull request, so a
   bisect reader can identify the line that came in.
3. An octopus merge needs one non-empty `Source: <name>` line per parent past
   the first.
4. A merge whose body names `-s ours`, `-X ours` or `-X theirs` needs a
   `Strategy:` line with the option and reason.
5. Every merge's tree is exported to a temporary directory and checked with
   `cargo check --offline --workspace`, so a bisect cannot land on a broken
   integration.

The gate cannot prove a declared strategy was actually used or that a named
source is the real parent.  It says so rather than pretending otherwise.

### What changes in the documents

`docs/fmts/commits.md` §4 and §8, `CONTRIBUTING.md`, `AGENTS.md`,
`scripts/verify.sh`'s p0 step description, the hook and the script move in the
same commit.  A tree with the gate changed but the documents still saying
"rebase, do not merge" is the inconsistency this tree refuses.

## Alternatives

1. **Keep fast-forward-only linear history.**  Simple for one author, but one
   merged branch forces every other open branch to rebase and force-push, and
   reviewers re-read the same conflicts.  Rejected for a team history.
2. **Squash every pull request into one commit on `master`.**  Keeps history
   linear without rebasing contributors, but throws away intermediate commits
   and makes bisect land on one large change.  Rejected: `docs/fmts/commits.md`
   §8 already requires that nothing is squashed at merge.
3. **Allow ordinary merges only and ban octopus and strategy merges.**  A
   smaller surface, but a banned strategy merge would simply move outside the
   gate without any declaration.  Keeping it declared is the safer option.
4. **Leave the `Merge`/`Revert` hook exemption intact.**  Smallest diff, but it
   leaves the commits that build shared history unsigned.  The premise for the
   exemption is gone once merges are allowed.

## Drawbacks

- `git log` becomes a graph; readers need `--graph` or `--first-parent` to
  follow one line.
- A git-generated merge subject carries little information, so the merge body
  has to name what was joined; the checks require the source for that reason.
- A declared strategy is not proof of what was performed; a false declaration
  remains a review problem, not a mechanical one.
- Narrowing the hook exemption changes behavior for unsigned `Revert ` commits;
  they now need a sign-off from the day this lands.

## Compatibility and migration

No ABI, syscall number, disk format, boot line or evidence row changes.  This
is a history-shape and gate-policy change only.

Published history is not retroactive: merges that predate this decision are
not rechecked, and existing linear history stays as it is.  The new rule takes
effect at the commit that changes the gate.  When the gate changes,
`check-commits.sh`, the hook, `docs/fmts/commits.md`, `CONTRIBUTING.md`,
`AGENTS.md` and the p0 description move together.

## How this is proven

The implementation was checked on a synthetic history and on this tree:

- a two-parent merge with a source in the subject and a sign-off passes;
- an octopus merge passes when its body has one non-empty `Source:` line per
  extra parent, and fails when a source is missing;
- a strategy merge without `Strategy:` fails, and passes with the line;
- a merge without `Signed-off-by:` fails, including a `Revert ` subject;
- a merge whose tree does not build fails the merge-tree check;
- an ordinary authored commit still passes the hook;
- `sh scripts/check-commits.sh origin/master..HEAD` passes on this branch and
  reports the tested merge.

## Unresolved questions

- Whether a fast-forward landing should be forced with `--no-ff` so every
  integration has a merge commit.  The design lets git fast-forward when it
  can and records a merge only when it cannot.
- Whether `-s ours` should be banned outright instead of declared.  The
  declaration keeps the merge visible to the gate and lets a reviewer judge
  the reason.
- Whether an octopus `Source:` line should also carry the source branch's tip
  commit hash.  Branch names are movable; a hash would pin the source at
  integration time at the cost of a noisier body.
