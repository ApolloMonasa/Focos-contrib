// SPDX-License-Identifier: Apache-2.0
#![no_std]
#![no_main]
#[path = "../common/mod.rs"]
mod common;
use common::{fs, print, process, syscall::*};
use core::ffi::CStr;
const TARGET: &CStr = c"/mnt/sdtest";
const FILE: &CStr = c"/mnt/sdtest/focos_m3/persist_verify_longname.bin";
const TMP: &CStr = c"/mnt/sdtest/focos_m3/staging.bin";
const BOOT: &CStr = c"/mnt/bootfat";
const DISK: &CStr = c"/dev/mmcblk0";
const P3: &CStr = c"/dev/mmcblk0p3";

fn check(ok: bool) -> Result<()> {
    if ok { Ok(()) } else { Err(EIO) }
}
fn directory(path: &CStr) -> Result<()> {
    if !fs::path_exists(path)? {
        mkdir(path, 0o755)?;
    }
    Ok(())
}
fn stats(dev: &str, mode: &str) -> Result<()> {
    let mut path = [0; 128];
    let mut buf = [0; 4096];
    let text = fs::read_text(
        fs::path(&mut path, &[b"/sys/block/", dev.as_bytes(), b"/stats"])?,
        &mut buf,
    )?;
    let value = |key: &str| {
        text.lines()
            .filter_map(|l| l.split_once('='))
            .find(|(k, _)| *k == key)
            .and_then(|(_, v)| v.parse::<u64>().ok())
            .ok_or(EIO)
    };
    check(value("ctrl_present")? == 1 && value("ctrl_failures")? == 0)?;
    if mode == "write-fat32" {
        return check(value("ctrl_write_submissions")? > 0 && value("ctrl_flush_submissions")? > 0);
    }
    check(value("ctrl_read_submissions")? > 0)?;
    if mode == "readonly" {
        check(value("ctrl_write_submissions")? == 0 && value("driver_buffer_bytes")? == 0)?;
    }
    Ok(())
}
fn protected(path: &CStr) -> Result<()> {
    // 即使门禁退化，也只尝试写回原扇区。
    let fd = open(path, O_RDONLY, 0)?;
    let mut original = [0; 512];
    check(read(fd, &mut original)? == 512)?;
    close(fd)?;
    let result = match open(path, O_WRONLY, 0) {
        Ok(fd) => {
            let result = write(fd, &original);
            close(fd)?;
            result
        }
        Err(e) => Err(e),
    };
    check(matches!(result, Err(EIO | EACCES | EROFS)))
}
fn readonly(boot: Option<&str>) -> Result<()> {
    let fd = open(DISK, O_RDONLY, 0)?;
    let mut m = [0; 512];
    let mut h = [0; 512];
    check(read(fd, &mut m)? == 512 && m[510..] == [85, 170])?;
    check(read(fd, &mut h)? == 512)?;
    close(fd)?;
    if m[446..510].chunks_exact(16).any(|e| e[4] == 0xee) {
        check(&h[..8] == b"EFI PART")?;
    }
    for i in 1..=128u8 {
        let digits = [b'0' + i / 100, b'0' + i / 10 % 10, b'0' + i % 10];
        let mut buf = [0; 32];
        let name = fs::path(
            &mut buf,
            &[
                b"/dev/mmcblk0p",
                &digits[if i >= 100 {
                    0
                } else if i >= 10 {
                    1
                } else {
                    2
                }..],
            ],
        )?;
        if fs::path_exists(name)? {
            print(1, format_args!("{}\n", name.to_str().map_err(|_| EINVAL)?));
        }
    }
    protected(DISK)?;
    let p3 = fs::path_exists(P3)?;
    if p3 {
        protected(P3)?;
    }
    stats("mmcblk0", "readonly")?;
    if p3 || boot.is_some() {
        let mut path = [0; 128];
        let device = fs::path(&mut path, &[boot.unwrap_or("/dev/mmcblk0p3").as_bytes()])?;
        directory(BOOT)?;
        mount(Some(device), BOOT, Some(c"vfat"), MS_RDONLY)?;
        let fd = open(c"/mnt/bootfat/focos-vf2.bin", O_RDONLY, 0)?;
        let mut st = Stat::default();
        fstat(fd, &mut st)?;
        let mut header = [0; 64];
        check(st.size > 0 && read(fd, &mut header)? == 64 && &header[48..56] == b"RISCV\0\0\0")?;
        close(fd)?;
        umount(BOOT)?;
        print(1, format_args!("SDCHECK_BOOTFAT_OK size={}\n", st.size));
    }
    print(1, format_args!("SDCHECK_READONLY_PASS\n"));
    Ok(())
}
fn payload(verify: bool) -> Result<()> {
    if !verify {
        directory(c"/mnt/sdtest/focos_m3")?;
    }
    let fd = if verify {
        open(FILE, O_RDONLY, 0)?
    } else {
        open(TMP, O_WRONLY | O_CREAT | O_TRUNC, 0o644)?
    };
    let mut seed = 0x12345678u32;
    for _ in 0..48 {
        let mut expected = [0; 512];
        for b in &mut expected {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *b = (seed >> 24) as u8;
        }
        if verify {
            let mut actual = [0; 512];
            check(read(fd, &mut actual)? == 512 && expected == actual)?;
        } else {
            check(write(fd, &expected)? == 512)?;
        }
    }
    if verify {
        check(read(fd, &mut [0])? == 0)?;
    } else {
        fsync(fd)?;
    }
    close(fd)?;
    if !verify {
        rename(TMP, FILE)?;
        sync()?;
    }
    Ok(())
}
fn run(args: &[&CStr]) -> Result<()> {
    let (mut mode, mut dev, mut boot) = ("readonly", None, None);
    for arg in args {
        match arg
            .to_str()
            .map_err(|_| EINVAL)?
            .split_once('=')
            .ok_or(EINVAL)?
        {
            ("--mode", v) => mode = v,
            ("--dev", v) => dev = Some(v),
            ("--boot-fat", v) => boot = Some(v),
            _ => return Err(EINVAL),
        }
    }
    directory(c"/mnt")?;
    let verify = match mode {
        "readonly" => return readonly(boot),
        "verify-fat32" => true,
        "write-fat32" => false,
        _ => return Err(EINVAL),
    };
    let dev = dev
        .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_alphanumeric()))
        .ok_or(EINVAL)?;
    let mut path = [0; 128];
    if verify {
        let fd = open(
            fs::path(&mut path, &[b"/sys/block/", dev.as_bytes(), b"/reset"])?,
            O_WRONLY,
            0,
        )?;
        check(write(fd, b"cold")? == 4)?;
        close(fd)?;
    }
    directory(TARGET)?;
    mount(
        Some(fs::path(&mut path, &[b"/dev/", dev.as_bytes()])?),
        TARGET,
        Some(c"vfat"),
        if verify { MS_RDONLY } else { 0 },
    )?;
    let result = payload(verify);
    umount(TARGET)?;
    result?;
    stats(dev, mode)?;
    let action = if verify { "VERIFY" } else { "WRITE_SYNC" };
    print(
        1,
        format_args!("SDCHECK_FAT32_{action}_OK dev={dev} bytes=24576\n"),
    );
    Ok(())
}
#[unsafe(no_mangle)]
extern "C" fn user_main(sp: *const usize) -> ! {
    let mut args = [c""; process::MAX_WORDS];
    // SAFETY: _start passes the original Linux entry stack.
    let result = unsafe { process::startup_args(sp, &mut args) }.and_then(|len| run(&args[..len]));
    if let Err(errno) = result {
        print(2, format_args!("sdcheck failed errno={errno}\n"));
        exit_group(1);
    }
    exit_group(0)
}
