//! VFS-001：统一虚拟文件系统（挂载表、路径解析、符号链接、孤儿 inode 延迟回收）与 FD 接口。
//!
//! 架构无关，不依赖具体硬件、页表或架构条件编译。

pub mod ext4_adapter;
pub mod fat32_adapter;
pub mod fd;
pub mod pseudo;
pub mod tmpfs;

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use bitflags::bitflags;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use spin::{Mutex, RwLock};

use crate::block::SharedBlockDevice;
use crate::fs::error::FsError;
use crate::fs::ext4::FsClock;
pub use ext4_adapter::Ext4Filesystem;
pub use fat32_adapter::Fat32Filesystem;
pub use fd::{FdTable, OpenFileDescription};
pub use pseudo::{ConsoleIo, DevFs, NullConsole, ProcFs, ProcStateProvider};
pub use tmpfs::TmpFs;

const MAX_SYMLINK_DEPTH: usize = 40;

pub(crate) type FsKey = usize;
pub type MountId = u64;

fn fs_instance_key(fs: &Arc<dyn Filesystem>) -> FsKey {
    Arc::as_ptr(fs) as *const () as usize
}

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
    pub atime: i64,
    pub mtime: i64,
    pub ctime: i64,
}

/// 挂载实例的容量和 inode 计数。无块设备的伪文件系统没有可分配的磁盘块。
#[derive(Debug, Default)]
pub struct FsStats {
    pub magic: u64,
    pub block_size: u64,
    pub blocks: u64,
    pub free: u64,
    pub available: u64,
    pub inodes: u64,
    pub free_inodes: u64,
    pub id: u64,
    pub read_only: bool,
}

impl FsStats {
    pub fn devtmpfs() -> Self {
        Self::pseudo(0x0102_1994, 2, false)
    }

    pub fn pseudo(magic: u64, id: u64, read_only: bool) -> Self {
        Self {
            magic,
            block_size: 4096,
            id,
            read_only,
            ..Default::default()
        }
    }
}

