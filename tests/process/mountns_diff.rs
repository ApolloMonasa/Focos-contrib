//! 在 FocOS 与参考 RISC-V Linux 上运行同一静态 ELF，验证 MountNamespace、MS_BIND 与脚本执行边界。
#![no_std]
#![no_main]

use core::arch::asm;
use core::ffi::{CStr, c_char};
use core::fmt::{self, Write};
use core::ptr;

const AT_FDCWD: usize = (-100isize) as usize;
const AT_SYMLINK_NOFOLLOW: usize = 0x100;
const O_RDONLY: usize = 0;
const O_WRONLY: usize = 1;
const O_RDWR: usize = 2;
const O_CREAT: usize = 0o100;
const O_TRUNC: usize = 0o1000;
const O_NOFOLLOW: usize = 0o400000;
const O_DIRECTORY: usize = 0o200000;
const O_PATH: usize = 0o10000000;
const O_CLOEXEC: usize = 0o2000000;

const MS_RDONLY: usize = 1;
const MS_REMOUNT: usize = 0x20;
const MS_BIND: usize = 0x1000;
const MS_PRIVATE: usize = 1 << 18;
const MS_REC: usize = 0x4000;

const CLONE_FS: usize = 0x0000_0200;
const CLONE_FILES: usize = 0x0000_0400;
const CLONE_NEWNS: usize = 0x0002_0000;
const SIGCHLD: usize = 17;

const PROT_READ: usize = 1;
const PROT_WRITE: usize = 2;
const MAP_SHARED: usize = 1;

const NR_GETCWD: usize = 17;
const NR_DUP3: usize = 24;
const NR_MKDIRAT: usize = 34;
const NR_UNLINKAT: usize = 35;
const NR_LINKAT: usize = 37;
const NR_SYMLINKAT: usize = 36;
const NR_UMOUNT2: usize = 39;
const NR_MOUNT: usize = 40;
const NR_FACCESSAT: usize = 48;
const NR_CHDIR: usize = 49;
const NR_FCHDIR: usize = 50;
const NR_FCHMOD: usize = 52;
const NR_FCHOWNAT: usize = 54;
const NR_OPENAT: usize = 56;
const NR_CLOSE: usize = 57;
const NR_READ: usize = 63;
const NR_WRITE: usize = 64;
const NR_PREAD64: usize = 67;
const NR_PWRITE64: usize = 68;
const NR_READLINKAT: usize = 78;
const NR_NEWFSTATAT: usize = 79;
const NR_EXIT: usize = 93;
const NR_EXIT_GROUP: usize = 94;
const NR_UNSHARE: usize = 97;
const NR_SETRESUID: usize = 147;
const NR_SETRESGID: usize = 149;
const NR_MUNMAP: usize = 215;
const NR_CLONE: usize = 220;
const NR_EXECVE: usize = 221;
const NR_MMAP: usize = 222;
const NR_WAIT4: usize = 260;
const NR_RENAMEAT2: usize = 276;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Timespec {
    sec: i64,
    nsec: i64,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Stat {
    dev: u64,
    ino: u64,
    mode: u32,
    nlink: u32,
    uid: u32,
    gid: u32,
    rdev: u64,
    pad1: u64,
    size: i64,
    blksize: i32,
    pad2: i32,
    blocks: i64,
    atime: Timespec,
    mtime: Timespec,
    ctime: Timespec,
    unused: [u32; 2],
}

core::arch::global_asm!(
    ".section .text.entry, \"ax\"",
    ".globl _start",
    "_start:",
    "mv a0, sp",
    "tail main_entry",
);

fn sc(n: usize, a0: usize, a1: usize, a2: usize, a3: usize, a4: usize, a5: usize) -> isize {
    let out: isize;
    // SAFETY: Caller supplies valid Linux RISC-V syscall arguments.
    unsafe {
        asm!(
            "ecall",
            in("a7") n,
            inlateout("a0") a0 => out,
            in("a1") a1,
            in("a2") a2,
            in("a3") a3,
            in("a4") a4,
            in("a5") a5,
            options(nostack),
        );
    }
    out
}

struct Serial;

impl Write for Serial {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let mut bytes = s.as_bytes();
        while !bytes.is_empty() {
            let n = sc(NR_WRITE, 1, bytes.as_ptr() as usize, bytes.len(), 0, 0, 0);
            if n <= 0 {
                return Err(fmt::Error);
            }
            bytes = &bytes[n as usize..];
        }
        Ok(())
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    let _ = writeln!(Serial, "MOUNTNS_DIFF_FAILED\n{info}");
    exit(1);
}

fn exit(code: i32) -> ! {
    let _ = sc(NR_EXIT_GROUP, code as usize, 0, 0, 0, 0, 0);
    let _ = sc(NR_EXIT, code as usize, 0, 0, 0, 0, 0);
    loop {
        core::hint::spin_loop();
    }
}

fn case(name: &str, value: isize) {
    writeln!(Serial, "CASE {name} = {value}").unwrap();
}

fn openat(path: &CStr, flags: usize, mode: usize) -> isize {
    open_from(AT_FDCWD, path, flags, mode)
}

fn open_from(dir: usize, path: &CStr, flags: usize, mode: usize) -> isize {
    sc(NR_OPENAT, dir, path.as_ptr() as usize, flags, mode, 0, 0)
}

fn close(fd: usize) -> isize {
    sc(NR_CLOSE, fd, 0, 0, 0, 0, 0)
}

fn mkdir(path: &CStr, mode: usize) -> isize {
    sc(NR_MKDIRAT, AT_FDCWD, path.as_ptr() as usize, mode, 0, 0, 0)
}

fn symlink(target: &CStr, linkpath: &CStr) -> isize {
    sc(
        NR_SYMLINKAT,
        target.as_ptr() as usize,
        AT_FDCWD,
        linkpath.as_ptr() as usize,
        0,
        0,
        0,
    )
}

fn mount(src: Option<&CStr>, dst: &CStr, fstype: Option<&CStr>, flags: usize) -> isize {
    let s = src.map_or(0, |p| p.as_ptr() as usize);
    let f = fstype.map_or(0, |p| p.as_ptr() as usize);
    sc(NR_MOUNT, s, dst.as_ptr() as usize, f, flags, 0, 0)
}

fn umount2(dst: &CStr, flags: usize) -> isize {
    sc(NR_UMOUNT2, dst.as_ptr() as usize, flags, 0, 0, 0, 0)
}

fn chdir(path: &CStr) -> isize {
    sc(NR_CHDIR, path.as_ptr() as usize, 0, 0, 0, 0, 0)
}

fn stat_at(path: &CStr, flags: usize) -> Result<Stat, isize> {
    let mut st = Stat::default();
    let rc = sc(
        NR_NEWFSTATAT,
        AT_FDCWD,
        path.as_ptr() as usize,
        (&raw mut st) as usize,
        flags,
        0,
        0,
    );
    if rc < 0 { Err(rc) } else { Ok(st) }
}

fn write_file(path: &CStr, data: &[u8], mode: usize) {
    let fd = openat(path, O_CREAT | O_WRONLY | O_TRUNC | O_CLOEXEC, mode);
    assert!(fd >= 0, "open for write failed: {path:?} -> {fd}");
    let fd = fd as usize;
    let mut rest = data;
    while !rest.is_empty() {
        let n = sc(NR_WRITE, fd, rest.as_ptr() as usize, rest.len(), 0, 0, 0);
        assert!(n > 0, "write failed: {n}");
        rest = &rest[n as usize..];
    }
    assert_eq!(close(fd), 0);
}

fn read_file<'a>(path: &CStr, buf: &'a mut [u8]) -> Result<&'a [u8], isize> {
    let fd = openat(path, O_RDONLY | O_CLOEXEC, 0);
    if fd < 0 {
        return Err(fd);
    }
    let fd = fd as usize;
    let mut total = 0;
    while total < buf.len() {
        let n = sc(
            NR_READ,
            fd,
            buf[total..].as_mut_ptr() as usize,
            buf.len() - total,
            0,
            0,
            0,
        );
        if n < 0 {
            let _ = close(fd);
            return Err(n);
        }
        if n == 0 {
            break;
        }
        total += n as usize;
    }
    assert_eq!(close(fd), 0);
    Ok(&buf[..total])
}

