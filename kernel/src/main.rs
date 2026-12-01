#![no_std]
#![no_main]

extern crate alloc;

use alloc::sync::Arc;
use alloc::vec::Vec;
use alloc::{
    format,
    string::{String, ToString},
    vec,
};
use focos_kernel::block::{BLOCK_SIZE, BlockDevice, BlockError};
use focos_kernel::drivers::virtio_blk::VirtIOBlock;
use focos_kernel::fs::{
    DevFs, Ext4Filesystem, Ext4Fs, FdTable, FsError, NullConsole, OpenFlags, ProcFs,
    ProcStateProvider, SeekFrom, Vfs,
};
use focos_kernel::process::{self, BootVolume, ProgramFiles};
use focos_kernel::{hal, mm, platform};

struct KernelProcProvider {
    vfs: Vfs,
    total_kib: u64,
}

impl ProcStateProvider for KernelProcProvider {
    fn mounts_text(&self) -> String {
        self.vfs.mounts_text()
    }

    fn memory_kib(&self) -> (u64, u64) {
        let free_kib = (mm::available_frames() as u64) * 4;
        (free_kib, self.total_kib)
    }
}

#[cfg(not(target_arch = "riscv64"))]
compile_error!("FocOS currently supports only riscv64; LoongArch is a future milestone");

