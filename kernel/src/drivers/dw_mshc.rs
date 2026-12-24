// SPDX-License-Identifier: Apache-2.0
//! DW-MSHC 单卡、单块同步 PIO。只轮询原始事件，不开启 IRQ 或 DMA。
use crate::{
    block::{BLOCK_SIZE, BlockDevice, BlockError, ControllerStats},
    mm::HUGE_PAGE_1G,
    platform::SdioResource,
};

const CTRL: usize = 0;
const PWREN: usize = 4;
const CLKDIV: usize = 8;
const CLKSRC: usize = 0xc;
const CLKENA: usize = 0x10;
const TMOUT: usize = 0x14;
const CTYPE: usize = 0x18;
const BLKSIZ: usize = 0x1c;
const BYTCNT: usize = 0x20;
const INTMASK: usize = 0x24;
const CMDARG: usize = 0x28;
const CMD: usize = 0x2c;
const RESP: usize = 0x30;
const IRQ: usize = 0x44;
const STATUS: usize = 0x48;
const FIFOTH: usize = 0x4c;
const VERID: usize = 0x6c;
const HCON: usize = 0x70;
const BMOD: usize = 0x80;
const IDSTS: usize = 0x8c;
const IDINTEN: usize = 0x90;

const START: u32 = 1 << 31;
const USE_HOLD_REG: u32 = 1 << 29;
const UPDATE: u32 = 1 << 21;
const INIT: u32 = 1 << 15;
const STOP: u32 = 1 << 14;
const WAIT: u32 = 1 << 13;
const SEND_AUTO_STOP: u32 = 1 << 12;
const WRITE: u32 = 1 << 10;
const DATA: u32 = 1 << 9;
const CRC: u32 = 1 << 8;
const LONG: u32 = 1 << 7;
const RESPONSE: u32 = 1 << 6;
const DONE: u32 = 1 << 2;
const OVER: u32 = 1 << 3;
const ACD: u32 = 1 << 14;
const RTO: u32 = 1 << 8;
const MAX_MULTI_BLOCKS: usize = 128;
const CMD_ERRORS: u32 = (1 << 1) | (1 << 6) | (1 << 12);
const DATA_ERRORS: u32 = (1 << 7) | (7 << 9) | (1 << 13) | (1 << 15);
const BUSY: u32 = 1 << 9;
// R1: 地址、写保护、命令、介质、切换和鉴权错误。
const CARD_ERRORS: u32 = 0xfff9_a088;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Resource,
    Timeout,
    ResponseTimeout,
    NoCard,
    Protocol,
}
type Result<T> = core::result::Result<T, Error>;

pub trait MshcIo {
    fn read(&mut self, reg: usize) -> u32;
    fn write(&mut self, reg: usize, value: u32);
    fn pop(&mut self, reg: usize, width: usize) -> u64;
    fn push(&mut self, reg: usize, width: usize, value: u64);
}

pub struct DwMshc<I> {
    io: I,
    hz: u64,
    now: fn() -> u64,
    fifo: usize,
    width: usize,
    depth: usize,
    rca: u32,
    high_capacity: bool,
    blocks: u64,
    stats: ControllerStats,
}

