# VisionFive2 冷启动

用队内 8 GiB 板卡从 SD 卡加载 FocOS。看到定时检查、串口回显和唯一一行 `FOCOS_BOOT_OK` 后，保存完整串口日志。

## 配置基线

| 项目 | 配置 |
| --- | --- |
| 板卡与固件 | VisionFive2 8 GiB（JH7110，4 个应用核）；OpenSBI `VF2_515_v3.6.1`，U-Boot `2021.10`，历史记录启动 hart（硬件线程）为 1 |
| 构建 | Rust 1.99.0，`riscv64gc-unknown-none-elf`，`FOCOS_PLATFORM=visionfive2` |
| 内存与时钟 | DRAM `[0x4000_0000, 0x2_4000_0000)`，页帧分配上界 `0x1_0000_0000`，为 SD 控制器预留 32 位 DMA 可达范围；设备树时基 `4_000_000` Hz |
| 控制台 | UART0 `snps,dw-apb-uart@0x1000_0000`，`reg-shift=2`，`reg-io-width=4`，115200 8N1。SPL/U-Boot 初始化时钟、复位与波特率；内核接管后轮询收发，保持 UART 中断屏蔽 |
| 启动盘与根文件系统 | U-Boot 从 SD 卡 FAT 分区 `mmc 1:3` 读取内核。FocOS 使用随 ELF 构建的内嵌 CPIO，运行 `/sbin/init` 和 `/sbin/boardcheck`。本次未接入内核 SD 驱动，无外部测试盘 |

## 构建与冷启动

```sh
make vf2
make vf2-smoke
sha256sum target/vf2/focos-vf2.bin target/vf2/focos-vf2.elf
```

将 `target/vf2/focos-vf2.bin` 复制到 SD 卡第 3 个 FAT 分区的根目录。插卡，连接 UART0，设置串口终端为 115200 8N1。断电重上电，打断 U-Boot 自动启动后执行以下命令。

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
- `make check` 通过。变基前另用 Alpine RISC-V Linux `6.18.63-0-lts` 跑完五组差分测试，251 项结果零差异。
- **VisionFive2 真板本次冷启动实测未运行。** 当前开发机未连接真板。连板后按本指南归档完整冷启动、自有 UART 收发和定时中断的串口日志，并附上固件版本与镜像 SHA-256。