/// 内核早期启动入口：初始化堆、解析 DTB 动态内存、初始化 O(1) 页帧分配与 Sv39 页表。
#[unsafe(no_mangle)]
extern "C" fn kernel_main(_hart_id: usize, dtb_start: usize) -> ! {
    // SAFETY: 单核启动早期初始化全局静态堆，仅调用一次。
    unsafe { mm::init_heap() };

    // SAFETY: entry.S 保持 a1 为 OpenSBI 传入的设备树地址，当前恒等访问有效。
    let boot = unsafe { platform::probe_boot_info(dtb_start) };
    process::runtime::init(boot.random_seed, boot.realtime, boot.timebase_hz);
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
    // SAFETY: 启动 hart 已有有效栈及内核恒等映射，此时 SIE 仍关闭。
    unsafe { hal::install_traps() };
    if boot
        .bootargs
        .split_whitespace()
        .take_while(|word| *word != "--")
        .any(|s| s == "focos.check-irq")
    {
        // SAFETY: 启动 hart 处于关中断状态，向量已安装，尚无任务使用定时器。
        unsafe { hal::check_irq_delivery(boot.timebase_hz) };
    }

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
            } else if blocks > 2 {
                let mut superblock = [0; BLOCK_SIZE];
                blk.read_block(2, &mut superblock)
                    .expect("root disk read failed");
                if superblock[56..58] == [0x53, 0xef] {
                    if boot
                        .bootargs
                        .split_whitespace()
                        .take_while(|word| *word != "--")
                        .any(|s| s == "focos.ext4-smoke")
                    {
                        // 先以只读不重放日志模式探测专用测试标记，确保未标记镜像零写入、哈希不变。
                        let is_test_disk = {
                            let mut ro =
                                Ext4Fs::mount_readonly(&mut blk).expect("ext4 ro probe failed");
                            let has_marker = ro.resolve_path("/.focos_ext4_test", true).is_ok();
                            ro.unmount().expect("ext4 ro unmount failed");
                            has_marker
                        };
                        if is_test_disk {
                            let ext4 = Ext4Fs::mount(blk).expect("ext4 mount failed");
                            let root_fs = Arc::new(Ext4Filesystem::new(ext4));
                            let vfs = Vfs::new(root_fs.clone());
                            vfs.mount("/dev", Arc::new(DevFs::new(Arc::new(NullConsole))))
                                .expect("mount /dev failed");
                            let total_kib = ((boot.ram.end - boot.ram.start) / 1024) as u64;
                            vfs.mount(
                                "/proc",
                                Arc::new(ProcFs::new(Arc::new(KernelProcProvider {
                                    vfs: vfs.clone(),
                                    total_kib,
                                }))),
                            )
                            .expect("mount /proc failed");

                            // 1. 经 VFS 读取预置文件
                            let seed_f = vfs
                                .open("/", "/seed.txt", OpenFlags::RDONLY, 0)
                                .expect("vfs open /seed.txt failed");
                            let mut seed = [0u8; 32];
                            let sn = seed_f.read(&mut seed).expect("vfs read /seed.txt failed");
                            assert_eq!(&seed[..sn], b"FOCOS_EXT4_SEED_V1\n");
                            drop(seed_f);

                            // 2. 创建目录、多块写、dup 共享偏移读回、符号链接、重命名
                            vfs.mkdir("/", "/out", 0o755)
                                .expect("vfs mkdir /out failed");
                            let mut payload = Vec::with_capacity(8192);
                            for i in 0..8192usize {
                                payload.push(((i * 11 + 5) & 0xff) as u8);
                            }
                            let mut fds = FdTable::new();
                            let fd = fds.alloc(
                                vfs.open(
                                    "/out",
                                    "hello.txt",
                                    OpenFlags::RDWR | OpenFlags::CREAT | OpenFlags::TRUNC,
                                    0o644,
                                )
                                .expect("vfs create /out/hello.txt failed"),
                                false,
                            );
                            assert_eq!(
                                fds.get(fd)
                                    .unwrap()
                                    .write(&payload)
                                    .expect("vfs write /out/hello.txt failed"),
                                payload.len()
                            );
                            let fd2 = fds.dup(fd).expect("dup failed");
                            assert_eq!(fds.get(fd).unwrap().seek(SeekFrom::Start(0)).unwrap(), 0);
                            let mut readback = vec![0u8; 8192];
                            assert_eq!(
                                fds.get(fd2).unwrap().read(&mut readback[..4096]).unwrap(),
                                4096
                            );
                            assert_eq!(
                                fds.get(fd).unwrap().read(&mut readback[4096..]).unwrap(),
                                4096
                            );
                            assert_eq!(readback, payload);
                            fds.close(fd2).unwrap();
                            fds.close(fd).unwrap();

                            vfs.symlink("/out", "/out/hello.txt", "link.txt")
                                .expect("vfs symlink failed");
                            let sym_f = vfs
                                .open("/", "/out/link.txt", OpenFlags::RDONLY, 0)
                                .expect("vfs open symlink failed");
                            let mut sym_buf = vec![0u8; 8192];
                            assert_eq!(sym_f.read(&mut sym_buf).unwrap(), 8192);
                            assert_eq!(sym_buf, payload);
                            drop(sym_f);

                            vfs.rename("/out", "hello.txt", "renamed.txt")
                                .expect("vfs rename failed");
                            assert_eq!(
                                vfs.stat("/", "/out/hello.txt", false),
                                Err(FsError::NotFound)
                            );

                            // 3. unlink-while-open 延迟回收验证
                            let tmp_f = vfs
                                .open(
                                    "/out",
                                    "temp.txt",
                                    OpenFlags::RDWR | OpenFlags::CREAT,
                                    0o644,
                                )
                                .expect("vfs create temp failed");
                            assert_eq!(tmp_f.write(b"remove-me").unwrap(), 9);
                            vfs.unlink("/out", "temp.txt")
                                .expect("vfs unlink temp failed");
                            assert_eq!(tmp_f.seek(SeekFrom::Start(0)).unwrap(), 0);
                            let mut tbuf = [0u8; 9];
                            assert_eq!(tmp_f.read(&mut tbuf).unwrap(), 9);
                            assert_eq!(&tbuf, b"remove-me");
                            drop(tmp_f);

                            // 4. /dev 与 /proc 伪文件验证
                            let zf = vfs
                                .open("/", "/dev/zero", OpenFlags::RDONLY, 0)
                                .expect("open /dev/zero failed");
                            let mut zbuf = [0xffu8; 16];
                            assert_eq!(zf.read(&mut zbuf).unwrap(), 16);
                            assert_eq!(zbuf, [0u8; 16]);
                            drop(zf);

                            let mf = vfs
                                .open("/", "/proc/mounts", OpenFlags::RDONLY, 0)
                                .expect("open /proc/mounts failed");
                            let mut mbuf = [0u8; 128];
                            let mn = mf.read(&mut mbuf).unwrap();
                            let mstr = core::str::from_utf8(&mbuf[..mn]).unwrap();
                            assert!(mstr.contains("ext4 / ext4 rw"));
                            assert!(mstr.contains("devtmpfs /dev devtmpfs rw"));
                            assert!(mstr.contains("proc /proc proc ro"));
                            drop(mf);

                            vfs.sync_all().expect("vfs sync failed");
                            root_fs.unmount().expect("ext4 unmount failed");
                            hal::console_write("FOCOS_EXT4_OK\n");
                        }
                    } else {
                        let root = BootVolume::mount(blk).expect("Ext4 boot volume mount failed");
                        run_init(&root, &boot.bootargs, boot.timebase_hz);
                    }
                }
            }
        }
    } else {
        hal::console_write("FocOS virtio-blk: none\n");
    }

    hal::console_write("FocOS: early S-mode boot\nFOCOS_BOOT_OK\n");
    hal::shutdown(false)
}