fn clone_child(flags: usize) -> isize {
    sc(NR_CLONE, flags, 0, 0, 0, 0, 0)
}

fn reap_code(pid: isize) -> i32 {
    assert!(pid > 0, "invalid child pid {pid}");
    let mut status = 0i32;
    let rc = sc(
        NR_WAIT4,
        pid as usize,
        (&raw mut status) as usize,
        0,
        0,
        0,
        0,
    );
    assert_eq!(rc, pid);
    assert_eq!(status & 0x7f, 0, "child killed by signal: {status:#x}");
    (status >> 8) & 0xff
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn drop_to_nobody() {
    assert_eq!(sc(NR_SETRESGID, 65534, 65534, 65534, 0, 0, 0), 0);
    assert_eq!(sc(NR_SETRESUID, 65534, 65534, 65534, 0, 0, 0), 0);
}

fn memfree_kib() -> usize {
    let mut buf = [0u8; 2048];
    let bytes = read_file(c"/proc/meminfo", &mut buf).expect("read /proc/meminfo");
    let text = core::str::from_utf8(bytes).expect("utf8 /proc/meminfo");
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemFree:") {
            let digits = rest.split_ascii_whitespace().next().expect("MemFree value");
            return digits.parse::<usize>().expect("MemFree integer");
        }
    }
    panic!("MemFree missing in /proc/meminfo");
}

fn handle_mini_sh(script: &CStr) -> ! {
    let mut buf = [0u8; 512];
    let data = match read_file(script, &mut buf) {
        Ok(bytes) => bytes,
        Err(_) => exit(127),
    };
    let text = core::str::from_utf8(data).unwrap_or("");
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("echo ") {
            writeln!(Serial, "{rest}").unwrap();
        } else {
            exit(2);
        }
    }
    exit(0);
}

