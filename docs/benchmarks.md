# FAT32 块缓存性能实验

同一份 FAT32 文件在不同容量下会产生多少次控制器读请求？为分清元数据复用和数据复用各自的贡献，实验先对照直通与固定容量写穿，再保持请求序列不变，逐点改变缓存容量。两平台分别与自己的直通结果比较。

## VisionFive2 8 GiB SD 真板实测结果（`0ab7f62`，`git_dirty=false`）

2026-12-18，热点随机读整轮耗时从 5.25 秒降至 0.81 秒。顺序读的收益来自复用 FAT 表扇区，17 块后增加容量几乎无收益。

单核访问同一张 SDHC 卡的 FAT32 p5（264 MiB）。每个负载只读重挂载并打开 4 MiB 的 `/corpus.bin`，冷重置公共块缓存和计数，单线程执行 1,024 次 4 KiB `pread64`，种子 `0x202612080009cafe`。实验不做预热，也未启用应用缓存、FAT 链缓存或驱动预读。冷重置只能清除软件缓存，无法控制卡内缓存。

`DwMshc` 轮询传输（PIO），驱动缓冲 0 B。软件缓冲预算 **B0 = 0 B**（直通），**B1 = 278,528 B**（512 块写穿缓存，256 KiB 数据 + 16 KiB 哈希/LRU 元数据 + 0 B 驱动缓冲）。

### 7 轮 AB/BA 交错对照

两张表都报告跨轮中位数，括号内为四分位距（IQR）。其中 p50 先在每轮内取单请求延迟的中位数，再跨轮汇总。读提交统计主机向控制器发出的请求，无法据此推断卡内闪存的实际读取次数。

| 负载 | 配置 | 整轮 ms | p50 µs | 读提交次数 |
|---|---|---:|---:|---:|
| hot_random | B0 | 5251.685（1.851625） | 5079.0（1.875） | 17408（0.0） |
| hot_random | B1 | 814.7685（0.208125） | 429.25（0.0） | 1145（0.0） |
| uniform_random | B0 | 5479.6705（2.4705） | 5360.75（2.25） | 17408（0.0） |
| uniform_random | B1 | 2853.7165（1.636） | 2933.25（1.875） | 7713（0.0） |
| sequential | B0 | 5480.38425（2.7655） | 5417.75（3.375） | 17408（0.0） |
| sequential | B1 | 2891.3415（1.34075） | 2777.75（1.25） | 8201（0.0） |

### 9 点 × 7 轮容量轮转

为减少运行顺序的影响，每轮将容量序列的起点前移一项。下表以同次启动的 0 块结果为基线，整轮耗时以 ms 计。

| 块数 | hot_random | uniform_random | sequential |
|---:|---:|---:|---:|
| 0 | 5243.8585（1.41825） | 5430.56125（1.043375） | 5431.203（0.753375） |
| 4 | 5251.07675（0.48075） | 5436.609（1.110625） | 5437.27425（1.311125） |
| 8 | 5252.43075（1.025） | 5437.94675（1.028125） | 5438.09775（0.99025） |
| 16 | 5253.0445（0.9305） | 5438.5465（1.284375） | 5439.2215（1.513625） |
| 17 | 2828.2735（0.325875） | 2974.755（0.470625） | 2890.29675（0.297875） |
| 64 | 2556.3155（0.4305） | 2958.141（0.647375） | 2890.16125（0.5365） |
| 256 | 1287.38875（0.28375） | 2910.13275（0.801375） | 2890.79825（0.44275） |
| 512 | 811.73675（0.095） | 2828.64725（0.529） | 2890.56325（0.37） |
| 1024 | 807.04375（0.206125） | 2650.2515（0.237875） | 2891.49125（0.548125） |

每次访问 9 个 FAT 扇区和 8 个数据扇区。0 块直通，4、8、16 块时最近最少使用（LRU）策略循环逐出，均为零命中、17,408 次读提交。16 块比直通多约 8–9 ms。到 17 块时，9 个 FAT 扇区能常驻，三种负载的读提交依次降至 7,985、8,193、8,201。热点读在 256 到 512 块间仍有明显改善，增至 1,024 块仅再省约 4.7 ms。均匀随机读仍受益，顺序读始终需读完 8,192 个数据扇区。

### 复现实测与导入

