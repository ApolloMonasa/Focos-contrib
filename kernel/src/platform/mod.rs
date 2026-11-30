//! 板级抽象入口。

pub mod qemu_riscv64;

#[cfg(focos_platform = "qemu_riscv64")]
pub use qemu_riscv64::{BootInfo, probe_boot_info};
