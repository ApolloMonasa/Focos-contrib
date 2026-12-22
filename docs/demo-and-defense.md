# FocOS 现场演示与答辩指南

答辩围绕一项可以现场核对的变化展开。修改一个源文件后，程序的返回值从 9 变为 11。断电重启后，评委可以在只读卷上再次运行同一个程序，确认修改确实保存在物理 SD 卡上。

下面的 12 页提纲配合约 5–6 分钟的真板演示，依次展示抢占、增量编译和断电读回。若硬件受阻，切换到 QEMU，并把历史真板证据与现场输出分开展示。

## 1. 推荐的 12 页 PPT

| 页 | 标题 | 核心画面与讲解 |
| ---: | --- | --- |
| 1 | FocOS 要解决什么 | 展示 UART 终端中的编辑、构建和运行结果。交代 Rust 内核、RISC-V 与存储研究目标 |
| 2 | 目标演进与分层架构 | 沿 M0 到 M4 画出 arch、platform、drivers 与公共内核。标出仓库内 block 和 fs 的 0 unsafe 边界 |
| 3 | VisionFive2 冷启动、自有驱动与写保护 | 展示内存裁剪、启动仲裁、串口回显、DwMshc 轮询、分区重叠与根卷别名保护 |
| 4 | 进程、内存与隔离 | 追踪一次缺页、一次时钟抢占和一次测试组清理。展示挂载视图与退出帧计数 |
| 5 | 如何验证 Linux 兼容 | 以实时任务降级顺序为例，展示同一二进制的五组 251 项差分，说明与比赛判分的区别 |
| 6 | 双环境 vim、gcc、make | 对照 QEMU 与物理 SD，把增量命令、返回值 9 → 11 和断电只读复验放在同一页 |
| 7 | FAT32 如何持久化 | 从用户文件画到扇区，展示 p5 写入 24,576 B、同步、断电、逐字节读回及 p3 拒绝挂载 |
| 8 | 块缓存阶跃阈值与 64 MiB 落盘 HNSW 三层加速 | 并排放 FAT32 容量曲线（热点 6.45x、16 → 17 块阶跃）与 VisionFive2 64 MiB HNSW 四模式消融：32 B Extent 消除 129-FAT 抖动悬崖（18.42x），同预算 `<= 278,528 B` 下 `SLRU + fadvise(NOREUSE) + Extent` 单查询 p50 从 640.54 ms 降至 121.54 ms（5.27x，物理读 -19.04%） |
| 9 | 三个可复现的教学实验 | 展示[实验指导书](teaching-labs.md)的三份作业成果，分别为调度序列、故障读回记录和容量曲线 |
| 10 | 参照版本、第三方开源授权与本队增量贡献（专页） | 列初始化提交、KernelX 设计参考和 Linux 接口版本。摘录[许可表](design-report.md)，区分复用的 Ext4、网络库与自研 FAT32、驱动、缓存 |
| 11 | AI 辅助工具成果、交互与人工复核（专页） | 按[台账](ai-usage.md)展示 Codex、Antigravity 与单次 DeepSeek 使用。举串口输入诊断、人工接线复测和证据核对的实例 |
| 12 | REGION-001 验收、缺口与 N1 | 明示 glibc libctest 179/217、lmbench 未全组复验、LTP 非零与超时。列出 LoongArch、星云板、2026 负载与按需读盘检索计划 |

## 2. 现场操作流

### 开场前的准备

