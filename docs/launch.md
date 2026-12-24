# FocOS 编译与启动指南

## 1. 环境依赖

推荐使用 Ubuntu / Debian Linux（或 WSL2）环境，安装以下系统工具与 QEMU 模拟器：

```bash
sudo apt update
sudo apt install -y git build-essential binutils sed python3 qemu-system-misc e2fsprogs dosfstools
```

按 [rustup 官方说明](https://www.rust-lang.org/tools/install) 安装 Rust 工具链管理器。仓库根目录的 `rust-toolchain.toml` 已锁定交叉编译工具链版本，首次构建时会自动安装 `riscv64gc-unknown-none-elf` 目标支持。

## 2. QEMU 编译与运行

### 日常构建与功能验证

在仓库根目录执行：

```bash
# 编译 RISC-V 64 内核与内置用户态程序
make build

# 运行完整回归测试（代码检查、单元测试、QEMU 128M/1G 启动与 Ext4 读写验证）
make check
```

### 运行 26 年国赛评测镜像

准备好解压后的 Ext4 评测镜像 `sdcard-rv.img` 后，可通过 `scripts/official_test.py` 在 QEMU 中按组或全量运行评测程序：

```bash
make build

# 默认运行 basic 基础测试组
python3 scripts/official_test.py --image /path/to/sdcard-rv.img --out target/official/run-basic

# 指定运行多个测试组（自动隔离目录并在组间清理残留进程）
python3 scripts/official_test.py --image /path/to/sdcard-rv.img --groups basic busybox lua iozone --out target/official/run-multi
```

运行串口输出与汇总记录保存在对应的 `--out` 目录（`serial.log` 与 `run.json`）中。

## 3. VisionFive2 开发板启动

### 构建开发板镜像

```bash
make vf2
make vf2-smoke
```

构建完成后将生成符合 U-Boot `booti` 引导格式的内核镜像 `target/vf2/focos-vf2.bin`，`make vf2-smoke` 会在双核 QEMU 环境中先行验证多核启动仲裁、定时抢占与跨重启文件持久化。

### 上板引导步骤

1. 将 `target/vf2/focos-vf2.bin` 复制到 SD 卡第 3 个 FAT 启动分区（`mmc 1:3`）根目录。
2. 连接开发板 UART0 串口（GND 接脚 6、RXD 接脚 8、TXD 接脚 10，波特率 `115200 8N1`）。
3. 上电并打断 U-Boot 自动引导，在 U-Boot 命令行执行：

```text
mmc dev 1
fatload mmc 1:3 0x60000000 focos-vf2.bin
setenv bootargs "focos.check-irq focos.user-init=/sbin/boardcheck"
booti 0x60000000 - ${fdtcontroladdr}
```

若需直接挂载 SD 卡第 6 分区上的 Alpine Ext4 根文件系统进入交互式 Shell（可选通过 `focos.sd-rw-part=6` 显式开启该专用分区写权限），可将 `bootargs` 设为：

```text
setenv bootargs "focos.sd-rw-part=6 root=/dev/mmcblk0p6 init=/bin/sh cwd=/root"
```

## 4. 常用 Makefile 目标速查

| 命令 | 说明 |
| --- | --- |
| `make build` | 编译 QEMU RISC-V 64 内核与内置用户态工具 |
| `make test` | 运行宿主端 Rust 单元测试与 Python 脚本测试 |
| `make smoke` | 在 QEMU `128M` / `1G` 内存配置下验证启动与虚拟块设备落盘 |
| `make process-smoke` | 验证多进程、管道、文件映射及参考契约回归 |
| `make check` | 依次执行格式检查、静态检查、单元测试与全部 QEMU 冒烟测试 |
| `make vf2` / `make vf2-smoke` | 构建 VisionFive2 开发板镜像并运行双核模拟持久化验证 |
