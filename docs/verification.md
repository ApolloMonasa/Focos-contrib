# 怎样证明功能可用

**2025 原 11 组与比赛 LTP 尚未全套通过。** 完整逐组结果与未达标边界汇总见[设计实现总报告](design-report.md#3-region-001-验收总表)。对照 [M1 实测差距表](reference/m1-gap-report.md)和 [12 组官方判分器核查](reference/official-test-entry.md)（`d1bb3a3c`）时，请分别查看原盘输出、判分结果和诊断记录。

| 验证环境 | 已核对的行为 | 仍需区分的结果 |
| --- | --- | --- |
| QEMU 原 11 组 | 双 libc 串行运行并清理组间资源，basic 各 32/32 | glibc 的 libctest 179/217，剩 38 项，lmbench 未完成全组复验。BusyBox 判分与 UnixBench 补文件结果单列 |
| QEMU [LTP 扫描](reference/issue23-ltp.md) | 5,660 个文件中，musl 901/2,820、glibc 933/2,840 返回 0 | 两套均有非零退出与超时，不能按文件退出码计算官方通过率 |
| QEMU 与参考 Linux | 同一静态 ELF 五组差分 251/251 一致，另用 [Alpine 工具](reference/tools-baseline.md)验证编辑、编译和增量构建 | 默认回归不启动参考 Linux，差分只覆盖指定契约 |
| VisionFive2 [冷启动](evidence/BOARD-001-20261218.txt)与[物理 SD](evidence/IO-FS-001-20261218.txt) | UART 回显、时钟抢占、拒绝裸写、FAT32 p5 断电读回、[7 轮缓存对照](benchmarks.md)与 [64 MiB HNSW 同预算加速](evidence/HNSW-001-20261222.txt) | p3 为 FAT16，挂载返回 `EINVAL` |
| VisionFive2 [工具卷](evidence/TOOLS-001-20261220.txt) | p6 完成 Vim、GCC、Make 实测，断电后只读启动并执行原产物 | 无 RTC 初值时热复位可能触发时间戳超前告警，真板未跑完整 12 组 |

复跑时从[上手指南](getting-started.md)或[真板指南](visionfive2.md)选择环境。网络结果见[回环测试](reference/tcp-loopback.md)，差分契约和未支持的调用语义见 [CORE-001](../specs/CORE-001.md)。

## 本次选哪套

区域赛主线为 `pre-2025` 的全部测试（原 11 组及比赛 LTP），RISC-V 的 musl/glibc 都纳入。`pre-2024` 32 个 basic 程序只用于早期定位，不再是区域赛交付上限。

| 内容 | 入口 |
| --- | --- |
| 交付范围与平台 | [REGION-001](../specs/REGION-001.md) |
| 测试组与来源参考 | [regional-plan.json](../tests/regional-plan.json) |
| 历史分支固定提交 | [sources.lock.json](../tests/sources.lock.json) |
| 起步用 basic 清单 | [catalog.json](../tests/catalog.json) |
| 版本选择、工具来源和已知坑 | [测例审计](reference/test-audit.md) |

## 接入顺序

1. **核实官方流程。** 对照比赛版本确认测试源码、镜像、脚本、运行环境及官方判分方式，BusyBox 版本差异已由 [#48](https://github.com/MindScrath/Focos/issues/48) 核实。
2. **提供运行入口。** 在仓库根目录执行 `python3 scripts/official_test.py --image /绝对路径/sdcard-rv.img --out target/official/run-001`（默认运行 `basic`，可加 `--groups all` 或指定组名串行执行多组并自动执行内核组间清理），选择新的输出目录。串口原文见 `serial.log`，运行条件及结束原因见 `run.json`。依赖、12 组官方判分器核对与镜像下载见[运行说明](reference/official-test-entry.md#在仓库运行)。
3. **验证内核兼容。** 在 FocOS 上运行规定范围的原版测试，musl/glibc 分开记录。沿用对应版本的官方判分工具；没有工具时按官方标准核对，不自行生成通过率。参考 Linux 仅用于检查环境和运行方式。
4. **验证开发工具。** 使用 2025 原版 vim/gcc 和已锁定来源的 make（镜像清点与基线见[工具基线](reference/tools-baseline.md)），依次完成编辑、构建和执行，再检查磁盘上的文件。版本输出只能证明程序可以加载。

全部纳入的比赛测试通过才完成区域赛测试目标；脚本结束或退出 0 不代表全套通过。旧分母、槽位、PROFILE/CRITERIA 和自研判分要求已停用，见 [TEST-001](../specs/TEST-001.md)。

## 每次留下什么

保存内核版本、测试与工具版本、镜像身份、环境、完整命令、原始输出和进程退出情况。若运行官方判分工具，同时保存其版本、命令与原始报告；不修改输出来适配旧解析器，不用后来的成功覆盖失败记录。

QEMU、VF2、LoongArch 分开报告；原版 Ext4 镜像与适配镜像分开报告。改 argv、打包或脚本须留补丁，不能改被测语义。写入和工具构建同时核对文件内容与新产物。

在官方测例覆盖范围之外，专项测试还检查无效指针、内存耗尽（OOM）、异常隔离、簇链环、跨簇写、失败同步及资源释放。官方测试只证明它实际覆盖的行为。

<details>
<summary>历史版本与定向复测记录（按模块查找提交）</summary>

下表保留旧版验证记录中的提交标识。需要复核某次行为时，可按模块找到版本，结合 [AI 辅助与人工复核记录](ai-usage.md) 查阅对应改动。

| 验证路径 | 相关提交 |
| --- | --- |
| 网络基线、TCP 回环、并行 UDP | `aa2f94c`、`ca6c626`、`4b0e2cc` |
| LTP 入口、进程凭据、文件属主 | `0cc2ea1`、`42dd032`、`62c275f` |
| 日志、调度、匿名缺页、锁页与限额 | `2d502a7`、`d7d729e`、`0b757f5`、`568b8b7` |
| 挂载视图、目录描述符、凭据与 DAC | `7a86aff`、`96be896`、`b6cc4e4` |
| 信号、字符设备、事件等待、System V IPC | `5a2085b`、`c1fe8d9`、`c9bcbde`、`a0e3ae2` |
| 回环设备、进程映射、堆扩容、文件身份 | `0b4c8a4`、`3cbabad`、`5792dd6`、`6ff9744` |
| QEMU 双盘、串口行规程、Vim 与 Make 自动化 | `651d188`、`64b5d5d`、`51032d6` |
| 公共缓存、真板启动、SD 驱动、工具卷、HNSW 加速 | `e86fd20`、`c740d5d`、`242f058`、`bfe42e8`、`e73de54` |

QEMU 1G 由静态 `/sbin/init` 与 `/sbin/runner` 在用户态装配 `MountNamespace`，内核不依赖比赛路径。原盘 `libctest_testcode.sh` 未改动，glibc 静态与动态 `socket` 均已通过，剩余差异包括测例预期、区域设置和 `libgcc_s.so.1` 缺失。`iperf` 覆盖 `-P 5` 并行 TCP/UDP 与反向传输。终端验收先检查 BusyBox 的 `tty`、`stty -a`、`vi` 和串口逐键输入，再用 [Vim 探针](../scripts/vim_tcp_probe.py)检查成批输入与终端恢复。

五组契约分别由 [syslog](../scripts/syslog_diff_smoke.py)、[sched](../scripts/sched_diff_smoke.py)、[mountns](../scripts/mountns_diff_smoke.py)、[creds/DAC](../scripts/creds_dac_diff_smoke.py) 和 [mlock/RLIMIT](../scripts/mlock_rlimit_diff_smoke.py) 驱动。双平台缓存采集入口见 [fat32_cache_bench.py](../scripts/fat32_cache_bench.py)。

早期 `main` 在 `a04350a` 扫描 5,660 项，按当时的 PASS / TCONF 标签，musl 为 807 / 441，glibc 为 829 / 432，记录的真实内核 panic 为 0。下面的定向结果按每套 libc 分列时数值相同，增量合计两套，不能累加到全盘成绩中。

| 版本 | 定向范围 | 每套结果及变化 |
| --- | --- | --- |
| `65d68c7`、`a04350a` | 核心目标集 | 40/44 PASS，`clone303` 预期 TCONF |
| `ecbfb34` | 信号、能力与边界 | 9/9 PASS，合计 +18 |
| `d5ac2b9` | pidfd、pagemap、MAP_GROWSDOWN | 10/10 PASS，合计 +20 |
| `2e8adff` | 命名空间 | 12/13 PASS，合计 +24 |
| `07c3a02` | 解除 `/tmp` 8 MiB 堆上限 | `tst_device` 6 项从 ENOSPC 转为预期 TCONF |
| `9ead85f` | 设置 `KCONFIG_PATH` 后复测 userns | 4/6 PASS（02、03、05、07），合计 +8 |
| `ff8bcbf` | inotify | 9/14 PASS，合计 +18 |
| `85707a6` | cgroup v2 记账与 `tst_cgroup` 自动挂载建组 | 114 项 Rust 单测及 QEMU `check_cgroupfs` 通过 |
| `67e92c2` | chroot01..04 | 4/4 PASS，合计 +8 |
| `d79983b` | pidns | 7/15 PASS，合计 +14 |

`9caf814` 接入 `setns`、POSIX `mqueue`、管道 `O_ASYNC`，补充控制组终止、单核 cpuset 与观察根回收。定向复测覆盖 `proc01`、`cgroup_core01..03`、`setns01..02`、`pidns13·30·31` 和 `mq_*`，两套各 14/14 返回 0，当时 115 项 Rust 和 91 项 Python 单测通过。[全量复测](../scripts/ltp_scan.py)按文件退出码记录，返回 0 / 32 的文件数分别为 musl 901 / 513、glibc 933 / 509，其他内核 panic 为 0。

</details>
