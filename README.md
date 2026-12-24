# FocOS

FocOS（读作 Focus）是从零开始自主设计、使用 Rust `no_std` 编写的类 UNIX 宏内核，当前版本面向 2026 年全国大学生计算机系统能力大赛操作系统设计赛华东区域赛“OS 原理”赛道。FocOS 以 RISC-V 64-bit 为主线，在 QEMU `virt` 和 StarFive VisionFive2（JH7110，8 GiB）开发板上运行，能够承载 Alpine/Linux 动态链接开发工具链与 2025 年初赛测例，并围绕物理 SD 卡上的自研 FAT32 文件系统与公共块缓存开展定量实验。内核源码（`kernel/src/`）包含 54,425 行 Rust 与 191 行汇编，连同静态用户态工具、Linux 差分契约测试与自动化评测脚本，全仓约 89,700 行代码，主线累计 125 余次提交。

**开源仓库**　<https://github.com/MindScrath/Focos>

**评审设计文档**　📄 [**区域赛完整设计文档（PDF）**](./区域赛文档.pdf)（面向赛事评审的系统架构、核心数据结构、关键执行链路与真板消融实验完整报告）

**配套开发与复现文档**　[快速上手与复现指南](docs/getting-started.md) · [VisionFive2 真板运行指南](docs/visionfive2.md) · [设计实现与验收摘要](docs/design-report.md) · [FAT32 块缓存实验细则](docs/benchmarks.md) · [操作系统教学实验指导](docs/teaching-labs.md) · [现场演示与答辩指南](docs/demo-and-defense.md)

我们希望读者能从一次用户操作追到内核中的具体实现，并在模拟器与真板上分别核对结果。Linux 系统调用和任务隔离模型支撑多组程序连续运行，虚拟文件系统（VFS）、FAT32 与公共块缓存采用安全 Rust 实现，真板通过自有驱动完成系统内编译和断电读回。对于单看输出难以判断的权限、调度和错误处理行为，我们让同一个二进制程序在 FocOS 与参考 Linux 上运行，逐项记录一致之处与尚存的差异。

## 设计亮点

### 系统内开发工具链与物理断电持久化闭环

编辑器退出后，终端能否恢复原来的输入模式？修改一个源文件后，构建工具能否准确找到需要重编的目标？我们在 QEMU 和 VisionFive2 物理 SD 卷 `mmcblk0p6` 上运行 Alpine 原版动态链接工具，用同一个两文件工程检查这些行为。

- **交互输入**：`TtyConsole` 在行规程中处理输入、回显和终端模式，PID 1 默认注入 `TERM=vt100` 与 `TMPDIR=/tmp`。`hal` 维护 4 KiB 关中断串口接收软环形缓冲，在陷入入口与同步 SD PIO 等待期间持续排空 UART 16 B 硬件 FIFO，消除连续按键与 Backspace 刷新滞后。
- **编辑与保存**：用 Vim 9.1 编辑、保存、重开并另存文件，逐字节比对文本，同时检查退出前后的 `stty -a` 快照。
- **编译与链接**：GCC 14.2.0 依次调用 `cc1`、`as` 和 `ld`。真板正确样例运行返回 7，语法错误样例编译返回 1，给出诊断且没有留下目标程序。
- **增量构建**：GNU Make 4.4.1 在真板全量构建约需 80 秒。跨秒修改 `b.c` 后，只重编该文件并重新链接，约需 44 秒，程序返回值从 9 变为 11。清理后重新构建仍返回 11。
- **版本管理**：同一份 Alpine 工具根卷在 QEMU 中运行 Git 2.49.1，完成仓库初始化、源码暂存、提交落盘与差异统计输出。
- **断电复验**：同步退出后同时断开电源和串口供电 5 秒，撤销分区写授权再冷启动。冷重置缓存后先确认写入被拒，再逐字节核对文本，直接执行原产物。

只读复验时两个程序分别返回 7 和 11。这个步骤排除了启动后重新编译对持久化结果的干扰。

### 双平台分层架构、VisionFive2 自有驱动与安全分区写保护

QEMU 与 VisionFive2 使用同一种指令集，固件交接的内存布局和存储控制器却不同。尤其在真板上，实验卷与启动分区共用一张卡，错误的分区范围可能让一次普通写入破坏启动文件。

