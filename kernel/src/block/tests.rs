use super::{
    ArcBlockDevice, BLOCK_SIZE, BlockCache, BlockCacheStats, BlockDevice, BlockError,
    CacheConfigError, CachePolicy, ControllerStats, CountingBlockDevice, MAX_CACHE_BLOCKS,
    MemoryDisk, MutexBlockDevice, PartitionBlockDevice, ReadHint, SharedBlockDevice,
    SparseBlockDevice, TWOQ_GHOST_ENTRIES,
    cache::{SlotMeta, test_hooks::slab_bytes},
    fail_slab_allocation, probe_mbr_partition,
};
use alloc::sync::Arc;

#[test]
fn preserves_existing_data_and_byte_order() {
    let original: [u8; BLOCK_SIZE] = core::array::from_fn(|i| (i ^ (i >> 8)) as u8);
    let replacement: [u8; BLOCK_SIZE] = core::array::from_fn(|i| (i.wrapping_mul(17) >> 1) as u8);
    let mut storage = original;
    let mut disk = MemoryDisk::new(&mut storage).unwrap();
    let mut buffer = [0; BLOCK_SIZE];
    disk.read_block(0, &mut buffer).unwrap();
    assert_eq!(buffer, original);
    disk.write_block(0, &replacement).unwrap();
    disk.read_block(0, &mut buffer).unwrap();
    assert_eq!(buffer, replacement);
}

#[test]
fn writes_first_and_last_blocks_without_changing_neighbors() {
    let mut storage = [0x33; BLOCK_SIZE * 3];
    let mut disk = MemoryDisk::new(&mut storage).unwrap();
    let device: &mut dyn BlockDevice = &mut disk;
    assert_eq!(device.block_count(), 3);
    device.write_block(0, &[0x11; BLOCK_SIZE]).unwrap();
    device.write_block(2, &[0x22; BLOCK_SIZE]).unwrap();
    let mut buffer = [0; BLOCK_SIZE];
    for (block, expected) in [(0, 0x11), (1, 0x33), (2, 0x22)] {
        device.read_block(block, &mut buffer).unwrap();
        assert_eq!(buffer, [expected; BLOCK_SIZE]);
    }
}

#[test]
fn rejects_out_of_bounds_and_huge_indices_without_changes() {
    let mut storage = [0x33; BLOCK_SIZE * 2];
    {
        let mut disk = MemoryDisk::new(&mut storage).unwrap();
        for block in [2, u64::MAX] {
            let mut buffer = [0x77; BLOCK_SIZE];
            assert_eq!(
                disk.read_block(block, &mut buffer),
                Err(BlockError::OutOfBounds)
            );
            assert_eq!(buffer, [0x77; BLOCK_SIZE]);
            assert_eq!(
                disk.write_block(block, &[0x99; BLOCK_SIZE]),
                Err(BlockError::OutOfBounds)
            );
        }
    }
    assert_eq!(storage, [0x33; BLOCK_SIZE * 2]);
}

#[test]
fn rejects_short_long_and_empty_buffers_without_changes() {
    let mut storage = [0x33; BLOCK_SIZE];
    {
        let mut disk = MemoryDisk::new(&mut storage).unwrap();
        for length in [0, BLOCK_SIZE - 1, BLOCK_SIZE + 1] {
            let mut buffer = [0x77; BLOCK_SIZE + 1];
            assert_eq!(
                disk.read_block(0, &mut buffer[..length]),
                Err(BlockError::InvalidBufferLength)
            );
            assert_eq!(buffer, [0x77; BLOCK_SIZE + 1]);
            assert_eq!(
                disk.write_block(0, &buffer[..length]),
                Err(BlockError::InvalidBufferLength)
            );
        }
        assert_eq!(
            disk.write_block(u64::MAX, &[]),
            Err(BlockError::InvalidBufferLength)
        );
    }
    assert_eq!(storage, [0x33; BLOCK_SIZE]);
}

#[test]
fn rejects_unaligned_capacity_without_modifying_storage() {
    for length in [1, BLOCK_SIZE - 1, BLOCK_SIZE + 1] {
        let mut storage = [0x33; BLOCK_SIZE + 1];
        assert!(matches!(
            MemoryDisk::new(&mut storage[..length]),
            Err(BlockError::InvalidCapacity)
        ));
        assert_eq!(storage, [0x33; BLOCK_SIZE + 1]);
    }
}

#[test]
fn empty_disk_has_no_valid_blocks() {
    let mut storage = [];
    let mut disk = MemoryDisk::new(&mut storage).unwrap();
    assert_eq!(disk.block_count(), 0);
    let mut buffer = [0x77; BLOCK_SIZE];
    assert_eq!(
        disk.read_block(0, &mut buffer),
        Err(BlockError::OutOfBounds)
    );
    assert_eq!(buffer, [0x77; BLOCK_SIZE]);
    assert_eq!(disk.write_block(0, &buffer), Err(BlockError::OutOfBounds));
    assert_eq!(disk.flush(), Ok(()));
}

#[test]
fn memory_flush_preserves_data_and_releasing_disk_returns_storage() {
    let mut storage = [0x33; BLOCK_SIZE];
    {
        let mut disk = MemoryDisk::new(&mut storage).unwrap();
        disk.write_block(0, &[0x55; BLOCK_SIZE]).unwrap();
        disk.flush().unwrap();
        let mut buffer = [0; BLOCK_SIZE];
        disk.read_block(0, &mut buffer).unwrap();
        assert_eq!(buffer, [0x55; BLOCK_SIZE]);
    }
    assert_eq!(storage, [0x55; BLOCK_SIZE]);
}

