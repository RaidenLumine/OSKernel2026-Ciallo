# Contributing

## What this tree is

A `no_std` bare-metal kernel for x86_64, aarch64 and riscv64, organised as a
workspace of crates so that every part of it can be built and tested on its own.
`docs/architecture.md` says why the crates are where they are; this document says
what a change has to satisfy.

## The floor

```sh
sh scripts/verify.sh
```

That is `p0`, the daily floor and the whole of what "green" means for an
ordinary change.  RFC 0028 records why the expensive checks moved out of it.
The tiers accumulate, so `p1` runs `p0` and adds more, and so on.

- **`p0`** runs `cargo fmt --check`, `check_source_headers`,
  `scripts/check-comment-punctuation.sh`, `scripts/check-markers.sh`,
  `scripts/check-docs.sh`, `scripts/check-licences.sh`,
  `scripts/check-docs-inventory.sh`, `scripts/check-maintainers.sh`,
  `scripts/check-rfcs.sh`, `scripts/check-commits.sh`,
  `cargo xtask check-justfile`, `cargo test --workspace`, one
  `x86_64-unknown-none` kernel build, and the six ratchets.  The ratchets are architecture fan-out, dependency layering,
  per-crate test counts, tracked ignored files, ignored untracked files, and
  the absent list.  A workspace build is not repeated here because
  `cargo test --workspace` compiles every workspace member.
- **`p1`** adds `cargo doc --workspace`, `cargo clippy` on the host and each
  bare-metal target, and the aarch64 and riscv64 kernel builds.  CI runs this
  static release tier.
- **`p2`** adds `cargo xtask check --machine <machine>` for each machine with
  an image and the x86_64 hotplug run.  A boot that does not print its required
  lines is a failure.
- **`p3`** adds the foreign judges.  Each `scripts/check-<format>-image.sh`
  mounts a volume its own tool made and hands the result to that tool's
  checker.

Moving a check to a later tier does not make it optional or weaker.  A change
that claims a release tier has to say which one it ran.

`just --list` is the short form of the commands; the recipes are one line each
and name the command they run.  `cargo xtask check-justfile`, in p0, refuses a
recipe that adds an argument, a condition or a second command.

## Continuous integration

`.github/workflows/ci.yml` runs `scripts/ci.sh` on every pull request.  It runs
`sh scripts/verify.sh p1` plus `scripts/check-commits.sh` over the pull request
commits, so it keeps the static release checks and leaves boot and foreign
judges to the contributor's development host.

Two rules follow from that shape:

- **The workflow defines nothing.**  It calls one script, and the script is in
  the tree where a contributor can run it.  A rule that exists only inside a
  YAML file is a rule no local command reproduces.
- **A green CI is not a boot.**  CI does not start an image.  A release claim
  that names `p2` or `p3` belongs to the development host where QEMU and the
  foreign judge tools are installed.

The commit message is checked by `scripts/check-commits.sh`, which is in the
gate and in CI.  It applies `scripts/hooks/commit-msg` to every commit in the
range, so a message that breaks `docs/fmts/commits.md` fails a run even in a
clone where the hook was never installed.  It also checks each merge's source,
signature, strategy declaration and buildable tree
([RFC 0030](docs/rfcs/0030-allow-merges-in-the-history.md)).  Install the hook
anyway, with the command in that specification: the check is cheaper at
`git commit` than in a run that has already built the workspace.

## What a change has to carry

**Its gates.**  A behaviour change that no gate exercises is not verified, it is
implemented.  If the mechanism is new, a gate that runs it belongs in the same
change, and if that gate cannot exist yet, the change says so rather than
implying it ran.

**Its documents.**  `docs/architecture.md` for a layering decision, the crate's
own `//!` header for a mechanism.  A document that describes a tree you would
have to guess at is worse than no document.

**Its ratchets.**  Each census records a number.  A change that moves one moves
the baseline in the same commit, with the argument in the baseline's own prose.
The gate refuses a baseline that no longer describes the tree, in either
direction.

## Sending a change

**Work happens on a branch.**  `master` is a landing strip, not a workbench:
every commit that arrives was already reviewed on a branch.  It lands by
fast-forward when git can and by a merge commit when it cannot, as
[RFC 0030](docs/rfcs/0030-allow-merges-in-the-history.md) decided.  This
applies to the maintainer as much as to a contributor, and for a mechanical
reason rather than a stylistic one: the gate's commit-message check reads
`origin/master..HEAD`, which on `master` with nothing unpushed is empty, and an
empty range checks no message at all
([`scripts/check-commits.sh`](scripts/check-commits.sh) says so rather than
calling it a pass).

Name the branch for the change: `futex-wake-key`, not `fix` or `my-work`.