- **平台分工**：`arch` 实现处理器机制，`platform` 解析机器资源并装配设备，`drivers` 操作控制器，硬件抽象层 `hal` 向公共内核提供统一接口。
- **启动仲裁**：U-Boot 的 `booti` 识别 64 B RISC-V `Image` 头。多个硬件线程（hart）通过 `.data` 中的原子变量竞争启动权，只有胜者初始化公共状态。
- **内存交接**：从内存中扣除设备树二进制（DTB）自身及各保留区的并集，再按 `DMA32_RAM_LIMIT` 将可分配页帧裁剪到 4 GiB 物理地址以下。
- **串口收发**：自研 `Uart16550` 透传原始字节，关机前等待发送器空闲位 `TEMT`，避免最后一行日志被截断。
- **SD 卡读写**：无外部依赖的 `DwMshc` 用轮询式编程输入输出（PIO）搬运 SDHC 数据，`driver_buffer_bytes=0`；支持 `CMD18`（`SEND_AUTO_STOP`，单次最多 128 块）多扇区连续读，发出 `CMD24` 单块写后等待 `DAT0` 解除忙状态，`flush` 再用 `CMD13` 核对卡状态。
- **写入授权**：安全 Rust 解析 GPT/MBR，校验 GPT 主头与主表的 CRC32，对整表分区成对检查重叠。即使没有备份头签名也要预留备份空间，发现签名时还会校验备份头的 CRC32 与布局。整盘和 `p1..p4` 永久只读，仅显式指定 `focos.sd-rw-part=N` 且 `N >= 5` 才允许向合规的专用分区写入。

即使分区已获授权，`protect_root_device` 仍保护根卷裸设备、同区间别名和父子切片，防止绕过已挂载的文件系统直接改盘。

### 架构无关、零 unsafe 的统一 VFS 与镜像挂载闭环

比赛程序需要在独立目录中运行，工具镜像需要充当根卷，普通文件有时还要作为一块磁盘挂载。VFS 把任务可见的路径和实际保存数据的后端分开，让这几条访问路径共用权限与挂载检查。

- **挂载视图**：`SharedVfsCore` 持有共享后端，任务通过 `MountNamespace` 选择挂载视图。`MS_BIND` 可绑定整个目录或单个文件。
- **根目录约束**：`chroot` 检查覆盖挂载后的实际根，受限进程无法通过新建用户命名空间绕过根目录限制。
- **内核对象**：原生 `ProcFs`、`SysFs` 和 `DevFs` 分别提供进程信息、设备统计与设备节点，程序沿普通文件接口访问这些对象。
- **镜像生命周期**：`/dev/loop0..7` 把普通文件暴露为块设备。`LO_FLAGS_AUTOCLEAR` 先标记待解绑，待引用释放后再完成解绑。
- **磁盘格式**：`rsext4` 提供可读写 Ext4，承载比赛盘与开发工具镜像。自研 `Fat32Fs` 检查引导参数，处理长短文件名、跨簇读写、簇链回收和同步落盘。

[公共块层](kernel/src/block/)和[文件系统层](kernel/src/fs/)均保持 **0 unsafe、0 `#[cfg(target_arch)]`**。这一统计范围不含底层驱动和第三方库。

### 面向 FAT32 存储研究的公共写穿块缓存与容量消融机制

一次 4 KiB 文件读取除了请求数据，还要沿文件分配表（FAT）查找簇链。为了分辨缓存究竟省掉了哪些请求，我们把 `BlockCache` 放在具体驱动之上，让 `VirtIOBlock` 与 `DwMshc` 使用相同的缓存逻辑。