/// 仅提供读写，刻意不覆盖默认 flush。
struct NoSyncDisk<'a>(MemoryDisk<'a>);

impl BlockDevice for NoSyncDisk<'_> {
    fn block_count(&self) -> u64 {
        self.0.block_count()
    }
    fn read_block(&mut self, block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        self.0.read_block(block, buffer)
    }
    fn write_block(&mut self, block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        self.0.write_block(block, buffer)
    }
}

#[test]
fn unsupported_sync_reaches_caller() {
    let mut storage = [0; BLOCK_SIZE];
    let mut disk = NoSyncDisk(MemoryDisk::new(&mut storage).unwrap());
    let device: &mut dyn BlockDevice = &mut disk;
    device.write_block(0, &[0x55; BLOCK_SIZE]).unwrap();
    assert_eq!(device.flush(), Err(BlockError::Unsupported));
}

/// 故障只用于验证接口调用者能观察到错误，不模拟真实硬件持久化。
struct FaultDisk<'a> {
    inner: MemoryDisk<'a>,
    fail_read: bool,
    fail_write: bool,
    fail_sync: bool,
}

impl BlockDevice for FaultDisk<'_> {
    fn block_count(&self) -> u64 {
        self.inner.block_count()
    }
    fn read_block(&mut self, block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        if self.fail_read {
            return Err(BlockError::Io);
        }
        self.inner.read_block(block, buffer)
    }
    fn write_block(&mut self, block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        if self.fail_write {
            return Err(BlockError::Io);
        }
        self.inner.write_block(block, buffer)
    }
    fn flush(&mut self) -> Result<(), BlockError> {
        if self.fail_sync {
            return Err(BlockError::Io);
        }
        self.inner.flush()
    }
}

#[test]
fn read_and_write_failures_reach_caller() {
    let mut storage = [0x33; BLOCK_SIZE];
    let mut disk = FaultDisk {
        inner: MemoryDisk::new(&mut storage).unwrap(),
        fail_read: true,
        fail_write: true,
        fail_sync: false,
    };
    let device: &mut dyn BlockDevice = &mut disk;
    let mut buffer = [0x77; BLOCK_SIZE];
    assert_eq!(device.read_block(0, &mut buffer), Err(BlockError::Io));
    assert_eq!(buffer, [0x77; BLOCK_SIZE]);
    assert_eq!(
        device.write_block(0, &[0x55; BLOCK_SIZE]),
        Err(BlockError::Io)
    );
    disk.fail_read = false;
    disk.read_block(0, &mut buffer).unwrap();
    assert_eq!(buffer, [0x33; BLOCK_SIZE]);
}

#[test]
fn failed_sync_reaches_caller_and_can_be_retried() {
    let mut storage = [0; BLOCK_SIZE];
    let mut disk = FaultDisk {
        inner: MemoryDisk::new(&mut storage).unwrap(),
        fail_read: false,
        fail_write: false,
        fail_sync: true,
    };
    let device: &mut dyn BlockDevice = &mut disk;
    device.write_block(0, &[0x55; BLOCK_SIZE]).unwrap();
    assert_eq!(device.flush(), Err(BlockError::Io));
    disk.fail_sync = false;
    let device: &mut dyn BlockDevice = &mut disk;
    device.flush().unwrap();
    let mut buffer = [0; BLOCK_SIZE];
    device.read_block(0, &mut buffer).unwrap();
    assert_eq!(buffer, [0x55; BLOCK_SIZE]);
}

#[test]
fn sparse_and_partition_block_devices_enforce_bounds_and_sharing() {
    let mut sparse = SparseBlockDevice::new(64, 2);
    let mut sector = [0u8; BLOCK_SIZE];
    sector[0] = 0xAA;
    sparse.write_block(10, &sector).unwrap();
    sparse.write_block(20, &[0xBB; BLOCK_SIZE]).unwrap();
    assert_eq!(sparse.resident_blocks(), 2);
    assert_eq!(
        sparse.write_block(30, &[0xCC; BLOCK_SIZE]),
        Err(BlockError::Io)
    );
    // 写全零块会回收驻留槽位，允许写入新块 30；再释放块 20 以腾出 MBR 槽位。
    sparse.write_block(10, &[0u8; BLOCK_SIZE]).unwrap();
    assert_eq!(sparse.resident_blocks(), 1);
    sparse.write_block(30, &[0xCC; BLOCK_SIZE]).unwrap();
    sparse.write_block(20, &[0u8; BLOCK_SIZE]).unwrap();

    // 构造 MBR 第 2 分区（下标 1）：LBA 10..20。
    let mut mbr = [0u8; BLOCK_SIZE];
    mbr[510..512].copy_from_slice(&[0x55, 0xAA]);
    let entry = 446 + 16;
    mbr[entry + 4] = 0x0c; // FAT32 LBA
    mbr[entry + 8..entry + 12].copy_from_slice(&10u32.to_le_bytes());
    mbr[entry + 12..entry + 16].copy_from_slice(&10u32.to_le_bytes());
    sparse.write_block(0, &mbr).unwrap();

    let shared: Arc<dyn SharedBlockDevice> = Arc::new(MutexBlockDevice::new(sparse, false));
    assert!(probe_mbr_partition(&shared, 0).unwrap().is_none());
    let part = probe_mbr_partition(&shared, 1).unwrap().unwrap();
    assert_eq!(part.block_count(), 10);
    let mut adapter = ArcBlockDevice(part.clone());
    let mut buf = [0u8; BLOCK_SIZE];
    adapter.read_block(9, &mut buf).unwrap();
    assert_eq!(buf, [0u8; BLOCK_SIZE]);
    assert_eq!(
        adapter.read_block(10, &mut buf),
        Err(BlockError::OutOfBounds)
    );
    assert!(PartitionBlockDevice::new(shared, 60, 10).is_err());

    // 单分区 MBR（仅第 1 分区 part_index=0 有效）应返回 None on 1、Some on 0。
    let mut single_mbr = [0u8; BLOCK_SIZE];
    single_mbr[510..512].copy_from_slice(&[0x55, 0xAA]);
    single_mbr[446 + 4] = 0x0c;
    single_mbr[446 + 8..446 + 12].copy_from_slice(&4u32.to_le_bytes());
    single_mbr[446 + 12..446 + 16].copy_from_slice(&12u32.to_le_bytes());
    let mut single_disk = SparseBlockDevice::new(32, 4);
    single_disk.write_block(0, &single_mbr).unwrap();
    let single_shared: Arc<dyn SharedBlockDevice> =
        Arc::new(MutexBlockDevice::new(single_disk, false));
    assert!(probe_mbr_partition(&single_shared, 1).unwrap().is_none());
    assert_eq!(
        probe_mbr_partition(&single_shared, 0)
            .unwrap()
            .unwrap()
            .block_count(),
        12
    );
}

