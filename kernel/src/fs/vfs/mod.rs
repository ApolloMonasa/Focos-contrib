//! VFS-001：统一虚拟文件系统（挂载表、路径解析、符号链接、孤儿 inode 延迟回收）与 FD 接口。
//!
//! 架构无关，不依赖具体硬件、页表或架构条件编译。

pub mod ext4_adapter;
pub mod fd;
pub mod pseudo;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use bitflags::bitflags;
use spin::Mutex;

use crate::fs::error::FsError;
pub use ext4_adapter::Ext4Filesystem;
pub use fd::{FdTable, OpenFileDescription};
pub use pseudo::{ConsoleIo, DevFs, NullConsole, ProcFs, ProcStateProvider};

const MAX_SYMLINK_DEPTH: usize = 40;

pub(crate) type MountId = u64;

/// 统一 VFS 节点类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    RegularFile,
    Directory,
    Symlink,
    CharDevice,
    BlockDevice,
    Fifo,
    Socket,
}

/// 统一 VFS 元数据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metadata {
    pub dev: u64,
    pub ino: u64,
    pub kind: NodeKind,
    pub mode: u16,
    pub uid: u32,
    pub gid: u32,
    pub nlink: u16,
    pub size: u64,
    pub blocks: u64,
    pub atime: u32,
    pub mtime: u32,
    pub ctime: u32,
}

/// 统一 VFS 目录项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub ino: u64,
    pub kind: NodeKind,
    pub name: String,
}

/// 文件偏移定位基准。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeekFrom {
    Start(u64),
    Current(i64),
    End(i64),
}

bitflags! {
    /// 打开标志位（对齐 Linux/POSIX 语义）。
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct OpenFlags: u32 {
        const RDONLY    = 0;
        const WRONLY    = 1 << 0;
        const RDWR      = 1 << 1;
        const CREAT     = 1 << 2;
        const EXCL      = 1 << 3;
        const TRUNC     = 1 << 4;
        const APPEND    = 1 << 5;
        const DIRECTORY = 1 << 6;
        const NOFOLLOW  = 1 << 7;
        const CLOEXEC   = 1 << 8;
    }
}

/// 统一文件系统后端抽象（Ext4、FAT32、DevFs、ProcFs 均实现此接口）。
pub trait Filesystem: Send + Sync {
    fn name(&self) -> &'static str;
    fn root_inode(&self) -> u64;
    fn stat(&self, ino: u64) -> Result<Metadata, FsError>;
    fn lookup(&self, parent: u64, name: &str) -> Result<Option<Metadata>, FsError>;
    fn read_dir(&self, dir_ino: u64) -> Result<Vec<DirEntry>, FsError>;
    fn read_at(&self, ino: u64, offset: u64, buf: &mut [u8]) -> Result<usize, FsError>;
    fn write_at(&self, ino: u64, offset: u64, data: &[u8]) -> Result<usize, FsError>;
    fn truncate(&self, ino: u64, size: u64) -> Result<(), FsError>;
    fn create_file(&self, parent: u64, name: &str, mode: u16) -> Result<Metadata, FsError>;
    fn create_dir(&self, parent: u64, name: &str, mode: u16) -> Result<Metadata, FsError>;
    fn create_symlink(&self, parent: u64, name: &str, target: &str) -> Result<Metadata, FsError>;
    fn read_symlink(&self, ino: u64) -> Result<String, FsError>;
    fn hard_link(&self, target: u64, parent: u64, name: &str) -> Result<Metadata, FsError>;
    /// 返回 `(unlinked_ino, requires_reap)`。
    fn unlink(&self, parent: u64, name: &str) -> Result<(u64, bool), FsError>;
    /// 返回 `(removed_ino, requires_reap)`。
    fn rmdir(&self, parent: u64, name: &str) -> Result<(u64, bool), FsError>;
    fn reap_unlinked(&self, ino: u64) -> Result<(), FsError>;
    /// 返回被替换目标的 `(replaced_ino, requires_reap)`。
    fn rename(
        &self,
        old_parent: u64,
        old_name: &str,
        new_parent: u64,
        new_name: &str,
    ) -> Result<Option<(u64, bool)>, FsError>;
    fn sync(&self) -> Result<(), FsError>;
}

