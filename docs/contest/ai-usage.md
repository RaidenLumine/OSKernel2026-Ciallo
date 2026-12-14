# AI Tool Usage Statement

This is the AI tool statement required by the contest rules.  It describes
which tools were used, for what purpose, and how the submitted work was
reviewed.  The author takes responsibility for the correctness, completeness,
and originality of the result.

## Tools and versions

This file is the statement.  It names each tool, its version, what the tool was
used for, and how the work was reviewed.  It does not depend on the commit log:
this tree does not require a tool trailer on every commit, and RFC 0029 records
that decision.

The history does carry `Assisted-by:` trailers.  They come from the Protofire
tree this one was copied from, and from the commits made while the earlier rule
was in force.  They are kept as published.  The list below is maintained here by
the author; the inherited trailers are one source for it, not a generator,
because a new commit carries one only when the author chooses to add it.

- DeepSeek V4.1 Flash, in several version tags (Deepseek-V4.1-Flash,
  Deepseek-V4.1-Flash-1017, deepseek-flash, deepseek-v4-flash-0731).
- GLM 5.3 Flash (GLM-5.3-Flash).
- Tencent Hy4 Flash (Hy4, Hy).
- Claude Opus 5.5 (claude-opus-5-5).
- OpenAI GPT-5.
- Gemini.
- ZCode with DeepSeek V4.1 Flash.

## Purpose and stages

The tools were used for drafting Rust modules and their comments, for
searching the tree during debugging, for summarising the behaviour of
filesystem and network code, and for reviewing test failures.  They were also
used to draft and revise documentation, including the census documents in
`docs/`.  The author decided the architecture, chose the mechanisms, wrote the
gate scripts, and verified every change with `sh scripts/verify.sh` and with
the boot logs the gate asserts.

The interaction style was iterative: a tool produced a first draft of a module
or a fix, the author read it against the surrounding interfaces, and the
author edited it until it matched the tree's own format rules and passed the
gate.  Design decisions were argued in the RFCs under `docs/rfcs/` before the
code that implements them landed.

## Proportion and review

There is no mechanical line-level measurement of AI generated text in this
tree, so this statement does not claim one.  The trailer count is the one number
that exists: at the 102/102 documentation baseline the inherited history carried
1616 `Assisted-by:` trailer lines across 1604 commits, because some commits name
more than one tool.  That is a statement about how often a tool was involved,
not about how many lines it wrote, and it describes that history rather than the
work after it, because new commits carry the trailer only when the author adds
one.

The count is a lower bound either way.  The contest-hardening commits pushed
while the runner image was being iterated were signed off without the trailer,
although they were drafted and reviewed in the same assisted workflow.  They are
not normalised here because the commits are already published and rewriting them
would need a separate, approved history change.

As an honest estimate from reviewing the history: roughly 70 percent of the
Rust source was first drafted with AI assistance and then modified by the
author, and roughly 30 percent was written directly by the author.  For the
documentation the split is roughly 60 percent AI drafted and 40 percent
author revised.  The author reviewed all of it, and the parts that carry the
design decisions, the gate scripts, and the verification evidence are the
author's own work.

No part of the submission was accepted from a tool without review.  The
reviewer is the person who will answer questions about the design and the
implementation during the contest evaluation.
