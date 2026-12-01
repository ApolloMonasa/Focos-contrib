//! VFS-001 回归测试：路径/cwd/挂载/链接/rename、dup/fork 共享偏移、unlink 后打开文件与 /dev /proc 伪文件。

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use spin::Mutex;

use crate::block::{BLOCK_SIZE, BlockDevice, BlockError, MemoryDisk};
use crate::fs::error::FsError;
use crate::fs::ext4::Ext4Fs;
use crate::fs::vfs::{
    ConsoleIo, DevFs, Ext4Filesystem, FdTable, NodeKind, NullConsole, OpenFlags, ProcFs,
    ProcStateProvider, SeekFrom, Vfs,
};

struct OwnedVecDisk {
    data: Vec<u8>,
}

impl OwnedVecDisk {
    fn new(size_bytes: usize) -> Self {
        assert_eq!(size_bytes % BLOCK_SIZE, 0);
        Self {
            data: vec![0u8; size_bytes],
        }
    }
}

impl BlockDevice for OwnedVecDisk {
    fn block_count(&self) -> u64 {
        (self.data.len() / BLOCK_SIZE) as u64
    }

    fn read_block(&mut self, block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        let mut disk = MemoryDisk::new(&mut self.data)?;
        disk.read_block(block, buffer)
    }

    fn write_block(&mut self, block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        let mut disk = MemoryDisk::new(&mut self.data)?;
        disk.write_block(block, buffer)
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        Ok(())
    }
}

struct MockConsole {
    written: Mutex<Vec<u8>>,
}

impl MockConsole {
    fn new() -> Self {
        Self {
            written: Mutex::new(Vec::new()),
        }
    }
}

impl ConsoleIo for MockConsole {
    fn read(&self, buf: &mut [u8]) -> Result<usize, FsError> {
        let src = b"ok";
        let n = buf.len().min(src.len());
        buf[..n].copy_from_slice(&src[..n]);
        Ok(n)
    }

    fn write(&self, data: &[u8]) -> Result<usize, FsError> {
        self.written.lock().extend_from_slice(data);
        Ok(data.len())
    }
}

struct LiveProcProvider {
    vfs: Vfs,
}

impl ProcStateProvider for LiveProcProvider {
    fn mounts_text(&self) -> String {
        self.vfs.mounts_text()
    }

    fn memory_kib(&self) -> (u64, u64) {
        (65536, 131072)
    }
}

fn make_ext4_vfs() -> (Vfs, Arc<Ext4Filesystem<OwnedVecDisk>>) {
    let disk = Ext4Fs::format(OwnedVecDisk::new(32 * 1024 * 1024)).unwrap();
    let ext4 = Ext4Fs::mount(disk).unwrap();
    let root_fs = Arc::new(Ext4Filesystem::new(ext4));
    let vfs = Vfs::new(root_fs.clone());
    (vfs, root_fs)
}

#[test]
fn vfs_paths_cwd_mounts_links_and_rename() {
    let (vfs, root_fs) = make_ext4_vfs();
    vfs.mount("/dev", Arc::new(DevFs::new(Arc::new(NullConsole))))
        .unwrap();

    vfs.mkdir("/", "/dir", 0o755).unwrap();
    vfs.mkdir("/dir", "sub", 0o755).unwrap();

    // 相对路径、cwd 与 `..` 规范化
    let f = vfs
        .open(
            "/dir/sub",
            "../note.txt",
            OpenFlags::RDWR | OpenFlags::CREAT | OpenFlags::EXCL,
            0o644,
        )
        .unwrap();
    assert_eq!(f.write(b"hello-vfs").unwrap(), 9);
    drop(f);

    // O_CREAT | O_EXCL 遇到已存在文件返回 AlreadyExists
    assert_eq!(
        vfs.open(
            "/dir",
            "note.txt",
            OpenFlags::RDWR | OpenFlags::CREAT | OpenFlags::EXCL,
            0o644
        )
        .err(),
        Some(FsError::AlreadyExists)
    );

    // 符号链接与硬链接
    vfs.symlink("/dir", "note.txt", "sym_note").unwrap();
    assert_eq!(vfs.readlink("/dir", "sym_note").unwrap(), "note.txt");
    assert_eq!(
        vfs.stat("/dir", "sym_note", false).unwrap().kind,
        NodeKind::Symlink
    );
    assert_eq!(vfs.stat("/dir", "sym_note", true).unwrap().size, 9);

    vfs.hard_link("/dir", "note.txt", "hard_note").unwrap();
    vfs.rename("/dir", "hard_note", "sub/moved.txt").unwrap();

    // 跨挂载点重命名返回 EXDEV (CrossDevice)
    assert_eq!(
        vfs.rename("/", "/dir/note.txt", "/dev/cannot"),
        Err(FsError::CrossDevice)
    );

    // 非空目录不能 rmdir
    assert_eq!(vfs.rmdir("/", "/dir/sub"), Err(FsError::NotEmpty));

    let entries = vfs.read_dir("/", "/dir/sub").unwrap();
    assert!(entries.iter().any(|e| e.name == "moved.txt"));

    vfs.sync_all().unwrap();
    root_fs.unmount().unwrap();
}

