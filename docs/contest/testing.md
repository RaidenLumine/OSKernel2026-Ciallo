# 测试与复现指南

本文说明如何在本树中构建、运行门禁、执行单机启动检查，以及如何使用官方测试盘和
官方 judge 复现测试结果。当前内核会运行 `basic` 与全部 shell 组（包括 `ltp`）；
2026-12-17 的 `basic-glibc` 与 `basic-musl` 四组 102/102 是历史本地自测，原始
串口日志保存在 [`docs/contest/evidence/README.md`](evidence/README.md)。

以下命令默认在仓库根目录执行；若提到 `$PWD` 且要通过 Docker 挂载，请先进入仓库根
目录。带 `--offline` 或 `make` 的构建不需要联网。

## 1. 环境与 QEMU 版本

宿主环境是 Linux x86_64。需要的工具分三类：

- Rust 工具链：由 `rust-toolchain.toml` 固定，依赖已经放在 `vendor/` 中，构建使用
  `--offline`。
- `just`：本指南所有门禁和测试命令的统一入口。尚未安装时任选一种方式安装：
  `cargo install just`；系统软件源提供时可用 `sudo apt install just`、
  `sudo dnf install just`、`sudo pacman -S just`；也可以从
  <https://github.com/casey/just/releases> 下载预编译二进制。安装后 `just --list`
  可查看全部配方。
- QEMU：只跑 `p0` 的单元测试时不需要；启动检查和镜像自测需要各架构的
  `qemu-system-*`。
- 外部镜像工具：`p3` 的 foreign judge 会使用各文件系统自己的 `mkfs`/`fsck` 工具
  （btrfs、ext4、vfat/fat32、ntfs、exfat、xfs、erofs、f2fs、squashfs、iso9660
  及分区表工具 `xorriso` 等）。缺少工具时先安装；也可以用
  `VERIFY_NO_JUDGES=1` 跳过并确认日志明确打印了跳过。

本树与赛题相关的 QEMU 版本及实测情况如下：

| 来源 | QEMU 版本 | 实测用途与结果 |
|---|---|---|
| 2025 赛题说明与 `oscomp/testsuits-for-oskernel` 的 `pre-2025` 分支 README | 9.2.1 | 用 Ubuntu 包 `1:9.2.1+ds-1ubuntu5.2` 解包到独立目录后实测：`kernel-la` 无盘启动输出 129 行、退出码 0；`just check-loongarch64` 的 31 条必需输出全部通过；`-smp 1`、`-smp 2`、`-smp 8` 均只有一个 CPU 在线。 |
| 官方评测镜像 `zhouzhouyi/os-contest:20260510` 内置二进制（`/opt/qemu-bin-10.0.2/bin/`） | 10.0.2 | 官方完整评测盘上运行 `kernel-rv`、`kernel-la`，四组 basic 均 102/102；官方 runner 使用的版本。 |
| 本机 QEMU 包 `qemu-system-riscv64` / `qemu-system-loongarch64` | 10.2.1 | 本地门禁 `p3`（当前含 riscv64、riscv64-aia、loongarch64 三台机器启动与 11 个外部 judge）通过的宿主环境。 |
| 此前门禁记录 | 10.2.2 | `docs/rfcs/0027-bring-up-a-loongarch64-machine.md` 与 `docs/status.md` 记录的单机启动与本地盘结果与 10.2.x 一致。 |

关于官方命令的两点说明：

- 官方 2025 README 的 LoongArch 命令写了
  `-device virtio-blk-pci,drive=x0,bus=virtio-mmio-bus.0`。PCI 设备不能挂到
  virtio-mmio 总线上，该参数在 QEMU 9.2.1 与 10.0.2 上都会报
  `Bus 'virtio-mmio-bus.0' not found`；实际 runner 命令没有 `bus=`，下面复现步骤使用
  runner 的命令。
- LoongArch 当前是单 CPU，`arch/loongarch64/src/smp.rs` 中
  `MAX_SECONDARY_HARTS = 0`，入口不启动从核。`-smp` 大于 1 时其他 CPU 停在等待
  状态，只有 CPU 0 进入内核，因此不会因多核参数崩溃；SMP 尚未实现。

## 2. 构建内核

```sh
make all                  # 生成 kernel-rv 与 kernel-la
make PROFILE=release all  # 可选：release 配置
```

- `kernel-rv` 的目标是 `riscv64gc-unknown-none-elf`；
- `kernel-la` 的目标是 `loongarch64-unknown-none`，二者都由 `bootloader` 链接同一
  份共享内核。
