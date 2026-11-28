#!/usr/bin/env sh
# File: scripts/check-absent-list.sh
# Purpose: Keep `docs/roadmap.md`'s absent list true, in the direction that
# matters: a module it sizes must still be absent from this tree.
#
# ## The claim this checks
#
# `docs/roadmap.md`'s "Not in this tree" section names about forty modules the
# old kernel carried and this one does not, groups them, gives each a measured
# size, and says why each is a decision rather than a backlog item.  That list
# is the answer to a question "every level is done" invites and does not give,
# so a reader trusts it in place of doing the search.
#
# The list can go wrong in two directions, and only one of them is a defect:
#
#   * a module it calls absent gets implemented, and the list keeps saying it
#     is absent.  That is the defect this refuses: the page would tell a reader
#     a capability is missing when the tree has it.
#   * this tree grows something the list does not name.  That is not a defect:
#     the list is what the *old* tree carried, and growing is the tree doing
#     more, which needs no entry.
#
# ## Where the names come from
#
# From the `size` command in that same section, and not from the prose with a
# backticked-word pattern.  The pattern was tried first and it is wrong: the
# section explains which modules *left* the list (`btrfs`, `ext4`, `tcp`, and
# four more), so a name-shaped search finds modules this tree certainly has and
# the check fails on the document's own explanation.  The command is the list's
# authority -- the page says so -- and its arguments are `$OLD/<path>`, which is
# exactly the set to look for here and nowhere else in the tree.
#
# ## Why this cannot ask the old tree
#
# The obvious check is "is each named path still missing from `../protofire`",
# and it cannot be a gate: the archived tree is not in this repository, a clone
# has no copy, and a check that needed one would fail on every machine but the
# maintainer's.  So the check is the other half, which this tree can answer
# alone: **none of the modules the command sizes is implemented here.**
#
# ## What "implemented" means here
#
# A tracked file whose path ends in the module's own name, outside `vendor/`.  A
# name in a document or a comment is not an implementation, so the search is over
# file paths, which is the shape the command's arguments already have
# (`fs/luks2.rs`, `network/sctp/`).
#
# Usage:
#   sh scripts/check-absent-list.sh

set -eu

cd "$(dirname "$0")/.."

GIT="${GIT:-git}"

# The paths the absent list's own size command names, as bare module names.
#
# The command spans four `echo` statements over several lines and writes
# `$OLD/<path>`; stripping the prefix and the extension leaves the name to look
# for.  A module that is a directory appears once, and its files are found by
# the trailing-slash pattern below.
names=$(
    awk '/^OLD=\.\.\/protofire\/src$/{found=1; next} found && /^```/{exit} found' docs/roadmap.md \
        | grep -oE '\$OLD/[A-Za-z0-9_/]+\.rs|\$OLD/[A-Za-z0-9_/]+' \
        | sed 's|^\$OLD/||; s|\.rs$||' \
        | sed 's|.*/||' \
        | sort -u
)

if [ -z "$names" ]; then
    printf 'check-absent-list: the size command named no modules\n' >&2
    printf 'The section moved or the command changed shape; this check would\n' >&2
    printf 'otherwise pass by checking nothing.\n' >&2
    exit 1
fi

# Tracked **and untracked**, for the reason `check-ignored-files.sh` gives about
# the other direction: `git ls-files` alone is a set a file joins only at `git
# add`, and a module written a minute ago is exactly the state this check has to
# see.  Measured: a staged `fs/src/wireguard.rs` fails this check and an
# untracked one passed, which is a gate that could be stepped around by not
# committing yet.
implemented=""
for name in $names; do
    found=$(
        { "$GIT" ls-files; "$GIT" ls-files --others --exclude-standard; } \
            | grep -v '^vendor/' \
            | grep -E "(^|/)${name}(\.rs|/)" || true
    )
    if [ -n "$found" ]; then
        implemented="$implemented$name: $(printf '%s' "$found" | head -1)
"
    fi
done

if [ -n "$implemented" ]; then
    printf 'check-absent-list: these names are implemented and the page sizes them as absent:\n' >&2
    printf '%s\n' "$implemented" | sed '/^$/d; s/^/  /' >&2
    printf '\n`docs/roadmap.md`'"'"'s "Not in this tree" says these are modules the\n' >&2
    printf 'old tree carried and this one does not, and its size command counts\n' >&2
    printf 'them.  Two ways out, and they are not the same:\n' >&2
    printf '\n  * the module is now here: take it out of the command, move its size\n' >&2
    printf '    out of the group total, and say what implementing it cost;\n' >&2
    printf '  * the name matched something unrelated: narrow the pattern here and\n' >&2
    printf '    say why in a comment.\n' >&2
    exit 1
fi

printf 'check-absent-list: %s module(s) the page sizes as absent, and none is implemented\n' \
    "$(printf '%s\n' "$names" | sed '/^$/d' | wc -l | tr -d ' ')"
