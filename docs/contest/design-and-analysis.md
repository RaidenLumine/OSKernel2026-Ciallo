# protofire 内核设计与分析

本文是面向赛事评审的设计与分析陈述。它指向 `docs/` 下的开发文档而不重复其内容；本文与代码不一致时，以代码为准。

## 范围与当前状态

提交树为 RISC-V 64 与 LoongArch 64 实现了一个 `no_std` 内核。它包含内存管理器、进程模型、带十个文件系统驱动的文件系统层、网络栈、virtio PCI 驱动集、系统调用 ABI，以及内置在启动镜像中的三个用户程序（`init`、`shell` 与 `service_manager`）。构建入口 `Makefile` 产出 `kernel-rv` 与 `kernel-la`。

LoongArch 镜像 `kernel-la` 现在是面向 `loongarch64-unknown-none` 构建的共享内核，不再是并行的第二套系统调用处理程序。`arch/loongarch64` crate 提供入口、UART、页遍历与 TLB 重填、陷阱帧、一次性定时器和 DMA 地址转换；机器无关的内核、文件系统与 virtio 驱动和其他三个架构使用同一批 crate。在 QEMU 的 LoongArch virt 机器上，它在 PCI 上找到 virtio 块设备、分配 BAR、挂载 runner 的 EXT4 镜像，并把原生 LoongArch ELF 载入用户态。其 xtask 机器契约在官方评测镜像的 QEMU 10.0.2、10.2.2 下均通过 31 条必需启动行，在 2025 赛题说明所列的 QEMU 9.2.1 下也已实测通过。在具备官方镜像 EXT4 特性的本地盘（含 `metadata_csum`）上，全部 32 个官方 basic 程序都到达各自的 `END` 标记；在官方完整评测盘（含 `glibc/` 与 `musl/`）上，`basic-glibc` 与 `basic-musl` 两组在两架构上的本地判分均为 102/102。`docs/status.md` 说明这些结果没有覆盖哪些内容。RFC 0027 记录了实测决策与证据，日志见 `docs/contest/evidence/README.md`。

## 设计决策

整棵树的形状由一条规则支配：一个 crate 只能依赖位于更低层的 crate。`docs/architecture.md` 给出理由，`scripts/layering.txt` 是门禁实际度量的列表。这条规则的代价是产生许多小 crate；回报是驱动、文件系统和调度器无需启动整机即可测试，内核缺陷正是这样被发现的。

有三项决策值得向评审说明。

- 启动镜像是 ELF，而不是原始二进制。QEMU 的 RISC-V `virt` 机器把 ELF 段加载到各自的物理地址，OpenSBI 在 S 模式下进入内核并在 `a1` 中传入设备树。链接脚本是 `arch/riscv64/linker-riscv64.ld`。
- 依赖全部 vendor 到仓库中。`vendor/` 保存每个 registry crate 的源码，`docs/status.md` 记录离线构建检查。赛事 Clone 会丢弃隐藏文件，因此 `Makefile` 从 `cargo-config.toml` 与 `vendor-checksums/` 恢复 cargo 配置和校验文件。
- 系统调用 ABI 是本树自己的，定义在 `abi/src/number.rs`。每任务模式与翻译层让第二类任务能够使用赛题预编译程序所用的 Linux ABI；两者共享陷阱路径与处理函数。RFC 0026 记录了该决策。

## 第三方组件与开源声明

技术方案 3.2 要求第三方库、模块或借鉴的源码在设计文档与源码头部明确说明。本树没有复制任何操作系统内核或其他 GPL 项目的源码，这一点也写在 `NOTICE` 的「磁盘格式实现」小节。

- **依赖库**：所有 registry crate 的源码放在 `vendor/`，各自的许可证随 crate 保留。`Cargo.lock` 是完整清单，`LICENSES/README.md` 说明本树自写代码与第三方代码的分界。
- **文件格式驱动**：十个文件系统驱动按公开的磁盘格式规范实现，不复制实现该格式的程序源码。规范未明确的歧义处，参考的是参考程序的可观察行为（往磁盘写了什么、拒绝什么），而不是其源码。
- **源码头部**：每个 crate 的 `//!` 头说明本文件的职责与来源，`docs/fmts/comments.md` 是头部格式规则，`scripts/verify.sh` 的源码头检查保证这些头部不被破坏。本树不逐文件重复许可证头，理由见 `LICENSES/README.md`。
- **公开安排**：规则要求成绩公布后公开代码、文档与演示视频；本仓库按该要求保持可公开状态。