#[test]
fn fd_table_dup_fork_shared_offset_and_cloexec() {
    let (vfs, root_fs) = make_ext4_vfs();
    let file = vfs
        .open(
            "/",
            "/shared.txt",
            OpenFlags::RDWR | OpenFlags::CREAT,
            0o644,
        )
        .unwrap();
    assert_eq!(file.write(b"hello world").unwrap(), 11);
    assert_eq!(file.seek(SeekFrom::Start(0)).unwrap(), 0);

    let mut parent = FdTable::new();
    let fd1 = parent.alloc(file, true);
    let fd2 = parent.dup(fd1).unwrap();
    assert!(parent.is_cloexec(fd1).unwrap());
    assert!(!parent.is_cloexec(fd2).unwrap());

    // dup3 同号返回 EINVAL
    assert_eq!(parent.dup3(fd1, fd1, false), Err(FsError::InvalidInput));
    let fd10 = parent.dup3(fd1, 10, true).unwrap();
    assert_eq!(fd10, 10);
    assert!(parent.is_cloexec(fd10).unwrap());

    // dup 共享偏移
    let mut buf = [0u8; 5];
    assert_eq!(parent.get(fd1).unwrap().read(&mut buf).unwrap(), 5);
    assert_eq!(&buf, b"hello");

    let mut rest = [0u8; 6];
    assert_eq!(parent.get(fd2).unwrap().read(&mut rest).unwrap(), 6);
    assert_eq!(&rest, b" world");

    // fork 共享偏移
    let mut child = parent.fork_clone();
    assert_eq!(child.get(fd1).unwrap().seek(SeekFrom::Start(6)).unwrap(), 6);
    let mut tail = [0u8; 5];
    assert_eq!(parent.get(fd2).unwrap().read(&mut tail).unwrap(), 5);
    assert_eq!(&tail, b"world");

    // execve 关闭 cloexec FD，保留非 cloexec FD
    child.close_cloexec();
    assert_eq!(child.get(fd1).err(), Some(FsError::BadFd));
    assert_eq!(child.get(fd10).err(), Some(FsError::BadFd));
    assert!(child.get(fd2).is_ok());

    // 权限检查：只读 FD 不可写，错误 FD 返回 BadFd
    let ro = vfs.open("/", "/shared.txt", OpenFlags::RDONLY, 0).unwrap();
    assert_eq!(ro.write(b"x"), Err(FsError::BadFd));
    assert_eq!(parent.get(999).err(), Some(FsError::BadFd));
    assert_eq!(parent.close(999), Err(FsError::BadFd));

    drop(ro);
    drop(child);
    drop(parent);
    vfs.sync_all().unwrap();
    root_fs.unmount().unwrap();
}

#[test]
fn unlink_while_open_keeps_data_alive_until_last_fd_closes() {
    let (vfs, root_fs) = make_ext4_vfs();
    let f = vfs
        .open(
            "/",
            "/ephemeral.txt",
            OpenFlags::RDWR | OpenFlags::CREAT,
            0o644,
        )
        .unwrap();
    assert_eq!(f.write(b"alive").unwrap(), 5);

    let mut fds = FdTable::new();
    let fd1 = fds.alloc(f, false);
    let fd2 = fds.dup(fd1).unwrap();

    // 删除目录项后路径立即不可见
    vfs.unlink("/", "/ephemeral.txt").unwrap();
    assert_eq!(
        vfs.stat("/", "/ephemeral.txt", true),
        Err(FsError::NotFound)
    );

    // 已打开的 FD 仍可读、写、seek
    assert_eq!(fds.get(fd1).unwrap().seek(SeekFrom::Start(0)).unwrap(), 0);
    let mut buf = [0u8; 5];
    assert_eq!(fds.get(fd2).unwrap().read(&mut buf).unwrap(), 5);
    assert_eq!(&buf, b"alive");

    // 关闭第一个 FD，第二个仍有效
    fds.close(fd1).unwrap();
    assert_eq!(fds.get(fd2).unwrap().write(b"!").unwrap(), 1);
    assert_eq!(fds.get(fd2).unwrap().stat().unwrap().size, 6);

    // 关闭最后一个 FD，自动触发孤儿 inode 回收
    fds.close(fd2).unwrap();
    vfs.sync_all().unwrap();
    root_fs.unmount().unwrap();
}