struct MountEntry {
    id: MountId,
    mount_point: String,
    fs: Arc<dyn Filesystem>,
}

#[derive(Default)]
struct OpenInodeState {
    open_count: usize,
    pending_reap: bool,
}

pub(crate) struct VfsInner {
    mounts: Mutex<Vec<MountEntry>>,
    next_mount_id: Mutex<MountId>,
    open_inodes: Mutex<BTreeMap<(MountId, u64), OpenInodeState>>,
}

impl VfsInner {
    fn acquire_open_inode(&self, mount_id: MountId, ino: u64) {
        let mut map = self.open_inodes.lock();
        let state = map.entry((mount_id, ino)).or_default();
        state.open_count = state.open_count.saturating_add(1);
    }

    pub(crate) fn release_open_inode(&self, mount_id: MountId, ino: u64, fs: &Arc<dyn Filesystem>) {
        let should_reap = {
            let mut map = self.open_inodes.lock();
            if let Some(state) = map.get_mut(&(mount_id, ino)) {
                state.open_count = state.open_count.saturating_sub(1);
                if state.open_count == 0 {
                    let reap = state.pending_reap;
                    map.remove(&(mount_id, ino));
                    reap
                } else {
                    false
                }
            } else {
                false
            }
        };
        if should_reap {
            let _ = fs.reap_unlinked(ino);
        }
    }

    fn handle_unlinked_inode(
        &self,
        mount_id: MountId,
        ino: u64,
        requires_reap: bool,
        fs: &Arc<dyn Filesystem>,
    ) -> Result<(), FsError> {
        if !requires_reap {
            return Ok(());
        }
        let reap_now = {
            let mut map = self.open_inodes.lock();
            if let Some(state) = map.get_mut(&(mount_id, ino)) {
                if state.open_count > 0 {
                    state.pending_reap = true;
                    false
                } else {
                    map.remove(&(mount_id, ino));
                    true
                }
            } else {
                true
            }
        };
        if reap_now {
            fs.reap_unlinked(ino)?;
        }
        Ok(())
    }
}

struct ResolvedNode {
    mount_id: MountId,
    fs: Arc<dyn Filesystem>,
    meta: Metadata,
}

/// 统一 VFS 入口，管理挂载表、路径解析、文件打开与生命周期。
#[derive(Clone)]
pub struct Vfs {
    inner: Arc<VfsInner>,
}

impl Vfs {
    pub fn new(root_fs: Arc<dyn Filesystem>) -> Self {
        let root = MountEntry {
            id: 1,
            mount_point: "/".to_string(),
            fs: root_fs,
        };
        Self {
            inner: Arc::new(VfsInner {
                mounts: Mutex::new(alloc::vec![root]),
                next_mount_id: Mutex::new(2),
                open_inodes: Mutex::new(BTreeMap::new()),
            }),
        }
    }

    /// 挂载子文件系统到绝对路径（如 `/dev`、`/proc`）。
    pub fn mount(&self, mount_point: &str, fs: Arc<dyn Filesystem>) -> Result<(), FsError> {
        let norm = normalize_abs_path("/", mount_point)?;
        if norm == "/" {
            return Err(FsError::Busy);
        }
        let mut mounts = self.inner.mounts.lock();
        if mounts.iter().any(|m| m.mount_point == norm) {
            return Err(FsError::Busy);
        }
        let mut next_id = self.inner.next_mount_id.lock();
        let id = *next_id;
        *next_id += 1;
        mounts.push(MountEntry {
            id,
            mount_point: norm,
            fs,
        });
        Ok(())
    }