#[test]
fn block_cache_b0_and_b1_preserve_hal001_error_priority_and_zero_stats_on_invalid_args() {
    for capacity in [0, 2] {
        let mut cache = BlockCache::new(
            CountingBlockDevice::new(SparseBlockDevice::new(2, 2)),
            capacity,
        )
        .unwrap();
        let before = cache.telemetry();
        let mut buf = [0x77; BLOCK_SIZE + 1];
        for len in [0, BLOCK_SIZE - 1, BLOCK_SIZE + 1] {
            for block in [0, u64::MAX] {
                assert_eq!(
                    cache.read_block(block, &mut buf[..len]),
                    Err(BlockError::InvalidBufferLength)
                );
                assert_eq!(
                    cache.write_block(block, &buf[..len]),
                    Err(BlockError::InvalidBufferLength)
                );
            }
        }
        assert_eq!(
            cache.read_block(2, &mut buf[..BLOCK_SIZE]),
            Err(BlockError::OutOfBounds)
        );
        assert_eq!(
            cache.write_block(2, &buf[..BLOCK_SIZE]),
            Err(BlockError::OutOfBounds)
        );
        assert_eq!(buf, [0x77; BLOCK_SIZE + 1]);
        assert_eq!(cache.telemetry(), before);
        assert_eq!(cache.controller_stats(), Some(ControllerStats::default()));
    }

    assert!(matches!(
        BlockCache::new(SparseBlockDevice::new(1, 1), MAX_CACHE_BLOCKS + 1),
        Err(CacheConfigError::InvalidCapacity)
    ));
}

#[test]
fn block_cache_lru_eviction_hit_miss_and_memory_budget_invariants() {
    for capacity in [0, 2, 3] {
        let mut disk = SparseBlockDevice::new(4, 4);
        for block in 0..4 {
            disk.write_block(block, &[block as u8; BLOCK_SIZE]).unwrap();
        }
        let mut cache = BlockCache::new(CountingBlockDevice::new(disk), capacity).unwrap();
        let mut buf = [0xff; BLOCK_SIZE];
        for block in [0, 1, 0, 2, 0, 1] {
            cache.read_block(block, &mut buf).unwrap();
            assert_eq!(buf, [block as u8; BLOCK_SIZE]);
        }
        let telemetry = cache.telemetry();
        let stats = telemetry.cache;
        let ctrl = telemetry.controller.unwrap();
        let (hits, evictions, buckets) = match capacity {
            0 => (0, 0, 0),
            2 => (2, 2, 4),
            3 => (3, 0, 8),
            _ => unreachable!(),
        };
        assert_eq!(stats.enabled, capacity > 0);
        assert_eq!(stats.resident_blocks, capacity);
        assert_eq!(stats.read_hits, hits);
        assert_eq!(stats.evictions, evictions);
        assert_eq!(stats.read_requests, 6);
        assert_eq!(stats.read_requests, stats.read_hits + stats.read_misses);
        assert_eq!(ctrl.read_submissions, stats.read_misses);
        assert_eq!(ctrl.read_bytes, stats.read_misses * BLOCK_SIZE as u64);
        assert_eq!(stats.data_budget_bytes, capacity * BLOCK_SIZE);
        assert_eq!(stats.resident_data_bytes, capacity * BLOCK_SIZE);
        assert_eq!(
            stats.metadata_bytes,
            capacity * core::mem::size_of::<super::cache::SlotMeta>()
                + buckets * core::mem::size_of::<u32>()
        );
        assert_eq!(
            stats.total_cache_bytes,
            stats.data_budget_bytes + stats.metadata_bytes
        );
        assert_eq!(
            telemetry.total_software_budget_bytes,
            stats.total_cache_bytes
        );
    }
}

