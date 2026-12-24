//! 共享块设备包装、MBR 分区切片与稀疏内存块设备（架构无关，无 unsafe）。

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::Range;
use spin::Mutex;

use super::{
    BLOCK_SIZE, BlockCache, BlockDevice, BlockDeviceTelemetry, BlockError, CacheConfigError,
    CachePolicy, ControllerStats, ReadHint,
};

/// 线程安全的共享块设备接口，供 `/dev` 块节点与挂载文件系统共用。
pub trait SharedBlockDevice: Send + Sync {
    /// 底层设备标识、绝对起始块和块数。切片与只读包装沿用底层标识。
    fn storage_extent(&self) -> (usize, u64, u64) {
        (
            core::ptr::from_ref(self).cast::<()>() as usize,
            0,
            self.block_count(),
        )
    }

    fn read_only(&self) -> bool;
    fn block_count(&self) -> u64;
    fn read_block(&self, block: u64, buffer: &mut [u8]) -> Result<(), BlockError>;
    fn read_blocks(&self, start_block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        if buffer.is_empty() || !buffer.len().is_multiple_of(BLOCK_SIZE) {
            return Err(BlockError::InvalidBufferLength);
        }
        let count = (buffer.len() / BLOCK_SIZE) as u64;
        let end = start_block
            .checked_add(count)
            .ok_or(BlockError::OutOfBounds)?;
        if end > self.block_count() {
            return Err(BlockError::OutOfBounds);
        }
        for (i, chunk) in buffer
            .as_chunks_mut::<BLOCK_SIZE>()
            .0
            .iter_mut()
            .enumerate()
        {
            self.read_block(start_block + i as u64, chunk)?;
        }
        Ok(())
    }
    fn write_block(&self, block: u64, buffer: &[u8]) -> Result<(), BlockError>;
    fn write_blocks(&self, start_block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        if buffer.is_empty() || !buffer.len().is_multiple_of(BLOCK_SIZE) {
            return Err(BlockError::InvalidBufferLength);
        }
        let count = (buffer.len() / BLOCK_SIZE) as u64;
        let end = start_block
            .checked_add(count)
            .ok_or(BlockError::OutOfBounds)?;
        if end > self.block_count() {
            return Err(BlockError::OutOfBounds);
        }
        for (i, chunk) in buffer.as_chunks::<BLOCK_SIZE>().0.iter().enumerate() {
            self.write_block(start_block + i as u64, chunk)?;
        }
        Ok(())
    }
    fn flush(&self) -> Result<(), BlockError>;

    fn telemetry(&self) -> Option<BlockDeviceTelemetry> {
        None
    }

    fn configure_cache(&self, _capacity_blocks: usize) -> Result<(), CacheConfigError> {
        Err(CacheConfigError::Unsupported)
    }

    fn reset_controller_stats(&self) {}

    fn reset_telemetry(&self, _drop_cache: bool) -> Result<(), BlockError> {
        Err(BlockError::Unsupported)
    }

    fn read_block_hinted(
        &self,
        block: u64,
        buffer: &mut [u8],
        _hint: ReadHint,
    ) -> Result<(), BlockError> {
        self.read_block(block, buffer)
    }

    fn read_blocks_hinted(
        &self,
        start_block: u64,
        buffer: &mut [u8],
        _hint: ReadHint,
    ) -> Result<(), BlockError> {
        self.read_blocks(start_block, buffer)
    }

    fn configure_cache_policy(&self, _policy: CachePolicy) -> Result<(), CacheConfigError> {
        Err(CacheConfigError::Unsupported)
    }

    fn set_fat_extents_enabled(&self, _enabled: bool) -> Result<(), CacheConfigError> {
        Err(CacheConfigError::Unsupported)
    }

    fn fat_extents_enabled(&self) -> bool {
        false
    }

    fn update_fat_extent_bytes(&self, _prev_bytes: usize, _next_bytes: usize) {}

    fn cache_generation(&self) -> u64 {
        0
    }
}

