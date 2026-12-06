use crate::common::{fs, syscall::*};
use core::ffi::CStr;

pub struct Error {
    pub step: &'static str,
    pub errno: i32,
}

type SetupResult<T> = core::result::Result<T, Error>;

fn step<T>(name: &'static str, result: Result<T>) -> SetupResult<T> {
    result.map_err(|errno| Error { step: name, errno })
}

fn tmpfs(target: &CStr, name: &'static str) -> SetupResult<()> {
    step(name, mount(Some(c"tmpfs"), target, Some(c"tmpfs"), 0))?;
    Ok(())
}

fn bind_file(
    source: &CStr,
    target: &CStr,
    create: &'static str,
    bind: &'static str,
) -> SetupResult<()> {
    step(create, fs::create_empty_file(target, 0o755))?;
    step(bind, mount(Some(source), target, None, MS_BIND))?;
    Ok(())
}

pub fn setup(suite: &CStr) -> SetupResult<()> {
    step("unshare(CLONE_NEWNS)", unshare(CLONE_NEWNS))?;
    step(
        "make / private",
        mount(None, c"/", None, MS_PRIVATE | MS_REC),
    )?;
    tmpfs(c"/tmp", "mount tmpfs /tmp")?;
    tmpfs(c"/dev/shm", "mount tmpfs /dev/shm")?;
    tmpfs(c"/var/tmp", "mount tmpfs /var/tmp")?;

    for (source, target, stat, bind) in [
        (
            c"/mnt/contest/musl",
            c"/musl",
            "stat /mnt/contest/musl",
            "bind /musl",
        ),
        (
            c"/mnt/contest/glibc",
            c"/glibc",
            "stat /mnt/contest/glibc",
            "bind /glibc",
        ),
    ] {
        if step(stat, fs::path_exists(source))? {
            step(bind, mount(Some(source), target, None, MS_BIND))?;
        }
    }

    if suite == c"glibc" {
        step(
            "bind glibc /lib",
            mount(Some(c"/mnt/contest/glibc/lib"), c"/lib", None, MS_BIND),
        )?;
        step(
            "remount glibc /lib ro",
            mount(None, c"/lib", None, MS_REMOUNT | MS_BIND | MS_RDONLY),
        )?;
    } else {
        musl_lib()?;
    }

    tmpfs(c"/bin", "mount tmpfs /bin")?;
    let mut source = [0; 64];
    let source = step(
        "build busybox source path",
        fs::path(
            &mut source,
            &[b"/mnt/contest/", suite.to_bytes(), b"/busybox"],
        ),
    )?;
    bind_file(
        source,
        c"/bin/busybox",
        "create /bin/busybox",
        "bind /bin/busybox",
    )?;

    for applet in APPLETS.split_ascii_whitespace() {
        let mut target = [0; 64];
        let target = step(
            "build busybox applet path",
            fs::path(&mut target, &[b"/bin/", applet.as_bytes()]),
        )?;
        step(
            "symlink busybox applet in /bin",
            symlink(c"busybox", target),
        )?;
    }
    Ok(())
}

fn musl_lib() -> SetupResult<()> {
    const MUSL_LIB: &CStr = c"/mnt/contest/musl/lib";
    const LIBC: &CStr = c"/mnt/contest/musl/lib/libc.so";
    const LIBC_TARGETS: &[&CStr] = &[
        c"libc.so",
        c"ld-musl-riscv64.so.1",
        c"ld-musl-riscv64-sf.so.1",
    ];

    tmpfs(c"/lib", "mount tmpfs /lib")?;
    let mode = step("stat musl libc.so", fs::stat_mode(LIBC))?;
    if mode & S_IFMT != S_IFREG {
        return Err(Error {
            step: "validate musl libc.so type",
            errno: EINVAL,
        });
    }
    for name in LIBC_TARGETS {
        let mut target = [0; 64];
        let target = step(
            "build musl loader path",
            fs::path(&mut target, &[b"/lib/", name.to_bytes()]),
        )?;
        bind_file(
            LIBC,
            target,
            "create musl loader mountpoint",
            "bind musl libc.so",
        )?;
    }

    let fd = step(
        "open musl lib directory",
        open(MUSL_LIB, O_RDONLY | O_DIRECTORY | O_CLOEXEC, 0),
    )?;
    let result = bind_musl_libraries(fd, LIBC_TARGETS);
    let closed = close(fd);
    result?;
    step("close musl lib directory", closed)?;

    // 官方盘 musl/basic 的 ELF 声明这个解释器，且不依赖 glibc 的其他库。
    // 精简镜像可只提供 musl，或在 musl/lib 中直接提供这个文件。
    let loader = c"/mnt/contest/glibc/lib/ld-linux-riscv64-lp64d.so.1";
    let target = c"/lib/ld-linux-riscv64-lp64d.so.1";
    if !step(
        "stat musl environment ELF interpreter",
        fs::path_exists(target),
    )? && step("stat contest ELF interpreter", fs::path_exists(loader))?
    {
        bind_file(
            loader,
            target,
            "create contest ELF interpreter mountpoint",
            "bind contest ELF interpreter",
        )?;
    }
    Ok(())
}

fn bind_musl_libraries(fd: usize, aliases: &[&CStr]) -> SetupResult<()> {
    let mut entries = [0; 4096];
    const NAME: usize = core::mem::offset_of!(LinuxDirent64, name);
    const RECLEN: usize = core::mem::offset_of!(LinuxDirent64, reclen);
    loop {
        let len = step(
            "getdents64 musl lib directory",
            getdents64(fd, &mut entries),
        )?;
        if len == 0 {
            return Ok(());
        }
        let mut batch = &entries[..len];
        while !batch.is_empty() {
            let (name, rest) = step(
                "parse musl lib dirent",
                (|| {
                    let size = batch.get(RECLEN..RECLEN + 2).ok_or(EIO)?;
                    let reclen = u16::from_ne_bytes([size[0], size[1]]) as usize;
                    let bytes = batch.get(NAME..reclen).ok_or(EIO)?;
                    let name = CStr::from_bytes_until_nul(bytes).map_err(|_| EIO)?;
                    Ok((name, &batch[reclen..]))
                })(),
            )?;
            batch = rest;
            if matches!(name.to_bytes(), b"." | b"..") || aliases.contains(&name) {
                continue;
            }
            let mut stat = Stat::default();
            step(
                "stat musl library entry",
                fstatat(fd, name, &mut stat, AT_SYMLINK_NOFOLLOW),
            )?;
            if stat.mode & S_IFMT != S_IFREG {
                continue;
            }
            let mut source = [0; 320];
            let mut target = [0; 264];
            let source = step(
                "build musl library source path",
                fs::path(&mut source, &[b"/mnt/contest/musl/lib/", name.to_bytes()]),
            )?;
            let target = step(
                "build musl library target path",
                fs::path(&mut target, &[b"/lib/", name.to_bytes()]),
            )?;
            bind_file(
                source,
                target,
                "create musl library mountpoint",
                "bind musl library",
            )?;
        }
    }
}

const APPLETS: &str = "\
sh ash basename dirname echo cat cp mv rm mkdir rmdir ln ls chmod chown chgrp touch \
grep egrep fgrep sed awk cut tr wc sort uniq head tail find xargs expr test [ [[ true \
false sleep usleep kill killall ps pwd uname date env printf dd tar gzip gunzip zcat \
more less vi id whoami hostname mount umount df du free top ip ifconfig ping netstat \
route seq stat readlink realpath md5sum sha256sum cmp diff tee yes nohup nice od hexdump \
strings which mktemp sync dmesg sysctl";
