#![no_std]
#![no_main]

#[path = "../common/mod.rs"]
mod common;

use common::{print, process, syscall::*};

fn timer_check() -> Result<()> {
    let before = monotonic_ns()?;
    clock_nanosleep(
        CLOCK_MONOTONIC,
        &Timespec {
            sec: 0,
            nsec: 30_000_000,
        },
    )?;
    let delta = monotonic_ns()?
        .checked_sub(before)
        .filter(|&ns| ns >= 20_000_000)
        .ok_or(EIO)?;

    let child = fork()?;
    if child == 0 {
        exit_group(23);
    }
    // Keep the parent runnable so the child needs timer preemption to run.
    let mut status = 0;
    let mut observed = false;
    let start = monotonic_ns()?;
    while monotonic_ns()?.checked_sub(start).ok_or(EIO)? < 1_000_000_000 {
        for i in 0..65_536usize {
            core::hint::black_box(i);
        }
        match wait4_options(child as i32, &mut status, WNOHANG) {
            Ok(0) | Err(EINTR) => continue,
            Ok(pid) => {
                observed = pid == child;
                break;
            }
            Err(err) => return Err(err),
        }
    }
    if !observed || process::exit_code(status) != 23 {
        return Err(EIO);
    }
    print(1, format_args!("BOARDCHECK_TIMER_OK delta_ns={delta}\n"));
    Ok(())
}

fn uart_check() -> Result<()> {
    print(1, format_args!("BOARDCHECK_UART_READY\n"));
    const PREFIX: &[u8] = b"BOARDCHECK_UART_RX:";
    const MAX_INPUT: usize = 64;
    let mut line = [0u8; PREFIX.len() + MAX_INPUT + 1];
    line[..PREFIX.len()].copy_from_slice(PREFIX);
    let mut len = PREFIX.len();
    loop {
        let mut byte = [0];
        match read(0, &mut byte) {
            Ok(1) if byte[0] == b'\n' => break,
            Ok(1) if len < PREFIX.len() + MAX_INPUT => {
                line[len] = byte[0];
                len += 1;
            }
            Err(EINTR) => continue,
            Err(err) => return Err(err),
            _ => return Err(EIO),
        }
    }
    if len == PREFIX.len() {
        return Err(EINVAL);
    }
    line[len] = b'\n';
    let mut remaining = &line[..=len];
    while !remaining.is_empty() {
        match write(1, remaining) {
            Ok(0) => return Err(EIO),
            Ok(n) => remaining = &remaining[n..],
            Err(EINTR) => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

#[unsafe(no_mangle)]
extern "C" fn user_main(stack: *const usize) -> ! {
    let mut args = [c""; process::MAX_WORDS];
    // SAFETY: common's entry assembly passes the initial Linux ABI stack pointer.
    let result = unsafe { process::startup_args(stack, &mut args) }.and_then(|count| {
        timer_check()?;
        if !args[..count].contains(&c"--no-input") {
            uart_check()?;
        }
        Ok(())
    });
    if let Err(err) = result {
        print(2, format_args!("BOARDCHECK_FAIL errno={err}\n"));
        exit_group(1);
    }
    print(1, format_args!("BOARDCHECK_PASS\n"));
    exit_group(0)
}
