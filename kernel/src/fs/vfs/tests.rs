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