/// 当前 VFS 以整秒表示文件时间；Now 由挂载时注入的时钟提供。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FileTime {
    Set(i64),
    Now,
    Omit,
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
    /// 若节点是块设备，返回其共享块设备句柄供用户态 `mount` 打开。
    fn block_device(&self, _ino: u64) -> Option<Arc<dyn SharedBlockDevice>> {
        None
    }

    /// 串口输入来自外部设备，调度器等待时仍需检查新字节。
    fn console_io(&self, _ino: u64) -> Option<&dyn ConsoleIo> {
        None
    }

    /// 已完成的 512 字节读、写扇区数，供进程资源统计使用。
    fn io_sectors(&self) -> (u64, u64) {
        (0, 0)
    }
    fn name(&self) -> &'static str;
    fn is_read_only(&self) -> bool {
        false
    }
    fn stats(&self) -> Result<FsStats, FsError> {
        Err(FsError::Unsupported)
    }
    fn set_times(&self, _ino: u64, _times: [FileTime; 2]) -> Result<(), FsError> {
        Err(if self.is_read_only() {
            FsError::ReadOnly
        } else {
            FsError::Unsupported
        })
    }
    fn set_mode(&self, _ino: u64, _mode: u16) -> Result<(), FsError> {
        Err(if self.is_read_only() {
            FsError::ReadOnly
        } else {
            FsError::Unsupported
        })
    }
    fn set_owner(&self, _ino: u64, _uid: Option<u32>, _gid: Option<u32>) -> Result<(), FsError> {
        Err(if self.is_read_only() {
            FsError::ReadOnly
        } else {
            FsError::Unsupported
        })
    }
    /// 新建节点后初始化属主/属组（不触发 `chown(2)` 的 SUID/SGID 清除）。
    fn init_owner(&self, _ino: u64, _uid: u32, _gid: u32) -> Result<(), FsError> {
        Err(if self.is_read_only() {
            FsError::ReadOnly
        } else {
            FsError::Unsupported
        })
    }
    fn root_inode(&self) -> u64;
    fn stat(&self, ino: u64) -> Result<Metadata, FsError>;
    fn lookup(&self, parent: u64, name: &str) -> Result<Option<Metadata>, FsError>;
    fn read_dir(&self, dir_ino: u64) -> Result<Vec<DirEntry>, FsError>;
    fn read_at(&self, ino: u64, offset: u64, buf: &mut [u8]) -> Result<usize, FsError>;
    fn write_at(&self, ino: u64, offset: u64, data: &[u8]) -> Result<usize, FsError>;
    /// 原子追加写入文件末尾，返回 `(新文件末尾偏移, 写入字节数)`。
    fn append_at(&self, ino: u64, data: &[u8]) -> Result<(u64, usize), FsError> {
        let end = self.stat(ino)?.size;
        let n = self.write_at(ino, end, data)?;
        Ok((end.saturating_add(n as u64), n))
    }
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
    /// 卸载后端前的持久化与清理；默认执行 `sync()`。
    fn unmount(&self) -> Result<(), FsError> {
        self.sync()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum MountAttachment {
    Root,
    HostNode {
        parent_mount_id: MountId,
        host_ino: u64,
    },
    VirtualChild {
        parent_mount_id: MountId,
        name: String,
    },
}

impl MountAttachment {
    fn parent_id(&self) -> Option<MountId> {
        match *self {
            Self::Root => None,
            Self::HostNode {
                parent_mount_id, ..
            }
            | Self::VirtualChild {
                parent_mount_id, ..
            } => Some(parent_mount_id),
        }
    }

    fn remap_parent(&mut self, ids: &BTreeMap<MountId, MountId>) {
        match self {
            Self::Root => {}
            Self::HostNode {
                parent_mount_id, ..
            }
            | Self::VirtualChild {
                parent_mount_id, ..
            } => *parent_mount_id = ids[parent_mount_id],
        }
    }
}

pub struct Mount {
    pub(crate) id: MountId,
    pub(crate) fs_key: FsKey,
    pub(crate) fs: Arc<dyn Filesystem>,
    pub(crate) root_ino: u64,
    pub(crate) root_kind: NodeKind,
    read_only: AtomicBool,
    writable_files: AtomicUsize,
    pins_root: bool,
    pub(crate) backing_dev: Option<usize>,
    pub(crate) attachment: MountAttachment,
    pub(crate) mount_point_hint: String,
    pub(crate) core: Weak<SharedVfsCore>,
    // 虚拟挂载点及单文件挂载点需要记录宿主目录 inode。
    attachment_parent_ino: Option<u64>,
    // 显式卸载的 Drop 在调用方持有 op_lock 时运行。
    unmounted_explicitly: AtomicBool,
}

impl Mount {
    fn register(self, core: &SharedVfsCore) -> Arc<Self> {
        *core.active_fs_mounts.lock().entry(self.fs_key).or_default() += 1;
        if let Some(dev) = self.backing_dev {
            core.active_backing_devices.lock().insert(dev, self.fs_key);
        }
        if self.pins_root {
            core.acquire_open_inode(self.fs_key, self.root_ino);
        }
        Arc::new(self)
    }

    fn unregister(&self, core: &SharedVfsCore) -> bool {
        let last = decrement_mount_count(&mut core.active_fs_mounts.lock(), self.fs_key);
        // Bind 挂载不登记新设备，原设备仍由同一个文件系统实例占用。
        if last {
            core.active_backing_devices
                .lock()
                .retain(|_, fs_key| *fs_key != self.fs_key);
        }
        last
    }

    fn release_root(&self, core: &SharedVfsCore) {
        if self.pins_root {
            core.release_open_inode_locked(self.fs_key, self.root_ino, &self.fs);
        }
    }

    fn clone_attached(
        &self,
        core: &SharedVfsCore,
        ids: &BTreeMap<MountId, MountId>,
        mount_point_hint: String,
        backing_dev: Option<usize>,
    ) -> Arc<Self> {
        let mut attachment = self.attachment.clone();
        attachment.remap_parent(ids);
        Self {
            id: ids[&self.id],
            fs_key: self.fs_key,
            fs: self.fs.clone(),
            root_ino: self.root_ino,
            root_kind: self.root_kind,
            read_only: AtomicBool::new(self.read_only.load(Ordering::Relaxed)),
            writable_files: AtomicUsize::new(0),
            pins_root: self.pins_root,
            backing_dev,
            attachment,
            mount_point_hint,
            core: self.core.clone(),
            attachment_parent_ino: self.attachment_parent_ino,
            unmounted_explicitly: AtomicBool::new(false),
        }
        .register(core)
    }

    pub fn effective_read_only(&self) -> bool {
        self.read_only.load(Ordering::Relaxed) || self.fs.is_read_only()
    }

    fn check_writable(&self) -> Result<(), FsError> {
        if self.effective_read_only() {
            Err(FsError::ReadOnly)
        } else {
            Ok(())
        }
    }

    fn stats(&self) -> Result<FsStats, FsError> {
        let mut stats = self.fs.stats()?;
        stats.read_only |= self.effective_read_only();
        Ok(stats)
    }
}

fn decrement_mount_count(counts: &mut BTreeMap<usize, usize>, key: usize) -> bool {
    let count = counts.get_mut(&key).expect("unregistered mount");
    *count -= 1;
    if *count == 0 {
        counts.remove(&key);
        true
    } else {
        false
    }
}

impl Drop for Mount {
    fn drop(&mut self) {
        if let Some(core) = self.core.upgrade() {
            if self.unmounted_explicitly.load(Ordering::Relaxed) {
                self.unregister(&core);
                return;
            }
            let _op = core.op_lock.lock();
            self.release_root(&core);
            if self.unregister(&core) && core.reap_pending_locked(Some(self.fs_key)).is_ok() {
                // 启动根盘由传入 Vfs::with_clock 的调用方负责显式卸载。
                if self.attachment != MountAttachment::Root {
                    let _ = self.fs.unmount();
                }
            }
        }
    }
}

#[derive(Default)]
struct OpenInodeState {
    open_count: usize,
    pending_reap: bool,
    pending_fs: Option<Arc<dyn Filesystem>>,
}

pub struct SharedVfsCore {
    clock: FsClock,
    // 先取 op_lock，再访问挂载表或打开 inode 表。后端调用不持有挂载表锁。
    op_lock: Mutex<()>,
    next_ns_id: AtomicU64,
    next_mount_id: AtomicU64,
    active_fs_mounts: Mutex<BTreeMap<FsKey, usize>>,
    active_backing_devices: Mutex<BTreeMap<usize, FsKey>>,
    open_inodes: Mutex<BTreeMap<(FsKey, u64), OpenInodeState>>,
}

impl SharedVfsCore {
    fn next_mount_id(&self) -> MountId {
        self.next_mount_id.fetch_add(1, Ordering::Relaxed)
    }

    fn acquire_open_inode(&self, fs_key: FsKey, ino: u64) {
        let mut map = self.open_inodes.lock();
        let state = map.entry((fs_key, ino)).or_default();
        state.open_count = state.open_count.saturating_add(1);
    }

    fn release_open_inode(&self, fs_key: FsKey, ino: u64, fs: &Arc<dyn Filesystem>) {
        let _op = self.op_lock.lock();
        self.release_open_inode_locked(fs_key, ino, fs);
    }

    fn release_open_inode_locked(&self, fs_key: FsKey, ino: u64, fs: &Arc<dyn Filesystem>) {
        let should_reap = {
            let mut map = self.open_inodes.lock();
            if let Some(state) = map.get_mut(&(fs_key, ino)) {
                state.open_count = state.open_count.saturating_sub(1);
                if state.open_count == 0 {
                    if state.pending_reap {
                        state.pending_fs = Some(fs.clone());
                        true
                    } else {
                        map.remove(&(fs_key, ino));
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            }
        };
        if should_reap && fs.reap_unlinked(ino).is_ok() {
            let mut map = self.open_inodes.lock();
            if let Some(state) = map.get(&(fs_key, ino))
                && state.open_count == 0
                && state.pending_reap
            {
                map.remove(&(fs_key, ino));
            }
        }
        // 若 `reap_unlinked` 因临时 I/O 失败，保留 `open_count == 0, pending_reap == true`，
        // 由后续 `sync_all()` / `umount()` 重试并向上传播错误。
    }

    fn handle_unlinked_inode(
        &self,
        fs_key: FsKey,
        ino: u64,
        requires_reap: bool,
        fs: &Arc<dyn Filesystem>,
    ) -> Result<(), FsError> {
        if !requires_reap {
            return Ok(());
        }
        let reap_now = {
            let mut map = self.open_inodes.lock();
            let state = map.entry((fs_key, ino)).or_default();
            state.pending_reap = true;
            state.pending_fs = Some(fs.clone());
            state.open_count == 0
        };
        if reap_now {
            fs.reap_unlinked(ino)?;
            let mut map = self.open_inodes.lock();
            if let Some(state) = map.get(&(fs_key, ino))
                && state.open_count == 0
                && state.pending_reap
            {
                map.remove(&(fs_key, ino));
            }
        }
        Ok(())
    }

    /// 重试所有尚待回收且无打开引用的孤儿 inode（可按 `filter_fs_key` 限定后端）。
    fn reap_pending_locked(&self, filter_fs_key: Option<FsKey>) -> Result<(), FsError> {
        let candidates: Vec<(FsKey, u64, Arc<dyn Filesystem>)> = {
            let map = self.open_inodes.lock();
            map.iter()
                .filter_map(|(&(k, ino), st)| {
                    if st.open_count == 0
                        && st.pending_reap
                        && filter_fs_key.is_none_or(|target| target == k)
                    {
                        st.pending_fs.as_ref().map(|fs| (k, ino, fs.clone()))
                    } else {
                        None
                    }
                })
                .collect()
        };

        let mut first_err: Option<FsError> = None;
        for (k, ino, fs) in candidates {
            match fs.reap_unlinked(ino) {
                Ok(()) => {
                    let mut map = self.open_inodes.lock();
                    if let Some(st) = map.get(&(k, ino))
                        && st.open_count == 0
                        && st.pending_reap
                    {
                        map.remove(&(k, ino));
                    }
                }
                Err(err) => {
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
        if let Some(err) = first_err {
            Err(err)
        } else {
            Ok(())
        }
    }
}

pub struct MountNamespace {
    id: u64,
    cloned_from: Option<(u64, BTreeMap<MountId, MountId>)>,
    weak_self: Weak<Self>,
    // mounts 先于 core 释放，以便最后一个 Mount 注销并清理后端。
    mounts: RwLock<Vec<Arc<Mount>>>,
    core: Arc<SharedVfsCore>,
}

impl MountNamespace {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn core(&self) -> &Arc<SharedVfsCore> {
        &self.core
    }

    pub fn clone_namespace(&self) -> Arc<Self> {
        let _op = self.core.op_lock.lock();
        let mounts = self.mounts.read();
        let ids: BTreeMap<_, _> = mounts
            .iter()
            .map(|mount| (mount.id, self.core.next_mount_id()))
            .collect();
        let cloned = mounts
            .iter()
            .map(|mount| {
                mount.clone_attached(
                    &self.core,
                    &ids,
                    mount.mount_point_hint.clone(),
                    mount.backing_dev,
                )
            })
            .collect();
        Arc::new_cyclic(|weak_self| Self {
            id: self.core.next_ns_id.fetch_add(1, Ordering::Relaxed),
            cloned_from: Some((self.id, ids)),
            weak_self: weak_self.clone(),
            mounts: RwLock::new(cloned),
            core: self.core.clone(),
        })
    }

    fn mount_by_id(&self, id: MountId) -> Result<Arc<Mount>, FsError> {
        self.mounts
            .read()
            .iter()
            .find(|mount| mount.id == id)
            .cloned()
            .ok_or(FsError::NotFound)
    }

    fn host_mount(&self, parent_id: MountId, ino: u64) -> Option<Arc<Mount>> {
        let attachment = MountAttachment::HostNode {
            parent_mount_id: parent_id,
            host_ino: ino,
        };
        self.mounts
            .read()
            .iter()
            .rev()
            .find(|mount| mount.attachment == attachment)
            .cloned()
    }

    fn virtual_mount(&self, parent_id: MountId, ino: u64, name: &str) -> Option<Arc<Mount>> {
        self.mounts
            .read()
            .iter()
            .rev()
            .find(|mount| {
                mount.attachment_parent_ino == Some(ino)
                    && matches!(&mount.attachment, MountAttachment::VirtualChild {
                        parent_mount_id, name: child_name
                    } if *parent_mount_id == parent_id && child_name == name)
            })
            .cloned()
    }

    fn enter_topmost_mount(&self, node: &mut ResolvedNode) -> Result<(), FsError> {
        while let Some(mount) = self.host_mount(node.mount.id, node.meta.ino) {
            node.set_mount_root(mount)?;
        }
        Ok(())
    }

    fn attachment_in_subtree(
        child: &Mount,
        parent: &Mount,
        target: Metadata,
    ) -> Result<bool, FsError> {
        let point = match child.attachment {
            MountAttachment::HostNode {
                parent_mount_id,
                host_ino,
            } if parent_mount_id == parent.id => {
                if host_ino == target.ino {
                    return Ok(true);
                }
                child.attachment_parent_ino.unwrap_or(host_ino)
            }
            MountAttachment::VirtualChild {
                parent_mount_id, ..
            } if parent_mount_id == parent.id => {
                child.attachment_parent_ino.unwrap_or(parent.root_ino)
            }
            _ => return Ok(false),
        };
        if target.kind != NodeKind::Directory {
            return Ok(false);
        }
        let mut ino = point;
        let mut visited = BTreeSet::new();
        loop {
            if ino == target.ino {
                return Ok(true);
            }
            if ino == parent.root_ino {
                return Ok(false);
            }
            if !visited.insert(ino) {
                return Err(FsError::Corrupted);
            }
            ino = parent_inode(parent, ino)?;
        }
    }

    fn has_mount_in_subtree(&self, mount: &Mount, target: Metadata) -> Result<bool, FsError> {
        let mounts = self.mounts.read().clone();
        for child in &mounts {
            if Self::attachment_in_subtree(child, mount, target)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn augment_dir_with_mounts(&self, mount: &Mount, ino: u64, entries: &mut Vec<DirEntry>) {
        let mounts = self.mounts.read();
        let top = |mut mount_id, mut ino| {
            let mut result = None;
            while let Some(child) = mounts.iter().rev().find(|child| {
                child.attachment
                    == MountAttachment::HostNode {
                        parent_mount_id: mount_id,
                        host_ino: ino,
                    }
            }) {
                result = Some(child);
                mount_id = child.id;
                ino = child.root_ino;
            }
            result
        };
        for entry in entries
            .iter_mut()
            .filter(|e| e.name != "." && e.name != "..")
        {
            if let Some(child) = top(mount.id, entry.ino) {
                entry.ino = child.root_ino;
                entry.kind = child.root_kind;
            }
        }
        for child in mounts.iter().rev() {
            if let MountAttachment::VirtualChild {
                parent_mount_id,
                name,
            } = &child.attachment
                && *parent_mount_id == mount.id
                && child.attachment_parent_ino == Some(ino)
                && !entries.iter().any(|entry| entry.name == *name)
            {
                let child = top(child.id, child.root_ino).unwrap_or(child);
                entries.push(DirEntry {
                    ino: child.root_ino,
                    kind: child.root_kind,
                    name: name.clone(),
                });
            }
        }
    }
}

fn parent_inode(mount: &Mount, ino: u64) -> Result<u64, FsError> {
    let parent = mount.fs.lookup(ino, "..")?.ok_or(FsError::NotFound)?.ino;
    if parent == ino {
        return Err(FsError::NotFound);
    }
    Ok(parent)
}

struct ResolvedNode {
    mount: Arc<Mount>,
    meta: Metadata,
    abs_path: String,
}

impl ResolvedNode {
    fn set_mount_root(&mut self, mount: Arc<Mount>) -> Result<(), FsError> {
        self.meta = mount.fs.stat(mount.root_ino)?;
        self.mount = mount;
        Ok(())
    }
}

enum WalkOutcome {
    Found(ResolvedNode),
    MissingLeaf {
        parent: ResolvedNode,
        name: String,
        trailing_slash: bool,
    },
}

/// 统一 VFS 入口，管理挂载表、路径解析、文件打开与生命周期。
#[derive(Clone)]
pub struct Vfs {
    ns: Arc<MountNamespace>,
}

impl Vfs {
    pub fn new(root_fs: Arc<dyn Filesystem>) -> Self {
        Self::with_clock(root_fs, FsClock::default())
    }

    pub fn with_clock(root_fs: Arc<dyn Filesystem>, clock: FsClock) -> Self {
        Self::with_clock_and_root_device(root_fs, clock, None)
    }

    pub fn with_clock_and_root_device(
        root_fs: Arc<dyn Filesystem>,
        clock: FsClock,
        backing_dev: Option<&Arc<dyn SharedBlockDevice>>,
    ) -> Self {
        let core = Arc::new(SharedVfsCore {
            clock,
            op_lock: Mutex::new(()),
            next_ns_id: AtomicU64::new(2),
            next_mount_id: AtomicU64::new(1),
            active_fs_mounts: Mutex::new(BTreeMap::new()),
            active_backing_devices: Mutex::new(BTreeMap::new()),
            open_inodes: Mutex::new(BTreeMap::new()),
        });
        let root = Self::new_mount(
            &core,
            root_fs,
            MountAttachment::Root,
            None,
            backing_dev.map(|dev| Arc::as_ptr(dev) as *const () as usize),
            false,
            "/".into(),
        );
        Self::from_namespace(Arc::new_cyclic(|weak_self| MountNamespace {
            id: 1,
            cloned_from: None,
            weak_self: weak_self.clone(),
            mounts: RwLock::new(alloc::vec![root]),
            core,
        }))
    }

    pub fn from_namespace(ns: Arc<MountNamespace>) -> Self {
        Self { ns }
    }

    pub fn namespace(&self) -> &Arc<MountNamespace> {
        &self.ns
    }

    pub fn clone_namespace(&self) -> Self {
        Self::from_namespace(self.ns.clone_namespace())
    }

    pub fn clock(&self) -> FsClock {
        self.ns.core.clock
    }

    fn new_mount(
        core: &Arc<SharedVfsCore>,
        fs: Arc<dyn Filesystem>,
        attachment: MountAttachment,
        attachment_parent_ino: Option<u64>,
        backing_dev: Option<usize>,
        read_only: bool,
        mount_point_hint: String,
    ) -> Arc<Mount> {
        Mount {
            id: core.next_mount_id(),
            fs_key: fs_instance_key(&fs),
            root_ino: fs.root_inode(),
            root_kind: NodeKind::Directory,
            read_only: AtomicBool::new(read_only),
            writable_files: AtomicUsize::new(0),
            pins_root: false,
            fs,
            backing_dev,
            attachment,
            mount_point_hint,
            core: Arc::downgrade(core),
            attachment_parent_ino,
            unmounted_explicitly: AtomicBool::new(false),
        }
        .register(core)
    }

    /// 内核挂载允许在同一宿主目录叠挂，也可补出缺失的目录。
    pub fn mount(&self, mount_point: &str, fs: Arc<dyn Filesystem>) -> Result<(), FsError> {
        let _op = self.ns.core.op_lock.lock();
        if !mount_point.starts_with('/') {
            return Err(FsError::InvalidInput);
        }
        if mount_point.trim_end_matches('/').is_empty() {
            return Err(FsError::Busy);
        }
        let (parent, name) = self.resolve_parent_and_name("/", mount_point)?;
        let hint = child_abs_path(&parent.abs_path, &name);
        let parent_mount_id = parent.mount.id;
        if self
            .ns
            .virtual_mount(parent_mount_id, parent.meta.ino, &name)
            .is_some()
        {
            return Err(FsError::Busy);
        }
        let (attachment, attachment_parent_ino) =
            match parent.mount.fs.lookup(parent.meta.ino, &name)? {
                Some(existing) => {
                    if existing.kind != NodeKind::Directory {
                        return Err(FsError::NotADirectory);
                    }
                    if self.ns.host_mount(parent_mount_id, existing.ino).is_none()
                        && self.ns.has_mount_in_subtree(&parent.mount, existing)?
                    {
                        return Err(FsError::Busy);
                    }
                    (
                        MountAttachment::HostNode {
                            parent_mount_id,
                            host_ino: existing.ino,
                        },
                        None,
                    )
                }
                None => (
                    MountAttachment::VirtualChild {
                        parent_mount_id,
                        name,
                    },
                    Some(parent.meta.ino),
                ),
            };
        let mount = Self::new_mount(
            &self.ns.core,
            fs,
            attachment,
            attachment_parent_ino,
            None,
            false,
            hint,
        );
        self.ns.mounts.write().push(mount);
        Ok(())
    }

    /// 解析 `/dev/...` 块设备节点，供用户态 `mount` 使用。
    pub fn open_block_device(
        &self,
        cwd: &str,
        path: &str,
    ) -> Result<Arc<dyn SharedBlockDevice>, FsError> {
        let _op = self.ns.core.op_lock.lock();
        let node = self.resolve_existing(cwd, path, true)?;
        if node.meta.kind != NodeKind::BlockDevice {
            return Err(FsError::NotBlockDevice);
        }
        node.mount
            .fs
            .block_device(node.meta.ino)
            .ok_or(FsError::NoDevice)
    }

    /// 用户态 `mount`：先校验挂载点目录与底层设备可用性，再构造文件系统实例并登记挂载表。
    pub fn mount_existing_with<F>(
        &self,
        cwd: &str,
        target: &str,
        backing_dev: Option<usize>,
        build_fs: F,
    ) -> Result<(), isize>
    where
        F: FnOnce() -> Result<Arc<dyn Filesystem>, isize>,
    {
        self.mount_existing_with_read_only(cwd, target, backing_dev, false, build_fs)
    }

    pub fn mount_existing_with_read_only<F>(
        &self,
        cwd: &str,
        target: &str,
        backing_dev: Option<usize>,
        read_only: bool,
        build_fs: F,
    ) -> Result<(), isize>
    where
        F: FnOnce() -> Result<Arc<dyn Filesystem>, isize>,
    {
        let _op = self.ns.core.op_lock.lock();
        let target_node = self
            .resolve_existing(cwd, target, true)
            .map_err(FsError::to_errno)?;
        if target_node.meta.kind != NodeKind::Directory {
            return Err(FsError::NotADirectory.to_errno());
        }
        let at_mount_root = target_node.meta.ino == target_node.mount.root_ino;
        if (at_mount_root
            && (target_node.mount.attachment == MountAttachment::Root || backing_dev.is_some()))
            || (!at_mount_root
                && self
                    .ns
                    .has_mount_in_subtree(&target_node.mount, target_node.meta)
                    .map_err(FsError::to_errno)?)
            || backing_dev.is_some_and(|dev| {
                self.ns
                    .core
                    .active_backing_devices
                    .lock()
                    .contains_key(&dev)
            })
        {
            return Err(FsError::Busy.to_errno());
        }
        let mount = Self::new_mount(
            &self.ns.core,
            build_fs()?,
            MountAttachment::HostNode {
                parent_mount_id: target_node.mount.id,
                host_ino: target_node.meta.ino,
            },
            None,
            backing_dev,
            read_only,
            target_node.abs_path,
        );
        self.ns.mounts.write().push(mount);
        Ok(())
    }

    pub fn bind_mount(
        &self,
        cwd: &str,
        source: &str,
        target: &str,
        recursive: bool,
    ) -> Result<(), FsError> {
        let core = &self.ns.core;
        let _op = core.op_lock.lock();
        let src = self.resolve_existing(cwd, source, true)?;
        let dst = self.resolve_existing(cwd, target, true)?;
        let directory = src.meta.kind == NodeKind::Directory;
        if directory != (dst.meta.kind == NodeKind::Directory) {
            return Err(FsError::NotADirectory);
        }
        if dst.mount.attachment == MountAttachment::Root && dst.meta.ino == dst.mount.root_ino {
            return Err(FsError::InvalidInput);
        }
        let attachment_parent_ino = if !directory && dst.meta.ino != dst.mount.root_ino {
            let (parent, _) = self.resolve_parent_and_name("/", &dst.abs_path)?;
            Some(parent.meta.ino)
        } else {
            None
        };

        // 挂载表按父挂载先于子挂载的顺序登记。先完成可能失败的检查，再发布整棵子树。
        let id = core.next_mount_id();
        let mut ids = BTreeMap::from([(src.mount.id, id)]);
        let mut children = Vec::new();
        if recursive && directory {
            let mounts = self.ns.mounts.read().clone();
            for child in mounts {
                let Some(parent_id) = child.attachment.parent_id() else {
                    continue;
                };
                if !ids.contains_key(&parent_id)
                    || (parent_id == src.mount.id
                        && !MountNamespace::attachment_in_subtree(&child, &src.mount, src.meta)?)
                {
                    continue;
                }
                ids.insert(child.id, core.next_mount_id());
                children.push(child);
            }
        }

        let mount = Mount {
            id,
            fs_key: src.mount.fs_key,
            fs: src.mount.fs.clone(),
            root_ino: src.meta.ino,
            root_kind: src.meta.kind,
            read_only: AtomicBool::new(src.mount.read_only.load(Ordering::Relaxed)),
            writable_files: AtomicUsize::new(0),
            pins_root: true,
            backing_dev: None,
            attachment: MountAttachment::HostNode {
                parent_mount_id: dst.mount.id,
                host_ino: dst.meta.ino,
            },
            mount_point_hint: dst.abs_path.clone(),
            core: Arc::downgrade(core),
            attachment_parent_ino,
            unmounted_explicitly: AtomicBool::new(false),
        }
        .register(core);
        let mut additions = Vec::with_capacity(1 + children.len());
        additions.push(mount);
        let source_depth = src.abs_path.trim_end_matches('/').matches('/').count();
        for child in children {
            // 以路径深度截取后缀，FAT 可用不同大小写或短文件名查到同一个目录。
            let suffix = child
                .mount_point_hint
                .match_indices('/')
                .nth(source_depth)
                .map_or("", |(start, _)| &child.mount_point_hint[start..]);
            let hint = format!("{}{suffix}", dst.abs_path);
            additions.push(child.clone_attached(core, &ids, hint, None));
        }
        self.ns.mounts.write().extend(additions);
        Ok(())
    }

    pub fn check_private_mount(&self, cwd: &str, target: &str) -> Result<(), FsError> {
        let _op = self.ns.core.op_lock.lock();
        let node = self.resolve_existing(cwd, target, true)?;
        if node.meta.kind != NodeKind::Directory {
            return Err(FsError::NotADirectory);
        }
        if node.meta.ino != node.mount.root_ino {
            return Err(FsError::InvalidInput);
        }
        Ok(())
    }

    pub fn remount_mount_flags(
        &self,
        cwd: &str,
        target: &str,
        read_only: bool,
    ) -> Result<(), FsError> {
        let _op = self.ns.core.op_lock.lock();
        let node = self.resolve_existing(cwd, target, true)?;
        if node.meta.ino != node.mount.root_ino {
            return Err(FsError::InvalidInput);
        }
        if !read_only && node.mount.fs.is_read_only() {
            return Err(FsError::ReadOnly);
        }
        if read_only
            && !node.mount.effective_read_only()
            && node.mount.writable_files.load(Ordering::Relaxed) != 0
        {
            return Err(FsError::Busy);
        }
        node.mount.read_only.store(read_only, Ordering::Relaxed);
        Ok(())
    }

    /// 卸载当前可见的非根挂载点。
    pub fn umount(&self, mount_point: &str) -> Result<(), FsError> {
        let _op = self.ns.core.op_lock.lock();
        if !mount_point.starts_with('/') {
            return Err(FsError::InvalidInput);
        }
        if mount_point.trim_end_matches('/').is_empty() {
            return Err(FsError::Busy);
        }
        let (parent, name) = self.resolve_parent_and_name("/", mount_point)?;
        let mut node = parent;
        if let Some(mount) = self.ns.virtual_mount(node.mount.id, node.meta.ino, &name) {
            node.set_mount_root(mount)?;
        } else {
            node.meta = node
                .mount
                .fs
                .lookup(node.meta.ino, &name)?
                .ok_or(FsError::NotFound)?;
            if self.ns.host_mount(node.mount.id, node.meta.ino).is_none() {
                return Err(FsError::NotFound);
            }
        }
        self.ns.enter_topmost_mount(&mut node)?;
        let id = node.mount.id;
        drop(node);
        self.umount_by_id(id)
    }

    /// 用户态 `umount2`：目标路径不存在返回 `NotFound`，存在但非挂载点返回 `InvalidInput`。
    pub fn umount_existing(&self, cwd: &str, target: &str, nofollow: bool) -> Result<(), FsError> {
        let _op = self.ns.core.op_lock.lock();
        let node = self.resolve_existing(cwd, target, !nofollow)?;
        if (nofollow && node.meta.kind == NodeKind::Symlink) || node.meta.ino != node.mount.root_ino
        {
            return Err(FsError::InvalidInput);
        }
        let id = node.mount.id;
        drop(node);
        self.umount_by_id(id)
    }

    /// 关机前按逆序卸载全部非根挂载点，遇到错误时继续处理其他挂载并保留失败条目。
    pub fn umount_all_non_root(&self) -> Result<(), FsError> {
        self.umount_mounts_except(&[])
    }

    /// 按逆序卸载除 `keep` 列表及根挂载点之外的全部挂载点，供测试组间清理使用。
    pub fn umount_mounts_except(&self, keep: &[&str]) -> Result<(), FsError> {
        let _op = self.ns.core.op_lock.lock();
        let mut kept_ids = BTreeSet::new();
        for path in keep {
            match self.resolve_existing("/", path, true) {
                Ok(node) if node.meta.ino == node.mount.root_ino => {
                    let mut mount = node.mount;
                    kept_ids.insert(mount.id);
                    while let Some(id) = mount.attachment.parent_id() {
                        kept_ids.insert(id);
                        mount = self.ns.mount_by_id(id)?;
                    }
                }
                Ok(_) | Err(FsError::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        let ids: Vec<_> = self
            .ns
            .mounts
            .read()
            .iter()
            .rev()
            .filter(|m| m.attachment != MountAttachment::Root && !kept_ids.contains(&m.id))
            .map(|m| m.id)
            .collect();
        let mut result = Ok(());
        for id in ids {
            if let Err(err) = self.umount_by_id(id) {
                result = result.and(Err(err));
            }
        }
        result
    }

    fn umount_by_id(&self, id: MountId) -> Result<(), FsError> {
        let core = &self.ns.core;
        let (pos, mount) = {
            let mounts = self.ns.mounts.read();
            let pos = mounts
                .iter()
                .position(|m| m.id == id)
                .ok_or(FsError::NotFound)?;
            let mount = &mounts[pos];
            if mount.attachment == MountAttachment::Root
                || Arc::strong_count(mount) > 1
                || mounts.iter().any(|m| m.attachment.parent_id() == Some(id))
            {
                return Err(FsError::Busy);
            }
            (pos, mount.clone())
        };

        let mut reaped_root = false;
        let result = if core.active_fs_mounts.lock().get(&mount.fs_key) == Some(&1) {
            core.reap_pending_locked(Some(mount.fs_key))?;
            let key = (mount.fs_key, mount.root_ino);
            let last_orphan_ref = mount.pins_root
                && core
                    .open_inodes
                    .lock()
                    .get(&key)
                    .is_some_and(|state| state.open_count == 1 && state.pending_reap);
            if last_orphan_ref {
                // Ext4 拒绝在尚有孤儿 inode 时卸载。此处仅剩绑定根本身持有引用。
                mount.fs.reap_unlinked(mount.root_ino)?;
                core.open_inodes.lock().remove(&key);
                reaped_root = true;
            }
            mount.fs.unmount()
        } else {
            mount.fs.sync()
        };
        if !reaped_root {
            result?;
            mount.release_root(core);
        }
        // 若根 inode 已回收，即使最后的后端卸载报错也不能保留失效的挂载点。
        self.ns.mounts.write().remove(pos);
        mount.unmounted_explicitly.store(true, Ordering::Relaxed);
        result
    }

    /// 格式化当前挂载表，供 `/proc/mounts` 使用。
    pub fn mounts_text(&self) -> String {
        let mounts = self.ns.mounts.read();
        let mut out = String::new();
        for m in mounts.iter() {
            let fs_name = m.fs.name();
            let opts = if m.effective_read_only() { "ro" } else { "rw" };
            out.push_str(&format!(
                "{fs_name} {} {fs_name} {opts} 0 0\n",
                m.mount_point_hint
            ));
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
        let _op = self.ns.core.op_lock.lock();
        let creat_excl = flags.contains(OpenFlags::CREAT | OpenFlags::EXCL);
        let follow_last = !flags.contains(OpenFlags::NOFOLLOW) && !creat_excl;

        let resolved = match self.walk_path(cwd, path, follow_last)? {
            WalkOutcome::Found(node) => {
                if creat_excl {
                    return Err(FsError::AlreadyExists);
                }
                if flags.contains(OpenFlags::NOFOLLOW) && node.meta.kind == NodeKind::Symlink {
                    return Err(FsError::TooManySymlinks);
                }
                node
            }
            WalkOutcome::MissingLeaf {
                parent,
                name,
                trailing_slash,
            } => {
                if !flags.contains(OpenFlags::CREAT) {
                    return Err(FsError::NotFound);
                }
                if flags.contains(OpenFlags::DIRECTORY) {
                    return Err(FsError::InvalidInput);
                }
                if trailing_slash {
                    return Err(FsError::IsADirectory);
                }
                parent.mount.check_writable()?;
                let meta = parent.mount.fs.create_file(parent.meta.ino, &name, mode)?;
                ResolvedNode {
                    mount: parent.mount,
                    meta,
                    abs_path: child_abs_path(&parent.abs_path, &name),
                }
            }
        };

        if flags.contains(OpenFlags::DIRECTORY) && resolved.meta.kind != NodeKind::Directory {
            return Err(FsError::NotADirectory);
        }
        let writable = flags.contains(OpenFlags::WRONLY) || flags.contains(OpenFlags::RDWR);
        if resolved.meta.kind == NodeKind::Directory && writable {
            return Err(FsError::IsADirectory);
        }
        if writable || flags.contains(OpenFlags::TRUNC) {
            resolved.mount.check_writable()?;
            if resolved.meta.kind == NodeKind::BlockDevice
                && resolved
                    .mount
                    .fs
                    .block_device(resolved.meta.ino)
                    .is_some_and(|d| d.read_only())
            {
                return Err(FsError::ReadOnly);
            }
        }
        if flags.contains(OpenFlags::TRUNC)
            && writable
            && resolved.meta.kind == NodeKind::RegularFile
        {
            resolved.mount.fs.truncate(resolved.meta.ino, 0)?;
        }

        self.ns
            .core
            .acquire_open_inode(resolved.mount.fs_key, resolved.meta.ino);
        Ok(Arc::new(OpenFileDescription::new(
            resolved.mount,
            resolved.meta.ino,
            resolved.meta.kind,
            flags,
            resolved.abs_path,
            &self.ns,
        )))
    }

    pub fn canonical(&self, cwd: &str, path: &str) -> Result<String, FsError> {
        let _op = self.ns.core.op_lock.lock();
        Ok(self.resolve_existing(cwd, path, true)?.abs_path)
    }

    pub fn read_only(&self, path: &str) -> Result<bool, FsError> {
        self.read_only_with_follow(path, true)
    }

    pub fn read_only_with_follow(&self, path: &str, follow: bool) -> Result<bool, FsError> {
        let _op = self.ns.core.op_lock.lock();
        Ok(self
            .resolve_existing("/", path, follow)?
            .mount
            .effective_read_only())
    }

    pub fn io_sectors(&self) -> (u64, u64) {
        let mounts = self.ns.mounts.read();
        let (mut read, mut written) = (0u64, 0u64);
        for (i, mount) in mounts.iter().enumerate() {
            if !mounts[..i].iter().any(|other| other.fs_key == mount.fs_key) {
                let (r, w) = mount.fs.io_sectors();
                read = read.saturating_add(r);
                written = written.saturating_add(w);
            }
        }
        (read, written)
    }

    pub fn stats(&self, cwd: &str, path: &str) -> Result<FsStats, FsError> {
        let _op = self.ns.core.op_lock.lock();
        self.resolve_existing(cwd, path, true)?.mount.stats()
    }

    pub fn set_times(
        &self,
        cwd: &str,
        path: &str,
        follow: bool,
        times: [FileTime; 2],
    ) -> Result<(), FsError> {
        let _op = self.ns.core.op_lock.lock();
        let node = self.resolve_existing(cwd, path, follow)?;
        node.mount.check_writable()?;
        node.mount.fs.set_times(node.meta.ino, times)
    }

    pub fn set_mode(&self, cwd: &str, path: &str, follow: bool, mode: u16) -> Result<(), FsError> {
        let _op = self.ns.core.op_lock.lock();
        let node = self.resolve_existing(cwd, path, follow)?;
        if node.meta.kind == NodeKind::Symlink {
            return Err(FsError::Unsupported);
        }
        node.mount.check_writable()?;
        node.mount.fs.set_mode(node.meta.ino, mode & 0o7777)
    }

    pub fn set_owner(
        &self,
        cwd: &str,
        path: &str,
        follow: bool,
        uid: Option<u32>,
        gid: Option<u32>,
    ) -> Result<(), FsError> {
        let _op = self.ns.core.op_lock.lock();
        let node = self.resolve_existing(cwd, path, follow)?;
        node.mount.check_writable()?;
        node.mount.fs.set_owner(node.meta.ino, uid, gid)
    }

    pub fn init_owner(
        &self,
        cwd: &str,
        path: &str,
        follow: bool,
        uid: u32,
        gid: u32,
    ) -> Result<(), FsError> {
        let _op = self.ns.core.op_lock.lock();
        let node = self.resolve_existing(cwd, path, follow)?;
        node.mount.check_writable()?;
        node.mount.fs.init_owner(node.meta.ino, uid, gid)
    }

    pub fn stat(&self, cwd: &str, path: &str, follow_last: bool) -> Result<Metadata, FsError> {
        let _op = self.ns.core.op_lock.lock();
        Ok(self.resolve_existing(cwd, path, follow_last)?.meta)
    }

    pub fn read_dir(&self, cwd: &str, path: &str) -> Result<Vec<DirEntry>, FsError> {
        let _op = self.ns.core.op_lock.lock();
        let node = self.resolve_existing(cwd, path, true)?;
        if node.meta.kind != NodeKind::Directory {
            return Err(FsError::NotADirectory);
        }
        let mut entries = node.mount.fs.read_dir(node.meta.ino)?;
        self.ns
            .augment_dir_with_mounts(&node.mount, node.meta.ino, &mut entries);
        Ok(entries)
    }

    pub fn mkdir(&self, cwd: &str, path: &str, mode: u16) -> Result<Metadata, FsError> {
        let _op = self.ns.core.op_lock.lock();
        let (parent, name) = self.vacant_entry(cwd, path, true)?;
        parent.mount.check_writable()?;
        parent.mount.fs.create_dir(parent.meta.ino, &name, mode)
    }

    pub fn symlink(&self, cwd: &str, target: &str, linkpath: &str) -> Result<Metadata, FsError> {
        let _op = self.ns.core.op_lock.lock();
        if target.is_empty() {
            return Err(FsError::NotFound);
        }
        let (parent, name) = self.vacant_entry(cwd, linkpath, false)?;
        parent.mount.check_writable()?;
        parent
            .mount
            .fs
            .create_symlink(parent.meta.ino, &name, target)
    }

    pub fn readlink(&self, cwd: &str, path: &str) -> Result<String, FsError> {
        let _op = self.ns.core.op_lock.lock();
        let node = self.resolve_existing(cwd, path, false)?;
        if node.meta.kind != NodeKind::Symlink {
            return Err(FsError::InvalidInput);
        }
        node.mount.fs.read_symlink(node.meta.ino)
    }

    pub fn hard_link(&self, cwd: &str, oldpath: &str, newpath: &str) -> Result<Metadata, FsError> {
        self.link_at(cwd, oldpath, newpath, false)
    }

    pub fn link_at(
        &self,
        cwd: &str,
        oldpath: &str,
        newpath: &str,
        follow_source: bool,
    ) -> Result<Metadata, FsError> {
        let _op = self.ns.core.op_lock.lock();
        let target = self.resolve_existing(cwd, oldpath, follow_source)?;
        let (new_parent, new_name) = self.vacant_entry(cwd, newpath, false)?;
        if target.mount.id != new_parent.mount.id {
            return Err(FsError::CrossDevice);
        }
        new_parent.mount.check_writable()?;
        new_parent
            .mount
            .fs
            .hard_link(target.meta.ino, new_parent.meta.ino, &new_name)
    }

    pub fn unlink(&self, cwd: &str, path: &str) -> Result<(), FsError> {
        let _op = self.ns.core.op_lock.lock();
        if path.ends_with('/') {
            let trimmed = path.trim_end_matches('/');
            if trimmed.is_empty() {
                return Err(FsError::IsADirectory);
            }
            let target = self.resolve_existing(cwd, trimmed, true)?;
            return if target.meta.ino == target.mount.root_ino
                && target.mount.attachment != MountAttachment::Root
            {
                Err(FsError::Busy)
            } else if target.meta.kind == NodeKind::Directory {
                Err(FsError::IsADirectory)
            } else {
                Err(FsError::NotADirectory)
            };
        }
        let (parent, name) = self.resolve_parent_and_name(cwd, path)?;
        if self
            .ns
            .virtual_mount(parent.mount.id, parent.meta.ino, &name)
            .is_some()
            || parent
                .mount
                .fs
                .lookup(parent.meta.ino, &name)?
                .is_some_and(|target| self.ns.host_mount(parent.mount.id, target.ino).is_some())
        {
            return Err(FsError::Busy);
        }
        parent.mount.check_writable()?;
        let (ino, requires_reap) = parent.mount.fs.unlink(parent.meta.ino, &name)?;
        self.ns.core.handle_unlinked_inode(
            parent.mount.fs_key,
            ino,
            requires_reap,
            &parent.mount.fs,
        )
    }

    pub fn rmdir(&self, cwd: &str, path: &str) -> Result<(), FsError> {
        let _op = self.ns.core.op_lock.lock();
        let (parent, name) = self.resolve_parent_and_name(cwd, path)?;
        if self
            .ns
            .virtual_mount(parent.mount.id, parent.meta.ino, &name)
            .is_some()
        {
            return Err(FsError::Busy);
        }
        if let Some(target) = parent.mount.fs.lookup(parent.meta.ino, &name)?
            && self.ns.has_mount_in_subtree(&parent.mount, target)?
        {
            return Err(FsError::Busy);
        }
        parent.mount.check_writable()?;
        let (ino, requires_reap) = parent.mount.fs.rmdir(parent.meta.ino, &name)?;
        self.ns.core.handle_unlinked_inode(
            parent.mount.fs_key,
            ino,
            requires_reap,
            &parent.mount.fs,
        )
    }

    pub fn rename(&self, cwd: &str, oldpath: &str, newpath: &str) -> Result<(), FsError> {
        self.rename_with_flags(cwd, oldpath, newpath, false)
    }

    pub fn rename_with_flags(
        &self,
        cwd: &str,
        oldpath: &str,
        newpath: &str,
        noreplace: bool,
    ) -> Result<(), FsError> {
        let _op = self.ns.core.op_lock.lock();
        let (old_parent, old_name) = self.resolve_parent_and_name(cwd, oldpath)?;
        let (new_parent, new_name) = self.resolve_parent_and_name(cwd, newpath)?;
        if self
            .ns
            .virtual_mount(old_parent.mount.id, old_parent.meta.ino, &old_name)
            .is_some()
            || self
                .ns
                .virtual_mount(new_parent.mount.id, new_parent.meta.ino, &new_name)
                .is_some()
        {
            return Err(FsError::Busy);
        }
        let old_meta = old_parent
            .mount
            .fs
            .lookup(old_parent.meta.ino, &old_name)?
            .ok_or(FsError::NotFound)?;
        let new_meta = new_parent.mount.fs.lookup(new_parent.meta.ino, &new_name)?;
        if self.ns.has_mount_in_subtree(&old_parent.mount, old_meta)?
            || (if let Some(meta) = new_meta {
                self.ns.has_mount_in_subtree(&new_parent.mount, meta)?
            } else {
                false
            })
        {
            return Err(FsError::Busy);
        }
        if old_parent.mount.id != new_parent.mount.id {
            return Err(FsError::CrossDevice);
        }
        if oldpath.ends_with('/') && old_meta.kind != NodeKind::Directory {
            return Err(FsError::NotADirectory);
        }
        if newpath.ends_with('/') {
            if old_meta.kind != NodeKind::Directory {
                return Err(FsError::NotADirectory);
            }
            if let Some(ref meta) = new_meta
                && meta.kind != NodeKind::Directory
            {
                return Err(FsError::NotADirectory);
            }
        }
        if noreplace && new_meta.is_some() {
            return Err(FsError::AlreadyExists);
        }
        old_parent.mount.check_writable()?;
        let replaced = old_parent.mount.fs.rename(
            old_parent.meta.ino,
            &old_name,
            new_parent.meta.ino,
            &new_name,
        )?;
        if let Some((ino, requires_reap)) = replaced {
            self.ns.core.handle_unlinked_inode(
                old_parent.mount.fs_key,
                ino,
                requires_reap,
                &old_parent.mount.fs,
            )?;
        }
        Ok(())
    }

    /// 重试所有延迟回收失败的孤儿 inode，并同步所有已挂载文件系统（按实例去重）。
    pub fn sync_all(&self) -> Result<(), FsError> {
        let _op = self.ns.core.op_lock.lock();
        self.ns.core.reap_pending_locked(None)?;
        let mut seen: Vec<FsKey> = Vec::new();
        let filesystems: Vec<Arc<dyn Filesystem>> = {
            let mounts = self.ns.mounts.read();
            mounts
                .iter()
                .filter_map(|m| {
                    if seen.contains(&m.fs_key) {
                        None
                    } else {
                        seen.push(m.fs_key);
                        Some(m.fs.clone())
                    }
                })
                .collect()
        };
        for fs in filesystems {
            fs.sync()?;
        }
        Ok(())
    }

    fn root_node(&self) -> Result<ResolvedNode, FsError> {
        let mount = self.ns.mounts.read()[0].clone();
        let meta = mount.fs.stat(mount.root_ino)?;
        let mut root = ResolvedNode {
            mount,
            meta,
            abs_path: "/".into(),
        };
        self.ns.enter_topmost_mount(&mut root)?;
        Ok(root)
    }

    fn step_dotdot(&self, cur: &mut ResolvedNode) -> Result<(), FsError> {
        while cur.meta.ino == cur.mount.root_ino {
            match cur.mount.attachment {
                MountAttachment::Root => return Ok(()),
                MountAttachment::HostNode {
                    parent_mount_id,
                    host_ino,
                } => {
                    cur.mount = self.ns.mount_by_id(parent_mount_id)?;
                    cur.meta = cur.mount.fs.stat(host_ino)?;
                }
                MountAttachment::VirtualChild {
                    parent_mount_id, ..
                } => {
                    let parent_ino = cur.mount.attachment_parent_ino;
                    cur.mount = self.ns.mount_by_id(parent_mount_id)?;
                    cur.meta = cur
                        .mount
                        .fs
                        .stat(parent_ino.unwrap_or(cur.mount.root_ino))?;
                    return Ok(());
                }
            }
        }
        cur.meta = cur
            .mount
            .fs
            .lookup(cur.meta.ino, "..")?
            .ok_or(FsError::NotFound)?;
        Ok(())
    }

    fn resolve_existing(
        &self,
        cwd: &str,
        path: &str,
        follow_last: bool,
    ) -> Result<ResolvedNode, FsError> {
        match self.walk_path(cwd, path, follow_last)? {
            WalkOutcome::Found(node) => Ok(node),
            WalkOutcome::MissingLeaf { .. } => Err(FsError::NotFound),
        }
    }

    /// 逐组件解析路径：先展开符号链接再处理 `..`，保留末尾 `/` 的目录约束，并支持跨挂载点回退与悬空链接末级创建定位。
    fn walk_path(&self, cwd: &str, path: &str, follow_last: bool) -> Result<WalkOutcome, FsError> {
        if path.is_empty() {
            return Err(FsError::NotFound);
        }
        let mut trailing_slash = path.len() > 1 && path.ends_with('/');
        let mut effective_follow_last = follow_last || trailing_slash;

        let mut queue: VecDeque<String> = VecDeque::new();
        if !path.starts_with('/') {
            for comp in cwd.split('/').filter(|c| !c.is_empty()) {
                queue.push_back(comp.to_string());
            }
        }
        for comp in path.split('/').filter(|c| !c.is_empty()) {
            queue.push_back(comp.to_string());
        }

        let mut cur = self.root_node()?;
        let mut symlink_depth = 0usize;

        while let Some(comp) = queue.pop_front() {
            let is_last = queue.is_empty();
            if comp == "." {
                if cur.meta.kind != NodeKind::Directory {
                    return Err(FsError::NotADirectory);
                }
                continue;
            }
            if comp == ".." {
                if cur.meta.kind != NodeKind::Directory {
                    return Err(FsError::NotADirectory);
                }
                self.step_dotdot(&mut cur)?;
                let len = cur.abs_path.rfind('/').unwrap_or(0).max(1);
                cur.abs_path.truncate(len);
                continue;
            }

            if cur.meta.kind != NodeKind::Directory {
                return Err(FsError::NotADirectory);
            }

            let candidate_abs = child_abs_path(&cur.abs_path, &comp);
            if let Some(mount) = self.ns.virtual_mount(cur.mount.id, cur.meta.ino, &comp) {
                cur.set_mount_root(mount)?;
                self.ns.enter_topmost_mount(&mut cur)?;
                cur.abs_path = candidate_abs;
                continue;
            }

            match cur.mount.fs.lookup(cur.meta.ino, &comp)? {
                None => {
                    if is_last {
                        return Ok(WalkOutcome::MissingLeaf {
                            parent: cur,
                            name: comp,
                            trailing_slash,
                        });
                    }
                    return Err(FsError::NotFound);
                }
                Some(next_meta) => {
                    if next_meta.kind == NodeKind::Symlink && (!is_last || effective_follow_last) {
                        symlink_depth += 1;
                        if symlink_depth > MAX_SYMLINK_DEPTH {
                            return Err(FsError::TooManySymlinks);
                        }
                        let target = cur.mount.fs.read_symlink(next_meta.ino)?;
                        if target.is_empty() {
                            return Err(FsError::NotFound);
                        }
                        if is_last && target.ends_with('/') {
                            trailing_slash = true;
                            effective_follow_last = true;
                        }
                        if target.starts_with('/') {
                            cur = self.root_node()?;
                        }
                        let target_parts: Vec<String> = target
                            .split('/')
                            .filter(|c| !c.is_empty())
                            .map(ToString::to_string)
                            .collect();
                        for part in target_parts.into_iter().rev() {
                            queue.push_front(part);
                        }
                    } else {
                        cur.meta = next_meta;
                        self.ns.enter_topmost_mount(&mut cur)?;
                        cur.abs_path = candidate_abs;
                    }
                }
            }
        }

        if trailing_slash && cur.meta.kind != NodeKind::Directory {
            return Err(FsError::NotADirectory);
        }

        Ok(WalkOutcome::Found(cur))
    }

    /// 创建目录项时，已存在的末级链接占用该名字。只有 mkdir 能在尾斜杠下创建新名字。
    fn vacant_entry(
        &self,
        cwd: &str,
        path: &str,
        directory: bool,
    ) -> Result<(ResolvedNode, String), FsError> {
        let trimmed = path.trim_end_matches('/');
        let lookup = if trimmed.is_empty() { path } else { trimmed };
        match self.walk_path(cwd, lookup, false)? {
            WalkOutcome::Found(_) => Err(FsError::AlreadyExists),
            WalkOutcome::MissingLeaf { .. } if !directory && path.ends_with('/') => {
                Err(FsError::NotFound)
            }
            WalkOutcome::MissingLeaf { parent, name, .. } => Ok((parent, name)),
        }
    }

    /// 逐组件解析父目录（展开父路径中的所有符号链接后再处理 `..`），返回 `(父目录节点, 末级名)`。
    fn resolve_parent_and_name(
        &self,
        cwd: &str,
        path: &str,
    ) -> Result<(ResolvedNode, String), FsError> {
        if path.is_empty() {
            return Err(FsError::NotFound);
        }
        let trimmed = path.trim_end_matches('/');
        if trimmed.is_empty() {
            return Err(FsError::InvalidInput);
        }
        let (parent_spec, name) = match trimmed.rsplit_once('/') {
            Some(("", n)) => ("/", n),
            Some((p, n)) => (p, n),
            None => (".", trimmed),
        };
        if name.is_empty() || name == "." || name == ".." {
            return Err(FsError::InvalidInput);
        }
        let parent = self.resolve_existing(cwd, parent_spec, true)?;
        if parent.meta.kind != NodeKind::Directory {
            return Err(FsError::NotADirectory);
        }
        Ok((parent, name.to_string()))
    }
}

fn child_abs_path(parent_abs: &str, name: &str) -> String {
    if parent_abs == "/" {
        format!("/{name}")
    } else {
        format!("{parent_abs}/{name}")
    }
}

#[cfg(test)]
mod tests;

#[test]
fn umount_mounts_except_keeps_system_mounts() {
    let clock = FsClock::new(|| (0, 0));
    let tmpfs = |dev| Arc::new(TmpFs::with_clock(dev, clock));
    let vfs = Vfs::new(tmpfs(1));
    let keep = ["/", "/dev", "/proc", "/tmp", "/dev/shm"];
    let user_mounts = ["/tmp/user", "/tmp/user/nested", "/extra"];
    for (i, path) in keep[1..].iter().chain(&user_mounts).enumerate() {
        vfs.mount(path, tmpfs(i as u64 + 2)).unwrap();
    }

    vfs.umount_mounts_except(&keep).unwrap();

    for (dev, path) in keep.iter().enumerate() {
        assert_eq!(vfs.stat("/", path, true).unwrap().dev, dev as u64 + 1);
    }
    for path in user_mounts {
        assert!(matches!(vfs.stat("/", path, true), Err(FsError::NotFound)));
    }
}
