//! 公共内核使用的硬件抽象入口：控制台、关机、本核中断开关与 TLB/页表切换。

#[cfg(target_arch = "riscv64")]
pub use crate::arch::{
    activate_satp, device_io_barrier, device_read_barrier, flush_tlb, flush_tlb_addr,
    local_irqs_enabled, read_time, sync_instruction_cache, with_local_irqs_disabled,
};

#[cfg(not(target_arch = "riscv64"))]
pub(crate) fn with_local_irqs_disabled<R>(f: impl FnOnce() -> R) -> R {
    // 宿主构建没有内核中断上下文。
    f()
}

#[cfg(target_arch = "riscv64")]
pub use crate::arch::riscv64::{ELF_MACHINE, MACHINE_NAME, USER_HWCAP};

#[cfg(target_arch = "riscv64")]
pub use crate::arch::riscv64::trap::{
    SIGNAL_FRAME_BYTES, SIGNAL_RETURN_CODE, Timer, UserContext, UserEvent, UserSignalAction,
    check_irq_delivery, enter_user, install_traps,
};

#[cfg(target_arch = "riscv64")]
mod uart_console {
    use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use spin::Mutex;

    use crate::arch::riscv64::{sbi_console_putchar, sbi_console_try_read};
    use crate::drivers::uart16550::{Uart16550, UartError, validate_resource};
    use crate::mm::KERNEL_MMIO_OFFSET;
    use crate::platform::UartResource;

    use super::{read_time, with_local_irqs_disabled};

    static UART: Mutex<Option<Uart16550>> = Mutex::new(None);
    static OWN_UART_ACTIVE: AtomicBool = AtomicBool::new(false);
    static UART_TX_TIMEOUTS: AtomicUsize = AtomicUsize::new(0);

    /// # Safety
    /// Call once during boot, after paging maps the verified board UART.
    pub unsafe fn init_console_uart(res: UartResource, timebase_hz: u64) -> Result<(), UartError> {
        validate_resource(&res)?;
        with_local_irqs_disabled(|| {
            let mut active = UART.lock();
            // SAFETY: The caller supplies the board UART in the mapped low MMIO window.
            *active = Some(unsafe {
                Uart16550::init(
                    KERNEL_MMIO_OFFSET + res.base_pa,
                    res,
                    timebase_hz,
                    read_time,
                )?
            });
            OWN_UART_ACTIVE.store(true, Ordering::Release);
            Ok(())
        })
    }

    pub fn console_write_bytes(bytes: &[u8]) -> Result<usize, UartError> {
        write_console(bytes, Uart16550::write_byte, false)
    }

    /// TtyConsole has already applied the terminal's output flags.
    pub fn console_write_raw_bytes(bytes: &[u8]) -> Result<usize, UartError> {
        write_console(bytes, Uart16550::write_raw_byte, true)
    }

    fn write_console(
        bytes: &[u8],
        write_byte: impl Fn(&mut Uart16550, u8) -> Result<(), UartError>,
        collapse_sbi_crlf: bool,
    ) -> Result<usize, UartError> {
        with_local_irqs_disabled(|| {
            if OWN_UART_ACTIVE.load(Ordering::Acquire)
                && let Some(mut guard) = UART.try_lock()
            {
                let uart = guard.as_mut().expect("active UART is installed");
                for (written, &byte) in bytes.iter().enumerate() {
                    if let Err(err) = write_byte(uart, byte) {
                        UART_TX_TIMEOUTS.fetch_add(1, Ordering::Relaxed);
                        return if written == 0 { Err(err) } else { Ok(written) };
                    }
                }
                return Ok(bytes.len());
            }
            // Only pre-init or a recursive panic can reach SBI on the single running hart.
            // Legacy OpenSBI adds CR before LF. Skip the CR already emitted by ONLCR.
            for (i, &byte) in bytes.iter().enumerate() {
                if collapse_sbi_crlf && byte == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
                    continue;
                }
                sbi_console_putchar(byte);
            }
            Ok(bytes.len())
        })
    }

    pub fn console_try_read() -> Option<u8> {
        with_local_irqs_disabled(|| {
            if OWN_UART_ACTIVE.load(Ordering::Acquire) {
                UART.lock()
                    .as_mut()
                    .expect("active UART is installed")
                    .try_read_byte()
            } else {
                sbi_console_try_read()
            }
        })
    }

    pub fn console_flush() -> Result<(), UartError> {
        with_local_irqs_disabled(|| {
            // A panic may have interrupted the UART lock owner and will never return to it.
            if let Some(guard) = UART.try_lock()
                && let Some(uart) = guard.as_ref()
                && let Err(err) = uart.flush()
            {
                UART_TX_TIMEOUTS.fetch_add(1, Ordering::Relaxed);
                return Err(err);
            }
            Ok(())
        })
    }
}

#[cfg(target_arch = "riscv64")]
pub use uart_console::{
    console_flush, console_try_read, console_write_bytes, console_write_raw_bytes,
    init_console_uart,
};

/// 按字节输出字符串，不申请堆内存。
#[cfg(target_arch = "riscv64")]
pub fn console_write(message: &str) {
    crate::klog::append(message.as_bytes());
    let _ = console_write_bytes(message.as_bytes());
}

/// 将格式化文本写到控制台。
#[cfg(target_arch = "riscv64")]
pub fn console_write_fmt(arguments: core::fmt::Arguments<'_>) {
    let _ = core::fmt::Write::write_fmt(&mut Console, arguments);
}

#[cfg(target_arch = "riscv64")]
struct Console;

#[cfg(target_arch = "riscv64")]
impl core::fmt::Write for Console {
    fn write_str(&mut self, message: &str) -> core::fmt::Result {
        console_write(message);
        Ok(())
    }
}

/// 请求正常或失败关机，不再返回内核调用点。
#[cfg(target_arch = "riscv64")]
pub fn shutdown(failed: bool) -> ! {
    crate::arch::shutdown(failed)
}
