#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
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
