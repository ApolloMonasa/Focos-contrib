# 区域赛：做成能用的内核

2026-11-18 扩围：区域赛从“基础文件闭环”提高到 **2025 初赛全部测试（含比赛 LTP）通过 + vim/gcc/make 可用**。准确验收边界只维护在 [REGION-001](../specs/REGION-001.md)。

## 最终演示

VisionFive2 启动 → vim 编写 C 程序 → make 调用 gcc 编译、链接 → 运行新程序 → 保存文件并同步 → 重启读回。随后展示 QEMU 的完整测例结果和真板 FAT32 缓存对照。

FAT32 是基础与研究对象；Ext4 用于历史原版镜像。动态链接、线程、信号、mmap、管道、终端和网络兼容都进入区域赛范围，不能继续列为全国赛以后再做。

## 冲刺里程碑（2026-11-30 重排）

各阶段优先复用成熟的 `no_std` 库，以可重复的用户操作检验内核能力。下表列出目标日期和阶段成果，实际进度见 [Milestones](https://github.com/MindScrath/Focos/milestones) 与[任务导航](backlog.md)。

| 里程碑 | 目标日期 | 阶段成果与待办 | 任务与记录 |
| --- | --- | --- | --- |
| M0 底座重构 | 11/30 | 接入官方入口，QEMU 128M/1G 共用动态内存探测与 Sv39 页表。 | [PR #64](https://github.com/MindScrath/Focos/pull/64) · [PR #69](https://github.com/MindScrath/Focos/pull/69) |
| M1 用户态 | 12/06 | 挂载 Ext4 与 FAT32，双 libc basic 各 32/32，建立[差距表](reference/m1-gap-report.md)。 | [#5](https://github.com/MindScrath/Focos/issues/5) · [#7](https://github.com/MindScrath/Focos/issues/7) · [#8](https://github.com/MindScrath/Focos/issues/8) · [#22](https://github.com/MindScrath/Focos/issues/22) |
| M2 兼容与工具 | 12/13 | 完成原 11 组分项核查与 [LTP 扫描](reference/issue23-ltp.md)，跑通 [QEMU 工具链](reference/tools-baseline.md)。 | [#4](https://github.com/MindScrath/Focos/issues/4) · [#23](https://github.com/MindScrath/Focos/issues/23) · [#24](https://github.com/MindScrath/Focos/issues/24) · [#25](https://github.com/MindScrath/Focos/issues/25) · [#95](https://github.com/MindScrath/Focos/issues/95) |
| M3 真板与存储 | 12/17 | 完成冷启动、p5 断电读回、[七轮缓存实验](benchmarks.md)与 [p6 工具复验](evidence/TOOLS-001-20261220.txt)。 | [#2](https://github.com/MindScrath/Focos/issues/2) · [#3](https://github.com/MindScrath/Focos/issues/3) · [#4](https://github.com/MindScrath/Focos/issues/4) · [#6](https://github.com/MindScrath/Focos/issues/6) · [#9](https://github.com/MindScrath/Focos/issues/9) · [#25](https://github.com/MindScrath/Focos/issues/25) |
| M4 冻结与交付 | 12/20 | 双许可证、[区域赛设计文档 PDF](../区域赛文档.pdf)、[64 MiB HNSW 真板存储加速](benchmarks.md)、真板交互与构建加速（[#169](https://github.com/MindScrath/Focos/issues/169)）及[配套设计报告](design-report.md)/[教学实验](teaching-labs.md)/[答辩指南](demo-and-defense.md)已交付，待独立复现、封存并提交。 | [#10](https://github.com/MindScrath/Focos/issues/10) · [#169](https://github.com/MindScrath/Focos/issues/169) · [PR #148](https://github.com/MindScrath/Focos/pull/148) · [PR #163](https://github.com/MindScrath/Focos/pull/163) · [PR #165](https://github.com/MindScrath/Focos/pull/165) · [PR #166](https://github.com/MindScrath/Focos/pull/166) |

M0 至 M3 的阶段工作已完成。真板启动与存储记录采于 12/18，工具复验采于 12/20。冻结盘仍有[未达标项](verification.md)，阶段完成不能视为全套通过。

三人按“执行与兼容（Trap/进程/Syscall/ABI）”“存储与设备（VirtIO/Ext4/VFS/FAT32/缓存）”“真板与测试（VF2/工具/官方测试回归）”并行推进，具体认领与阻塞以 Issue 为准。

## 多平台怎样推进

区域赛先验证“同架构换板”，全国赛再验证“跨架构复用”。架构设计见 [分层图](architecture.md)，各环境独立保留结果；下面是验收计划，尚不是通过记录。

| 顺序与环境 | 先补什么 | 该环境的验收门槛 |
| --- | --- | --- |
| 1. QEMU RISC-V | 将固定机器配置归入板级边界；接入 CPU 与驱动接口 | 启动、内存、异常/时钟、任务、块设备；完整兼容目标仍按 REGION-001 |
| 2. VisionFive2 | 固件入口、RAM/保留区、设备时钟/复位、UART/SD 和 DMA 能力 | 冷启动、自有设备读写、用户态、文件同步重启；工具与性能按 REGION-001 |
| 3. QEMU LoongArch | 第二套页表/上下文/ABI；按机器配置接入中断控制器和存储传输 | 独立构建启动、用户隔离、任务与 ABI、同一套文件系统行为回归 |
| 4. 星云 2K1000LA | 实板固件、内存、控制器及连接信息逐项核对 | 同类 CPU/设备冒烟与真板文件闭环；再推进全国赛兼容与性能目标 |

1 与 2 可按模块并行推进；3 先复用公共内核，4 再补板级与驱动差异，不能从 QEMU 成功推定真板支持。星云板的启动协议、存储控制器、DMA 一致性与固件版本须由 #11 调查后锁定，当前不预设它与 QEMU 相同。

每个平台依次提交：资源清单与 SPEC → 最小启动/内存 → 轮询时钟/异常入口 → 控制器与设备 → 上下文/任务 → 用户态和存储回归。每步先写失败测试，再实现；不为尚未接入的平台设置必过 CI。已有目标继续回归，新目标能构建和运行后再加入 CI；板上日志独立归档。

设计审查检查三个替换场景：换同架构板型只补板级/设备差异；换 CPU 补架构/ABI、机器资源及必要设备驱动，保留公共策略；换存储控制器保留 BlockDevice 与 FS/VFS。若公共策略必须识别板名，先修改边界 SPEC 再继续。

## 检查点与风险控制

11/30 盘点时项目仅具备底座启动能力，尚无兼容性运行成绩；20 天内全量冲刺 REGION-001 属高风险目标。各检查点以真实可运行的垂直证据为准：

| 检查点 | 要拿出的证据 | 落后时怎么处理 |
| --- | --- | --- |
| 12/06（M1） | QEMU 1G 挂载官方 Ext4 镜像，跑通 `basic` 并输出原 11 组差距表 | 暂停非阻塞优化，全员集中打通首个用户态程序闭环 |
| 12/13（M2） | 原 11 组 + LTP 扫描结果、`vim`/`gcc`/`make` 闭环记录 | 集中修高影响 syscall 阻塞；不靠删用例美化通过率 |
| 12/17（M3） | VisionFive2 真板闭环、FAT32 同步重启校验与 ≥7 轮缓存对照数据 | 如仍未达标，明确缺项并与负责人确认交付取舍 |
| 12/20（M4） | 可复现候选版本、文档与许可齐备 | 留至 12/24 向赛方指定 GitLab 仓库提交的缓冲期 |

缩减范围必须显式修改 REGION-001 并经负责人确认；不能删掉失败用例使通过率好看。截止日期依据见 [来源](references.md)。

## 研究主线与全国赛

AI 记忆检索是应用动机：索引放不进内存时，文件访问是否成为瓶颈？区域赛先用正确系统与缓存数据回答存储问题；普通 LRU 是对照，不直接称为算法创新。

区域赛在完成 1,024 簇 HNSW 节点轨迹回放（复现 LRU 扫描污染）的基础上，已落地零 `unsafe` 三层存储加速（FAT32 连续簇 Extent 缓存 + `2Q`/`SLRU` 双段抗扫描替换 + `fadvise64(POSIX_FADV_NOREUSE)`），并在 VisionFive2 物理 SD 卡 64 MiB 落盘图索引上完成同软件预算端到端实测。全国赛推进 LoongArch/星云板、当届新增兼容测试（含 LTP 版本差异）、2026 CAgent/BuildStorm 参考任务，以及只读文件按需缺页 `mmap` + `MADV_WILLNEED` 预取与双物理板在同召回率、同总内存预算下的端到端对比。
