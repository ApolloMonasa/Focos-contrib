//! VisionFive2 JH7110 板级配置。

pub const PLATFORM_NAME: &str = "visionfive2";
pub const IMAGE_TEXT_OFFSET: usize = 0x4020_0000;
pub const REQUIRE_OWN_UART: bool = true;
pub const DMA32_RAM_LIMIT: usize = 0x1_0000_0000;

/// # Safety
/// Call once before paging, with the physical address of a readable firmware DTB.
#[cfg(target_arch = "riscv64")]
pub unsafe fn probe_boot_info(hart_id: usize, dtb_start: usize) -> super::BootInfo {
    use super::probe::{BootPolicy, probe_boot_info};
    // SAFETY: The caller provides the readable firmware DTB.
    unsafe {
        probe_boot_info(
            hart_id,
            dtb_start,
            BootPolicy {
                name: PLATFORM_NAME,
                allocator_limit: Some(DMA32_RAM_LIMIT),
                fallback_timebase_hz: None,
            },
        )
    }
}