#[test]
fn block_cache_twoq_ghost_promotion_and_slru_noreuse_scan_resistance() {
    let mut disk = SparseBlockDevice::new(32, 32);
    for b in 0..32u64 {
        disk.write_block(b, &[b as u8; BLOCK_SIZE]).unwrap();
    }

    // 1. 2Q charges ghost ring budget and promotes re-referenced evicted blocks.
    let mut twoq = BlockCache::new(CountingBlockDevice::new(disk), 8).unwrap();
    twoq.configure_policy(CachePolicy::TwoQ).unwrap();
    let stats = twoq.cache_stats();
    assert_eq!(stats.policy, CachePolicy::TwoQ);
    assert_eq!(
        stats.ghost_bytes,
        TWOQ_GHOST_ENTRIES * core::mem::size_of::<u64>()
    );
    let mut buf = [0u8; BLOCK_SIZE];
    // Fill 0..8, then evict 0 by reading 8 (0 enters ghost ring), then re-read 0.
    for b in 0..=8 {
        twoq.read_block(b, &mut buf).unwrap();
    }
    twoq.read_block(0, &mut buf).unwrap();
    assert!(twoq.cache_stats().protected_blocks >= 1);

    // 2. SLRU + ReadHint::NoReuse keeps hot protected blocks safe during cold scan.
    let mut disk2 = SparseBlockDevice::new(32, 32);
    for b in 0..32u64 {
        disk2.write_block(b, &[b as u8; BLOCK_SIZE]).unwrap();
    }
    let mut slru = BlockCache::new(CountingBlockDevice::new(disk2), 8).unwrap();
    slru.configure_policy(CachePolicy::Slru).unwrap();
    assert_eq!(slru.cache_stats().ghost_bytes, 0);
    // Warm blocks 0..4 twice so they enter Protected (cap = 8 * 3 / 4 = 6).
    for _ in 0..2 {
        for b in 0..4 {
            slru.read_block_hinted(b, &mut buf, ReadHint::Normal)
                .unwrap();
        }
    }
    assert_eq!(slru.cache_stats().protected_blocks, 4);
    // Scan 16 cold blocks with NoReuse.
    for b in 10..26 {
        slru.read_block_hinted(b, &mut buf, ReadHint::NoReuse)
            .unwrap();
    }
    let before_recheck = slru.cache_stats().read_hits;
    for b in 0..4 {
        slru.read_block_hinted(b, &mut buf, ReadHint::Normal)
            .unwrap();
    }
    assert_eq!(slru.cache_stats().read_hits - before_recheck, 4);
}

#[test]
fn block_cache_write_through_coherence_and_write_failure_invalidation() {
    struct PartialWriteDisk<'a>(FaultDisk<'a>);
    impl BlockDevice for PartialWriteDisk<'_> {
        fn block_count(&self) -> u64 {
            self.0.block_count()
        }

        fn read_block(&mut self, block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
            if self.0.fail_read {
                buffer[0] = 0xff;
            }
            self.0.read_block(block, buffer)
        }

        fn write_block(&mut self, block: u64, buffer: &[u8]) -> Result<(), BlockError> {
            if self.0.fail_write {
                let mut partial = [0; BLOCK_SIZE];
                self.0.inner.read_block(block, &mut partial)?;
                partial[0] = buffer[0];
                self.0.inner.write_block(block, &partial)?;
            }
            self.0.write_block(block, buffer)
        }

        fn flush(&mut self) -> Result<(), BlockError> {
            self.0.flush()
        }
    }

    let mut storage = [0; BLOCK_SIZE * 3];
    let fault = PartialWriteDisk(FaultDisk {
        inner: MemoryDisk::new(&mut storage).unwrap(),
        fail_read: false,
        fail_write: false,
        fail_sync: false,
    });
    let mut cache = BlockCache::new(CountingBlockDevice::new(fault), 2).unwrap();
    cache.write_block(0, &[0x11; BLOCK_SIZE]).unwrap();
    cache.write_block(1, &[0x33; BLOCK_SIZE]).unwrap();
    let mut buf = [0; BLOCK_SIZE];
    cache
        .inner_mut()
        .inner_mut()
        .0
        .inner
        .read_block(0, &mut buf)
        .unwrap();
    assert_eq!(buf, [0x11; BLOCK_SIZE]);

    cache.inner_mut().inner_mut().0.fail_read = true;
    assert_eq!(cache.read_block(2, &mut buf), Err(BlockError::Io));
    assert_eq!(cache.cache_stats().resident_blocks, 2);
    assert_eq!(cache.cache_stats().evictions, 0);
    cache.read_block(0, &mut buf).unwrap();
    assert_eq!(buf, [0x11; BLOCK_SIZE]);
    cache.read_block(1, &mut buf).unwrap();
    assert_eq!(buf, [0x33; BLOCK_SIZE]);
    cache.inner_mut().inner_mut().0.fail_read = false;
    cache.read_block(2, &mut buf).unwrap();
    assert_eq!(buf, [0; BLOCK_SIZE]);
    assert_eq!(cache.cache_stats().evictions, 1);

    cache.read_block(0, &mut buf).unwrap();
    cache.inner_mut().inner_mut().0.fail_write = true;
    assert_eq!(
        cache.write_block(0, &[0x22; BLOCK_SIZE]),
        Err(BlockError::Io)
    );
    assert_eq!(cache.cache_stats().invalidations, 1);
    assert_eq!(cache.cache_stats().resident_blocks, 1);
    cache.inner_mut().inner_mut().0.fail_write = false;
    cache.read_block(0, &mut buf).unwrap();
    assert_eq!(buf[0], 0x22);
    assert_eq!(buf[1..], [0x11; BLOCK_SIZE - 1]);
    cache.write_block(0, &[0x44; BLOCK_SIZE]).unwrap();
    cache.read_block(0, &mut buf).unwrap();
    assert_eq!(buf, [0x44; BLOCK_SIZE]);

    cache.inner_mut().inner_mut().0.fail_sync = true;
    assert_eq!(cache.flush(), Err(BlockError::Io));
    cache.inner_mut().inner_mut().0.fail_sync = false;
    cache.flush().unwrap();
    let controller = cache.controller_stats().unwrap();
    assert_eq!(controller.failures, 3);
    assert_eq!(controller.flush_submissions, 2);
    assert_eq!(controller.write_submissions, 4);
    assert_eq!(controller.write_bytes, 3 * BLOCK_SIZE as u64);
    assert_eq!(cache.cache_stats().write_hits, 2);

    let mut storage = [0; BLOCK_SIZE];
    let no_sync = NoSyncDisk(MemoryDisk::new(&mut storage).unwrap());
    let mut cache = BlockCache::new(CountingBlockDevice::new(no_sync), 0).unwrap();
    assert_eq!(cache.flush(), Err(BlockError::Unsupported));
    assert_eq!(cache.cache_stats().flush_requests, 1);
    assert_eq!(cache.controller_stats(), Some(ControllerStats::default()));
}

