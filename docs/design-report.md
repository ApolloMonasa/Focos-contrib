# FocOS 华东区域赛设计实现与验收报告

FocOS 是面向 RISC-V 真板与存储缓存研究的 Rust `no_std` 内核，不依赖宿主标准库。本文沿启动、用户程序和磁盘读写说明实现，逐项对照 [REGION-001](../specs/REGION-001.md) 列出实测与缺口。

## 1. 设计思路与分层演进

开发初期，我们选择“启动内核、装入用户程序、写入文件并重新读回”作为贯穿各层的验证路径。迁移到 VisionFive2 后，用户程序仍执行相同的操作，验收则进一步追踪到控制器提交和断电后的文件内容。这样既能检查公共内核是否真正复用，也能把固件、设备与文件系统的问题分开定位。

| 阶段 | 做了什么 | 可核对的结果 |
| --- | --- | --- |
| M0 | [PR #69](https://github.com/MindScrath/Focos/pull/69) 精简底座（+1,040 / -8,761 行）。从设备树二进制（DTB）读取内存，常数时间分配页帧，简化 Sv39 三级页表 | 全局堆当时为 16 MiB，[PR #123](https://github.com/MindScrath/Focos/pull/123) 扩到当前 32 MiB |
| M1 | 接通最小用户态、Ext4 和 FAT32 | 双套 basic 各 32/32，建立[12 组差距表](reference/m1-gap-report.md) |
| M2 | 补动态链接、线程、信号、命名空间、控制组 cgroup v2、进程间通信（IPC）与回环网络 | QEMU 跑通 vim、gcc、make，扫描冻结版 Linux 测试项目（LTP）5,660 个文件 |
| M3 | 8 GiB VisionFive2 冷启动，自研无外部依赖的 DwMshc SD 驱动 | FAT32 断电读回，7 轮 AB/BA 和 9 点 × 7 轮缓存实验。物理 SD 上运行三种工具，断电后只读复验 |
| M4 | 双开源许可证、评审设计文档与教学答辩材料；零 `unsafe` 三层 HNSW 存储加速（[PR #166](https://github.com/MindScrath/Focos/pull/166)） | VisionFive2 物理 SD 64 MiB 落盘 HNSW 消除 129-FAT 抖动悬崖（18.42x），同预算 `<= 278.5 KiB` 单查询 p50 提速 5.27x |

两台机器都使用 RISC-V 处理器，差异主要集中在固件交接、物理内存布局和设备访问方式。为将这些差异限制在平台实现内部，我们在[架构约定](architecture.md)中明确了四层职责。

- `arch` 管理 CPU 特权级、页表、陷入上下文和应用二进制接口（ABI）。
- `platform` 接收固件启动参数，解析 DTB、扣除保留区，按机器资源装配设备。
- `drivers` 操作控制器寄存器，报告每次传输的完成或错误。
- 硬件抽象层 `hal` 提供统一接口。公共内核 `mm`、`sched`、`process`、`block`、`fs`、`net` 分别处理内存、调度、进程、块请求、文件和网络。

从 `qemu_riscv64` 迁移到 `visionfive2` 时，两端沿用相同的 RISC-V 陷入路径。存储控制器虽然不同，但 `VirtIOBlock` 和 `DwMshc` 共用 `BlockDevice` 接口和 `BlockCache`。仓库内 [block](../kernel/src/block/) 和 [fs](../kernel/src/fs/) 保持 **0 unsafe、0 `#[cfg(target_arch)]`**，范围不含驱动和第三方库。跨架构复用仍是设计目标，LoongArch 移植尚未实现。

<p align="center"><img src="./figures/architecture.svg" alt="FocOS 系统分层架构" width="860"></p>

## 2. 核心模块设计与实现

### 2.1 双平台启动、DMA32 内存交接与真板驱动

QEMU `virt` 由固件交接内核。VisionFive2 的 U-Boot `booti` 读取 64 字节 Linux RISC-V `Image` 头，按 `0x4000_0000 + 0x4020_0000 = 0x8020_0000` 搬到链接地址。多个硬件线程（hart）用 `.data` 中的原子变量争用启动权，仅胜者清零并初始化公共状态。

固件可能通过多种方式描述同一片保留内存。板级层先对就地 DTB、`memreserve` 和 `/reserved-memory` 所占区间取并集，再从 RAM 中扣除，避免将固件仍在使用的页交给分配器。为适配 32 位设备寻址，VisionFive2 用 `DMA32_RAM_LIMIT = 0x1_0000_0000` 裁剪可分配帧，取最大空闲段。Sv39 仍恒等映射 DTB 声明的全部 RAM。8 GiB 板的这份固件只描述了 4 GiB，分配器还需扣掉低端已占用空间和保留区。

- [Uart16550](../kernel/src/drivers/uart16550.rs) 接管 `snps,dw-apb-uart@0x1000_0000`，按 `reg-shift=2`、`reg-io-width=4` 访问。屏蔽设备中断，轮询收发。`console_write_raw_bytes` 透传字节，关机等待发送器空闲位 `TEMT`，避免截断末行。
- [DwMshc](../kernel/src/drivers/dw_mshc.rs) 驱动 `snps,dw-mshc@0x1602_0000`，用 CPU 轮询搬运 SDHC 数据（PIO）。关闭直接内存访问（DMA），`INTMASK=0`，`driver_buffer_bytes=0`。支持 `CMD18`（`SEND_AUTO_STOP`，最多 128 扇区）连续多块读；单块写 `CMD24` 后等 `DAT0` 释放。`flush` 检查 `DATA_BUSY` 和 `CMD13` 卡状态，向上返回失败。
- [分区探测](../kernel/src/block/sparse.rs) 用安全 Rust 解析 GPT/MBR。解析 GPT 时先校验主头和主表的 CRC32，并为备份表和备份头留出空间。若发现备份头签名，还会校验其 CRC32 与表项布局。随后对整表分区成对检查，出现越界或重叠就禁止写入。整盘和 `p1..p4` 永只读。只有显式指定 `focos.sd-rw-part=N` 且 `N >= 5` 才能放行专用分区。`protect_root_device` 保护 `root=/dev/*` 对应的裸设备、同区间别名和父子切片，防止绕过根文件系统直接写盘。

### 2.2 内存管理与物理页帧后端 TmpFs

[32 MiB 静态堆](../kernel/src/mm/heap.rs)由 `buddy_system_allocator` 管理。物理页帧分配为 O(1)，内核 Sv39 映射置 `PTEFlags::G` 并用 2 MiB 大页恒等映射 RAM，用户地址空间启用硬件 `ASID` 与单页定向 TLB 刷新，页表维护 O(1) 常驻用户叶项计数。

装载器按段解析 ELF 可执行文件：对齐整页按需登记到 `FileMappings` 并在命中干净文件页缓存时直接建立只读/CoW 页表项，首次缺页按 `64 KiB`（16 页）窗口簇预读并批量预填相邻 PTE；遇到 `DT_TEXTREL` 时在重定位阶段切换写和执行权限，保证页面不会同时可写可执行（W^X）。

地址空间同时支持共享和私有文件映射。为降低创建子进程时的复制开销，`fork` 让父子进程先共享私有页，直到一方写入时才复制（CoW）。私有匿名 `mmap` 用 `BTreeMap<VirtPageNum, Page>` 稀疏索引已分配页，访问尚未驻留的地址时才通过缺页路径分配物理帧。用户栈按需扩展，私有匿名 `MAP_GROWSDOWN` 遵守 256 页 `stack_guard_gap` 保护间隔。

`mremap` 缩区和 `madvise(MADV_DONTNEED)` 可释放物理帧，`MADV_WILLNEED` 提前准备页面。`mincore` 和 `/proc/<pid>/pagemap` 可查驻留状态。`mlock*` 按虚拟内存区域（VMA）记账，`VmLck` 实时反映锁页量。强制执行十项 `RLIMIT_*` 限制，涵盖 `STACK/NOFILE/RTPRIO/NICE/MEMLOCK/AS/DATA/FSIZE/NPROC/CPU`。堆余量检查和调度队列 `try_reserve` 让分配失败可返回错误，修复了 LTP 压力下已定位的内存耗尽崩溃。

[TmpFs](../kernel/src/fs/vfs/tmpfs.rs) 经 `TmpPageStore` 调用 [PhysicalTmpPageStore](../kernel/src/mm/frame.rs)，文件内容使用物理帧。默认全局上限为 RAM 的 50%，预留 2 MiB 物理帧和 512 KiB 堆余量。挂载与重挂载用 `size=` 或 `nr_blocks=` 调整配额，退出核对页帧归还。

### 2.3 陷入、调度、隔离与运行时

**抢占与排队**　时钟中断决定内核何时有机会重新调度，队列规则则决定下一个运行的任务。处理器进入监管态（S 态）时，陷入入口保存整数、浮点寄存器和线程指针。`mask_unhandled_irq` 屏蔽固件遗留的软件中断 `SSIP`。单核实时策略 `SCHED_FIFO`、`SCHED_RR` 优先级为 `1..=99`。同级 FIFO 不按时间片轮转，RR 每 10 ms 轮转。运行任务主动降级按 POSIX.1-2008 进入新同级队首。普通 `SCHED_NORMAL` 和 `SCHED_BATCH` 按 40 级 nice 权重做赤字轮转，按权重补充可用时间。

**组间隔离**　为避免上一组遗留的挂载和后台进程干扰后续测例，静态 `#![no_std]` 的 `/sbin/init` 和 `/sbin/runner` 在用户态组织测试，内核不硬编码比赛路径。每组子进程用 `CLONE_NEWNS` 创建独立挂载视图，`MS_BIND` 绑定目录与单文件。组间强制清理残留后台任务，回收挂载并核对页帧差额为零。

**权限与资源**　进程可见的对象由命名空间决定，能够执行的操作还要经过凭据和权限检查。六类命名空间分别隔离挂载（mnt）、主机名（uts）、IPC、网络（net）、进程号（pid）和用户（user）。后两者各支持 32 层树。`zap_pid_ns` 在空间首进程退出时清理任务。`uid_map/gid_map/setgroups` 管理身份映射，`has_init_cap` 与 `ns_capable` 区分初始空间和分层能力。`/proc/*/ns/*` 提供实例句柄，`setns(268)` 支持切换其中五类。`chroot(51)` 限制进程可见根，识别覆盖挂载并拒绝受限进程创建用户空间，防范 CVE-2013-1959。

`CgroupFs` 实现 cgroup v2 的 `pids`、`memory`、`cpu` 和单核 `cpuset` 控制器，支持 `cgroup.kill` 终止子树及 `CLONE_NEWCGROUP` 观察根快照回收。进程凭据含补充组，`execve` 按 SUID/SGID 位和挂载限制转换身份。虚拟文件系统（VFS）统一执行自主访问控制（DAC）、粘滞目录和 `protected_regular=1` 检查。

**通信与终端**　线程通过线程局部存储和 `futex` 同步，信号可按线程投递。System V IPC 提供消息、信号量与共享内存，POSIX `mqueue` 提供优先级消息。管道支持 `pipe2(O_DIRECT)` 包模式、`O_ASYNC` 通知和 `splice/tee/vmsplice`。`eventfd2`、`timerfd_*`、`signalfd4` 将事件、定时器、信号接入文件描述符，`epoll_*` 等待就绪，`InotifyHub` 分发文件变化。

串口输入可能在用户程序计算或同步磁盘传输期间连续到达。`hal` 提供 4 KiB 关中断串口接收软缓冲，在每次陷入与 `DwMshc` 轮询等待中排空 UART 16 B 硬件队列；架构无关的 `TtyConsole` 处理行规程，PID 1 默认注入 `TERM=vt100`，无硬件 RTC 平台在挂载 Ext4 根卷后基于超级块与工作目录文件时间戳自动校准 `CLOCK_REALTIME` 回退纪元，消除 `make` 时间超前告警。`ioctl` 控制 `termios`、窗口尺寸 `winsize` 与前台进程组 `pgrp`。

网络通信的隔离单位是网络命名空间。`smoltcp 0.14.0` 在各网络空间提供 IPv4/IPv6 TCP/UDP 回环。同端口 UDP 按源、目的地址与端口四元组匹配，`SO_REUSEPORT` 以流哈希分流。

### 2.4 统一 VFS、双文件系统与公共块缓存

同一份磁盘数据可以出现在不同任务的目录树中。为了让挂载与卸载只改变相应的视图，`SharedVfsCore` 持有共享后端，`MountNamespace` 保存每个挂载视图。原生 `ProcFs`、`SysFs`、`DevFs` 分别暴露进程、块统计和设备。`/dev/loop0..7` 用文件模拟块设备，`LO_FLAGS_AUTOCLEAR` 先标记待解绑，再随引用释放完成解绑。

`rsext4` 提供可读写 Ext4，承载原版比赛和 Alpine 工具镜像，外层 `Ext4Fs` 维护写时自动失效的目录项缓存（`dcache`）、Inode 元数据缓存（`icache`）与 8 路 `32 KiB` 顺序预读窗口，并通过 `read_blocks`/`write_blocks` 聚合多扇区 I/O。自研 [Fat32Fs](../kernel/src/fs/fat32.rs) 严格检查引导扇区参数块（BPB），支持长短文件名、跨簇读写、簇链分配回收与同步落盘；并可按需开启按 inode 游程编码的连续簇区间缓存（Extent Cache，修改/截断/删除/卸载及冷重置时自动失效），消除大文件的重复 FAT 链遍历。

[BlockCache](../kernel/src/block/cache.rs) 在驱动上方按 512 B 扇区工作。缓存初始化时预分配槽位（`SlotMeta` 固定 24 B），通过链式哈希查找扇区，并用侵入式双向索引维护试用段（Probation）与保护段（Protected，上限 `3/4`），支持默认 `lru`、带 1,024 项幽灵环的 `2q` 及配合 `fadvise64(POSIX_FADV_NOREUSE)` 只读提示的 `slru` 三种策略。容量为零走 B0 直通，固定容量走写穿缓存。读成功才替换淘汰槽，写穿先提交下层，失败则失效旧槽并传播错误。`focos.bcache=<N>` 指定初值。`/sys/block/<dev>/{stats,cache_blocks,reset,cache_policy,fat_extents}` 提供控制器统计、在线调容、冷重置、替换策略切换与 FAT32 Extent 开关，并将幽灵环和 Extent 字节一并计入 `total_software_budget_bytes`。

## 3. REGION-001 验收总表

### 3.1 自动化回归与参考 Linux 差分

[Makefile](../Makefile) 的 `make check` 运行 rustfmt、Clippy（`-D warnings`）、137 项宿主 Rust 单测和 103 项 Python 单测。QEMU 验证 128M/1G 启动、VirtIO 落盘，`process_smoke.py` 在 Ext4 卸载后调用 `e2fsck -fn` 和 `debugfs`。另跑 `make vf2-smoke`，用双核 QEMU 检查 VisionFive2 构建的启动仲裁、抢占、串口和临时 FAT32 盘跨实例读回。两条命令均通过。

默认回归只在 FocOS 上执行契约程序。为核对相同输入在参考系统中的行为，历史差分运行时另给各脚本传入 `--linux-kernel`，每组将同一个静态 ELF 分别交给 FocOS 和 RISC-V Linux `6.18.63-0-lts`。参考 Image SHA-256 为 `7745b858c72bbd6e1b368e6057f5ec166319da6319ccf2cd0f40e8b609b6e638`。对两端输出逐项比较后，五组 **251/251，零差异**。本次文档整理未重跑参考 Linux。

| 契约 | syslog 日志 | sched 调度 | mountns 挂载 | creds/DAC 凭据与权限 | mlock/RLIMIT 锁页与限额 |
| --- | --- | --- | --- | --- | --- |
| 一致项 | 37/37 | 57/57 | 39/39 | 64/64 | 54/54 |

复跑条件见 [CORE-001](../specs/CORE-001.md)。差分覆盖指定行为，仍需审阅内核路径和失败分支。

### 3.2 QEMU RISC-V 冻结盘的 12 组结果

下表汇总[历次验证](verification.md)的结果，本次文档整理未重跑整盘。`pre-20250615/sdcard-rv.img` 的 SHA-256 为 `95973543db6b84a9a5e70f30da466ce292867aff5b689fb14c88dc9406e378b8`。按[官方入口核查](reference/official-test-entry.md)区分 `autotest-for-oskernel@d1bb3a3c` 判分、脚本输出与诊断探针。musl、glibc 为两套 C 运行库。

| 组 | musl | glibc | 官方判分口径与差异 |
| --- | --- | --- | --- |
| basic | 32/32 | 32/32 | 各 102/102 断言。内层脚本权限 0644，由 shell 读取 |
| lua | 9/9 | 9/9 | 9 个用例，另查文件重开读回 |
| busybox | 55/55 success | 55/55 success | 原生命令表均成功。判分各 54/55，固定键 `kill 10` 与镜像 `kill $!` 不同 |
| libcbench | 27/27 | 27/27 | 27 项耗时指标 |
| cyclictest | 5/5 | 5/5 | 4 项延迟和 `kill hackbench: success` 回收检查 |
| iozone | 20/20 | 20/20 | 7 组四进程吞吐指标，另跑单进程 |
| iperf | 6/6 | 6/6 | 接收端吞吐，使用回环 |
| netperf | 5/5 | 5/5 | 吞吐与事务率，使用回环 |
| unixbench | 24/27 | 24/27 | 无对应 judge，按正向指标。临时补同源 `sort.src` 及脚本 `+x` 后各 27/27，单列 |
| lmbench | 18 项全通 | 全组复验未完成 | 判分器拆为 36 个指标，18 项运行记录不能折算成 36 项成绩 |
| libctest | **217/217** | **179/217**，零超时 | 未改原脚本。judge 的 220 键多出 `static crypt`、`static pleval`、`dynamic crypt` |
| ltp | 2,820 文件，**901 返回 0 / 513 返回 32** | 2,840 文件，**933 返回 0 / 509 返回 32** | 判分器解析用例、摘要和失败标记。文件退出码仅用于定位 |

[ltp_scan.py](../scripts/ltp_scan.py) 扫描 5,660 个文件，含辅助程序。按 musl/glibc 顺序，其他非零为 1,260/1,250，126 或 127 为 76/76，超时 58/56。无唤醒源 3/6、init 非零退出 9/10 会打印 `FOCOS_PANIC`，另计的其他内核 panic 为 0。PR #154 定向集两套各 14/14 返回 0，未覆盖全量结果。见 [LTP 回归记录](reference/issue23-ltp.md)。

### 3.3 两个环境中的 vim、gcc、make

使用 `on-site-final-2025-rv64-fs` 的 Alpine Ext4 镜像，解压 SHA-256 为 `d547220caf7b3ce4c1d67560bbed66f4ee491d10718d1ea3e55741019aef5eb4`。QEMU 双盘运行 GCC 正反例。[TCP 串口探针](../scripts/vim_tcp_probe.py) 成批输入 Vim 命令，核对重开内容、终端恢复、增量构建、清理与重建。条件见[工具基线](reference/tools-baseline.md)。

8 GiB VisionFive2 从物理 SD `mmcblk0p6` 启动。构建 `daaa9de`，`focos-vf2.bin` SHA-256 为 `4ff3273d3278ec02f010c08641f3f437bef0243fa0cc62990118e3073b7c8fb9`。[真板工具记录](evidence/TOOLS-001-20261220.txt)保留以下步骤。

1. 真实 UART 串口上用 Vim 9.1 编辑、保存、重开并另存，两个文件与预期逐字节相同。退出后 `stty -a` 快照一致。
2. GCC 14.2.0 编译并链接 `good`，运行返回 7。语法错误样例编译返回 1，有诊断且未留下目标程序。
3. GNU Make 4.4.1 全量构建两文件工程约 80 秒，程序返回 9。`sleep 2` 后用 Vim 改 `b.c`，约 44 秒只重编该文件并重链，返回 11。`make clean` 后仅剩源码和 Makefile，再构建仍返回 11。
4. 同步退出，同时拔掉 Type-C 与 USB-TTL 5 秒。去掉 `focos.sd-rw-part` 冷启动，执行 `echo cold > /sys/block/mmcblk0/reset`。写入被拒，文本逐字节相同，直接运行原 `good` 和 `app` 分别返回 7、11。

### 3.4 VisionFive2 冷启动、断电持久化与缓存实验

[冷启动记录](evidence/BOARD-001-20261218.txt)保留固件、内存交接、定时抢占和自有 UART 回显。[存储记录](evidence/IO-FS-001-20261218.txt)显示整盘和 p3 拒绝裸写，控制器写提交为零。在专用 FAT32 p5 写入 24,576 B，`fsync`、`sync` 后断电 5 秒。冷启动时撤掉写授权，重置缓存后只读挂载，逐字节校验通过。

以下为 `0ab7f62` 在同卡 p5 上的[原始数据](data/fat32-cache-visionfive2/results.json)。单核单线程，每轮冷缓存读 1,024 次，每次 4 KiB。7 轮交替先跑 A 或 B（AB/BA），取跨轮中位数。B0 直通用 0 B，B1 的 512 块写穿 LRU 用 278,528 B（数据 256 KiB、元数据 16 KiB）。驱动缓冲为零，卡内缓存不可控。

| 负载 | B0 整轮 ms | B1 整轮 ms | 主机向控制器读提交 B0 → B1 |
| --- | ---: | ---: | ---: |
| hot_random | 5251.685 | 814.7685 | 17,408 → 1,145 |
| uniform_random | 5479.6705 | 2853.7165 | 17,408 → 7,713 |
| sequential | 5480.38425 | 2891.3415 | 17,408 → 8,201 |

热点整轮提速 **6.45x**，读提交减少 **93.42%**。

为解释顺序读收益随容量变化的原因，我们另做了 9 点 × 7 轮容量消融实验。每次访问 9 个文件分配表（FAT）扇区加 8 个数据扇区。4 至 16 块间实测的 4、8、16 块均循环逐出，命中率 0%。到 17 块时 9 个 FAT 扇区可常驻，顺序读提交下降 52.89%。此后到 1,024 块各测点仍为 8,201 次，单遍数据没有复用。离散程度和完整对比见[性能实验](benchmarks.md)。

| VisionFive2 物理 SD · 直通与写穿配对评估 | VisionFive2 物理 SD · 容量消融与阶跃曲线 |
| --- | --- |
| ![VisionFive2 FAT32 块缓存配对评估](./figures/fat32-cache-visionfive2-comparison.svg) | ![VisionFive2 FAT32 块缓存容量曲线](./figures/fat32-cache-visionfive2-capacity-curve.svg) |

在此基础上，为检验受限内存向量图检索（HNSW）在真实物理 SD 卡上的存储加速效果，我们在同卡 `mmcblk0p5` 上放置 64 MiB 三层 HNSW 磁盘索引 `/hnsw.idx`（16,384 个 4 KiB 簇、跨越 129 个 FAT 扇区，零跨查询用户态缓存，12 条查询精确核验 `Recall@5 = 0.9667`），在严格同软件内存预算（`<= 278,528 B`）下运行 `/sbin/hnswbench` 7 轮正反交错消融与 5 点容量曲线（[脱敏证据](evidence/HNSW-001-20261222.txt)、[真板数据](data/hnsw-storage-visionfive2/results.json)）：
- **消除 129-FAT 扇区抖动悬崖**：在 64 与 128 块预算下，`b1_lru` 因 FAT 链循环逐出产生 `112,888` 次物理 SD 读（总耗时 `36.27 s`）；启用 `32 B` Extent 缓存的 `b2_lru_ext` 降至 `6,721` 次（`-94.05%`，总耗时 `1.97 s`，**提速 18.42x**）。
- **512 块同预算三层协同加速**：单查询 p50 延迟从 `b1_lru` 的 `640.54 ms` 依次降至 `b2_lru_ext` 的 `154.10 ms`（**4.16x**）、`b3_2q_ext`（495 块 + 8 KiB 幽灵环，零用户提示）的 `136.85 ms`（物理读 `-13.33%`，**4.68x**）以及 `b4_slru_fadv_ext`（511 块 + `POSIX_FADV_NOREUSE`）的 **`121.54 ms`（物理读降至 `5,441` 次、`-19.04%`，总提速 5.27x）**。

| VisionFive2 物理 SD · 64 MiB HNSW 四模式消融 | VisionFive2 物理 SD · 64 MiB HNSW 容量曲线 |
| --- | --- |
| ![VisionFive2 HNSW 消融](./figures/hnsw-storage-visionfive2-ablation.svg) | ![VisionFive2 HNSW 容量曲线](./figures/hnsw-storage-visionfive2-capacity-curve.svg) |

### 3.5 未达标项与已知边界

1. **冻结盘尚未全通。** glibc 的 libctest 剩 38 项，lmbench 全组复验未完成。两套 LTP 都有非零退出和超时。BusyBox 判分差异与原盘 UnixBench 缺项保留在上表。
2. **内核语义。** [CORE-001](../specs/CORE-001.md) 保留 `SIGEV_THREAD`、用户命名空间或 pidfd 的 `setns`、多核对称处理（SMP）、多核 `cpuset`、`/proc/config.gz` 等缺口。`RLIMIT_CORE/RSS/LOCKS/SIGPENDING/MSGQUEUE/RTTIME` 六项仅保存与回读。细粒度能力（Capability）检查尚未全覆盖，未实现完整 Linux 安全模块（LSM）和物理以太网卡驱动。
3. **真板。** StarFive 官方 100 MiB p3 是 FAT16，`Fat32Fs` 挂载返回 `EINVAL`，该次 `sdcheck` 未通过。FAT32 在 p5 验收。DTB 无实时时钟（RTC）初值时 `FsClock` 回退到 `aclint-mtimer` 单调计数，热复位后 make 可报时间戳超前。12 组必测环境是 QEMU RISC-V，真板全量未运行。
4. **全国赛 N1。** LoongArch QEMU、星云 2K1000LA 真板、2026 新增复杂负载、只读文件按需缺页 `mmap` + `MADV_WILLNEED` 预取及双板向量检索对比留给 #11、#12，见[路线](roadmap.md)。零 `unsafe` FAT32 Extent 缓存、`2Q`/`SLRU` + `fadvise(POSIX_FADV_NOREUSE)` 与 VisionFive2 64 MiB 落盘 HNSW 端到端实测已归档于[性能实验](benchmarks.md)。

## 4. 参照版本、第三方开源授权与本队增量贡献

本仓库从初始化提交 `46222643e3c2c2e25521684b0d30d37ab20abee6` 起从零构建，未 fork 或复制往届参赛作品代码。KernelX 固定快照 `12ac84b6` 仅供研究模块分工，未复制代码，未运行其内核。本队独立设计显式 `platform` 装配层、[HAL-001](../specs/HAL-001.md) 块同步语义和驱动之上的公共写穿缓存。

RISC-V 用户信号帧对照 Linux v6.12 的用户接口（UAPI）头文件，`SO_RCVTIMEO` 的编号、参数布局和行为对照 Linux v6.18。双段块缓存的抗扫描替换策略参考经典 2Q（Johnson & Shasha, VLDB 1994）与分段 LRU（Karedla et al., IEEE Computer 1994）算法文献。寄存器保存恢复、超时与唤醒、侵入式缓存队列及同字节软件预算逻辑均独立编写，详见[来源记录](references.md)。

本队源码采用 [Apache-2.0](../LICENSE)，文档与规格采用 [CC-BY-SA 4.0](../LICENSE-CC-BY-SA-4.0)。前九项为[内核清单](../kernel/Cargo.toml)直接使用的 `no_std` 库，版本取自 [Cargo.lock](../Cargo.lock)。末项是宿主 Python 包。下列许可可与本项目源码许可并用。分发时保留各自许可及必要声明，双许可项可选 Apache-2.0，宿主工具不链接入内核。

| 依赖 | 版本 | 上游 | 许可 | 用途 |
| --- | --- | --- | --- | --- |
| `buddy_system_allocator` | `0.9.1` | [rcore-os/buddy_system_allocator](https://github.com/rcore-os/buddy_system_allocator) | MIT | 内核全局堆分配器（M0） |
| `spin` | `0.9.9` | [mvdnes/spin-rs](https://github.com/mvdnes/spin-rs) | MIT | `no_std` 自旋锁与互斥原语（M0） |
| `bitflags` | `2.13.2` | [bitflags/bitflags](https://github.com/bitflags/bitflags) | MIT OR Apache-2.0 | Sv39 页表项标志位定义（M0） |
| `fdt` | `0.1.5` | [repnop/fdt](https://github.com/repnop/fdt) | MIT | 设备树（DTB）物理内存、时钟与设备探测（M0/M1） |
| `virtio-drivers` | `0.7.5` | [rcore-os/virtio-drivers](https://github.com/rcore-os/virtio-drivers) | MIT | QEMU VirtIO-MMIO 块设备驱动（#3） |
| `elf` | `0.8.0` | [cole14/rust-elf](https://github.com/cole14/rust-elf) | MIT OR Apache-2.0 | 解析 ELF 程序头、节头与解释器 |
| `rand_chacha` | `0.3.1` | [rust-random/rand](https://github.com/rust-random/rand) | MIT OR Apache-2.0 | 用设备树随机种子提供用户启动随机数与 getrandom |
| `rsext4` | `0.9.2` | [Starry-OS/rsext4](https://github.com/Starry-OS/rsext4) | Apache-2.0 | 可读写 Ext4 文件系统后端（#22） |
| `smoltcp` | `0.14.0` | [smoltcp-rs/smoltcp](https://github.com/smoltcp-rs/smoltcp) | 0BSD | IPv4 / IPv6 回环及 TCP、UDP socket（#24） |
| `ext4` | `1.4.1` | [Eeems/python-ext4](https://github.com/Eeems/python-ext4) | MIT | `scripts/tool_inventory.py`、`scripts/net_inventory.py` 只读解析裸 ext4 镜像；传递依赖 `cachetools`、`crcmod` |

本队自研内存管理、陷入、进程与系统调用、VFS、FAT32、UART 和 SD 控制器路径。这些实现的协作关系可以从两条路径复核。沿写入路径，可以检查分区保护是否生效，以及真板驱动报告的同步错误能否返回文件系统调用者。沿读取路径，两种控制器使用同一个缓存开关，因此可以将 FAT 扇区复用、软件内存预算和控制器提交次数对应起来。

## 5. AI 辅助工具、成果与人工复核

| 工具 | 使用场景与成果 |
| --- | --- |
| Codex CLI（`gpt-6.2-sol`、`gpt-6.3-astra`）及 GitHub PR 自动代码审阅 | 拆解需求，讨论分层，生成系统调用、驱动、宿主单测与 QEMU 脚本。审阅错误路径和资源释放，整理实验图表与文档 |
| Antigravity Agent（Gemini） | 分析参考 Linux 差分探针、运行时差异和串口交互，核对评分条款与披露范围 |
| DeepSeek Harness（`deepseek-flash`） | 11/16 单次辅助本核临界区实现，后续由 Codex 审阅修复 |

团队成员负责架构取舍与任务拆分，并在独立 `git worktree` 编译复跑，人工检查 `unsafe` 前提、用户指针、ABI 布局与资源生命周期。用五组 251/251 同二进制差分核对权限、顺序和错误码，结合源码审查排查面向测例的硬编码。

成员在 8 GiB VisionFive2 上逐步无损缩容制卡，连接串口，实际断电并冷启动取证。AI 整理过的日志须回查版本、哈希、退出码和文件内容。逐项建议、实现、人工决策和验证边界见[AI 辅助记录](ai-usage.md)的历史条目与五列表台账。
