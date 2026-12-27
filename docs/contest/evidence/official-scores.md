# 官方平台评分记录（2026-12-21）

来源：赛事评测平台 course.educg.net，赛题「2026年OS中西部与华南区域赛-内核实现赛道」。

- 仓库：OSKernel2026-Ciallo（队名：落码成花；内核：protofire）
- 本文件记录 2026-12-21 的两次完整评测：02:07 一轮与 17:42 一轮
- 原始结果页导出与两份串口日志由用户提供，仓库外留存
- 截至 2026-12-27，仓库内记录的最近一次完整平台评测仍为 2026-12-21 17:42；之后的内核改动尚无新的完整平台成绩记录

## 两轮结果

| 轮次 | 评测时间 | 平台总分 | 分组明细和 | 差值 | 备注 |
|---|---|---:|---:|---:|---|
| 第一轮 | 02:07:20 ~ 03:06:51 | 1422.701765238163 | 2187.0880754984 | 764.386310260237 | `basic` 出现回退 |
| 第二轮 | 17:42:13 ~ 18:20:40 | **1532.0462736798436** | 2296.4325839400803 | 764.386310260237 | 当前最新，含两处内核修复 |

两轮的差值完全相同，且 ltp 明细都是 914；2026-12-18 那轮 ltp 为 0，平台总分
408.0 与分组和 408.0 相等。结合排行榜数据，结果页总分就是排行榜的 `rank`
列：第二轮为 1532.0463。平台没有公开把 ltp 明细折算进 `rank` 的公式，这里只
记录可复核的事实，不把差值写成固定扣分规则。

排行榜页面显示 156 支参赛队，当前有分数的 93 条记录中本队列第 **70** 名；
该行 `rank` 为 1532.0463，最后提交时间为 2026-12-21 16:34:45，晚于
`435b0fc6`（11:57）和 `f3145d15`（12:56），因此两处修复都包含在本轮镜像中。

## 第二轮得分详情（2026-12-21 17:42）

| 测试点 | glibc-la | glibc-rv | musl-la | musl-rv | 总分 |
|---:|---:|---:|---:|---:|---:|
| basic | 102 | 102 | 102 | 0 | 306 |
| busybox | 54 | 54 | 54 | 54 | 216 |
| cyclictest | 5.015766453494707 | 4.49483263961419 | 0.0 | 4.400644468313641 | 13.911243561422538 |
| iozone | 20.0 | 20.0 | 20.0 | 20.0 | 80.0 |
| iperf | 6.0 | 6.0 | 6.0 | 6.0 | 24.0 |
| libcbench | 30.464016710156983 | 28.461885127556403 | 28.955977823096624 | 27.0 | 114.88187966081 |
| libctest | - | - | 215 | 215 | 430 |
| lmbench | 35.97491953201012 | 38.264781787303605 | 27.959264828421503 | 37.26078343155619 | 139.4597495792914 |
| ltp | 224 | 225 | 232 | 233 | 914 |
| lua | 9 | 9 | 9 | 9 | 36 |
| netperf | 5.778110219503143 | 5.782197933978685 | 5.166666666666666 | 5.45273631840796 | 22.179711138556456 |
| 四列相加 | 492.23281291516497 | 493.00369748845293 | 700.0819093181848 | 611.1141642182778 | 2296.4325839400803 |

> libctest 的 glibc 两列显示 `-`（该组没有 glibc 版本），不是 0 分。

## 本轮变化：+109.34450844168055

| 来源 | 第一轮 | 第二轮 | 变化 |
|---|---:|---:|---:|
| basic-glibc LoongArch `test_clone` | 0/4 | 4/4 | +4 |
| basic-musl LoongArch | 0/102 | 102/102 | +102 |
| basic-musl RISC-V | 0/102 | 0/102 | 0 |
| lmbench | 135.45316581365375 | 139.4597495792914 | +4.006583765637657 |
| cyclictest | 14.009730098898745 | 13.911243561422538 | -0.0984865374762070 |
| libcbench | 114.93255753327492 | 114.88187966081 | -0.0506778724649166 |
| netperf | 22.69262205257256 | 22.179711138556456 | -0.5129109140161034 |

