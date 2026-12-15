#!/usr/bin/env sh
# File: scripts/check-markers.sh
# Purpose: Refuse named debug markers and unconditional file-level dead_code.
#
# ## The rule this enforces
#
# `docs/fmts/comments.md` refuses the marker forms `FIXME`, `XXX`, `HACK`
# and `WARNING`, and `AGENTS.md` forbids leaving a probe, `TEMPORARY` or
# debug code in a commit.  `probe` is a noun the drivers and the logger use
# for real work, so a gate that banned the word would refuse code that is
# not a debug aid; this script refuses the marker forms and the phrase
# `temporary probe` instead.  It also refuses a file-level
# `#![allow(dead_code)]` with no `When to remove:` line above it, which is
# the form `docs/fmts/code-style.md` asks about.
#
# Item-level suppressions are out of scope. Most mark one on-disk field and
# carry their reason inline, often on the same line. Requiring a twenty-line
# preamble for each would add noise without making a file-wide suppression
# any easier to catch.
#
# ## Why code spans are stripped
#
# The documents that name the forbidden markers have to quote them, and so
# does the script that checks for them.  Inline code spans are removed
# before a line is matched, so a quoted marker in prose is documentation
# while an unquoted one in a comment or a document is a marker.  This is
# also why the script needs no exemption list that a new file could quietly
# join.
#
# ## Output
#
# One `path:line: reason` per offence and a count. The exit status is what a
# gate reads.

set -eu

cd "$(dirname "$0")/.."

python3 - <<'PY'
import re
import subprocess
import sys

SUFFIXES = ('.rs', '.sh', '.py', '.md')
FORBIDDEN_WORDS = (
    'FIX' + 'ME',
    'X' + 'XX',
    'HA' + 'CK',
    'WARN' + 'ING',
    'TEMPO' + 'RARY',
)
FORBIDDEN = re.compile(r'\b(?:' + '|'.join(FORBIDDEN_WORDS) + r')\b')
TEMP_PROBE = re.compile(r'\btempo' + r'rary\s+probe\b', re.IGNORECASE)
FILE_ALLOW = re.compile(r'^#!\[allow\(dead_code\)\]')
REMOVAL = 'When to remove:'
CODE_SPAN = re.compile(r'`[^`]*`')

raw = subprocess.check_output(
    ['git', 'ls-files', '-z', '--cached', '--others', '--exclude-standard']
)
files = []
for item in raw.split(b'\0'):
    if not item:
        continue
    path = item.decode('utf-8', 'replace')
    if not path.endswith(SUFFIXES):
        continue
    if path == 'vendor' or path.startswith('vendor/'):
        continue
    if path == 'target' or path.startswith('target/'):
        continue
    files.append(path)

offences = 0


def report(path, line, reason):
    global offences
    print(f'{path}:{line}: {reason}', file=sys.stderr)
    offences += 1


for path in sorted(files):
    try:
        with open(path, encoding='utf-8', errors='replace') as handle:
            lines = handle.read().splitlines()
    except OSError as error:
        report(path, 1, f'cannot read: {error}')
        continue

    for number, original in enumerate(lines, 1):
        line = CODE_SPAN.sub('', original)
        match = FORBIDDEN.search(line)
        if match:
            report(path, number, f'named marker {match.group(0)}')
            continue
        match = TEMP_PROBE.search(line)
        if match:
            report(path, number, 'a debug probe left in the tree')
        if FILE_ALLOW.match(original.strip()):
            start = max(0, number - 21)
            if not any(REMOVAL in lines[index] for index in range(start, number - 1)):
                report(path, number, 'file-level allow(dead_code) has no removal condition')

print(f'check-markers: {offences} offence(s) in {len(files)} file(s)')
sys.exit(1 if offences else 0)
PY