按[真板指南](visionfive2.md)准备已备份的专用卡。确认 U-Boot 的 `mmc 1:3` 有 `focos-vf2.bin`，p5 为包含根目录至少 4 MiB `/corpus.bin` 的实验 FAT32 卷（`visionfive2.md` 中的 256 MiB 空白 FAT32 卷仅供 `sdcheck` 验证；C 段 `fatbench` 默认只读打开 `/corpus.bin` 并校验长度不少于 4,194,304 B，若要复现归档成绩与 `16 → 17` 块阈值应按[缓存实验复现步骤](benchmarks.md#复现实测与导入)刷入同一份 264 MiB 基准镜像 `0af0f2a6...`），p6 为 Alpine Ext4 工具卷。如果实际分区或测试文件与记录不符，停止写入并切换到 QEMU 应急流程。

按[工具记录](evidence/TOOLS-001-20261220.txt)预置 `/root/good` 和 `/root/proj` 的两份 C 源码与 `Makefile`。由于无 RTC 初值的真板使用硬件单调计时器作为文件时间，彻底断电重上电后计时从零重算，预置源码若保留上次运行较晚的 `mtime` 会导致新编出的 `a.o` 时间戳早于 `a.c`，进而使第二次 `make` 误重编 `a.c`。因此必须在**本次启动后的 shell 中**先重置 `b.c` 内容并用 `touch Makefile a.c b.c` 加上 `sleep 2` 将输入文件时间戳归一化到当前启动时基，再开始首轮全量构建。

断电或插拔卡时同时断开 Type-C 和 USB-TTL，放电 3–5 秒，防止串口反灌。UART0 接 GND 到脚 6、RXD 到脚 8、TXD 到脚 10，VCC 不接。终端设 115200 8N1，逐行输入，等提示符再发下一行。每次上电打断 U-Boot 自动启动，确认 `fatload` 成功后再执行 `booti`。

### A　0:00–0:55　冷启动和抢占

```text
mmc dev 1
fatload mmc 1:3 0x60000000 focos-vf2.bin
setenv bootargs "focos.check-irq focos.user-init=/sbin/boardcheck"
booti 0x60000000 - ${fdtcontroladdr}
```

先在 `FocOS RAM` 输出中指出可用段，解释为什么 8 GiB 开发板上的 DMA32 分配范围仍以 4 GiB 物理地址为上界。确认 `timer: pending masked and delivered` 和 `BOARDCHECK_TIMER_OK`。等 `BOARDCHECK_UART_READY` 后输入 `vf2-uart-ping` 并回车。展示 `BOARDCHECK_UART_RX:vf2-uart-ping`、`BOARDCHECK_PASS` 和正数抢占计数。看到唯一一行 `FOCOS_BOOT_OK` 后，按板载 Reset 键（或重新上电）并打断自动启动回到 U-Boot。

### B　0:55–4:55　编译、修改、断电复验

本次启动只给已核对的 p6 开放写权限，并将它作为工具根卷。稍后只读复验时保留相同的根卷与工作目录，以便直接比较两次启动的结果。

```text
mmc dev 1
fatload mmc 1:3 0x60000000 focos-vf2.bin
setenv bootargs "focos.sd-rw-part=6 root=/dev/mmcblk0p6 init=/bin/sh cwd=/root"
booti 0x60000000 - ${fdtcontroladdr}
```

在 shell 执行下列命令，先清理旧产物并将 `Makefile`、`a.c`、`b.c` 的修改时间统一刷新到本次冷启动的单调时基，`sleep 2` 跨过 Ext4 整秒粒度后再开始首轮构建。全量构建约 80 秒，等待时展示 GCC 语法错误反例和工具盘哈希。

```sh
export TERM=vt100
cd /root/proj
rm -f app a.o b.o
printf 'int b(void){return 9;}\n' > b.c
touch Makefile a.c b.c
sleep 2
make
./app; echo $?
sleep 2
stty -a > /root/before.txt
vim -Nu NONE -i NONE -n b.c
```

先向评委展示第一次运行的返回值 9，再说明接下来只改动 `b.c`。在 Vim 输入 `:s/return 9;/return 11;/` 并回车，再输入 `:wq` 回车。核对终端状态，保存独立的预期文本。

```sh
stty -a > /root/after.txt
cmp /root/before.txt /root/after.txt; echo $?
printf 'int b(void){return 11;}\n' > /root/expected-b
cmp /root/expected-b b.c; echo $?
make
./app; echo $?
sync; exit 0
```

两次 `cmp` 均应返回 0。真板记录中增量构建约需 44 秒。核对本次输出是否只出现 `cc -c b.c` 和 `cc -o app a.o b.o`，并确认程序返回 11。若出现时钟偏差警告，保留原文并检查命令和退出码。等待内核同步、卸载完成后，**同时拔掉 Type-C 和 USB-TTL 5 秒**。重新连接并打断启动，去掉写授权。

```text
mmc dev 1
fatload mmc 1:3 0x60000000 focos-vf2.bin
setenv bootargs "root=/dev/mmcblk0p6 init=/bin/sh cwd=/root"
booti 0x60000000 - ${fdtcontroladdr}
```

```sh
echo cold > /sys/block/mmcblk0/reset; echo $?
touch /root/ro_probe; echo $?
cmp /root/expected-b /root/proj/b.c; echo $?
cat /root/proj/b.c
/root/good; echo $?
/root/proj/app; echo $?
exit 0
```

依次核对冷重置成功、写入因只读被拒、文本比较返回 0，原产物直接运行返回 7 和 11。现场用 `b.c` 做字节比较，历史记录另有 `edit.txt` 和 `copy.txt` 的独立比较。任何一项不符均保留失败输出。

### C　4:55–5:50　快跑缓存对照与复画图表

按板载 Reset 回到 U-Boot，打断自动启动。确认 p5 已写入含 4 MiB `/corpus.bin` 的 264 MiB 基准镜像（见[复现实测与导入](benchmarks.md#复现实测与导入)），展示真板命令与[原始轮次](data/fat32-cache-visionfive2/rounds.csv)。现场时限内可用 `--ab-rounds=1`（约 23 秒）只读快跑一轮 `B0=0` 与 `B1=512` 直观对照；完整 7 轮统计归档（`--ab-rounds=7`，约 2.7 分钟）与 9 点容量曲线见[实验条件](benchmarks.md)。

```text
mmc dev 1
fatload mmc 1:3 0x60000000 focos-vf2.bin
setenv bootargs "focos.user-init=/sbin/fatbench -- --dev=mmcblk0p5 --ab-rounds=1 --b0=0 --b1=512"
booti 0x60000000 - ${fdtcontroladdr}
```

现场在宿主仓库根目录重绘，打开输出目录中的 `comparison.svg` 和 `capacity-curve.svg` 后缀文件。讲解时先指出曲线横轴从 16 到 17 块的变化，再用 9 个 FAT 扇区与 8 个数据扇区解释提交次数为何骤降。现场单轮只展示现象，图中统计来自归档的七轮实验。

```sh
python3 -B scripts/plot_fat32_cache.py --input docs/data/fat32-cache-visionfive2/results.json --out-dir /tmp/focos-defense
python3 -B scripts/plot_hnsw_storage.py --results docs/data/hnsw-storage-visionfive2/results.json --out-dir /tmp/focos-defense --prefix hnsw-storage-visionfive2
```

若评委关注 64 MiB 落盘 HNSW 三层存储加速（`p5` 已含 `/hnsw.idx`），也可用约 14 秒现场单轮快跑四模式同预算消融（`b1_lru → b2_lru_ext → b3_2q_ext → b4_slru_fadv_ext`）：

```text
setenv bootargs "rdinit=/sbin/hnswbench -- --dev=mmcblk0p5 --suite=ablation --rounds=1 --b1=512"
booti 0x60000000 - ${fdtcontroladdr}
```

### 应急流　无板卡或串口受阻

提前按[工具基线](reference/tools-baseline.md)准备 `../inputs/alpine-tools-rv64.img`，确保 `../work` 可写且可监听本机 TCP 端口。会前运行全套检查，现场可回放长步骤的日志。

```sh
make check
make vf2-smoke
python3 -B scripts/vim_tcp_probe.py --mode p0
python3 -B scripts/vim_tcp_probe.py --mode p1
sha256sum docs/evidence/{BOARD-001-20261218,IO-FS-001-20261218,TOOLS-001-20261220}.txt
```

用 p0 展示保存后重新打开的文本，用 p1 对照增量构建、清理与重建的输出。向评委说明 QEMU 使用 VirtIO 模拟盘。物理 SD 和断电环节只引用以下脱敏文件，SHA-256 按仓库文件字节计算，与文件内的原日志摘要分开。

| 记录 | SHA-256 |
| --- | --- |
| [冷启动](evidence/BOARD-001-20261218.txt) | `6a1917c087353d9a98a2722fc9ca59e33bf0ca5469828d7d5f33b369760ed637` |
| [存储](evidence/IO-FS-001-20261218.txt) | `b8bf55ac9106d6d399318bfb5693a848c5cc4fce4be91deafbc17480b52e0208` |
| [工具](evidence/TOOLS-001-20261220.txt) | `c0b1272fb10e557725185d3b211e9f3eb5af8636792cff184e05bd94b1d307bd` |
| [HNSW 存储加速](evidence/HNSW-001-20261222.txt) | `40fbb7d387a3dc401576663a20a457e9ca22210ad2bdab0e55af97c842687604` |

## 3. 高频质询

**为什么把缓存放在驱动之上，先做写穿？** 把缓存放在驱动之上，两种控制器就能用同一开关切换容量，并按相同的规则淘汰扇区、处理失败。写穿时如果下层写入失败，调用者会直接收到错误，缓存中的旧槽也会立即失效。写回还需证明同步失败时保留脏块，计时也须包含同步。

**为什么多一块就有效，顺序读随后却不再改善？** 两次使用同一 FAT 扇区之间会访问 16 个其他扇区。第 17 个槽位避免循环逐出。单遍顺序读仍要取 8,192 个不同的数据扇区，另加 9 次 FAT 冷读，直至 1,024 块都维持 8,201 次。

**立项的 AI 向量检索创新点在当前阶段如何体现？** 我们坚持用真实磁盘 I/O 与严格同字节软件内存预算说话，避免把纯内存 ANN 算子冒充 OS 贡献。第一步，通过 1,024 簇 HNSW 轨迹回放定量定位了“大索引 FAT32 簇链元数据放大”与“单队列 LRU 扫描污染”两类瓶颈；第二步，在保持 `block/` 与 `fs/` **0 `unsafe`** 且不改动 `DwMshc` 单扇区轮询 PIO 驱动的前提下，实现了三层正交存储加速（精确计费 32 B 的 FAT32 连续簇 Extent 缓存 + `2Q` 1,024 项幽灵环 / `SLRU` 双段替换 + `fadvise64(POSIX_FADV_NOREUSE)` 跨层提示）。在 VisionFive2 8 GiB 物理 SD 卡 64 MiB 落盘 HNSW 图索引实测中（零跨查询用户态缓存，`Recall@5=0.9667`），32 B Extent 消除了 64/128 块下的 129-FAT 扇区抖动悬崖（物理读 `-94.05%`、总耗时提速 **18.42x**）；在 `<= 278,528 B` 严格同预算下将单查询 p50 从 `640.54 ms` 降至 **`121.54 ms`（提速 5.27x，物理 SD 读再降 19.04%）**。只读文件按需缺页 `mmap` + `MADV_WILLNEED` 预取与 LoongArch 双板对比将在全国赛 N1 持续推进。

**251 项差分能杜绝硬编码吗？** 不能。通过数只反映已覆盖的输入和行为。每组同一静态程序在两个内核上比较顺序、错误码与副作用，再查内核是否依赖比赛路径。评委可改变优先级或工作目录，按相同方法复跑并检查新差异。

**LTP 和 glibc 还差在哪里？** [扫描](reference/issue23-ltp.md)含辅助程序、缺参数或环境的项目，也有未实现的线程回调、内核配置依赖和负载敏感的超时。glibc 剩余 38 项涉及与 musl 测例预期的差异、缺少区域设置数据或 `libgcc_s.so.1`。判分器另有 3 个原脚本没有的键，不能抵扣失败项。

**AI 参与后怎样复核安全与证据？** 人工沿寄存器访问、用户拷贝和资源释放路径检查每个 `unsafe` 前提。独立工作树复跑正反例，按版本和哈希核对日志。真板由成员接线、断电和采集，展示失败输出及文件副作用，按五列表区分建议、实现与人工判断。