#[test]
fn block_cache_reconfigure_and_reset_telemetry_cold_vs_warm() {
    let mut cache =
        BlockCache::new(CountingBlockDevice::new(SparseBlockDevice::new(4, 4)), 2).unwrap();
    let mut buf = [0; BLOCK_SIZE];
    cache.read_block(0, &mut buf).unwrap();
    cache.read_block(0, &mut buf).unwrap();
    let before = cache.telemetry();
    assert_eq!(before.cache.capacity_blocks, 2);
    assert_eq!(before.cache.resident_blocks, 1);
    assert_eq!(before.cache.read_hits, 1);
    assert_eq!(
        cache.reconfigure(MAX_CACHE_BLOCKS + 1),
        Err(CacheConfigError::InvalidCapacity)
    );
    assert_eq!(cache.telemetry(), before);
    cache.read_block(0, &mut buf).unwrap();
    assert_eq!(cache.cache_stats().read_hits, before.cache.read_hits + 1);
    cache.reset_telemetry(false);
    assert_eq!(cache.cache_stats().resident_blocks, 1);
    cache.read_block(0, &mut buf).unwrap();
    assert_eq!(cache.cache_stats().read_hits, 1);
    assert_eq!(cache.controller_stats(), Some(ControllerStats::default()));
    cache.reset_telemetry(true);
    assert_eq!(cache.cache_stats().resident_blocks, 0);
    cache.read_block(0, &mut buf).unwrap();
    assert_eq!(cache.cache_stats().read_misses, 1);
    assert_eq!(cache.controller_stats().unwrap().read_submissions, 1);
    cache.reconfigure(2).unwrap();
    assert_eq!(cache.cache_stats().resident_blocks, 0);
    assert_eq!(cache.cache_stats().read_requests, 0);
    assert_eq!(cache.controller_stats(), Some(ControllerStats::default()));
    cache.reconfigure(0).unwrap();
    assert_eq!(cache.cache_stats(), BlockCacheStats::default());
    cache.read_block(0, &mut buf).unwrap();
    cache.read_block(0, &mut buf).unwrap();
    assert_eq!(cache.cache_stats().read_misses, 2);
    cache.reconfigure(4).unwrap();
    cache.read_block(0, &mut buf).unwrap();
    assert_eq!(cache.cache_stats().resident_blocks, 1);
    assert_eq!(cache.cache_stats().read_misses, 1);
}

#[test]
fn block_cache_reconfigure_keeps_peak_slab_bytes_within_one_large_cache() {
    let expected_bytes = |capacity: usize| {
        capacity * (BLOCK_SIZE + size_of::<SlotMeta>())
            + (capacity * 2).next_power_of_two() * size_of::<u32>()
    };
    let mut cache = BlockCache::new(SparseBlockDevice::new(1, 1), 16_384).unwrap();
    assert_eq!(slab_bytes().0, expected_bytes(16_384));
    for capacity in [16_383, 8_193, 16_384] {
        cache.reconfigure(capacity).unwrap();
        assert_eq!(cache.cache_stats().capacity_blocks, capacity);
        assert_eq!(slab_bytes().0, expected_bytes(capacity));
    }
    drop(cache);
    let (live, peak) = slab_bytes();
    assert_eq!(live, 0);
    assert_eq!(peak, expected_bytes(16_384));
    assert!(peak < 2 * expected_bytes(8_193));
}

#[test]
fn block_cache_reconfigure_oom_releases_each_partial_allocation_and_bypasses() {
    for slab in 1..=3 {
        let mut cache =
            BlockCache::new(CountingBlockDevice::new(SparseBlockDevice::new(1, 1)), 2).unwrap();
        let mut buf = [0; BLOCK_SIZE];
        cache.read_block(0, &mut buf).unwrap();
        assert_eq!(cache.cache_stats().resident_blocks, 1);

        fail_slab_allocation(slab);
        assert_eq!(cache.reconfigure(4), Err(CacheConfigError::NoMemory));
        assert_eq!(slab_bytes().0, 0);
        assert_eq!(cache.cache_stats(), BlockCacheStats::default());
        assert_eq!(cache.controller_stats(), Some(ControllerStats::default()));

        cache.read_block(0, &mut buf).unwrap();
        assert_eq!(buf, [0; BLOCK_SIZE]);
        cache.write_block(0, &[0x55; BLOCK_SIZE]).unwrap();
        cache.flush().unwrap();
        cache.read_block(0, &mut buf).unwrap();
        assert_eq!(buf, [0x55; BLOCK_SIZE]);
        assert_eq!(cache.cache_stats().resident_blocks, 0);
        let controller = cache.controller_stats().unwrap();
        assert_eq!(controller.read_submissions, 2);
        assert_eq!(controller.write_submissions, 1);
        assert_eq!(controller.flush_submissions, 1);

        cache.reconfigure(4).unwrap();
        cache.read_block(0, &mut buf).unwrap();
        assert_eq!(cache.cache_stats().resident_blocks, 1);
    }
}

