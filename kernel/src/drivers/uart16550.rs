//! Polled NS16550 and Synopsys DW APB UART, using the firmware's baud divisor.

use crate::{mm::HUGE_PAGE_1G, platform::UartResource};

const DATA: usize = 0;
const IER: usize = 1;
const FIFO: usize = 2;
const LCR: usize = 3;
const LSR: usize = 5;
const DW_USR: usize = 0x1f;
const DLAB: u8 = 0x80;
const DR: u8 = 0x01;
const THRE: u8 = 0x20;
const TEMT: u8 = 0x40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UartError {
    InvalidBase,
    InvalidIoWidth,
    InvalidShift,
    RegionTooSmall,
    UnalignedBase,
    Timeout,
}

pub fn validate_layout(
    base: usize,
    size: usize,
    reg_shift: u8,
    reg_io_width: u8,
) -> Result<(), UartError> {
    if base == 0 || base.checked_add(size).is_none() {
        return Err(UartError::InvalidBase);
    }
    if !matches!(reg_io_width, 1 | 4) {
        return Err(UartError::InvalidIoWidth);
    }
    let width = usize::from(reg_io_width);
    if reg_shift > 4 || (1usize << reg_shift) < width {
        return Err(UartError::InvalidShift);
    }
    if !base.is_multiple_of(width) {
        return Err(UartError::UnalignedBase);
    }
    if size < (8usize << reg_shift) {
        return Err(UartError::RegionTooSmall);
    }
    Ok(())
}

pub fn validate_low_mmio_pa(res: &UartResource) -> Result<(), UartError> {
    if res.base_pa == 0
        || res.base_pa >= HUGE_PAGE_1G
        || res
            .base_pa
            .checked_add(res.size)
            .is_none_or(|end| end > HUGE_PAGE_1G)
    {
        return Err(UartError::InvalidBase);
    }
    Ok(())
}

pub fn validate_resource(res: &UartResource) -> Result<(), UartError> {
    validate_low_mmio_pa(res)?;
    validate_layout(res.base_pa, res.size, res.reg_shift, res.reg_io_width)
}

pub struct Uart16550 {
    base: usize,
    shift: u8,
    width: u8,
    tx_timeout_ticks: u64,
    read_time: fn() -> u64,
}

impl Uart16550 {
    /// Take over an already clocked, configured UART while leaving its IRQs masked.
    ///
    /// # Safety
    /// The range at `base_va` must address the live UART registers described by
    /// `res` for the device's lifetime. The caller must serialize register access.
    pub unsafe fn init(
        base_va: usize,
        res: UartResource,
        timebase_hz: u64,
        read_time: fn() -> u64,
    ) -> Result<Self, UartError> {
        validate_layout(base_va, res.size, res.reg_shift, res.reg_io_width)?;
        let mut uart = Self {
            base: base_va,
            shift: res.reg_shift,
            width: res.reg_io_width,
            tx_timeout_ticks: (timebase_hz / 10).max(1),
            read_time,
        };
        let timeout = (timebase_hz / 20).max(1);
        uart.wait_status(THRE, timeout)?;
        let lcr = uart.read(LCR);
        let mut configured = lcr & !DLAB;
        if configured & 3 == 0 {
            configured |= 3;
        }
        if configured != lcr {
            // DesignWare can ignore LCR writes while the transmitter is busy.
            if res.compatible == "snps,dw-apb-uart" {
                uart.wait_status(THRE | TEMT, timeout)?;
            }
            uart.write(LCR, configured);
        }
        uart.write(IER, 0);
        uart.write(FIFO, 1);
        uart.read(LSR);
        uart.read(FIFO); // Read IIR at the same offset as the write-only FCR.
        if res.compatible == "snps,dw-apb-uart" && res.size >= (0x20usize << res.reg_shift) {
            uart.read(DW_USR);
        }
        Ok(uart)
    }

    fn read(&self, reg: usize) -> u8 {
        let addr = self.base + (reg << self.shift);
        // SAFETY: init establishes the MMIO mapping and validates layout and alignment.
        unsafe {
            if self.width == 4 {
                (addr as *const u32).read_volatile() as u8
            } else {
                (addr as *const u8).read_volatile()
            }
        }
    }

    fn write(&mut self, reg: usize, value: u8) {
        let addr = self.base + (reg << self.shift);
        // SAFETY: init establishes the MMIO mapping and validates layout and alignment.
        unsafe {
            if self.width == 4 {
                (addr as *mut u32).write_volatile(u32::from(value));
            } else {
                (addr as *mut u8).write_volatile(value);
            }
        }
    }

    fn wait_status(&self, mask: u8, timeout: u64) -> Result<(), UartError> {
        let start = (self.read_time)();
        while self.read(LSR) & mask != mask {
            if (self.read_time)().wrapping_sub(start) >= timeout {
                return Err(UartError::Timeout);
            }
            core::hint::spin_loop();
        }
        Ok(())
    }

