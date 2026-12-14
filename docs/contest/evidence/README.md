# Basic group serial logs

Two serial logs, taken on 2026-12-14 from commit `d7d2d119` of `la-fix`.

| File | Machine | Markers | QEMU exit |
|------|---------|---------|-----------|
| [`basic-la.txt`](basic-la.txt) | loongarch64 | 32 START, 32 END | 0 |
| [`basic-rv.txt`](basic-rv.txt) | riscv64 | 32 START, 32 END | 0 |

The QEMU is 10.0.2 from the runner image `zhouzhouyi/os-contest:20260510`, and
the arguments are the runner's.  The disk is a local EXT4 volume that holds the
official basic programs and has the published image's features,
`metadata_csum` and `64bit` among them.  It is not a disk taken out of the
runner image.  Carriage returns were removed; nothing else was changed.

**These files hold no score.**  A marker says a program started and ended, and
the judge also compares what the program printed in between.  The last scored
run is older than this commit, so its number is not repeated here.