使用[真板证据](evidence/IO-FS-001-20261218.txt)所列镜像和分区。两次进入 U-Boot，分别执行以下两组命令，将串口保存到 `target/evidence/vf2-fatbench-ab.log` 和 `target/evidence/vf2-fatbench-curve.log`。

```text
mmc dev 1
fatload mmc 1:3 0x60000000 focos-vf2.bin
setenv bootargs "focos.user-init=/sbin/fatbench -- --dev=mmcblk0p5 --ab-rounds=7 --b0=0 --b1=512"
booti 0x60000000 - ${fdtcontroladdr}

mmc dev 1
fatload mmc 1:3 0x60000000 focos-vf2.bin
setenv bootargs "focos.user-init=/sbin/fatbench -- --dev=mmcblk0p5 --schedule=0,4,8,16,17,64,256,512,1024 --curve-rounds=7"
booti 0x60000000 - ${fdtcontroladdr}
```

在仓库根目录用两份本地原始日志和 `target/vf2/serial-metadata.json` 导入。元数据字段见 JSON 中的 `protocol_metadata`。已有归档时只需最后一条命令重绘。

```sh
python3 -B scripts/fat32_cache_bench.py --out-dir docs/data/fat32-cache-visionfive2 --from-serial-log target/evidence/vf2-fatbench-ab.log --curve-serial-log target/evidence/vf2-fatbench-curve.log --serial-metadata target/vf2/serial-metadata.json
python3 -B scripts/plot_fat32_cache.py --input docs/data/fat32-cache-visionfive2/results.json --out-dir docs/figures
```

[results.json](data/fat32-cache-visionfive2/results.json) · [rounds.csv](data/fat32-cache-visionfive2/rounds.csv) · [对照图](figures/fat32-cache-visionfive2-comparison.svg) · [容量曲线](figures/fat32-cache-visionfive2-capacity-curve.svg)

## QEMU VirtIO-MMIO 流水线基线