#[test]
fn devfs_and_procfs_reflect_real_state_and_umount_busy_check() {
    let (vfs, root_fs) = make_ext4_vfs();
    let console = Arc::new(MockConsole::new());
    vfs.mount("/dev", Arc::new(DevFs::new(console.clone())))
        .unwrap();
    let proc_provider = Arc::new(LiveProcProvider { vfs: vfs.clone() });
    vfs.mount("/proc", Arc::new(ProcFs::new(proc_provider)))
        .unwrap();

    // /dev/null, /dev/zero, /dev/console
    let dev_null = vfs.open("/", "/dev/null", OpenFlags::RDWR, 0).unwrap();
    assert_eq!(dev_null.write(b"discard").unwrap(), 7);
    let mut buf = [0xaa; 8];
    assert_eq!(dev_null.read(&mut buf).unwrap(), 0);

    // 挂载点上有打开文件时禁止卸载
    assert_eq!(vfs.umount("/dev"), Err(FsError::Busy));
    drop(dev_null);

    let dev_zero = vfs.open("/", "/dev/zero", OpenFlags::RDONLY, 0).unwrap();
    assert_eq!(dev_zero.read(&mut buf).unwrap(), 8);
    assert_eq!(buf, [0u8; 8]);
    drop(dev_zero);

    let dev_con = vfs.open("/", "/dev/console", OpenFlags::RDWR, 0).unwrap();
    assert_eq!(dev_con.write(b"hi").unwrap(), 2);
    assert_eq!(&*console.written.lock(), b"hi");
    let mut cbuf = [0u8; 4];
    assert_eq!(dev_con.read(&mut cbuf).unwrap(), 2);
    assert_eq!(&cbuf[..2], b"ok");
    drop(dev_con);

    // /proc/mounts 与 /proc/meminfo 反映真实挂载与内存信息
    let mounts_f = vfs.open("/", "/proc/mounts", OpenFlags::RDONLY, 0).unwrap();
    let mut mtext = vec![0u8; 256];
    let n = mounts_f.read(&mut mtext).unwrap();
    let mstr = core::str::from_utf8(&mtext[..n]).unwrap();
    assert!(mstr.contains("ext4 / ext4"));
    assert!(mstr.contains("devtmpfs /dev devtmpfs"));
    assert!(mstr.contains("proc /proc proc"));
    drop(mounts_f);

    let mem_f = vfs
        .open("/", "/proc/meminfo", OpenFlags::RDONLY, 0)
        .unwrap();
    let mut mbuf = vec![0u8; 256];
    let mn = mem_f.read(&mut mbuf).unwrap();
    let mem_str = core::str::from_utf8(&mbuf[..mn]).unwrap();
    assert!(mem_str.contains("MemTotal:"));
    assert!(mem_str.contains("65536 kB"));
    drop(mem_f);

    // 关闭所有 /dev 文件后可以正常卸载，且 /proc/mounts 同步更新
    vfs.umount("/dev").unwrap();
    assert!(!vfs.mounts_text().contains("/dev"));

    vfs.sync_all().unwrap();
    root_fs.unmount().unwrap();
}

