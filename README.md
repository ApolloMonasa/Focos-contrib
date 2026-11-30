# FocOS

FocOS（读作 Focus）是 Rust `no_std` 操作系统。我们要在 VisionFive2 上运行常用 Linux 程序，做好 FAT32 文件访问，再研究文件缓存如何帮助有限内存下的 AI 记忆检索。

## 区域赛要交什么

- **兼容性**：2025 初赛全部测试（原 11 组及比赛冻结版本 LTP），RISC-V 的 musl/glibc 都通过。
- **可用性**：vim 编辑保存，gcc 编译并运行新程序，make 完整与增量构建；在 QEMU RISC-V 和 VisionFive2 分别演示。
- **内核与存储**：真板自有设备驱动、内存与任务、用户态；FAT32 同步后重启读回。Ext4 后端运行历史原版镜像。
- **实验**：真板 FAT32 基线与缓存对照，有原始数据和可重画的图表。

准确范围见 [REGION-001](specs/REGION-001.md)。LoongArch 双平台、当届新增兼容测试、2026 复杂负载和真实磁盘 HNSW 查询留到全国赛。新目标工期风险较高，检查点见 [路线](docs/roadmap.md)。


## 当前到哪里了

main 已有 QEMU 启动、SBI 输出、关机和 CI。2026-11-05 的首次 VisionFive2 启动证据见 [PR #16](https://github.com/MindScrath/Focos/pull/16)，它不代表自有 UART/SD 已完成。

本分支新增：统一块设备接口与内存盘，开发机测试覆盖单块读写、边界和同步错误。运行 `make test` 单独验证；`make check` 同时执行这些测试和原有启动检查。内存盘不提供断电持久化，真实 SD 驱动另行实现。行为约定见 [HAL-001](specs/HAL-001.md)。

共享块接口检查按 [TEST-002](specs/TEST-002.md) 接收独立镜像模型，复用已知数据、边界、写后读和同步判据。当前仅完成 host 接入；有限读回观察不替代真实驱动、DMA 安全或重启持久化验收。

本分支已实现 [MM-001](specs/MM-001.md) 的页分配、回收与错误处理，并按 [MM-002](specs/MM-002.md) 接入 QEMU 真实内存，完成整页写入、读回、释放和再次分配。运行 `make test` 验证开发机行为，`make mm-smoke` 验证 QEMU 内存自检。

本分支新增可嵌套的本核临界区 `with_local_irqs_disabled`：保存并恢复 RISC-V `sstatus.SIE`，闭包只执行一次并透传返回值。单层/两层与初态开/关由 `make irq-smoke` 的 QEMU 状态自检核对；自检入口为仅限启动期的 `unsafe` 接口，`make test` 编译调用方验证此边界。编译器屏障的静态审阅和负例见[参考页](docs/reference/local-irq-critical-section.md)。真实定时中断屏蔽仍待 #2/#5 的时钟与异常入口联调。

本分支按 [MM-003](specs/MM-003.md) 实现 QEMU 内核 Sv39 分页，新增 `make vm-smoke` 验证非恒等地址写读、只读与不可执行保护、撤销、重映射及页表回收。接口与验收约定见[参考页](docs/reference/sv39-paging.md)，运行方法见[上手指南](docs/getting-started.md)。实现待人工审阅；用户态隔离与真板分页另行验收。

运行 `make user-vm-smoke` 可在单核 QEMU 中验证用户地址空间切换、内核对用户页的读写与取指保护、受控拷贝和表页回收。进入用户态后的硬件隔离由 #5 联调。行为约定见 [MM-004](specs/MM-004.md)。

测试接入目标已调整为提供官方测试入口，沿用比赛对应版本的脚本与原始输出；旧自研解析和判分路线已停用。范围与停用说明见 [TEST-001](specs/TEST-001.md)，后续工作见 [Issue #8](https://github.com/MindScrath/Focos/issues/8)。官方流程与小范围实验见[核查记录](docs/reference/official-test-entry.md)；宿主入口已可运行，当前 FocOS 在 1G 配置下会报告内存初始化失败。运行命令见规格，判分版本见 #48。

接下来：VisionFive2 启动、内存管理、任务与用户程序、SD 驱动、FAT32。它们目前都还没有验收通过。历史官方测例和性能实验也还没有运行结果。

**历史测试、开发工具和文件系统性能均无通过成绩。** 本页目标不是已有功能。

## 第一天怎么做

1. 按 [上手指南](docs/getting-started.md) 运行 `make check`，看到 `PASS: BOOT-001`。
2. 从 [任务导航](docs/backlog.md) 找到对应 Issue，认领一小步并约队友审阅。
3. 用 [SPEC 模板](specs/TEMPLATE.md) 约定行为，按 [六步 SOP](docs/collaboration.md) 实现并提交 PR。

| 想了解什么 | 去哪里 |
| --- | --- |
| 分层与平台扩展 | [架构与职责](docs/architecture.md) · [平台推进顺序](docs/roadmap.md#多平台怎样推进) |
| 测试版本和通过标准 | [功能验证](docs/verification.md) |
| 缓存实验与图表 | [性能实验](docs/benchmarks.md) |
| 赛规、来源与 AI 记录 | [来源](docs/references.md) · [AI 使用](docs/ai-usage.md) |

## 仓库结构

代码看 `kernel/`，规格看 `specs/`，操作入口看 `docs/`，按模块职责组织如下（仅维护顶级模块概览）：

```text
Focos/
├── README.md                          # 项目首页与模块导航
├── AGENTS.md                          # 冲刺期开发、依赖复用与协作约定
├── Makefile                           # 构建、检查、QEMU 冒烟与官方测试入口
├── Cargo.toml / Cargo.lock            # Rust 工作区与依赖锁定
├── rust-toolchain.toml                # 固定 Rust 版本、组件与目标
├── kernel/                            # Rust no_std 内核
│   ├── Cargo.toml / build.rs          # 内核构建与平台配置
│   └── src/                           # arch（架构）/ platform（板级）/ drivers（驱动）/ mm / block / hal
├── scripts/                           # 官方测试入口（official_test.py）、QEMU 冒烟与构建检查脚本
├── specs/                             # 核心规格与区域赛交付范围（REGION-001 / TEST-001 等）
├── tests/                             # 往届测例清单与固定来源提交
└── docs/                              # 上手指南、架构设计、路线、实验与参考资料
```

固定约定：Rust 内核；FAT32 基础与缓存研究；硬件差异按架构、板级、驱动分层，通过统一接口提供给公共内核；公有 upstream + 成员 fork + PR；保持 `main` 可构建。GitHub 不能替代赛方 GitLab 提交；个人资料与凭据不入库。