已在 QEMU RISC-V（`128M`、单核、`VirtIO-MMIO`）打通公共写穿块缓存、控制器提交计数、静态 `/sbin/fatbench` 与绘图流水线（[PR #111](https://github.com/MindScrath/Focos/pull/111)，`e86fd20`）；**QEMU 结果不代表真板成绩**。

## 复现 QEMU 基线与重画图表

```sh
python3 -B scripts/fat32_cache_bench.py --out-dir docs/data/fat32-cache-qemu
python3 -B scripts/plot_fat32_cache.py --input docs/data/fat32-cache-qemu/results.json --out-dir docs/figures
```

- **实验设置（`3f211cd`，`git_dirty=false`）**：`264 MiB` 标准 FAT32 裸卷（`512 B` 扇区、`4 KiB` 簇、`67,448` 簇，经 `fsck.vfat -n` 校验，每次运行后复核镜像 SHA-256 不变），测试文件 `/corpus.bin` 为 `4 MiB`（`1,024` 簇，从簇 `3` 起跨 **9 个 FAT 扇区** + `8,192` 个数据扇区）。每轮按固定种子 `0x202612080009cafe` 连续执行 `1,024` 次 `pread64(4 KiB)`，挂载并打开文件后向 `/sys/block/vda/reset` 写入 `cold` 清空块缓存与计数器，计时窗口内关闭串口输出。
- **软件缓冲总预算**：`B0`（`focos.bcache=0`，同一 `BlockCache` 直通开关）公共缓存 `0 B`，仅含 `VirtIOBlock` 固定 virtqueue DMA 与中转缓冲 `8,721 B`（驱动缓存 `0 B`、预读 `0 B`）；`B1`（`512` 块写穿 LRU）数据预算 `256 KiB` + 槽位/哈希元数据 `16 KiB` = `272 KiB`，总软件缓冲预算 `287,249 B`（`280.52 KiB`）。
- **QEMU 7 轮 AB/BA 交错对照中位数（IQR）**：
  - `hot_random`（90% 落入 `128 KiB` 热点窗）：主机向控制器提交读请求从 `17,408` 降至 **`1,145`（`-93.42%`）**，命中率 `93.42%`，单请求 `p50` 从 `629.5 µs`（IQR `21.75`）降至 **`248.8 µs`（IQR `0.70`，`2.53x`）**。
  - `uniform_random`（`4 MiB` 全文件均匀随机）：控制器读提交降至 **`7,713`（`-55.69%`）**，`p50` 从 `619.3 µs` 降至 **`393.8 µs`（`1.57x`）**；工作集为缓存的 `16` 倍，数据扇区命中仅约 `6%`，主要收益来自固定常驻的 `9` 个 FAT 扇区。
  - `sequential`（`4 MiB` 单遍顺序流式读）：控制器读提交降至 **`8,201`（`-52.89%` = `9` 次 FAT 冷未命中 + `8,192` 次数据冷未命中）**，`p50` 从 `620.1 µs` 降至 **`406.3 µs`（`1.53x`）**，数据扇区命中 `0%` 且伴随 `7,689` 次无效逐出；容量从 `17` 块扩至 `1,024` 块时读提交恒为 `8,201` 无进一步收益。
  - **容量消融与退化阈值（9 点 × 7 轮轮转）**：单次 `4 KiB` 读取依次访问 `9` 个 FAT 扇区与 `8` 个数据扇区（共 `17` 块）；当缓存容量 `4..=16` 块（`2..=8 KiB < 17` 块）时发生 **LRU 循环扫描抖动（命中率 `0.00%`，读提交仍为 `17,408`）**，且因哈希查找、逐出与块拷贝开销使三种负载在 `16` 块处的整轮耗时较 `B0` 全部退化约 `+14~20 ms`；跨过 **`17` 块（`8.5 KiB`）** 阈值后全部 `9` 个 FAT 扇区得以常驻，读提交阶跃下降 `52.89%`。
- **原始数据与图表**：[results.json](data/fat32-cache-qemu/results.json) · [rounds.csv](data/fat32-cache-qemu/rounds.csv) · [B0/B1 对照图](figures/fat32-cache-qemu-comparison.svg) · [容量消融曲线](figures/fat32-cache-qemu-capacity-curve.svg)。真板串口日志捕获后可通过 `scripts/fat32_cache_bench.py --from-serial-log ...` 复用同一校验与绘图链路导入。

## 第一轮只比较缓存开关

1. 冻结正确的 FAT32 写穿基线 B0：写入继续交给底层设备。
2. 加固定容量块缓存 B1，仍然写穿。
3. 在 VF2 上固定镜像、请求序列和内存预算，交错跑至少 7 轮。
4. 同时画延迟、物理 I/O 和内存成本，解释收益与退化。

热点随机读、均匀随机读和顺序读分别检验集中复用、分散复用和单遍扫描。B0 对照用于衡量启用缓存的收益。若要判断新策略本身的贡献，还需在相同预算下与普通缓存 B1 比较。

## 有证据后再加策略

| 发现的瓶颈 | 候选策略 | 额外检查 |
| --- | --- | --- |
| 重复路径查找 | 目录缓存 | 增删后失效正确 |
| 碎片文件定位慢 | FAT 簇链缓存 | 元数据读取与内存成本 |
| 小写请求过多 | 写回/合并 | flush、失败脏块保留、同步重启 |

每次只改变一项，保持总预算。写回计时必须含最终同步；只读查询不能证明写回收益。

## 留哪些证据

保留 SHA、设备/固件、镜像、负载和随机种子、预算、预热/清缓存方式、计时范围、每轮结果。图表由脚本生成，标单位、样本数和波动；计时期间关闭逐请求串口输出。

2025 测例用于兼容验收，其耗时与 FAT32 消融分开报告。以下 HNSW 搜索轨迹回放用于定量分析受限内存图检索的存储层访问特征；真实查询计算与双板比较在全国赛推进。参数与图表清单见 [实验细则](reference/experiment-protocol.md)。

## 真实 HNSW 节点访问轨迹回放（QEMU VirtIO-MMIO，4 负载扩展）

为验证项目立项时“AI 长期记忆索引按需读盘”的访存假设（不改动内核代码与既有真板 `p5` 基准镜像），宿主侧纯标准库脚本 [scripts/gen_hnsw_trace.py](../scripts/gen_hnsw_trace.py) 确定性构建了多层 HNSW 索引（种子 `0x20261105484e5357`，`N = 1,024` 节点、`D = 64` 维归一化向量、32 个主题聚簇、`M = 6`、`M_max0 = 12`、`efConstruction = 48`、`efSearch = 12`、`k = 5`），将 1,024 个节点一对一映射到 4 MiB `/corpus.bin` 的 1,024 个 4 KiB 簇。经暴力精确近邻逐查询核验，覆盖的 9 条独立查询取得 **`Recall@5 = 1.0000`（45/45）**。

轨迹统计（[trace_manifest.json](data/fat32-hnsw-trace-qemu/trace_manifest.json)）：上层导航图（`L1+`）占 **`24.51%`**（251 次读），底层 `Layer 0` 占 **`75.49%`**（773 次读），平均每条查询触碰 **`115.44` 个唯一簇**（约 924 个数据扇区），其中 8 个入口/Hub 节点在 9 条查询中均被重复访问（9/9，Top-16 簇占 11.52%，Top-64 占 28.71%）。

```sh
python3 -B scripts/gen_hnsw_trace.py --write
python3 -B scripts/fat32_cache_bench.py --workloads all4 --out-dir docs/data/fat32-hnsw-trace-qemu
python3 -B scripts/plot_fat32_cache.py --input docs/data/fat32-hnsw-trace-qemu/results.json --out-dir docs/figures --prefix fat32-hnsw-trace-qemu
```

### QEMU 7 轮 AB/BA 与 9 点 × 7 轮容量消融（`2f101df`，308 行原始数据）

> **边界说明**：本组数据仅衡量真实 HNSW 搜索节点轨迹在 QEMU VirtIO-MMIO 上的存储层块提交与缓存命中率，**不包含向量距离计算，不代表端到端查询延迟或 VisionFive2 物理 SD 实测耗时**。

| 负载 | B0 (0 块) 整轮 ms / 读提交 | B1 (512 块) 整轮 ms / 读提交 | B1 命中率 / 降幅 | 1,024 块读提交 / 命中率 |
| --- | ---: | ---: | ---: | ---: |
| `hot_random` | 1006.07 / 17,408 | 395.50 / 1,145 | 93.42% / -93.42% | 1,129 / 93.51% |
| `hnsw_trace` | 1009.31 / 17,408 | 671.69 / 8,137 | 53.26% / -53.26% | **6,881 / 60.47%** |
| `uniform_random` | 1040.62 / 17,408 | 665.54 / 7,713 | 55.69% / -55.69% | 7,129 / 59.05% |
| `sequential` | 1033.10 / 17,408 | 684.94 / 8,201 | 52.89% / -52.89% | 8,201 / 52.89% |

**核心发现（LRU 扫描污染）**：尽管 `hnsw_trace` 的入口 Hub 节点跨查询复用率远高于均匀随机读，但在普通单队列 LRU 缓存下，容量处于 `64`（8,201 次）、`256`（8,177 次）和 `512` 块（8,137 次）时，其读提交**反而均高于 `uniform_random`**（8,137 / 7,977 / 7,713 次）。原因在于每条查询平均访问 `115.44` 个唯一簇（约 924 个数据扇区），缓存小于单次查询工作集时，底层 `Layer 0` 扩展会将刚读入的高频入口节点在下一条查询开始前冲出缓存；直到容量达到 `1,024` 块（512 KiB > 924 + 9 = 933 块）时，`hnsw_trace` 才骤降至 `6,881` 次（60.47%），反超 `uniform_random`。

### 大索引规模下 FAT32 元数据放大推演

| 索引文件规模 | 4 KiB 簇数 | 跨越 FAT 扇区 | 占 512 块缓存比例 | 单次读最少需槽位 |
| --- | ---: | ---: | ---: | ---: |
| 4 MiB（实测） | 1,024 | 9 | 1.76% | 17（8.5 KiB） |
| 64 MiB（推演） | 16,384 | 129 | 25.20% | 137（68.5 KiB） |
| 256 MiB（推演） | 65,536 | 513 | 100.20% | 521（260.5 KiB） |

上述两项证据直接导出三层递进优化顺序：① 零 `unsafe` FAT32 Extent 游程压缩（消除大索引元数据挤占）；② 同软件预算抗扫描双段替换（SLRU/2Q）+ `fadvise`（①② 已在下节区域赛真板落地）；③ 只读文件按需缺页 `mmap` + `MADV_WILLNEED` 批量预取（全国赛 N1）。

### VisionFive2 免重刷 `p5` 复现命令（可选真板采集）

```text
mmc dev 1
fatload mmc 1:3 0x60000000 focos-vf2.bin
setenv bootargs "focos.user-init=/sbin/fatbench -- --dev=mmcblk0p5 --workload=hnsw_trace --ab-rounds=7 --b0=0 --b1=512"
booti 0x60000000 - ${fdtcontroladdr}
```

[results.json](data/fat32-hnsw-trace-qemu/results.json) · [rounds.csv](data/fat32-hnsw-trace-qemu/rounds.csv) · [轨迹清单](data/fat32-hnsw-trace-qemu/trace_manifest.json) · [4 负载对照图](figures/fat32-hnsw-trace-qemu-comparison.svg) · [4 负载容量曲线](figures/fat32-hnsw-trace-qemu-capacity-curve.svg)

## 64 MiB 真实落盘 HNSW 三层零 `unsafe` 存储加速实验（VisionFive2 真板与 QEMU）

针对上节暴露的“大索引 FAT32 簇链元数据放大”与“单队列 LRU 扫描污染”两类存储层瓶颈，我们在保持 `kernel/src/block/` 与 `kernel/src/fs/` **0 `unsafe`、0 `#[cfg(target_arch)]`** 且不改动 `DwMshc` 单扇区轮询 PIO 驱动（`driver_buffer_bytes = 0`）的前提下，实现了三层正交存储加速机制，并通过静态 `#![no_std]` 用户态基准 `/sbin/hnswbench` 在 **VisionFive2 8 GiB 物理 SD 卡（`mmcblk0p5`）**与 **QEMU VirtIO-MMIO** 上完成严格同软件内存预算消融评估：

1. **FAT32 连续簇游程编码区间缓存（Extent Cache）**：`Fat32Fs` 用有序紧凑表 `Vec<ExtentCacheEntry>`（`ino: u64` + `Box<[(u32, u32)]>`）将连续簇链压缩为 `(start_cluster, len)` 游程切片（64 MiB 连续索引 `16,384` 簇压缩为 1 个元组仅 **`32 B`** 实际堆分配，并在多分区共享 `BlockCache` 下按各挂载实例差量聚合计入 `total_software_budget_bytes`），在 `write_at`、`truncate`、`unlink`、`rmdir`、`reap_unlinked`、`rename`、`unmount`、`Drop` 及块缓存冷重置代数递增时自动失效回退。
2. **双段抗扫描块缓存策略（`2Q` / `SLRU`）**：`BlockCache<D>` 维持 `size_of::<SlotMeta>() == 24` 不变，拆分为试用段（Probation）与保护段（Protected，容量上限 `3/4`）。`2q` 模式在启用时额外分配 1,024 项幽灵环（`8,192 B`），在无需应用提示的前提下识别并晋升重访的上层导航块；`slru` 模式不占幽灵环，配合读写提示直接隔离一次性扫描块。
3. **跨层只读提示透传（`fadvise64(POSIX_FADV_NOREUSE)`）**：系统调用 `nr::FADVISE64`（223）在 `OpenFileDescription` 记录 `noreuse_range`，经 `Filesystem::read_at_hinted` 将底层 `Layer 0` 叶子区间标记为 `ReadHint::NoReuse`（直接挂入 `SLRU` 试用段队尾优先淘汰），而上层导航节点与 FAT 元数据扇区保持 `ReadHint::Normal`。

### 64 MiB 三层 HNSW 磁盘索引与同预算约束

[scripts/gen_hnsw_index.py](../scripts/gen_hnsw_index.py)（固定种子 `0x202612080009cafe`）生成 64 MiB 落盘图文件 `/hnsw.idx`（`N = 16,384` 节点 × `4,096 B` 簇 = `67,108,864 B`，跨越 `129` 个 FAT 扇区；`D = 64` 维归一化 `f32` 向量，`8` 个 L2 超中心 + `64` 个 L1 主题 Hub + `16,312` 个 L0 叶子节点）。`/sbin/hnswbench` **不设任何跨查询用户态节点缓存**，每次节点访问均通过 `pread64` 实读 4 KiB 簇、校验魔数 `0x484E5357`、将访问节点 ID 与完整 4,096 B 节点数据混入 64 位 FNV-1a 校验和（核对离线真值 `0xba9e7ac680db24f0`）并现场执行 `f32` L2 距离计算；12 条跨主题交错查询（`efSearch = 9`）共读取 `824` 个节点簇（`L2/L1` 192 次、`L0` 632 次，平均每查询 `549.3` 个数据扇区），经暴力精确近邻核验固定达成 **`Recall@5 = 0.9667`（58/60）**。

为保证公平对比，开启加速后的 `B2/B3/B4` 均主动扣减数据缓存块数以覆盖新增元数据开销，确保**总软件内存预算严格不高于基线 `B1`**（VisionFive2 512 块基线为 `278,528 B`：`B2/B4` 取 `511` 块释放 `536 B > 32 B` Extent 表，总预算 `278,024 B`；`B3` 取 `495` 块释放 `9,112 B > 8,192 B` 幽灵环 + `32 B` Extent 表，总预算 `277,640 B`）。

### VisionFive2 8 GiB 物理 SD 卡 7 轮正反交错消融（`base=512`）

产物摘要：`focos-vf2.bin` SHA-256 `d20ab637b0cb5c76b297acc9147eb2c6db6716d4f2f86f92c5983ac1dc41b63f`，`hnsw.idx` SHA-256 `2bb2de0963f748f40e9d6e374062efe2ef5b8b99edadd557dca6c18673b60f4c`；奇数轮按 `B1→B2→B3→B4`、偶数轮按 `B4→B3→B2→B1` 运行，每项运行前卸载重挂并写 `cold` 清空缓存与统计（共 88 行校验通过，见 [脱敏串口证据](evidence/HNSW-001-20261222.txt)）。

| 模式 | 策略 / Extent / 提示 | 缓存块 | 总软件预算 | 缓存读请求 | 物理 SD 读提交 | 单查询 p50 ms (IQR) | 单查询 p95 ms | 12 查询总耗时 ms (IQR) | p50 加速比 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `b1_lru` | `lru` / 关 / 无 | 512 | 278,528 B | 112,888 | 6,721 | 640.54 (0.20) | 813.17 | 8,211.25 (2.70) | 1.00× |
| `b2_lru_ext` | `lru` / 开 (32 B) / 无 | 511 | 278,024 B | 6,721 | 6,657 (-0.95%) | 154.10 (0.23) | 184.05 | 1,954.17 (2.39) | **4.16×** |
| `b3_2q_ext` | `2q` (8 KiB) / 开 / 无 | 495 | 277,640 B | 6,721 | 5,825 (-13.33%) | 136.85 (0.03) | 167.01 | 1,728.34 (0.72) | **4.68×** |
| `b4_slru_fadv_ext` | `slru` / 开 / `NOREUSE` | 511 | 278,024 B | 6,721 | **5,441 (-19.04%)** | **121.54 (0.08)** | **147.71** | **1,619.73 (0.85)** | **5.27×** |

### VisionFive2 物理 SD 卡 5 点 × 3 轮容量曲线（129 个 FAT 扇区抖动悬崖）

| 基线容量 `base` | `b1_lru` 读提交 / 总耗时 ms | `b2_lru_ext` 读提交 / 总耗时 ms | `b3_2q_ext` 读提交 / 总耗时 ms | `b4_slru_fadv_ext` 读提交 / 总耗时 ms |
| ---: | ---: | ---: | ---: | ---: |
| `64` (34.8 KiB) | 112,888 / 36,270.74 | **6,721 / 1,968.92 (18.42×)** | 6,721 / 1,971.52 | 6,721 / 1,969.34 |
| `128` (69.6 KiB) | 112,888 / 36,289.34 | 6,721 / 1,969.04 (18.43×) | **6,081 / 1,799.17 (20.17×)** | 6,721 / 1,968.63 |
| `137` (75.5 KiB) | 6,721 / 8,217.09 | 6,721 / 1,969.30 | 6,081 / 1,799.97 | **6,017 / 1,779.53** |
| `256` (139.3 KiB) | 6,721 / 8,207.54 | 6,721 / 1,970.85 | 6,081 / 1,800.36 | **6,017 / 1,780.44** |
| `512` (278.5 KiB) | 6,721 / 8,210.56 | 6,657 / 1,953.79 | 5,825 / 1,727.30 | **5,441 / 1,619.08** |

- **消除大索引元数据悬崖与 CPU 链遍历开销**：在 `64` 与 `128` 块（`< 129` 个 FAT 扇区）下，`b1_lru` 每次 `pread64` 均在 FAT 链上发生循环逐出，产生 `112,888` 次物理 SD `CMD17` 读、耗时 **36.27 s**；`b2_lru_ext` 仅用 `32 B` 区间缓存即将物理读降至 `6,721` 次（**-94.05%**），总耗时降至 **1.97 s（提速 18.42×）**。即便在 `512` 块（FAT 扇区常驻缓存）下，省去每次 `pread64` 对 16,384 簇链的 `collect_chain` 遍历与 `106,167` 次块缓存查找，仍使 JH7110 真板单查询 p50 从 `640.54 ms` 降至 `154.10 ms`（**4.16×**）。
- **同预算抗扫描与跨层语义协同**：在 `512` 块预算下，单次查询平均读取 `549.3` 个扇区超出缓存总容量，`b2_lru_ext` 的上层 Hub 节点仍被 `Layer 0` 扫描冲刷；`b3_2q_ext` 在无任何应用提示且扣除 `17` 个数据块抵消 `8 KiB` 幽灵环的前提下，透明将物理 SD 读再降 **12.50%**（`p50 = 136.85 ms`）；`b4_slru_fadv_ext` 结合 `POSIX_FADV_NOREUSE` 免除了幽灵环空间扣减与二次冷未命中预热代价，物理 SD 读降至 **`5,441` 次（较 `B1` -19.04%、较 `B2` -18.27%）**，单查询 p50 达 **`121.54 ms`（较 `B1` 提速 5.27×）**。QEMU VirtIO-MMIO 对照集的控制器读提交在全部 20 个测点上与真板完全一致（`6,721 → 6,657 → 5,825 → 5,441`，`p50: 278.33 → 20.76 → 18.91 → 16.49 ms`）。

| VisionFive2 物理 SD · 64 MiB HNSW 四模式同预算消融 | VisionFive2 物理 SD · 64 MiB HNSW 容量曲线 |
| --- | --- |
| ![VisionFive2 HNSW 消融](figures/hnsw-storage-visionfive2-ablation.svg) | ![VisionFive2 HNSW 容量曲线](figures/hnsw-storage-visionfive2-capacity-curve.svg) |

### 复现与导入命令

```sh
# 1. 生成 64 MiB 索引与查询固件，运行 QEMU 全量基准并绘图
python3 -B scripts/gen_hnsw_index.py --out target/vf2/hnsw.idx --queries user/hnswbench/queries.rs
python3 -B scripts/hnsw_storage_bench.py --suite all --rounds 7 --curve-rounds 3 --out-dir docs/data/hnsw-storage-qemu
python3 -B scripts/plot_hnsw_storage.py --results docs/data/hnsw-storage-qemu/results.json --out-dir docs/figures --prefix hnsw-storage-qemu

# 2. 导入 VisionFive2 UART0 采集日志并重绘真板图表
python3 -B scripts/hnsw_storage_bench.py --from-serial-log target/evidence/vf2-hnsw-storage.log --out-dir docs/data/hnsw-storage-visionfive2
python3 -B scripts/plot_hnsw_storage.py --results docs/data/hnsw-storage-visionfive2/results.json --out-dir docs/figures --prefix hnsw-storage-visionfive2
```

```text
# VisionFive2 U-Boot 启动命令（p3 放入最新 focos-vf2.bin，p5 根目录放入 64 MiB hnsw.idx）
mmc dev 1
fatload mmc 1:3 0x60000000 focos-vf2.bin
setenv bootargs "rdinit=/sbin/hnswbench -- --dev=mmcblk0p5 --suite=all"
booti 0x60000000 - ${fdtcontroladdr}
```

[真板 results.json](data/hnsw-storage-visionfive2/results.json) · [真板 rounds.csv](data/hnsw-storage-visionfive2/rounds.csv) · [真板脱敏串口](evidence/HNSW-001-20261222.txt) · [QEMU results.json](data/hnsw-storage-qemu/results.json) · [QEMU 对照图](figures/hnsw-storage-qemu-ablation.svg) · [QEMU 容量曲线](figures/hnsw-storage-qemu-capacity-curve.svg)