/// 用互斥锁包装任意独占 `BlockDevice`，支持跨 `/dev` 与 `mount`/`umount` 复用。
pub struct MutexBlockDevice<D> {
    read_only: bool,
    inner: Mutex<D>,
}

impl<D: BlockDevice + Send> MutexBlockDevice<D> {
    pub fn new(device: D, read_only: bool) -> Self {
        Self {
            read_only,
            inner: Mutex::new(device),
        }
    }
}

impl<D: BlockDevice + Send> SharedBlockDevice for MutexBlockDevice<D> {
    fn read_only(&self) -> bool {
        self.read_only
    }

    fn block_count(&self) -> u64 {
        self.inner.lock().block_count()
    }

    fn read_block(&self, block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        self.inner.lock().read_block(block, buffer)
    }

    fn read_blocks(&self, start_block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        self.inner.lock().read_blocks(start_block, buffer)
    }

    fn write_block(&self, block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        if self.read_only {
            return Err(BlockError::Io);
        }
        self.inner.lock().write_block(block, buffer)
    }

    fn write_blocks(&self, start_block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        if self.read_only {
            return Err(BlockError::Io);
        }
        self.inner.lock().write_blocks(start_block, buffer)
    }

    fn flush(&self) -> Result<(), BlockError> {
        self.inner.lock().flush()
    }
}

pub struct CachedBlockDevice<D> {
    read_only: bool,
    inner: Mutex<BlockCache<D>>,
}

impl<D: BlockDevice + Send> CachedBlockDevice<D> {
    pub fn new(
        device: D,
        read_only: bool,
        capacity_blocks: usize,
    ) -> Result<Self, CacheConfigError> {
        Ok(Self {
            read_only,
            inner: Mutex::new(BlockCache::new(device, capacity_blocks)?),
        })
    }
}

impl<D: BlockDevice + Send> SharedBlockDevice for CachedBlockDevice<D> {
    fn read_only(&self) -> bool {
        self.read_only
    }

    fn block_count(&self) -> u64 {
        self.inner.lock().block_count()
    }

    fn read_block(&self, block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        self.inner.lock().read_block(block, buffer)
    }

    fn read_blocks(&self, start_block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        self.inner.lock().read_blocks(start_block, buffer)
    }

    fn write_block(&self, block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        if self.read_only {
            return Err(BlockError::Io);
        }
        self.inner.lock().write_block(block, buffer)
    }

    fn write_blocks(&self, start_block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        if self.read_only {
            return Err(BlockError::Io);
        }
        self.inner.lock().write_blocks(start_block, buffer)
    }

    fn flush(&self) -> Result<(), BlockError> {
        self.inner.lock().flush()
    }

    fn telemetry(&self) -> Option<BlockDeviceTelemetry> {
        Some(self.inner.lock().telemetry())
    }

    fn configure_cache(&self, capacity_blocks: usize) -> Result<(), CacheConfigError> {
        self.inner.lock().reconfigure(capacity_blocks)
    }

    fn reset_controller_stats(&self) {
        self.inner.lock().reset_controller_stats();
    }

    fn reset_telemetry(&self, drop_cache: bool) -> Result<(), BlockError> {
        self.inner.lock().reset_telemetry(drop_cache);
        Ok(())
    }

    fn read_block_hinted(
        &self,
        block: u64,
        buffer: &mut [u8],
        hint: ReadHint,
    ) -> Result<(), BlockError> {
        self.inner.lock().read_block_hinted(block, buffer, hint)
    }

    fn read_blocks_hinted(
        &self,
        start_block: u64,
        buffer: &mut [u8],
        hint: ReadHint,
    ) -> Result<(), BlockError> {
        self.inner
            .lock()
            .read_blocks_hinted(start_block, buffer, hint)
    }

    fn configure_cache_policy(&self, policy: CachePolicy) -> Result<(), CacheConfigError> {
        self.inner.lock().configure_policy(policy)
    }