#[test]
fn symlink_dotdot_resolves_after_symlink_expansion() {
    let (vfs, root_fs) = make_ext4_vfs();
    vfs.mkdir("/", "/real", 0o755).unwrap();
    vfs.mkdir("/", "/real/sub", 0o755).unwrap();

    let root_data = vfs
        .open("/", "/data", OpenFlags::RDWR | OpenFlags::CREAT, 0o644)
        .unwrap();
    root_data.write(b"root-data").unwrap();
    drop(root_data);

    let real_data = vfs
        .open("/", "/real/data", OpenFlags::RDWR | OpenFlags::CREAT, 0o644)
        .unwrap();
    real_data.write(b"real-data").unwrap();
    drop(real_data);

    vfs.symlink("/", "/real/sub", "/alias").unwrap();

    // `/alias/../data` 应先展开 `/alias -> /real/sub` 再回退到 `/real/data`，不能截断 `/data`。
    let via_alias = vfs
        .open("/", "/alias/../data", OpenFlags::RDWR | OpenFlags::TRUNC, 0)
        .unwrap();
    via_alias.write(b"updated").unwrap();
    drop(via_alias);

    let mut buf = [0u8; 16];
    let f_root = vfs.open("/", "/data", OpenFlags::RDONLY, 0).unwrap();
    let n1 = f_root.read(&mut buf).unwrap();
    assert_eq!(&buf[..n1], b"root-data");
    drop(f_root);

    let f_real = vfs.open("/", "/real/data", OpenFlags::RDONLY, 0).unwrap();
    let n2 = f_real.read(&mut buf).unwrap();
    assert_eq!(&buf[..n2], b"updated");
    drop(f_real);

    // `unlink` 同样在展开符号链接后处理 `..`。
    vfs.unlink("/", "/alias/../data").unwrap();
    assert_eq!(vfs.stat("/", "/real/data", true), Err(FsError::NotFound));
    assert!(vfs.stat("/", "/data", true).is_ok());

    vfs.sync_all().unwrap();
    root_fs.unmount().unwrap();
}

#[test]
fn dangling_symlink_creat_creates_target_while_excl_and_nofollow_reject() {
    let (vfs, root_fs) = make_ext4_vfs();
    vfs.symlink("/", "/target", "/link").unwrap();

    // CREAT | EXCL 遇到悬空符号链接本身必须返回 AlreadyExists，且不创建目标。
    assert_eq!(
        vfs.open(
            "/",
            "/link",
            OpenFlags::RDWR | OpenFlags::CREAT | OpenFlags::EXCL,
            0o644
        )
        .err(),
        Some(FsError::AlreadyExists)
    );
    assert_eq!(vfs.stat("/", "/target", true), Err(FsError::NotFound));

    // NOFOLLOW 遇到符号链接返回 TooManySymlinks。
    assert_eq!(
        vfs.open("/", "/link", OpenFlags::RDONLY | OpenFlags::NOFOLLOW, 0)
            .err(),
        Some(FsError::TooManySymlinks)
    );

    // 不带 EXCL 的 CREAT 应沿悬空符号链接创建 `/target`。
    let f = vfs
        .open("/", "/link", OpenFlags::RDWR | OpenFlags::CREAT, 0o644)
        .unwrap();
    f.write(b"via-dangling").unwrap();
    drop(f);

    let tf = vfs.open("/", "/target", OpenFlags::RDONLY, 0).unwrap();
    let mut buf = [0u8; 16];
    let n = tf.read(&mut buf).unwrap();
    assert_eq!(&buf[..n], b"via-dangling");
    drop(tf);

    vfs.sync_all().unwrap();
    root_fs.unmount().unwrap();
}

#[test]
fn shared_backend_mounted_twice_shares_open_inode_lifecycle() {
    let (vfs, root_fs) = make_ext4_vfs();
    vfs.mount("/alias", root_fs.clone()).unwrap();

    let f = vfs
        .open(
            "/",
            "/shared_fs.txt",
            OpenFlags::RDWR | OpenFlags::CREAT,
            0o644,
        )
        .unwrap();
    f.write(b"stay-alive").unwrap();

    // 从第二个挂载点解除链接时，应共享同一后端的打开计数，不得提前回收 inode。
    vfs.unlink("/", "/alias/shared_fs.txt").unwrap();
    assert_eq!(f.seek(SeekFrom::Start(0)).unwrap(), 0);
    let mut buf = [0u8; 16];
    let n = f.read(&mut buf).unwrap();
    assert_eq!(&buf[..n], b"stay-alive");
    drop(f);

    // 卸载重复挂载点仅执行 sync，不影响根挂载点。
    vfs.umount("/alias").unwrap();
    vfs.sync_all().unwrap();
    root_fs.unmount().unwrap();
}