    /// 卸载非根挂载点（若仍有打开文件则返回 `Busy`）。
    pub fn umount(&self, mount_point: &str) -> Result<(), FsError> {
        let norm = normalize_abs_path("/", mount_point)?;
        if norm == "/" {
            return Err(FsError::Busy);
        }
        let mut mounts = self.inner.mounts.lock();
        let pos = mounts
            .iter()
            .position(|m| m.mount_point == norm)
            .ok_or(FsError::NotFound)?;
        let mount_id = mounts[pos].id;
        {
            let open = self.inner.open_inodes.lock();
            if open
                .iter()
                .any(|((mid, _), st)| *mid == mount_id && st.open_count > 0)
            {
                return Err(FsError::Busy);
            }
        }
        mounts.remove(pos);
        Ok(())
    }

    /// 格式化当前挂载表，供 `/proc/mounts` 使用。
    pub fn mounts_text(&self) -> String {
        let mounts = self.inner.mounts.lock();
        let mut out = String::new();
        for m in mounts.iter() {
            let fs_name = m.fs.name();
            out.push_str(&format!("{fs_name} {} {fs_name} rw 0 0\n", m.mount_point));
        }
        out
    }

    /// 打开文件或目录，返回可供 `FdTable` 安装的 `Arc<OpenFileDescription>`。
    pub fn open(
        &self,
        cwd: &str,
        path: &str,
        flags: OpenFlags,
        mode: u16,
    ) -> Result<Arc<OpenFileDescription>, FsError> {
        let follow_last = !flags.contains(OpenFlags::NOFOLLOW);
        let resolved = match self.resolve(cwd, path, follow_last, 0) {
            Ok(node) => {
                if flags.contains(OpenFlags::CREAT | OpenFlags::EXCL) {
                    return Err(FsError::AlreadyExists);
                }
                if flags.contains(OpenFlags::NOFOLLOW) && node.meta.kind == NodeKind::Symlink {
                    return Err(FsError::TooManySymlinks);
                }
                node
            }
            Err(FsError::NotFound) if flags.contains(OpenFlags::CREAT) => {
                let (parent, name) = self.resolve_parent_and_name(cwd, path)?;
                let meta = parent.fs.create_file(parent.meta.ino, &name, mode)?;
                ResolvedNode {
                    mount_id: parent.mount_id,
                    fs: parent.fs,
                    meta,
                }
            }
            Err(err) => return Err(err),
        };

        if flags.contains(OpenFlags::DIRECTORY) && resolved.meta.kind != NodeKind::Directory {
            return Err(FsError::NotADirectory);
        }
        let writable = flags.contains(OpenFlags::WRONLY) || flags.contains(OpenFlags::RDWR);
        if resolved.meta.kind == NodeKind::Directory && writable {
            return Err(FsError::IsADirectory);
        }
        if flags.contains(OpenFlags::TRUNC)
            && writable
            && resolved.meta.kind == NodeKind::RegularFile
        {
            resolved.fs.truncate(resolved.meta.ino, 0)?;
        }

        self.inner
            .acquire_open_inode(resolved.mount_id, resolved.meta.ino);
        Ok(Arc::new(OpenFileDescription::new(
            resolved.fs,
            resolved.mount_id,
            resolved.meta.ino,
            resolved.meta.kind,
            flags,
            Arc::downgrade(&self.inner),
        )))
    }

    pub fn stat(&self, cwd: &str, path: &str, follow_last: bool) -> Result<Metadata, FsError> {
        Ok(self.resolve(cwd, path, follow_last, 0)?.meta)
    }

    pub fn read_dir(&self, cwd: &str, path: &str) -> Result<Vec<DirEntry>, FsError> {
        let node = self.resolve(cwd, path, true, 0)?;
        if node.meta.kind != NodeKind::Directory {
            return Err(FsError::NotADirectory);
        }
        node.fs.read_dir(node.meta.ino)
    }

    pub fn mkdir(&self, cwd: &str, path: &str, mode: u16) -> Result<Metadata, FsError> {
        let (parent, name) = self.resolve_parent_and_name(cwd, path)?;
        parent.fs.create_dir(parent.meta.ino, &name, mode)
    }