- 赛题 Clone 仓库时会过滤隐藏文件，所以 `Makefile` 的 `prepare` 会从
  `cargo-config.toml` 恢复 `.cargo/config.toml`，从 `vendor-checksums/` 恢复各 crate
  的校验文件后再编译。不要删除这两份可见副本。
- 完整评测容器见 [`Dockerfile`](../../Dockerfile)：基于
  `zhouzhouyi/os-contest:20260510`，安装固定的工具链与四个目标三元组后执行
  `make all`。

## 3. 本地门禁（p0 到 p3）

四层门禁是累积的：`p1` 包含 `p0`，`p2` 包含 `p1`，`p3` 包含 `p2`。最终验证只需
跑最全的 `p3`。加 `VERIFY_TIMING=1` 会在每步后输出累计秒数，默认输出保持不变。

```sh
VERIFY_TIMING=1 just verify        # p0
VERIFY_TIMING=1 just verify-p1     # p1
VERIFY_TIMING=1 just verify-p2     # p2
VERIFY_TIMING=1 just verify-p3     # p3，完整发布层
```

| 层级 | 内容 | 本机参考耗时 |
|---|---|---|
| `p0` | 格式、源码头、注释标点与标记、文档引用与库存、许可证声明、维护者检查、justfile 单行别名检查、RFC 不变量、提交信息与 merge 检查、所有 crate 的测试、六项棘轮、一次裸机构建 | 约 1 到 2 分钟 |
| `p1` | 在 `p0` 之上增加 rustdoc、clippy（各配置）、`p0` 未覆盖的 `loongarch64` 内核目标 | 视缓存而定 |
| `p2` | 在 `p1` 之上启动带镜像的机器：riscv64、riscv64-aia、loongarch64（x86_64、aarch64 与 hotplug 配方仍保留在 justfile/xtask 中，但不在当前 p2 门禁中运行） | 约 10 到 20 分钟 |
| `p3` | 在 `p2` 之上运行 foreign judge：btrfs、ext4、fat32、ntfs、iso9660、partition、exfat、xfs、erofs、f2fs、squashfs | 约 20 到 23 分钟 |

成功标志是最后打印 `verify[p3]: passed in NNNNs`。也可以使用跳过开关：

```sh
VERIFY_NO_BOOT=1 just verify-p2      # 不启动镜像，日志会打印 declined
VERIFY_NO_JUDGES=1 just verify-p3    # 不运行 foreign judge，日志会打印 declined
```

`p0` 中的各项检查由 `just verify` 统一运行；`just --list` 可以查看全部配方入口。

## 4. 常用分项测试

```sh
# 全工作区单元测试与格式、类型、clippy 检查
just test
just fmt-check
just check
just clippy

# 当前门禁覆盖的机器（构建与启动检查；启动检查需要镜像已存在）
just build-riscv64
just check-riscv64
just check-riscv64-aia
just build-loongarch64
just check-loongarch64

# 仍保留但不在当前 verify.sh 门禁中的命令
just build-x86_64
just check-x86_64
just build-aarch64
just check-aarch64
just hotplug
```

如需只测某个 crate 或按测试名过滤，由于 `justfile` 的单个配方不允许带参数，直接运行
底层命令，例如 `cargo test --offline -p fs` 或
`cargo test --offline -q -p kernel contest::`。`just --list` 可查看全部配方。各机器
完整的必需输出定义在 `tools/xtask/src/gate/expected/required/`，实际输出和已修缺陷
记录在 `docs/status.md`。

## 5. 官方完整评测盘复现

这一节说明如何用官方完整盘和官方 judge 复现测试结果。完整盘镜像约 272 到 280 MiB
压缩、各解压后 4 GiB，请预留约 4 GiB 空闲空间并逐个解压。当前内核对完整盘会运行
`basic` 与全部 shell 组；5.3 只筛出 `basic-glibc` / `basic-musl` 判分，其他组分别
使用 `autotest-for-oskernel` 中对应的 judge 脚本。2026-12-17 的 basic 历史日志与
commit/日期见 [`docs/contest/evidence/README.md`](evidence/README.md)。

### 5.1 获取镜像和判分脚本

2026 年参赛说明第 7 节给出的入口是 `oscomp/testsuits-for-oskernel` 的
`pre-2025` 分支；预构建的完整 SD 卡镜像放在该仓库
GitHub Release `pre-20250615` 的资产中：

- <https://github.com/oscomp/testsuits-for-oskernel/releases/tag/pre-20250615>
- `sdcard-rv.img.xz`（272 MiB 压缩，解压 4 GiB）：
  <https://github.com/oscomp/testsuits-for-oskernel/releases/download/pre-20250615/sdcard-rv.img.xz>
