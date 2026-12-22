# VisionFive2 冷启动

本页以队内 8 GiB 开发板为例，从 SD 卡加载 FocOS，依次检查内存交接、定时抢占和串口收发。请从上电前开始记录串口，确认定时检查与回显符合预期，并在日志中找到唯一一行 `FOCOS_BOOT_OK`。后续存储实验另需核对分区布局和写授权。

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

将 `target/vf2/focos-vf2.bin` 复制到 SD 卡第 3 个 FAT 分区的根目录。重插卡或断电时，同时拔开 Type-C 与 USB-TTL 并放电 3–5 秒，避免串口反灌导致 BootROM 报 `dwmci_s: Response Timeout`。

插卡后连接 UART0（GND→脚 6、RXD→脚 8、TXD→脚 10，VCC 不接），设置串口终端为 115200 8N1。上电后打断 U-Boot 自动启动，执行以下命令。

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

## #3 SD 读写验收（2026-12-18 真板实测）

VisionFive2 8 GiB 在 `0ab7f62` 上通过整盘和 p3 裸写保护检查。p5 写入并同步 24,576 字节，断开 Type-C 与 USB-TTL 5 秒后冷启动，只读挂载并逐字节校验通过。`focos-vf2.bin` 的 SHA-256 为 `a07e7299ccd10dda52656e6d32bb82a08043ebe4d059faf2d37a6a39a742cfb0`。见 [SD 与 FAT32 真板证据](evidence/IO-FS-001-20261218.txt) 和 #9 [性能实验](benchmarks.md)。

内核启动后由 `dw_mshc` 驱动接管 SD 卡。探测时跳过空槽，并在串口打印控制器地址、扇区数、寻址模式和总线宽度，供操作者核对。驱动轮询 FIFO 直接传输（PIO），关闭 DMA，全程 `INTMASK=0`，`driver_buffer_bytes=0`。每次 CMD24 写完等待 DAT0 释放，`flush` 再检查 DATA_BUSY 和 CMD13，确认卡无错误、已就绪且处于传输态。这里没有断电保护保证。

整盘 `/dev/mmcblk0` 永远只读。GPT 主头和主表项数组均须通过 CRC32，失败不回退到 MBR。传统 MBR 仅识别主分区。节点按原槽号编号，p1 到 p4 永远只读，其余默认只读。只有 `focos.sd-rw-part=5` 这样的显式参数才开放对应分区。GPT 未给备份头和备份表项数组留足空间、检测到的备份头校验失败，或 GPT、MBR 表项重叠、越界或范围无效时，整张卡禁用 `focos.sd-rw-part` 写权限，仅暴露合法且无重叠的只读分区。非法值、重复指定或小于 5 会停止启动。默认从内嵌 CPIO 启动。另可用 `root=/dev/mmcblk0p6` 指定已有的 Ext4 根卷。

### 先只读核对启动盘

把新镜像放到 p3，每次上电打断 U-Boot 后执行以下三行。后续两次启动只替换第一行。

```text
setenv bootargs "focos.user-init=/sbin/sdcheck -- --mode=readonly"
fatload mmc 1:3 0x60000000 focos-vf2.bin
booti 0x60000000 - ${fdtcontroladdr}
```

`sdcheck` 枚举分区后尝试向整盘和 p3 写回原扇区，要求写入被拒且控制器写提交为零。省略 `--boot-fat` 仍会尝试挂载存在的 p3。本次显式指定 `--boot-fat=/dev/mmcblk0p3`，StarFive 官方 100 MiB p3 为 FAT16，U-Boot 能加载镜像，但 FocOS 只支持 FAT32，挂载返回 `EINVAL`，本次只读程序未完整通过。

仅当目标分区是 FAT32 且根目录有 `focos-vf2.bin` 时，才用 `--boot-fat=/dev/mmcblk0pN` 检查镜像头，预期出现 `SDCHECK_BOOTFAT_OK` 和 `SDCHECK_READONLY_PASS`。本次在 `mmcblk0p5` 上用下述 `verify-fat32` 验证只读挂载。

### 专用 p5 写入与重启读回

本次 p5 为写入基准镜像的 264 MiB FAT32 分区。下列 256 MiB 空卷示例仅供单独验证持久化，已有测试卷可直接跳到写入步骤。

仅在已备份的测试卡上操作。先在 Linux 用 `lsblk -o NAME,SIZE,MODEL,FSTYPE,MOUNTPOINTS` 核实卡并卸载各分区。以下假定读卡器为 `/dev/mmcblk0`。先用 `sudo sgdisk -p /dev/mmcblk0` 确认 GPT 的第 5 槽为空且有至少 256 MiB 连续空闲空间。若布局不符就停止，不能格式化已有分区。

```sh
sudo sgdisk -n 5:0:+256M -t 5:0700 -c 5:FOCOS_TEST /dev/mmcblk0
sudo partprobe /dev/mmcblk0
lsblk -o NAME,SIZE,PARTLABEL,MOUNTPOINTS /dev/mmcblk0
```

确认 p5 是刚创建、未挂载的 256 MiB FOCOS_TEST 后，执行 `sudo mkfs.fat -F 32 -n FOCOS_TEST /dev/mmcblk0p5`。安全弹出并插回板上。

1. 写入时用 `setenv bootargs "focos.sd-rw-part=5 focos.user-init=/sbin/sdcheck -- --mode=write-fat32 --dev=mmcblk0p5"`。等到 `SDCHECK_FAT32_WRITE_SYNC_OK dev=mmcblk0p5 bytes=24576` 和 `FOCOS_BOOT_OK` 后断电。
2. 重新上电，用 `setenv bootargs "focos.user-init=/sbin/sdcheck -- --mode=verify-fat32 --dev=mmcblk0p5"`。程序冷重置缓存、只读挂载并逐字节校验。保存含 `SDCHECK_FAT32_VERIFY_OK dev=mmcblk0p5 bytes=24576`、退出码和启动完成标志的串口日志，并记录两次使用的镜像摘要。

`make vf2-smoke` 需要宿主提供 `mkfs.ext4` 和 `mkfs.fat`。它用两次独立 QEMU 启动验证临时 VirtIO FAT32 盘 `vda2` 的文件持久化，不能验证 JH7110 的时钟、引脚和 SD 控制器。

## #25 开发工具真板验收（2026-12-20）

8 GiB 真板从 p3 加载内核，用 `focos.sd-rw-part=6 root=/dev/mmcblk0p6 init=/bin/sh cwd=/root` 启动 Alpine Ext4 根卷。在这个环境中，先用 Vim 保存并重开文件，再用 GCC 编译并运行程序，最后让 Make 对两文件工程依次完成全量构建、增量构建、清理和重建。

同步退出后断开 Type-C 和 USB-TTL，等待 5 秒再上电。去掉 `focos.sd-rw-part=6`，其余参数不变。冷重置块缓存后，根卷拒绝写入。原文和副本逐字节一致，原有程序 `good`、`app` 分别返回 7、11。

见[工具基线](reference/tools-baseline.md)与[脱敏串口证据](evidence/TOOLS-001-20261220.txt)。