    pub fn symlink(&self, cwd: &str, target: &str, linkpath: &str) -> Result<Metadata, FsError> {
        let (parent, name) = self.resolve_parent_and_name(cwd, linkpath)?;
        parent.fs.create_symlink(parent.meta.ino, &name, target)
    }

    pub fn readlink(&self, cwd: &str, path: &str) -> Result<String, FsError> {
        let node = self.resolve(cwd, path, false, 0)?;
        if node.meta.kind != NodeKind::Symlink {
            return Err(FsError::InvalidInput);
        }
        node.fs.read_symlink(node.meta.ino)
    }

    pub fn hard_link(&self, cwd: &str, oldpath: &str, newpath: &str) -> Result<Metadata, FsError> {
        let target = self.resolve(cwd, oldpath, false, 0)?;
        let (new_parent, new_name) = self.resolve_parent_and_name(cwd, newpath)?;
        if target.mount_id != new_parent.mount_id {
            return Err(FsError::CrossDevice);
        }
        new_parent
            .fs
            .hard_link(target.meta.ino, new_parent.meta.ino, &new_name)
    }

    pub fn unlink(&self, cwd: &str, path: &str) -> Result<(), FsError> {
        let (parent, name) = self.resolve_parent_and_name(cwd, path)?;
        let (ino, requires_reap) = parent.fs.unlink(parent.meta.ino, &name)?;
        self.inner
            .handle_unlinked_inode(parent.mount_id, ino, requires_reap, &parent.fs)
    }

    pub fn rmdir(&self, cwd: &str, path: &str) -> Result<(), FsError> {
        let (parent, name) = self.resolve_parent_and_name(cwd, path)?;
        let (ino, requires_reap) = parent.fs.rmdir(parent.meta.ino, &name)?;
        self.inner
            .handle_unlinked_inode(parent.mount_id, ino, requires_reap, &parent.fs)
    }

    pub fn rename(&self, cwd: &str, oldpath: &str, newpath: &str) -> Result<(), FsError> {
        let (old_parent, old_name) = self.resolve_parent_and_name(cwd, oldpath)?;
        let (new_parent, new_name) = self.resolve_parent_and_name(cwd, newpath)?;
        if old_parent.mount_id != new_parent.mount_id {
            return Err(FsError::CrossDevice);
        }
        let replaced = old_parent.fs.rename(
            old_parent.meta.ino,
            &old_name,
            new_parent.meta.ino,
            &new_name,
        )?;
        if let Some((ino, requires_reap)) = replaced {
            self.inner.handle_unlinked_inode(
                old_parent.mount_id,
                ino,
                requires_reap,
                &old_parent.fs,
            )?;
        }
        Ok(())
    }

    pub fn sync_all(&self) -> Result<(), FsError> {
        let filesystems: Vec<Arc<dyn Filesystem>> = {
            let mounts = self.inner.mounts.lock();
            mounts.iter().map(|m| m.fs.clone()).collect()
        };
        for fs in filesystems {
            fs.sync()?;
        }
        Ok(())
    }

    fn find_mount(&self, abs_path: &str) -> (MountId, Arc<dyn Filesystem>, String) {
        let mounts = self.inner.mounts.lock();
        let mut best: Option<&MountEntry> = None;
        for m in mounts.iter() {
            let matched = m.mount_point == "/"
                || abs_path == m.mount_point
                || abs_path
                    .strip_prefix(&m.mount_point)
                    .is_some_and(|rest| rest.starts_with('/'));
            if matched && best.is_none_or(|prev| m.mount_point.len() > prev.mount_point.len()) {
                best = Some(m);
            }
        }
        let m = best.expect("root mount missing");
        let rel = if m.mount_point == "/" {
            abs_path.trim_start_matches('/').to_string()
        } else {
            abs_path
                .strip_prefix(&m.mount_point)
                .unwrap_or("")
                .trim_start_matches('/')
                .to_string()
        };
        (m.id, m.fs.clone(), rel)
    }

