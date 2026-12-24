# 任务导航

先看 [开放任务](https://github.com/MindScrath/Focos/issues?q=is%3Aissue%20is%3Aopen)、[未认领任务](https://github.com/MindScrath/Focos/issues?q=is%3Aissue%20is%3Aopen%20no%3Aassignee) 或 [Milestones](https://github.com/MindScrath/Focos/milestones)。负责人、当前进度、依赖与 PR 记录统一维护在 Issue；认领前先读正文及最新讨论。

## 按里程碑与模块找 Issue

| 里程碑 | 模块 | 任务入口 | 核心职责与依赖策略 |
| --- | --- | --- | --- |
| M0 | 启动底座 | [PR #69](https://github.com/MindScrath/Focos/pull/69) | 通过设备树识别内存，建立堆、页帧分配器与 Sv39 页表。 |
| M1 | 用户程序 | [#5](https://github.com/MindScrath/Focos/issues/5) | 从陷入入口追踪 ELF 加载、进程与管道。 |
| M1 | 虚拟磁盘与文件 | [PR #71](https://github.com/MindScrath/Focos/pull/71) · [#22](https://github.com/MindScrath/Focos/issues/22) · [#7](https://github.com/MindScrath/Focos/issues/7) | 通过 VirtIO 和 VFS 访问可读写 Ext4 镜像。 |
| M1 | 官方入口 | [#8](https://github.com/MindScrath/Focos/issues/8) | 按组运行两套 C 库测例，核对判分并清理后台进程。 |
| M2 | 内存与运行时 | [#4](https://github.com/MindScrath/Focos/issues/4) · [#23](https://github.com/MindScrath/Focos/issues/23) · [#95](https://github.com/MindScrath/Focos/issues/95) | 核对按需映射、动态链接、线程、信号与隔离语义。 |
| M2 | 回环网络 | [#24](https://github.com/MindScrath/Focos/issues/24) | 用 iperf 和 netperf 验证双栈回环路径。 |
| M2–M3 | 系统内开发 | [#25](https://github.com/MindScrath/Focos/issues/25) | 在 QEMU 与真板验证编辑、编译和增量重建。 |
| M3 | 真板启动与 SD | [#2](https://github.com/MindScrath/Focos/issues/2) · [#3](https://github.com/MindScrath/Focos/issues/3) · [#4](https://github.com/MindScrath/Focos/issues/4) | 核对内存交接、自有驱动和分区写保护。 |
| M3 | FAT32 与缓存 | [#6](https://github.com/MindScrath/Focos/issues/6) · [#9](https://github.com/MindScrath/Focos/issues/9) | 验证断电读回，比较直通与写穿并测量容量阈值。 |
| M4 | 冻结与交付 | [#10](https://github.com/MindScrath/Focos/issues/10) · [#169](https://github.com/MindScrath/Focos/issues/169) · [PR #148](https://github.com/MindScrath/Focos/pull/148) · [PR #163](https://github.com/MindScrath/Focos/pull/163) · [PR #165](https://github.com/MindScrath/Focos/pull/165) · [PR #166](https://github.com/MindScrath/Focos/pull/166) | 双许可证、评审设计文档 PDF、三层零 `unsafe` HNSW 存储加速真板实测、真板交互与系统内构建加速（#169）及配套报告/教学实验/答辩指南已交付，待答辩材料收口、封存候选版并同步至赛方指定 GitLab 仓库。 |
| N1 | 全国赛扩展 | [#11](https://github.com/MindScrath/Focos/issues/11) · [#12](https://github.com/MindScrath/Focos/issues/12) | 移植 LoongArch 与星云板，验证扩展负载、按需缺页文件映射与双板向量检索对比。 |

M0 至 M3 已完成阶段检查，完整兼容性仍有[未达标项](design-report.md#35-未达标项与已知边界)。M4 复核从[区域赛完整设计文档（PDF）](../区域赛文档.pdf)、[上手指南](getting-started.md)、[教学实验](teaching-labs.md)和[答辩演示](demo-and-defense.md)进入。

## 接口先找谁确认

平台与设备按 [架构交接](architecture.md) 分工：CPU 机制归 `arch`，板级资源与装配归 `platform`，控制器操作归 `drivers`；公共文件系统通过统一接口使用设备。跨层接口在 Issue 中快速对齐后直接推进实现。

## 怎样开始一次交付

在对应 Issue 认领任务，按 [AGENTS.md](../AGENTS.md) 与 [冲刺期协作流程](collaboration.md) 直接以“代码 + 简要 PR 说明 + QEMU/真板实测证据”交付，不再要求先提纯 SPEC PR。交付范围见 [REGION-001](../specs/REGION-001.md)，里程碑安排见 [路线](roadmap.md)。