- **扇区索引**：以 512 B 为单位预分配槽位，用链式哈希查找扇区，槽内的侵入式双向索引维护最近最少使用（LRU）顺序。
- **失败处理**：读成功后才替换队尾，读失败保留原条目。写穿先提交设备，失败就使旧槽失效，并把错误返回调用者。
- **对照配置**：同一开关在直通模式 B0（0 块）和定容模式 B1 之间切换，并进一步支持 `lru`、`2q`（1,024 项幽灵环）、`slru` 双段抗扫描策略、FAT32 连续簇 Extent 区间缓存与 `fadvise64(POSIX_FADV_NOREUSE)` 跨层提示。`/sys/block/<dev>/{stats,cache_blocks,reset,cache_policy,fat_extents}` 统一导出控制器提交与总软件内存预算。
- **热点复用**：VisionFive2 同卡 p5 上交替运行两种配置 7 轮。B1 取 512 块时，热点随机读整轮中位耗时从 5251.685 ms 降至 814.7685 ms，提速 **6.45x**，读提交减少 **93.42%**。
- **容量阈值**：固定顺序读每次访问 9 个 FAT 扇区和 8 个数据扇区。在 4 到 16 块间实测的 4、8、16 块均发生循环逐出，命中率为 0%。从 16 增至 17 块后，9 个 FAT 扇区得以保留，读提交从 17,408 降至 8,201，减少 **52.89%**。
- **64 MiB 落盘 HNSW 三层同预算加速**：在物理 SD 卡 64 MiB 图索引（16,384 簇、129 个 FAT 扇区，零跨查询用户态缓存，`Recall@5 = 0.9667`）上，32 B Extent 缓存消除 64/128 块下的 FAT 链抖动悬崖（物理读 **-94.05%**、总耗时提速 **18.42x**）；在 `<= 278,528 B` 严格同预算下，`SLRU + fadvise(NOREUSE) + Extent` 将单查询 p50 从 `640.54 ms` 降至 **`121.54 ms`（提速 5.27x，物理 SD 读再降 19.04%）**。

这个阈值由实验卷的簇链布局和访问顺序决定。继续增大容量时，单遍顺序读没有可复用的数据扇区，随机读却可能再次访问同一块。

### 按需缺页、CoW 与物理页帧后端的用户地址空间

编译器会申请大片地址空间，子进程又可能在创建后很快装入新程序。内核分别记录虚拟地址范围与已经分配的物理页，让内存消耗随实际访问增长。

- **基本映射**：`buddy_system_allocator` 管理 32 MiB 静态堆，物理页帧以 O(1) 时间分配。Sv39 内核映射置 `Global` 位并使用 2 MiB 大页恒等映射 RAM，用户页表启用硬件 `ASID` 与单页定向 `sfence.vma`；用户拷贝在校验地址和权限后直接经恒等映射访问。
- **按需分配与文件页缓存**：`BTreeMap<VirtPageNum, Page>` 稀疏索引记录已映射页，页表维护 O(1) 常驻叶项计数。私有匿名 `mmap` 首次触碰时分配零页并支持写时复制（CoW）；ELF `PT_LOAD` 整页与只读/私有文件 `mmap` 采用按需缺页、`64 KiB`（16 页）簇预读与有界干净文件页缓存跨 `execve` 直映复用。
- **栈与程序装载**：用户栈按需扩展，私有匿名 `MAP_GROWSDOWN` 保留 256 页 `stack_guard_gap`。ELF 按段流式装载，`DT_TEXTREL` 重定位时切换写与执行权限，避免同时可写可执行（W^X）。
- **回收与观测**：`mremap` 缩区和 `MADV_DONTNEED` 释放物理帧，`mincore` 与 `/proc/<pid>/pagemap` 显示驻留情况。`mlock*` 按虚拟内存区域记账，锁页量可查 `VmLck`。
- **资源限制**：内核强制执行 10 项 `RLIMIT_*`，通过堆余量检查和队列 `try_reserve` 提前发现内存不足，让调用者收到分配错误。

`/tmp` 和 `/dev/shm` 经 `TmpPageStore` 使用 `PhysicalTmpPageStore` 提供的物理帧。测试组退出后核对分配与归还数量，可以发现临时文件残留造成的页帧泄漏。

### 实时抢占调度、六类命名空间与 cgroup v2 资源隔离

多组测例连续运行时，前一组遗留的后台进程可能抢占 CPU，残留挂载也会改变下一组看到的目录。FocOS 由内核提供调度、权限和资源控制，用户态负责为每组程序准备环境并在结束时回收。