## 实现重点

`docs/status.md` 是每台机器运行内容及证明它的启动行的普查。`docs/parity.md` 解释各子系统为何是当前形状。投入最多的工作是调度器及其地址空间处理、文件系统驱动及其外部工具检查，以及门禁逐行读取的串口日志。

外部工具检查对设计很重要：每个文件系统镜像由该格式自己的工具生成，再由该格式自己的检查器读取，因此驱动不是只对着内核自己造出的测试样本受测。脚本从 `scripts/check-btrfs-image.sh` 到 `scripts/check-squashfs-image.sh`。

## 问题与解决方法

完整记录在 `docs/status.md` 的缺陷小节中。三个例子可以说明方法：

- 一次离线构建在全新 Clone 上失败，因为当时假定 registry 缓存是热的。后来把依赖源码 vendor 进仓库，并让门禁在空的 cargo home 下构建。
- 若干文件系统驱动能通过自己的样本，却会读错其他工具生成的卷。加入外部 judge 后，每一个都查出了真实的布局缺陷。
- 一台机器启动后打印四行也能通过只检查第一行的门禁。门禁现在会启动所有带镜像的机器，并断言每台机器自己的输出行。

## 赛题接口与遗留问题

赛题 runner 通过 virtio 块设备挂载 EXT4 镜像。镜像为每个 C 库各设一个目录，即 `musl/` 与 `glibc/`，各自在程序旁放有每个测试组的 `<group>_testcode.sh`。内核必须扫描该镜像、串行运行测试点、打印分组标记和结果，然后关机。RISC-V 机器从设备树发现 runner 的 virtio-MMIO 功能，驱动 legacy MMIO 块设备，并把外部 EXT4 卷挂载到 `/contest`；LoongArch 机器在 PCI 上发现 virtio-blk。扫描在卷根目录及它直接下属的每个目录中寻找 `<group>_testcode.sh`，从脚本自己的 `GROUP START` 行读取组名（如 `basic-musl`、`busybox-glibc`），因为 runner 按该名字给组计分。随后它把该组的 START 标记、脚本依次调用的 ELF、以及 END 标记放入队列。脚本在盘上的 busybox shell 下运行，因此 shell 所需的调用与每个组用到的系统调用都在翻译层覆盖范围内；LTP 也作为 shell 组运行，排在所有其他组之后并受单组时间预算限制。第一个程序启动前，卷还会同时挂载到 `/`，因为 runner 的程序期待这些路径：`test_chdir` 把 `/glibc/basic/test_chdir` 读入 30 字节缓冲区，放在 `/contest` 下的同一路径放不下。队列是串行的，一个程序的标记不会与另一个程序的输出交错；每组与每个程序有独立超时，超时会终止整个进程 lineage，避免 `fork` 循环拖住后续组。测试点运行期间内核日志写入被静音，只有程序输出与组标记会到达 runner 的串口读取器。队列清空后，内核通过 SBI SRST（LoongArch 为关机设备）关机，QEMU 以状态 0 退出。

执行路径已端到端接通。每个测试 ELF 都作为 Linux 模式任务启动，工作目录设为镜像中的对应目录，描述符 0、1、2 保留为标准流。loader 有专门的赛题策略，因为真实镜像与最初使用的手工样本不同：32 个 basic ELF 中有 30 个只有一个可写/可执行 LOAD 段，另外两个带有 `PT_INTERP` 头，尽管其动态段不需要重定位。严格的原生加载继续拒绝这两种形态；赛题路径接受它们，并把 `0x1000` 链接地址重定位到用户窗口。程序的 `ecall` 经过翻译层，将 Linux 调用号和 errno 映射过来，补齐赛题 libc 遗留的参数尾部，并以 Linux 的返回形态提供 stdout、`fstat`、`getdents64`、`brk` 与 `munmap`。扫描镜像时发现的损坏 TLSF 空闲块大小，现在由分配器内部直接拒绝，而不是靠扫描过滤器掩盖。

`basic` 组的历史调分过程记录在 `docs/status.md`：从 fix9 镜像上的 76/102，经恢复空 `mnt/`、带 `wstatus` 回写的 Linux `wait4`、每任务 stdout 行缓冲、调用方栈上的进程 `clone`、采用堆表的描述符编号空间，最终到 102/102。官方完整评测盘上四组 `basic` 的本地复测同样全部为 102/102，日志见 `docs/contest/evidence/README.md`。

