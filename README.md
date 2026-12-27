# protofire 内核

2026 年全国大学生计算机系统能力大赛操作系统设计赛中西部与华南区域赛，
**OS 内核实现赛道**参赛作品。

| 项目 | 内容 |
|---|---|
| 队伍名称 | 落码成花 |
| 仓库名称 | OSKernel2026-Ciallo |
| 内核名称 | protofire |
| 实现语言 | Rust（`no_std`，辅以少量汇编） |
| 支持架构 | RISC-V 64、LoongArch 64（提交与门禁目标；x86_64、AArch64 代码保留，当前门禁不再构建或启动） |
| 构建入口 | `Makefile`，执行 `make all` 生成 `kernel-rv` 与 `kernel-la` |

## 项目简介

protofire 是一个用 Rust 写成的独立 `no_std` 裸机内核，按 crate 组织成工作区，
每部分都能脱离整机启动单独构建和测试。它不是对某个现成内核的包装，取舍与依据
记录在 `docs/rfcs/` 和各 crate 的头部注释里。

当前树包含：

- **内存管理**：物理页/帧分配、每任务地址空间、用户态映射与地址空间切换。
- **进程与调度**：任务、调度器、地址空间隔离、每 CPU 数据、陷阱帧与系统调用分发。
- **文件系统**：EXT4、FAT32、NTFS、exFAT、XFS、Btrfs、EROFS、F2FS、SquashFS、
  ISO 9660 等格式驱动及挂载层，并有各格式自身工具生成的镜像与第三方检查器门禁。
- **网络与设备**：virtio（PCI 与 MMIO，块设备、网络、输入等）、PCI 总线枚举、
  xHCI、AHCI、NVMe、USB 等驱动框架与一套网络栈。
- **ABI 与用户程序**：树内原生系统调用 ABI，以及面向赛题预编译程序的 Linux
  用户态 ABI 翻译层；启动镜像内置 `init`、`shell`、`service_manager` 三个用户程序。
- **工程门禁**：从提交规范、注释标点、文档引用、许可证与维护者清单，到每 crate
  测试计数、依赖分层、架构扇出、多架构启动与 foreign judge 的分层验证。

### 赛题接口

`Makefile` 的 `all` 目标是赛题评测入口，产出两个 ELF 内核：

- `kernel-rv`：目标三元组 `riscv64gc-unknown-none-elf`；
- `kernel-la`：目标三元组 `loongarch64-unknown-none`，与 `kernel-rv` 共用同一份
  内核代码，由 `arch/loongarch64` 提供入口、UART、分页与 TLB、陷阱帧、定时器和
  DMA 窗口。

评测时 runner 通过 virtio 块设备挂载一个无分区表的 EXT4 磁盘。磁盘中的 `glibc/`
与 `musl/` 目录各放有 `<组名>_testcode.sh`，内核扫描磁盘，用盘上的 busybox shell
串行运行各组，输出每组 START/END 标记，完成后关机。`basic` 组由内核直接启动测例；
其余 shell 组（`busybox`、`lua`、`libctest`、`libcbench`、`iozone`、`iperf`、
`netperf`、`cyclictest`、`lmbench`、`ltp`）依次运行，其中 `ltp` 排在最后并受单组
时间预算限制。2026-12-21 的官方评测中 11 个测试组（含 `ltp` 的部分分）取得非零分。
组内扫描、超时与 shell 细节见 `kernel/src/contest.rs`，成绩见
[官方平台记录](docs/contest/evidence/official-scores.md)。

## 构建

开发主机为 Linux x86_64，工具链固定在 `rust-toolchain.toml`。依赖已全部放在
`vendor/` 中，构建过程离线完成，不需要联网下载 cargo 依赖。

```sh
make all                  # 生成 kernel-rv 与 kernel-la
make PROFILE=release all  # 可选：release 配置
```

赛题评测在 Clone 仓库时会过滤所有隐藏文件和目录，因此 `Makefile` 的 `prepare`
会先从 `cargo-config.toml` 与 `vendor-checksums/` 恢复 `.cargo/config.toml` 和
vendor 校验文件，再进行编译。完整构建环境见 [`Dockerfile`](Dockerfile)，它基于
官方评测镜像 `zhouzhouyi/os-contest:20260510`，并安装固定版本的 Rust 工具链与
四个目标三元组。

### 安装 just

