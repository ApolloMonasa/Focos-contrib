# FocOS 操作系统教学实验

三个实验分别回答三个可以直接观测的问题。一个持续计算的进程为何会让出 CPU？文件写入成功后，怎样确认数据已经落盘？缓存只增加一个扇区，为什么可能省去近一半读请求？

按[上手指南](getting-started.md)准备环境，在仓库根目录操作，三项基础实验均可用 QEMU 和归档数据完成。

## 实验一　陷入、系统调用与抢占调度

### 目标与原理

用户程序主动发起系统调用时，处理器会陷入内核。即使程序一直在计算，定时中断也能让内核重新获得控制权。两条路径都需要保存被打断任务的上下文，返回用户态时却可能恢复另一个任务。

本实验先用父子进程的退出顺序和抢占计数判断中断是否生效，再用同优先级任务的执行序列检查排队规则。仅观察到任务切换，还无法判断队列次序是否正确。

### 源码导读

从 [trap.S](../kernel/src/arch/riscv64/trap.S) 的寄存器保存和恢复，跟到 [trap.rs](../kernel/src/arch/riscv64/trap.rs) 的陷入原因分派。读 [sched.rs](../kernel/src/sched.rs) 的队列操作和 [rt_prio.rs](../kernel/src/process/rt_prio.rs) 的实时优先级规则。对照 [boardcheck](../user/boardcheck/main.rs) 的 `timer_check` 与 [sched_diff.rs](../tests/process/sched_diff.rs) 的降级用例。

### 动手与观测

```sh
make vf2-smoke
grep -E 'timer: pending masked and delivered|BOARDCHECK_TIMER_OK|FocOS tasks: preemptions=' target/evidence/vf2-qemu-sim.log
make build
python3 -B scripts/sched_diff_smoke.py
```

1. **确认发生抢占。** 第一行标记说明被屏蔽的挂起中断在恢复后送达。父进程 `fork` 后在用户态忙等，间隔调用时钟查询与非阻塞 `wait4`，保持可运行。子进程须获得 CPU 并以 23 退出。记录 `BOARDCHECK_TIMER_OK` 和本次 boardcheck 的正数 `preemptions`。后续磁盘测试实例的计数可以为零。双核启动仲裁后由单核调度。
2. **核对队列与权限。** `make build` 准备默认 QEMU 内核。脚本应报告 `57/57` 和 `FocOS only`。检查 `target/evidence/sched-diff/result.json`。同级 `SCHED_FIFO` 按先来先服务，`SCHED_RR` 在 FocOS 使用 10 ms 时间片。契约检查轮转和时间片为正。非特权任务的 `RLIMIT_RTPRIO` 上限为 20 时可设 20，设 21 应返回 `EPERM`。
3. **可选的双内核复跑。** 将[参考版本](design-report.md)的 RISC-V Linux Image 放在 `/tmp/focos-linux-Image`，先比摘要，再执行下列命令。脚本把同一静态 ELF 分别交给两套内核，预期 `0 differences`。先保存上次的结果文件。

```sh
sha256sum /tmp/focos-linux-Image
python3 -B scripts/sched_diff_smoke.py --linux-kernel /tmp/focos-linux-Image
```

### 思考与进阶

假设新优先级的队列里已有一个等待者。按 POSIX.1-2008，正在运行的任务主动降级时进入新同级队首，而等待中的任务改变优先级后进入新队尾。画出两条队列，再尝试把运行态降级改为入队尾。重新构建并复跑，检查 `self_demote_to_equal_peer` 的顺序是否仍为 `132`，记录首个差异后恢复修改。

### 教学改进

在调度日志之外提交一份含执行顺序、权限反例和返回码的契约记录。同一程序跨内核运行，可区分中断没有送达、队列次序错误和调用权限不足。

## 实验二　从文件调用到扇区落盘与断电读回

### 目标与原理

一次写入返回成功时，控制器可能仍在等待存储卡完成内部操作。要判断文件能否在断电后恢复，还需要确认同步没有报错，并在重新上电后沿目录项和文件分配表（FAT）中的簇链找到原来的数据。

本实验以一个 24,576 B 文件为例，依次记录用户调用、设备提交和重新挂载后的读回内容。QEMU 两次独立启动用于复现文件系统行为，物理断电环节则对照真板记录。

