//! QEMU VirtIO-MMIO 块设备驱动（基于 `virtio-drivers`），实现 `BlockDevice`。

use core::ptr::NonNull;
use core::sync::atomic::{Ordering, fence};

use virtio_drivers::device::blk::VirtIOBlk;
use virtio_drivers::transport::mmio::{MmioTransport, VirtIOHeader};
use virtio_drivers::transport::{DeviceType, Transport};
use virtio_drivers::{BufferDirection, Hal, PhysAddr as VirtioPhysAddr};

use crate::block::{BLOCK_SIZE, BlockDevice, BlockError};
use crate::mm::address::{KERNEL_MMIO_OFFSET, PhysAddr};
use crate::mm::frame::{alloc_raw_frames, dealloc_raw_frames};

/// 为 `virtio-drivers` 提供的 DMA 与 MMIO 适配层。
pub struct VirtIOHal;

unsafe impl Hal for VirtIOHal {
    fn dma_alloc(pages: usize, _direction: BufferDirection) -> (VirtioPhysAddr, NonNull<u8>) {
        let base_ppn = alloc_raw_frames(pages).expect("VirtIO DMA allocation failed");
        let pa = base_ppn.start_addr().0;
        // 恒等映射下物理地址即内核可读写虚拟地址。
        let vaddr = NonNull::new(pa as *mut u8).expect("VirtIO DMA address is null");
        (pa, vaddr)
    }

    unsafe fn dma_dealloc(paddr: VirtioPhysAddr, _vaddr: NonNull<u8>, pages: usize) -> i32 {
        dealloc_raw_frames(PhysAddr(paddr).floor(), pages);
        0
    }

    unsafe fn mmio_phys_to_virt(paddr: VirtioPhysAddr, _size: usize) -> NonNull<u8> {
        let va = paddr
            .checked_add(KERNEL_MMIO_OFFSET)
            .expect("MMIO virtual address overflow");
        NonNull::new(va as *mut u8).expect("MMIO virtual address is null")
    }

    unsafe fn share(buffer: NonNull<[u8]>, _direction: BufferDirection) -> VirtioPhysAddr {
        fence(Ordering::SeqCst);
        buffer.as_ptr() as *mut u8 as usize
    }

    unsafe fn unshare(_paddr: VirtioPhysAddr, _buffer: NonNull<[u8]>, _direction: BufferDirection) {
        fence(Ordering::SeqCst);
    }
}

/// 基于 VirtIO-MMIO 的同步块设备，实现统一 `BlockDevice` 接口。
pub struct VirtIOBlock {
    inner: VirtIOBlk<VirtIOHal, MmioTransport>,
    capacity: u64,
}

impl VirtIOBlock {
    /// 扫描 DTB 提供的 `virtio,mmio` 物理基址列表，探测并初始化首个 VirtIO 块设备。
    ///
    /// # Safety
    /// 调用者须保证内核页表已激活（`KERNEL_MMIO_OFFSET` 映射有效），
    /// 且 `mmio_phys_addrs` 来自可信 DTB、不存在同一设备的重复驱动实例。
    pub unsafe fn probe(mmio_phys_addrs: &[usize]) -> Option<Self> {
        for &paddr in mmio_phys_addrs {
            let vaddr = paddr.checked_add(KERNEL_MMIO_OFFSET)?;
            let header = NonNull::new(vaddr as *mut VirtIOHeader)?;
            // SAFETY: 地址来自 DTB `virtio,mmio` 节点，已映射在 KERNEL_MMIO_OFFSET。
            let Ok(transport) = (unsafe { MmioTransport::new(header) }) else {
                continue;
            };
            if transport.device_type() != DeviceType::Block {
                continue;
            }
            let Ok(blk) = VirtIOBlk::<VirtIOHal, MmioTransport>::new(transport) else {
                continue;
            };
            let capacity = blk.capacity();
            return Some(Self {
                inner: blk,
                capacity,
            });
        }
        None
    }
}

impl BlockDevice for VirtIOBlock {
    fn block_count(&self) -> u64 {
        self.capacity
    }

    fn read_block(&mut self, block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        if buffer.len() != BLOCK_SIZE {
            return Err(BlockError::InvalidBufferLength);
        }
        if block >= self.capacity {
            return Err(BlockError::OutOfBounds);
        }
        self.inner
            .read_blocks(block as usize, buffer)
            .map_err(|_| BlockError::Io)
    }

    fn write_block(&mut self, block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        if buffer.len() != BLOCK_SIZE {
            return Err(BlockError::InvalidBufferLength);
        }
        if block >= self.capacity {
            return Err(BlockError::OutOfBounds);
        }
        self.inner
            .write_blocks(block as usize, buffer)
            .map_err(|_| BlockError::Io)
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        self.inner.flush().map_err(|_| BlockError::Io)
    }
}
