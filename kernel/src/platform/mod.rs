//! 板级启动资源和物理内存布局校验。

use alloc::{string::String, vec::Vec};
use core::ops::Range;

use crate::mm::PAGE_SIZE;

pub mod qemu_riscv64;
pub mod visionfive2;

#[cfg(all(target_arch = "riscv64", focos_platform = "qemu_riscv64"))]
pub use qemu_riscv64::probe_boot_info;
#[cfg(focos_platform = "qemu_riscv64")]
pub use qemu_riscv64::{IMAGE_TEXT_OFFSET, PLATFORM_NAME, REQUIRE_OWN_UART};
#[cfg(all(target_arch = "riscv64", focos_platform = "visionfive2"))]
pub use visionfive2::probe_boot_info;
#[cfg(focos_platform = "visionfive2")]
pub use visionfive2::{IMAGE_TEXT_OFFSET, PLATFORM_NAME, REQUIRE_OWN_UART};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SdioResource {
    pub base_pa: usize,
    pub size: usize,
    pub ciu_clock_hz: Option<u32>,
    pub max_bus_hz: Option<u32>,
    pub bus_width: u8,
    pub fifo_depth: Option<u16>,
    pub compatible: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UartResource {
    pub base_pa: usize,
    pub size: usize,
    pub reg_shift: u8,
    pub reg_io_width: u8,
    pub clock_hz: Option<u64>,
    pub has_clocks_prop: bool,
    pub has_resets_prop: bool,
    pub compatible: &'static str,
}

#[derive(Debug, Clone)]
pub struct BootInfo {
    pub platform: &'static str,
    pub model: Option<String>,
    pub boot_hart_id: usize,
    pub dtb_range: Range<usize>,
    pub bootargs: String,
    pub random_seed: Option<[u8; 32]>,
    pub realtime: Option<(u64, u64)>,
    pub ram: Range<usize>,
    pub paging_ram_end: usize,
    pub usable: Range<usize>,
    pub code: Range<usize>,
    pub rodata: Range<usize>,
    pub writable: Range<usize>,
    pub timebase_hz: u64,
    pub uart: Option<UartResource>,
    pub virtio_mmio: Vec<usize>,
    pub sdio: Vec<SdioResource>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryLayoutError {
    InvalidRam,
    AddressOverflow,
    NoUsableMemory,
}

fn page_ceil(addr: usize) -> Result<usize, MemoryLayoutError> {
    addr.div_ceil(PAGE_SIZE)
        .checked_mul(PAGE_SIZE)
        .ok_or(MemoryLayoutError::AddressOverflow)
}

pub fn resolve_usable_ram(
    ram: Range<usize>,
    min_start: usize,
    max_end: Option<usize>,
    reserved: &[(usize, usize)],
) -> Result<Vec<Range<usize>>, MemoryLayoutError> {
    if ram.start >= ram.end || !ram.contains(&min_start) {
        return Err(MemoryLayoutError::InvalidRam);
    }
    let start = page_ceil(min_start)?;
    let end = ram.end.min(max_end.unwrap_or(ram.end)) & !(PAGE_SIZE - 1);
    if start >= end {
        return Err(MemoryLayoutError::NoUsableMemory);
    }

    let mut exclusions = Vec::new();
    for &(base, len) in reserved {
        if len == 0 {
            continue;
        }
        let limit = base
            .checked_add(len)
            .ok_or(MemoryLayoutError::AddressOverflow)?;
        let low = (base & !(PAGE_SIZE - 1)).max(start);
        let high = page_ceil(limit)?.min(end);
        if low < high {
            exclusions.push(low..high);
        }
    }
    exclusions.sort_unstable_by_key(|range| range.start);

    // Advancing to the furthest reserved end takes the union while subtracting it.
    let mut free = Vec::new();
    let mut cursor = start;
    for range in exclusions {
        if cursor < range.start {
            free.push(cursor..range.start);
        }
        cursor = cursor.max(range.end);
    }
    if cursor < end {
        free.push(cursor..end);
    }
    if free.is_empty() {
        return Err(MemoryLayoutError::NoUsableMemory);
    }
    Ok(free)
}

pub fn select_primary_usable_ram(
    ram: Range<usize>,
    min_start: usize,
    max_end: Option<usize>,
    reserved: &[(usize, usize)],
) -> Result<Range<usize>, MemoryLayoutError> {
    primary_segment(resolve_usable_ram(ram, min_start, max_end, reserved)?)
        .ok_or(MemoryLayoutError::NoUsableMemory)
}

fn primary_segment(free: Vec<Range<usize>>) -> Option<Range<usize>> {
    free.into_iter()
        .max_by_key(|range| (range.len(), core::cmp::Reverse(range.start)))
}

#[cfg(target_arch = "riscv64")]
mod probe {
    use super::*;
    use fdt::{Fdt, node::FdtNode};

    const UART_COMPAT: [&str; 3] = ["snps,dw-apb-uart", "ns16550a", "ns16550"];

    fn enabled(node: FdtNode<'_, '_>) -> bool {
        node.property("status").and_then(|p| p.as_str()) != Some("disabled")
    }

    fn compatible(node: FdtNode<'_, '_>, name: &str) -> bool {
        node.compatible()
            .is_some_and(|c| c.all().any(|s| s == name))
    }

    fn sdio_resources(fdt: &Fdt<'_>) -> Vec<SdioResource> {
        let mut resources: Vec<_> = fdt
            .all_nodes()
            .filter(|n| {
                enabled(*n)
                    && matches!(
                        n.property("status").and_then(|p| p.as_str()),
                        None | Some("ok" | "okay")
                    )
            })
            .filter_map(|node| {
                let compatible = [
                    "starfive,jh7110-dwmmc",
                    "starfive,jh7110-mmc",
                    "snps,dw-mshc",
                ]
                .into_iter()
                .find(|name| compatible(node, name))?;
                let reg = node.reg()?.next()?;
                let rate = |name| {
                    node.property(name)?
                        .value
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|b| u32::from_be_bytes(*b))
                        .find(|v| *v != 0)
                };
                let cell = |name| {
                    Some(u32::from_be_bytes(
                        node.property(name)?.value.try_into().ok()?,
                    ))
                };
                Some(SdioResource {
                    base_pa: reg.starting_address as usize,
                    size: reg.size.unwrap_or(0x1_0000),
                    ciu_clock_hz: rate("assigned-clock-rates").or_else(|| rate("clock-frequency")),
                    max_bus_hz: cell("max-frequency").filter(|v| *v != 0),
                    bus_width: if matches!(cell("bus-width"), Some(4 | 8)) {
                        4
                    } else {
                        1
                    },
                    fifo_depth: cell("fifo-depth").and_then(|n| n.try_into().ok()),
                    compatible,
                })
            })
            .collect();
        resources.sort_by_key(|r| r.base_pa);
        resources.dedup_by_key(|r| r.base_pa);
        resources
    }

    fn uart_resource(node: FdtNode<'_, '_>) -> Option<UartResource> {
        if !enabled(node) {
            return None;
        }
        let compatible = UART_COMPAT
            .into_iter()
            .find(|name| compatible(node, name))?;
        let reg = node.reg()?.next()?;
        let number = |name| node.property(name).and_then(|p| p.as_usize());
        // Preserve invalid values as invalid so they fail driver validation.
        let byte = |name, default| u8::try_from(number(name).unwrap_or(default)).unwrap_or(u8::MAX);
        Some(UartResource {
            base_pa: reg.starting_address as usize,
            size: reg.size.unwrap_or(0x100),
            reg_shift: byte("reg-shift", 0),
            reg_io_width: byte("reg-io-width", 1),
            clock_hz: number("clock-frequency").map(|value| value as u64),
            has_clocks_prop: node.property("clocks").is_some(),
            has_resets_prop: node.property("resets").is_some(),
            compatible,
        })
    }

    fn discover_uart(fdt: &Fdt<'_>) -> Option<UartResource> {
        let chosen_uart = fdt.find_node("/chosen").and_then(|chosen| {
            let stdout = chosen
                .property("stdout-path")
                .or_else(|| chosen.property("linux,stdout-path"))?
                .as_str()?;
            let path = stdout.split(':').next()?;
            let path = if path.starts_with('/') {
                path
            } else {
                fdt.find_node("/aliases")?.property(path)?.as_str()?
            };
            path.starts_with('/').then(|| fdt.find_node(path)).flatten()
        });
        chosen_uart.and_then(uart_resource).or_else(|| {
            UART_COMPAT.into_iter().find_map(|name| {
                fdt.all_nodes()
                    .filter(|node| compatible(*node, name))
                    .find_map(uart_resource)
            })
        })
    }

    fn device_bases(fdt: &Fdt<'_>, names: &[&str]) -> Vec<usize> {
        let mut bases: Vec<_> = fdt
            .all_nodes()
            .filter(|node| enabled(*node) && names.iter().any(|name| compatible(*node, name)))
            .filter_map(|node| Some(node.reg()?.next()?.starting_address as usize))
            .collect();
        bases.sort_unstable();
        bases.dedup();
        bases
    }

    pub(super) struct BootPolicy {
        pub name: &'static str,
        pub allocator_limit: Option<usize>,
        pub fallback_timebase_hz: Option<u64>,
    }

    impl BootPolicy {
        fn fail(&self, stage: &str, reason: impl core::fmt::Debug) -> ! {
            panic!("[{}] boot failure at stage={stage}: {reason:?}", self.name);
        }
    }

    /// # Safety
    /// Called once before paging. The firmware pointer must address a readable DTB.
    pub(super) unsafe fn probe_boot_info(
        hart_id: usize,
        dtb_start: usize,
        policy: BootPolicy,
    ) -> BootInfo {
        if dtb_start == 0 || !dtb_start.is_multiple_of(4) {
            policy.fail("fdt", "null or misaligned DTB");
        }
        // SAFETY: The firmware supplies the physical DTB address before paging.
        let fdt = unsafe { Fdt::from_ptr(dtb_start as *const u8) }
            .unwrap_or_else(|err| policy.fail("fdt", err));
        probe_fdt_common(&fdt, hart_id, dtb_start, &policy)
    }

    fn probe_fdt_common(
        fdt: &Fdt<'_>,
        hart_id: usize,
        dtb_start: usize,
        policy: &BootPolicy,
    ) -> BootInfo {
        unsafe extern "C" {
            static __code_start: u8;
            static __code_end: u8;
            static __rodata_start: u8;
            static __rodata_end: u8;
            static __writable_start: u8;
            static __kernel_end: u8;
        }
        let code = (&raw const __code_start).addr()..(&raw const __code_end).addr();
        let rodata = (&raw const __rodata_start).addr()..(&raw const __rodata_end).addr();
        let writable = (&raw const __writable_start).addr()..(&raw const __kernel_end).addr();
        let ram = find_ram(fdt, code.start, writable.end, policy);
        let dtb_size = fdt.total_size();
        let dtb_end = dtb_start
            .checked_add(dtb_size)
            .unwrap_or_else(|| policy.fail("fdt", MemoryLayoutError::AddressOverflow));
        let mut reserved = alloc::vec![(dtb_start, dtb_size)];
        reserved.extend(
            fdt.memory_reservations()
                .map(|r| (r.address() as usize, r.size())),
        );
        if let Some(node) = fdt.find_node("/reserved-memory") {
            reserved.extend(
                node.children()
                    .filter_map(|child| child.reg())
                    .flatten()
                    .filter_map(|reg| Some((reg.starting_address as usize, reg.size?))),
            );
        }
        let free = resolve_usable_ram(ram.clone(), writable.end, policy.allocator_limit, &reserved)
            .unwrap_or_else(|err| policy.fail("memory", err));
        let free_count = free.len();
        let usable = primary_segment(free).expect("RAM validator returns a nonempty list");
        if free_count > 1 {
            crate::hal::console_write_fmt(format_args!(
                "[{}] allocator uses largest of {free_count} free RAM ranges\n",
                policy.name
            ));
        }
        let timebase_hz = fdt
            .find_node("/cpus")
            .and_then(|node| node.property("timebase-frequency"))
            .and_then(|prop| prop.as_usize())
            .filter(|&hz| hz != 0)
            .map(|hz| hz as u64)
            .or(policy.fallback_timebase_hz)
            .unwrap_or_else(|| policy.fail("fdt", "missing or zero /cpus/timebase-frequency"));
        let chosen = fdt.find_node("/chosen");
        let realtime = fdt
            .find_compatible(&["google,goldfish-rtc"])
            .filter(|node| enabled(*node))
            .and_then(|node| node.reg()?.next())
            .filter(|reg| {
                let base = reg.starting_address as usize;
                base != 0
                    && base.is_multiple_of(4)
                    && base <= crate::mm::HUGE_PAGE_1G - 8
                    && reg.size.is_some_and(|size| size >= 8)
            })
            .map(|reg| {
                // SAFETY: Firmware describes the RTC MMIO and paging is still disabled.
                let ns = unsafe {
                    crate::drivers::goldfish_time_ns(
                        reg.starting_address as usize,
                        crate::hal::device_read_barrier,
                    )
                };
                (ns, crate::hal::read_time())
            });

        BootInfo {
            platform: policy.name,
            model: fdt
                .find_node("/")
                .and_then(|node| node.property("model"))
                .and_then(|prop| prop.as_str())
                .map(String::from),
            boot_hart_id: hart_id,
            dtb_range: dtb_start..dtb_end,
            bootargs: chosen
                .and_then(|node| node.property("bootargs"))
                .and_then(|prop| prop.as_str())
                .unwrap_or_default()
                .into(),
            random_seed: chosen
                .and_then(|node| node.property("rng-seed"))
                .and_then(|prop| prop.value.get(..32))
                .and_then(|bytes| bytes.try_into().ok()),
            realtime,
            paging_ram_end: ram.end,
            ram,
            usable,
            code,
            rodata,
            writable,
            timebase_hz,
            uart: discover_uart(fdt),
            virtio_mmio: device_bases(fdt, &["virtio,mmio"]),
            sdio: sdio_resources(fdt),
        }
    }

    fn find_ram(
        fdt: &Fdt<'_>,
        kernel_start: usize,
        kernel_end: usize,
        policy: &BootPolicy,
    ) -> Range<usize> {
        let mut matching = None;
        for reg in fdt
            .all_nodes()
            .filter(|node| {
                node.name == "memory"
                    || node.name.starts_with("memory@")
                    || node.property("device_type").and_then(|prop| prop.as_str()) == Some("memory")
            })
            .filter_map(|node| node.reg())
            .flatten()
        {
            let Some(size) = reg.size else { continue };
            let start = reg.starting_address as usize;
            let end = start
                .checked_add(size)
                .unwrap_or_else(|| policy.fail("memory", MemoryLayoutError::AddressOverflow));
            if start <= kernel_start && kernel_end < end && matching.replace(start..end).is_some() {
                policy.fail("memory", "multiple RAM regions contain the kernel");
            }
        }
        matching.unwrap_or_else(|| policy.fail("memory", "no RAM region contains the kernel"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_reservations_are_unioned() {
        let free = resolve_usable_ram(
            0x1000..0x9000,
            0x1000,
            None,
            &[(0x1000, 0x1800), (0x2000, 0x1100)],
        )
        .unwrap();
        assert_eq!(free.as_slice(), core::slice::from_ref(&(0x4000..0x9000)));
    }

    #[test]
    fn overflowing_reservation_is_rejected() {
        assert_eq!(
            resolve_usable_ram(0x1000..0x9000, 0x1000, None, &[(usize::MAX - 0x100, 0x200)]),
            Err(MemoryLayoutError::AddressOverflow)
        );
    }

    #[test]
    fn qemu_dtb_at_ram_tail() {
        for (end, dtb) in [(0x8800_0000, 0x87e0_0000), (0xc000_0000, 0xbfe0_0000)] {
            assert_eq!(
                select_primary_usable_ram(0x8000_0000..end, 0x8120_1000, None, &[(dtb, 0x2000)]),
                Ok(0x8120_1000..dtb)
            );
        }
    }

    #[test]
    fn vf2_caps_allocator_at_dma32_boundary() {
        assert_eq!(
            select_primary_usable_ram(
                0x4000_0000..0x2_4000_0000,
                0x8200_0000,
                Some(visionfive2::DMA32_RAM_LIMIT),
                &[(0x4000_0000, 0x80000), (0x4600_0000, 0x10000)]
            ),
            Ok(0x8200_0000..0x1_0000_0000)
        );
    }

    #[test]
    fn equally_sized_segments_choose_lower_address() {
        assert_eq!(
            select_primary_usable_ram(0x1000..0x6000, 0x1000, None, &[(0x3000, 0x1000)]),
            Ok(0x1000..0x3000)
        );
    }
}
