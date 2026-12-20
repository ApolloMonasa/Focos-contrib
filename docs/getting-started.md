# FocOS 快速上手与复现指南

本页集中记录 FocOS 的编译环境准备、QEMU 与 VisionFive2 构建验证、2025 官方测例运行及块缓存实验复现命令。项目整体设计与成果概览见 [README.md](../README.md)。

## 1. 环境准备

需要 Linux、Git、rustup、make、sed、Python 3.11 或更新版本、QEMU RISC-V 和 e2fsprogs（用 `mke2fs` 创建临时测试盘）。开发机测试还需要本机 C 链接工具（`cc`）。`make vf2-smoke` 还需 dosfstools 提供的 `mkfs.fat` 创建临时 FAT32 测试卷。Ubuntu / Debian 安装示例：

```sh
sudo apt update
sudo apt install -y git build-essential binutils sed python3 qemu-system-misc e2fsprogs dosfstools
```

按 [rustup 官方说明](https://www.rust-lang.org/tools/install) 安装 Rust 管理器。仓库的 `rust-toolchain.toml` 固定工具链；首次运行会自动下载。Fedora 使用对应系统包；WSL2 可用于 QEMU 开发，板卡连接需另配。

## 2. 构建与日常回归

首次复现可直接克隆团队仓库。已有工作树时，从仓库根目录运行最后两条命令即可。

```sh
git clone https://github.com/MindScrath/Focos.git
cd Focos
make check
make vf2-smoke
```

`make check` 会依次执行格式检查、Clippy、Rust/Python 单元测试、RISC-V 裸机编译和 QEMU 实测。终端分别报告 `BOOT-001`（128M/1G 启动）、`IO-001`（虚拟块设备读写落盘）及 `CORE-001`（用户进程）。完整命令和串口在 `target/evidence/`。

| 命令 | 用途 |
| --- | --- |
| `make build` | 编译 `riscv64gc-unknown-none-elf` release 内核 |
| `make fmt` / `make lint` | 格式检查与 riscv64 / host Clippy（`-D warnings`） |
| `make test` | 运行 Rust 开发机单测与 `scripts/test_*.py` |
| `make smoke` | 在 QEMU `128M`/`1G` 下运行启动冒烟，并验收 VirtIO-MMIO 块设备读写落盘（[scripts/smoke.py](../scripts/smoke.py)） |
| `make process-smoke` | 在临时 Ext4 盘实测中断、进程、管道、ELF、目录改名和共享文件映射。卸载后用 `e2fsck -fn` 检查磁盘，并用 `debugfs` 读回映射写入的字节和用户指定的文件时间。串口见 `target/evidence/process-*.log` |
| `make check` | 一次执行 `fmt`、`lint`、`test`、`smoke` 与 `process-smoke` |
| `make vf2` | 构建 VisionFive2 内核 ELF 和 U-Boot `booti` 裸镜像 `target/vf2/focos-vf2.bin` |
| `make vf2-smoke` | 在双核 QEMU `virt` 验证 VisionFive2 构建的启动、定时抢占、串口交互和临时 FAT32 盘跨重启持久化（[scripts/vf2_smoke.py](../scripts/vf2_smoke.py)） |

`make vf2-smoke` 运行在模拟器中。上板前先用 `make vf2` 生成镜像，按 [VisionFive2 指南](visionfive2.md)核对启动分区、串口接线和专用卷，再进入 U-Boot。

## 3. 运行 2025 官方测例与 Alpine 工具镜像

### 冻结盘与官方判分

按[运行说明](reference/official-test-entry.md#在仓库运行)取得固定版镜像。将示例路径替换为镜像的实际位置，每次运行使用新的输出目录。默认运行 basic，串口原文和结束原因分别保存在 `serial.log` 与 `run.json`。

```sh
make build
python3 scripts/official_test.py --image /path/to/sdcard-rv.img --out target/official/run-001
```

[官方测试入口](../scripts/official_test.py) 支持用 `--suites` 与 `--groups all|<组列表>` 串行运行多组测例。每组结束后，系统自动清理后台进程、共享内存（SHM）、页帧及 `/tmp`、`/dev/shm`。判分方法与早期基线见[官方入口核查记录](reference/official-test-entry.md)和 [M1 原 11 组差距表](reference/m1-gap-report.md)。

已有固定版本的 `sdcard-rv.img` 时，可在 `make build` 后运行 `python3 scripts/process_smoke.py --image /path/to/sdcard-rv.img`。脚本核对镜像 SHA-256，每次 QEMU 启动使用独立的可写快照，退出后丢弃改动。它分别让 musl/glibc 的 BusyBox 执行并核对真实 shell 管道，再显式用 `sh ./run-all.sh` 读取镜像中的 basic 脚本。完整串口见 `target/evidence/basic-process-{musl,glibc}.log`。

要取得 basic、BusyBox、Lua 的逐项成绩，在同一命令后加 `--groups basic busybox lua --judge-dir /path/to/autotest-for-oskernel/kernel/judge`。BusyBox 和 Lua 运行原盘的 `*_testcode.sh`。脚本核对判分器 SHA-256，将六份 JSON 写入 `target/evidence/<组名>-<libc>-judge.json`，同时显示完整通过的用例数和断言数。管道回归核对 `while read` 依次输出 `one`、`two`。Lua 另行检查原版 `file_io.lua` 的返回值，写文件后关闭并重新打开，比对读回的字节。两份串口保存在 `target/evidence/lua-io-{musl,glibc}.log`。[固定版官方判分器](https://github.com/oscomp/autotest-for-oskernel/tree/d1bb3a3c4b27274e196a2648518525c1a304e339/kernel/judge)

`pre-20250615` 比赛盘内，两份 `basic/run-all.sh` 的权限都是 `0644`。原版外层脚本直接 `./run-all.sh` 会因无执行权限收到 `-EACCES`，默认入口在检测到 `0644` 时改用 `busybox sh ./run-all.sh` 读取执行并保留标准组标记（不放宽 `execve` 权限校验）。可用 `debugfs -R 'stat /musl/basic/run-all.sh' sdcard-rv.img` 查看原盘权限。

### Alpine 开发工具

按[工具基线](reference/tools-baseline.md)准备 `../inputs/alpine-tools-rv64.img`，确保 `../work` 可写且允许监听本机 TCP 端口。下面两次串口交互分别检查 Vim 保存重开和 Make 增量构建、清理与重建。

```sh
make build
python3 -B scripts/vim_tcp_probe.py --mode p0
python3 -B scripts/vim_tcp_probe.py --mode p1
```

GCC 正反例与双盘启动参数见[工具基线](reference/tools-baseline.md)。在真板上用 p6 复验时，按[现场操作流](demo-and-defense.md#2-现场操作流)撤销写授权，再核对断电前留下的文件和程序。

## 4. 复现块缓存实验与重绘图表

先用 QEMU 快跑一轮，观察顺序读从 16 块到 17 块时的控制器提交次数。下面第二条命令另用新目录按默认 7 轮采集，重复实验时请更换目录名。

```sh
python3 -B scripts/fat32_cache_bench.py --out-dir /tmp/focos-quick --rounds 1 --curve-rounds 1 --capacity-curve 0,16,17,512
python3 -B scripts/fat32_cache_bench.py --out-dir /tmp/focos-seven
python3 -B scripts/plot_fat32_cache.py --input /tmp/focos-seven/results.json --out-dir /tmp/focos-seven/figures
```

如果只想核对归档图表，可以跳过采集，直接读取两平台的原始数据。真板 p5 的卷布局、两次 U-Boot 启动和串口导入命令见[性能实验](benchmarks.md)。

```sh
python3 -B scripts/plot_fat32_cache.py --input docs/data/fat32-cache-visionfive2/results.json --out-dir /tmp/focos-figures
python3 -B scripts/plot_fat32_cache.py --input docs/data/fat32-cache-qemu/results.json --out-dir /tmp/focos-figures
```

## 5. 平台运行配置与常见问题

用户文件描述符和 ELF 加载器共用虚拟文件系统（VFS）。普通文件支持读写、目录枚举、元数据查询、同步和共享映射。默认将内嵌的 `newc` 格式 CPIO 归档解包到内存根卷 `tmpfs`，启动静态 `/sbin/init`。启动时挂载 `/dev`、`/proc`、`/sys`、`/tmp`、`/dev/shm`。也可用 `root=/dev/vda`（QEMU）或 `root=/dev/mmcblk0p6`（VisionFive2）直接挂载 Ext4 磁盘根卷。用户态可用 `mount` 和 `umount2` 挂载、卸载 `/dev/vda2` 或 `/dev/mmcblk0p5` 上的 `vfat`（FAT32）。

### 当前 QEMU 平台运行配置

| 项目 | 实际配置及来源 |
| --- | --- |
| 工具链与目标 | [rust-toolchain.toml](../rust-toolchain.toml)：Rust 1.99.0，`riscv64gc-unknown-none-elf` |
| 板型与加载布局 | `qemu_riscv64`；[linker.ld](../kernel/src/platform/qemu_riscv64/linker.ld)，加载地址 `0x80200000` |
| 机器与内存 | `-machine virt -smp 1`；通过 `fdt` 从 DTB 动态读取 RAM，默认同时验证 `-m 128M` 与 `-m 1G` |
| 固件与控制台 | `-bios default -nographic -no-reboot`，接管 UART 后轮询收发，初始化失败时回退到 SBI 控制台 |
| 内存底座 | 32 MiB `buddy_system_allocator` 静态内核堆 + O(1) 页帧分配器 + Sv39 页表（2 MiB 大页恒等映射 RAM，高地址映射 MMIO） |

### 常见问题

| 遇到问题 | 先检查 |
| --- | --- |
| 找不到 QEMU | `qemu-system-riscv64 --version` |
| Rust 下载失败 | 网络与 rustup 安装 |
| 格式不对 | `cargo fmt --all` 后查看 diff |
| Clippy 报错 | 按 `make lint` 输出修复后复跑 |
| 开发机测试找不到链接器 | 运行 `cc --version`，缺失时安装 `build-essential` |
| 启动超时 | 查看 `target/evidence/boot-qemu-rv-*.log` 中的完整命令与串口输出 |

## 6. 团队分支与 PR 提交流程

以下示例从个人 fork 开始。已有团队仓库副本时，可在单独目录操作，避免与现有工作树重名。

在 [团队仓库](https://github.com/MindScrath/Focos) 点击 Fork，再将下方用户名和 fork 名改成自己的：

```sh
git clone https://github.com/YOUR_GITHUB_LOGIN/Focos.git
cd Focos
git remote add upstream https://github.com/MindScrath/Focos.git
git fetch upstream
git switch -c feat/5-trap-syscall upstream/main
make check
```

`origin` 是个人 fork，`upstream` 是团队仓库。分支名中的编号换成认领的 Issue 编号。

1. 从 [任务导航](backlog.md) 或 [Milestones](https://github.com/MindScrath/Focos/milestones) 认领一个 Issue。
2. 直接实现功能与必要验证（以真实 QEMU 测例/冒烟为主，纯算法保留轻量单测），无需先开纯 SPEC PR。
3. 运行 `make check` 及对应功能实测，提交并推送到个人 fork：

```sh
git commit -m "feat: implement riscv64 trap and timer entry"
git push -u origin HEAD
```

PR 目标选 `MindScrath/Focos:main`，按模板写清改动、实测命令与限制；完整协作说明见 [协作流程](collaboration.md)。