fn prepare_environment() {
    if openat(c"/proc/mounts", O_RDONLY | O_CLOEXEC, 0) == -2 {
        assert_eq!(mount(Some(c"proc"), c"/proc", Some(c"proc"), 0), 0);
    } else {
        let fd = openat(c"/proc/mounts", O_RDONLY | O_CLOEXEC, 0);
        assert!(fd >= 0);
        assert_eq!(close(fd as usize), 0);
    }
    let dev_null = openat(c"/dev/null", O_RDONLY | O_CLOEXEC, 0);
    if dev_null == -2 {
        assert_eq!(mount(Some(c"devtmpfs"), c"/dev", Some(c"devtmpfs"), 0), 0);
    } else {
        assert!(dev_null >= 0);
        assert_eq!(close(dev_null as usize), 0);
    }
    let _ = mount(None, c"/", None, MS_PRIVATE | MS_REC);
    assert_eq!(mount(Some(c"tmpfs"), c"/work", Some(c"tmpfs"), 0), 0);
    for dir in [
        c"/work/src_parent",
        c"/work/src_parent/src_dir",
        c"/work/dst_parent",
        c"/work/dst_parent/bound",
        c"/work/shared_dst",
        c"/work/isolated_dst",
        c"/work/both_dst",
        c"/work/pre_unshare",
        c"/work/post_unshare",
        c"/work/dir_bind",
        c"/work/busy_bind",
        c"/work/ephemeral",
        c"/work/exec_view",
        c"/work/leak_check",
    ] {
        assert_eq!(mkdir(dir, 0o755), 0);
    }
    write_file(c"/work/src_parent/src_dir/hello", b"hello-v1", 0o755);
    write_file(c"/work/src_parent/wrong_marker", b"wrong", 0o644);
    write_file(c"/work/dst_parent/parent_marker", b"right", 0o644);
    write_file(c"/work/file_target", b"", 0o600);
}

fn check_namespace_sharing_and_isolation() {
    // 1. fork 共享父进程的 MountNamespace。
    let pid = clone_child(SIGCHLD);
    if pid == 0 {
        assert_eq!(
            mount(
                Some(c"/work/src_parent/src_dir"),
                c"/work/shared_dst",
                None,
                MS_BIND,
            ),
            0
        );
        exit(0);
    }
    assert_eq!(reap_code(pid), 0);
    let mut buf = [0u8; 64];
    let shared_ok = read_file(c"/work/shared_dst/hello", &mut buf) == Ok(b"hello-v1")
        && umount2(c"/work/shared_dst", 0) == 0;
    case("fork_shares_mount_ns", isize::from(shared_ok));

    // 2. clone(CLONE_NEWNS) 新挂载与父命名空间隔离。
    let pid = clone_child(CLONE_NEWNS | SIGCHLD);
    if pid == 0 {
        assert_eq!(
            mount(
                Some(c"/work/src_parent/src_dir"),
                c"/work/isolated_dst",
                None,
                MS_BIND,
            ),
            0
        );
        let mut child_buf = [0u8; 2048];
        assert_eq!(
            read_file(c"/work/isolated_dst/hello", &mut child_buf[..64]),
            Ok(&b"hello-v1"[..])
        );
        let mounts = read_file(c"/proc/self/mounts", &mut child_buf).unwrap();
        assert!(contains_subslice(mounts, b" /work/isolated_dst "));
        exit(0);
    }
    assert_eq!(reap_code(pid), 0);
    let mut mounts_buf = [0u8; 2048];
    let parent_mounts = read_file(c"/proc/self/mounts", &mut mounts_buf).unwrap();
    let isolated_mount_ok = read_file(c"/work/isolated_dst/hello", &mut buf) == Err(-2)
        && !contains_subslice(parent_mounts, b" /work/isolated_dst ");
    case("clone_newns_isolates_mount", isize::from(isolated_mount_ok));

    // 3. clone(CLONE_NEWNS) 子命名空间卸载不影响父命名空间已有挂载。
    assert_eq!(
        mount(
            Some(c"/work/src_parent/src_dir"),
            c"/work/both_dst",
            None,
            MS_BIND,
        ),
        0
    );
    let pid = clone_child(CLONE_NEWNS | SIGCHLD);
    if pid == 0 {
        assert_eq!(umount2(c"/work/both_dst", 0), 0);
        let mut child_buf = [0u8; 32];
        assert_eq!(read_file(c"/work/both_dst/hello", &mut child_buf), Err(-2));
        exit(0);
    }
    assert_eq!(reap_code(pid), 0);
    let isolated_umount_ok = read_file(c"/work/both_dst/hello", &mut buf) == Ok(b"hello-v1")
        && umount2(c"/work/both_dst", 0) == 0;
    case(
        "clone_newns_isolates_umount",
        isize::from(isolated_umount_ok),
    );

    // 4. unshare(CLONE_NEWNS) 前挂载共享、后挂载隔离，且隐式解除 CLONE_FS 共享。
    assert_eq!(chdir(c"/"), 0);
    let pid = clone_child(CLONE_FS | SIGCHLD);
    if pid == 0 {
        assert_eq!(
            mount(
                Some(c"/work/src_parent/src_dir"),
                c"/work/pre_unshare",
                None,
                MS_BIND,
            ),
            0
        );
        assert_eq!(sc(NR_UNSHARE, CLONE_NEWNS, 0, 0, 0, 0, 0), 0);
        assert_eq!(chdir(c"/work/src_parent"), 0);
        assert_eq!(
            mount(
                Some(c"/work/src_parent/src_dir"),
                c"/work/post_unshare",
                None,
                MS_BIND,
            ),
            0
        );
        let mut child_buf = [0u8; 32];
        assert_eq!(
            read_file(c"/work/post_unshare/hello", &mut child_buf),
            Ok(&b"hello-v1"[..])
        );
        exit(0);
    }
    assert_eq!(reap_code(pid), 0);
    let mut cwd_buf = [0u8; 64];
    let cwd_len = sc(
        NR_GETCWD,
        cwd_buf.as_mut_ptr() as usize,
        cwd_buf.len(),
        0,
        0,
        0,
        0,
    );
    let unshare_vis_ok = cwd_len == 2
        && &cwd_buf[..2] == b"/\0"
        && read_file(c"/work/pre_unshare/hello", &mut buf) == Ok(b"hello-v1")
        && read_file(c"/work/post_unshare/hello", &mut buf) == Err(-2)
        && umount2(c"/work/pre_unshare", 0) == 0;
    case(
        "unshare_before_shared_after_isolated",
        isize::from(unshare_vis_ok),
    );
}

