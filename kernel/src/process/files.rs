//! 进程层与统一 VFS 的桥接视图（含比赛镜像 `/musl`、`/glibc` 运行时别名与块读记账）。
use super::error::*;
use crate::block::{BlockDevice, BlockError};
use crate::fs::{FsError, Metadata, NodeKind, OpenFileDescription, OpenFlags, TmpFs, Vfs};
use alloc::{borrow::Cow, rc::Rc, string::String, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Default)]
pub struct Info {
    pub dev: u64,
    pub ino: u64,
    pub mode: u32,
    pub nlink: u32,
    pub uid: u32,
    pub gid: u32,
    pub rdev: u64,
    pub size: u64,
    pub blksize: u32,
    pub blocks: u64,
    /// 时间用 Linux timespec 的秒、纳秒表示。
    pub accessed: (i64, u32),
    pub modified: (i64, u32),
    pub changed: (i64, u32),
}

impl Info {
    pub fn directory(self) -> bool {
        self.mode & 0o170000 == 0o040000
    }

    pub fn from_vfs(m: Metadata) -> Self {
        let kind = match m.kind {
            NodeKind::RegularFile => 0o100000,
            NodeKind::Directory => 0o040000,
            NodeKind::Symlink => 0o120000,
            NodeKind::CharDevice => 0o020000,
            NodeKind::BlockDevice => 0o060000,
            NodeKind::Fifo => 0o010000,
            NodeKind::Socket => 0o140000,
        };
        Self {
            dev: m.dev,
            ino: m.ino,
            mode: kind | u32::from(m.mode & 0o7777),
            nlink: u32::from(m.nlink),
            uid: m.uid,
            gid: m.gid,
            rdev: 0,
            size: m.size,
            blksize: 4096,
            blocks: m.blocks,
            accessed: (i64::from(m.atime), 0),
            modified: (i64::from(m.mtime), 0),
            changed: (i64::from(m.ctime), 0),
        }
    }
}

/// 包装块设备以统计真实 512 字节块读取次数，供 `getrusage.ru_inblock` 记账。
pub struct CountingBlockDevice<D> {
    inner: D,
    sectors_read: Arc<AtomicU64>,
}

impl<D> CountingBlockDevice<D> {
    pub fn new(inner: D, sectors_read: Arc<AtomicU64>) -> Self {
        Self {
            inner,
            sectors_read,
        }
    }
}

impl<D: BlockDevice> BlockDevice for CountingBlockDevice<D> {
    fn block_count(&self) -> u64 {
        self.inner.block_count()
    }

    fn read_block(
        &mut self,
        block_id: u64,
        buf: &mut [u8],
    ) -> core::result::Result<(), BlockError> {
        self.inner.read_block(block_id, buf)?;
        self.sectors_read.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn write_block(&mut self, block_id: u64, buf: &[u8]) -> core::result::Result<(), BlockError> {
        self.inner.write_block(block_id, buf)
    }

    fn flush(&mut self) -> core::result::Result<(), BlockError> {
        self.inner.flush()
    }
}

pub trait ProgramFiles {
    /// 按已解析的可执行文件选择运行时，返回值属于这个进程。
    fn for_program(self: Rc<Self>, canonical: &str) -> Rc<dyn ProgramFiles>;
    /// 文件源完成的 512 字节块读取数，供当前执行系统调用的进程记账。
    fn sectors_read(&self) -> u64;
    fn info(&self, path: &str) -> Result<Info>;
    fn symlink_info(&self, path: &str) -> Result<Info>;
    fn is_read_only(&self, path: &str) -> Result<bool>;
    fn exists(&self, path: &str) -> Result<bool> {
        match self.info(path) {
            Ok(_) => Ok(true),
            Err(ENOENT) => Ok(false),
            Err(e) => Err(e),
        }
    }
    fn open_vfs(&self, path: &str, flags: OpenFlags, mode: u16)
    -> Result<Arc<OpenFileDescription>>;
    fn canonical(&self, path: &str) -> Result<String>;
    fn mkdir(&self, path: &str, mode: usize) -> Result<()>;
    fn unlink(&self, path: &str) -> Result<()>;
    fn rmdir(&self, path: &str) -> Result<()>;
    fn rename(&self, old_path: &str, new_path: &str) -> Result<()>;
    fn hard_link(&self, old_path: &str, new_path: &str) -> Result<()>;
    fn symlink(&self, target: &str, link_path: &str) -> Result<()>;
    fn readlink(&self, path: &str) -> Result<String>;
    fn mount_tmpfs(&self, target: &str, fs_name: &'static str) -> Result<()>;
    fn umount(&self, target: &str) -> Result<()>;
    fn sync_all(&self) -> Result<()>;

    fn executable(&self, path: &str) -> Result<Vec<u8>> {
        let info = self.info(path)?;
        if info.directory() || info.mode & 0o111 == 0 {
            return Err(EACCES);
        }
        let len = usize::try_from(info.size).map_err(|_| ENOMEM)?;
        let mut data = Vec::new();
        data.try_reserve_exact(len).map_err(|_| ENOMEM)?;
        data.resize(len, 0);
        let desc = self.open_vfs(path, OpenFlags::RDONLY, 0)?;
        let mut pos = 0;
        while pos < len {
            let n = desc.read(&mut data[pos..]).map_err(FsError::to_errno)?;
            if n == 0 {
                return Err(EIO);
            }
            pos += n;
        }
        Ok(data)
    }
}

#[derive(Clone)]
pub struct VfsVolume {
    vfs: Vfs,
    suite: Option<&'static str>,
    sectors_read: Arc<AtomicU64>,
}

impl VfsVolume {
    pub fn new(vfs: Vfs, sectors_read: Arc<AtomicU64>) -> Self {
        Self {
            vfs,
            suite: None,
            sectors_read,
        }
    }