### 源码导读

1. [sdcheck](../user/sdcheck/main.rs) 发起打开、写入、同步和卸载。[syscall.rs](../kernel/src/process/syscall.rs) 进入虚拟文件系统（VFS）的[挂载解析](../kernel/src/fs/vfs/mod.rs)、[描述符操作](../kernel/src/fs/vfs/fd.rs)和 [FAT32 适配器](../kernel/src/fs/vfs/fat32_adapter.rs)。
2. [fat32.rs](../kernel/src/fs/fat32.rs) 更新数据簇、簇链和目录项。[块接口](../kernel/src/block.rs)、[写穿缓存](../kernel/src/block/cache.rs)和[分区切片](../kernel/src/block/sparse.rs)把请求交给 [VirtIO](../kernel/src/drivers/virtio_blk.rs) 或 [DwMshc](../kernel/src/drivers/dw_mshc.rs)。
3. 打开[块层单测](../kernel/src/block/tests.rs)，找到 `failed_sync_reaches_caller_and_can_be_retried`，标出错误如何返回调用者。

### 动手与观测

```sh
make smoke
make vf2-smoke
cargo test --locked -p focos-kernel --lib block::
make process-smoke
```

- **跨实例读回**　`make smoke` 检查 128M、1G 启动和 VirtIO 落盘。`make vf2-smoke` 在两个独立 QEMU 实例间只共享临时 FAT32 盘。先看终端 `SDCHECK_FAT32_WRITE_SYNC_OK dev=vda2 bytes=24576`，再看 `SDCHECK_FAT32_VERIFY_OK dev=vda2 bytes=24576`。对照 `payload` 标出 `open/write/fsync`、关闭、重命名、`sync`、`umount2` 和只读校验的位置。
- **错误传播**　在单测中找出写穿失败使旧槽失效、同步失败后仍可重试的两个用例。`make process-smoke` 卸载临时 **Ext4** 盘后，宿主 `e2fsck -fn` 应报告一致，`debugfs` 读回映射写入的字节和时间戳。FAT32 的证据是跨实例文件读回。
- **控制器完成状态**　对照[物理 SD 记录](evidence/IO-FS-001-20261218.txt)。CPU 轮询搬运（PIO）结束时卡可能仍忙。`CMD24` 写后等 `DAT0` 释放，`flush` 再查 `DATA_BUSY` 和 `CMD13`。检查整盘和 p3 裸写被拒、写提交为零。p3 为 FAT16，挂载报 `EINVAL`。在 p5 找到写同步、断电 5 秒和冷启动验证三段。
- **排除软件缓存干扰**　对应真板操作为 `echo cold > /sys/block/mmcblk0/reset`，`sdcheck` 验证模式自动执行。物理断电消除上次运行的易失状态，冷重置再清除本次启动已装入的软件块和计数，排除读回命中缓存。卡内缓存不受此命令控制。上板前先读[专用分区要求](visionfive2.md)。

### 思考与进阶

若 p5 与 p3 重叠，仅检查分区号会破坏什么？画出 GPT 主头、主表、备份表和备份头，解释为何要校验头表、预留备份空间并排除整表重叠。再用宿主测试构造根卷同区间别名，断言父子切片无法绕过保护，且整盘和 p1 到 p4 始终只读。不要在实卡上制造坏表。

### 教学改进

从模拟盘走到真实控制器，分别提交成功读回和拒绝误写两份证据。公共块层与文件系统层保持 0 unsafe，学生可在宿主注入错误，观察一次写失败如何影响后续读取。

## 实验三　FAT32 缓存容量消融与 16 → 17 块阶跃

### 目标与原理

顺序读取文件时，数据扇区只访问一次，定位数据所需的 FAT 扇区却会反复出现。最近最少使用（LRU）策略每次淘汰最久未访问的扇区，因此能否命中取决于两次访问之间有多少个不同的扇区进入缓存。

固定文件和请求序列，只改变缓存容量。先画出连续两次读取的扇区序列，预测第 17 个槽位会保住哪些扇区，再用控制器提交计数检验预测。

### 源码导读