- `sdcard-la.img.xz`（280 MiB 压缩，解压 4 GiB）：
  <https://github.com/oscomp/testsuits-for-oskernel/releases/download/pre-20250615/sdcard-la.img.xz>

下载后核对 SHA-256（与 [`docs/contest/evidence/README.md`](evidence/README.md) 记录一致）：

```text
2b59aee4d26681b2d78a8faa615ac216f723a8ea157544e7867bbc8c77aac087  sdcard-rv.img.xz
3cbeae1095d788cd8255e4929bcc6dace96dbe4999b6eaec003ae6fe2cdba42b  sdcard-la.img.xz
```

判分脚本来自 `oscomp/autotest-for-oskernel`；`basic-glibc` 使用
`judge_basic-glibc.py`，`basic-musl` 使用 `judge_basic-musl.py`：

```sh
for judge in judge_basic-glibc.py judge_basic-musl.py; do
  gh api "repos/oscomp/autotest-for-oskernel/contents/kernel/judge/$judge" --jq '.content' | tr -d '\n' | base64 -d > "/tmp/$judge"
done
sha256sum /tmp/judge_basic-musl.py
# 应为 2fb7f8ccb5ed40f3698fbe030a37ae745b0f72b96de8832fad4c901f904bed57
```

### 5.2 用官方 QEMU 10.0.2 运行

先执行 `make all` 构建当前头的 `kernel-rv` 与 `kernel-la`。QEMU 10.0.2 在官方
评测镜像 `zhouzhouyi/os-contest:20260510` 的 `/opt/qemu-bin-10.0.2/bin/` 中。
以下命令在仓库根目录执行；磁盘镜像逐个解压，跑完再换另一个，避免同时占用两份 4 GiB。
当前完整盘包含 shell 组和 LTP，运行时间远超 basic 组；下面的 `timeout` 为完整
一组留出时间，并按 2026-12-24 后平台使用的 icount 参数启动（`shift=1`）。如果要
复现 2026-12-21 的旧成绩，`-icount` 和 `timeout` 以
[`docs/contest/evidence/official-scores.md`](evidence/official-scores.md) 记录的旧命令为准。

```sh
# 解压（先跑哪种架构就解压哪种）
xz -dc ~/Downloads/sdcard-rv.img.xz > /tmp/sdcard-rv.img

# RISC-V 完整盘
docker run --rm -v /tmp/sdcard-rv.img:/disk.img -v "$PWD/kernel-rv:/kernel:ro" \
  zhouzhouyi/os-contest:20260510 sh -c '
  PATH=/opt/qemu-bin-10.0.2/bin:$PATH
  timeout 7200 qemu-system-riscv64 -machine virt -kernel /kernel -m 1G \
    -nographic -smp 1 -bios default \
    -drive file=/disk.img,if=none,format=raw,id=x0 \
    -device virtio-blk-device,drive=x0,bus=virtio-mmio-bus.0 -no-reboot \
    -device virtio-net-device,netdev=net -netdev user,id=net -icount shift=1,align=off,sleep=off -rtc base=utc,clock=vm' \
  > /tmp/basic-full-rv.log 2>&1
```

```sh
# 解压 LoongArch 盘
xz -dc ~/Downloads/sdcard-la.img.xz > /tmp/sdcard-la.img

# LoongArch 完整盘
docker run --rm -v /tmp/sdcard-la.img:/disk.img -v "$PWD/kernel-la:/kernel:ro" \
  zhouzhouyi/os-contest:20260510 sh -c '
  PATH=/opt/qemu-bin-10.0.2/bin:$PATH
  timeout 7200 qemu-system-loongarch64 -kernel /kernel -m 1G \
    -nographic -smp 1 \
    -drive file=/disk.img,if=none,format=raw,id=x0 \
    -device virtio-blk-pci,drive=x0 -no-reboot \
    -device virtio-net-pci,netdev=net0 -netdev user,id=net0 -icount shift=1,align=off,sleep=off -rtc base=utc,clock=vm' \
  > /tmp/basic-full-la.log 2>&1
```

如果使用本机 QEMU 10.2.1 或 9.2.1，只需去掉 `docker run` 部分、直接用本机的
`qemu-system-riscv64` / `qemu-system-loongarch64` 执行相同的参数；LoongArch
不要照抄官方 README 中带 `bus=virtio-mmio-bus.0` 的 `virtio-blk-pci` 命令。

### 5.3 按组判分

