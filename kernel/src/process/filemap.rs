//! 单 hart 的按需装载文件页与有界干净页缓存。映射和 fork 引用同一物理帧；写回成功后才更新干净副本。
use super::error::*;
use crate::fs::{FsError, OpenFileDescription, OpenFlags};
use crate::mm::address::PhysPageNum;
use crate::mm::{self, FrameTracker, PAGE_SIZE};
use alloc::{
    collections::BTreeMap,
    rc::{Rc, Weak},
    sync::Arc,
    vec::Vec,
};
use core::cell::{Cell, RefCell};

type Identity = (usize, u64);
type Key = (Identity, u64);

const TMPFS_MAGIC: u64 = 0x0102_1994;
const MAX_CLEAN_CACHE_PAGES: usize = 16_384;
const MIN_FREE_FRAMES_RESERVE: usize = 1024;
const READAHEAD_PAGES: usize = 16;

struct State {
    frame: Option<FrameTracker>,
    /// 仅当该页曾被可写 `MAP_SHARED` 映射（`need_shadow = true`）时维护干净影子页供 `flush()` 比较写回。
    clean: Option<FrameTracker>,
    valid: usize,
    // 即使最后一个 fd 关闭或路径被 unlink，活跃映射仍持有该 inode。
    file: Arc<OpenFileDescription>,
    need_shadow: bool,
    last_used: u64,
}

impl State {
    fn clean_bytes_mut(&mut self) -> Option<&mut [u8; PAGE_SIZE]> {
        let clean = self.clean.as_mut()?;
        // SAFETY: 干净副本只由 State 持有，从不映射到用户页表。
        Some(unsafe { clean.ppn.as_bytes_mut() })
    }
}

pub(super) struct FilePage {
    key: Key,
    offset: u64,
    owner: Weak<FileMappings>,
    state: RefCell<State>,
}

/// 进程页表与 futex 持有的外部文件页句柄；最后一个外部句柄释放时将页键登记到待收割队列，避免每次匿名 `mmap`/`munmap`/`close` 全表扫描页缓存。
#[derive(Clone)]
pub(super) struct FilePageRef(Rc<FilePage>);

impl FilePageRef {
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl core::ops::Deref for FilePageRef {
    type Target = FilePage;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Drop for FilePageRef {
    fn drop(&mut self) {
        if Rc::strong_count(&self.0) == 2
            && let Some(owner) = self.0.owner.upgrade()
        {
            owner.notify_unreferenced(self.0.key);
        }
    }
}

impl FilePage {
    pub fn offset(&self) -> u64 {
        self.offset
    }

    pub fn file(&self) -> Arc<OpenFileDescription> {
        self.state.borrow().file.clone()
    }

    fn new_lazy(
        key: Key,
        owner: Weak<FileMappings>,
        file: &Arc<OpenFileDescription>,
        offset: u64,
        size: u64,
        need_shadow: bool,
        stamp: u64,
    ) -> Self {
        let valid = size.saturating_sub(offset).min(PAGE_SIZE as u64) as usize;
        Self {
            key,
            offset,
            owner,
            state: RefCell::new(State {
                frame: None,
                clean: None,
                valid,
                file: file.clone(),
                need_shadow,
                last_used: stamp,
            }),
        }
    }

    pub fn loaded_ppn(&self) -> Option<PhysPageNum> {
        self.state.borrow().frame.as_ref().map(|f| f.ppn)
    }

    fn touch(&self, stamp: u64) {
        self.state.borrow_mut().last_used = stamp;
    }

    fn upgrade_access(&self, file: &Arc<OpenFileDescription>, need_shadow: bool) -> Result<()> {
        let mut state = self.state.borrow_mut();
        if file.flags().contains(OpenFlags::RDWR) || state.file.is_silent_cache_handle() {
            state.file = file.clone();
        }
        if need_shadow && !state.need_shadow {
            if let Some(ref frame) = state.frame {
                let clean = mm::alloc_frame().ok_or(ENOMEM)?;
                // SAFETY: 单 hart 在内核态拷贝当前帧至新建私有干净副本。
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        frame.ppn.start_addr().0 as *const u8,
                        clean.ppn.start_addr().0 as *mut u8,
                        PAGE_SIZE,
                    );
                }
                state.clean = Some(clean);
            }
            state.need_shadow = true;
        }
        Ok(())
    }

