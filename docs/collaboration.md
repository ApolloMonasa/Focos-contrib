# 冲刺期协作流程

为保证 2026-12-20 区域赛候选版本交付，仓库自 2026-11-30 起采用**轻量冲刺流程**（垂直打通优先、最小化流程内耗）：

| 步骤 | 作者做什么 | 验收重点 |
| --- | --- | --- |
| 1 认领 | 在对应 Issue 设 Assignee，简述本次垂直切片目标 | 避免重复实现，明确模块边界 |
| 2 实现 | 优先复用成熟 `no_std` crate，聚焦内核主干、FAT32 与块缓存 | 不为 host mock 堆砌重型抽象或固定容量上限 |
| 3 验证 | 运行 `make check` 与对应 QEMU/真板实测（含官方测试入口） | 如实记录结果与限制，不伪造通过 |
| 4 提 PR 与合入 | 填 PR 模板附实测证据，CI `bootstrap` 通过后快速 squash 合入 | 保持 `main` 始终可构建，同步更新 Issue/Milestone |

> 取消纯 SPEC 前置 PR 流程：行为与接口说明直接写在代码注释、PR 描述或按需精简更新已有 SPEC；不再要求每次增删文件手工维护 `README.md` 逐文件目录树。

## 分支与依赖复用约定

- 从最新 `upstream/main` 切出短分支（`feat/编号-主题`、`fix/编号-主题`、`docs/主题`），推到个人 fork 后向 `MindScrath/Focos:main` 提 PR。
- **依赖复用边界**：堆分配、设备树解析、ELF 解析、VirtIO、VF2 SD、Ext4、TCP/UDP 回环等通用基础设施优先引入成熟 `no_std` crate（参考 [AGENTS.md](../AGENTS.md)），引入前核对开源许可并在 [sources/references](references.md) 记录来源；自研精力集中在内核主干（MM/Trap/进程/Syscall/VFS）、FAT32 与通用块缓存。

## 测试与 CI 门禁

| 改动类型 | 必要验证 |
| --- | --- |
| 纯算法与边界模块（分配器、FAT32 解析、缓存策略） | 轻量 host 单元测试 |
| Trap、进程、Syscall、驱动、Ext4/VFS、用户态兼容 | QEMU 实测与官方测试入口（`scripts/official_test.py`） |
| 真板驱动、持久化与块缓存实验 | VisionFive2 板上冷启动实测与配对原始数据 |

- 当前 CI 门禁（`bootstrap`）执行 `make check` 与 `make vf2-smoke`：覆盖格式、`clippy -D warnings`、Rust/Python 单测、RISC-V 双平台构建及 QEMU `128M`/`1G`/双核真板镜像启动与持久化冒烟。
- `main` 分支保留 `bootstrap` 必过检查，并已将 `enforce_admins` 设为 `false`，常规自验通过的 PR 可由管理员快速合入，不因多人排队审批阻塞主干；所有最终交付仍由团队成员人工复核负责。

## 性能回归与提交边界

- 性能结论必须保留提交 SHA、设备/镜像、命令与 7 轮配对原始数据；写回计时含同步，失败脏块不得丢弃。
- 个人资料、凭据与本地研究目录严禁入库；重要 AI 辅助改动在 [ai-usage.md](ai-usage.md) 记录。
