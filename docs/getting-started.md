# 第一天：运行 → 认领 → 提交

先通过开发机测试和 QEMU 128M / 1G 启动检查，再认领一个当前里程碑任务直接推进。

## 1. 准备环境

需要 Linux、Git、rustup、make、sed、Python 3 和 QEMU RISC-V。开发机测试还需要本机 C 链接工具（`cc`）。Ubuntu / Debian 安装示例：

```sh
sudo apt update
sudo apt install -y git build-essential binutils sed python3 qemu-system-misc
```

按 [rustup 官方说明](https://www.rust-lang.org/tools/install) 安装 Rust 管理器。仓库的 `rust-toolchain.toml` 固定工具链；首次运行会自动下载。Fedora 使用对应系统包；WSL2 可用于 QEMU 开发，板卡连接需另配。

## 2. 获取并运行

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

`make check` 会依次执行格式检查、Clippy、Rust/Python 单元测试、RISC-V 裸机编译，以及 QEMU `128M`/`1G` 双配置启动与 VirtIO-MMIO 块设备读写落盘冒烟。全部通过时终端会显示 `PASS: BOOT-001 (128M, ...)`、`PASS: BOOT-001 (1G, ...)` 与 `PASS: IO-001 virtio-blk (...)`，日志保存在 `target/evidence/`（含 `blk-qemu-rv.log`）。

| 命令 | 用途 |
| --- | --- |
| `make build` | 编译 `riscv64gc-unknown-none-elf` release 内核 |
| `make fmt` / `make lint` | 格式检查与 riscv64 / host Clippy（`-D warnings`） |
| `make test` | 运行 Rust 开发机单测与 `scripts/test_*.py` |
| `make smoke` | 在 QEMU `128M`/`1G` 下运行启动冒烟，并验收 VirtIO-MMIO 块设备读写落盘（[scripts/smoke.py](../scripts/smoke.py)） |
| `make check` | 一次性执行 `fmt` + `lint` + `test` + `smoke` |

运行官方 2025 测试镜像入口见 [scripts/official_test.py](../scripts/official_test.py) 与 [官方入口核查记录](reference/official-test-entry.md)。

| 遇到问题 | 先检查 |
| --- | --- |
| 找不到 QEMU | `qemu-system-riscv64 --version` |
| Rust 下载失败 | 网络与 rustup 安装 |
| 格式不对 | `cargo fmt --all` 后查看 diff |
| Clippy 报错 | 按 `make lint` 输出修复后复跑 |
| 开发机测试找不到链接器 | 运行 `cc --version`，缺失时安装 `build-essential` |
| 启动超时 | 查看 `target/evidence/boot-qemu-rv-*.log` 中的完整命令与串口输出 |

## 当前 QEMU 平台运行配置

| 项目 | 实际配置及来源 |
| --- | --- |
| 工具链与目标 | [rust-toolchain.toml](../rust-toolchain.toml)：Rust 1.99.0，`riscv64gc-unknown-none-elf` |
| 板型与加载布局 | `qemu_riscv64`；[linker.ld](../kernel/src/platform/qemu_riscv64/linker.ld)，加载地址 `0x80200000` |
| 机器与内存 | `-machine virt -smp 1`；通过 `fdt` 从 DTB 动态读取 RAM，默认同时验证 `-m 128M` 与 `-m 1G` |
| 固件与控制台 | `-bios default -nographic -no-reboot`，内核经 SBI 输出 |
| 内存底座 | 16 MiB `buddy_system_allocator` 堆 + O(1) 页帧分配器 + Sv39 页表（2 MiB 大页恒等映射 RAM，高地址映射 MMIO） |

## 3. 提交 PR

1. 从 [任务导航](backlog.md) 或 [Milestones](https://github.com/MindScrath/Focos/milestones) 认领一个 Issue。
2. 直接实现功能与必要验证（以真实 QEMU 测例/冒烟为主，纯算法保留轻量单测），无需先开纯 SPEC PR。
3. 运行 `make check` 及对应功能实测，提交并推送到个人 fork：

```sh
git commit -m "feat: implement riscv64 trap and timer entry"
git push -u origin HEAD
```

PR 目标选 `MindScrath/Focos:main`，按模板写清改动、实测命令与限制；完整协作说明见 [协作流程](collaboration.md)。
