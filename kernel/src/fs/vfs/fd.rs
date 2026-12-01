//! VFS 打开文件描述（OpenFileDescription）与进程级文件描述符表（FdTable）。
//!
//! 满足 POSIX 语义：
//! - `dup`/`dup3`/`fork` 共享同一份 `OpenFileDescription`（共享偏移量与访问标志）；
//! - `FD_CLOEXEC` 按 FD 槽位独立保存；
//! - 最后一个指向已 unlink inode 的 `OpenFileDescription` 释放时自动触发孤儿 inode 回收。

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use spin::Mutex;

use crate::fs::error::FsError;
use crate::fs::vfs::{
    DirEntry, Filesystem, FsKey, Metadata, MountId, NodeKind, OpenFlags, SeekFrom, VfsInner,
};

/// 打开文件描述（对应 Linux `struct file`），由 `FdTable` 通过 `Arc` 共享。
pub struct OpenFileDescription {
    fs: Arc<dyn Filesystem>,
    mount_id: MountId,
    fs_key: FsKey,
    ino: u64,
    kind: NodeKind,
    flags: OpenFlags,
    abs_path: String,
    offset: Mutex<u64>,
    vfs: Weak<VfsInner>,
}

impl OpenFileDescription {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        fs: Arc<dyn Filesystem>,
        mount_id: MountId,
        fs_key: FsKey,
        ino: u64,
        kind: NodeKind,
        flags: OpenFlags,
        abs_path: String,
        vfs: Weak<VfsInner>,
    ) -> Self {
        Self {
            fs,
            mount_id,
            fs_key,
            ino,
            kind,
            flags,
            abs_path,
            offset: Mutex::new(0),
            vfs,
        }
    }

    pub fn ino(&self) -> u64 {
        self.ino
    }

    pub fn kind(&self) -> NodeKind {
        self.kind
    }

    pub fn flags(&self) -> OpenFlags {
        self.flags
    }

    pub fn offset(&self) -> u64 {
        *self.offset.lock()
    }

    pub fn abs_path(&self) -> &str {
        &self.abs_path
    }

    pub fn is_read_only(&self) -> bool {
        self.fs.is_read_only()
    }

    pub fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        if !self.readable() {
            return Err(FsError::BadFd);
        }
        if self.kind == NodeKind::Directory {
            return Err(FsError::IsADirectory);
        }
        self.fs.read_at(self.ino, offset, buf)
    }

    fn readable(&self) -> bool {
        !self.flags.contains(OpenFlags::WRONLY) || self.flags.contains(OpenFlags::RDWR)
    }

    fn writable(&self) -> bool {
        self.flags.contains(OpenFlags::WRONLY) || self.flags.contains(OpenFlags::RDWR)
    }

    pub fn read(&self, buf: &mut [u8]) -> Result<usize, FsError> {
        if !self.readable() {
            return Err(FsError::BadFd);
        }
        if self.kind == NodeKind::Directory {
            return Err(FsError::IsADirectory);
        }
        let mut off = self.offset.lock();
        let n = self.fs.read_at(self.ino, *off, buf)?;
        *off = off.saturating_add(n as u64);
        Ok(n)
    }

    pub fn write(&self, data: &[u8]) -> Result<usize, FsError> {
        if !self.writable() {
            return Err(FsError::BadFd);
        }
        if self.kind == NodeKind::Directory {
            return Err(FsError::IsADirectory);
        }
        let mut off = self.offset.lock();
        if self.flags.contains(OpenFlags::APPEND) && self.kind == NodeKind::RegularFile {
            let (new_end, n) = self.fs.append_at(self.ino, data)?;
            *off = new_end;
            return Ok(n);
        }
        let n = self.fs.write_at(self.ino, *off, data)?;
        *off = off.saturating_add(n as u64);
        Ok(n)
    }

    pub fn seek(&self, pos: SeekFrom) -> Result<u64, FsError> {
        if matches!(self.kind, NodeKind::Fifo | NodeKind::Socket) {
            return Err(FsError::InvalidInput);
        }
        let mut off = self.offset.lock();
        let next: i128 = match pos {
            SeekFrom::Start(v) => i128::from(v),
            SeekFrom::Current(delta) => i128::from(*off) + i128::from(delta),
            SeekFrom::End(delta) => {
                let st = self.fs.stat(self.ino)?;
                i128::from(st.size) + i128::from(delta)
            }
        };
        if next < 0 || next > i128::from(u64::MAX) {
            return Err(FsError::InvalidInput);
        }
        *off = next as u64;
        Ok(*off)
    }

    pub fn stat(&self) -> Result<Metadata, FsError> {
        self.fs.stat(self.ino)
    }

    pub fn read_dir(&self) -> Result<Vec<DirEntry>, FsError> {
        if self.kind != NodeKind::Directory {
            return Err(FsError::NotADirectory);
        }
        let mut entries = self.fs.read_dir(self.ino)?;
        if let Some(vfs) = self.vfs.upgrade() {
            vfs.augment_dir_with_mounts(&self.abs_path, &mut entries);
        }
        Ok(entries)
    }

    pub fn truncate(&self, size: u64) -> Result<(), FsError> {
        if !self.writable() {
            return Err(FsError::BadFd);
        }
        if self.kind == NodeKind::Directory {
            return Err(FsError::IsADirectory);
        }
        self.fs.truncate(self.ino, size)
    }

    pub fn sync(&self) -> Result<(), FsError> {
        self.fs.sync()
    }
}

