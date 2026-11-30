//! 硬件设备驱动层：控制器协议、收发与统一设备接口适配。

#[cfg(target_arch = "riscv64")]
pub mod virtio_blk;