- **单核调度**：实时任务按优先级抢占，同级 `SCHED_FIFO` 按到达顺序执行，`SCHED_RR` 每 10 ms 轮转。运行中的任务主动降级时按 POSIX 规则进入新同级队首，普通任务按 40 级 nice 权重做赤字轮转。
- **命名空间**：`mnt`、`uts`、`ipc`、`net` 分隔挂载、主机名、进程间通信和网络，`pid`、`user` 各支持 32 层树状嵌套。`/proc/*/ns/*` 提供句柄，`setns` 可切换其中五类。
- **控制组**：`CgroupFs` 在 cgroup v2 统一层级中提供 `pids`、`memory`、`cpu` 和单核 `cpuset`，支持 `cgroup.kill` 终止子树，并回收 `CLONE_NEWCGROUP` 创建的观察根快照。
- **身份与访问**：进程凭据包含补充组，`execve` 按 SUID/SGID 和挂载限制转换身份。VFS 统一执行自主访问控制（DAC）、粘滞目录及 `protected_regular=1` 检查。
- **组间清理**：静态 `#![no_std]` 程序 `/sbin/init` 与 `/sbin/runner` 为各组装配独立挂载视图，结束后清理后台任务并回收挂载。

组间检查要求残留后台进程数与页帧差额均为零。具体比赛目录由用户态选择，内核无需识别测试组名。

### 事件驱动 I/O、IPC 与多命名空间回环网络栈

一个程序可能同时等待管道数据、定时器和网络响应。将多种事件接入文件描述符后，程序可以统一等待就绪，再按各对象的语义读取数据或处理通知。

- **就绪通知**：`epoll` 支持电平触发（LT）、边沿触发（ET）、单次通知（oneshot）和嵌套唤醒。`eventfd2`、`timerfd_*`、`signalfd4` 分别接入计数事件、定时器和信号，`InotifyHub` 分发文件变化。
- **管道传输**：`pipe2(O_DIRECT)` 保留包边界，`O_ASYNC` 提供异步通知，`F_SETPIPE_SZ` 调整容量，`splice`、`tee` 和 `vmsplice` 支持管道间及用户缓冲区数据传递。
- **进程间通信（IPC）**：System V 的 `msg*`、`sem*` 和 `shm*` 共用 `IpcPerm` 权限检查，`SEM_UNDO` 在任务退出时撤销相应信号量操作。POSIX `mqueue` 按优先级传递消息。
- **回环网络**：`smoltcp 0.14.0` 为各网络命名空间提供 IPv4/IPv6 TCP/UDP 回环。同端口 UDP 按源、目的地址与端口四元组匹配，`SO_REUSEPORT` 通过流哈希把并行流分给不同接收端。

这些路径支撑本机客户端与服务端并发运行。`iperf` 和 `netperf` 的结果只覆盖回环通信。

### 同二进制参考 Linux 差分契约与可复现验证基础设施

外层脚本退出 0，内部命令仍可能失败。为了识别只返回成功却没有产生预期效果的实现，我们把可观察行为写成契约，逐项检查返回值、执行顺序和副作用。

- **固定输入**：每组将同一个静态 ELF 分别交给 FocOS 和参考 RISC-V Linux `6.18.63-0-lts`，避免两次构建引入程序差异。
- **逐项对照**：日志、调度、挂载命名空间、凭据与权限、锁页与资源限额五组历史差分共 **251/251** 一致。
- **独立核验**：临时 Ext4 卷卸载后由宿主检查文件系统一致性，读回映射写入的字节与时间戳。源码审阅另查内核是否针对测例路径硬编码。
- **持续回归**：`make check` 覆盖格式、静态检查、137 项宿主 Rust 单测、103 项 Python 单测和 QEMU 回归。`make vf2-smoke` 用双核 QEMU 检查真板构建的启动仲裁与跨实例读回。

参考 Linux 差分需要额外提供内核镜像。默认回归只跑 FocOS，差分结果也只说明这些契约覆盖的行为一致。

## 完成情况

### 用户态程序与工作负载

