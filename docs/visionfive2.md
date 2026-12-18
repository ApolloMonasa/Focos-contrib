# VisionFive2 冷启动

用队内 8 GiB 板卡从 SD 卡加载 FocOS。看到定时检查、串口回显和唯一一行 `FOCOS_BOOT_OK` 后，保存完整串口日志。

## 配置基线

| 项目 | 配置 |
| --- | --- |
| 板卡与固件 | VisionFive2 8 GiB（JH7110，4 个应用核）；OpenSBI `VF2_515_v3.6.1`，U-Boot `2021.10`，历史记录启动 hart（硬件线程）为 1 |
| 构建 | Rust 1.99.0，`riscv64gc-unknown-none-elf`，`FOCOS_PLATFORM=visionfive2` |
| 内存与时钟 | 板载 8 GiB DRAM（`${fdtcontroladdr}` 控制 DTB 声明 `[0x4000_0000, 0x1_4000_0000)` 4 GiB），页帧分配上界 `0x1_0000_0000`（排除就地 DTB 后实得可用区 `[0x8254_a000, 0xf7fa_d000)` 共 481,869 帧），为 SD 控制器预留 32 位 DMA 可达范围；设备树时基 `4_000_000` Hz |
| 控制台 | UART0 `snps,dw-apb-uart@0x1000_0000`，`reg-shift=2`，`reg-io-width=4`，115200 8N1。SPL/U-Boot 初始化时钟、复位与波特率；内核接管后轮询收发，保持 UART 中断屏蔽 |
| 启动盘与根文件系统 | U-Boot 从 SD 卡 FAT 分区 `mmc 1:3` 读取内核。FocOS 使用随 ELF 构建的内嵌 CPIO，运行 `/sbin/init` 和 `/sbin/boardcheck`。本次未接入内核 SD 驱动，无外部测试盘 |

## 构建与冷启动

```sh
make vf2
make vf2-smoke
sha256sum target/vf2/focos-vf2.bin target/vf2/focos-vf2.elf
```

将 `target/vf2/focos-vf2.bin` 复制到 SD 卡第 3 个 FAT 分区的根目录。插卡（重插卡与断电时同时拔开 Type-C 与 USB-TTL 放电 3–5 秒，避免串口反灌导致 BootROM 报 `dwmci_s: Response Timeout`），连接 UART0（GND→脚 6、RXD→脚 8、TXD→脚 10，VCC 不接），设置串口终端为 115200 8N1。上电后打断 U-Boot 自动启动，执行以下命令。

```text
mmc dev 1
fatload mmc 1:3 0x60000000 focos-vf2.bin
setenv bootargs "focos.check-irq focos.user-init=/sbin/boardcheck"
booti 0x60000000 - ${fdtcontroladdr}
```

`booti` 按镜像头把内核搬到 `gd->ram_base + text_offset`。这套固件下为 `0x40000000 + 0x40200000 = 0x80200000`，与 ELF 链接地址相同。U-Boot 把启动参数写入设备树的 `/chosen/bootargs`，将启动 hart 与设备树物理地址分别放入 `a0` 和 `a1`。内核在启用分页前复制启动所需的设备树数据。

看到 `BOARDCHECK_UART_READY` 后输入 `vf2-uart-ping` 并回车。完整日志应有板型、启动 hart、UART0 配置、`timer: pending masked and delivered`、`BOARDCHECK_TIMER_OK`、`BOARDCHECK_UART_RX:vf2-uart-ping`、`BOARDCHECK_PASS` 及唯一一行 `FOCOS_BOOT_OK`。

## 验证记录

- `make vf2-smoke` 在双 hart QEMU virt 上运行 VisionFive2 ELF，核对定时中断和串口收发，并校验裸镜像的加载字节及 U-Boot 重定位地址。日志位于 `target/evidence/vf2-qemu-sim.log`。
- `make check` 通过（121 项 Rust 单测、98 项 Python 单测、251/251 差分契约检查）。变基前另用 Alpine RISC-V Linux `6.18.63-0-lts` 跑完五组差分测试，251 项结果零差异。
- **2026-12-18 VisionFive2 8 GiB 真板冷启动实测通过**（代码提交 `3fdfbfa50ff996753b01bacb3f4ba562b7241166`，`focos-vf2.bin` SHA-256 `e618130741949ff14e57fe6a5c42f34408a55dbc37743b6abefa6e606e45a146`，`focos-vf2.elf` SHA-256 `4d46c1053fa9ff84f4fe95708f929a098b6ce63fd1f7a74d50c5190cce2f0701`，固件 OpenSBI `VF2_515_v3.6.1` + U-Boot `2021.10`）：U-Boot `booti` 从 `0x60000000` 重定位至 `0x80200000`，启动 hart 1 接管 `snps,dw-apb-uart@0x10000000`（`shift=2, width=4, irq=masked`）并探测到 `sdio-mmio: [16010000, 16020000]`，完成 `timer: pending masked and delivered`、`BOARDCHECK_TIMER_OK delta_ns=30042750`、自有 UART 交互输入回显 `BOARDCHECK_UART_RX:vf2-uart-ping`、定时抢占 `preemptions=1`、`BOARDCHECK_PASS` 与唯一一行 `FOCOS_BOOT_OK`。完整脱敏串口节选见 [真板冷启动证据](evidence/BOARD-001-20261218.txt)。