2026-12-20 的改动把 shell 组（busybox、lua、libctest、libcbench、iozone、iperf、netperf、cyclictest、lmbench、ltp）接入运行：Linux 侧补齐 socket、信号、statx/procfs 与 `/tmp` tmpfs，内存侧不再把内核恒等映射留给 LoongArch 用户根表，调度侧回收线程槽位并修正 tick 与轮转，文件系统侧合并 ext4 连续读并按 inode 缓存目录名。LTP 排在所有其他组之后，并有单独的单组时间预算；2026-12-21 02:07 的完整评测让 11 个测试组取得非零分，结果页报告总分 1422.70；分组明细相加为 2187.09。随后 `435b0fc6` 修复动态解释器跨 libc 搜索与 `st_ino` 符号，`f3145d15` 让无对应标志的 clone 指针参数不再被误判为 thread；17:42 的复测总分升到 1532.05，LoongArch `test_clone` 与 `basic-musl` 均为满分。RISC-V `basic-musl` 仍为 0，因为该轮平台盘没有列出 basic 的测试脚本，不是内核回退。2026-12-26 的完整评测结果页总分 1726.07（排行榜第 102/128 名），11 个测试组中 `basic`、`busybox`、`lua`、`libctest` 与性能各组均有得分，LTP glibc 两列原始 1856（折算 213.29），LTP musl 两列本轮未启动。随后 `readlinkat` 缺路径改返回 `ENOENT`、`O_DIRECTORY` 对非目录返回 `ENOTDIR`、块缓存与 inode 缓存和 `statx`/`fstat` 快路径，以及 `f95ffe7d` 的共享 flush 等待预算进入提交；2026-12-27 16:55~19:26 的完整评测结果页总分升至 1778.20：11 个测试组都有得分，`basic` 四列各 102/102（RISC-V `basic-musl` 本轮为满分），`libctest` 两列各 217/217，`ltp` 2381。各轮的统计方式差异与逐项变化见 `docs/contest/evidence/official-scores.md`。

## AI 工具使用说明

技术方案 3.1.1 要求设计文档说明所用 AI 工具的名称与版本、使用目的和环节、主要提示词或交互方式。本节给出摘要，完整记录见 `docs/contest/ai-usage.md`。

- **名称与版本**：DeepSeek V4.1 Flash（含多个版本标签）、GLM 5.3 Flash、腾讯 Hy4 Flash、Claude Opus 5.5、OpenAI GPT-5（GPT-5 Codex）、Gemini 4（Gemini 4 Hydrogen），以及配合 DeepSeek 使用的 ZCode。
- **使用目的与环节**：起草 Rust 模块与注释、调试时搜索代码树、概括文件系统与网络代码行为、分析测试失败，以及起草和修订文档。架构、机制选择与门禁脚本由作者完成，每项改动都由作者用 `just verify` 和门禁所断言的启动日志验证。
- **交互方式**：迭代式。工具先给出模块或修复的初稿，作者对照周边接口阅读并持续修改，直到符合本树格式规则并通过门禁；设计决策在代码合入前先由 `docs/rfcs/` 下的 RFC 论证。
- **比例与审阅**：按作者审阅后的估计，约 70% 的 Rust 源码由 AI 辅助起草初稿再经修改，约 30% 由作者直接编写；文档约为 60% 与 40%。没有未经审阅就直接采纳的内容。

## 软件工程规范

文档、代码注释与开发流程按以下约定维护，对应技术方案 2.1 的软件工程规范评分项：

- **提交规范**：每次提交带 `Signed-off-by`，正文每行不超过 72 字符；可选 `Assisted-by` 排在签名之后。RFC 0030 记录了允许 merge commit 的条件。
- **设计决策**：涉及接口与架构的改动先在 `docs/rfcs/` 写下决策，索引与编号由 `scripts/check-rfcs.sh` 校验。
- **门禁分层**：`just verify` 是日常门禁，覆盖源码头、注释标点、文档引用与库存、许可证、提交信息、各 crate 测试、棘轮与裸机构建；`just verify-p2` 与 `just verify-p3` 追加整机启动与外部 judge。文档与代码不一致时以代码为准，文档视为待修复的缺陷。