    fn resolve(
        &self,
        cwd: &str,
        path: &str,
        follow_last: bool,
        depth: usize,
    ) -> Result<ResolvedNode, FsError> {
        if depth > MAX_SYMLINK_DEPTH {
            return Err(FsError::TooManySymlinks);
        }
        let abs = normalize_abs_path(cwd, path)?;
        let (mount_id, fs, rel) = self.find_mount(&abs);
        let mut cur_ino = fs.root_inode();
        let mut cur_meta = fs.stat(cur_ino)?;
        if rel.is_empty() {
            return Ok(ResolvedNode {
                mount_id,
                fs,
                meta: cur_meta,
            });
        }

        let comps: Vec<&str> = rel.split('/').filter(|c| !c.is_empty()).collect();
        let mut traversed = String::from(if abs.starts_with('/') { "" } else { "/" });
        let mount_prefix = {
            let mounts = self.inner.mounts.lock();
            mounts
                .iter()
                .find(|m| m.id == mount_id)
                .map(|m| m.mount_point.clone())
                .unwrap_or_else(|| "/".to_string())
        };
        if mount_prefix != "/" {
            traversed.push_str(&mount_prefix);
        }

        for (idx, comp) in comps.iter().enumerate() {
            let is_last = idx + 1 == comps.len();
            if cur_meta.kind != NodeKind::Directory {
                return Err(FsError::NotADirectory);
            }
            let next = fs.lookup(cur_ino, comp)?.ok_or(FsError::NotFound)?;
            if next.kind == NodeKind::Symlink && (!is_last || follow_last) {
                let target = fs.read_symlink(next.ino)?;
                let base_dir = if traversed.is_empty() {
                    "/"
                } else {
                    traversed.as_str()
                };
                let mut combined = if target.starts_with('/') {
                    target
                } else if base_dir == "/" {
                    format!("/{target}")
                } else {
                    format!("{base_dir}/{target}")
                };
                if !is_last {
                    for rest in &comps[idx + 1..] {
                        combined.push('/');
                        combined.push_str(rest);
                    }
                }
                return self.resolve("/", &combined, follow_last, depth + 1);
            }
            traversed.push('/');
            traversed.push_str(comp);
            cur_ino = next.ino;
            cur_meta = next;
        }

        Ok(ResolvedNode {
            mount_id,
            fs,
            meta: cur_meta,
        })
    }

    fn resolve_parent_and_name(
        &self,
        cwd: &str,
        path: &str,
    ) -> Result<(ResolvedNode, String), FsError> {
        let abs = normalize_abs_path(cwd, path)?;
        if abs == "/" {
            return Err(FsError::InvalidInput);
        }
        let (parent_path, name) = match abs.rsplit_once('/') {
            Some(("", n)) => ("/", n),
            Some((p, n)) => (p, n),
            None => return Err(FsError::InvalidInput),
        };
        if name.is_empty() || name == "." || name == ".." {
            return Err(FsError::InvalidInput);
        }
        let parent = self.resolve("/", parent_path, true, 0)?;
        if parent.meta.kind != NodeKind::Directory {
            return Err(FsError::NotADirectory);
        }
        Ok((parent, name.to_string()))
    }
}

/// 规范化绝对路径（处理相对 `cwd`、`.`、`..`、重复斜杠）。
pub fn normalize_abs_path(cwd: &str, path: &str) -> Result<String, FsError> {
    if path.is_empty() {
        return Err(FsError::NotFound);
    }
    let mut parts: Vec<&str> = Vec::new();
    if !path.starts_with('/') {
        for c in cwd.split('/').filter(|c| !c.is_empty()) {
            match c {
                "." => {}
                ".." => {
                    parts.pop();
                }
                other => parts.push(other),
            }
        }
    }
    for c in path.split('/').filter(|c| !c.is_empty()) {
        match c {
            "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        Ok("/".to_string())
    } else {
        let mut out = String::new();
        for p in parts {
            out.push('/');
            out.push_str(p);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests;
