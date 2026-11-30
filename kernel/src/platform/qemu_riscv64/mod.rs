//! QEMU virt (RISC-V 64) 板级配置。

pub mod memory;

#[cfg(focos_platform = "qemu_riscv64")]
pub use memory::{BootInfo, probe_boot_info};