#[test]
fn independent_append_fds_write_atomically() {
    extern crate std;

    let (vfs, root_fs) = make_ext4_vfs();
    let f1 = vfs
        .open(
            "/",
            "/append.log",
            OpenFlags::WRONLY | OpenFlags::CREAT | OpenFlags::APPEND,
            0o644,
        )
        .unwrap();
    let f2 = vfs
        .open("/", "/append.log", OpenFlags::WRONLY | OpenFlags::APPEND, 0)
        .unwrap();

    std::thread::scope(|s| {
        let h1 = s.spawn(|| {
            for _ in 0..8 {
                assert_eq!(f1.write(b"aaa").unwrap(), 3);
            }
        });
        let h2 = s.spawn(|| {
            for _ in 0..8 {
                assert_eq!(f2.write(b"bbb").unwrap(), 3);
            }
        });
        h1.join().unwrap();
        h2.join().unwrap();
    });
    drop(f1);
    drop(f2);

    let rf = vfs.open("/", "/append.log", OpenFlags::RDONLY, 0).unwrap();
    let mut buf = vec![0u8; 64];
    let n = rf.read(&mut buf).unwrap();
    assert_eq!(n, 48);
    drop(rf);

    vfs.sync_all().unwrap();
    root_fs.unmount().unwrap();
}

struct FaultyFs {
    inner: Arc<Ext4Filesystem<OwnedVecDisk>>,
    fail_unmount: core::sync::atomic::AtomicBool,
    fail_reap: core::sync::atomic::AtomicBool,
    unmount_calls: core::sync::atomic::AtomicUsize,
    reap_successes: core::sync::atomic::AtomicUsize,
}

impl FaultyFs {
    fn new(inner: Arc<Ext4Filesystem<OwnedVecDisk>>) -> Self {
        Self {
            inner,
            fail_unmount: core::sync::atomic::AtomicBool::new(false),
            fail_reap: core::sync::atomic::AtomicBool::new(false),
            unmount_calls: core::sync::atomic::AtomicUsize::new(0),
            reap_successes: core::sync::atomic::AtomicUsize::new(0),
        }
    }
}