fn check_unshare_and_errno_edges() {
    case("unshare_zero_noop", sc(NR_UNSHARE, 0, 0, 0, 0, 0, 0));

    let pid = clone_child(SIGCHLD);
    if pid == 0 {
        let first = sc(NR_UNSHARE, CLONE_NEWNS, 0, 0, 0, 0, 0);
        let second = sc(NR_UNSHARE, CLONE_NEWNS, 0, 0, 0, 0, 0);
        assert_eq!((first, second), (0, 0));
        exit(0);
    }
    case(
        "unshare_repeated_twice",
        if reap_code(pid) == 0 { 0 } else { -1 },
    );

    let pid = clone_child(CLONE_NEWNS | SIGCHLD);
    if pid == 0 {
        assert_eq!(
            mount(
                Some(c"/work/src_parent/src_dir"),
                c"/work/shared_dst",
                None,
                MS_BIND,
            ),
            0
        );
        let bad = sc(NR_UNSHARE, CLONE_NEWNS | (1usize << 62), 0, 0, 0, 0, 0);
        let mut buf = [0u8; 32];
        assert_eq!(
            read_file(c"/work/shared_dst/hello", &mut buf),
            Ok(&b"hello-v1"[..])
        );
        exit(if bad == -22 { 0 } else { 1 });
    }
    case(
        "unshare_bad_flag_atomic",
        if reap_code(pid) == 0 { -22 } else { 0 },
    );

    case(
        "root_clone_newns_with_fs_einval",
        clone_child(CLONE_NEWNS | CLONE_FS | SIGCHLD),
    );

    // 非特权子进程集中校验错误码优先级与 EPERM。
    let pid = clone_child(SIGCHLD);
    if pid == 0 {
        drop_to_nobody();
        case(
            "unpriv_clone_newns_with_fs_einval_before_eperm",
            clone_child(CLONE_NEWNS | CLONE_FS | SIGCHLD),
        );
        case(
            "unpriv_clone_newns_eperm",
            clone_child(CLONE_NEWNS | SIGCHLD),
        );
        case(
            "unpriv_unshare_bad_flag_einval_before_eperm",
            sc(NR_UNSHARE, CLONE_NEWNS | (1usize << 62), 0, 0, 0, 0, 0),
        );
        case(
            "unpriv_unshare_newns_eperm",
            sc(NR_UNSHARE, CLONE_NEWNS, 0, 0, 0, 0, 0),
        );
        case(
            "unpriv_unshare_fs_ok",
            sc(NR_UNSHARE, CLONE_FS, 0, 0, 0, 0, 0),
        );
        case(
            "unpriv_mount_bind_eperm",
            mount(
                Some(c"/work/src_parent/src_dir"),
                c"/work/dir_bind",
                None,
                MS_BIND,
            ),
        );
        case("unpriv_umount_eperm", umount2(c"/work", 0));
        exit(0);
    }
    assert_eq!(reap_code(pid), 0);

    case(
        "bind_null_source_einval",
        mount(None, c"/work/dir_bind", None, MS_BIND),
    );
    case(
        "bind_empty_source_einval",
        mount(Some(c""), c"/work/dir_bind", None, MS_BIND),
    );
    case(
        "bind_missing_source_enoent",
        mount(
            Some(c"/work/no_such_node"),
            c"/work/dir_bind",
            None,
            MS_BIND,
        ),
    );
    case(
        "bind_dir_onto_file_enotdir",
        mount(
            Some(c"/work/src_parent/src_dir"),
            c"/work/file_target",
            None,
            MS_BIND,
        ),
    );
    case(
        "bind_file_onto_dir_enotdir",
        mount(
            Some(c"/work/src_parent/src_dir/hello"),
            c"/work/dir_bind",
            None,
            MS_BIND,
        ),
    );
}

