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
- 系统调用 ABI 是本树自己的，定义在 `abi/src/number.rs`。每任务模式与翻译层让第二类任务能够使用赛题预编译程序所用的 Linux riscv64 ABI；两者共享陷阱路径与处理函数。RFC 0026 记录了该决策。

## 实现重点

`docs/status.md` 是每台机器运行内容及证明它的启动行的普查。`docs/parity.md` 解释各子系统为何是当前形状。投入最多的工作是调度器及其地址空间处理、文件系统驱动及其外部工具检查，以及门禁逐行读取的串口日志。

外部工具检查对设计很重要：每个文件系统镜像由该格式自己的工具生成，再由该格式自己的检查器读取，因此驱动不是只对着内核自己造出的测试样本受测。脚本从 `scripts/check-btrfs-image.sh` 到 `scripts/check-squashfs-image.sh`。

## 问题与解决方法

完整记录在 `docs/status.md` 的缺陷小节中。三个例子可以说明方法：

- 一次离线构建在全新 Clone 上失败，因为当时假定 registry 缓存是热的。后来把依赖源码 vendor 进仓库，并让门禁在空的 cargo home 下构建。
- 若干文件系统驱动能通过自己的样本，却会读错其他工具生成的卷。加入外部 judge 后，每一个都查出了真实的布局缺陷。
- 一台机器启动后打印四行也能通过只检查第一行的门禁。门禁现在会启动所有带镜像的机器，并断言每台机器自己的输出行。

## 赛题接口与遗留问题

赛题 runner 通过 virtio 块设备挂载 EXT4 镜像。镜像为每个 C 库各设一个目录，即 `musl/` 与 `glibc/`，各自在程序旁放有每个测试组的 `<group>_testcode.sh`。内核必须扫描该镜像、串行运行测试点、打印分组标记和结果，然后关机。RISC-V 机器从设备树发现 runner 的 virtio-MMIO 功能，驱动 legacy MMIO 块设备，并把外部 EXT4 卷挂载到 `/contest`。扫描在卷根目录及它直接下属的每个目录中寻找 basic_testcode.sh，从脚本自己的 `GROUP START` 行读取组名（`basic-musl`、`basic-glibc`），因为 runner 按该名字给组计分。随后它把该组的 START 标记、组内 `basic/` 目录里按 run-all.sh 列出顺序排列的 ELF、以及 END 标记依次放入队列。其他所有组的脚本都需要 shell，因此那些组不会运行，也不会产生标记。第一个程序启动前，卷还会同时挂载到 `/`，因为 runner 的程序期待这些路径：`test_chdir` 把 `/glibc/basic/test_chdir` 读入 30 字节缓冲区，放在 `/contest` 下的同一路径放不下。队列是串行的，一个程序的标记不会与另一个程序的输出交错。测试点运行期间内核日志写入被静音，只有程序输出与组标记会到达 runner 的串口读取器。队列清空后，内核通过 SBI SRST 关机，QEMU 以状态 0 退出。

执行路径已端到端接通。每个测试 ELF 都作为 Linux 模式任务启动，工作目录设为镜像中的对应目录，描述符 0、1、2 保留为标准流。loader 有专门的赛题策略，因为真实镜像与最初使用的手工样本不同：32 个 basic ELF 中有 30 个只有一个可写/可执行 LOAD 段，另外两个带有 `PT_INTERP` 头，尽管其动态段不需要重定位。严格的原生加载继续拒绝这两种形态；赛题路径接受它们，并把 `0x1000` 链接地址重定位到用户窗口。程序的 `ecall` 经过翻译层，将 Linux 调用号和 errno 映射过来，补齐赛题 libc 遗留的参数尾部，并以 Linux 的返回形态提供 stdout、`fstat`、`getdents64`、`brk` 与 `munmap`。扫描镜像时发现的损坏 TLSF 空闲块大小，现在由分配器内部直接拒绝，而不是靠扫描过滤器掩盖。

使用 runner 自带工具链与设备参数的一次完整运行执行了全部 32 个测试点，在 fix9 镜像上得分为 76/102；恢复空的 `mnt/` 目录升到 80/102；提供带写回 `wstatus` 的 Linux `wait4` 并恢复 fork 前已存在的 RWE 页，升到 92/102；每任务 stdout 行缓冲升到 96/102；在调用方提供的栈上恢复执行进程 `clone` 升到 100/102；带 stdout 别名、采用堆表的文件描述符编号空间升到 102/102。共享内存或 TLS 的 `clone` 仍返回 `ENOSYS`，线程不在范围内。描述符槽位池保持 64 个，而每进程编号空间改为堆表，这就是 `dup2(1, 100)` 能工作、且没有引发此前内联扩容造成的启动栈回归的原因。RFC 0026 记录了该 ABI 决策。官方完整评测盘上的四组 basic 本地复测同样全部为 102/102，结果保存在 `docs/contest/evidence/README.md`。

`docs/contest/ai-usage.md` 记录了使用的 AI 工具及其使用方式。`just verify` 是每个改动必须通过的日常门禁；`just verify-p2` 与 `just verify-p3` 是包含整机启动与外部 judge 的发布层。
