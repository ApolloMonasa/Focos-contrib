//! 架构无关的 `/dev` 与 `/proc` 伪文件系统后端。

use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use crate::fs::error::FsError;
use crate::fs::vfs::{DirEntry, Filesystem, Metadata, NodeKind};

const DEV_ROOT_INO: u64 = 1;
const DEV_NULL_INO: u64 = 2;
const DEV_ZERO_INO: u64 = 3;
const DEV_CONSOLE_INO: u64 = 4;

/// 控制台 I/O 回调接口，用于隔离 `/dev/console` 与底层架构/驱动。
pub trait ConsoleIo: Send + Sync {
    fn read(&self, buf: &mut [u8]) -> Result<usize, FsError>;
    fn write(&self, data: &[u8]) -> Result<usize, FsError>;
}

/// 默认无输入、丢弃输出的占位控制台（供 host 单测或早期启动使用）。
pub struct NullConsole;

impl ConsoleIo for NullConsole {
    fn read(&self, _buf: &mut [u8]) -> Result<usize, FsError> {
        Ok(0)
    }

    fn write(&self, data: &[u8]) -> Result<usize, FsError> {
        Ok(data.len())
    }
}

/// `/dev` 伪文件系统：提供 `null`、`zero`、`console`。
pub struct DevFs {
    console: Arc<dyn ConsoleIo>,
}

impl DevFs {
    pub fn new(console: Arc<dyn ConsoleIo>) -> Self {
        Self { console }
    }

    fn dev_meta(ino: u64, kind: NodeKind, mode: u16) -> Metadata {
        Metadata {
            dev: 2,
            ino,
            kind,
            mode,
            uid: 0,
            gid: 0,
            nlink: if kind == NodeKind::Directory { 2 } else { 1 },
            size: 0,
            blocks: 0,
            atime: 0,
            mtime: 0,
            ctime: 0,
        }
    }
}