fn check_bind_semantics_and_symlinks() {
    assert_eq!(
        mount(
            Some(c"/work/src_parent/src_dir"),
            c"/work/dir_bind",
            None,
            MS_BIND,
        ),
        0
    );
    let src_stat = stat_at(c"/work/src_parent/src_dir/hello", 0).unwrap();
    let dst_stat = stat_at(c"/work/dir_bind/hello", 0).unwrap();
    write_file(c"/work/dir_bind/hello", b"HELLO-V2", 0o755);

    let map_fd = openat(c"/work/dir_bind/hello", O_RDWR | O_CLOEXEC, 0);
    assert!(map_fd >= 0);
    let addr = sc(
        NR_MMAP,
        0,
        4096,
        PROT_READ | PROT_WRITE,
        MAP_SHARED,
        map_fd as usize,
        0,
    );
    assert!(addr > 0);
    // SAFETY: Valid 4096-byte MAP_SHARED mapping of an 8-byte file.
    unsafe {
        (addr as *mut u8).write_volatile(b'M');
    }
    assert_eq!(sc(NR_MUNMAP, addr as usize, 4096, 0, 0, 0, 0), 0);
    assert_eq!(close(map_fd as usize), 0);

    let mut buf = [0u8; 64];
    let dir_bind_ok = src_stat.ino == dst_stat.ino
        && read_file(c"/work/src_parent/src_dir/hello", &mut buf) == Ok(b"MELLO-V2");
    case("dir_bind_shared_inode_and_mmap", isize::from(dir_bind_ok));

    // 只读重挂载 bind mount 不影响源目录可写性。
    assert_eq!(
        mount(
            None,
            c"/work/dir_bind",
            None,
            MS_REMOUNT | MS_BIND | MS_RDONLY,
        ),
        0
    );
    let ro_err = openat(c"/work/dir_bind/hello", O_WRONLY | O_CLOEXEC, 0);
    let rw_src = openat(c"/work/src_parent/src_dir/hello", O_WRONLY | O_CLOEXEC, 0);
    if rw_src >= 0 {
        assert_eq!(close(rw_src as usize), 0);
    }
    let remount_ro_ok = ro_err == -30 && rw_src >= 0 && umount2(c"/work/dir_bind", 0) == 0;
    case(
        "remount_bind_ro_preserves_source_rw",
        isize::from(remount_ro_ok),
    );

    // 单文件 MS_BIND：同 inode、模式透传、末尾斜杠 ENOTDIR、卸载恢复宿主空文件。
    let host_before = stat_at(c"/work/file_target", AT_SYMLINK_NOFOLLOW).unwrap();
    assert_eq!(
        mount(
            Some(c"/work/src_parent/src_dir/hello"),
            c"/work/file_target",
            None,
            MS_BIND,
        ),
        0
    );
    let bound_stat = stat_at(c"/work/file_target", AT_SYMLINK_NOFOLLOW).unwrap();
    let slash_err = stat_at(c"/work/file_target/", 0).err();
    let bound_read_ok = read_file(c"/work/file_target", &mut buf) == Ok(b"MELLO-V2");
    let umount_rc = umount2(c"/work/file_target", 0);
    let host_after = stat_at(c"/work/file_target", AT_SYMLINK_NOFOLLOW).unwrap();
    let file_bind_ok = bound_stat.ino == src_stat.ino
        && bound_stat.mode == src_stat.mode
        && slash_err == Some(-20)
        && bound_read_ok
        && umount_rc == 0
        && host_after.ino == host_before.ino
        && host_after.size == 0;
    case(
        "file_bind_shared_inode_and_umount",
        isize::from(file_bind_ok),
    );

    // bind mount 下的 `..` 回到挂载点父目录，且相对/绝对符号链接在当前命名空间解析。
    assert_eq!(
        mount(
            Some(c"/work/src_parent/src_dir"),
            c"/work/dst_parent/bound",
            None,
            MS_BIND,
        ),
        0
    );
    let dotdot_ok = read_file(c"/work/dst_parent/bound/../parent_marker", &mut buf) == Ok(b"right")
        && read_file(c"/work/dst_parent/bound/../wrong_marker", &mut buf) == Err(-2);
    case(
        "bind_dotdot_returns_to_mountpoint_parent",
        isize::from(dotdot_ok),
    );

    assert_eq!(
        symlink(c"../parent_marker", c"/work/src_parent/src_dir/rel_up"),
        0
    );
    assert_eq!(
        symlink(
            c"/work/dst_parent/bound/hello",
            c"/work/src_parent/src_dir/abs_self",
        ),
        0
    );
    let rel_via_bound = read_file(c"/work/dst_parent/bound/rel_up", &mut buf) == Ok(b"right");
    let rel_via_src = read_file(c"/work/src_parent/src_dir/rel_up", &mut buf) == Err(-2);
    let abs_via_bound = read_file(c"/work/dst_parent/bound/abs_self", &mut buf) == Ok(b"MELLO-V2");
    assert_eq!(umount2(c"/work/dst_parent/bound", 0), 0);
    case(
        "bind_relative_and_abs_symlinks",
        isize::from(rel_via_bound && rel_via_src && abs_via_bound),
    );
}