串口日志里每组由 `#### OS COMP TEST GROUP START ... ####` 与
`#### OS COMP TEST GROUP END ... ####` 包住，需要把组内容单独交给 judge。先用
`tr -d '\r'` 去掉 Docker 输出中可能带回车的 CR，再判分：

```sh
tr -d '\r' < /tmp/basic-full-rv.log > /tmp/basic-full-rv.clean.txt
tr -d '\r' < /tmp/basic-full-la.log > /tmp/basic-full-la.clean.txt

python3 - <<'PY'
import json, re, subprocess
for path in ('/tmp/basic-full-rv.clean.txt', '/tmp/basic-full-la.clean.txt'):
    text = open(path).read()
    for m in re.finditer(
        r'#### OS COMP TEST GROUP START (\S+) ####\n(.*?)'
        r'#### OS COMP TEST GROUP END \1 ####\n', text, re.S):
        name, body = m.group(1), m.group(2)
        if name not in ('basic-glibc', 'basic-musl'):
            continue
        judge = f'/tmp/judge_{name}.py'
        out = subprocess.run(['python3', judge],
                             input=body, text=True, capture_output=True).stdout
        d = json.loads(out)
        print(path, name, 'all', sum(x['all'] for x in d),
              'pass', sum(x['pass'] for x in d),
              'score', sum(x['score'] for x in d))
PY
```

预期每个架构输出两行，四行均为 `all 102 pass 102 score 102`。同时可在日志中检查：

- 当前日志包含 `protofire: contest: listed N test script(s); N group(s) will run`；
- `protofire: contest: EXT4 mounted at /contest`、`EXT4 mounted at / for the run` 以及
  `/tmp`、`/dev/shm` 的挂载行；
- `basic` 两组各有 32 个测试点的 START/END 配对；其他组由各自脚本输出自己的标记；
- LoongArch 日志的 `Uname:` 行为 `loongarch64`，RISC-V 为 `riscv64`。

### 5.4 更新证据日志

若要把一次新的官方完整盘复现提交到仓库：

1. 对两份日志去掉 CR：`tr -d '\r'`，不要改动其余程序输出；
2. 覆盖 `docs/contest/evidence/basic-full-rv.txt` 与
   `basic-full-la.txt`；
3. 在 [`docs/contest/evidence/README.md`](evidence/README.md) 记录日期、commit 与压缩盘
   SHA-256（若更换了镜像）；
4. 运行 `just verify`（至少 `p0`）确认文档引用与仓库门禁通过；
5. 不要把 4 GiB 的磁盘镜像或 `.xz` 压缩包提交到仓库。

## 6. 结果判读与已知边界

- 当前赛题驱动会在每个 libc 目录下运行 `basic` 以及 `SHELL_GROUPS` 中的 shell 组：
  `busybox`、`lua`、`libctest`、`libcbench`、`iozone`、`iperf`、`netperf`、
  `cyclictest`、`lmbench`、`ltp`。每个组的可用性取决于磁盘是否提供对应的
  `<group>_testcode.sh`；LTP 排在所有其他组之后并受单组时间预算限制。
- 本地完整盘自测的四组 102/102 是使用官方磁盘、官方 judge 和评测镜像内 QEMU
  10.0.2 得到的自测结果，**不是官方平台记录**。官方平台至少需要一次完整的功能与
  性能测试有效成绩，取得后更新 README 的「官方平台测试记录」。
- 性能相关的已知限制：LoongArch 目前单核（`MAX_SECONDARY_HARTS = 0`，SMP 未实现），
  RISC-V 端口也最多 4 个 secondary hart；这些启动与 basic 结果不能代表决赛 8 核
  RISC-V / 12 核 LoongArch 的 BuildStorm 多核性能。
- RISC-V 官方命令允许额外挂载可选的 `disk.img`（`virtio-mmio-bus.1`）。本树的
  `kernel/src/virtio_mmio.rs` 会按物理地址升序探测 `virtio-mmio` 区域，优先选择
  bus.0 的测试盘；如果改动这块逻辑，请运行对应单元测试。
- QEMU 版本差异：10.0.2 与 10.2.x 进入 LoongArch `-kernel` ELF 的地址相同，
  9.2.1 也通过验证；若更换 QEMU 版本后启动失败，先确认入口地址与 `docs/rfcs/0027-bring-up-a-loongarch64-machine.md`
  记录的机制是否一致。

## 7. 清理

```sh
rm -f /tmp/sdcard-rv.img /tmp/sdcard-la.img /tmp/basic-full-*.log /tmp/basic-full-*.clean.txt
```

保留 `docs/contest/evidence/` 下的文本证据即可；压缩盘和临时日志不需要进入版本库。