    fn set_fat_extents_enabled(&self, enabled: bool) -> Result<(), CacheConfigError> {
        self.inner.lock().set_fat_extents_enabled(enabled);
        Ok(())
    }

    fn fat_extents_enabled(&self) -> bool {
        self.inner.lock().fat_extents_enabled()
    }

    fn update_fat_extent_bytes(&self, prev_bytes: usize, next_bytes: usize) {
        self.inner
            .lock()
            .update_fat_extent_bytes(prev_bytes, next_bytes);
    }

    fn cache_generation(&self) -> u64 {
        self.inner.lock().cache_generation()
    }
}

/// 将 `Arc<dyn SharedBlockDevice>` 适配为独占所有权的 `BlockDevice` 传给文件系统后端。
#[derive(Clone)]
pub struct ArcBlockDevice(pub Arc<dyn SharedBlockDevice>);

impl BlockDevice for ArcBlockDevice {
    fn block_count(&self) -> u64 {
        self.0.block_count()
    }

    fn read_block(&mut self, block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        self.0.read_block(block, buffer)
    }

    fn read_blocks(&mut self, start_block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        self.0.read_blocks(start_block, buffer)
    }

    fn write_block(&mut self, block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        self.0.write_block(block, buffer)
    }

    fn write_blocks(&mut self, start_block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        self.0.write_blocks(start_block, buffer)
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        self.0.flush()
    }

    fn controller_stats(&self) -> Option<ControllerStats> {
        self.0.telemetry().and_then(|stats| stats.controller)
    }

    fn reset_controller_stats(&mut self) {
        self.0.reset_controller_stats();
    }

    fn read_block_hinted(
        &mut self,
        block: u64,
        buffer: &mut [u8],
        hint: ReadHint,
    ) -> Result<(), BlockError> {
        self.0.read_block_hinted(block, buffer, hint)
    }

    fn read_blocks_hinted(
        &mut self,
        start_block: u64,
        buffer: &mut [u8],
        hint: ReadHint,
    ) -> Result<(), BlockError> {
        self.0.read_blocks_hinted(start_block, buffer, hint)
    }

    fn fat_extents_enabled(&self) -> bool {
        self.0.fat_extents_enabled()
    }

    fn update_fat_extent_bytes(&mut self, prev_bytes: usize, next_bytes: usize) {
        self.0.update_fat_extent_bytes(prev_bytes, next_bytes);
    }

    fn cache_generation(&self) -> u64 {
        self.0.cache_generation()
    }
}

/// 提供只读视图，保留底层设备的缓存管理接口。
pub struct ReadOnlySharedBlockDevice(pub Arc<dyn SharedBlockDevice>);

impl SharedBlockDevice for ReadOnlySharedBlockDevice {
    fn storage_extent(&self) -> (usize, u64, u64) {
        self.0.storage_extent()
    }

    fn read_only(&self) -> bool {
        true
    }

    fn block_count(&self) -> u64 {
        self.0.block_count()
    }

    fn read_block(&self, block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        self.0.read_block(block, buffer)
    }

    fn read_blocks(&self, start_block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        self.0.read_blocks(start_block, buffer)
    }

    fn write_block(&self, _block: u64, _buffer: &[u8]) -> Result<(), BlockError> {
        Err(BlockError::Io)
    }

    fn write_blocks(&self, _start_block: u64, _buffer: &[u8]) -> Result<(), BlockError> {
        Err(BlockError::Io)
    }

    fn flush(&self) -> Result<(), BlockError> {
        self.0.flush()
    }

    fn telemetry(&self) -> Option<BlockDeviceTelemetry> {
        self.0.telemetry()
    }

    fn configure_cache(&self, capacity_blocks: usize) -> Result<(), CacheConfigError> {
        self.0.configure_cache(capacity_blocks)
    }

    fn reset_controller_stats(&self) {
        self.0.reset_controller_stats();
    }

    fn reset_telemetry(&self, drop_cache: bool) -> Result<(), BlockError> {
        self.0.reset_telemetry(drop_cache)
    }