fn check_lifetime_exec_and_reclaim() {
    // 打开文件句柄占用挂载点 -> EBUSY；关闭后卸载成功。
    assert_eq!(
        mount(
            Some(c"/work/src_parent/src_dir"),
            c"/work/busy_bind",
            None,
            MS_BIND,
        ),
        0
    );
    let fd = openat(c"/work/busy_bind/hello", O_RDONLY | O_CLOEXEC, 0);
    assert!(fd >= 0);
    let busy_fd_rc = umount2(c"/work/busy_bind", 0);
    assert_eq!(close(fd as usize), 0);
    assert_eq!(umount2(c"/work/busy_bind", 0), 0);
    case("umount_busy_on_open_fd", busy_fd_rc);

    // cwd 位于挂载内 -> EBUSY；切回 `/` 后卸载成功。
    assert_eq!(
        mount(
            Some(c"/work/src_parent/src_dir"),
            c"/work/busy_bind",
            None,
            MS_BIND,
        ),
        0
    );
    assert_eq!(chdir(c"/work/busy_bind"), 0);
    let busy_cwd_rc = umount2(c"/work/busy_bind", 0);
    assert_eq!(chdir(c"/"), 0);
    assert_eq!(umount2(c"/work/busy_bind", 0), 0);
    case("umount_busy_on_cwd", busy_cwd_rc);

    // 历史 fd 生命周期：子进程 CLONE_NEWNS | CLONE_FILES 退出销毁命名空间后，仍被 fd 引用的挂载对象保持有效。
    const SHARED_FD: usize = 42;
    let pid = clone_child(CLONE_NEWNS | CLONE_FILES | SIGCHLD);
    if pid == 0 {
        assert_eq!(
            mount(Some(c"tmpfs"), c"/work/ephemeral", Some(c"tmpfs"), 0),
            0
        );
        let fd = openat(c"/work/ephemeral/ghost", O_CREAT | O_RDWR, 0o600);
        assert!(fd >= 0);
        let fd = fd as usize;
        assert_eq!(
            sc(NR_WRITE, fd, b"ghost-v1".as_ptr() as usize, 8, 0, 0, 0),
            8
        );
        if fd != SHARED_FD {
            assert_eq!(sc(NR_DUP3, fd, SHARED_FD, 0, 0, 0, 0), SHARED_FD as isize);
            assert_eq!(close(fd), 0);
        }
        exit(0);
    }
    assert_eq!(reap_code(pid), 0);
    let mut ghost_buf = [0u8; 16];
    let parent_missing = read_file(c"/work/ephemeral/ghost", &mut ghost_buf) == Err(-2);
    let r1 = sc(
        NR_PREAD64,
        SHARED_FD,
        ghost_buf.as_mut_ptr() as usize,
        8,
        0,
        0,
        0,
    );
    let read1_ok = r1 == 8 && &ghost_buf[..8] == b"ghost-v1";
    let w2 = sc(
        NR_PWRITE64,
        SHARED_FD,
        b"GHOST-V2".as_ptr() as usize,
        8,
        0,
        0,
        0,
    );
    let r2 = sc(
        NR_PREAD64,
        SHARED_FD,
        ghost_buf.as_mut_ptr() as usize,
        8,
        0,
        0,
        0,
    );
    let read2_ok = w2 == 8 && r2 == 8 && &ghost_buf[..8] == b"GHOST-V2";
    let closed_ok = close(SHARED_FD) == 0;
    case(
        "historical_fd_survives_ns_exit",
        isize::from(parent_missing && read1_ok && read2_ok && closed_ok),
    );

    // execve 保留当前进程的 MountNamespace。
    let pid = clone_child(CLONE_NEWNS | SIGCHLD);
    if pid == 0 {
        assert_eq!(
            mount(
                Some(c"/work/src_parent/src_dir"),
                c"/work/exec_view",
                None,
                MS_BIND,
            ),
            0
        );
        let argv = [c"/init".as_ptr(), c"exec-ns-probe".as_ptr(), ptr::null()];
        let envp = [c"PATH=/bin".as_ptr(), ptr::null()];
        let rc = sc(
            NR_EXECVE,
            c"/init".as_ptr() as usize,
            argv.as_ptr() as usize,
            envp.as_ptr() as usize,
            0,
            0,
            0,
        );
        panic!("execve /init failed: {rc}");
    }
    let exec_code = reap_code(pid);
    let exec_ns_ok =
        exec_code == 55 && read_file(c"/work/exec_view/hello", &mut ghost_buf) == Err(-2);
    case("execve_preserves_mount_ns", isize::from(exec_ns_ok));

    // 多轮 CLONE_NEWNS + 私有 tmpfs 未显式卸载直接退出，验证命名空间与内存页回收无泄漏。
    let run_ephemeral_tmpfs_round = || {
        let pid = clone_child(CLONE_NEWNS | SIGCHLD);
        if pid == 0 {
            assert_eq!(
                mount(Some(c"tmpfs"), c"/work/leak_check", Some(c"tmpfs"), 0),
                0
            );
            let fd = openat(c"/work/leak_check/blob", O_CREAT | O_RDWR, 0o600);
            assert!(fd >= 0);
            let page = [0x5au8; 4096];
            for _ in 0..16 {
                assert_eq!(
                    sc(
                        NR_WRITE,
                        fd as usize,
                        page.as_ptr() as usize,
                        page.len(),
                        0,
                        0,
                        0
                    ),
                    4096
                );
            }
            // 故意不 close、不 unlink、不 umount2 直接退出！
            exit(0);
        }
        assert_eq!(reap_code(pid), 0);
    };
    run_ephemeral_tmpfs_round();
    let free_before = memfree_kib();
    for _ in 0..16 {
        run_ephemeral_tmpfs_round();
    }
    let free_after = memfree_kib();
    // 16 轮共写入 1024 KiB；若未回收则至少损失 >= 1024 KiB。
    let reclaimed = free_before.saturating_sub(free_after) < 256;
    case(
        "ns_exit_reclaims_unmounted_tmpfs_pages",
        isize::from(reclaimed),
    );
}

fn open_dir(path: &CStr, flags: usize) -> usize {
    let fd = openat(path, O_DIRECTORY | flags, 0);
    assert!(fd >= 0, "open directory {path:?}: {fd}");
    fd as usize
}

fn assert_cwd(expected: &CStr) {
    let mut buf = [0u8; 128];
    let len = sc(NR_GETCWD, buf.as_mut_ptr() as usize, buf.len(), 0, 0, 0, 0);
    assert_eq!(len, expected.to_bytes_with_nul().len() as isize);
    assert_eq!(&buf[..len as usize], expected.to_bytes_with_nul());
}

fn rename_at(old_dir: usize, from: &CStr, new_dir: usize, to: &CStr) -> isize {
    sc(
        NR_RENAMEAT2,
        old_dir,
        from.as_ptr() as usize,
        new_dir,
        to.as_ptr() as usize,
        0,
        0,
    )
}

fn unlink_at(dir: usize, path: &CStr) -> isize {
    sc(NR_UNLINKAT, dir, path.as_ptr() as usize, 0, 0, 0, 0)
}

