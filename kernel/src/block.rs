//! HAL-001：以 512 字节为单位的同步块设备接口。

mod cache;
mod memory;
mod sparse;

#[cfg(test)]
pub(crate) use cache::test_hooks::fail_slab_allocation;
pub use cache::{
    BlockCache, BlockCacheStats, BlockDeviceTelemetry, CacheConfigError, CachePolicy,
    ControllerStats, CountingBlockDevice, DEFAULT_CACHE_BLOCKS, MAX_CACHE_BLOCKS, ReadHint,
    TWOQ_GHOST_ENTRIES,
};
pub use memory::MemoryDisk;
pub use sparse::{
    ArcBlockDevice, CachedBlockDevice, MutexBlockDevice, Partition, PartitionBlockDevice,
    PartitionInfo, PartitionTable, ReadOnlySharedBlockDevice, SharedBlockDevice, SparseBlockDevice,
    probe_mbr_partition, probe_partition_table, probe_partitions, protect_root_device,
    sd_card_nodes,
};
/// 块大小固定为 512 字节
pub const BLOCK_SIZE: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockError {
    /// 单次读写缓冲区不是一个完整块。
    InvalidBufferLength,
    /// 块编号超出设备容量。
    OutOfBounds,
    /// 内存盘存储长度不是块大小的整数倍。
    InvalidCapacity,
    /// 设备读写或同步失败。
    Io,
    /// 设备不提供所请求的能力。
    Unsupported,
}

/// 上层只依赖此接口，设备实现负责访问内存或硬件。
///
/// 每次传输一个完整块；长度错误优先于块编号错误。
/// `&mut self` 要求调用者串行访问，未来共享设备时需由外层同步。
/// 读写成功不等于已持久化。硬件 I/O 失败可能留下部分传输，
/// 调用者不能将失败操作当成已完成。
pub trait BlockDevice {
    /// 返回设备容量，单位为块，每块 [`BLOCK_SIZE`] 字节。
    /// 有效块编号为 `0..block_count()`；返回 0 表示没有可读写的块。
    fn block_count(&self) -> u64;

    /// 将指定块的数据读入调用者提供的缓冲区。
    ///
    /// # 参数
    /// - `block`：从 0 开始的块编号，不是字节偏移，必须小于总块数。
    /// - `buffer`：接收数据的可变缓冲区，长度必须恰好为 [`BLOCK_SIZE`] 字节。
    ///
    /// # 返回与错误
    /// 成功返回 `Ok(())`，并填满 `buffer`。长度错误返回
    /// [`BlockError::InvalidBufferLength`]，块编号越界返回
    /// [`BlockError::OutOfBounds`]，设备读取失败返回 [`BlockError::Io`]。
    /// 硬件读取失败时，缓冲区可能已被部分修改。
    fn read_block(&mut self, block: u64, buffer: &mut [u8]) -> Result<(), BlockError>;

    /// 从 `start_block` 起连续读取 `buffer.len() / BLOCK_SIZE` 个完整块。
    /// 长度错误优先于越界错误；默认回退为逐块调用 [`Self::read_block`]。
    fn read_blocks(&mut self, start_block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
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

    /// 将调用者提供的数据写入指定块。
    ///
    /// # 参数
    /// - `block`：从 0 开始的块编号，不是字节偏移，必须小于总块数。
    /// - `buffer`：提供写入数据的只读缓冲区，长度必须恰好为 [`BLOCK_SIZE`] 字节。
    ///
    /// # 返回与错误
    /// 成功返回 `Ok(())`，不修改输入缓冲区；持久化保证由设备的 `flush` 实现提供。
    /// 长度错误返回 [`BlockError::InvalidBufferLength`]，块编号越界返回
    /// [`BlockError::OutOfBounds`]，设备写入失败返回 [`BlockError::Io`]。
    /// 硬件写入失败时，目标块可能已被部分修改。
    fn write_block(&mut self, block: u64, buffer: &[u8]) -> Result<(), BlockError>;

    /// 从 `start_block` 起连续写入 `buffer.len() / BLOCK_SIZE` 个完整块。
    /// 长度错误优先于越界错误；默认回退为逐块调用 [`Self::write_block`]。
    fn write_blocks(&mut self, start_block: u64, buffer: &[u8]) -> Result<(), BlockError> {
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

    /// 请求同步当前设备此前的写入，无额外参数。
    ///
    /// 成功返回 `Ok(())`；同步失败返回 [`BlockError::Io`]。
    /// 默认返回 [`BlockError::Unsupported`]，设备实现需明确说明同步的保证范围。
    fn flush(&mut self) -> Result<(), BlockError> {
        Err(BlockError::Unsupported)
    }

    fn controller_stats(&self) -> Option<ControllerStats> {
        None
    }

    fn reset_controller_stats(&mut self) {}

    fn read_block_hinted(
        &mut self,
        block: u64,
        buffer: &mut [u8],
        _hint: ReadHint,
    ) -> Result<(), BlockError> {
        self.read_block(block, buffer)
    }

    fn read_blocks_hinted(
        &mut self,
        start_block: u64,
        buffer: &mut [u8],
        _hint: ReadHint,
    ) -> Result<(), BlockError> {
        self.read_blocks(start_block, buffer)
    }

    fn fat_extents_enabled(&self) -> bool {
        false
    }

    fn update_fat_extent_bytes(&mut self, _prev_bytes: usize, _next_bytes: usize) {}

    fn cache_generation(&self) -> u64 {
        0
    }
}

impl<D: BlockDevice + ?Sized> BlockDevice for &mut D {
    fn block_count(&self) -> u64 {
        (**self).block_count()
    }

    fn read_block(&mut self, block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        (**self).read_block(block, buffer)
    }

    fn read_blocks(&mut self, start_block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        (**self).read_blocks(start_block, buffer)
    }

    fn write_block(&mut self, block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        (**self).write_block(block, buffer)
    }

    fn write_blocks(&mut self, start_block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        (**self).write_blocks(start_block, buffer)
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        (**self).flush()
    }

    fn controller_stats(&self) -> Option<ControllerStats> {
        (**self).controller_stats()
    }

    fn reset_controller_stats(&mut self) {
        (**self).reset_controller_stats();
    }

    fn read_block_hinted(
        &mut self,
        block: u64,
        buffer: &mut [u8],
        hint: ReadHint,
    ) -> Result<(), BlockError> {
        (**self).read_block_hinted(block, buffer, hint)
    }

    fn read_blocks_hinted(
        &mut self,
        start_block: u64,
        buffer: &mut [u8],
        hint: ReadHint,
    ) -> Result<(), BlockError> {
        (**self).read_blocks_hinted(start_block, buffer, hint)
    }

    fn fat_extents_enabled(&self) -> bool {
        (**self).fat_extents_enabled()
    }

    fn update_fat_extent_bytes(&mut self, prev_bytes: usize, next_bytes: usize) {
        (**self).update_fat_extent_bytes(prev_bytes, next_bytes);
    }

    fn cache_generation(&self) -> u64 {
        (**self).cache_generation()
    }
}

#[cfg(test)]
mod tests;