[cache.rs](../kernel/src/block/cache.rs) 用哈希查找、双向索引排序。[sysfs.rs](../kernel/src/fs/sysfs.rs) 暴露容量和计数。[fatbench](../user/fatbench/main.rs) 负责冷重置与计时，[采集脚本](../scripts/fat32_cache_bench.py) 排列轮次，[绘图脚本](../scripts/plot_fat32_cache.py) 读取结果。

### 动手与观测

先重绘两平台的对照图和容量曲线。四次 `cmp` 无输出且退出码为 0 表示与归档图逐字节相同。

```sh
python3 -B scripts/plot_fat32_cache.py --input docs/data/fat32-cache-visionfive2/results.json --out-dir /tmp/focos-lab3-figs
python3 -B scripts/plot_fat32_cache.py --input docs/data/fat32-cache-qemu/results.json --out-dir /tmp/focos-lab3-figs
for f in /tmp/focos-lab3-figs/fat32-cache-*.svg; do
    cmp "$f" "docs/figures/${f##*/}"
done
```

下面的命令在 QEMU 快跑一轮，筛出顺序读记录。若要重新采集完整结果，另选新输出目录并仅保留 `--out-dir` 参数即可按默认 7 轮复跑。宿主用 `--rounds` 和 `--capacity-curve`，板上程序才用 `--ab-rounds` 和 `--schedule`。

```sh
python3 -B scripts/fat32_cache_bench.py --out-dir /tmp/focos-lab3-qemu --rounds 1 --curve-rounds 1 --capacity-curve 0,16,17,512
python3 - <<'PY'
import csv
keys = 'bcache_blocks cache_read_hits cache_read_misses cache_evictions ctrl_read_submissions'.split()
print(*keys)
with open('/tmp/focos-lab3-qemu/rounds.csv') as f:
    for row in csv.DictReader(f):
        if row['workload'] == 'sequential':
            print(*(row[k] for k in keys))
PY
```

`fatbench` 写 `/sys/block/vda/cache_blocks` 调容，挂载打开后向 `reset` 写 `cold`，从 `stats` 读取命中、未命中、逐出和控制器读提交。输出中 0 和 512 各出现多次，因为配对组和容量组都使用这两个配置。先比较 16 与 17 块的命中数和提交数，再按下表推导原因。快跑没有采集的容量点可查七轮归档。

| 容量 | 访问次序与预期 |
| --- | --- |
| 0 块 | 264 MiB FAT32 卷上，4 MiB `/corpus.bin` 从簇 3 起，1,024 个簇的表项跨 9 个 FAT 扇区。每次 `pread64` 读 4 KiB，遍历 9 个 FAT 扇区后读 8 个数据扇区。直通共 1,024 × 17 = 17,408 次提交 |
| 4、8、16 块 | 重访首个 FAT 扇区前已有 16 个其他扇区进入。装回首块又逐出下一块，形成循环扫描抖动。命中率 0.00%，仍提交 17,408 次。哈希与逐出增加开销，真板 16 块比直通慢约 8–9 ms |
| 17 块 | 多 512 B 后数据容量为 8.5 KiB，9 个 FAT 扇区常驻。顺序读只需 9 + 8,192 = 8,201 次提交，下降 52.89% |
| 17 至 1,024 块 | 各测点顺序读均为 8,201 次。单遍数据无重用，随机负载则可能再次访问同一数据块 |

对照[七轮数据](benchmarks.md)。热点随机读在 VisionFive2 物理 SD 上整轮中位数提速 6.45x，QEMU VirtIO 的单请求中位延迟改善 2.53x。减少提交能节省介质等待时间。两者统计量不同，只比较各自基线，不能直接相除。单轮结果可以检验提交次数的推导，性能结论需以多轮统计为准。

### 思考与进阶

把容量表改为 `15,16,17,18`，保持请求数和种子不变。再比较热点读和顺序读，解释为何前者在更大容量上仍有收益。若额外缓存簇链，应把多少内存加入软件预算？

### 教学改进

用 AB/BA 交替运行直通和缓存两种配置，降低先后顺序影响。用相差一个扇区的曲线和提交数检验推导。这里是 LRU 循环扫描退化，区别于增加页框反而增加缺页的 Belady 异常。