```sh
git switch -c futex-wake-key origin/master
# work, commit
git rebase --autosquash origin/master
sh scripts/verify.sh
git push -u origin futex-wake-key
```

A maintainer lands the branch with an ordinary merge:

```sh
git switch master && git merge --signoff futex-wake-key && git push
```

That fast-forwards when git can and records a two-parent merge when it cannot.
`--signoff` supplies the `Signed-off-by:` trailer the merge commit must carry;
git adds no sign-off on its own, so a plain `git merge` is refused by the
installed hook, and a web-interface merge adds none either.  Land the merge
locally with `--signoff`, or add the trailer before the gate checks the range.
Do not add `--no-ff` to every landing: a merge whose second parent carries no
new line is an empty event, not a record of integration.

That puts three things on the author:

- **Rebase your own unpublished work.**  `git rebase origin/master` before
  asking for review is still normal, and `git rebase --autosquash` folds a
  `fixup!` into the commit it belongs to.  Nothing is squashed at merge, so a
  `fixup!` that reaches the pull request reaches `master`.
- **Never rewrite a branch that has been joined.**  The merge names its second
  parent; rebasing that branch underneath the merge would make the recorded
  source point at commits the branch no longer has.  Use
  `git push --force-with-lease` only before integration, never `--force`.
- **Give a merge a readable body.**  Git's subject names the branch or the pull
  request.  An octopus merge adds one `Source: <name>` line per parent past the
  first.  A merge using `-s ours`, `-X ours` or `-X theirs` adds
  `Strategy: <option>: <reason>`.  Every merge carries `Signed-off-by:` and its
  tree must build; `scripts/check-commits.sh` checks all of those and says that
  a declaration is an accountable claim, not a proof.

Say in the pull request that you rewrote an unpublished branch, so a reviewer
knows why the diff moved.

**One pull request, one change.**  It may carry several commits when the change
is honestly several steps, but each commit has to stand on its own and pass the
gate on its own, because that is the unit a bisect will land on.

### What review asks

The gate is necessary and not sufficient.  A reviewer reads four questions:

1. **Does the change do what it says, and only that?**  A drive-by fix is a
   second pull request.
2. **Does it carry its evidence?**  A behaviour change names the gate or the log
   line that shows the mechanism ran.
3. **Does it move the documents it invalidates?**  `docs/status.md` for what
   exists, the RFC's status for what was decided, the crate's `//!` header for
   how it works.
4. **Does it leave the tree easier to change?**  This is the one question no
   other rule here answers, and the reviewer is the only reader who can.

**Timing.**  A maintainer gives a pull request its first substantive response
within seven days.  If seven days pass with nothing, comment on the pull request
and say so: the promise is the tree's, and a missed one is a defect in this
document rather than in your change.

**Approval means** the reviewer has read the diff, run the gate, and is willing
to have their name on the commit.  A green CI run is a precondition, not an
approval.

## Attribution

People own the work.  `Signed-off-by:` is on every commit, `Co-authored-by:` is
added for each human co-author, and `Assisted-by:` is the author's choice.

| Trailer | Names | Required | Form |
| --- | --- | --- | --- |
| `Signed-off-by:` | a person | on every commit | `Name <email>` |
| `Co-authored-by:` | a person | when there is a human co-author | `Name <email>` |
| `Assisted-by:` | a tool | optional | `AGENT:MODEL [TOOLS]` |