impl Filesystem for DevFs {
    fn name(&self) -> &'static str {
        "devtmpfs"
    }

    fn root_inode(&self) -> u64 {
        DEV_ROOT_INO
    }

    fn stat(&self, ino: u64) -> Result<Metadata, FsError> {
        match ino {
            DEV_ROOT_INO => Ok(Self::dev_meta(ino, NodeKind::Directory, 0o040755)),
            DEV_NULL_INO => Ok(Self::dev_meta(ino, NodeKind::CharDevice, 0o020666)),
            DEV_ZERO_INO => Ok(Self::dev_meta(ino, NodeKind::CharDevice, 0o020666)),
            DEV_CONSOLE_INO => Ok(Self::dev_meta(ino, NodeKind::CharDevice, 0o020620)),
            _ => Err(FsError::NotFound),
        }
    }

    fn lookup(&self, parent: u64, name: &str) -> Result<Option<Metadata>, FsError> {
        if parent != DEV_ROOT_INO {
            return Err(FsError::NotADirectory);
        }
        let ino = match name {
            "." | ".." => DEV_ROOT_INO,
            "null" => DEV_NULL_INO,
            "zero" => DEV_ZERO_INO,
            "console" | "tty" => DEV_CONSOLE_INO,
            _ => return Ok(None),
        };
        self.stat(ino).map(Some)
    }

    fn read_dir(&self, dir_ino: u64) -> Result<Vec<DirEntry>, FsError> {
        if dir_ino != DEV_ROOT_INO {
            return Err(FsError::NotADirectory);
        }
        Ok(vec![
            DirEntry {
                ino: DEV_ROOT_INO,
                kind: NodeKind::Directory,
                name: ".".to_string(),
            },
            DirEntry {
                ino: DEV_ROOT_INO,
                kind: NodeKind::Directory,
                name: "..".to_string(),
            },
            DirEntry {
                ino: DEV_NULL_INO,
                kind: NodeKind::CharDevice,
                name: "null".to_string(),
            },
            DirEntry {
                ino: DEV_ZERO_INO,
                kind: NodeKind::CharDevice,
                name: "zero".to_string(),
            },
            DirEntry {
                ino: DEV_CONSOLE_INO,
                kind: NodeKind::CharDevice,
                name: "console".to_string(),
            },
        ])
    }

    fn read_at(&self, ino: u64, _offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        match ino {
            DEV_NULL_INO => Ok(0),
            DEV_ZERO_INO => {
                buf.fill(0);
                Ok(buf.len())
            }
            DEV_CONSOLE_INO => self.console.read(buf),
            DEV_ROOT_INO => Err(FsError::IsADirectory),
            _ => Err(FsError::NotFound),
        }
    }

    fn write_at(&self, ino: u64, _offset: u64, data: &[u8]) -> Result<usize, FsError> {
        match ino {
            DEV_NULL_INO | DEV_ZERO_INO => Ok(data.len()),
            DEV_CONSOLE_INO => self.console.write(data),
            DEV_ROOT_INO => Err(FsError::IsADirectory),
            _ => Err(FsError::NotFound),
        }
    }

    fn truncate(&self, ino: u64, _size: u64) -> Result<(), FsError> {
        match ino {
            DEV_NULL_INO | DEV_ZERO_INO | DEV_CONSOLE_INO => Ok(()),
            DEV_ROOT_INO => Err(FsError::IsADirectory),
            _ => Err(FsError::NotFound),
        }
    }

    fn create_file(&self, _parent: u64, _name: &str, _mode: u16) -> Result<Metadata, FsError> {
        Err(FsError::ReadOnly)
    }

    fn create_dir(&self, _parent: u64, _name: &str, _mode: u16) -> Result<Metadata, FsError> {
        Err(FsError::ReadOnly)
    }

    fn create_symlink(
        &self,
        _parent: u64,
        _name: &str,
        _target: &str,
    ) -> Result<Metadata, FsError> {
        Err(FsError::ReadOnly)
    }

    fn read_symlink(&self, _ino: u64) -> Result<String, FsError> {
        Err(FsError::InvalidInput)
    }

    fn hard_link(&self, _target: u64, _parent: u64, _name: &str) -> Result<Metadata, FsError> {
        Err(FsError::ReadOnly)
    }

    fn unlink(&self, _parent: u64, _name: &str) -> Result<(u64, bool), FsError> {
        Err(FsError::ReadOnly)
    }

    fn rmdir(&self, _parent: u64, _name: &str) -> Result<(u64, bool), FsError> {
        Err(FsError::ReadOnly)
    }

    fn reap_unlinked(&self, _ino: u64) -> Result<(), FsError> {
        Ok(())
    }

    fn rename(
        &self,
        _old_parent: u64,
        _old_name: &str,
        _new_parent: u64,
        _new_name: &str,
    ) -> Result<Option<(u64, bool)>, FsError> {
        Err(FsError::ReadOnly)
    }

    fn sync(&self) -> Result<(), FsError> {
        Ok(())
    }
}

const PROC_ROOT_INO: u64 = 1;
const PROC_MOUNTS_INO: u64 = 2;
const PROC_MEMINFO_INO: u64 = 3;
const PROC_VERSION_INO: u64 = 4;

/// `/proc` 动态状态提供方，返回真实的内核运行时状态。
pub trait ProcStateProvider: Send + Sync {
    /// 返回 `/proc/mounts` 的实时挂载表文本。
    fn mounts_text(&self) -> String;
    /// 返回当前可用物理内存（KiB）与总物理内存（KiB）。
    fn memory_kib(&self) -> (u64, u64);
}

/// `/proc` 伪文件系统：提供 `mounts`、`meminfo`、`version`。
pub struct ProcFs {
    provider: Arc<dyn ProcStateProvider>,
}

impl ProcFs {
    pub fn new(provider: Arc<dyn ProcStateProvider>) -> Self {
        Self { provider }
    }

    fn render_file(&self, ino: u64) -> Result<String, FsError> {
        match ino {
            PROC_MOUNTS_INO => Ok(self.provider.mounts_text()),
            PROC_MEMINFO_INO => {
                let (free_kib, total_kib) = self.provider.memory_kib();
                Ok(format!(
                    "MemTotal:       {total_kib} kB\nMemFree:        {free_kib} kB\nMemAvailable:   {free_kib} kB\n"
                ))
            }
            PROC_VERSION_INO => Ok("FocOS version 0.1.0 (Rust no_std)\n".to_string()),
            _ => Err(FsError::NotFound),
        }
    }

