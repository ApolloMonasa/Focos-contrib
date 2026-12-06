use super::syscall::*;

use core::ffi::CStr;

pub fn stat_mode(path: &CStr) -> Result<u32> {
    let mut stat = Stat::default();
    fstatat(AT_FDCWD, path, &mut stat, 0)?;
    Ok(stat.mode)
}

pub fn path_exists(path: &CStr) -> Result<bool> {
    match stat_mode(path) {
        Ok(_) => Ok(true),
        Err(ENOENT) => Ok(false),
        Err(errno) => Err(errno),
    }
}

pub fn create_empty_file(path: &CStr, mode: usize) -> Result<()> {
    let fd = open(path, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, mode)?;
    close(fd)?;
    Ok(())
}

pub fn read_text<'a>(path: &CStr, buf: &'a mut [u8]) -> Result<&'a str> {
    let fd = open(path, O_RDONLY | O_CLOEXEC, 0)?;
    let result = read_all(fd, buf);
    let closed = close(fd);
    let len = result?;
    closed?;
    core::str::from_utf8(&buf[..len]).map_err(|_| EINVAL)
}

fn read_all(fd: usize, buf: &mut [u8]) -> Result<usize> {
    let mut len = 0;
    while len < buf.len() {
        match read(fd, &mut buf[len..]) {
            Ok(0) => return Ok(len),
            Ok(n) => len += n,
            Err(EINTR) => continue,
            Err(errno) => return Err(errno),
        }
    }
    loop {
        match read(fd, &mut [0]) {
            Ok(0) => return Ok(len),
            Ok(_) => return Err(E2BIG),
            Err(EINTR) => continue,
            Err(errno) => return Err(errno),
        }
    }
}

pub fn contest_read_only(buf: &mut [u8]) -> Result<Option<bool>> {
    for line in read_text(c"/proc/mounts", buf)?.lines() {
        let mut fields = line.split_ascii_whitespace();
        if fields.nth(1) != Some("/mnt/contest") {
            continue;
        }
        let options = fields.nth(1).ok_or(EINVAL)?;
        match options.split(',').find(|opt| matches!(*opt, "ro" | "rw")) {
            Some("ro") => return Ok(Some(true)),
            Some("rw") => return Ok(Some(false)),
            _ => return Err(EINVAL),
        }
    }
    Ok(None)
}

/// Compose a NUL-terminated path in caller-provided storage.
pub fn path<'a>(buf: &'a mut [u8], parts: &[&[u8]]) -> Result<&'a CStr> {
    let mut end = 0;
    for part in parts {
        let start = end;
        end += part.len();
        buf.get_mut(start..end).ok_or(E2BIG)?.copy_from_slice(part);
    }
    *buf.get_mut(end).ok_or(E2BIG)? = 0;
    CStr::from_bytes_with_nul(&buf[..=end]).map_err(|_| EINVAL)
}
