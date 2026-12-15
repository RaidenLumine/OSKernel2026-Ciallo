# Basic group logs and score

Two serial logs and the judge's answer for them, taken on 2026-12-15 from
commit `effaa4b9` of `la-impl`.  This rerun followed the loader change that
refuses unsupported dynamic relocation tables; both machines still score
102/102.  The previous run on commit `8ffac66e` (2026-12-14) gave the same
score.

| File | Machine | Markers | QEMU exit | Score |
|------|---------|---------|-----------|-------|
| [`basic-la.txt`](basic-la.txt) | loongarch64 | 32 START, 32 END | guest powered off | 102/102 |
| [`basic-rv.txt`](basic-rv.txt) | riscv64 | 32 START, 32 END | guest powered off | 102/102 |

The judge is the contest's `judge_basic-musl.py`, SHA-256
`2fb7f8ccb5ed40f3698fbe030a37ae745b0f72b96de8832fad4c901f904bed57`.  It read
the raw serial logs; the score is the sum of the points it gave each test, and
no test lost one.  Carriage returns were removed from the copies here, and
nothing else was changed.

The QEMU is 10.0.2 from the runner image `zhouzhouyi/os-contest:20260510`, and
the arguments are the runner's.  The disk is a local EXT4 volume that holds the
official basic programs and has the published image's features,
`metadata_csum` and `64bit` among them.  It is not a disk taken out of the
runner image, and this is a self-test, not the platform's own record.