#[test]
fn fat32_over_block_cache_reduces_submissions_and_exhibits_cyclic_thrashing_below_fat_chain() {
    use crate::fs::Fat32Fs;

    const FAT_CHAIN_SECTORS: usize = 4;
    const REQUESTS: usize = 16;
    // The formatted volume uses one sector per cluster. Clusters 3..=402
    // span four FAT sectors (128 entries each). Every pread walks the chain.
    let payload: alloc::vec::Vec<_> = (0..400 * BLOCK_SIZE)
        .map(|i| (i ^ (i >> 9)) as u8)
        .collect();
    let disk = SparseBlockDevice::new(67_072, 1_024);
    let mut cache =
        Fat32Fs::format(BlockCache::new(CountingBlockDevice::new(disk), 0).unwrap()).unwrap();
    {
        let mut fs = Fat32Fs::mount(&mut cache).unwrap();
        let file = fs
            .create_file(fs.root_inode(), "corpus.bin", 0o644)
            .unwrap();
        assert_eq!(fs.write_at(file.ino, 0, &payload).unwrap(), payload.len());
        fs.sync().unwrap();
    }

    let mut run = |capacity, requests| {
        cache.reconfigure(capacity).unwrap();
        {
            let mut fs = Fat32Fs::mount_readonly(&mut cache).unwrap();
            let file = fs.lookup(fs.root_inode(), "corpus.bin").unwrap().unwrap();
            assert_eq!(file.size, payload.len() as u64);
            let offset = 389 * BLOCK_SIZE;
            let mut buf = [0; BLOCK_SIZE];
            for _ in 0..requests {
                assert_eq!(
                    fs.read_at(file.ino, offset as u64, &mut buf).unwrap(),
                    BLOCK_SIZE
                );
                assert_eq!(buf, payload[offset..offset + BLOCK_SIZE]);
            }
        }
        let telemetry = cache.telemetry();
        (
            telemetry.cache.read_hits,
            telemetry.controller.unwrap().read_submissions,
        )
    };
    let mut measure = |capacity| {
        // Exclude mount, lookup, and the first request so the baseline
        // measures the repeating FAT and data sector sequence.
        let setup = run(capacity, 1);
        let total = run(capacity, REQUESTS + 1);
        (total.0 - setup.0, total.1 - setup.1)
    };
    let bypass = measure(0);
    assert_eq!(bypass, (0, ((FAT_CHAIN_SECTORS + 1) * REQUESTS) as u64));
    for capacity in 1..FAT_CHAIN_SECTORS {
        assert_eq!(measure(capacity), bypass);
    }
    let large = measure(FAT_CHAIN_SECTORS + 1);
    assert!(large.0 > 0);
    assert!(large.1 <= (FAT_CHAIN_SECTORS + 1) as u64);
    assert!(large.1 * 10 < bypass.1);
}

fn gpt_disk(entries: &[(usize, u64, u64)]) -> Arc<dyn SharedBlockDevice> {
    gpt_disk_with_layout(entries, 999, 5, 950)
}

fn gpt_disk_with_layout(
    entries: &[(usize, u64, u64)],
    alt: u32,
    first: u8,
    last: u64,
) -> Arc<dyn SharedBlockDevice> {
    use super::sparse::crc32;
    let d: Arc<dyn SharedBlockDevice> = Arc::new(MutexBlockDevice::new(
        SparseBlockDevice::new(u64::from(alt) + 1, 8),
        false,
    ));
    let mut m = [0; 512];
    m[510..].copy_from_slice(&[85, 170]);
    m[450] = 0xee;
    m[454] = 1;
    m[458..462].copy_from_slice(&alt.to_le_bytes());
    d.write_block(0, &m).unwrap();
    let mut t = [0; 1024];
    for &(number, a, b) in entries {
        let e = &mut t[(number - 1) * 136..];
        e[0] = 1;
        e[32..40].copy_from_slice(&a.to_le_bytes());
        e[40..48].copy_from_slice(&b.to_le_bytes());
    }
    let mut h = [0; 512];
    h[..8].copy_from_slice(b"EFI PART");
    h[12] = 92;
    h[24] = 1;
    h[32..40].copy_from_slice(&u64::from(alt).to_le_bytes());
    h[40] = first;
    h[48..56].copy_from_slice(&last.to_le_bytes());
    h[72] = 2;
    h[80] = 7;
    h[84] = 136;
    h[88..92].copy_from_slice(&crc32(&t[..952]).to_le_bytes());
    let crc = crc32(&h[..92]);
    h[16..20].copy_from_slice(&crc.to_le_bytes());
    d.write_block(1, &h).unwrap();
    d.write_block(2, &t[..512]).unwrap();
    d.write_block(3, &t[512..]).unwrap();
    d
}