约 106 分来自 basic 组的两处确定性修复，约 4 分来自 lmbench 的逐项波动；
cyclictest、libcbench、netperf 的合计 -0.66 属于性能类噪声。busybox、iozone、
iperf、libctest、ltp、lua 与 basic-glibc RV 均无变化。

`test_clone` 的修复见 `f3145d15`：LoongArch contest libc 在 bare `SIGCHLD` 的
clone 调用里留下 `ctid=1`，但 flags 没有请求该指针；分类器原先把非零指针判为
thread 并返回 `ENOSYS`。真盘复核显示 LA 与 RV 的 `test_clone` 均为 4/4。

`basic-musl` LoongArch 的恢复与动态解释器搜索、`st_ino` 符号有关，见
`435b0fc6`。本轮 RISC-V 的 `basic-musl` 仍为 0，但原因与内核修复无关：
RV 串口日志在启动扫描时打印 `listed 12 test script(s); 21 group(s) will run`，
整个启动过程没有 `basic-musl: ... queued` 行，也没有该组的 START/END 标记；
对比 LA 日志打印 24 个脚本、22 个组，并正常排队 `basic-musl`。也就是说本轮
平台 RV 盘没有向内核提供 musl 目录下的 basic 测试脚本，内核无法运行一个
不在盘上的组。本地同名评测盘有该脚本，所以本地自测会高于平台这一列。

## 第一轮明细（2026-12-21 02:07）

第一轮 basic-glibc 为 RV 102/102、LA 98/102，唯一失分点是 LoongArch
`test_clone`；basic-musl 两组均为 0/102。其余分组与第二轮相同项基本一致：

- **busybox**：glibc/musl × rv/la 四组各 54/54，唯一 0 分项是 `busybox kill 10`。
- **lua**：四组各 9/9，9 个 Lua 脚本全部通过。
- **libctest**：musl rv/la 各 215；未通过 `clocale_mbfuncs`、`crypt`，static
  组另有 `pleval`。
- **ltp**：glibc rv 225、glibc la 224、musl rv 233、musl la 232。
- **iozone / iperf**：每组分别 20 与 6，均拿到每项的 1 分基线。
- **cyclictest**：glibc la 5.0519、glibc rv 4.4880、musl la 0.0、musl rv
  4.4698；musl-la 四个用例全 0。
- **libcbench / lmbench / netperf**：性能类逐用例值见仓库外的第一轮结果导出。

## 构建与运行证据

`构建与运行日志提取.md` 记录了本轮平台侧的流程：先编译 riscv64 与
loongarch64 两个 `bootloader`，分别拷贝为 `kernel-rv` / `kernel-la`，再用
`sdcard-rv.img` / `sdcard-la.img` 启动 QEMU。关键参数：

```bash
qemu-system-riscv64 -machine virt -kernel kernel-rv -m 1G -nographic -smp 1 -bios default \
  -drive file=sdcard-rv.img,if=none,format=raw,id=x0 \
  -device virtio-blk-device,drive=x0,bus=virtio-mmio-bus.0 -no-reboot \
  -device virtio-net-device,netdev=net -netdev user,id=net \
  -icount shift=3,align=off,sleep=off -rtc base=utc,clock=vm
qemu-system-loongarch64 -kernel kernel-la -m 1G -nographic -smp 1 \
  -drive file=sdcard-la.img,if=none,format=raw,id=x0 \
  -device virtio-blk-pci,drive=x0 -no-reboot \
  -device virtio-net-pci,netdev=net0 -netdev user,id=net0 \
  -icount shift=3,align=off,sleep=off -rtc base=utc,clock=vm
```

用户提供的 `LoongArch输出.txt` 有 22 组 START/END、498 个测试点标记；
`Riscv输出.txt` 有 21 组、466 个测试点标记，差值正是缺失的
`basic-musl` 32 项。LA 日志的 `test_clone` 段出现 `Child says successfully!`
与 `pid:4`（glibc）/`pid:45`（musl）；RV 日志的 glibc 段出现同样三行。