impl crate::fs::vfs::Filesystem for FaultyFs {
    fn name(&self) -> &'static str {
        self.inner.name()
    }
    fn root_inode(&self) -> u64 {
        self.inner.root_inode()
    }
    fn stat(&self, ino: u64) -> Result<crate::fs::vfs::Metadata, FsError> {
        self.inner.stat(ino)
    }
    fn lookup(&self, parent: u64, name: &str) -> Result<Option<crate::fs::vfs::Metadata>, FsError> {
        self.inner.lookup(parent, name)
    }
    fn read_dir(&self, dir_ino: u64) -> Result<Vec<crate::fs::vfs::DirEntry>, FsError> {
        self.inner.read_dir(dir_ino)
    }
    fn read_at(&self, ino: u64, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        self.inner.read_at(ino, offset, buf)
    }
    fn write_at(&self, ino: u64, offset: u64, data: &[u8]) -> Result<usize, FsError> {
        self.inner.write_at(ino, offset, data)
    }
    fn append_at(&self, ino: u64, data: &[u8]) -> Result<(u64, usize), FsError> {
        self.inner.append_at(ino, data)
    }
    fn truncate(&self, ino: u64, size: u64) -> Result<(), FsError> {
        self.inner.truncate(ino, size)
    }
    fn create_file(
        &self,
        parent: u64,
        name: &str,
        mode: u16,
    ) -> Result<crate::fs::vfs::Metadata, FsError> {
        self.inner.create_file(parent, name, mode)
    }
    fn create_dir(
        &self,
        parent: u64,
        name: &str,
        mode: u16,
    ) -> Result<crate::fs::vfs::Metadata, FsError> {
        self.inner.create_dir(parent, name, mode)
    }
    fn create_symlink(
        &self,
        parent: u64,
        name: &str,
        target: &str,
    ) -> Result<crate::fs::vfs::Metadata, FsError> {
        self.inner.create_symlink(parent, name, target)
    }
    fn read_symlink(&self, ino: u64) -> Result<String, FsError> {
        self.inner.read_symlink(ino)
    }
    fn hard_link(
        &self,
        target: u64,
        parent: u64,
        name: &str,
    ) -> Result<crate::fs::vfs::Metadata, FsError> {
        self.inner.hard_link(target, parent, name)
    }
    fn unlink(&self, parent: u64, name: &str) -> Result<(u64, bool), FsError> {
        self.inner.unlink(parent, name)
    }
    fn rmdir(&self, parent: u64, name: &str) -> Result<(u64, bool), FsError> {
        self.inner.rmdir(parent, name)
    }
    fn reap_unlinked(&self, ino: u64) -> Result<(), FsError> {
        if self.fail_reap.load(core::sync::atomic::Ordering::SeqCst) {
            return Err(FsError::Io);
        }
        self.inner.reap_unlinked(ino)?;
        self.reap_successes
            .fetch_add(1, core::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
    fn rename(
        &self,
        old_parent: u64,
        old_name: &str,
        new_parent: u64,
        new_name: &str,
    ) -> Result<Option<(u64, bool)>, FsError> {
        self.inner
            .rename(old_parent, old_name, new_parent, new_name)
    }
    fn sync(&self) -> Result<(), FsError> {
        self.inner.sync()
    }
    fn unmount(&self) -> Result<(), FsError> {
        self.unmount_calls
            .fetch_add(1, core::sync::atomic::Ordering::SeqCst);
        if self.fail_unmount.load(core::sync::atomic::Ordering::SeqCst) {
            return Err(FsError::Io);
        }
        self.inner.unmount()
    }
}

#[test]
fn umount_syncs_and_retains_mount_on_failure_and_retries_failed_reap() {
    let (vfs, root_fs) = make_ext4_vfs();
    let (_, sub_ext4) = make_ext4_vfs();
    let faulty = Arc::new(FaultyFs::new(sub_ext4));
    vfs.mount("/sub", faulty.clone()).unwrap();

    // 1. 失败的延迟回收应保留并在 sync_all 中重试上报。
    faulty
        .fail_reap
        .store(true, core::sync::atomic::Ordering::SeqCst);
    let f = vfs
        .open(
            "/sub",
            "orphan.txt",
            OpenFlags::RDWR | OpenFlags::CREAT,
            0o644,
        )
        .unwrap();
    f.write(b"tmp").unwrap();
    vfs.unlink("/sub", "orphan.txt").unwrap();
    drop(f); // Drop 时 reap_unlinked 失败，但状态必须保留。

    assert_eq!(vfs.sync_all(), Err(FsError::Io));
    assert_eq!(
        faulty
            .reap_successes
            .load(core::sync::atomic::Ordering::SeqCst),
        0
    );

    // 清除故障后 sync_all 重试并成功回收。
    faulty
        .fail_reap
        .store(false, core::sync::atomic::Ordering::SeqCst);
    vfs.sync_all().unwrap();
    assert_eq!(
        faulty
            .reap_successes
            .load(core::sync::atomic::Ordering::SeqCst),
        1
    );

    // 2. umount 后端卸载失败时必须返回错误且保留挂载，清除故障后可重试卸载成功。
    faulty
        .fail_unmount
        .store(true, core::sync::atomic::Ordering::SeqCst);
    assert_eq!(vfs.umount("/sub"), Err(FsError::Io));
    assert!(vfs.mounts_text().contains("/sub"));

    faulty
        .fail_unmount
        .store(false, core::sync::atomic::Ordering::SeqCst);
    vfs.umount("/sub").unwrap();
    assert!(!vfs.mounts_text().contains("/sub"));
    assert_eq!(
        faulty
            .unmount_calls
            .load(core::sync::atomic::Ordering::SeqCst),
        2
    );

    vfs.sync_all().unwrap();
    root_fs.unmount().unwrap();
}

#[test]
fn trailing_slash_on_regular_file_returns_enotdir_without_modifying_file() {
    let (vfs, root_fs) = make_ext4_vfs();
    let f = vfs
        .open(
            "/",
            "/report.txt",
            OpenFlags::RDWR | OpenFlags::CREAT,
            0o644,
        )
        .unwrap();
    f.write(b"keep-intact").unwrap();
    drop(f);

    assert_eq!(
        vfs.open("/", "/report.txt/", OpenFlags::WRONLY | OpenFlags::TRUNC, 0)
            .err(),
        Some(FsError::NotADirectory)
    );
    assert_eq!(vfs.unlink("/", "/report.txt/"), Err(FsError::NotADirectory));

    let rf = vfs.open("/", "/report.txt", OpenFlags::RDONLY, 0).unwrap();
    let mut buf = [0u8; 16];
    let n = rf.read(&mut buf).unwrap();
    assert_eq!(&buf[..n], b"keep-intact");
    drop(rf);

    vfs.sync_all().unwrap();
    root_fs.unmount().unwrap();
}

#[test]
fn active_mount_point_rejects_rmdir_and_rename_with_ebusy() {
    let (vfs, root_fs) = make_ext4_vfs();
    let (_, sub_ext4) = make_ext4_vfs();
    vfs.mkdir("/", "/mnt", 0o755).unwrap();
    vfs.mkdir("/", "/other", 0o755).unwrap();
    vfs.mount("/mnt", sub_ext4).unwrap();

    assert_eq!(vfs.rmdir("/", "/mnt"), Err(FsError::Busy));
    assert_eq!(vfs.rename("/", "/mnt", "/moved"), Err(FsError::Busy));
    assert_eq!(vfs.rename("/", "/other", "/mnt"), Err(FsError::Busy));

    vfs.umount("/mnt").unwrap();
    assert!(vfs.stat("/", "/mnt", true).is_ok());

    vfs.sync_all().unwrap();
    root_fs.unmount().unwrap();
}

#[test]
fn cross_mount_rename_on_same_backend_returns_exdev() {
    let (vfs, root_fs) = make_ext4_vfs();
    vfs.mount("/alias", root_fs.clone()).unwrap();

    let f = vfs
        .open("/", "/a", OpenFlags::RDWR | OpenFlags::CREAT, 0o644)
        .unwrap();
    f.write(b"x").unwrap();
    drop(f);

    assert_eq!(vfs.rename("/", "/a", "/alias/b"), Err(FsError::CrossDevice));
    assert_eq!(
        vfs.hard_link("/", "/a", "/alias/b"),
        Err(FsError::CrossDevice)
    );

    vfs.umount("/alias").unwrap();
    vfs.sync_all().unwrap();
    root_fs.unmount().unwrap();
}

#[test]
fn readonly_ext4_rejects_writable_open_with_erofs_and_shows_ro_in_proc_mounts() {
    let (vfs, root_fs) = make_ext4_vfs();

    // 构造只读 Ext4 镜像并挂载到 `/ro`
    let mut ro_disk = Ext4Fs::format(OwnedVecDisk::new(32 * 1024 * 1024)).unwrap();
    {
        let mut rw = Ext4Fs::mount(&mut ro_disk).unwrap();
        rw.write_file_all("/ro_file.txt", b"readonly-data").unwrap();
        rw.sync().unwrap();
        rw.unmount().unwrap();
    }
    let ro_ext4 = Ext4Fs::mount_readonly(ro_disk).unwrap();
    vfs.mount("/ro", Arc::new(Ext4Filesystem::new(ro_ext4)))
        .unwrap();
    let proc_provider = Arc::new(LiveProcProvider { vfs: vfs.clone() });
    vfs.mount("/proc", Arc::new(ProcFs::new(proc_provider)))
        .unwrap();

    assert_eq!(
        vfs.open("/", "/ro/ro_file.txt", OpenFlags::WRONLY, 0).err(),
        Some(FsError::ReadOnly)
    );
    assert_eq!(
        vfs.open("/", "/ro/ro_file.txt", OpenFlags::RDWR, 0).err(),
        Some(FsError::ReadOnly)
    );
    assert_eq!(
        vfs.open(
            "/",
            "/ro/new.txt",
            OpenFlags::RDWR | OpenFlags::CREAT,
            0o644
        )
        .err(),
        Some(FsError::ReadOnly)
    );

    let rf = vfs
        .open("/", "/ro/ro_file.txt", OpenFlags::RDONLY, 0)
        .unwrap();
    let mut buf = [0u8; 16];
    let n = rf.read(&mut buf).unwrap();
    assert_eq!(&buf[..n], b"readonly-data");
    drop(rf);

    let mf = vfs.open("/", "/proc/mounts", OpenFlags::RDONLY, 0).unwrap();
    let mut mbuf = vec![0u8; 256];
    let mn = mf.read(&mut mbuf).unwrap();
    let mstr = core::str::from_utf8(&mbuf[..mn]).unwrap();
    assert!(mstr.contains("ext4 / ext4 rw 0 0"));
    assert!(mstr.contains("ext4 /ro ext4 ro 0 0"));
    assert!(mstr.contains("proc /proc proc ro 0 0"));
    drop(mf);

    vfs.umount("/ro").unwrap();
    vfs.umount("/proc").unwrap();
    vfs.sync_all().unwrap();
    root_fs.unmount().unwrap();
}