    fn read_block_hinted(
        &self,
        block: u64,
        buffer: &mut [u8],
        hint: ReadHint,
    ) -> Result<(), BlockError> {
        self.0.read_block_hinted(block, buffer, hint)
    }

    fn read_blocks_hinted(
        &self,
        start_block: u64,
        buffer: &mut [u8],
        hint: ReadHint,
    ) -> Result<(), BlockError> {
        self.0.read_blocks_hinted(start_block, buffer, hint)
    }

    fn configure_cache_policy(&self, policy: CachePolicy) -> Result<(), CacheConfigError> {
        self.0.configure_cache_policy(policy)
    }

    fn set_fat_extents_enabled(&self, enabled: bool) -> Result<(), CacheConfigError> {
        self.0.set_fat_extents_enabled(enabled)
    }

    fn fat_extents_enabled(&self) -> bool {
        self.0.fat_extents_enabled()
    }

    fn update_fat_extent_bytes(&self, prev_bytes: usize, next_bytes: usize) {
        self.0.update_fat_extent_bytes(prev_bytes, next_bytes);
    }

    fn cache_generation(&self) -> u64 {
        self.0.cache_generation()
    }
}

/// 基于起始扇区与扇区数的块设备分区切片。
pub struct PartitionBlockDevice {
    inner: Arc<dyn SharedBlockDevice>,
    start_block: u64,
    block_count: u64,
}

impl PartitionBlockDevice {
    pub fn new(
        inner: Arc<dyn SharedBlockDevice>,
        start_block: u64,
        block_count: u64,
    ) -> Result<Self, BlockError> {
        let end = start_block
            .checked_add(block_count)
            .ok_or(BlockError::InvalidCapacity)?;
        if end > inner.block_count() {
            return Err(BlockError::InvalidCapacity);
        }
        Ok(Self {
            inner,
            start_block,
            block_count,
        })
    }
}

impl SharedBlockDevice for PartitionBlockDevice {
    fn storage_extent(&self) -> (usize, u64, u64) {
        let (id, base, _) = self.inner.storage_extent();
        (id, base + self.start_block, self.block_count)
    }

    fn read_only(&self) -> bool {
        self.inner.read_only()
    }

    fn block_count(&self) -> u64 {
        self.block_count
    }

    fn read_block(&self, block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        if buffer.len() != BLOCK_SIZE {
            return Err(BlockError::InvalidBufferLength);
        }
        if block >= self.block_count {
            return Err(BlockError::OutOfBounds);
        }
        self.inner.read_block(self.start_block + block, buffer)
    }

    fn read_blocks(&self, start_block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        if buffer.is_empty() || !buffer.len().is_multiple_of(BLOCK_SIZE) {
            return Err(BlockError::InvalidBufferLength);
        }
        let count = (buffer.len() / BLOCK_SIZE) as u64;
        let end = start_block
            .checked_add(count)
            .ok_or(BlockError::OutOfBounds)?;
        if end > self.block_count {
            return Err(BlockError::OutOfBounds);
        }
        self.inner
            .read_blocks(self.start_block + start_block, buffer)
    }

    fn write_block(&self, block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        if buffer.len() != BLOCK_SIZE {
            return Err(BlockError::InvalidBufferLength);
        }
        if block >= self.block_count {
            return Err(BlockError::OutOfBounds);
        }
        self.inner.write_block(self.start_block + block, buffer)
    }

    fn write_blocks(&self, start_block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        if buffer.is_empty() || !buffer.len().is_multiple_of(BLOCK_SIZE) {
            return Err(BlockError::InvalidBufferLength);
        }
        let count = (buffer.len() / BLOCK_SIZE) as u64;
        let end = start_block
            .checked_add(count)
            .ok_or(BlockError::OutOfBounds)?;
        if end > self.block_count {
            return Err(BlockError::OutOfBounds);
        }
        self.inner
            .write_blocks(self.start_block + start_block, buffer)
    }

    fn flush(&self) -> Result<(), BlockError> {
        self.inner.flush()
    }