impl Drop for OpenFileDescription {
    fn drop(&mut self) {
        if let Some(vfs) = self.vfs.upgrade() {
            vfs.release_open_inode(self.mount_id, self.fs_key, self.ino, &self.fs);
        }
    }
}

/// 单个文件描述符槽位（按 FD 独立保存 `cloexec`）。
#[derive(Clone)]
struct FdSlot {
    file: Arc<OpenFileDescription>,
    cloexec: bool,
}

/// 进程级文件描述符表。
#[derive(Default)]
pub struct FdTable {
    slots: BTreeMap<usize, FdSlot>,
}

impl FdTable {
    pub const fn new() -> Self {
        Self {
            slots: BTreeMap::new(),
        }
    }

    /// 分配最小可用 FD 编号并安装打开文件描述。
    pub fn alloc(&mut self, file: Arc<OpenFileDescription>, cloexec: bool) -> usize {
        let mut fd = 0usize;
        while self.slots.contains_key(&fd) {
            fd += 1;
        }
        self.slots.insert(fd, FdSlot { file, cloexec });
        fd
    }

    /// 在指定 FD 编号处安装打开文件描述（若原位置已占用则自动替换并释放旧引用）。
    pub fn install(&mut self, fd: usize, file: Arc<OpenFileDescription>, cloexec: bool) {
        self.slots.insert(fd, FdSlot { file, cloexec });
    }

    pub fn get(&self, fd: usize) -> Result<Arc<OpenFileDescription>, FsError> {
        self.slots
            .get(&fd)
            .map(|slot| slot.file.clone())
            .ok_or(FsError::BadFd)
    }

    pub fn is_cloexec(&self, fd: usize) -> Result<bool, FsError> {
        self.slots
            .get(&fd)
            .map(|slot| slot.cloexec)
            .ok_or(FsError::BadFd)
    }

    pub fn set_cloexec(&mut self, fd: usize, cloexec: bool) -> Result<(), FsError> {
        let slot = self.slots.get_mut(&fd).ok_or(FsError::BadFd)?;
        slot.cloexec = cloexec;
        Ok(())
    }

    pub fn close(&mut self, fd: usize) -> Result<(), FsError> {
        self.slots.remove(&fd).map(|_| ()).ok_or(FsError::BadFd)
    }

    /// 复制 FD 到最小可用编号；新 FD 共享偏移与文件描述，但 `cloexec` 清零。
    pub fn dup(&mut self, old_fd: usize) -> Result<usize, FsError> {
        let file = self.get(old_fd)?;
        Ok(self.alloc(file, false))
    }

    /// 对应 Linux `dup3`：若 `old_fd == new_fd` 返回 `EINVAL`；否则覆盖安装并设置独立 `cloexec`。
    pub fn dup3(&mut self, old_fd: usize, new_fd: usize, cloexec: bool) -> Result<usize, FsError> {
        if old_fd == new_fd {
            return Err(FsError::InvalidInput);
        }
        let file = self.get(old_fd)?;
        self.slots.insert(new_fd, FdSlot { file, cloexec });
        Ok(new_fd)
    }

    /// 对应 `fork`：克隆 FD 表，父子进程共享每一份 `OpenFileDescription`（共享偏移与引用计数）。
    pub fn fork_clone(&self) -> Self {
        Self {
            slots: self.slots.clone(),
        }
    }

    /// 对应 `execve`：关闭所有带 `FD_CLOEXEC` 标志的描述符。
    pub fn close_cloexec(&mut self) {
        self.slots.retain(|_, slot| !slot.cloexec);
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}