本仓库的测试与门禁命令统一通过 [just](https://github.com/casey/just) 运行，所有配方
定义在 `justfile` 中，每个配方只有一行命令。尚未安装时，任选一种方式安装：

```sh
cargo install just                                  # 已有 Rust 工具链时
sudo apt install just                               # Debian / Ubuntu 软件源
sudo dnf install just                               # Fedora / RHEL 软件源
sudo pacman -S just                                 # Arch Linux
# 或从 GitHub Releases 下载预编译二进制：https://github.com/casey/just/releases
```

安装后可直接使用下列命令（`just --list` 查看全部配方）：

```sh
just test            # 运行全部 crate 的测试
just build-x86_64    # 构建单个架构镜像
just check-x86_64    # 启动并检查本架构必需输出
just --list          # 查看全部配方
```

## 测试与门禁

本地门禁通过 `just` 按层累积，最终验证直接跑最全的 `p3`：

```sh
VERIFY_TIMING=1 just verify        # p0: 日常层，约 1 到 2 分钟
VERIFY_TIMING=1 just verify-p1     # p1: 静态发布层
VERIFY_TIMING=1 just verify-p2     # p2: 启动层
VERIFY_TIMING=1 just verify-p3     # p3: 完整发布层，约 20 到 23 分钟
```

- `p0`：格式、源码头、注释标点与标记、文档引用与库存、许可证声明、维护者、justfile
  别名规则、RFC 不变量、提交信息、每个 crate 的测试、六项棘轮和一次裸机构建。
- `p1`：在 `p0` 之上增加 rustdoc、clippy 以及 `p0` 未构建的 `loongarch64` 内核目标。
- `p2`：在 `p1` 之上启动带镜像的机器：`riscv64`、`riscv64-aia`、`loongarch64`。
  `x86_64`、`aarch64` 的构建/启动配方与 `hotplug` 仍由 `justfile`/`xtask` 保留，
  但不在当前 `verify.sh` 门禁中运行。
- `p3`：在 `p2` 之上运行 btrfs、ext4、fat32、ntfs、iso9660、partition、exfat、
  xfs、erofs、f2fs、squashfs 的 foreign judge。

需要跳过启动或外部检查时可设置环境变量，脚本会打印已跳过，不会把空跑当成通过：

```sh
VERIFY_NO_BOOT=1 just verify-p2
VERIFY_NO_JUDGES=1 just verify-p3
```

**QEMU 版本**：赛题材料与官方 testsuits 说明使用 QEMU 9.2.1，官方评测镜像内置
QEMU 10.0.2，本机另用 QEMU 10.2.1/10.2.2 做过验证。分项测试、官方完整盘复现步骤、
判分方式以及各版本实测结果见 **[测试与复现指南](docs/contest/testing.md)**。

## 赛事提交材料

技术方案 3.1.1 要求三类材料。下表逐项给出仓库内的入口：

| 要求 | 仓库入口 | 状态 |
|---|---|---|
| 完整工程文件（源码、注释、辅助编译文件、可正确编译的构建环境） | [`Makefile`](Makefile)、[`Dockerfile`](Dockerfile)、[`justfile`](justfile)、[`vendor/`](vendor/) | 已提交 |
| 操作系统设计与分析文档（设计思路、实现重点、问题与方法、AI 使用说明） | [`docs/contest/design-and-analysis.md`](docs/contest/design-and-analysis.md)、[`docs/contest/ai-usage.md`](docs/contest/ai-usage.md) | 已提交 |
| 演示视频（上传百度网盘，链接写入本文件） | [百度网盘视频](https://pan.baidu.com/s/1Eo2tC_golTeX55bNXXphvQ?pwd=dbrh)，提取码：`dbrh` | 已提交 |

技术方案 2.1 的评分权重（满分 100）与上表材料的对应关系：

| 评分项 | 权重 | 对应内容 |
|---|---:|---|
| 代码通过率 | 40% | `Makefile` 构建产物与[官方平台记录](docs/contest/evidence/official-scores.md) |
| 文档撰写 | 20% | 设计与分析文档 |
| 文档与代码注释符合软件工程规范 | 20% | 源码头、注释与文档门禁、`NOTICE` 与 `LICENSES/README.md` |
| AI 工具说明 | 10% | AI 工具使用说明 |
| 演示视频 | 10% | [百度网盘链接](https://pan.baidu.com/s/1Eo2tC_golTeX55bNXXphvQ?pwd=dbrh)，提取码 `dbrh` |

配套材料与声明：

- **测试与复现指南**：[`docs/contest/testing.md`](docs/contest/testing.md)
- **模块依赖审计**：[`docs/contest/module-dependency-audit.md`](docs/contest/module-dependency-audit.md)
- **第三方库与开源声明**：[`NOTICE`](NOTICE)、[`LICENSES/README.md`](LICENSES/README.md)
- **评测证据日志**：[`docs/contest/evidence/README.md`](docs/contest/evidence/README.md)

**官方平台测试记录**：[`docs/contest/evidence/official-scores.md`](docs/contest/evidence/official-scores.md)。
2026-12-21 17:42 完整评测总分 **1532.05**（排行榜第 70/93 名），比同日 02:07
的 1422.70 提高 109.34：LoongArch `test_clone` 恢复 4/4，`basic-musl` 在
LoongArch 恢复 102/102；RISC-V 的 `basic-musl` 仍为 0，因为该轮平台盘没有
列出对应的测试脚本。分组明细相加为 2296.43，与结果页总分的口径差以及两轮
逐项变化见证据文档。2026-12-18 的总分是 408.0，当时只有 `basic` 四组得分。
截至 2026-12-27，仓库内记录的最近一次完整平台评测仍为 2026-12-21 17:42；
其后内核改动的平台运行记录尚未在证据文档中形成新的完整成绩。

**演示视频**已上传至百度网盘：[https://pan.baidu.com/s/1Eo2tC_golTeX55bNXXphvQ?pwd=dbrh](https://pan.baidu.com/s/1Eo2tC_golTeX55bNXXphvQ?pwd=dbrh)，提取码：`dbrh`。

### 本地自测结果与边界

- 官方完整评测盘 `sdcard-rv.img`、`sdcard-la.img`（`pre-20250615` 发布）在官方
  评测镜像的 QEMU 10.0.2 下，四组 `basic` 的本地判分均为 102/102；日志见
  [`docs/contest/evidence/`](docs/contest/evidence/README.md)。这是 2026-12-17
  的历史自测，不代表最新平台成绩。
- 本地单组 EXT4 盘、QEMU 10.0.2 与 10.2.2 下两架构同为 102/102，历史过程与
  修复轨迹见 `docs/status.md` 和 `docs/contest/evidence/README.md`。
- QEMU 9.2.1 下 `kernel-la` 可正常启动，`xtask check --machine loongarch64`
  的 31 条必需输出全部通过；`-smp` 大于 1 时只有 CPU 0 运行。
- **已知边界**：LoongArch 当前为单核（`MAX_SECONDARY_HARTS = 0`，SMP 尚未实现），
  不能覆盖决赛 8 核 RISC-V / 12 核 LoongArch 的 BuildStorm 多核负载；这一缺口
  按 GitHub issue 跟踪。

## 工程文档与协作

- **架构与依赖分层**：[`docs/architecture.md`](docs/architecture.md) 与
  [`scripts/layering.txt`](scripts/layering.txt)
- **目录说明**：[`docs/tree.md`](docs/tree.md)
- **设计取舍记录**：[`docs/parity.md`](docs/parity.md)
- **各机器已实现内容与实测**：[`docs/status.md`](docs/status.md)
- **缺口与路线**：[`docs/roadmap.md`](docs/roadmap.md)
- **异步模型**：[`docs/async_io.md`](docs/async_io.md)
- **设计决策（RFC）索引**：[`docs/rfcs/README.md`](docs/rfcs/README.md)
- **贡献规则**：[`CONTRIBUTING.md`](CONTRIBUTING.md)
- **工作规则与提交约束**：[`AGENTS.md`](AGENTS.md)
- **安全边界**：[`SECURITY.md`](SECURITY.md)
- **行为准则**：[`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md)

文档与代码不一致时以代码为准，文档视为需要修复的缺陷。改动需要通过对应层级的
门禁（如 `just verify` 或 `just verify-p3`）；`p0` 会检查 justfile 中每个配方都是
单行命令别名。

## 许可证

源代码采用 Apache-2.0，文档采用 CC BY-SA 4.0，具体文件划分与理由见
[`LICENSES/README.md`](LICENSES/README.md)。