#[test]
fn gpt_backup_region_overlap_keeps_partitions_read_only() {
    use super::{probe_partition_table, sd_card_nodes, sparse::crc32};

    // Seven 136-byte entries reserve sectors 253 and 254 before the backup header.
    for last in [255, 253, 252] {
        let raw = gpt_disk_with_layout(&[(5, 220, last)], 255, 34, last);
        let mut backup = [0; BLOCK_SIZE];
        raw.read_block(1, &mut backup).unwrap();
        backup[24..32].copy_from_slice(&255u64.to_le_bytes());
        backup[32..40].copy_from_slice(&1u64.to_le_bytes());
        backup[72..80].copy_from_slice(&253u64.to_le_bytes());
        let seal = |h: &mut [u8; BLOCK_SIZE]| {
            h[16..20].fill(0);
            let crc = crc32(&h[..92]);
            h[16..20].copy_from_slice(&crc.to_le_bytes());
        };
        seal(&mut backup);
        raw.write_block(255, &backup).unwrap();

        let writable = last == 252;
        let table = probe_partition_table(&raw).unwrap();
        assert_eq!(table.partitions.len(), 1);
        assert_eq!(table.allow_write, writable);
        let (nodes, allowed) = sd_card_nodes(&raw, 0, Some(5)).unwrap();
        assert_eq!(allowed, writable);
        let (name, p5) = &nodes[1];
        assert_eq!(name, "mmcblk0p5");
        assert_eq!(p5.read_only(), !writable);
        assert_eq!(
            p5.write_block(last - 220, &[0xaa; BLOCK_SIZE]),
            if writable {
                Ok(())
            } else {
                Err(BlockError::Io)
            }
        );
        let mut actual = [0; BLOCK_SIZE];
        raw.read_block(255, &mut actual).unwrap();
        assert_eq!(actual, backup);

        if writable {
            backup[16] ^= 1;
            raw.write_block(255, &backup).unwrap();
            assert!(!probe_partition_table(&raw).unwrap().allow_write);
            backup[72..80].copy_from_slice(&last.to_le_bytes());
            seal(&mut backup);
            raw.write_block(255, &backup).unwrap();
            assert!(!probe_partition_table(&raw).unwrap().allow_write);
        }
    }
}

#[test]
fn gpt_slots_bounds_and_checksums() {
    use super::{probe_partitions, sparse::crc32};
    assert_eq!(crc32(b"123456789"), 0xcbf43926);
    let d = gpt_disk(&[
        (3, 10, 20),
        (4, 20, 25),
        (5, 30, 39),
        (6, 40, 999),
        (7, 4, 8),
    ]);
    let parts = probe_partitions(&d).unwrap();
    assert_eq!(parts.len(), 1);
    assert_eq!((parts[0].0.number, parts[0].1.block_count()), (5, 10));
    let mut h = [0; 512];
    let mut t = [0; 512];
    d.read_block(1, &mut h).unwrap();
    d.read_block(3, &mut t).unwrap();
    h[20] ^= 1;
    d.write_block(1, &h).unwrap();
    assert!(probe_partitions(&d).unwrap().is_empty());
    assert!(!super::probe_partition_table(&d).unwrap().allow_write);
    h[20] ^= 1;
    d.write_block(1, &h).unwrap();
    t[0] ^= 1;
    d.write_block(3, &t).unwrap();
    assert!(probe_partitions(&d).unwrap().is_empty());
    assert!(!super::probe_partition_table(&d).unwrap().allow_write);
}
#[test]
fn mbr_slots_and_superfloppy() {
    let d: Arc<dyn SharedBlockDevice> =
        Arc::new(MutexBlockDevice::new(SparseBlockDevice::new(100, 1), false));
    let mut m = [0; 512];
    m[510..].copy_from_slice(&[85, 170]);
    for (e, (ty, a, n)) in
        m[446..510]
            .chunks_exact_mut(16)
            .zip([(5, 1, 9), (12, 10, 20), (12, 29, 20), (12, 99, 1)])
    {
        e[4] = ty;
        e[8] = a;
        e[12] = n;
    }
    d.write_block(0, &m).unwrap();
    let p = super::probe_partitions(&d).unwrap();
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].0.number, 4);
    // 扩展分区覆盖 p2，越界的 p3 覆盖 p4。
    m[446 + 12] = 10;
    m[446 + 2 * 16 + 8] = 98;
    d.write_block(0, &m).unwrap();
    let table = super::probe_partition_table(&d).unwrap();
    assert!(table.has_overlap && !table.allow_write && table.partitions.is_empty());
    m[82..90].copy_from_slice(b"FAT32   ");
    d.write_block(0, &m).unwrap();
    assert!(super::probe_partitions(&d).unwrap().is_empty());
}