    pub fn ensure_loaded(&self) -> Result<PhysPageNum> {
        if let Some(ppn) = self.loaded_ppn() {
            if let Some(owner) = self.owner.upgrade() {
                self.touch(owner.next_stamp());
            }
            return Ok(ppn);
        }
        if let Some(owner) = self.owner.upgrade()
            && let Some(ppn) = owner.load_cluster(self)?
        {
            return Ok(ppn);
        }
        let need_frames = 1 + usize::from(self.state.borrow().need_shadow);
        if mm::available_frames() < MIN_FREE_FRAMES_RESERVE + need_frames
            && let Some(owner) = self.owner.upgrade()
        {
            owner.evict_clean_lru(64);
        }
        let alloc_with_reclaim = || {
            mm::alloc_frame().or_else(|| {
                if let Some(owner) = self.owner.upgrade() {
                    owner.evict_clean_lru(64);
                }
                mm::alloc_frame()
            })
        };
        let frame = alloc_with_reclaim().ok_or(ENOMEM)?;
        let mut state = self.state.borrow_mut();
        if let Some(ref existing) = state.frame {
            return Ok(existing.ppn);
        }
        let valid = state.valid;
        // SAFETY: 新分配的已清零页尚未发布，此时由内核独占读取文件数据。
        let dst = unsafe { frame.ppn.as_bytes_mut() };
        let mut done = 0;
        while done < valid {
            let n = state
                .file
                .read_at(self.offset + done as u64, &mut dst[done..valid])
                .map_err(FsError::to_errno)?;
            if n == 0 {
                return Err(EIO);
            }
            done += n;
        }
        let clean = if state.need_shadow {
            let shadow = alloc_with_reclaim().ok_or(ENOMEM)?;
            // SAFETY: 新分配的影子页由内核独占。
            unsafe { shadow.ppn.as_bytes_mut().copy_from_slice(dst) };
            Some(shadow)
        } else {
            None
        };
        let ppn = frame.ppn;
        state.frame = Some(frame);
        state.clean = clean;
        drop(state);
        if let Some(owner) = self.owner.upgrade() {
            self.touch(owner.next_stamp());
        }
        Ok(ppn)
    }

    pub fn present(&self) -> bool {
        self.state.borrow().valid != 0
    }

    pub fn flush(&self) -> Result<()> {
        let mut state = self.state.borrow_mut();
        if !state.need_shadow || !state.file.flags().contains(OpenFlags::RDWR) {
            return Ok(());
        }
        let Some(ref frame) = state.frame else {
            return Ok(());
        };
        let frame_ppn = frame.ppn;
        let valid = state.valid;
        // SAFETY: 单 hart 已离开用户态；本调用只读映射帧，不跨返回用户态保留借用。
        let data =
            unsafe { core::slice::from_raw_parts(frame_ppn.start_addr().0 as *const u8, valid) };
        let dirty = state
            .clean_bytes_mut()
            .is_none_or(|clean| data != &clean[..valid]);
        if dirty {
            if state
                .file
                .write_at(self.offset, data)
                .map_err(FsError::to_errno)?
                != valid
            {
                return Err(EIO);
            }
            if let Some(clean) = state.clean_bytes_mut() {
                clean[..valid].copy_from_slice(data);
            }
        }
        Ok(())
    }

    fn resize(&self, valid: usize) -> bool {
        let mut state = self.state.borrow_mut();
        let old = state.valid;
        if valid != old {
            let range = old.min(valid)..old.max(valid);
            if let Some(ref frame) = state.frame {
                // SAFETY: 单 hart 在内核态更新 EOF 边界，不保留用户页引用。
                unsafe {
                    frame.ppn.as_bytes_mut()[range.clone()].fill(0);
                }
            }
            if let Some(clean) = state.clean_bytes_mut() {
                clean[range].fill(0);
            }
            state.valid = valid;
        }
        (old == 0) != (valid == 0)
    }
}