    fn telemetry(&self) -> Option<BlockDeviceTelemetry> {
        self.inner.telemetry()
    }

    fn configure_cache(&self, capacity_blocks: usize) -> Result<(), CacheConfigError> {
        self.inner.configure_cache(capacity_blocks)
    }

    fn reset_controller_stats(&self) {
        self.inner.reset_controller_stats();
    }

    fn reset_telemetry(&self, drop_cache: bool) -> Result<(), BlockError> {
        self.inner.reset_telemetry(drop_cache)
    }

    fn read_block_hinted(
        &self,
        block: u64,
        buffer: &mut [u8],
        hint: ReadHint,
    ) -> Result<(), BlockError> {
        if buffer.len() != BLOCK_SIZE {
            return Err(BlockError::InvalidBufferLength);
        }
        if block >= self.block_count {
            return Err(BlockError::OutOfBounds);
        }
        self.inner
            .read_block_hinted(self.start_block + block, buffer, hint)
    }

    fn read_blocks_hinted(
        &self,
        start_block: u64,
        buffer: &mut [u8],
        hint: ReadHint,
    ) -> Result<(), BlockError> {
        if buffer.is_empty() || !buffer.len().is_multiple_of(BLOCK_SIZE) {
            return Err(BlockError::InvalidBufferLength);
        }
        let count = (buffer.len() / BLOCK_SIZE) as u64;
        let end = start_block
            .checked_add(count)
            .ok_or(BlockError::OutOfBounds)?;
        if end > self.block_count {
            return Err(BlockError::OutOfBounds);
        }
        self.inner
            .read_blocks_hinted(self.start_block + start_block, buffer, hint)
    }

    fn configure_cache_policy(&self, policy: CachePolicy) -> Result<(), CacheConfigError> {
        self.inner.configure_cache_policy(policy)
    }

    fn set_fat_extents_enabled(&self, enabled: bool) -> Result<(), CacheConfigError> {
        self.inner.set_fat_extents_enabled(enabled)
    }

    fn fat_extents_enabled(&self) -> bool {
        self.inner.fat_extents_enabled()
    }

    fn update_fat_extent_bytes(&self, prev_bytes: usize, next_bytes: usize) {
        self.inner.update_fat_extent_bytes(prev_bytes, next_bytes);
    }

    fn cache_generation(&self) -> u64 {
        self.inner.cache_generation()
    }
}

/// 探测第 `part_index`（0..4）个 MBR 分区表项；若 0 号扇区是无分区 FAT32 BPB 或无效分区则返回 `Ok(None)`。
pub fn probe_mbr_partition(
    dev: &Arc<dyn SharedBlockDevice>,
    part_index: usize,
) -> Result<Option<Arc<dyn SharedBlockDevice>>, BlockError> {
    if part_index >= 4 || dev.block_count() < 2 {
        return Ok(None);
    }
    let mut mbr = [0u8; BLOCK_SIZE];
    dev.read_block(0, &mut mbr)?;
    if mbr[510..512] != [0x55, 0xAA] {
        return Ok(None);
    }
    // 无分区表的裸 FAT32 卷在 0 号扇区也带 0x55AA 与 "FAT32   " 标识。
    if &mbr[82..90] == b"FAT32   " {
        return Ok(None);
    }
    let entry_off = 446 + part_index * 16;
    let part_type = mbr[entry_off + 4];
    let lba_start = u64::from(u32::from_le_bytes([
        mbr[entry_off + 8],
        mbr[entry_off + 9],
        mbr[entry_off + 10],
        mbr[entry_off + 11],
    ]));
    let sectors = u64::from(u32::from_le_bytes([
        mbr[entry_off + 12],
        mbr[entry_off + 13],
        mbr[entry_off + 14],
        mbr[entry_off + 15],
    ]));
    if part_type == 0 || lba_start == 0 || sectors == 0 {
        return Ok(None);
    }
    let Some(end) = lba_start.checked_add(sectors) else {
        return Ok(None);
    };
    if end > dev.block_count() {
        return Ok(None);
    }
    Ok(Some(Arc::new(PartitionBlockDevice::new(
        dev.clone(),
        lba_start,
        sectors,
    )?)))
}

