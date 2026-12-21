# Contest evidence

## Official platform result (2026-12-21)

[`official-scores.md`](official-scores.md) records the platform's latest full run:
the result page reports a total of 1422.70 across all eleven groups, up from
408.0 on 2026-12-18 when only `basic` scored. It keeps both the page's reported
total and the sum of the per-group columns (2187.09), which disagree by 764.39;
the page gives no rule for the total. The same file records the `basic` regressions
in this run: `basic-musl` scored 0 on both machines and `basic-glibc` dropped to
98/102 on loongarch64 at `test_clone`. The raw platform export is kept outside
the repository; the page offered no output-log download this time.

## Basic group logs and score

These older files are local self-tests, not the platform's own record.

### On the official full disks

Two serial logs taken on 2026-12-17 from commit `1f310f77` of `basic-4col`,
booted on the official test disks
`sdcard-rv.img` and `sdcard-la.img` from the `pre-20250615` release.  Each
disk holds `musl/` and `glibc/`, and the kernel runs the `basic` group of
both, so each log holds two groups.  Each group's lines, from its START to
its END marker, were given to the judge on their own.

| File | Machine | Group | Markers | Score |
|------|---------|-------|---------|-------|
| [`basic-full-rv.txt`](basic-full-rv.txt) | riscv64 | basic-glibc | 32 START, 32 END | 102/102 |
| [`basic-full-rv.txt`](basic-full-rv.txt) | riscv64 | basic-musl | 32 START, 32 END | 102/102 |
| [`basic-full-la.txt`](basic-full-la.txt) | loongarch64 | basic-glibc | 32 START, 32 END | 102/102 |
| [`basic-full-la.txt`](basic-full-la.txt) | loongarch64 | basic-musl | 32 START, 32 END | 102/102 |

The compressed disks `sdcard-rv.img.xz` and `sdcard-la.img.xz` have SHA-256
`2b59aee4d26681b2d78a8faa615ac216f723a8ea157544e7867bbc8c77aac087` (rv) and
`3cbeae1095d788cd8255e4929bcc6dace96dbe4999b6eaec003ae6fe2cdba42b` (la).
The judge, QEMU and arguments are the ones below.  This is a self-test too,
not the platform's own record.

### On the local basic disk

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