fn validate(r: SdioResource, hz: u64) -> Result<()> {
    if hz == 0
        || r.base_pa == 0
        || !r.base_pa.is_multiple_of(8)
        || r.size < 4096
        || r.base_pa
            .checked_add(r.size)
            .is_none_or(|end| end > HUGE_PAGE_1G)
        || r.max_bus_hz == Some(0)
        || r.ciu_clock_hz == Some(0)
    {
        return Err(Error::Resource);
    }
    Ok(())
}
fn divider(r: SdioResource, identify: bool) -> u32 {
    let target = if identify {
        400_000
    } else {
        r.max_bus_hz.unwrap_or(25_000_000).min(25_000_000)
    };
    r.ciu_clock_hz
        .map(|v| {
            if v <= target {
                0
            } else {
                v.div_ceil(target).div_ceil(2).min(255)
            }
        })
        .unwrap_or(if identify { 250 } else { 4 })
}
// RESP0 是 CSD[31:0]，RESP3 是 CSD[127:96]，不再移除 CRC 字节。
fn capacity([_, mid, hi, top]: [u32; 4]) -> Result<u64> {
    match top >> 30 {
        1 => Ok((u64::from((mid >> 16) | ((hi & 63) << 16)) + 1) * 1024),
        0 => {
            let size = ((hi & 1023) << 2) | (mid >> 30);
            let mult = (mid >> 15) & 7;
            let len = (hi >> 16) & 15;
            if !(9..=11).contains(&len) {
                return Err(Error::Protocol);
            }
            Ok((u64::from(size) + 1) << (mult + 2 + len - 9))
        }
        _ => Err(Error::Protocol),
    }
}