/// 按需分配非零扇区的稀疏内存块设备，在有限内核堆下支持标准 FAT32 最小卷容量。
pub struct SparseBlockDevice {
    total_blocks: u64,
    max_resident_blocks: usize,
    blocks: BTreeMap<u64, Box<[u8; BLOCK_SIZE]>>,
}

impl SparseBlockDevice {
    pub fn new(total_blocks: u64, max_resident_blocks: usize) -> Self {
        Self {
            total_blocks,
            max_resident_blocks,
            blocks: BTreeMap::new(),
        }
    }

    pub fn resident_blocks(&self) -> usize {
        self.blocks.len()
    }
}

impl BlockDevice for SparseBlockDevice {
    fn block_count(&self) -> u64 {
        self.total_blocks
    }

    fn read_block(&mut self, block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        if buffer.len() != BLOCK_SIZE {
            return Err(BlockError::InvalidBufferLength);
        }
        if block >= self.total_blocks {
            return Err(BlockError::OutOfBounds);
        }
        if let Some(stored) = self.blocks.get(&block) {
            buffer.copy_from_slice(&stored[..]);
        } else {
            buffer.fill(0);
        }
        Ok(())
    }

    fn write_block(&mut self, block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        if buffer.len() != BLOCK_SIZE {
            return Err(BlockError::InvalidBufferLength);
        }
        if block >= self.total_blocks {
            return Err(BlockError::OutOfBounds);
        }
        if buffer.iter().all(|&b| b == 0) {
            self.blocks.remove(&block);
            return Ok(());
        }
        if let Some(existing) = self.blocks.get_mut(&block) {
            existing.copy_from_slice(buffer);
            return Ok(());
        }
        if self.blocks.len() >= self.max_resident_blocks {
            return Err(BlockError::Io);
        }
        let mut owned = Vec::new();
        owned
            .try_reserve_exact(BLOCK_SIZE)
            .map_err(|_| BlockError::Io)?;
        owned.extend_from_slice(buffer);
        let boxed: Box<[u8; BLOCK_SIZE]> = owned
            .into_boxed_slice()
            .try_into()
            .map_err(|_| BlockError::Io)?;
        self.blocks.insert(block, boxed);
        Ok(())
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionInfo {
    pub number: usize,
    pub start_block: u64,
    pub block_count: u64,
}
pub type Partition = (PartitionInfo, Arc<dyn SharedBlockDevice>);

pub(super) fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for b in bytes {
        crc ^= u32::from(*b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb88320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    !crc
}
fn le32(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn le64(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}

#[derive(Default)]
pub struct PartitionTable {
    pub partitions: Vec<Partition>,
    pub has_overlap: bool,
    pub allow_write: bool,
}

// 统一为半开区间，GPT 的末块即使为 u64::MAX 也能保留。
struct Entry {
    number: usize,
    blocks: Range<u128>,
    in_bounds: bool,
    extended: bool,
}

fn overlaps(a: &Range<u128>, b: &Range<u128>) -> bool {
    !a.is_empty() && !b.is_empty() && a.start < b.end && b.start < a.end
}

fn partition_table(
    dev: &Arc<dyn SharedBlockDevice>,
    entries: &[Entry],
    backup_ok: bool,
) -> Result<PartitionTable, BlockError> {
    let mut partitions = Vec::new();
    let mut has_overlap = false;
    let mut has_invalid = false;
    for entry in entries {
        // 越界、扩展和已判冲突的表项仍可能覆盖其他分区。
        let conflict = entries
            .iter()
            .any(|other| other.number != entry.number && overlaps(&entry.blocks, &other.blocks));
        has_overlap |= conflict;
        has_invalid |= !entry.in_bounds;
        if conflict || !entry.in_bounds || entry.extended {
            continue;
        }
        let start_block = entry.blocks.start as u64;
        let block_count = (entry.blocks.end - entry.blocks.start) as u64;
        let part: Arc<dyn SharedBlockDevice> = Arc::new(PartitionBlockDevice::new(
            dev.clone(),
            start_block,
            block_count,
        )?);
        partitions.push((
            PartitionInfo {
                number: entry.number,
                start_block,
                block_count,
            },
            part,
        ));
    }
    Ok(PartitionTable {
        partitions,
        has_overlap,
        allow_write: backup_ok && !has_overlap && !has_invalid,
    })
}

pub fn probe_partitions(dev: &Arc<dyn SharedBlockDevice>) -> Result<Vec<Partition>, BlockError> {
    Ok(probe_partition_table(dev)?.partitions)
}

/// 校验 GPT 头，返回表项数组的总字节数和单项长度。
fn gpt_entry_layout(h: &mut [u8; BLOCK_SIZE], current: u64) -> Option<(usize, usize)> {
    let size = le32(h, 12) as usize;
    let expected = le32(h, 16);
    h[16..20].fill(0);
    let (n, stride) = (le32(h, 80) as usize, le32(h, 84) as usize);
    if &h[..8] != b"EFI PART"
        || !(92..=BLOCK_SIZE).contains(&size)
        || crc32(&h[..size]) != expected
        || le64(h, 24) != current
        || !(1..=128).contains(&n)
        || !(128..=BLOCK_SIZE).contains(&stride)
        || !stride.is_multiple_of(8)
    {
        return None;
    }
    Some((n * stride, stride))
}

fn backup_layout_ok(
    dev: &Arc<dyn SharedBlockDevice>,
    alt: u64,
    last: u64,
    sectors: u64,
) -> Result<bool, BlockError> {
    let blocks = dev.block_count();
    // 即使没有备份头签名，也要按主表大小预留备份表项和头。
    if alt >= blocks || last.checked_add(sectors).is_none_or(|end| end >= alt) {
        return Ok(false);
    }
    let mut h = [0; BLOCK_SIZE];
    dev.read_block(alt, &mut h)?;
    if &h[..8] != b"EFI PART" {
        return Ok(true);
    }
    let Some((bytes, _)) = gpt_entry_layout(&mut h, alt) else {
        return Ok(false);
    };
    let lba = le64(&h, 72);
    Ok(le64(&h, 32) == 1
        && lba > last
        && lba
            .checked_add(bytes.div_ceil(BLOCK_SIZE) as u64)
            .is_some_and(|end| end <= blocks && (alt < lba || alt >= end)))
}

/// 保留磁盘槽号。保护性 MBR 只允许进入 GPT 校验路径。
pub fn probe_partition_table(
    dev: &Arc<dyn SharedBlockDevice>,
) -> Result<PartitionTable, BlockError> {
    let blocks = dev.block_count();
    if blocks < 2 {
        return Ok(PartitionTable::default());
    }
    let mut m = [0; BLOCK_SIZE];
    dev.read_block(0, &mut m)?;
    if m[510..] != [0x55, 0xaa] || &m[82..90] == b"FAT32   " {
        return Ok(PartitionTable::default());
    }
    let mut candidates = Vec::new();
    let entries = m[446..510].as_chunks::<16>().0.iter();
    if !entries.clone().any(|e| e[4] == 0xee) {
        for (i, e) in entries.enumerate() {
            if e[4] == 0 {
                continue;
            }
            let start = u64::from(le32(e, 8));
            let count = u64::from(le32(e, 12));
            let end = start + count;
            candidates.push(Entry {
                number: i + 1,
                blocks: u128::from(start)..u128::from(end),
                in_bounds: start > 0 && count > 0 && end <= blocks,
                extended: matches!(e[4], 5 | 15 | 0x85),
            });
        }
        return partition_table(dev, &candidates, true);
    }
    if blocks < 3 {
        return Ok(PartitionTable::default());
    }
    let mut h = [0; BLOCK_SIZE];
    dev.read_block(1, &mut h)?;
    let Some((bytes, stride)) = gpt_entry_layout(&mut h, 1) else {
        return Ok(PartitionTable::default());
    };
    let alt = le64(&h, 32);
    let (first, last, lba) = (le64(&h, 40), le64(&h, 48), le64(&h, 72));
    if lba < 2 || first > last || last >= blocks {
        return Ok(PartitionTable::default());
    }
    let sectors = bytes.div_ceil(BLOCK_SIZE);
    if lba
        .checked_add(sectors as u64)
        .is_none_or(|end| end > first)
    {
        return Ok(PartitionTable::default());
    }
    let mut table = alloc::vec![0;sectors*BLOCK_SIZE];
    for (i, sector) in table.as_chunks_mut::<BLOCK_SIZE>().0.iter_mut().enumerate() {
        dev.read_block(lba + i as u64, sector)?;
    }
    if crc32(&table[..bytes]) != le32(&h, 88) {
        return Ok(PartitionTable::default());
    }
    for (i, e) in table[..bytes].chunks_exact(stride).enumerate() {
        if e[..16] == [0; 16] {
            continue;
        }
        let (start, end) = (le64(e, 32), le64(e, 40));
        candidates.push(Entry {
            number: i + 1,
            blocks: u128::from(start)..u128::from(end) + 1,
            in_bounds: start >= first && end >= start && end <= last,
            extended: false,
        });
    }
    let backup_ok = backup_layout_ok(dev, alt, last, sectors as u64)?;
    partition_table(dev, &candidates, backup_ok)
}

type SharedDisk = Arc<dyn SharedBlockDevice>;
type CardNodes = Vec<(String, SharedDisk)>;

/// 返回设备节点和分区表是否允许按启动参数开放写入。
pub fn sd_card_nodes(
    raw: &SharedDisk,
    card_index: usize,
    rw_part: Option<usize>,
) -> Result<(CardNodes, bool), BlockError> {
    let mut nodes = CardNodes::new();
    nodes.push((
        format!("mmcblk{card_index}"),
        Arc::new(ReadOnlySharedBlockDevice(raw.clone())),
    ));
    let table = probe_partition_table(raw)?;
    for (info, part) in table.partitions {
        let writable = card_index == 0
            && info.number >= 5
            && table.allow_write
            && rw_part == Some(info.number);
        let dev = if writable {
            part
        } else {
            Arc::new(ReadOnlySharedBlockDevice(part))
        };
        nodes.push((format!("mmcblk{card_index}p{}", info.number), dev));
    }
    Ok((nodes, table.allow_write))
}

fn extents_overlap(
    (id, start, count): (usize, u64, u64),
    (other, base, len): (usize, u64, u64),
) -> bool {
    let start = u128::from(start);
    let base = u128::from(base);
    id == other
        && overlaps(
            &(start..start + u128::from(count)),
            &(base..base + u128::from(len)),
        )
}

/// 文件系统保留原设备。裸设备别名共享 VFS 挂载标识，所有交叠节点只读。
pub fn protect_root_device<S: AsRef<str>>(
    blocks: &mut [(S, SharedDisk)],
    root: &str,
) -> Option<(SharedDisk, SharedDisk)> {
    let root_disk = blocks
        .iter()
        .find(|(name, _)| name.as_ref() == root)?
        .1
        .clone();
    let root_extent = root_disk.storage_extent();
    let protected_root: SharedDisk = if root_disk.read_only() {
        root_disk.clone()
    } else {
        Arc::new(ReadOnlySharedBlockDevice(root_disk.clone()))
    };
    for (_, dev) in blocks {
        let extent = dev.storage_extent();
        if Arc::ptr_eq(dev, &root_disk) || extent == root_extent {
            *dev = protected_root.clone();
        } else if !dev.read_only() && extents_overlap(extent, root_extent) {
            *dev = Arc::new(ReadOnlySharedBlockDevice(dev.clone()));
        }
    }
    Some((root_disk, protected_root))
}