#[test]
fn gpt_overlap_blocks_the_entire_chain_and_disables_writes() {
    let raw = gpt_disk(&[(3, 100, 199), (4, 190, 299), (5, 250, 349), (6, 400, 499)]);
    let table = super::probe_partition_table(&raw).unwrap();
    assert!(table.has_overlap && !table.allow_write);
    assert_eq!(table.partitions.len(), 1);
    assert_eq!(table.partitions[0].0.number, 6);
    for requested in [5, 6] {
        let (nodes, allowed) = super::sd_card_nodes(&raw, 0, Some(requested)).unwrap();
        assert!(!allowed);
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].0, "mmcblk0");
        assert_eq!(nodes[1].0, "mmcblk0p6");
        assert_eq!(
            nodes[1].1.write_block(0, &[1; BLOCK_SIZE]),
            Err(BlockError::Io)
        );
    }
    for other in [(6, 200, 299), (4, 190, 999), (4, 4, u64::MAX)] {
        let raw = gpt_disk(&[(5, 250, 349), other]);
        let table = super::probe_partition_table(&raw).unwrap();
        assert!(table.has_overlap && !table.allow_write && table.partitions.is_empty());
    }
    for invalid in [(4, 400, 999), (4, 300, 200)] {
        let raw = gpt_disk(&[(5, 250, 349), invalid]);
        let table = super::probe_partition_table(&raw).unwrap();
        assert!(!table.has_overlap && !table.allow_write);
        assert_eq!(table.partitions.len(), 1);
        assert!(
            super::sd_card_nodes(&raw, 0, Some(5)).unwrap().0[1]
                .1
                .read_only()
        );
    }
}

#[test]
fn clean_gpt_only_allows_explicit_first_card_data_partition() {
    let raw = gpt_disk(&[
        (1, 10, 19),
        (2, 20, 29),
        (3, 30, 39),
        (4, 40, 49),
        (5, 50, 59),
    ]);
    for (card, requested) in [(0, Some(5)), (1, Some(5)), (0, Some(4)), (0, None)] {
        let (nodes, allowed) = super::sd_card_nodes(&raw, card, requested).unwrap();
        assert!(allowed);
        assert_eq!(nodes.len(), 6);
        for (name, dev) in nodes {
            let writable = name == "mmcblk0p5" && requested == Some(5);
            assert_eq!(dev.read_only(), !writable);
            assert_eq!(
                dev.write_block(0, &[1; BLOCK_SIZE]),
                if writable {
                    Ok(())
                } else {
                    Err(BlockError::Io)
                }
            );
        }
    }
}

#[test]
fn root_slice_protects_parent_and_only_overlapping_children() {
    for root in ["vdb", "vda2"] {
        let disk: Arc<dyn SharedBlockDevice> =
            Arc::new(MutexBlockDevice::new(SparseBlockDevice::new(100, 5), false));
        let slice = |start, count| -> Arc<dyn SharedBlockDevice> {
            Arc::new(PartitionBlockDevice::new(disk.clone(), start, count).unwrap())
        };
        let mut blocks = [
            ("vdb", disk.clone()),
            ("vda2", slice(10, 40)),
            ("p5", slice(60, 30)),
            ("alias", slice(10, 40)),
        ];
        let (mounted, protected) = super::protect_root_device(&mut blocks, root).unwrap();
        assert!(!mounted.read_only());
        assert!(blocks[0].1.read_only() && blocks[1].1.read_only() && blocks[3].1.read_only());
        assert_eq!(blocks[2].1.read_only(), root == "vdb");
        if root == "vda2" {
            assert!(Arc::ptr_eq(&blocks[3].1, &protected));
            blocks[2].1.write_block(0, &[1; BLOCK_SIZE]).unwrap();
        }
    }
}

#[test]
fn block_cache_read_blocks_coalesces_contiguous_misses_and_serves_hits() {
    let mut raw = [0u8; 8 * BLOCK_SIZE];
    for (i, chunk) in raw.as_chunks_mut::<BLOCK_SIZE>().0.iter_mut().enumerate() {
        chunk.fill((i as u8) + 0x10);
    }
    let disk = CountingBlockDevice::new(MemoryDisk::new(&mut raw).unwrap());
    let mut cache = BlockCache::new(disk, 8).unwrap();

    // Preload block 3 into cache, then request blocks 1..5 (4 blocks):
    // misses [1,2] coalesce into 1 multi-block submission, block 3 hits cache, miss [4] is 1 submission.
    let mut one = [0u8; BLOCK_SIZE];
    cache.read_block(3, &mut one).unwrap();
    assert_eq!(one[0], 0x13);
    assert_eq!(cache.controller_stats().unwrap().read_submissions, 1);

    let mut four = [0u8; 4 * BLOCK_SIZE];
    cache.read_blocks(1, &mut four).unwrap();
    for i in 0..4 {
        assert!(
            four[i * BLOCK_SIZE..(i + 1) * BLOCK_SIZE]
                .iter()
                .all(|&b| b == (i as u8) + 0x11)
        );
    }
    let tel = cache.telemetry();
    assert_eq!(tel.cache.read_requests, 5);
    assert_eq!(tel.cache.read_hits, 1);
    assert_eq!(tel.cache.read_misses, 4);
    assert_eq!(tel.controller.unwrap().read_submissions, 3);
    assert_eq!(tel.controller.unwrap().read_bytes, 4 * BLOCK_SIZE as u64);

    // Multi-block write_blocks updates cache & coalesces into 1 controller write submission,
    // and read_blocks_hinted(NoReuse) serves cached blocks coherently without evicting hot blocks.
    let write_batch = [0x5au8; 2 * BLOCK_SIZE];
    cache.write_blocks(2, &write_batch).unwrap();
    assert_eq!(cache.controller_stats().unwrap().write_submissions, 1);
    let mut check_four = [0u8; 4 * BLOCK_SIZE];
    cache
        .read_blocks_hinted(1, &mut check_four, ReadHint::NoReuse)
        .unwrap();
    assert_eq!(check_four[0], 0x11);
    assert_eq!(check_four[BLOCK_SIZE], 0x5a);
    assert_eq!(check_four[2 * BLOCK_SIZE], 0x5a);
    assert_eq!(check_four[3 * BLOCK_SIZE], 0x14);
}