impl<I: MshcIo> DwMshc<I> {
    fn expired(&self, start: u64, ms: u64) -> bool {
        (self.now)().wrapping_sub(start) >= self.hz.saturating_mul(ms).div_ceil(1000)
    }
    fn clear_wait(&mut self, reg: usize, mask: u32, ms: u64) -> Result<()> {
        let start = (self.now)();
        let mut spins = 0usize;
        while self.io.read(reg) & mask != 0 {
            spins = spins.wrapping_add(1);
            if spins & 63 == 0 {
                crate::hal::console_poll_rx();
            }
            if self.expired(start, ms) {
                return Err(Error::Timeout);
            }
        }
        Ok(())
    }
    fn delay(&self, ms: u64) {
        let start = (self.now)();
        let mut spins = 0usize;
        while !self.expired(start, ms) {
            spins = spins.wrapping_add(1);
            if spins & 255 == 0 {
                crate::hal::console_poll_rx();
            }
            core::hint::spin_loop()
        }
    }
    fn update(&mut self) -> Result<()> {
        self.io.write(CMD, START | UPDATE | WAIT);
        self.clear_wait(CMD, START, 100)?;
        if self.io.read(IRQ) & CMD_ERRORS != 0 {
            return Err(Error::Protocol);
        }
        Ok(())
    }
    fn clock(&mut self, div: u32) -> Result<()> {
        self.io.write(CLKENA, 0);
        self.io.write(CLKSRC, 0);
        self.update()?;
        self.io.write(CLKDIV, div);
        self.update()?;
        self.io.write(CLKENA, 1);
        self.update()
    }
    fn command(&mut self, index: u32, arg: u32) -> Result<u32> {
        let flags = match index {
            0 => INIT | STOP,
            2 | 9 => RESPONSE | LONG | CRC | WAIT,
            41 => RESPONSE | WAIT,
            12 => RESPONSE | CRC | STOP,
            17 => RESPONSE | CRC | WAIT | DATA,
            18 => RESPONSE | CRC | WAIT | DATA | SEND_AUTO_STOP,
            24 => RESPONSE | CRC | WAIT | DATA | WRITE,
            _ => RESPONSE | CRC | WAIT,
        };
        // 超时后的 CMD12 也须等上一条命令被接收，避免 HLE。
        self.clear_wait(CMD, START, 100)?;
        let err_mask = if flags & CRC != 0 {
            CMD_ERRORS
        } else {
            CMD_ERRORS & !(1 << 6)
        };
        self.io.write(IRQ, !0);
        self.io.write(CMDARG, arg);
        self.io.write(CMD, START | USE_HOLD_REG | flags | index);
        let start = (self.now)();
        loop {
            let irq = self.io.read(IRQ);
            if irq & RTO != 0 {
                self.io.write(IRQ, !0);
                return Err(Error::ResponseTimeout);
            }
            if irq & err_mask != 0 {
                self.io.write(IRQ, !0);
                return Err(Error::Protocol);
            }
            if irq & DONE != 0 {
                self.io.write(IRQ, DONE);
                break;
            }
            if self.expired(start, 100) {
                return Err(Error::Timeout);
            }
        }
        let resp = self.io.read(RESP);
        if matches!(index, 6 | 7 | 12 | 13 | 16 | 17 | 18 | 24 | 55) && resp & CARD_ERRORS != 0 {
            return Err(Error::Protocol);
        }
        Ok(resp)
    }
    pub fn init(mut io: I, r: SdioResource, hz: u64, now: fn() -> u64) -> Result<Self> {
        validate(r, hz)?;
        let fifo = if io.read(VERID) & 0xffff < 0x240a {
            0x100
        } else {
            0x200
        };
        let width = match (io.read(HCON) >> 7) & 7 {
            0 => 2,
            2 => 8,
            _ => 4,
        };
        let depth = r
            .fifo_depth
            .filter(|d| *d >= 2)
            .map(usize::from)
            .unwrap_or_else(|| {
                let d = ((io.read(FIFOTH) >> 16) & 4095) + 1;
                if d >= 2 { d as usize } else { 32 }
            });
        let mut s = Self {
            io,
            hz,
            now,
            fifo,
            width,
            depth,
            rca: 0,
            high_capacity: false,
            blocks: 0,
            stats: ControllerStats::default(),
        };
        s.io.write(PWREN, 1);
        s.io.write(INTMASK, 0);
        s.io.write(IRQ, !0);
        s.io.write(TMOUT, !0);
        let ctrl = s.io.read(CTRL) & !((1 << 4) | (1 << 5) | (1 << 25));
        s.io.write(CTRL, ctrl | 7);
        s.clear_wait(CTRL, 7, 100)?;
        let reset = if (s.io.read(HCON) >> 16) & 3 != 0 {
            s.io.write(BMOD, 1);
            s.clear_wait(BMOD, 1, 100)
        } else {
            Ok(())
        };
        // 复位超时也要屏蔽 IDMAC 并确认锁存事件。
        s.io.write(IDINTEN, 0);
        s.io.write(IDSTS, !0);
        reset?;
        s.io.write(INTMASK, 0);
        s.io.write(IRQ, !0);
        s.io.write(TMOUT, !0);
        let half = (depth as u32 / 2).min(4095);
        s.io.write(FIFOTH, (2 << 28) | ((half - 1) << 16) | half);
        s.io.write(CTYPE, 0);
        s.clock(divider(r, true))?;
        let result = s.identify(r);
        s.io.write(IRQ, !0);
        result?;
        Ok(s)
    }
    fn identify(&mut self, r: SdioResource) -> Result<()> {
        self.command(0, 0)?;
        self.delay(2);
        let v2 = match self.command(8, 0x1aa) {
            Ok(v) if v & 4095 == 0x1aa => true,
            Err(Error::ResponseTimeout) => false,
            Ok(_) => return Err(Error::Protocol),
            Err(e) => return Err(e),
        };
        let start = (self.now)();
        let mut first = true;
        loop {
            if self.expired(start, 1000) {
                return Err(Error::Timeout);
            }
            match self.command(55, 0) {
                Err(Error::ResponseTimeout) if first => return Err(Error::NoCard),
                x => x?,
            };
            first = false;
            let ocr = self.command(41, 0xff8000 | if v2 { 1 << 30 } else { 0 })?;
            if self.expired(start, 1000) {
                return Err(Error::Timeout);
            }
            if ocr >> 31 != 0 {
                self.high_capacity = v2 && ocr & (1 << 30) != 0;
                break;
            }
            self.delay(2);
        }
        self.command(2, 0)?;
        let r6 = self.command(3, 0)?;
        self.rca = r6 & 0xffff0000;
        if self.rca == 0 || r6 & 0xe000 != 0 {
            return Err(Error::Protocol);
        }
        self.command(9, self.rca)?;
        self.blocks = capacity(core::array::from_fn(|i| self.io.read(RESP + i * 4)))?;
        self.command(7, self.rca)?;
        self.clear_wait(STATUS, BUSY, 1000)?;
        if !self.high_capacity {
            self.command(16, 512)?;
        }
        if r.bus_width >= 4 {
            self.command(55, self.rca)?;
            self.command(6, 2)?;
            self.io.write(CTYPE, 1);
        }
        self.clock(divider(r, false))
    }
    fn abort_and_reset_fifo(&mut self) {
        let _ = self.command(12, 0);
        let ctrl = self.io.read(CTRL);
        self.io.write(CTRL, ctrl | 2);
        if self.clear_wait(CTRL, 2, 100).is_err() {
            self.rca = 0;
        }
        self.io.write(IRQ, !0);
    }
    fn address_range(&self, b: u64, blocks: u64) -> core::result::Result<u32, BlockError> {
        if blocks == 0 {
            return Err(BlockError::InvalidBufferLength);
        }
        let end = b.checked_add(blocks).ok_or(BlockError::OutOfBounds)?;
        if end > self.blocks {
            return Err(BlockError::OutOfBounds);
        }
        let addr = if self.high_capacity {
            b
        } else {
            b.checked_mul(512).ok_or(BlockError::OutOfBounds)?
        };
        addr.try_into().map_err(|_| BlockError::OutOfBounds)
    }
    fn address(&self, b: u64, n: usize) -> core::result::Result<u32, BlockError> {
        if n != BLOCK_SIZE {
            return Err(BlockError::InvalidBufferLength);
        }
        self.address_range(b, 1)
    }
    fn transfer(&mut self, arg: u32, mut data: Transfer<'_>) -> Result<()> {
        crate::hal::console_poll_rx();
        self.clear_wait(STATUS, BUSY, 1000)?;
        let (total_bytes, write) = match &data {
            Transfer::Read(buf) => (buf.len(), false),
            Transfer::Write(buf) => (buf.len(), true),
        };
        let multi_read = !write && total_bytes > BLOCK_SIZE;
        self.io.write(BLKSIZ, 512);
        self.io.write(BYTCNT, total_bytes as u32);
        let cmd_idx = if write {
            24
        } else if multi_read {
            18
        } else {
            17
        };
        self.command(cmd_idx, arg)?;
        let start = (self.now)();
        let mut offset = 0;
        let mut spins = 0usize;
        loop {
            spins = spins.wrapping_add(1);
            if !write && spins & 63 == 0 {
                crate::hal::console_poll_rx();
            }
            let irq = self.io.read(IRQ);
            if irq & (DATA_ERRORS | CMD_ERRORS | RTO) != 0 {
                return Err(Error::Protocol);
            }
            let count = ((self.io.read(STATUS) >> 17) & 8191) as usize;
            if count > self.depth {
                return Err(Error::Protocol);
            }
            let words = if write {
                if irq & OVER != 0 {
                    0
                } else {
                    self.depth - count
                }
            } else {
                count
            };
            for _ in 0..words.min((total_bytes - offset) / self.width) {
                let end = offset + self.width;
                match &mut data {
                    Transfer::Read(buf) => buf[offset..end].copy_from_slice(
                        &self.io.pop(self.fifo, self.width).to_le_bytes()[..self.width],
                    ),
                    Transfer::Write(buf) => {
                        let mut word = [0; 8];
                        word[..self.width].copy_from_slice(&buf[offset..end]);
                        self.io
                            .push(self.fifo, self.width, u64::from_le_bytes(word));
                    }
                }
                offset = end;
                if !write && offset & 4095 == 0 {
                    crate::hal::console_poll_rx();
                }
            }
            if irq & OVER != 0 {
                if offset != total_bytes || self.io.read(IRQ) & DATA_ERRORS != 0 {
                    return Err(Error::Protocol);
                }
                if multi_read {
                    let acd_start = (self.now)();
                    loop {
                        let st_irq = self.io.read(IRQ);
                        if st_irq & (DATA_ERRORS | CMD_ERRORS | RTO) != 0 {
                            return Err(Error::Protocol);
                        }
                        if st_irq & ACD != 0 {
                            break;
                        }
                        if self.expired(acd_start, 200) {
                            return Err(Error::Timeout);
                        }
                    }
                }
                self.io.write(IRQ, !0);
                let res = self.clear_wait(STATUS, BUSY, 1000);
                crate::hal::console_poll_rx();
                return res;
            }
            if self.expired(start, 2000) {
                return Err(Error::Timeout);
            }
        }
    }
    fn submit_multi_read(
        &mut self,
        start_block: u64,
        buf: &mut [u8],
    ) -> core::result::Result<(), BlockError> {
        if buf.is_empty() || !buf.len().is_multiple_of(BLOCK_SIZE) {
            return Err(BlockError::InvalidBufferLength);
        }
        let total_blocks = (buf.len() / BLOCK_SIZE) as u64;
        if total_blocks == 1 {
            return self.submit(start_block, Transfer::Read(buf));
        }
        let _ = self.address_range(start_block, total_blocks)?;
        if self.rca == 0 {
            return Err(BlockError::Io);
        }
        let mut cur_block = start_block;
        for chunk in buf.chunks_mut(MAX_MULTI_BLOCKS * BLOCK_SIZE) {
            let blocks = (chunk.len() / BLOCK_SIZE) as u64;
            let arg = self.address_range(cur_block, blocks)?;
            self.stats.read_submissions += 1;
            if self.transfer(arg, Transfer::Read(chunk)).is_err() {
                self.stats.failures += 1;
                self.abort_and_reset_fifo();
                return Err(BlockError::Io);
            }
            self.stats.read_bytes += chunk.len() as u64;
            cur_block += blocks;
        }
        Ok(())
    }
    fn submit(&mut self, b: u64, data: Transfer<'_>) -> core::result::Result<(), BlockError> {
        let (len, write) = match &data {
            Transfer::Read(v) => (v.len(), false),
            Transfer::Write(v) => (v.len(), true),
        };
        let arg = self.address(b, len)?;
        // FIFO 复位失败后隔离此卡，不再发命令。
        if self.rca == 0 {
            return Err(BlockError::Io);
        }
        if write {
            self.stats.write_submissions += 1
        } else {
            self.stats.read_submissions += 1
        }
        if self.transfer(arg, data).is_err() {
            self.stats.failures += 1;
            self.abort_and_reset_fifo();
            return Err(BlockError::Io);
        }
        if write {
            self.stats.write_bytes += 512
        } else {
            self.stats.read_bytes += 512
        }
        Ok(())
    }
}
enum Transfer<'a> {
    Read(&'a mut [u8]),
    Write(&'a [u8]),
}
impl<I: MshcIo> BlockDevice for DwMshc<I> {
    fn block_count(&self) -> u64 {
        self.blocks
    }
    fn read_block(&mut self, b: u64, v: &mut [u8]) -> core::result::Result<(), BlockError> {
        self.submit(b, Transfer::Read(v))
    }
    fn read_blocks(&mut self, b: u64, v: &mut [u8]) -> core::result::Result<(), BlockError> {
        self.submit_multi_read(b, v)
    }
    fn write_block(&mut self, b: u64, v: &[u8]) -> core::result::Result<(), BlockError> {
        self.submit(b, Transfer::Write(v))
    }
    fn flush(&mut self) -> core::result::Result<(), BlockError> {
        self.stats.flush_submissions += 1;
        let ready = self.rca != 0
            && self.clear_wait(STATUS, BUSY, 1000).is_ok()
            && self
                .command(13, self.rca)
                .is_ok_and(|v| v & 0x1f00 == 0x900);
        self.io.write(IRQ, !0);
        if ready {
            Ok(())
        } else {
            self.stats.failures += 1;
            Err(BlockError::Io)
        }
    }
    fn controller_stats(&self) -> Option<ControllerStats> {
        Some(self.stats)
    }
    fn reset_controller_stats(&mut self) {
        self.stats = ControllerStats::default()
    }
}

#[cfg(target_arch = "riscv64")]
mod hardware {
    use super::*;
    use crate::{hal, mm::address::KERNEL_MMIO_OFFSET};
    pub struct MmioMshcIo(usize);
    impl MshcIo for MmioMshcIo {
        fn read(&mut self, r: usize) -> u32 {
            self.pop(r, 4) as u32
        }
        fn write(&mut self, r: usize, v: u32) {
            self.push(r, 4, v.into())
        }
        fn pop(&mut self, r: usize, w: usize) -> u64 {
            let p = (self.0 + r) as *const u8;
            hal::device_io_barrier();
            // SAFETY: 私有实例只访问校验窗口内自然对齐的寄存器。
            unsafe {
                match w {
                    2 => p.cast::<u16>().read_volatile().into(),
                    8 => p.cast::<u64>().read_volatile(),
                    _ => p.cast::<u32>().read_volatile().into(),
                }
            }
        }
        fn push(&mut self, r: usize, w: usize, v: u64) {
            let p = (self.0 + r) as *mut u8;
            hal::device_io_barrier();
            // SAFETY: 同 pop，FIFO 访问宽度来自 HCON。
            unsafe {
                match w {
                    2 => p.cast::<u16>().write_volatile(v as u16),
                    8 => p.cast::<u64>().write_volatile(v),
                    _ => p.cast::<u32>().write_volatile(v as u32),
                }
            }
        }
    }
    impl DwMshc<MmioMshcIo> {
        /// # Safety
        /// 启动核独占 DTB 所列控制器，MMIO 映射和计时器必须已可用。
        pub unsafe fn probe_all(resources: &[SdioResource], hz: u64) -> alloc::vec::Vec<Self> {
            let mut devices = alloc::vec::Vec::new();
            for &r in resources {
                let base = r.base_pa;
                match validate(r, hz).and_then(|_| {
                    Self::init(MmioMshcIo(KERNEL_MMIO_OFFSET + base), r, hz, hal::read_time)
                }) {
                    Ok(s) => {
                        hal::console_write_fmt(format_args!(
                            "FocOS dw-mshc: base={base:#x} blocks={} high_capacity={} width={}\n",
                            s.blocks, s.high_capacity, r.bus_width
                        ));
                        devices.push(s)
                    }
                    Err(e) => hal::console_write_fmt(format_args!(
                        "FocOS dw-mshc: base={base:#x} skipped {e:?}\n"
                    )),
                }
            }
            devices
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicU64, Ordering};
    fn tick() -> u64 {
        static T: AtomicU64 = AtomicU64::new(0);
        T.fetch_add(1, Ordering::Relaxed)
    }
    const SLOT: SdioResource = SdioResource {
        base_pa: 0x16020000,
        size: 65536,
        ciu_clock_hz: None,
        max_bus_hz: None,
        bus_width: 4,
        fifo_depth: Some(256),
        compatible: "snps,dw-mshc",
    };
    #[test]
    fn csd_and_clock() {
        assert_eq!(
            capacity([0, 0xabcd0000, 0x2a, 1 << 30]),
            Ok(0x2aabce * 1024)
        );
        assert_eq!(capacity([0, 3 << 30 | 2 << 15, 9 << 16 | 1, 0]), Ok(128));
        assert_eq!((divider(SLOT, true), divider(SLOT, false)), (250, 4));
        let r = SdioResource {
            ciu_clock_hz: Some(100_000_000),
            ..SLOT
        };
        assert_eq!((divider(r, true), divider(r, false)), (125, 2));
        let r_capped = SdioResource {
            ciu_clock_hz: Some(100_000_000),
            max_bus_hz: Some(12_500_000),
            ..SLOT
        };
        assert_eq!(
            (divider(r_capped, true), divider(r_capped, false)),
            (125, 4)
        );
        let r_50m = SdioResource {
            ciu_clock_hz: Some(50_000_000),
            ..SLOT
        };
        assert_eq!((divider(r_50m, true), divider(r_50m, false)), (63, 1));
    }
    #[derive(Default)]
    struct Fake {
        width: usize,
        irq: u32,
        masked: bool,
        pending_start: bool,
        dma: bool,
        dma_reset: bool,
        dma_masked: bool,
        dma_cleared: bool,
        stuck: bool,
        busy: bool,
        empty: bool,
        cmd: u32,
        bytcnt: usize,
        offset: usize,
        fail: u32,
        resets: usize,
        card: u32,
    }
    impl MshcIo for Fake {
        fn read(&mut self, r: usize) -> u32 {
            match r {
                0x6c => {
                    if self.width == 8 {
                        0x240a
                    } else {
                        0x2300
                    }
                }
                HCON => ((self.width as u32 / 4) << 7) | (u32::from(self.dma) << 16),
                CMD if self.pending_start => {
                    self.pending_start = false;
                    START
                }
                CTRL if self.stuck => 7,
                IRQ => self.irq,
                RESP => match self.cmd {
                    8 => 0x1aa,
                    41 => 0xc0000000,
                    3 => 1 << 16,
                    13 => self.card,
                    _ => 0,
                },
                0x3c => 1 << 30,
                STATUS if self.busy => BUSY,
                STATUS if matches!(self.cmd, 17 | 18) => {
                    ((((self.bytcnt - self.offset) / self.width).min(256)) as u32) << 17
                }
                _ => 0,
            }
        }
        fn write(&mut self, r: usize, v: u32) {
            match r {
                CMDARG => assert!(!self.pending_start),
                BMOD => {
                    assert!(self.dma);
                    assert_eq!(v, 1);
                    self.dma_reset = true;
                }
                IDINTEN => {
                    assert_eq!(v, 0);
                    self.dma_masked = true;
                }
                IDSTS => {
                    assert_eq!(v, !0);
                    self.dma_cleared = true;
                }
                BYTCNT => self.bytcnt = v as usize,
                FIFOTH => assert_eq!(v, (2 << 28) | (127 << 16) | 128),
                INTMASK => {
                    assert_eq!(v, 0);
                    self.masked = true;
                }
                IRQ => {
                    assert!(self.masked);
                    self.irq &= !v;
                }
                CTRL => {
                    assert_eq!(self.irq, 0);
                    assert_eq!(v & 0x2000030, 0);
                    self.resets += 1;
                }
                CMD if v & UPDATE == 0 => {
                    assert!(self.masked);
                    assert_eq!(self.irq, 0);
                    self.cmd = v & 63;
                    self.irq = match self.cmd {
                        8 | 55 if self.empty => RTO,
                        41 => {
                            assert_eq!(v & CRC, 0);
                            DONE | (1 << 6) // R3 无 CRC
                        }
                        13 => DONE | self.fail,
                        17 | 18 | 24 => {
                            if self.cmd == 18 {
                                assert_ne!(v & SEND_AUTO_STOP, 0);
                            }
                            self.offset = 0;
                            DONE | if self.fail != 0 {
                                self.fail
                            } else if self.cmd == 17 {
                                OVER
                            } else if self.cmd == 18 && self.bytcnt <= 256 * self.width {
                                OVER | ACD
                            } else {
                                0
                            }
                        }
                        _ => DONE,
                    };
                }
                _ => {}
            }
        }
        fn pop(&mut self, r: usize, w: usize) -> u64 {
            assert_eq!(r, if w == 8 { 512 } else { 256 });
            assert_eq!(w, self.width);
            let value = u64::from_le_bytes(core::array::from_fn(|i| (self.offset + i) as u8));
            self.offset += w;
            if self.cmd == 18
                && self.fail == 0
                && self.bytcnt.saturating_sub(self.offset) <= 256 * self.width
            {
                self.irq |= OVER | ACD;
            }
            value
        }
        fn push(&mut self, r: usize, w: usize, v: u64) {
            assert_eq!(&v.to_le_bytes()[..w], &self.pop(r, w).to_le_bytes()[..w]);
            if self.offset == 512 && self.fail == 0 {
                self.irq |= OVER;
            }
        }
    }
    #[test]
    fn validation_timeout_empty() {
        for base_pa in [0, 4, HUGE_PAGE_1G - 8, usize::MAX - 7] {
            assert_eq!(
                validate(SdioResource { base_pa, ..SLOT }, 1000),
                Err(Error::Resource)
            );
        }
        assert_eq!(
            validate(SdioResource { size: 4095, ..SLOT }, 1000),
            Err(Error::Resource)
        );
        for (stuck, empty, err) in [(true, false, Error::Timeout), (false, true, Error::NoCard)] {
            assert_eq!(
                DwMshc::init(
                    Fake {
                        stuck,
                        empty,
                        ..Fake::default()
                    },
                    SLOT,
                    1000,
                    tick
                )
                .err(),
                Some(err)
            );
        }
    }
    #[test]
    fn command_waits_and_acknowledges_errors() {
        let mut sd = DwMshc::init(Fake::default(), SLOT, 1000, tick).unwrap();
        sd.io.pending_start = true;
        sd.command(12, 0).unwrap();
        for (irq, error) in [
            (RTO, Error::ResponseTimeout),
            (1 << 6, Error::Protocol),
            (1 << 12, Error::Protocol),
        ] {
            sd.io.fail = irq;
            assert_eq!(sd.command(13, sd.rca), Err(error));
            assert_eq!(sd.io.irq, 0);
        }
    }
    #[test]
    fn pio_and_recovery() {
        for width in [2, 4, 8] {
            let mut sd = DwMshc::init(
                Fake {
                    width,
                    irq: !0,
                    dma: width == 8,
                    card: 0x900,
                    ..Fake::default()
                },
                SLOT,
                1000,
                tick,
            )
            .unwrap();
            assert_eq!(
                sd.read_block(1024, &mut []),
                Err(BlockError::InvalidBufferLength)
            );
            assert_eq!(
                sd.write_block(1024, &[0; 512]),
                Err(BlockError::OutOfBounds)
            );
            assert_eq!(sd.io.dma_reset, sd.io.dma);
            assert!(sd.io.dma_masked && sd.io.dma_cleared);
            let mut buf = [0; 512];
            sd.read_block(3, &mut buf).unwrap();
            assert_eq!(buf, core::array::from_fn(|i| i as u8));
            sd.write_block(4, &buf).unwrap();
            sd.flush().unwrap();
            let mut multi = [0u8; 2048];
            sd.read_blocks(10, &mut multi).unwrap();
            assert_eq!(multi, core::array::from_fn(|i| i as u8));
            sd.write_blocks(10, &multi).unwrap();
            sd.io.fail = 1 << 7;
            assert_eq!(sd.read_block(0, &mut buf), Err(BlockError::Io));
            assert_eq!(sd.read_blocks(10, &mut multi), Err(BlockError::Io));
            sd.io.fail = 1 << 4;
            assert_eq!(sd.write_block(0, &buf), Err(BlockError::Io));
            assert_eq!(sd.write_blocks(10, &multi), Err(BlockError::Io));
            assert_eq!(sd.io.resets, 5);
            assert_eq!(sd.io.cmd, 12);
            sd.io.fail = 0;
            sd.io.busy = true;
            assert_eq!(sd.flush(), Err(BlockError::Io));
            sd.io.busy = false;
            sd.io.card = 0x900 | (1 << 19);
            assert_eq!(sd.flush(), Err(BlockError::Io));
            assert_eq!(
                sd.controller_stats(),
                Some(ControllerStats {
                    read_submissions: 4,
                    write_submissions: 7,
                    flush_submissions: 3,
                    read_bytes: 2560,
                    write_bytes: 2560,
                    failures: 6,
                    ..ControllerStats::default()
                })
            );
        }
    }
}