fn check_cross_namespace_dirfds() {
    let mnt = c"/work/cross_mnt";
    assert_eq!(mkdir(mnt, 0o755), 0);
    assert_eq!(mount(Some(c"tmpfs"), mnt, Some(c"tmpfs"), 0), 0);
    assert_eq!(mkdir(c"/work/cross_mnt/sub", 0o755), 0);
    write_file(c"/work/cross_marker", b"parent", 0o644);
    assert_eq!(symlink(c"target", c"/work/cross_mnt/sub/link"), 0);
    let pid = clone_child(SIGCHLD);
    if pid == 0 {
        let dir = open_dir(mnt, O_RDONLY);
        let sub = open_dir(c"/work/cross_mnt/sub", O_RDONLY);
        let path_dir = open_dir(c"/work/cross_mnt/sub", O_PATH);
        let link = open_from(
            path_dir,
            c"link",
            O_PATH | O_NOFOLLOW | O_RDWR | O_CREAT | O_TRUNC,
            0,
        );
        assert!(link >= 0);
        let link = link as usize;
        assert_eq!(sc(NR_UNSHARE, CLONE_NEWNS, 0, 0, 0, 0, 0), 0);

        let fd = open_from(dir, c"dirfd_a", O_CREAT | O_RDWR, 0o644);
        assert!(fd >= 0);
        assert_eq!(close(fd as usize), 0);
        assert_eq!(openat(c"/dirfd_a", O_RDONLY, 0), -2);
        assert_eq!(
            rename_at(dir, c"dirfd_a", AT_FDCWD, c"/work/cross_mnt/a2"),
            -18
        );
        assert_eq!(rename_at(dir, c"dirfd_a", sub, c"a2"), 0);
        assert_eq!(
            sc(
                NR_LINKAT,
                sub,
                c"a2".as_ptr() as usize,
                AT_FDCWD,
                c"/work/cross_mnt/alias".as_ptr() as usize,
                0,
                0
            ),
            -18
        );
        assert_eq!(
            sc(
                NR_LINKAT,
                sub,
                c"a2".as_ptr() as usize,
                dir,
                c"alias".as_ptr() as usize,
                0,
                0
            ),
            0
        );
        assert_eq!(unlink_at(dir, c"alias"), 0);
        assert_eq!(rename_at(sub, c"link", sub, c"renamed"), 0);
        assert_eq!(umount2(mnt, 0), 0);
        let fd = open_from(path_dir, c"a2", O_RDONLY, 0);
        assert!(fd >= 0);
        assert_eq!(close(fd as usize), 0);
        assert_eq!(unlink_at(path_dir, c"a2"), 0);
        assert_eq!(open_from(sub, c"a2", O_RDONLY, 0), -2);
        let mut target = [0u8; 6];
        assert_eq!(
            sc(
                NR_READLINKAT,
                link,
                c"".as_ptr() as usize,
                target.as_mut_ptr() as usize,
                target.len(),
                0,
                0
            ),
            6
        );
        assert_eq!(&target, b"target");
        assert_eq!(
            sc(
                NR_FCHOWNAT,
                link,
                c"".as_ptr() as usize,
                123,
                456,
                0x1000,
                0
            ),
            0
        );
        let mut stat = Stat::default();
        assert_eq!(
            sc(
                NR_NEWFSTATAT,
                sub,
                c"renamed".as_ptr() as usize,
                &mut stat as *mut Stat as usize,
                AT_SYMLINK_NOFOLLOW,
                0,
                0
            ),
            0
        );
        assert_eq!((stat.uid, stat.gid), (123, 456));
        assert_eq!(close(link), 0);

        let fd = open_from(dir, c"../cross_marker", O_RDONLY, 0);
        assert!(fd >= 0);
        assert_eq!(close(fd as usize), 0);
        assert_eq!(sc(NR_FCHDIR, path_dir, 0, 0, 0, 0, 0), 0);
        assert_cwd(c"(unreachable)/work/cross_mnt/sub");
        exit(0);
    }
    assert_eq!(reap_code(pid), 0);
    case("cross_ns_dirfd_isolates_root_and_survives_umount", 1);
    assert_eq!(umount2(mnt, 0), 0);

    let pid = clone_child(SIGCHLD);
    if pid == 0 {
        assert_eq!(sc(NR_UNSHARE, CLONE_NEWNS, 0, 0, 0, 0, 0), 0);
        assert_eq!(mount(Some(c"tmpfs"), mnt, Some(c"tmpfs"), 0), 0);
        let orphan = open_dir(mnt, O_PATH);
        assert_eq!(sc(NR_UNSHARE, CLONE_NEWNS, 0, 0, 0, 0, 0), 0);
        assert_eq!(umount2(mnt, 0), 0);
        let fd = open_from(orphan, c"in_orphan", O_CREAT | O_RDWR, 0o644);
        assert!(fd >= 0);
        assert_eq!(close(fd as usize), 0);
        assert_eq!(open_from(orphan, c"../cross_marker", O_RDONLY, 0), -2);
        assert_eq!(sc(NR_FCHDIR, orphan, 0, 0, 0, 0, 0), 0);
        assert_cwd(c"(unreachable)/");
        exit(0);
    }
    assert_eq!(reap_code(pid), 0);
    case("orphan_ns_dirfd_detaches_dotdot_and_getcwd", 1);
}