/// DTB 启动参数以空白分词；双引号保留单个参数内的空白，例如传给 sh -c 的命令。
fn boot_words(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut started = false;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && quoted && matches!(chars.peek(), Some('"' | '\\')) {
            word.push(chars.next().expect("peeked escape"));
            started = true;
        } else if ch == '"' {
            quoted = !quoted;
            started = true;
        } else if ch.is_whitespace() && !quoted {
            if started {
                words.push(core::mem::take(&mut word));
                started = false;
            }
        } else {
            word.push(ch);
            started = true;
        }
    }
    assert!(!quoted, "unclosed quote in bootargs");
    if started {
        words.push(word);
    }
    words
}

fn run_init(root: &BootVolume, bootargs: &str, frequency: u64) {
    let words = boot_words(bootargs);
    let mut parts = words.splitn(2, |word| word == "--");
    let options = parts.next().unwrap_or_default();
    let user_args = parts.next().unwrap_or_default();
    let option = |name: &str| options.iter().find_map(|word| word.strip_prefix(name));
    let trace = options.iter().any(|a| a == "focos.trace");
    let exists = |path: &str| {
        root.exists(path)
            .unwrap_or_else(|e| panic!("cannot inspect {path}: errno {e}"))
    };
    let launch = |path: &str, argv: Vec<String>, cwd: &str| {
        hal::console_write_fmt(format_args!("FocOS exec {path} cwd={cwd}\n"));
        // SAFETY: 进入单 hart 调度前已安装异常向量、建立内核映射并关闭本核中断。
        let status = unsafe {
            process::run(
                alloc::rc::Rc::new(root.clone()),
                path,
                argv,
                cwd,
                frequency,
                trace,
            )
        }
        .unwrap_or_else(|e| panic!("cannot run {path}: errno {e}"));
        if status & 127 != 0 {
            hal::console_write_fmt(format_args!("FocOS init signal={}\n", status & 127));
        } else {
            hal::console_write_fmt(format_args!("FocOS init exit={}\n", status >> 8));
        }
        status == 0
    };
    if let Some(path) = option("init=") {
        let mut args = vec![path.to_string()];
        args.extend_from_slice(user_args);
        assert!(
            launch(path, args, option("cwd=").unwrap_or("/")),
            "init failed"
        );
    } else if exists("/init") {
        assert!(launch("/init", vec!["/init".into()], "/"), "init failed");
    } else {
        // 固定比赛盘没有 /init；按原版 basic 组入口依次调用镜像自带的 shell。
        let mut ok = true;
        let mut launched = false;
        for dir in ["/musl", "/glibc"] {
            let script = format!("{dir}/basic_testcode.sh");
            if exists(&script) {
                let shell = format!("{dir}/busybox");
                ok &= launch(&shell, vec![shell.clone(), "sh".into(), script], dir);
                launched = true;
            }
        }
        assert!(
            launched,
            "Ext4 boot volume has no init or basic shell script"
        );
        assert!(ok, "basic shell exited unsuccessfully");
    }
}

/// 输出失败标记和具体原因，再请求失败关机。
#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    hal::console_write("FOCOS_PANIC\n");
    hal::console_write_fmt(format_args!("{info}\n"));
    hal::shutdown(true)
}