    fn resolve<'a>(&self, path: &'a str) -> Result<Cow<'a, str>> {
        let Some(dir) = self.suite else {
            return Ok(Cow::Borrowed(path));
        };
        let alias = match path {
            "/bin/sh" | "/bin/busybox" => alloc::format!("{dir}/busybox"),
            "/lib/ld-linux-riscv64-lp64d.so.1" => "/glibc/lib/ld-linux-riscv64-lp64d.so.1".into(),
            // 这份比赛镜像的 musl libc 与 UnixBench 都使用 RISC-V 软浮点 ABI。
            "/lib/ld-musl-riscv64-sf.so.1" => "/musl/lib/libc.so".into(),
            s if s.starts_with("/lib/") => alloc::format!("{dir}{s}"),
            _ => return Ok(Cow::Borrowed(path)),
        };
        match self.vfs.stat("/", path, true) {
            Ok(_) => Ok(Cow::Borrowed(path)),
            Err(FsError::NotFound) => Ok(Cow::Owned(alias)),
            Err(e) => Err(e.to_errno()),
        }
    }
}

impl ProgramFiles for VfsVolume {
    fn for_program(self: Rc<Self>, canonical: &str) -> Rc<dyn ProgramFiles> {
        // 仅用于比赛盘的别名。fork 继承视图，exec 成功后再切换当前进程的视图。
        let suite = ["/musl", "/glibc"].into_iter().find(|dir| {
            canonical
                .strip_prefix(dir)
                .is_some_and(|tail| tail.starts_with('/'))
        });
        match suite {
            Some(dir) if self.suite != Some(dir) => Rc::new(Self {
                vfs: self.vfs.clone(),
                suite: Some(dir),
                sectors_read: self.sectors_read.clone(),
            }),
            _ => self,
        }
    }

    fn sectors_read(&self) -> u64 {
        self.sectors_read.load(Ordering::Relaxed)
    }

    fn info(&self, path: &str) -> Result<Info> {
        let resolved = self.resolve(path)?;
        self.vfs
            .stat("/", resolved.as_ref(), true)
            .map(Info::from_vfs)
            .map_err(FsError::to_errno)
    }

    fn symlink_info(&self, path: &str) -> Result<Info> {
        let resolved = self.resolve(path)?;
        self.vfs
            .stat("/", resolved.as_ref(), false)
            .map(Info::from_vfs)
            .map_err(FsError::to_errno)
    }

    fn is_read_only(&self, path: &str) -> Result<bool> {
        let resolved = self.resolve(path)?;
        self.vfs
            .is_read_only("/", resolved.as_ref())
            .map_err(FsError::to_errno)
    }

    fn open_vfs(
        &self,
        path: &str,
        flags: OpenFlags,
        mode: u16,
    ) -> Result<Arc<OpenFileDescription>> {
        let resolved = self.resolve(path)?;
        self.vfs
            .open("/", resolved.as_ref(), flags, mode)
            .map_err(FsError::to_errno)
    }

    fn canonical(&self, path: &str) -> Result<String> {
        let resolved = self.resolve(path)?;
        self.vfs
            .canonical_path("/", resolved.as_ref())
            .map_err(FsError::to_errno)
    }

    fn mkdir(&self, path: &str, mode: usize) -> Result<()> {
        let resolved = self.resolve(path)?;
        self.vfs
            .mkdir("/", resolved.as_ref(), (mode & 0o7777) as u16)
            .map(|_| ())
            .map_err(FsError::to_errno)
    }

    fn unlink(&self, path: &str) -> Result<()> {
        let resolved = self.resolve(path)?;
        self.vfs
            .unlink("/", resolved.as_ref())
            .map_err(FsError::to_errno)
    }

    fn rmdir(&self, path: &str) -> Result<()> {
        let resolved = self.resolve(path)?;
        self.vfs
            .rmdir("/", resolved.as_ref())
            .map_err(FsError::to_errno)
    }

    fn rename(&self, old_path: &str, new_path: &str) -> Result<()> {
        let old_res = self.resolve(old_path)?;
        let new_res = self.resolve(new_path)?;
        self.vfs
            .rename("/", old_res.as_ref(), new_res.as_ref())
            .map_err(FsError::to_errno)
    }

    fn hard_link(&self, old_path: &str, new_path: &str) -> Result<()> {
        let old_res = self.resolve(old_path)?;
        let new_res = self.resolve(new_path)?;
        self.vfs
            .hard_link("/", old_res.as_ref(), new_res.as_ref())
            .map(|_| ())
            .map_err(FsError::to_errno)
    }

    fn symlink(&self, target: &str, link_path: &str) -> Result<()> {
        let link_res = self.resolve(link_path)?;
        self.vfs
            .symlink("/", target, link_res.as_ref())
            .map(|_| ())
            .map_err(FsError::to_errno)
    }

    fn readlink(&self, path: &str) -> Result<String> {
        let resolved = self.resolve(path)?;
        self.vfs
            .readlink("/", resolved.as_ref())
            .map_err(FsError::to_errno)
    }

    fn mount_tmpfs(&self, target: &str, fs_name: &'static str) -> Result<()> {
        let canonical = self.canonical(target)?;
        self.vfs
            .mount(&canonical, Arc::new(TmpFs::new(fs_name)))
            .map_err(FsError::to_errno)
    }

    fn umount(&self, target: &str) -> Result<()> {
        let canonical = self.canonical(target)?;
        self.vfs.umount(&canonical).map_err(FsError::to_errno)
    }

    fn sync_all(&self) -> Result<()> {
        self.vfs.sync_all().map_err(FsError::to_errno)
    }
}
