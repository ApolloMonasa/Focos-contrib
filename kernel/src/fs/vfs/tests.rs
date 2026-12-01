//! VFS-001 轻量边界单测（仅覆盖纯逻辑：FD 表与路径/符号链接/只读边界；完整文件语义由官方测试回归验收）。

use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use crate::block::{BLOCK_SIZE, BlockDevice, BlockError, MemoryDisk};
use crate::fs::error::FsError;
use crate::fs::ext4::Ext4Fs;
use crate::fs::vfs::{DevFs, Ext4Filesystem, FdTable, NullConsole, OpenFlags, SeekFrom, Vfs};

struct VecDisk(Vec<u8>);

impl BlockDevice for VecDisk {
    fn block_count(&self) -> u64 {
        (self.0.len() / BLOCK_SIZE) as u64
    }
    fn read_block(&mut self, block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        MemoryDisk::new(&mut self.0)?.read_block(block, buffer)
    }
    fn write_block(&mut self, block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        MemoryDisk::new(&mut self.0)?.write_block(block, buffer)
    }
    fn flush(&mut self) -> Result<(), BlockError> {
        Ok(())
    }
}

fn make_ext4_vfs() -> (Vfs, Arc<Ext4Filesystem<VecDisk>>) {
    let disk = Ext4Fs::format(VecDisk(vec![0u8; 32 * 1024 * 1024])).unwrap();
    let root_fs = Arc::new(Ext4Filesystem::new(Ext4Fs::mount(disk).unwrap()));
    (Vfs::new(root_fs.clone()), root_fs)
}

#[test]
fn fd_table_dup_fork_shared_offset_and_unlink_while_open() {
    let (vfs, root_fs) = make_ext4_vfs();
    let f = vfs
        .open(
            "/",
            "/shared.txt",
            OpenFlags::RDWR | OpenFlags::CREAT,
            0o644,
        )
        .unwrap();
    assert_eq!(f.write(b"hello world").unwrap(), 11);
    assert_eq!(f.seek(SeekFrom::Start(0)).unwrap(), 0);

    let mut parent = FdTable::new();
    let fd1 = parent.alloc(f, true);
    let fd2 = parent.dup(fd1).unwrap();
    assert!(parent.is_cloexec(fd1).unwrap());
    assert!(!parent.is_cloexec(fd2).unwrap());
    assert_eq!(parent.dup3(fd1, fd1, false), Err(FsError::InvalidInput));

    let mut buf = [0u8; 5];
    assert_eq!(parent.get(fd1).unwrap().read(&mut buf).unwrap(), 5);
    assert_eq!(&buf, b"hello");

    let mut child = parent.fork_clone();
    let mut rest = [0u8; 6];
    assert_eq!(child.get(fd2).unwrap().read(&mut rest).unwrap(), 6);
    assert_eq!(&rest, b" world");

    child.close_cloexec();
    assert_eq!(child.get(fd1).err(), Some(FsError::BadFd));
    assert!(child.get(fd2).is_ok());

    // unlink-while-open：目录项删除后已打开 FD 仍可读，最后一个 FD 关闭时回收。
    vfs.unlink("/", "/shared.txt").unwrap();
    assert_eq!(vfs.stat("/", "/shared.txt", true), Err(FsError::NotFound));
    assert_eq!(child.get(fd2).unwrap().seek(SeekFrom::Start(0)).unwrap(), 0);
    assert_eq!(child.get(fd2).unwrap().read(&mut buf).unwrap(), 5);
    assert_eq!(&buf, b"hello");

    drop(child);
    drop(parent);
    vfs.sync_all().unwrap();
    root_fs.unmount().unwrap();
}