    pub fn write_raw_byte(&mut self, byte: u8) -> Result<(), UartError> {
        self.wait_status(THRE, self.tx_timeout_ticks)?;
        self.write(DATA, byte);
        Ok(())
    }

    pub fn write_byte(&mut self, byte: u8) -> Result<(), UartError> {
        if byte == b'\n' {
            self.write_raw_byte(b'\r')?;
        }
        self.write_raw_byte(byte)
    }

    pub fn flush(&self) -> Result<(), UartError> {
        self.wait_status(THRE | TEMT, self.tx_timeout_ticks)
    }

    pub fn try_read_byte(&mut self) -> Option<u8> {
        (self.read(LSR) & DR != 0).then(|| self.read(DATA))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicPtr, AtomicU64, Ordering::Relaxed};

    fn dw_resource() -> UartResource {
        UartResource {
            base_pa: 0x1000_0000,
            size: 256,
            reg_shift: 2,
            reg_io_width: 4,
            clock_hz: None,
            has_clocks_prop: true,
            has_resets_prop: true,
            compatible: "snps,dw-apb-uart",
        }
    }

    #[test]
    fn dw_register_spacing_and_console_io() {
        static DATA_PTR: AtomicPtr<u32> = AtomicPtr::new(core::ptr::null_mut());
        static PREVIOUS_TX: AtomicU64 = AtomicU64::new(0);
        fn read_time() -> u64 {
            // SAFETY: this private callback is only called while regs is live.
            let byte = unsafe { DATA_PTR.load(Relaxed).read_volatile() };
            PREVIOUS_TX.store(u64::from(byte), Relaxed);
            0
        }

        let mut regs = [0u32; 64];
        let base = regs.as_mut_ptr();
        DATA_PTR.store(base, Relaxed);
        regs[LCR] = u32::from(DLAB);
        regs[IER] = 0xff;
        regs[LSR] = u32::from(THRE | TEMT);
        // SAFETY: the local buffer covers all 32-bit registers.
        let mut uart =
            unsafe { Uart16550::init(base as usize, dw_resource(), 1000, read_time) }.unwrap();
        assert_eq!(regs[LCR], 3);
        assert_eq!(regs[IER], 0);
        assert_eq!(regs[FIFO], 1);
        uart.write_byte(b'\n').unwrap();
        assert_eq!(PREVIOUS_TX.load(Relaxed), u64::from(b'\r'));
        assert_eq!(regs[DATA], u32::from(b'\n'));
        uart.write_raw_byte(b'X').unwrap();
        uart.write_raw_byte(b'\n').unwrap();
        assert_eq!(PREVIOUS_TX.load(Relaxed), u64::from(b'X'));
        assert_eq!(regs[DATA], u32::from(b'\n'));
        assert_eq!(uart.try_read_byte(), None);
        uart.write(LSR, DR);
        uart.write(DATA, b'R');
        assert_eq!(uart.try_read_byte(), Some(b'R'));
    }

    #[test]
    fn waits_are_bounded() {
        static TIME: AtomicU64 = AtomicU64::new(0);
        fn read_time() -> u64 {
            TIME.fetch_add(1, Relaxed)
        }
        let mut regs = [0u32; 64];
        let raw = regs.as_mut_ptr();
        let base = raw as usize;
        // SAFETY: base describes the live local register buffer.
        let init = || unsafe { Uart16550::init(base, dw_resource(), 1000, read_time) };
        assert!(matches!(init(), Err(UartError::Timeout)));
        // SAFETY: both offsets are within the live register buffer pointed to by raw.
        unsafe {
            raw.add(LCR).write_volatile(3);
            raw.add(LSR).write_volatile(u32::from(THRE));
        }
        let mut uart = init().unwrap();
        assert_eq!(uart.flush(), Err(UartError::Timeout));
        uart.write(LSR, 0);
        assert_eq!(uart.write_byte(b'x'), Err(UartError::Timeout));
    }

    #[test]
    fn rejects_invalid_layout() {
        assert_eq!(
            validate_layout(0x1000, 32, 2, 2),
            Err(UartError::InvalidIoWidth)
        );
        assert_eq!(
            validate_layout(0x1001, 32, 2, 4),
            Err(UartError::UnalignedBase)
        );
        assert_eq!(
            validate_layout(0x1000, 31, 2, 4),
            Err(UartError::RegionTooSmall)
        );
        assert_eq!(
            validate_layout(0x1000, 32, 1, 4),
            Err(UartError::InvalidShift)
        );
        assert_eq!(
            validate_low_mmio_pa(&UartResource {
                base_pa: HUGE_PAGE_1G - 4,
                ..dw_resource()
            }),
            Err(UartError::InvalidBase)
        );
    }
}