- **Alpine 工具链**：QEMU 和 VisionFive2 均完成 `vim` 编辑重开、`gcc` 正反例和 `make` 全量、增量、清理与重建；QEMU 另实测通过系统内 `git` 2.49.1 建仓、提交与统计日志。
- **BusyBox 与 shell**：双 libc 均核对了管道输出，原生命令各 55/55 success。官方判分各 54/55，固定键 `kill 10` 与原盘 `kill $!` 有差异。
- **双 libc 测例**：`basic` 各 32/32、`lua` 各 9/9、`libcbench` 各 27/27、`cyclictest` 各 5/5（含 400 进程 `hackbench`）、`iozone` 各 20/20、`iperf` 各 6/6、`netperf` 各 5/5。
- **运行库与微基准**：`libctest-musl` 217/217，`libctest-glibc` 179/217、零超时。`lmbench-musl` 跑通 18 项，不能折算为判分器的 36 个指标。
- **UnixBench**：两套原盘各取得 24/27 项正向指标。另在临时环境补同源 `sort.src` 和脚本执行权限后各 27/27。
- **比赛冻结版 Linux 测试项目（LTP）**：扫描 5,660 个文件，musl 901/2,820、glibc 933/2,840 返回 0。无唤醒源和 init 非零退出单列，其他内核 panic 为 0。文件退出码只能用于定位问题。

### 内核能力

- **系统调用**：分发表覆盖 218 个 Linux syscall 入口，处理信号帧并校验 `#[repr(C)]` 用户接口布局。入口数不代表完整兼容的调用数。
- **体系结构与真板平台**：RISC-V 64-bit 共用陷入、页表和时钟路径，支持 QEMU `virt` 与 VisionFive2。
- **内存管理**：支持按需缺页、写时复制、文件映射、锁页记账及物理帧回收。
- **任务、调度与容器化隔离**：支持进程、用户线程、`futex`、实时抢占、六类命名空间和 cgroup v2。
- **IPC、终端与事件通知**：提供 System V IPC、POSIX 消息队列、串口行规程、信号、管道和事件等待。
- **文件系统与公共块缓存**：统一挂载 Ext4、FAT32（含连续簇 Extent 缓存）、内存文件系统与回环镜像，支持写穿缓存在线调容与双段抗扫描替换。
- **设备驱动与回环网络**：接入 VirtIO 块设备、UART 和 SDHC 控制器，支持独立网络命名空间内的双栈回环。

### 已知边界与全国赛规划