    fn proc_meta(ino: u64, kind: NodeKind, mode: u16, size: u64) -> Metadata {
        Metadata {
            dev: 3,
            ino,
            kind,
            mode,
            uid: 0,
            gid: 0,
            nlink: if kind == NodeKind::Directory { 2 } else { 1 },
            size,
            blocks: 0,
            atime: 0,
            mtime: 0,
            ctime: 0,
        }
    }
}

impl Filesystem for ProcFs {
    fn name(&self) -> &'static str {
        "proc"
    }

    fn is_read_only(&self) -> bool {
        true
    }

    fn root_inode(&self) -> u64 {
        PROC_ROOT_INO
    }

    fn stat(&self, ino: u64) -> Result<Metadata, FsError> {
        match ino {
            PROC_ROOT_INO => Ok(Self::proc_meta(ino, NodeKind::Directory, 0o040555, 0)),
            PROC_MOUNTS_INO | PROC_MEMINFO_INO | PROC_VERSION_INO => {
                let content = self.render_file(ino)?;
                Ok(Self::proc_meta(
                    ino,
                    NodeKind::RegularFile,
                    0o100444,
                    content.len() as u64,
                ))
            }
            _ => Err(FsError::NotFound),
        }
    }

    fn lookup(&self, parent: u64, name: &str) -> Result<Option<Metadata>, FsError> {
        if parent != PROC_ROOT_INO {
            return Err(FsError::NotADirectory);
        }
        let ino = match name {
            "." | ".." => PROC_ROOT_INO,
            "mounts" => PROC_MOUNTS_INO,
            "meminfo" => PROC_MEMINFO_INO,
            "version" => PROC_VERSION_INO,
            _ => return Ok(None),
        };
        self.stat(ino).map(Some)
    }

    fn read_dir(&self, dir_ino: u64) -> Result<Vec<DirEntry>, FsError> {
        if dir_ino != PROC_ROOT_INO {
            return Err(FsError::NotADirectory);
        }
        Ok(vec![
            DirEntry {
                ino: PROC_ROOT_INO,
                kind: NodeKind::Directory,
                name: ".".to_string(),
            },
            DirEntry {
                ino: PROC_ROOT_INO,
                kind: NodeKind::Directory,
                name: "..".to_string(),
            },
            DirEntry {
                ino: PROC_MOUNTS_INO,
                kind: NodeKind::RegularFile,
                name: "mounts".to_string(),
            },
            DirEntry {
                ino: PROC_MEMINFO_INO,
                kind: NodeKind::RegularFile,
                name: "meminfo".to_string(),
            },
            DirEntry {
                ino: PROC_VERSION_INO,
                kind: NodeKind::RegularFile,
                name: "version".to_string(),
            },
        ])
    }

    fn read_at(&self, ino: u64, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        if ino == PROC_ROOT_INO {
            return Err(FsError::IsADirectory);
        }
        let content = self.render_file(ino)?;
        let bytes = content.as_bytes();
        let Ok(start) = usize::try_from(offset) else {
            return Ok(0);
        };
        if start >= bytes.len() {
            return Ok(0);
        }
        let n = buf.len().min(bytes.len() - start);
        buf[..n].copy_from_slice(&bytes[start..start + n]);
        Ok(n)
    }

    fn write_at(&self, _ino: u64, _offset: u64, _data: &[u8]) -> Result<usize, FsError> {
        Err(FsError::ReadOnly)
    }

    fn truncate(&self, _ino: u64, _size: u64) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }

    fn create_file(&self, _parent: u64, _name: &str, _mode: u16) -> Result<Metadata, FsError> {
        Err(FsError::ReadOnly)
    }

    fn create_dir(&self, _parent: u64, _name: &str, _mode: u16) -> Result<Metadata, FsError> {
        Err(FsError::ReadOnly)
    }

    fn create_symlink(
        &self,
        _parent: u64,
        _name: &str,
        _target: &str,
    ) -> Result<Metadata, FsError> {
        Err(FsError::ReadOnly)
    }

    fn read_symlink(&self, _ino: u64) -> Result<String, FsError> {
        Err(FsError::InvalidInput)
    }

    fn hard_link(&self, _target: u64, _parent: u64, _name: &str) -> Result<Metadata, FsError> {
        Err(FsError::ReadOnly)
    }

    fn unlink(&self, _parent: u64, _name: &str) -> Result<(u64, bool), FsError> {
        Err(FsError::ReadOnly)
    }

    fn rmdir(&self, _parent: u64, _name: &str) -> Result<(u64, bool), FsError> {
        Err(FsError::ReadOnly)
    }

    fn reap_unlinked(&self, _ino: u64) -> Result<(), FsError> {
        Ok(())
    }

    fn rename(
        &self,
        _old_parent: u64,
        _old_name: &str,
        _new_parent: u64,
        _new_name: &str,
    ) -> Result<Option<(u64, bool)>, FsError> {
        Err(FsError::ReadOnly)
    }

    fn sync(&self) -> Result<(), FsError> {
        Ok(())
    }
}