fn check_overmount_and_read_only_devices() {
    let mnt = c"/work/over_mount";
    assert_eq!(mkdir(mnt, 0o755), 0);
    write_file(c"/work/over_mount/under", b"under", 0o644);
    let dir = open_dir(mnt, O_RDONLY);
    assert_eq!(mount(Some(c"tmpfs"), mnt, Some(c"tmpfs"), 0), 0);
    write_file(c"/work/over_mount/over", b"over", 0o644);
    let fd = open_from(dir, c"under", O_RDONLY, 0);
    assert!(fd >= 0);
    assert_eq!(close(fd as usize), 0);
    assert_eq!(open_from(dir, c"over", O_RDONLY, 0), -2);
    assert_eq!(close(dir), 0);
    assert_eq!(umount2(mnt, 0), 0);
    case("overmounted_dirfd_keeps_underlying_mount_view", 1);

    let dev = c"/work/ro_dev";
    let null = c"/work/ro_dev/null";
    assert_eq!(mkdir(dev, 0o755), 0);
    assert_eq!(mount(Some(c"/dev"), dev, None, MS_BIND), 0);
    assert_eq!(mount(None, dev, None, MS_REMOUNT | MS_BIND | MS_RDONLY), 0);
    let fd = openat(null, O_WRONLY, 0);
    assert!(fd >= 0);
    assert_eq!(
        sc(NR_WRITE, fd as usize, b"abc".as_ptr() as usize, 3, 0, 0, 0),
        3
    );
    assert_eq!(close(fd as usize), 0);
    let fd = openat(null, O_RDWR | O_TRUNC, 0);
    assert!(fd >= 0);
    assert_eq!(
        sc(
            NR_PWRITE64,
            fd as usize,
            b"abc".as_ptr() as usize,
            3,
            0,
            0,
            0
        ),
        3
    );
    assert_eq!(
        sc(NR_FACCESSAT, AT_FDCWD, null.as_ptr() as usize, 2, 0, 0, 0),
        0
    );
    assert_eq!(sc(NR_FCHMOD, fd as usize, 0o600, 0, 0, 0, 0), -30);
    assert_eq!(unlink_at(AT_FDCWD, null), -30);
    assert_eq!(close(fd as usize), 0);
    assert_eq!(umount2(dev, 0), 0);
    case("ro_bind_chardev_open_write_ok_metadata_erofs", 1);
}

fn check_script_invocation_contract() {
    case(
        "stat_bin_bash_enoent",
        stat_at(c"/bin/bash", AT_SYMLINK_NOFOLLOW)
            .err()
            .unwrap_or(0),
    );

    let envp = [c"PATH=/bin".as_ptr(), ptr::null()];
    let direct_ltp_argv = [c"/suite_probe/ltp_testcode.sh".as_ptr(), ptr::null()];
    case(
        "direct_exec_bash_shebang_enoent",
        sc(
            NR_EXECVE,
            c"/suite_probe/ltp_testcode.sh".as_ptr() as usize,
            direct_ltp_argv.as_ptr() as usize,
            envp.as_ptr() as usize,
            0,
            0,
            0,
        ),
    );

    let direct_basic_argv = [c"/suite_probe/basic/run-all.sh".as_ptr(), ptr::null()];
    case(
        "direct_exec_mode_0644_eacces",
        sc(
            NR_EXECVE,
            c"/suite_probe/basic/run-all.sh".as_ptr() as usize,
            direct_basic_argv.as_ptr() as usize,
            envp.as_ptr() as usize,
            0,
            0,
            0,
        ),
    );

    for (case_name, script) in [
        (
            "explicit_sh_bash_shebang_ok",
            c"/suite_probe/ltp_testcode.sh",
        ),
        ("explicit_sh_mode_0644_ok", c"/suite_probe/basic/run-all.sh"),
    ] {
        let pid = clone_child(SIGCHLD);
        if pid == 0 {
            let argv = [c"/bin/sh".as_ptr(), script.as_ptr(), ptr::null()];
            let rc = sc(
                NR_EXECVE,
                c"/bin/sh".as_ptr() as usize,
                argv.as_ptr() as usize,
                envp.as_ptr() as usize,
                0,
                0,
                0,
            );
            panic!("execve /bin/sh failed: {rc}");
        }
        let code = reap_code(pid);
        case(case_name, if code == 0 { 0 } else { -(code as isize) });
    }
}

#[unsafe(no_mangle)]
extern "C" fn main_entry(sp: *const usize) -> ! {
    // SAFETY: Linux entry stack starts with argc followed by argv pointers.
    let argc = unsafe { *sp };
    let arg = |idx: usize| -> &CStr {
        // SAFETY: idx < argc checked by caller.
        unsafe { CStr::from_ptr(*sp.add(1 + idx) as *const c_char) }
    };
    if argc >= 2 && arg(0).to_bytes().ends_with(b"sh") {
        handle_mini_sh(arg(1));
    }
    if argc == 2 && arg(1) == c"exec-ns-probe" {
        let mut buf = [0u8; 32];
        if read_file(c"/work/exec_view/hello", &mut buf) == Ok(b"MELLO-V2") {
            exit(55);
        }
        exit(56);
    }

    prepare_environment();
    check_namespace_sharing_and_isolation();
    check_unshare_and_errno_edges();
    check_bind_semantics_and_symlinks();
    check_lifetime_exec_and_reclaim();
    check_script_invocation_contract();
    check_cross_namespace_dirfds();
    check_overmount_and_read_only_devices();
    writeln!(Serial, "MOUNTNS_DIFF_DONE").unwrap();
    exit(0);
}