#[test]
fn vfs_symlink_dotdot_trailing_slash_and_mount_boundaries() {
    let (vfs, root_fs) = make_ext4_vfs();
    vfs.mount("/dev", Arc::new(DevFs::new(Arc::new(NullConsole))))
        .unwrap();
    vfs.mkdir("/", "/real", 0o755).unwrap();
    vfs.mkdir("/", "/real/sub", 0o755).unwrap();

    let f = vfs
        .open("/", "/real/data", OpenFlags::RDWR | OpenFlags::CREAT, 0o644)
        .unwrap();
    f.write(b"ok").unwrap();
    drop(f);

    // 符号链接展开后再处理 `..`，以及普通文件末尾 `/` 返回 ENOTDIR。
    vfs.symlink("/", "/real/sub", "/alias").unwrap();
    assert!(vfs.stat("/", "/alias/../data", true).is_ok());
    assert_eq!(
        vfs.open("/", "/real/data/", OpenFlags::WRONLY | OpenFlags::TRUNC, 0)
            .err(),
        Some(FsError::NotADirectory)
    );
    assert_eq!(vfs.unlink("/", "/real/data/"), Err(FsError::NotADirectory));

    // 悬空符号链接 + CREAT 创建目标；CREAT|EXCL 返回 AlreadyExists。
    vfs.symlink("/", "/created", "/dangling").unwrap();
    assert_eq!(
        vfs.open(
            "/",
            "/dangling",
            OpenFlags::RDWR | OpenFlags::CREAT | OpenFlags::EXCL,
            0o644
        )
        .err(),
        Some(FsError::AlreadyExists)
    );
    drop(
        vfs.open("/", "/dangling", OpenFlags::RDWR | OpenFlags::CREAT, 0o644)
            .unwrap(),
    );
    assert!(vfs.stat("/", "/created", true).is_ok());

    // 符号链接目标末尾 `/` 同样保留目录要求（不截断原文件），`CREAT|DIRECTORY` 返回 EINVAL 且不建文件。
    vfs.symlink("/", "/real/data/", "/link_slash").unwrap();
    assert_eq!(
        vfs.open("/", "/link_slash", OpenFlags::WRONLY | OpenFlags::TRUNC, 0)
            .err(),
        Some(FsError::NotADirectory)
    );
    assert_eq!(vfs.stat("/", "/real/data", true).unwrap().size, 2);
    assert_eq!(
        vfs.open(
            "/",
            "/new_dir_file",
            OpenFlags::RDWR | OpenFlags::CREAT | OpenFlags::DIRECTORY,
            0o644
        )
        .err(),
        Some(FsError::InvalidInput)
    );
    assert_eq!(vfs.stat("/", "/new_dir_file", true), Err(FsError::NotFound));

    // 虚拟挂载点在目录枚举中可见、禁止重复 mkdir，活跃挂载点及祖先目录禁止 rmdir/rename (EBUSY)。
    assert!(
        vfs.read_dir("/", "/")
            .unwrap()
            .iter()
            .any(|e| e.name == "dev")
    );
    assert_eq!(vfs.mkdir("/", "/dev", 0o755), Err(FsError::AlreadyExists));
    assert_eq!(vfs.rmdir("/", "/dev"), Err(FsError::Busy));
    assert_eq!(vfs.unlink("/", "/dev"), Err(FsError::Busy));
    assert_eq!(
        vfs.rename("/", "/real/data", "/dev/x"),
        Err(FsError::CrossDevice)
    );

    // 含活动子挂载的目录禁止 rename，普通文件不能作为挂载点。
    vfs.mount(
        "/real/sub/child",
        Arc::new(DevFs::new(Arc::new(NullConsole))),
    )
    .unwrap();
    assert_eq!(vfs.rename("/", "/real", "/moved"), Err(FsError::Busy));
    assert_eq!(
        vfs.mount("/real/data", Arc::new(DevFs::new(Arc::new(NullConsole)))),
        Err(FsError::NotADirectory)
    );
    vfs.umount("/real/sub/child").unwrap();

    vfs.umount("/dev").unwrap();
    vfs.sync_all().unwrap();
    root_fs.unmount().unwrap();
}