/// 内核持有最后一个脏页引用，临时写回错误不会导致数据随进程退出丢失；
/// 同时为只读/私有可执行与库文件保留有界干净页缓存，跨 `execve` 复用。
#[derive(Default)]
pub(super) struct FileMappings {
    pages: RefCell<BTreeMap<Key, Rc<FilePage>>>,
    revision: Cell<u64>,
    clock: Cell<u64>,
    readahead_buf: RefCell<Vec<u8>>,
    newly_unreferenced: RefCell<Vec<Key>>,
    full_scan_needed: Cell<bool>,
}
impl FileMappings {
    pub fn revision(&self) -> u64 {
        self.revision.get()
    }

    fn notify_unreferenced(&self, key: Key) {
        if self.full_scan_needed.get() {
            return;
        }
        if let Ok(mut pending) = self.newly_unreferenced.try_borrow_mut()
            && pending.try_reserve(1).is_ok()
        {
            pending.push(key);
            return;
        }
        self.full_scan_needed.set(true);
    }

    fn next_stamp(&self) -> u64 {
        let next = self.clock.get().wrapping_add(1);
        self.clock.set(next);
        next
    }

    /// 对只读/私有文件缺页按 64 KiB（16 页）自然窗口合并相邻未装载页，一次顺序读取填充多页物理帧。
    fn load_cluster(&self, target: &FilePage) -> Result<Option<PhysPageNum>> {
        let (file, need_shadow, target_valid) = {
            let st = target.state.borrow();
            if let Some(ref f) = st.frame {
                return Ok(Some(f.ppn));
            }
            (st.file.clone(), st.need_shadow, st.valid)
        };
        if need_shadow
            || target_valid == 0
            || mm::available_frames() <= MIN_FREE_FRAMES_RESERVE + READAHEAD_PAGES * 2
        {
            return Ok(None);
        }
        let id = file.identity();
        let window_mask = !((READAHEAD_PAGES * PAGE_SIZE) as u64 - 1);
        let window_base = target.offset & window_mask;
        let mut run_start = target.offset;
        let mut cluster: Vec<(Rc<FilePage>, usize)> = Vec::new();
        {
            let pages = self.pages.borrow();
            while run_start > window_base {
                let prev_off = run_start - PAGE_SIZE as u64;
                let Some(prev_page) = pages.get(&(id, prev_off)) else {
                    break;
                };
                let st = prev_page.state.borrow();
                if st.frame.is_some() || st.need_shadow || st.valid != PAGE_SIZE {
                    break;
                }
                run_start = prev_off;
            }
            if cluster.try_reserve_exact(READAHEAD_PAGES).is_err() {
                return Ok(None);
            }
            for idx in 0..READAHEAD_PAGES {
                let Some(off) = run_start.checked_add((idx * PAGE_SIZE) as u64) else {
                    break;
                };
                let Some(p) = pages.get(&(id, off)) else {
                    break;
                };
                let st = p.state.borrow();
                if st.frame.is_some() || st.need_shadow || st.valid == 0 {
                    break;
                }
                let valid = st.valid;
                drop(st);
                cluster.push((p.clone(), valid));
                if valid < PAGE_SIZE {
                    break;
                }
            }
        }
        let Some(target_idx) = cluster.iter().position(|(p, _)| p.offset == target.offset) else {
            return Ok(None);
        };
        if cluster.len() < 2 {
            return Ok(None);
        }
        let mut frames: Vec<FrameTracker> = Vec::new();
        if frames.try_reserve_exact(cluster.len()).is_err() {
            return Ok(None);
        }
        for _ in 0..cluster.len() {
            let Some(f) = mm::alloc_frame() else {
                break;
            };
            frames.push(f);
        }
        if frames.len() <= target_idx || frames.len() < 2 {
            return Ok(None);
        }
        cluster.truncate(frames.len());
        let Ok(mut bounce) = self.readahead_buf.try_borrow_mut() else {
            return Ok(None);
        };
        let buf_cap = READAHEAD_PAGES * PAGE_SIZE;
        if bounce.len() < buf_cap {
            let add = buf_cap - bounce.len();
            if bounce.try_reserve_exact(add).is_err() {
                return Ok(None);
            }
            bounce.resize(buf_cap, 0);
        }
        let total_bytes: usize = cluster.iter().map(|&(_, v)| v).sum();
        let mut done = 0usize;
        while done < total_bytes {
            match file.read_at_no_reuse(run_start + done as u64, &mut bounce[done..total_bytes]) {
                Ok(0) => break,
                Ok(n) => done += n,
                Err(_) if done == 0 => return Ok(None),
                Err(_) => break,
            }
        }
        let stamp = self.next_stamp();
        let mut cursor = 0usize;
        let mut target_ppn = None;
        for ((page, valid), frame) in cluster.into_iter().zip(frames) {
            if cursor + valid > done {
                break;
            }
            let mut st = page.state.borrow_mut();
            if st.frame.is_none() && !st.need_shadow && st.valid == valid {
                // SAFETY: 新分配且清零的物理帧尚未发布，由单 hart 内核拷贝有效文件字节。
                unsafe {
                    frame.ppn.as_bytes_mut()[..valid]
                        .copy_from_slice(&bounce[cursor..cursor + valid]);
                }
                let ppn = frame.ppn;
                st.frame = Some(frame);
                st.last_used = stamp;
                if page.offset == target.offset {
                    target_ppn = Some(ppn);
                }
            } else if page.offset == target.offset {
                target_ppn = st.frame.as_ref().map(|f| f.ppn);
            }
            cursor += valid;
        }
        Ok(target_ppn)
    }