- [区域赛验收](docs/design-report.md#3-region-001-验收总表)尚未全套通过。`libctest-glibc` 剩余 38 项，`lmbench-glibc` 未完成全组复验，两套 LTP 均有非零退出和超时。真板未跑完整 12 组。
- [CORE-001](specs/CORE-001.md) 尚未支持 `SIGEV_THREAD`、用户命名空间或 pidfd 的 `setns`、多核对称处理（SMP）、多核 `cpuset` 和物理网卡等能力。
- 真板 p3 是 FAT16，挂载返回 `EINVAL`，该次 `sdcheck` 未通过。缺少实时时钟（RTC）初值时，文件时间采用单调时基，热复位后 `make` 可能报告时间戳超前，同秒修改也有漏编风险。
- LoongArch64、星云 2K1000LA、当届新增兼容测试与复杂负载，以及只读文件按需缺页 `mmap` + `MADV_WILLNEED` 预取与双板向量检索对比留待[全国赛 N1](docs/roadmap.md)。

## 成果展示

### 系统结构

从上往下看，双运行库程序、兼容评测集与系统内原生工具链通过同一层 Linux 系统调用分发边界进入五列并行的 `Rust no_std` 公共内核核心（任务调度与容器隔离、虚拟内存管理、零 `unsafe` 文件系统与块缓存、终端与设备驱动层、事件通信与网络栈），再经统一硬件抽象层对接 RISC-V 64 双平台（QEMU `virt` 与 StarFive VisionFive2 真板）及全国赛 LoongArch 64 扩展规划。

<p align="center"><img src="./docs/figures/architecture.svg" alt="FocOS 系统分层架构" width="880"></p>

### VisionFive2 真板冷启动与物理断电持久化

以下两幅终端画面渲染自 8 GiB StarFive VisionFive2（JH7110）真实 UART0（`115200 8N1`）归档会话（已隐去 EEPROM 序列号与网卡 MAC）。左图展示 U-Boot `booti` 交接、`DMA32` 内存裁剪、定时中断抢占与自有 `Uart16550` 串口交互回显；右图展示在物理 SD `mmcblk0p6` 上完成编译构建后，同时断开电源与串口供电 5 秒、撤除写授权冷启动并执行块缓存 `cold` 重置，在只读保护生效的前提下直接运行断电前编译产物（分别返回 `7` 与 `11`）。

| VisionFive2 8 GiB 冷启动、抢占与串口回显 | 物理 SD 断电 5 秒后冷重置只读复验 |
| --- | --- |
| <img src="./docs/figures/runs/run-vf2-boot.png" alt="VisionFive2 真板冷启动与抢占回显" width="100%"> | <img src="./docs/figures/runs/run-vf2-persist.png" alt="VisionFive2 物理 SD 断电只读复验" width="100%"> |

### 基础用户态、BusyBox Shell 与比赛测例运行

在 QEMU RISC-V `virt` 环境中，FocOS 启动后可进入交互式 BusyBox `sh`，统一挂载并访问 Ext4 根文件系统、`/proc`、`/dev`、`/sys/block/vda` 与 `tmpfs`，并在独立挂载命名空间内连续执行 2025 比赛基础系统调用测例组。

| BusyBox sh 交互与虚拟文件系统 | 2025 比赛基础系统调用测例运行 |
| --- | --- |
| <img src="./docs/figures/runs/run-shell-vfs.png" alt="FocOS BusyBox sh 交互与虚拟文件系统" width="100%"> | <img src="./docs/figures/runs/run-basic-suite.png" alt="FocOS 运行 2025 基础系统调用测例" width="100%"> |

### 系统内交互编辑与 C 编译构建能力

依托 `TtyConsole` 行规程、按需缺页、写时复制与文件型私有映射，FocOS 可在系统内部直接运行全屏交互式 Vim 9.1 编辑 C 源码，并由 GCC 14.2.0 与 GNU Make 4.4.1 完成多文件工程全量编译、单文件修改后的增量重编链接及清理重建闭环。

| Vim 9.1 全屏交互编辑 C 源码 | GCC 14.2 编译与 Make 4.4 增量构建 |
| --- | --- |
| <img src="./docs/figures/runs/run-vim-edit.png" alt="FocOS 系统内 Vim 9.1 全屏交互编辑 C 源码" width="100%"> | <img src="./docs/figures/runs/run-gcc-make.png" alt="FocOS 系统内 GCC 编译与 Make 增量构建" width="100%"> |

### 系统内版本管理与脚本解释器

除编辑与编译链路外，FocOS 还能在系统内部运行 Git 2.49.1 完成本地仓库初始化、C 源码暂存、提交落盘与彩色统计日志输出，并完整运行官方比赛盘的 Lua 脚本与浮点/文件 I/O 测例组（9/9 通过）。

| 系统内 Git 2.49 建仓提交与统计日志 | Lua 脚本解释器与文件/浮点测例运行 |
| --- | --- |
| <img src="./docs/figures/runs/run-git-vcs.png" alt="FocOS 系统内运行 Git 2.49 建仓与提交" width="100%"> | <img src="./docs/figures/runs/run-lua-suite.png" alt="FocOS 运行 Lua 脚本测例组" width="100%"> |

### VisionFive2 真板与 QEMU FAT32 块缓存实验图表

两平台均以本机直通模式为基线。热点随机读在物理 SD 上的整轮中位耗时改善 6.45x，在 VirtIO 上的单请求中位延迟改善 2.53x。两者统计量不同，具体版本、内存预算与离散程度见[性能实验](docs/benchmarks.md)。

| VisionFive2 物理 SD · 直通与写穿 | VisionFive2 物理 SD · 容量曲线 |
| --- | --- |
| ![SD 对照](./docs/figures/fat32-cache-visionfive2-comparison.svg) | ![SD 容量](./docs/figures/fat32-cache-visionfive2-capacity-curve.svg) |

| QEMU VirtIO · 直通与写穿 | QEMU VirtIO · 容量曲线 |
| --- | --- |
| ![VirtIO 对照](./docs/figures/fat32-cache-qemu-comparison.svg) | ![VirtIO 容量](./docs/figures/fat32-cache-qemu-capacity-curve.svg) |

| VisionFive2 物理 SD · 64 MiB HNSW 四模式消融 | VisionFive2 物理 SD · 64 MiB HNSW 容量曲线 |
| --- | --- |
| ![VisionFive2 HNSW 消融](./docs/figures/hnsw-storage-visionfive2-ablation.svg) | ![VisionFive2 HNSW 容量曲线](./docs/figures/hnsw-storage-visionfive2-capacity-curve.svg) |

### 核心实测证据索引

| 环境与操作 | 核对结果 | 仓库记录 |
| --- | --- | --- |
| VisionFive2 冷启动 | 内存交接、时钟抢占与自有 UART 回显 | [启动串口](docs/evidence/BOARD-001-20261218.txt) |
| SD 写保护与 FAT32 | 整盘与 p3 拒写，p5 同步后断电，24,576 B 逐字节读回 | [存储记录](docs/evidence/IO-FS-001-20261218.txt) |
| 物理 SD 工具链 | Vim、GCC、Make 完成编辑构建，断电只读复验返回 7、11 | [工具记录](docs/evidence/TOOLS-001-20261220.txt) |
| FAT32 七轮对照 | 交替运行直通与写穿，另测 9 个容量点（含 QEMU HNSW 轨迹 4 负载扩展） | [真板](docs/data/fat32-cache-visionfive2/results.json) · [QEMU](docs/data/fat32-cache-qemu/results.json) · [HNSW 轨迹](docs/data/fat32-hnsw-trace-qemu/results.json) |
| 64 MiB HNSW 存储加速 | 三层零 `unsafe` 加速（Extent + 2Q/SLRU + `fadvise`），同预算 `<= 278.5 KiB` 真板 p50 提速 5.27x、消除 129-FAT 抖动悬崖 18.42x | [真板数据](docs/data/hnsw-storage-visionfive2/results.json) · [真板串口](docs/evidence/HNSW-001-20261222.txt) · [QEMU 数据](docs/data/hnsw-storage-qemu/results.json) |
| QEMU 2025 冻结盘 | 双 libc 原 11 组逐项结果与 LTP 扫描缺口 | [验收表](docs/design-report.md#3-region-001-验收总表) · [LTP](docs/reference/issue23-ltp.md) |
| 参考 Linux 差分 | 五组 251/251 一致 | [版本与分组](docs/design-report.md#31-自动化回归与参考-linux-差分) · [契约](specs/CORE-001.md) |

## 项目结构

```text
Focos/
├── 区域赛文档.pdf                 面向赛事评审的完整系统设计文档（PDF）
├── Makefile                       构建、检查与 QEMU 验证入口
├── Cargo.toml / Cargo.lock        Rust 工作区与依赖版本
├── rust-toolchain.toml            工具链与编译目标
├── kernel/
│   └── src/
│       ├── arch/                  RISC-V 陷入、上下文与页表
│       ├── platform/              QEMU 与 VisionFive2 启动、资源装配
│       ├── drivers/               VirtIO、UART 与 SD 控制器
│       ├── mm/                    堆、页帧与地址空间
│       ├── process/               任务、系统调用与隔离
│       ├── block/                 分区、块缓存与统计
│       ├── fs/                    VFS、磁盘文件系统与终端
│       ├── sched.rs               调度与抢占
│       ├── net.rs                 回环网络
│       ├── hal.rs                 硬件抽象接口
│       └── klog.rs                内核日志
├── user/                          静态用户态工具与共用 ABI
├── scripts/                       镜像测试、差分、实验采集与绘图
├── specs/                         行为规格与区域赛验收范围
├── tests/                         测例清单、来源与用户态验收程序
└── docs/                          设计、实验、矢量图表、运行截图与实测证据
```

完整的环境准备、QEMU/真板构建命令与测例复现流程见 [docs/getting-started.md](docs/getting-started.md)。

## 开源许可、参考与引用

源码采用 [Apache-2.0](LICENSE) 开源许可，文档与规格采用 [CC-BY-SA 4.0](LICENSE-CC-BY-SA-4.0) 许可。

- **核心依赖**：`rsext4`、`smoltcp` 和 `virtio-drivers` 分别提供 Ext4、回环协议栈与虚拟块设备支持。`buddy_system_allocator`、`fdt` 和 `elf` 用于堆管理、设备树与程序解析。
- **设计与接口**：多平台职责划分参考 KernelX，用户态接口对照 Linux UAPI 头文件，比赛测例来源包括 `oscomp/testsuits-for-oskernel`。

版本、授权与贡献范围见[完整来源与许可证说明](docs/references.md)和 [AI 辅助与人工复核记录](docs/ai-usage.md)。比赛交付以赛方指定 GitLab 仓库为准。
