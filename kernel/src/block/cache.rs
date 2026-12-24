//! 固定容量、写穿透的公共块缓存。

use alloc::{boxed::Box, vec::Vec};

use super::{BLOCK_SIZE, BlockDevice, BlockError};

pub const MAX_CACHE_BLOCKS: usize = 16_384;
pub const DEFAULT_CACHE_BLOCKS: usize = 4096;
pub const TWOQ_GHOST_ENTRIES: usize = 1024;
const NONE: u32 = u32::MAX;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CachePolicy {
    #[default]
    Lru,
    TwoQ,
    Slru,
}

impl CachePolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lru => "lru",
            Self::TwoQ => "2q",
            Self::Slru => "slru",
        }
    }

    pub const fn id(self) -> u64 {
        match self {
            Self::Lru => 0,
            Self::TwoQ => 1,
            Self::Slru => 2,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "lru" => Some(Self::Lru),
            "2q" => Some(Self::TwoQ),
            "slru" => Some(Self::Slru),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ReadHint {
    #[default]
    Normal,
    NoReuse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheConfigError {
    /// 请求的缓存块数超出上限（`> MAX_CACHE_BLOCKS`）。
    InvalidCapacity,
    /// 内核堆内存不足，无法分配目标容量的缓存存储。
    NoMemory,
    /// 目标块设备不支持公共块缓存容量配置。
    Unsupported,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ControllerStats {
    pub read_submissions: u64,
    pub write_submissions: u64,
    pub flush_submissions: u64,
    pub read_bytes: u64,
    pub write_bytes: u64,
    pub failures: u64,
    pub retries: u64,
    pub driver_cache_bytes: usize,
    pub driver_readahead_bytes: usize,
    pub driver_buffer_bytes: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BlockCacheStats {
    pub enabled: bool,
    pub capacity_blocks: usize,
    pub resident_blocks: usize,
    pub data_budget_bytes: usize,
    pub resident_data_bytes: usize,
    pub metadata_bytes: usize,
    pub total_cache_bytes: usize,
    pub read_requests: u64,
    pub read_hits: u64,
    pub read_misses: u64,
    pub write_requests: u64,
    pub write_hits: u64,
    pub write_misses: u64,
    pub flush_requests: u64,
    pub evictions: u64,
    pub invalidations: u64,
    pub policy: CachePolicy,
    pub protected_blocks: usize,
    pub ghost_bytes: usize,
    pub fat_extents_enabled: bool,
    pub fat_extent_bytes: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BlockDeviceTelemetry {
    pub cache: BlockCacheStats,
    pub controller: Option<ControllerStats>,
    pub total_software_budget_bytes: usize,
}

#[derive(Clone, Copy)]
pub(super) struct SlotMeta {
    block: u64,
    lru_prev: u32,
    lru_next: u32,
    hash_next: u32,
    occupied: bool,
    protected: bool,
}

const _: () = assert!(core::mem::size_of::<SlotMeta>() == 24);

impl SlotMeta {
    const FREE: Self = Self {
        block: 0,
        lru_prev: NONE,
        lru_next: NONE,
        hash_next: NONE,
        occupied: false,
        protected: false,
    };
}

struct CacheStorage {
    data: Box<[[u8; BLOCK_SIZE]]>,
    slots: Box<[SlotMeta]>,
    buckets: Box<[u32]>,
    ghost: Box<[u64]>,
    #[cfg(test)]
    usage: Option<alloc::sync::Arc<test_hooks::SlabUsage>>,
}

impl CacheStorage {
    fn empty() -> Self {
        Self {
            data: Box::new([]),
            slots: Box::new([]),
            buckets: Box::new([]),
            ghost: Box::new([]),
            #[cfg(test)]
            usage: None,
        }
    }

    fn new(capacity: usize, policy: CachePolicy) -> Result<Self, CacheConfigError> {
        if capacity > MAX_CACHE_BLOCKS {
            return Err(CacheConfigError::InvalidCapacity);
        }
        if capacity == 0 {
            return Ok(Self::empty());
        }
        fn slab<T: Clone>(len: usize, value: T) -> Result<Box<[T]>, CacheConfigError> {
            #[cfg(test)]
            test_hooks::before_slab_allocation()?;
            let mut entries = Vec::new();
            entries
                .try_reserve_exact(len)
                .map_err(|_| CacheConfigError::NoMemory)?;
            entries.resize(len, value);
            let slab = entries.into_boxed_slice();
            #[cfg(test)]
            test_hooks::record_allocation(core::mem::size_of_val(&*slab));
            Ok(slab)
        }
        let mut storage = Self::empty();
        #[cfg(test)]
        {
            storage.usage = Some(test_hooks::current_usage());
        }
        storage.data = slab(capacity, [0; BLOCK_SIZE])?;
        storage.slots = slab(capacity, SlotMeta::FREE)?;
        storage.buckets = slab((capacity * 2).next_power_of_two(), NONE)?;
        if policy == CachePolicy::TwoQ {
            storage.ghost = slab(TWOQ_GHOST_ENTRIES, u64::MAX)?;
        }
        Ok(storage)
    }
}

#[cfg(test)]
impl Drop for CacheStorage {
    fn drop(&mut self) {
        if let Some(usage) = &self.usage {
            usage.record_release(
                core::mem::size_of_val(&*self.data)
                    + core::mem::size_of_val(&*self.slots)
                    + core::mem::size_of_val(&*self.buckets)
                    + core::mem::size_of_val(&*self.ghost),
            );
        }
    }
}

#[cfg(test)]
pub(crate) mod test_hooks {
    extern crate std;

    use super::CacheConfigError;
    use alloc::sync::Arc;
    use core::{
        cell::Cell,
        sync::atomic::{AtomicUsize, Ordering::Relaxed},
    };

    #[derive(Default)]
    pub(super) struct SlabUsage {
        live: AtomicUsize,
        peak: AtomicUsize,
    }

    impl SlabUsage {
        pub(super) fn record_release(&self, bytes: usize) {
            self.live.fetch_sub(bytes, Relaxed);
        }
    }

    std::thread_local! {
        static USAGE: Arc<SlabUsage> = Arc::default();
        static FAIL_ON: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) fn current_usage() -> Arc<SlabUsage> {
        USAGE.with(Arc::clone)
    }

    pub(super) fn record_allocation(bytes: usize) {
        USAGE.with(|usage| {
            let live = usage.live.fetch_add(bytes, Relaxed) + bytes;
            usage.peak.fetch_max(live, Relaxed);
        });
    }

    pub(super) fn before_slab_allocation() -> Result<(), CacheConfigError> {
        FAIL_ON.with(|fail_on| {
            let remaining = fail_on.get();
            fail_on.set(remaining.saturating_sub(1));
            if remaining == 1 {
                return Err(CacheConfigError::NoMemory);
            }
            Ok(())
        })
    }

    pub(crate) fn fail_slab_allocation(n: usize) {
        FAIL_ON.set(n);
    }

    pub(in crate::block) fn slab_bytes() -> (usize, usize) {
        USAGE.with(|usage| (usage.live.load(Relaxed), usage.peak.load(Relaxed)))
    }
}

pub struct BlockCache<D> {
    inner: D,
    storage: CacheStorage,
    policy: CachePolicy,
    lru_head: u32,
    lru_tail: u32,
    prot_head: u32,
    prot_tail: u32,
    prot_len: usize,
    free_head: u32,
    ghost_cursor: usize,
    generation: u64,
    fat_extents_enabled: bool,
    fat_extent_bytes: usize,
    stats: BlockCacheStats,
}

impl<D: BlockDevice> BlockCache<D> {
    pub fn new(inner: D, capacity_blocks: usize) -> Result<Self, CacheConfigError> {
        let mut cache = Self {
            inner,
            storage: CacheStorage::new(capacity_blocks, CachePolicy::Lru)?,
            policy: CachePolicy::Lru,
            lru_head: NONE,
            lru_tail: NONE,
            prot_head: NONE,
            prot_tail: NONE,
            prot_len: 0,
            free_head: NONE,
            ghost_cursor: 0,
            generation: 0,
            fat_extents_enabled: false,
            fat_extent_bytes: 0,
            stats: BlockCacheStats::default(),
        };
        cache.clear_cache();
        Ok(cache)
    }

    pub fn into_inner(self) -> D {
        self.inner
    }

    pub fn inner(&self) -> &D {
        &self.inner
    }

    /// 直接修改底层设备后，调用者须清除缓存再读取。
    pub fn inner_mut(&mut self) -> &mut D {
        &mut self.inner
    }

    pub fn cache_stats(&self) -> BlockCacheStats {
        let capacity_blocks = self.storage.data.len();
        let data_budget_bytes = capacity_blocks * BLOCK_SIZE;
        let ghost_bytes = core::mem::size_of_val(&*self.storage.ghost);
        let metadata_bytes = core::mem::size_of_val(&*self.storage.slots)
            + core::mem::size_of_val(&*self.storage.buckets)
            + ghost_bytes;
        BlockCacheStats {
            enabled: capacity_blocks != 0,
            capacity_blocks,
            data_budget_bytes,
            resident_data_bytes: self.stats.resident_blocks * BLOCK_SIZE,
            metadata_bytes,
            total_cache_bytes: data_budget_bytes + metadata_bytes,
            policy: self.policy,
            protected_blocks: self.prot_len,
            ghost_bytes,
            fat_extents_enabled: self.fat_extents_enabled,
            fat_extent_bytes: self.fat_extent_bytes,
            ..self.stats
        }
    }

    pub fn telemetry(&self) -> BlockDeviceTelemetry {
        let cache = self.cache_stats();
        let controller = self.controller_stats();
        let driver_bytes = controller.map_or(0, |c| {
            c.driver_cache_bytes + c.driver_readahead_bytes + c.driver_buffer_bytes
        });
        BlockDeviceTelemetry {
            cache,
            controller,
            total_software_budget_bytes: cache.total_cache_bytes
                + cache.fat_extent_bytes
                + driver_bytes,
        }
    }

    pub fn clear_cache(&mut self) {
        self.lru_head = NONE;
        self.lru_tail = NONE;
        self.prot_head = NONE;
        self.prot_tail = NONE;
        self.prot_len = 0;
        self.free_head = NONE;
        self.ghost_cursor = 0;
        self.generation = self.generation.wrapping_add(1);
        self.stats.resident_blocks = 0;
        self.storage.buckets.fill(NONE);
        self.storage.ghost.fill(u64::MAX);
        for (idx, slot) in self.storage.slots.iter_mut().enumerate().rev() {
            *slot = SlotMeta {
                hash_next: self.free_head,
                ..SlotMeta::FREE
            };
            self.free_head = idx as u32;
        }
    }

    pub fn reset_telemetry(&mut self, drop_cache: bool) {
        if drop_cache {
            self.clear_cache();
        }
        self.stats = BlockCacheStats {
            resident_blocks: self.stats.resident_blocks,
            ..BlockCacheStats::default()
        };
        self.inner.reset_controller_stats();
    }

    pub fn reconfigure(&mut self, capacity_blocks: usize) -> Result<(), CacheConfigError> {
        if capacity_blocks > MAX_CACHE_BLOCKS {
            return Err(CacheConfigError::InvalidCapacity);
        }
        if capacity_blocks != self.storage.data.len() {
            // 先腾出旧缓存占用的堆空间。分配失败时保留直通状态。
            self.storage = CacheStorage::empty();
            self.reset_telemetry(true);
            self.storage = CacheStorage::new(capacity_blocks, self.policy)?;
        }
        self.reset_telemetry(true);
        Ok(())
    }

    pub fn configure_policy(&mut self, policy: CachePolicy) -> Result<(), CacheConfigError> {
        if policy == self.policy {
            self.reset_telemetry(true);
            return Ok(());
        }
        let capacity_blocks = self.storage.data.len();
        let needs_realloc = capacity_blocks > 0
            && ((policy == CachePolicy::TwoQ) != (self.policy == CachePolicy::TwoQ));
        if needs_realloc {
            // 与 reconfigure 一致：先释放旧缓存，分配失败时保持直通状态。
            self.storage = CacheStorage::empty();
            self.policy = policy;
            self.reset_telemetry(true);
            self.storage = CacheStorage::new(capacity_blocks, policy)?;
        } else {
            self.policy = policy;
        }
        self.reset_telemetry(true);
        Ok(())
    }

    pub fn set_fat_extents_enabled(&mut self, enabled: bool) {
        self.fat_extents_enabled = enabled;
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn fat_extents_enabled(&self) -> bool {
        self.fat_extents_enabled
    }

    pub fn update_fat_extent_bytes(&mut self, prev_bytes: usize, next_bytes: usize) {
        debug_assert!(self.fat_extent_bytes >= prev_bytes);
        self.fat_extent_bytes = self
            .fat_extent_bytes
            .saturating_sub(prev_bytes)
            .saturating_add(next_bytes);
    }

    pub fn cache_generation(&self) -> u64 {
        self.generation
    }

    fn bucket(&self, block: u64) -> usize {
        let mut hash = block.wrapping_add(0x9e3779b97f4a7c15);
        hash = (hash ^ (hash >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        hash = (hash ^ (hash >> 27)).wrapping_mul(0x94d049bb133111eb);
        ((hash ^ (hash >> 31)) as usize) & (self.storage.buckets.len() - 1)
    }

    fn find_slot(&self, block: u64) -> Option<u32> {
        if self.storage.buckets.is_empty() {
            return None;
        }
        let mut idx = self.storage.buckets[self.bucket(block)];
        while idx != NONE {
            let slot = self.storage.slots[idx as usize];
            debug_assert!(slot.occupied);
            if slot.block == block {
                return Some(idx);
            }
            idx = slot.hash_next;
        }
        None
    }

    fn protected_cap(&self) -> usize {
        (self.storage.data.len() * 3) / 4
    }

    fn unlink_lru(&mut self, idx: u32) {
        let slot = self.storage.slots[idx as usize];
        let (head, tail) = if slot.protected {
            (&mut self.prot_head, &mut self.prot_tail)
        } else {
            (&mut self.lru_head, &mut self.lru_tail)
        };
        if slot.lru_prev == NONE {
            *head = slot.lru_next;
        } else {
            self.storage.slots[slot.lru_prev as usize].lru_next = slot.lru_next;
        }
        if slot.lru_next == NONE {
            *tail = slot.lru_prev;
        } else {
            self.storage.slots[slot.lru_next as usize].lru_prev = slot.lru_prev;
        }
        if slot.protected {
            self.prot_len -= 1;
        }
    }

    fn link_head(&mut self, idx: u32, protected: bool) {
        let (head, tail) = if protected {
            (&mut self.prot_head, &mut self.prot_tail)
        } else {
            (&mut self.lru_head, &mut self.lru_tail)
        };
        let old_head = *head;
        let slot = &mut self.storage.slots[idx as usize];
        slot.protected = protected;
        slot.lru_prev = NONE;
        slot.lru_next = old_head;
        if old_head == NONE {
            *tail = idx;
        } else {
            self.storage.slots[old_head as usize].lru_prev = idx;
        }
        *head = idx;
        if protected {
            self.prot_len += 1;
        }
    }

    fn link_tail(&mut self, idx: u32, protected: bool) {
        let (head, tail) = if protected {
            (&mut self.prot_head, &mut self.prot_tail)
        } else {
            (&mut self.lru_head, &mut self.lru_tail)
        };
        let old_tail = *tail;
        let slot = &mut self.storage.slots[idx as usize];
        slot.protected = protected;
        slot.lru_prev = old_tail;
        slot.lru_next = NONE;
        if old_tail == NONE {
            *head = idx;
        } else {
            self.storage.slots[old_tail as usize].lru_next = idx;
        }
        *tail = idx;
        if protected {
            self.prot_len += 1;
        }
    }

    fn demote_if_needed(&mut self) {
        let cap = self.protected_cap();
        while self.prot_len > cap && self.prot_tail != NONE {
            let demote = self.prot_tail;
            self.unlink_lru(demote);
            self.link_head(demote, false);
        }
    }

    fn record_ghost(&mut self, block: u64) {
        if self.storage.ghost.is_empty() {
            return;
        }
        self.storage.ghost[self.ghost_cursor] = block;
        self.ghost_cursor = (self.ghost_cursor + 1) % self.storage.ghost.len();
    }

    fn in_ghost(&self, block: u64) -> bool {
        !self.storage.ghost.is_empty() && self.storage.ghost.contains(&block)
    }

    fn touch_with_hint(&mut self, idx: u32, hint: ReadHint) {
        match self.policy {
            CachePolicy::Lru => {
                if idx != self.lru_head {
                    self.unlink_lru(idx);
                    self.link_head(idx, false);
                }
            }
            CachePolicy::TwoQ | CachePolicy::Slru => {
                let protected = self.storage.slots[idx as usize].protected;
                if protected {
                    if idx != self.prot_head {
                        self.unlink_lru(idx);
                        self.link_head(idx, true);
                    }
                } else if hint == ReadHint::Normal {
                    if self.protected_cap() > 0 {
                        self.unlink_lru(idx);
                        self.link_head(idx, true);
                        self.demote_if_needed();
                    } else if idx != self.lru_head {
                        self.unlink_lru(idx);
                        self.link_head(idx, false);
                    }
                }
            }
        }
    }

    fn remove(&mut self, idx: u32) {
        let slot = self.storage.slots[idx as usize];
        let bucket = self.bucket(slot.block);
        let mut link = &mut self.storage.buckets[bucket];
        while *link != idx {
            link = &mut self.storage.slots[*link as usize].hash_next;
        }
        *link = slot.hash_next;
        self.unlink_lru(idx);
        self.storage.slots[idx as usize] = SlotMeta {
            hash_next: self.free_head,
            ..SlotMeta::FREE
        };
        self.free_head = idx;
        self.stats.resident_blocks -= 1;
    }

    fn evict_one(&mut self) {
        let victim = if self.lru_tail != NONE {
            self.lru_tail
        } else {
            self.prot_tail
        };
        let evicted_block = self.storage.slots[victim as usize].block;
        self.remove(victim);
        if self.policy == CachePolicy::TwoQ {
            self.record_ghost(evicted_block);
        }
        self.stats.evictions += 1;
    }

    fn insert_with_hint(&mut self, block: u64, buffer: &[u8], hint: ReadHint) {
        if self.free_head == NONE {
            self.evict_one();
        }
        let idx = self.free_head;
        let bucket = self.bucket(block);
        let slot = &mut self.storage.slots[idx as usize];
        self.free_head = slot.hash_next;
        *slot = SlotMeta {
            block,
            hash_next: self.storage.buckets[bucket],
            occupied: true,
            ..SlotMeta::FREE
        };
        self.storage.buckets[bucket] = idx;
        self.storage.data[idx as usize].copy_from_slice(buffer);
        let promote_ghost =
            self.policy == CachePolicy::TwoQ && self.in_ghost(block) && self.protected_cap() > 0;
        if self.policy == CachePolicy::Slru && hint == ReadHint::NoReuse {
            self.link_tail(idx, false);
        } else if promote_ghost {
            self.link_head(idx, true);
            self.demote_if_needed();
        } else {
            self.link_head(idx, false);
        }
        self.stats.resident_blocks += 1;
    }
}

fn validate(device: &impl BlockDevice, block: u64, len: usize) -> Result<(), BlockError> {
    if len != BLOCK_SIZE {
        return Err(BlockError::InvalidBufferLength);
    }
    if block >= device.block_count() {
        return Err(BlockError::OutOfBounds);
    }
    Ok(())
}

impl<D: BlockDevice> BlockDevice for BlockCache<D> {
    fn block_count(&self) -> u64 {
        self.inner.block_count()
    }

    fn read_block(&mut self, block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        self.read_block_hinted(block, buffer, ReadHint::Normal)
    }

    fn read_blocks(&mut self, start_block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        self.read_blocks_hinted(start_block, buffer, ReadHint::Normal)
    }

    fn read_blocks_hinted(
        &mut self,
        start_block: u64,
        buffer: &mut [u8],
        hint: ReadHint,
    ) -> Result<(), BlockError> {
        if buffer.is_empty() || !buffer.len().is_multiple_of(BLOCK_SIZE) {
            return Err(BlockError::InvalidBufferLength);
        }
        let count = buffer.len() / BLOCK_SIZE;
        let end = start_block
            .checked_add(count as u64)
            .ok_or(BlockError::OutOfBounds)?;
        if end > self.inner.block_count() {
            return Err(BlockError::OutOfBounds);
        }
        if count == 1 {
            return self.read_block_hinted(start_block, buffer, hint);
        }
        let mut i = 0usize;
        while i < count {
            let blk = start_block + i as u64;
            if let Some(idx) = self.find_slot(blk) {
                self.stats.read_requests += 1;
                self.stats.read_hits += 1;
                self.touch_with_hint(idx, hint);
                buffer[i * BLOCK_SIZE..(i + 1) * BLOCK_SIZE]
                    .copy_from_slice(&self.storage.data[idx as usize]);
                i += 1;
            } else {
                let mut j = i + 1;
                while j < count && self.find_slot(start_block + j as u64).is_none() {
                    j += 1;
                }
                let miss_count = j - i;
                self.stats.read_requests += miss_count as u64;
                self.stats.read_misses += miss_count as u64;
                let slice = &mut buffer[i * BLOCK_SIZE..j * BLOCK_SIZE];
                if miss_count == 1 {
                    self.inner.read_block(blk, slice)?;
                } else {
                    self.inner.read_blocks(blk, slice)?;
                }
                if !self.storage.data.is_empty() && hint != ReadHint::NoReuse {
                    for (offset, chunk) in slice.as_chunks::<BLOCK_SIZE>().0.iter().enumerate() {
                        self.insert_with_hint(blk + offset as u64, chunk, hint);
                    }
                }
                i = j;
            }
        }
        Ok(())
    }

    fn read_block_hinted(
        &mut self,
        block: u64,
        buffer: &mut [u8],
        hint: ReadHint,
    ) -> Result<(), BlockError> {
        validate(&self.inner, block, buffer.len())?;
        self.stats.read_requests += 1;
        if let Some(idx) = self.find_slot(block) {
            self.stats.read_hits += 1;
            self.touch_with_hint(idx, hint);
            buffer.copy_from_slice(&self.storage.data[idx as usize]);
        } else {
            self.stats.read_misses += 1;
            self.inner.read_block(block, buffer)?;
            if !self.storage.data.is_empty() {
                self.insert_with_hint(block, buffer, hint);
            }
        }
        Ok(())
    }

    fn write_block(&mut self, block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        validate(&self.inner, block, buffer.len())?;
        self.stats.write_requests += 1;
        let existing = self.find_slot(block);
        if existing.is_some() {
            self.stats.write_hits += 1;
        } else {
            self.stats.write_misses += 1;
        }
        if let Err(err) = self.inner.write_block(block, buffer) {
            if let Some(idx) = existing {
                self.remove(idx);
                self.stats.invalidations += 1;
            }
            return Err(err);
        }
        if let Some(idx) = existing {
            self.storage.data[idx as usize].copy_from_slice(buffer);
            self.touch_with_hint(idx, ReadHint::Normal);
        } else if !self.storage.data.is_empty() {
            self.insert_with_hint(block, buffer, ReadHint::Normal);
        }
        Ok(())
    }

    fn write_blocks(&mut self, start_block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        if buffer.is_empty() || !buffer.len().is_multiple_of(BLOCK_SIZE) {
            return Err(BlockError::InvalidBufferLength);
        }
        let count = buffer.len() / BLOCK_SIZE;
        let end = start_block
            .checked_add(count as u64)
            .ok_or(BlockError::OutOfBounds)?;
        if end > self.inner.block_count() {
            return Err(BlockError::OutOfBounds);
        }
        if count == 1 {
            return self.write_block(start_block, buffer);
        }
        self.stats.write_requests += count as u64;
        for i in 0..count {
            if self.find_slot(start_block + i as u64).is_some() {
                self.stats.write_hits += 1;
            } else {
                self.stats.write_misses += 1;
            }
        }
        if let Err(err) = self.inner.write_blocks(start_block, buffer) {
            for i in 0..count {
                if let Some(idx) = self.find_slot(start_block + i as u64) {
                    self.remove(idx);
                    self.stats.invalidations += 1;
                }
            }
            return Err(err);
        }
        for (i, chunk) in buffer.as_chunks::<BLOCK_SIZE>().0.iter().enumerate() {
            let blk = start_block + i as u64;
            if let Some(idx) = self.find_slot(blk) {
                self.storage.data[idx as usize].copy_from_slice(chunk);
                self.touch_with_hint(idx, ReadHint::Normal);
            } else if !self.storage.data.is_empty() {
                self.insert_with_hint(blk, chunk, ReadHint::Normal);
            }
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        self.stats.flush_requests += 1;
        self.inner.flush()
    }

    fn controller_stats(&self) -> Option<ControllerStats> {
        self.inner.controller_stats()
    }

    fn reset_controller_stats(&mut self) {
        self.inner.reset_controller_stats();
    }

    fn fat_extents_enabled(&self) -> bool {
        self.fat_extents_enabled
    }

    fn update_fat_extent_bytes(&mut self, prev_bytes: usize, next_bytes: usize) {
        BlockCache::update_fat_extent_bytes(self, prev_bytes, next_bytes);
    }

    fn cache_generation(&self) -> u64 {
        self.generation
    }
}

pub struct CountingBlockDevice<D> {
    inner: D,
    stats: ControllerStats,
}

impl<D: BlockDevice> CountingBlockDevice<D> {
    pub fn new(inner: D) -> Self {
        Self {
            inner,
            stats: ControllerStats::default(),
        }
    }

    pub fn stats(&self) -> ControllerStats {
        self.stats
    }

    pub fn inner_mut(&mut self) -> &mut D {
        &mut self.inner
    }
}

fn submitted(result: Result<(), BlockError>) -> bool {
    !matches!(
        result,
        Err(BlockError::Unsupported
            | BlockError::InvalidBufferLength
            | BlockError::OutOfBounds
            | BlockError::InvalidCapacity)
    )
}

impl<D: BlockDevice> BlockDevice for CountingBlockDevice<D> {
    fn block_count(&self) -> u64 {
        self.inner.block_count()
    }

    fn read_block(&mut self, block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        validate(&self.inner, block, buffer.len())?;
        let result = self.inner.read_block(block, buffer);
        self.stats.read_submissions += u64::from(submitted(result));
        self.stats.read_bytes += u64::from(result.is_ok()) * BLOCK_SIZE as u64;
        self.stats.failures += u64::from(result == Err(BlockError::Io));
        result
    }

    fn read_blocks(&mut self, start_block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        if buffer.is_empty() || !buffer.len().is_multiple_of(BLOCK_SIZE) {
            return Err(BlockError::InvalidBufferLength);
        }
        let count = (buffer.len() / BLOCK_SIZE) as u64;
        if count == 1 {
            return self.read_block(start_block, buffer);
        }
        let end = start_block
            .checked_add(count)
            .ok_or(BlockError::OutOfBounds)?;
        if end > self.inner.block_count() {
            return Err(BlockError::OutOfBounds);
        }
        let result = self.inner.read_blocks(start_block, buffer);
        self.stats.read_submissions += u64::from(submitted(result));
        self.stats.read_bytes += u64::from(result.is_ok()) * (buffer.len() as u64);
        self.stats.failures += u64::from(result == Err(BlockError::Io));
        result
    }

    fn write_block(&mut self, block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        validate(&self.inner, block, buffer.len())?;
        let result = self.inner.write_block(block, buffer);
        self.stats.write_submissions += u64::from(submitted(result));
        self.stats.write_bytes += u64::from(result.is_ok()) * BLOCK_SIZE as u64;
        self.stats.failures += u64::from(result == Err(BlockError::Io));
        result
    }

    fn write_blocks(&mut self, start_block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        if buffer.is_empty() || !buffer.len().is_multiple_of(BLOCK_SIZE) {
            return Err(BlockError::InvalidBufferLength);
        }
        let count = (buffer.len() / BLOCK_SIZE) as u64;
        if count == 1 {
            return self.write_block(start_block, buffer);
        }
        let end = start_block
            .checked_add(count)
            .ok_or(BlockError::OutOfBounds)?;
        if end > self.inner.block_count() {
            return Err(BlockError::OutOfBounds);
        }
        let result = self.inner.write_blocks(start_block, buffer);
        self.stats.write_submissions += u64::from(submitted(result));
        self.stats.write_bytes += u64::from(result.is_ok()) * (buffer.len() as u64);
        self.stats.failures += u64::from(result == Err(BlockError::Io));
        result
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        let result = self.inner.flush();
        self.stats.flush_submissions += u64::from(submitted(result));
        self.stats.failures += u64::from(result == Err(BlockError::Io));
        result
    }

    fn controller_stats(&self) -> Option<ControllerStats> {
        Some(self.stats())
    }

    fn reset_controller_stats(&mut self) {
        self.stats = ControllerStats::default();
    }
}