    pub fn acquire_lazy(
        self: &Rc<Self>,
        file: &Arc<OpenFileDescription>,
        offset: u64,
        size: u64,
        need_shadow: bool,
    ) -> Result<FilePageRef> {
        let key = (file.identity(), offset);
        let stamp = self.next_stamp();
        let handle = FilePageRef({
            let mut pages = self.pages.borrow_mut();
            match pages.entry(key) {
                alloc::collections::btree_map::Entry::Occupied(e) => e.get().clone(),
                alloc::collections::btree_map::Entry::Vacant(e) => e
                    .insert(Rc::new(FilePage::new_lazy(
                        key,
                        Rc::downgrade(self),
                        file,
                        offset,
                        size,
                        need_shadow,
                        stamp,
                    )))
                    .clone(),
            }
        });
        handle.touch(stamp);
        handle.upgrade_access(file, need_shadow)?;
        Ok(handle)
    }

    pub fn acquire(
        self: &Rc<Self>,
        file: &Arc<OpenFileDescription>,
        offset: u64,
        size: u64,
        need_shadow: bool,
    ) -> Result<FilePageRef> {
        let page = self.acquire_lazy(file, offset, size, need_shadow)?;
        let _ = page.ensure_loaded()?;
        Ok(page)
    }

    pub fn overlay_read(&self, file: &OpenFileDescription, offset: u64, buf: &mut [u8]) {
        let id = file.identity();
        let end = offset + buf.len() as u64;
        for ((_, at), page) in self
            .pages
            .borrow()
            .range((id, offset & !(PAGE_SIZE as u64 - 1))..(id, end))
        {
            let st = page.state.borrow();
            let Some(ref frame) = st.frame else {
                continue;
            };
            let lo = offset.max(*at);
            let hi = end.min(at.saturating_add(st.valid as u64));
            if hi > lo {
                let first = (lo - offset) as usize;
                let len = (hi - lo) as usize;
                // SAFETY: 用户已陷入内核，输出位于独立的内核 I/O 缓冲。
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        (frame.ppn.start_addr().0 + (lo - at) as usize) as *const u8,
                        buf[first..].as_mut_ptr(),
                        len,
                    );
                }
            }
        }
    }

    pub fn wrote(&self, file: &OpenFileDescription, offset: u64, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let id = file.identity();
        let end = offset + data.len() as u64;
        for ((_, at), page) in self.pages.borrow().range((id, 0)..(id, end)) {
            let new_valid = (end - at).min(PAGE_SIZE as u64) as usize;
            let valid = page.state.borrow().valid;
            if new_valid > valid && page.resize(new_valid) {
                self.revision.set(self.revision.get().wrapping_add(1));
            }
            let lo = offset.max(*at);
            let hi = end.min(at.saturating_add(PAGE_SIZE as u64));
            if hi > lo {
                let dst = (lo - at) as usize..(hi - at) as usize;
                let src = &data[(lo - offset) as usize..(hi - offset) as usize];
                let mut st = page.state.borrow_mut();
                if let Some(ref frame) = st.frame {
                    // SAFETY: 单 hart，写入源是独立的内核缓冲，用户此时未执行。
                    unsafe {
                        frame.ppn.as_bytes_mut()[dst.clone()].copy_from_slice(src);
                    }
                }
                if let Some(clean) = st.clean_bytes_mut() {
                    clean[dst].copy_from_slice(src);
                }
            }
        }
    }

    /// 将 `[start, end)` 内已映射的共享文件页清零（无共享映射时 O(log M) 直接返回）。
    pub fn zero_range(&self, file: &OpenFileDescription, start: u64, end: u64) {
        if start >= end {
            return;
        }
        let id = file.identity();
        let page_start = start & !(PAGE_SIZE as u64 - 1);
        for ((_, at), page) in self.pages.borrow().range((id, page_start)..(id, end)) {
            let lo = start.max(*at);
            let hi = end.min(at.saturating_add(PAGE_SIZE as u64));
            if hi > lo {
                let dst = (lo - at) as usize..(hi - at) as usize;
                let mut st = page.state.borrow_mut();
                if let Some(ref frame) = st.frame {
                    // SAFETY: 单 hart，用户此时未执行，清零已映射共享页对应区间。
                    unsafe {
                        frame.ppn.as_bytes_mut()[dst.clone()].fill(0);
                    }
                }
                if let Some(clean) = st.clean_bytes_mut() {
                    clean[dst].fill(0);
                }
            }
        }
    }

    pub fn truncated(&self, file: &OpenFileDescription, size: u64) {
        let id = file.identity();
        let mut drop_keys = Vec::new();
        for (&key @ (_, at), page) in self.pages.borrow().range((id, 0)..=(id, u64::MAX)) {
            let new_valid = size.saturating_sub(at).min(PAGE_SIZE as u64) as usize;
            if page.resize(new_valid) {
                self.revision.set(self.revision.get().wrapping_add(1));
            }
            if new_valid == 0 && Rc::strong_count(page) == 1 && !page.state.borrow().need_shadow {
                let _ = drop_keys.try_reserve(1).map(|()| drop_keys.push(key));
            }
        }
        if !drop_keys.is_empty() {
            let mut pages = self.pages.borrow_mut();
            for key in drop_keys {
                pages.remove(&key);
            }
        }
    }

    /// 响应 `posix_fadvise(POSIX_FADV_DONTNEED)`：丢弃指定区间内无活跃映射引用的干净缓存页。
    pub fn drop_clean_range(&self, file: &OpenFileDescription, offset: u64, len: u64) {
        let id = file.identity();
        let start = offset & !(PAGE_SIZE as u64 - 1);
        let end = if len == 0 {
            u64::MAX
        } else {
            offset.saturating_add(len)
        };
        if start >= end {
            return;
        }
        let mut drop_keys = Vec::new();
        for (&key, page) in self.pages.borrow().range((id, start)..(id, end)) {
            if Rc::strong_count(page) == 1 && !page.state.borrow().need_shadow {
                let _ = drop_keys.try_reserve(1).map(|()| drop_keys.push(key));
            }
        }
        let mut pages = self.pages.borrow_mut();
        for key in drop_keys {
            pages.remove(&key);
        }
    }

    fn evict_clean_lru(&self, max_evict: usize) -> usize {
        if max_evict == 0 {
            return 0;
        }
        let Ok(mut pages) = self.pages.try_borrow_mut() else {
            return 0;
        };
        let mut candidates: Vec<(u64, Key)> = Vec::new();
        for (&key, p) in pages.iter() {
            if Rc::strong_count(p) == 1 {
                let st = p.state.borrow();
                if !st.need_shadow {
                    if st.frame.is_none() {
                        if candidates.try_reserve(1).is_ok() {
                            candidates.push((0, key));
                        }
                    } else if candidates.try_reserve(1).is_ok() {
                        candidates.push((st.last_used, key));
                    }
                }
            }
        }
        candidates.sort_unstable_by_key(|&(stamp, _)| stamp);
        let take = candidates.len().min(max_evict);
        for &(_, key) in &candidates[..take] {
            pages.remove(&key);
        }
        take
    }

    pub fn sync_file(&self, file: &OpenFileDescription) -> Result<()> {
        let id = file.identity();
        for (_, page) in self.pages.borrow().range((id, 0)..=(id, u64::MAX)) {
            page.flush()?;
        }
        Ok(())
    }

    /// 进程退出、关闭 fd 或 `munmap` 时按增量队列写回脏页、释放未加载空壳与已删除/TmpFs 页，并在超水位时裁剪干净页缓存。
    pub fn reap(&self) -> Result<()> {
        if self.full_scan_needed.get() {
            self.newly_unreferenced.borrow_mut().clear();
            self.full_scan_needed.set(false);
            let res = self.reap_inner(false);
            if res.is_err() {
                self.full_scan_needed.set(true);
            }
            return res;
        }
        if self.newly_unreferenced.borrow().is_empty() {
            return Ok(());
        }
        let mut pending = core::mem::take(&mut *self.newly_unreferenced.borrow_mut());
        pending.sort_unstable();
        pending.dedup();
        let mut last_inode: Option<(Identity, bool, Option<Arc<OpenFileDescription>>)> = None;
        let need_trim = {
            let mut pages = self.pages.borrow_mut();
            let mut flush_failed = false;
            for key in pending {
                let Some(p) = pages.get(&key) else {
                    continue;
                };
                if Rc::strong_count(p) > 1 {
                    continue;
                }
                let p = p.clone();
                let (loaded, need_shadow) = {
                    let st = p.state.borrow();
                    (st.frame.is_some(), st.need_shadow)
                };
                if !loaded {
                    pages.remove(&key);
                    continue;
                }
                if need_shadow {
                    if p.flush().is_err() {
                        flush_failed = true;
                        break;
                    }
                    pages.remove(&key);
                    continue;
                }
                let mut st = p.state.borrow_mut();
                let (alive, shared_handle) = match &last_inode {
                    Some((id, alive, handle)) if *id == key.0 => (*alive, handle.clone()),
                    _ => {
                        let ok = st.file.is_mounted()
                            && st.file.stat().is_ok_and(|m| m.nlink > 0)
                            && st.file.stats().is_ok_and(|s| s.magic != TMPFS_MAGIC);
                        let handle = ok.then(|| {
                            if st.file.is_silent_cache_handle() {
                                st.file.clone()
                            } else {
                                st.file.clone_cache_handle()
                            }
                        });
                        last_inode = Some((key.0, ok, handle.clone()));
                        (ok, handle)
                    }
                };
                if alive {
                    if !st.file.is_silent_cache_handle()
                        && let Some(h) = shared_handle
                    {
                        st.file = h;
                    }
                    drop(st);
                } else {
                    drop(st);
                    pages.remove(&key);
                }
            }
            if flush_failed {
                drop(pages);
                let res = self.reap_inner(false);
                if res.is_err() {
                    self.full_scan_needed.set(true);
                }
                return res;
            }
            let avail = mm::available_frames();
            let total_len = pages.len();
            let half_budget = (avail + total_len) / 2;
            let reserve_cap = (avail + total_len).saturating_sub(MIN_FREE_FRAMES_RESERVE);
            let cap = MAX_CLEAN_CACHE_PAGES.min(half_budget).min(reserve_cap);
            total_len > cap
        };
        if need_trim {
            let res = self.reap_inner(false);
            if res.is_err() {
                self.full_scan_needed.set(true);
            }
            return res;
        }
        Ok(())
    }

    /// 文件被 `unlink` 或 `rename` 覆盖后检查并释放 `nlink == 0` 的已缓存干净页。
    pub fn reap_unlinked(&self) -> Result<()> {
        self.full_scan_needed.set(true);
        self.reap()
    }

    /// 卸载子挂载或整个启动会话结束时写回并清空全部无活跃引用的文件页缓存。
    pub fn reap_all(&self) -> Result<()> {
        self.newly_unreferenced.borrow_mut().clear();
        self.full_scan_needed.set(false);
        *self.readahead_buf.borrow_mut() = Vec::new();
        self.reap_inner(true)
    }

    fn reap_inner(&self, drop_all_clean: bool) -> Result<()> {
        if self.pages.borrow().is_empty() {
            return Ok(());
        }
        let mut result = Ok(());
        let mut failed_keys: Vec<Key> = Vec::new();
        let mut failed_keys_complete = true;
        let mut clean_candidates: Vec<(u64, Key)> = Vec::new();
        let mut last_inode: Option<(Identity, bool, Option<Arc<OpenFileDescription>>)> = None;
        {
            let mut pages = self.pages.borrow_mut();
            pages.retain(|&key, p| {
                if Rc::strong_count(p) > 1 {
                    return true;
                }
                let (loaded, need_shadow) = {
                    let st = p.state.borrow();
                    (st.frame.is_some(), st.need_shadow)
                };
                if !loaded {
                    return false;
                }
                if need_shadow {
                    if let Err(e) = p.flush() {
                        result = Err(e);
                        if failed_keys.try_reserve(1).is_ok() {
                            failed_keys.push(key);
                        } else {
                            failed_keys_complete = false;
                        }
                        return true;
                    }
                    return false;
                }
                if drop_all_clean {
                    return false;
                }
                let mut st = p.state.borrow_mut();
                let (alive, shared_handle) = match &last_inode {
                    Some((id, alive, handle)) if *id == key.0 => (*alive, handle.clone()),
                    _ => {
                        let ok = st.file.is_mounted()
                            && st.file.stat().is_ok_and(|m| m.nlink > 0)
                            && st.file.stats().is_ok_and(|s| s.magic != TMPFS_MAGIC);
                        let handle = ok.then(|| {
                            if st.file.is_silent_cache_handle() {
                                st.file.clone()
                            } else {
                                st.file.clone_cache_handle()
                            }
                        });
                        last_inode = Some((key.0, ok, handle.clone()));
                        (ok, handle)
                    }
                };
                if alive {
                    if !st.file.is_silent_cache_handle()
                        && let Some(h) = shared_handle
                    {
                        st.file = h;
                    }
                    if clean_candidates.try_reserve(1).is_ok() {
                        clean_candidates.push((st.last_used, key));
                    }
                }
                alive
            });
            if !drop_all_clean && !clean_candidates.is_empty() {
                let avail = mm::available_frames();
                let clean_len = clean_candidates.len();
                let half_budget = (avail + clean_len) / 2;
                let reserve_cap = (avail + clean_len).saturating_sub(MIN_FREE_FRAMES_RESERVE);
                let cap = MAX_CLEAN_CACHE_PAGES.min(half_budget).min(reserve_cap);
                if clean_len > cap {
                    clean_candidates.sort_unstable_by_key(|&(stamp, _)| stamp);
                    for &(_, key) in &clean_candidates[..clean_len - cap] {
                        pages.remove(&key);
                    }
                }
            }
            if !failed_keys.is_empty() {
                // 仅当无任何用户映射与 fd，且文件已明确 unlink（nlink == 0）或属于已卸载的易失 TmpFs 时，
                // 才安全释放失败脏页；元数据查询出错、堆余量不足或仍挂载存活文件均保守保留供重试。
                let mut ofd_refs: Vec<(usize, usize, bool)> = Vec::new();
                for p in pages.values() {
                    let ptr = Arc::as_ptr(&p.state.borrow().file) as usize;
                    let mapped = Rc::strong_count(p) > 1;
                    if let Some(entry) = ofd_refs.iter_mut().find(|e| e.0 == ptr) {
                        entry.1 += 1;
                        entry.2 |= mapped;
                    } else {
                        if ofd_refs.try_reserve(1).is_err() {
                            return result;
                        }
                        ofd_refs.push((ptr, 1, mapped));
                    }
                }
                let mut any_live_failure = !failed_keys_complete;
                for key in failed_keys {
                    let drop_orphan = pages.get(&key).is_some_and(|p| {
                        let st = p.state.borrow();
                        let ptr = Arc::as_ptr(&st.file) as usize;
                        let (held_here, any_mapped) = ofd_refs
                            .iter()
                            .find(|e| e.0 == ptr)
                            .map_or((0, true), |e| (e.1, e.2));
                        let no_user_fd = !any_mapped && Arc::strong_count(&st.file) <= held_here;
                        let unlinked = st.file.stat().is_ok_and(|m| m.nlink == 0);
                        let unmounted_tmpfs = !st.file.is_mounted()
                            && st.file.stats().is_ok_and(|s| s.magic == TMPFS_MAGIC);
                        no_user_fd && (unlinked || unmounted_tmpfs)
                    });
                    if drop_orphan {
                        pages.remove(&key);
                    } else {
                        any_live_failure = true;
                    }
                }
                if !any_live_failure {
                    result = Ok(());
                }
            }
        }
        result
    }
}
