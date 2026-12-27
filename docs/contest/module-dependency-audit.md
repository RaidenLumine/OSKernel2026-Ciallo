# 赛题模块依赖审计

状态：只读审计。本文不修改任何代码，也不修改任何门禁基线。它回答赛题清理清单中的第二个 issue，该 issue 要求在删除看似与赛题无关的模块之前先做依赖审计。

## 范围

当时的提议是移除非赛题的架构和额外的文件系统驱动，只留下一条 RISC-V 路径与一个 LoongArch 占位实现。下面的审计记录每个模块连接到哪里，以便判断删除代价时对照整棵树，而不是只盯着模块目录本身。

依据来自仓库本身：`scripts/verify.sh`、门禁基线、crate 清单和面向赛事的文档。本文没有任何结论依赖排行榜截图或未运行的 judge。

## 结论

本轮不要删除下列任何模块。删除的代价是一组门禁基线和文档改动，代码通过率的跑分无法补偿；而广度本身就是设计文档中单独计分的部分。

## 架构模块

| 模块 | 代码 | 门禁关联点 | 文档关联点 | 结论 |
| --- | --- | --- | --- | --- |
| x86_64 | `arch/x86_64`、`bootloader/src/main.rs` | `justfile`/`xtask` 保留构建与启动配方，`scripts/crate-tests-baseline.txt`、`scripts/layering.txt` 仍列出该架构 crate；当前 `scripts/verify.sh` 不构建、不 lint、不启动它，也不再运行 hotplug | `CONTRIBUTING.md`、`docs/architecture.md`、`docs/status.md`、`docs/contest/design-and-analysis.md` | 保留 |
| aarch64 | `arch/aarch64` | `justfile`/`xtask` 保留构建与启动配方，`scripts/crate-tests-baseline.txt`、`scripts/layering.txt` 仍列出该架构 crate；当前 `scripts/verify.sh` 不构建、不 lint、不启动它 | `CONTRIBUTING.md`、`docs/architecture.md`、`docs/status.md`、`docs/contest/design-and-analysis.md` | 保留 |
| riscv64 | `arch/riscv64` | `scripts/verify.sh` 会构建并启动它，另有上述三份基线 | `docs/status.md`、`docs/contest/design-and-analysis.md` | 保留，这是计分路径 |

删除 `arch/x86_64` 不是删一个目录那么简单：`justfile`/`xtask` 仍提供 x86_64 的 build/run/check/hotplug 配方（当前不在 `scripts/verify.sh` 门禁中），`scripts/layering.txt` 与 `scripts/crate-tests-baseline.txt` 仍列出该架构的 crate，删除它需要同步清理这些条目与文档。`arch/aarch64` 同理，`justfile`/`xtask` 与上述普查仍引用它，但它同样不在当前 `scripts/verify.sh` 门禁内。

## 文件系统模块

下面每一项在 `scripts/verify.sh` 中都有自己的 foreign judge：judge 挂载由该格式自己的工具写出的卷，再检查驱动。因此删除某个驱动就必须同时删掉对应 judge，否则会留下一个要求树内已不满足的检查的门禁。

| 模块 | 代码 | Judge | 文档关联点 | 结论 |
| --- | --- | --- | --- | --- |
| btrfs | `fs/src/btrfs` | `scripts/check-btrfs-image.sh` | `docs/status.md`、`docs/roadmap.md`、`docs/contest/design-and-analysis.md` | 保留 |
| erofs | `fs/src/erofs` | `scripts/check-erofs-image.sh` | 同上三份文档 | 保留 |
| exfat | `fs/src/exfat` | `scripts/check-exfat-image.sh` | 同上三份文档 | 保留 |
| ext4 | `fs/src/ext4` | `scripts/check-ext4-image.sh` | 同上三份文档 | 保留，赛题镜像使用它 |
| f2fs | `fs/src/f2fs` | `scripts/check-f2fs-image.sh` | 同上三份文档 | 保留 |
| fat32 | `fs/src/fat32` | `scripts/check-fat32-image.sh` | 同上三份文档 | 保留 |
| iso9660 | `fs/src/iso9660` | `scripts/check-iso9660-image.sh` | 同上三份文档 | 保留 |
| ntfs | `fs/src/ntfs` | `scripts/check-ntfs-image.sh` | 同上三份文档 | 保留 |
| squashfs | `fs/src/squashfs` | `scripts/check-squashfs-image.sh` | 同上三份文档 | 保留 |
| xfs | `fs/src/xfs` | `scripts/check-xfs-image.sh` | 同上三份文档 | 保留 |

`fs` crate 还在这些驱动之间共享 `fs/src/block_cache.rs`、`fs/src/vnode.rs` 与 `fs/src/volume.rs`。移除一个驱动并不会移除它在公共代码中的份额，所以实际减少的代码量比目录列表看起来要小。

## 为什么保留广度

2026 技术方案中，代码通过率占 40%，文档撰写占 20%，文档与代码注释的软件工程规范占 20%，AI 工具说明占 10%，演示视频占 10%。因此有 60% 的分值取决于提交如何解释和呈现。多架构与多文件系统工作已在 `docs/contest/design-and-analysis.md` 中作为有据可查的工程文档呈现，而证明它的门禁正是该文档能够作出这些陈述的原因。

删除模块不能提高 runner 上的代码通过率。它只会移除一项已经可工作的能力，并迫使修改 `scripts/verify.sh`、三份普查基线、`CONTRIBUTING.md`、`docs/status.md`、`docs/roadmap.md` 和 `docs/contest/design-and-analysis.md`。每次修改都是一次破坏当前已通过门禁的机会。

## 何时重新评估

只有当官方 runner 已证明某条路径从不执行，并且一个专门分支能在同一次变更中完成以下全部事项时，才重新评估该模块：

- 删除代码；
- 同步修改 `scripts/verify.sh` 与三份普查基线；
- 同步修改上文列出的每一份文档；
- 在这些修改之后完整跑通一次 `just verify-p3`。

在此之前，本审计记录依赖关系图，并建议不删除任何模块。
