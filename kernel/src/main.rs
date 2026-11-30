#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use focos_kernel::block::{BLOCK_SIZE, BlockDevice, BlockError};
use focos_kernel::drivers::virtio_blk::VirtIOBlock;
use focos_kernel::{hal, mm, platform};

#[cfg(not(target_arch = "riscv64"))]
compile_error!("FocOS currently supports only riscv64; LoongArch is a future milestone");

/// 内核早期启动入口：初始化堆、解析 DTB 动态内存、初始化 O(1) 页帧分配与 Sv39 页表。
#[unsafe(no_mangle)]
extern "C" fn kernel_main(_hart_id: usize, dtb_start: usize) -> ! {
    // SAFETY: 单核启动早期初始化全局静态堆，仅调用一次。
    unsafe { mm::init_heap() };

    // SAFETY: entry.S 保持 a1 为 OpenSBI 传入的设备树地址，当前恒等访问有效。
    let boot = unsafe { platform::probe_boot_info(dtb_start) };
    hal::console_write_fmt(format_args!(
        "FocOS RAM: [{:#x}, {:#x}) ({} MiB), usable: [{:#x}, {:#x}), timebase: {} Hz\n",
        boot.ram.start,
        boot.ram.end,
        (boot.ram.end - boot.ram.start) / (1024 * 1024),
        boot.usable.start,
        boot.usable.end,
        boot.timebase_hz,
    ));

    mm::init_frame_allocator(
        mm::PhysAddr(boot.usable.start),
        mm::PhysAddr(boot.usable.end),
    );

    // SAFETY: 单核关中断，按实际链接段与 DTB RAM 上界建立内核 Sv39 页表并激活。
    let root_ppn =
        unsafe { mm::init_kernel_paging(boot.code, boot.rodata, boot.writable, boot.ram.end) };

    // 轻量底座冒烟：验证堆、O(1) 页帧回收与 Sv39 地址翻译。
    let frames_before = mm::available_frames();
    {
        let mut v = Vec::new();
        for i in 0..64usize {
            v.push(i);
        }
        assert_eq!(v.iter().sum::<usize>(), 63 * 64 / 2);

        let f1 = mm::alloc_frame().expect("alloc frame failed");
        let f2 = mm::alloc_frame().expect("alloc second frame failed");
        assert_ne!(f1.ppn, f2.ppn);
        let (pa, flags) = mm::translate_kernel_va(mm::VirtAddr(f1.ppn.start_addr().0))
            .expect("kernel identity translation missing");
        assert_eq!(pa, f1.ppn.start_addr());
        assert!(flags.contains(mm::PTEFlags::R | mm::PTEFlags::W));
    }
    assert_eq!(mm::available_frames(), frames_before);

    hal::console_write_fmt(format_args!(
        "FocOS Sv39 active: root={:#x}, free_frames={}\n",
        root_ppn.start_addr().0,
        frames_before,
    ));

    // SAFETY: 内核 Sv39 与高地址 MMIO 映射已激活，单核启动期首次探测 VirtIO 块设备。
    if let Some(mut blk) = unsafe { VirtIOBlock::probe(&boot.virtio_mmio, boot.timebase_hz) } {
        let blocks = blk.block_count();
        hal::console_write_fmt(format_args!("FocOS virtio-blk: {blocks} blocks\n"));
        if blocks == 0 {
            hal::console_write("FocOS virtio-blk: empty device, skip probe\n");
        } else {
            let mut sec0 = [0u8; BLOCK_SIZE];
            blk.read_block(0, &mut sec0)
                .expect("virtio-blk read sector 0 failed");
            // 仅当挂载的是专用测试盘（扇区 0 带魔数）时执行写/flush/边界验证，避免破坏真实镜像。
            if &sec0[..16] == b"FOCOS_BLK_TEST00" {
                let mut pattern = [0u8; BLOCK_SIZE];
                pattern[..16].copy_from_slice(b"FOCOS_BLK_WRIT01");
                for (i, byte) in pattern[16..].iter_mut().enumerate() {
                    *byte = ((i * 7 + 3) & 0xff) as u8;
                }
                blk.write_block(1, &pattern)
                    .expect("virtio-blk write sector 1 failed");
                blk.flush().expect("virtio-blk flush failed");
                let mut readback = [0u8; BLOCK_SIZE];
                blk.read_block(1, &mut readback)
                    .expect("virtio-blk readback sector 1 failed");
                assert_eq!(readback, pattern, "virtio-blk readback mismatch");
                assert_eq!(
                    blk.read_block(blocks, &mut readback),
                    Err(BlockError::OutOfBounds)
                );
                assert_eq!(
                    blk.read_block(0, &mut readback[..16]),
                    Err(BlockError::InvalidBufferLength)
                );
                hal::console_write("FOCOS_BLK_OK\n");
            }
        }
    } else {
        hal::console_write("FocOS virtio-blk: none\n");
    }

    hal::console_write("FocOS: early S-mode boot\nFOCOS_BOOT_OK\n");
    hal::shutdown(false)
}

/// 输出失败标记和具体原因，再请求失败关机。
#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    hal::console_write("FOCOS_PANIC\n");
    hal::console_write_fmt(format_args!("{info}\n"));
    hal::shutdown(true)
}