/// 轻量内存文件系统（用于 `mount`/`umount2` 临时挂载及 `/tmp`）。
pub struct TmpFs {
    fs_name: &'static str,
    dev_id: u64,
    state: spin::Mutex<TmpFsState>,
}

struct TmpFsState {
    next_ino: u64,
    nodes: alloc::collections::BTreeMap<u64, TmpNode>,
}

struct TmpNode {
    kind: NodeKind,
    mode: u16,
    nlink: u16,
    data: alloc::vec::Vec<u8>,
    entries: alloc::collections::BTreeMap<String, u64>,
    parent: u64,
}

static NEXT_TMPFS_DEV_ID: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1000);

impl TmpFs {
    pub fn new(fs_name: &'static str) -> Self {
        let mut nodes = alloc::collections::BTreeMap::new();
        nodes.insert(
            1,
            TmpNode {
                kind: NodeKind::Directory,
                mode: 0o040755,
                nlink: 2,
                data: alloc::vec::Vec::new(),
                entries: alloc::collections::BTreeMap::new(),
                parent: 1,
            },
        );
        Self {
            fs_name,
            dev_id: NEXT_TMPFS_DEV_ID.fetch_add(1, core::sync::atomic::Ordering::Relaxed),
            state: spin::Mutex::new(TmpFsState { next_ino: 2, nodes }),
        }
    }

    fn meta(&self, ino: u64, node: &TmpNode) -> Metadata {
        Metadata {
            dev: self.dev_id,
            ino,
            kind: node.kind,
            mode: node.mode,
            uid: 0,
            gid: 0,
            nlink: node.nlink,
            size: node.data.len() as u64,
            blocks: (node.data.len() as u64).div_ceil(512),
            atime: 0,
            mtime: 0,
            ctime: 0,
        }
    }
}