`Signed-off-by:` is the Developer's Certificate of Origin, version 1.1
([`DCO`](DCO)): by adding it you state that you wrote the change, or have the
right to submit it, and that you submit it under this tree's licence.  `git
commit -s` adds it.  A tool never signs, because a tool cannot make that
statement.

`Signed-off-by:` is the requirement.  This tree does not ask for a tool trailer
on each commit: the AI tool statement is
[`docs/contest/ai-usage.md`](docs/contest/ai-usage.md), it names the tools, their
versions and the method, and one statement in one place is what the contest
rules ask for.  RFC 0029 records why the tool trailer is not required; the
convention came with the Protofire tree this one was copied from.

A contributor who wants the per-commit note may add `Assisted-by:`.  It has no
address, because a tool has none, and it names the tool rather than the person
driving it:

```
Assisted-by: Deepseek:Deepseek-V4.1-Flash
```

When it is present it comes after the person who signed, never before.  A change
a model drafted and a person read is assisted; a change a person wrote and a
formatter reformatted is not, because `cargo fmt` and `clippy` are part of the
build rather than collaborators.

**Your contribution lands under this tree's licences.**  Code under Apache-2.0,
prose under CC BY-SA 4.0, as [`NOTICE`](NOTICE) states.  There is no separate
agreement to sign and no copyright assignment to make.

Trailers come last, after one blank line, in the order the table lists them.
They are exempt from the 72-column body wrap; keep each on one line.

## Language

Source code comments, doc comments, commit messages for new commits, and
documents under `docs/` may be written in **English or Simplified Chinese**.
This matches the 2026 contest technical proposal, which accepts source comments
in either language.  Issues and pull requests may use either language as well.
Published history is not rewritten: this relaxes new contributions only.

The type prefix and the trailer keys stay ASCII, so `git log --grep=docs` and
the attribution trailers keep working in both languages.  Keep one language
per sentence, and do not translate a rule into two sentences that can drift.
`git log`, `grep` and `rustdoc` are still the whole of how this tree is looked
through.

`scripts/hooks/commit-msg` refuses a control byte but accepts printable UTF-8
in a subject and in body prose.  It no longer refuses a Simplified Chinese
commit message.  `scripts/check-commits.sh` runs the same hook over a range,
so the gate and the local commit see the same rule.

## Becoming a maintainer

[`MAINTAINERS`](MAINTAINERS) names one person for the whole tree today.  That is
a fact about the tree's age, not a rule about who may join.  There are two
paths, because owning a path one change creates and joining an area that
already has an owner ask different questions.
[`RFC 0024`](docs/rfcs/0024-let-the-author-of-a-new-area-maintain-it.md) is the
record of why they are separate.

**A new area** is a directory, or a bounded set of files with a coherent
purpose, that one change creates and that no existing entry names more
specifically than the whole-tree fallback.  Its author is its maintainer if
the author agrees.  The introducing change adds the `M:`, `F:` and `T:` lines
that name the person, the paths and the area's relation to the gate.  An
existing maintainer accepts the change under the normal review rule, and no
other maintainer objects within seven days.  A new directory inside an
existing subsystem is not a new area; neither is a split of an existing
entry.  Those use the path below.

**An existing subsystem** has a maintainer when all three hold:

- they have landed **three changes** to it that a reviewer did not have to
  rewrite, which is the only measure of judgement this tree has;
- they have reviewed at least one change to it, and the review caught something
  or asked a question the author had not considered;
- an existing maintainer nominates them in a commit that adds an `M:` row to
  `MAINTAINERS`, and no other maintainer objects within seven days.

## Adding a crate

1. **Pick the layer by what the crate is**, not by what it happens to need.  If it
   needs something above it, either the layer is wrong or the dependency is.
   `docs/architecture.md` has the argument for each layer.
2. **Add it to `scripts/layering.txt`** with the reason.  The gate refuses a crate
   the spec does not name, and refuses a spec row whose crate has gone.
3. **Give it a test.**  The gate refuses a crate above a small size with none,
   unless its row carries the reason it cannot have one, which is a sentence a
   reviewer can disagree with, not a silence.
4. **Record it**: `sh scripts/check-crate-tests.sh --record`, in the same change.

A crate's own `//!` header says what it is, what it names and, the part that
matters, *why it is a crate rather than a module*.  "It is 400 lines" is not a
reason.  "Four layers need it and may not depend on each other" is.

## Writing a test that can fail

A test that cannot fail is worse than no test, because it is counted.

- **Break the code and watch it fail.**  Every gate in this tree that matters has
  been mutation-tested: flip a constant, delete an assertion, make the expected
  line impossible, and confirm the gate goes red.  A gate that stays green under
  a mutation is measuring nothing.
- **Test the property, not the implementation.**  `check-crate-tests.sh` exists
  because a `#[cfg(test)]` module in a crate that does not compile reports zero;
  two architecture crates had carried assertions for weeks that had never been
  compiled once.
- **An assertion about a value the build chose is a prefix match.**  The boot's
  heap address moves with the image; the gate requires the line's shape and not
  its value, because a check that named an address would fail a correct kernel the
  first time a symbol moved.

## The rules that no gate can check

- **A probe that did not fire is zero information**, unless the run reproduced the
  bug.  Measure the reproduction rate before and after a fix.
- **One boot, one log.**  Read conclusions out of a single boot's log; never reason
  across builds.
- **A red gate means the product is broken.**  Fix it, or make the failure
  attributable.  Never widen a gate or loosen its tolerance to go green.
- **One change per commit.**  A commit is the change, its gates and its
  documents, and nothing else.
- **Ask before** renumbering a syscall, raising a ratchet, or touching an
  address-space activation path.  Correcting what an existing number means is
  permitted before 1.0 and `docs/fmts/syscall-abi.md` §3.2 is the rule.

## Where the rest lives

- **Why is this crate here, and what may it name?**, `docs/architecture.md` and
  `scripts/layering.txt`.
- **How does the asynchronous model work?**, `docs/async_io.md`.
- **What exists and what is missing?**, each crate's `//!` header, and
  `docs/status.md` for the per-machine census.
- **What does a gate refuse?**, the gate's own header comment.