impl Filesystem for TmpFs {
    fn name(&self) -> &'static str {
        self.fs_name
    }

    fn root_inode(&self) -> u64 {
        1
    }

    fn stat(&self, ino: u64) -> Result<Metadata, FsError> {
        let st = self.state.lock();
        let node = st.nodes.get(&ino).ok_or(FsError::NotFound)?;
        Ok(self.meta(ino, node))
    }

    fn lookup(&self, parent: u64, name: &str) -> Result<Option<Metadata>, FsError> {
        let st = self.state.lock();
        let dir = st.nodes.get(&parent).ok_or(FsError::NotFound)?;
        if dir.kind != NodeKind::Directory {
            return Err(FsError::NotADirectory);
        }
        let child_ino = match name {
            "." => parent,
            ".." => dir.parent,
            other => match dir.entries.get(other) {
                Some(&ino) => ino,
                None => return Ok(None),
            },
        };
        let child = st.nodes.get(&child_ino).ok_or(FsError::NotFound)?;
        Ok(Some(self.meta(child_ino, child)))
    }

    fn read_dir(&self, dir_ino: u64) -> Result<Vec<DirEntry>, FsError> {
        let st = self.state.lock();
        let dir = st.nodes.get(&dir_ino).ok_or(FsError::NotFound)?;
        if dir.kind != NodeKind::Directory {
            return Err(FsError::NotADirectory);
        }
        let mut out = alloc::vec![
            DirEntry {
                ino: dir_ino,
                kind: NodeKind::Directory,
                name: ".".to_string(),
            },
            DirEntry {
                ino: dir.parent,
                kind: NodeKind::Directory,
                name: "..".to_string(),
            },
        ];
        for (name, &ino) in &dir.entries {
            if let Some(node) = st.nodes.get(&ino) {
                out.push(DirEntry {
                    ino,
                    kind: node.kind,
                    name: name.clone(),
                });
            }
        }
        Ok(out)
    }

    fn read_at(&self, ino: u64, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let st = self.state.lock();
        let node = st.nodes.get(&ino).ok_or(FsError::NotFound)?;
        if node.kind == NodeKind::Directory {
            return Err(FsError::IsADirectory);
        }
        let off = usize::try_from(offset).unwrap_or(usize::MAX);
        if off >= node.data.len() {
            return Ok(0);
        }
        let n = buf.len().min(node.data.len() - off);
        buf[..n].copy_from_slice(&node.data[off..off + n]);
        Ok(n)
    }

    fn write_at(&self, ino: u64, offset: u64, data: &[u8]) -> Result<usize, FsError> {
        let mut st = self.state.lock();
        let node = st.nodes.get_mut(&ino).ok_or(FsError::NotFound)?;
        if node.kind == NodeKind::Directory {
            return Err(FsError::IsADirectory);
        }
        let off = usize::try_from(offset).map_err(|_| FsError::InvalidInput)?;
        let end = off.checked_add(data.len()).ok_or(FsError::InvalidInput)?;
        if end > node.data.len() {
            node.data.resize(end, 0);
        }
        node.data[off..end].copy_from_slice(data);
        Ok(data.len())
    }

    fn truncate(&self, ino: u64, size: u64) -> Result<(), FsError> {
        let mut st = self.state.lock();
        let node = st.nodes.get_mut(&ino).ok_or(FsError::NotFound)?;
        if node.kind == NodeKind::Directory {
            return Err(FsError::IsADirectory);
        }
        let new_len = usize::try_from(size).map_err(|_| FsError::InvalidInput)?;
        node.data.resize(new_len, 0);
        Ok(())
    }

    fn create_file(&self, parent: u64, name: &str, mode: u16) -> Result<Metadata, FsError> {
        let mut st = self.state.lock();
        let dir = st.nodes.get(&parent).ok_or(FsError::NotFound)?;
        if dir.kind != NodeKind::Directory {
            return Err(FsError::NotADirectory);
        }
        if dir.entries.contains_key(name) {
            return Err(FsError::AlreadyExists);
        }
        let ino = st.next_ino;
        st.next_ino += 1;
        let node = TmpNode {
            kind: NodeKind::RegularFile,
            mode: 0o100000 | (mode & 0o7777),
            nlink: 1,
            data: alloc::vec::Vec::new(),
            entries: alloc::collections::BTreeMap::new(),
            parent,
        };
        let meta = self.meta(ino, &node);
        st.nodes.insert(ino, node);
        st.nodes
            .get_mut(&parent)
            .expect("parent verified")
            .entries
            .insert(name.to_string(), ino);
        Ok(meta)
    }

    fn create_dir(&self, parent: u64, name: &str, mode: u16) -> Result<Metadata, FsError> {
        let mut st = self.state.lock();
        let dir = st.nodes.get(&parent).ok_or(FsError::NotFound)?;
        if dir.kind != NodeKind::Directory {
            return Err(FsError::NotADirectory);
        }
        if dir.entries.contains_key(name) {
            return Err(FsError::AlreadyExists);
        }
        let ino = st.next_ino;
        st.next_ino += 1;
        let node = TmpNode {
            kind: NodeKind::Directory,
            mode: 0o040000 | (mode & 0o7777),
            nlink: 2,
            data: alloc::vec::Vec::new(),
            entries: alloc::collections::BTreeMap::new(),
            parent,
        };
        let meta = self.meta(ino, &node);
        st.nodes.insert(ino, node);
        let p = st.nodes.get_mut(&parent).expect("parent verified");
        p.entries.insert(name.to_string(), ino);
        p.nlink = p.nlink.saturating_add(1);
        Ok(meta)
    }

    fn create_symlink(
        &self,
        _parent: u64,
        _name: &str,
        _target: &str,
    ) -> Result<Metadata, FsError> {
        Err(FsError::Unsupported)
    }

    fn read_symlink(&self, _ino: u64) -> Result<String, FsError> {
        Err(FsError::InvalidInput)
    }

    fn hard_link(&self, _target: u64, _parent: u64, _name: &str) -> Result<Metadata, FsError> {
        Err(FsError::Unsupported)
    }

    fn unlink(&self, parent: u64, name: &str) -> Result<(u64, bool), FsError> {
        let mut st = self.state.lock();
        let child_ino = {
            let dir = st.nodes.get(&parent).ok_or(FsError::NotFound)?;
            if dir.kind != NodeKind::Directory {
                return Err(FsError::NotADirectory);
            }
            *dir.entries.get(name).ok_or(FsError::NotFound)?
        };
        if st.nodes.get(&child_ino).map(|n| n.kind) == Some(NodeKind::Directory) {
            return Err(FsError::IsADirectory);
        }
        st.nodes
            .get_mut(&parent)
            .expect("parent verified")
            .entries
            .remove(name);
        let reap = if let Some(n) = st.nodes.get_mut(&child_ino) {
            n.nlink = n.nlink.saturating_sub(1);
            n.nlink == 0
        } else {
            false
        };
        Ok((child_ino, reap))
    }

    fn rmdir(&self, parent: u64, name: &str) -> Result<(u64, bool), FsError> {
        let mut st = self.state.lock();
        let child_ino = {
            let dir = st.nodes.get(&parent).ok_or(FsError::NotFound)?;
            if dir.kind != NodeKind::Directory {
                return Err(FsError::NotADirectory);
            }
            *dir.entries.get(name).ok_or(FsError::NotFound)?
        };
        let child = st.nodes.get(&child_ino).ok_or(FsError::NotFound)?;
        if child.kind != NodeKind::Directory {
            return Err(FsError::NotADirectory);
        }
        if !child.entries.is_empty() {
            return Err(FsError::NotEmpty);
        }
        let p = st.nodes.get_mut(&parent).expect("parent verified");
        p.entries.remove(name);
        p.nlink = p.nlink.saturating_sub(1);
        Ok((child_ino, true))
    }

    fn reap_unlinked(&self, ino: u64) -> Result<(), FsError> {
        self.state.lock().nodes.remove(&ino);
        Ok(())
    }

    fn rename(
        &self,
        old_parent: u64,
        old_name: &str,
        new_parent: u64,
        new_name: &str,
    ) -> Result<Option<(u64, bool)>, FsError> {
        let mut st = self.state.lock();
        let src_ino = *st
            .nodes
            .get(&old_parent)
            .ok_or(FsError::NotFound)?
            .entries
            .get(old_name)
            .ok_or(FsError::NotFound)?;
        let replaced = st
            .nodes
            .get(&new_parent)
            .ok_or(FsError::NotFound)?
            .entries
            .get(new_name)
            .copied();
        st.nodes
            .get_mut(&old_parent)
            .expect("old parent")
            .entries
            .remove(old_name);
        st.nodes
            .get_mut(&new_parent)
            .expect("new parent")
            .entries
            .insert(new_name.to_string(), src_ino);
        if let Some(node) = st.nodes.get_mut(&src_ino) {
            node.parent = new_parent;
        }
        Ok(replaced.map(|ino| (ino, true)))
    }

    fn sync(&self) -> Result<(), FsError> {
        Ok(())
    }
}
