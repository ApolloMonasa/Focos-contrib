//! 同一个静态 ELF 核对 FocOS 与 RISC-V Linux 的凭据和文件权限。
#![no_std]
#![no_main]

use core::arch::asm;
use core::ffi::{CStr, c_char};
use core::fmt::{self, Write};
use core::ptr;

const AT_FDCWD: usize = -100isize as usize;
const O_RDONLY: usize = 0;
const O_WRONLY: usize = 1;
const O_CREAT: usize = 0o100;
const O_EXCL: usize = 0o200;
const O_TRUNC: usize = 0o1000;
const O_CLOEXEC: usize = 0o2000000;
const ID_KEEP: usize = u32::MAX as usize;
const USER: usize = 1000;
const OTHER: usize = 2000;
const GROUP: usize = 300;
const BAD_PTR: usize = 0xdead_beef;

const NR_FINIT_MODULE: usize = 273;
const NR_GETPID: usize = 172;
const NR_FCHMODAT: usize = 53;
const NR_FCHMODAT2: usize = 452;
const NR_FACCESSAT: usize = 48;
const NR_FACCESSAT2: usize = 439;
const NR_GETRESUID: usize = 148;
const NR_GETRESGID: usize = 150;
const NR_GETGROUPS: usize = 158;
const NR_SETGROUPS: usize = 159;
const NR_FCHOWN: usize = 55;
const NR_WRITEV: usize = 66;
const NR_PWRITEV: usize = 70;
const NR_SENDFILE: usize = 71;
const NR_COPY_FILE_RANGE: usize = 285;
const NR_TRUNCATE: usize = 45;
const NR_FTRUNCATE: usize = 46;
const NR_UTIMENSAT: usize = 88;
const NR_UMASK: usize = 166;
const NR_PRCTL: usize = 167;
const NR_PIPE2: usize = 59;
const NR_CHDIR: usize = 49;
const NR_CLONE: usize = 220;
const NR_CLOSE: usize = 57;
const NR_EXECVE: usize = 221;
const NR_EXIT: usize = 93;
const NR_EXIT_GROUP: usize = 94;
const NR_FCHMOD: usize = 52;
const NR_FCHOWNAT: usize = 54;
const NR_FSTAT: usize = 80;
const NR_MEMFD_CREATE: usize = 279;
const NR_MKDIRAT: usize = 34;
const NR_MOUNT: usize = 40;
const NR_NEWFSTATAT: usize = 79;
const NR_OPENAT: usize = 56;
const NR_PWRITE64: usize = 68;
const NR_READ: usize = 63;
const NR_READLINKAT: usize = 78;
const NR_RENAMEAT2: usize = 276;
const NR_SETRESGID: usize = 149;
const NR_SETRESUID: usize = 147;
const NR_UNLINKAT: usize = 35;
const NR_WAIT4: usize = 260;
const NR_WRITE: usize = 64;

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
    let _ = writeln!(Serial, "CREDS_DAC_DIFF_FAILED\n{info}");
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

fn mount(src: Option<&CStr>, dst: &CStr, fstype: Option<&CStr>, flags: usize) -> isize {
    let s = src.map_or(0, |p| p.as_ptr() as usize);
    let f = fstype.map_or(0, |p| p.as_ptr() as usize);
    sc(NR_MOUNT, s, dst.as_ptr() as usize, f, flags, 0, 0)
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

fn ok(rc: isize) -> usize {
    assert!(rc >= 0, "unexpected syscall error: {rc}");
    rc as usize
}

fn open_result(path: &CStr, flags: usize, mode: usize) -> isize {
    let fd = openat(path, flags, mode);
    if fd < 0 { fd } else { close(fd as usize) }
}

fn chmod(path: &CStr, mode: usize) -> isize {
    sc(NR_FCHMODAT, AT_FDCWD, path.as_ptr() as usize, mode, 0, 0, 0)
}

fn chown(path: &CStr, uid: usize, gid: usize) -> isize {
    sc(
        NR_FCHOWNAT,
        AT_FDCWD,
        path.as_ptr() as usize,
        uid,
        gid,
        0,
        0,
    )
}

fn file(path: &CStr, uid: usize, gid: usize, mode: usize) {
    write_file(path, b"x", 0o600);
    assert_eq!(chown(path, uid, gid), 0);
    assert_eq!(chmod(path, mode), 0);
}

fn dir(path: &CStr, uid: usize, gid: usize, mode: usize) {
    assert_eq!(mkdir(path, 0o700), 0);
    assert_eq!(chown(path, uid, gid), 0);
    assert_eq!(chmod(path, mode), 0);
}

fn assert_mode(path: &CStr, mode: u32) {
    assert_eq!(stat_at(path, 0).unwrap().mode & 0o7777, mode, "{path:?}");
}

fn setgroups(groups: &[u32]) {
    assert_eq!(
        sc(
            NR_SETGROUPS,
            groups.len(),
            groups.as_ptr() as usize,
            0,
            0,
            0,
            0
        ),
        0
    );
}

fn drop_ids(uid: usize) {
    assert_eq!(sc(NR_SETRESGID, uid, uid, uid, 0, 0, 0), 0);
    assert_eq!(sc(NR_SETRESUID, uid, uid, uid, 0, 0, 0), 0);
}

fn as_user(uid: usize, groups: &[u32], check: impl FnOnce()) {
    let pid = clone_child(17);
    if pid == 0 {
        setgroups(groups);
        if uid != 0 {
            drop_ids(uid);
        }
        check();
        exit(0);
    }
    assert_eq!(reap_code(pid), 0);
}

fn prctl(option: usize, arg: usize) -> isize {
    sc(NR_PRCTL, option, arg, 0, 0, 0, 0)
}

fn ids(nr: usize) -> [u32; 3] {
    let mut out = [u32::MAX; 3];
    let p = out.as_mut_ptr();
    assert_eq!(
        sc(
            nr,
            p as usize,
            p.wrapping_add(1) as usize,
            p.wrapping_add(2) as usize,
            0,
            0,
            0
        ),
        0
    );
    out
}

fn check_groups() {
    as_user(USER, &[], || {
        for size in [70000, usize::MAX, 1, 0] {
            assert_eq!(sc(NR_SETGROUPS, size, BAD_PTR, 0, 0, 0, 0), -1);
        }
    });
    case("setgroups_unpriv_eperm_precedence", -1);

    let invalid = [u32::MAX];
    for (size, ptr, expected) in [
        (65537, BAD_PTR, -22),
        (usize::MAX, BAD_PTR, -22),
        (1, invalid.as_ptr() as usize, -22),
        (2, BAD_PTR, -14),
        (0, BAD_PTR, 0),
    ] {
        assert_eq!(sc(NR_SETGROUPS, size, ptr, 0, 0, 0, 0), expected);
    }
    let mut max_buf = [0u8; 16];
    assert_eq!(
        read_file(c"/proc/sys/kernel/ngroups_max", &mut max_buf),
        Ok(b"65536\n".as_slice())
    );
    check_status(b"0\t0\t0\t0", b"0\t0\t0\t0", b" ");
    setgroups(&[300, 100, 300, 200]);
    case("setgroups_root_validation_and_sort", 0);

    let mut groups = [0u32; 4];
    for (size, ptr, expected) in [
        (usize::MAX, BAD_PTR, -22),
        (0, BAD_PTR, 4),
        (3, BAD_PTR, -22),
        (4, groups.as_mut_ptr() as usize, 4),
    ] {
        assert_eq!(sc(NR_GETGROUPS, size, ptr, 0, 0, 0, 0), expected);
    }
    assert_eq!(groups, [100, 200, 300, 300]);
    case("getgroups_validation_and_dups", 4);

    as_user(0, &[300, 100, 300, 200], || {
        assert_eq!(sc(NR_SETRESGID, 1000, 2000, 3000, 0, 0, 0), 0);
        assert_eq!(sc(NR_SETRESUID, 1000, 2000, 3000, 0, 0, 0), 0);
        check_status(
            b"1000\t2000\t3000\t2000",
            b"1000\t2000\t3000\t2000",
            b"100 200 300 300 ",
        );
    });
    case("proc_status_empty_and_populated_creds", 0);
    setgroups(&[]);

    as_user(USER, &[GROUP as u32], || {
        sc(NR_UMASK, 0o077, 0, 0, 0, 0, 0);
        let fd = ok(sc(
            NR_MEMFD_CREATE,
            c"mfd-cred".as_ptr() as usize,
            1,
            0,
            0,
            0,
            0,
        ));
        let mut st = Stat::default();
        assert_eq!(sc(NR_FSTAT, fd, (&raw mut st) as usize, 0, 0, 0, 0), 0);
        assert_eq!(st.mode & 0o7777, 0o777);
        assert_eq!((st.uid, st.gid), (USER as u32, USER as u32));
        assert_eq!(sc(NR_FCHMOD, fd, 0o640, 0, 0, 0, 0), 0);
        assert_eq!(sc(NR_FCHOWN, fd, ID_KEEP, GROUP, 0, 0, 0), 0);
        assert_eq!(sc(NR_FCHOWN, fd, ID_KEEP, OTHER, 0, 0, 0), -1);
        let explicit = [
            Timespec { sec: 123, nsec: 0 },
            Timespec { sec: 456, nsec: 0 },
        ];
        assert_eq!(
            sc(NR_UTIMENSAT, fd, 0, explicit.as_ptr() as usize, 0, 0, 0),
            0
        );
        assert_eq!(sc(NR_FSTAT, fd, (&raw mut st) as usize, 0, 0, 0, 0), 0);
        assert_eq!(st.mode & 0o7777, 0o640);
        assert_eq!((st.uid, st.gid), (USER as u32, GROUP as u32));
        assert_eq!((st.atime.sec, st.mtime.sec), (123, 456));
        assert_eq!(close(fd), 0);
    });
    case("memfd_create_unpriv_owner_and_dac", 0);
}

fn proc_path(buf: &mut PathBuffer, pid: isize, entry: &str) {
    write!(buf, "/proc/{pid}/{entry}").unwrap();
}

struct PathBuffer {
    bytes: [u8; 96],
    len: usize,
}

impl PathBuffer {
    fn new() -> Self {
        Self {
            bytes: [0; 96],
            len: 0,
        }
    }

    fn as_cstr(&self) -> &CStr {
        CStr::from_bytes_with_nul(&self.bytes[..=self.len]).unwrap()
    }
}

impl Write for PathBuffer {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let end = self.len + s.len();
        if end >= self.bytes.len() {
            return Err(fmt::Error);
        }
        self.bytes[self.len..end].copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

fn check_status(uid: &[u8], gid: &[u8], groups: &[u8]) {
    let mut path = PathBuffer::new();
    proc_path(&mut path, sc(NR_GETPID, 0, 0, 0, 0, 0, 0), "status");
    for path in [c"/proc/self/status", path.as_cstr()] {
        let mut buf = [0u8; 8192];
        let status = read_file(path, &mut buf).unwrap();
        for (field, expected) in [
            (b"Uid:\t".as_slice(), uid),
            (b"Gid:\t", gid),
            (b"Groups:\t", groups),
        ] {
            assert_eq!(
                status
                    .split(|&b| b == b'\n')
                    .find_map(|line| line.strip_prefix(field)),
                Some(expected),
                "{path:?} field {field:?}",
            );
        }
    }
}

fn prepare_environment() {
    for (probe, fs, target) in [
        (c"/proc/mounts", c"proc", c"/proc"),
        (c"/dev/null", c"devtmpfs", c"/dev"),
    ] {
        match open_result(probe, O_RDONLY, 0) {
            -2 => assert_eq!(mount(Some(fs), target, Some(fs), 0), 0),
            rc => assert_eq!(rc, 0),
        }
    }

    match open_result(c"/proc/sys/fs/protected_regular", O_RDONLY, 0) {
        -2 => {}
        0 => {
            for (path, value) in [
                (c"/proc/sys/fs/protected_regular", b"1\n"),
                (c"/proc/sys/fs/suid_dumpable", b"0\n"),
            ] {
                let fd = ok(openat(path, O_WRONLY, 0));
                assert_eq!(
                    sc(NR_WRITE, fd, value.as_ptr() as usize, value.len(), 0, 0, 0),
                    2
                );
                assert_eq!(close(fd), 0);
                let mut buf = [0u8; 16];
                assert_eq!(read_file(path, &mut buf), Ok(value.as_slice()));
            }
        }
        rc => panic!("probe /proc/sys/fs/protected_regular: {rc}"),
    }
    sc(NR_UMASK, 0, 0, 0, 0, 0, 0);
    assert_eq!(mount(Some(c"tmpfs"), c"/tmp_work", Some(c"tmpfs"), 0), 0);
}

fn mount_ext4() {
    if open_result(c"/modules/ext4.ko", O_RDONLY, 0) == 0 {
        for path in [
            c"/modules/virtio_ring.ko",
            c"/modules/virtio.ko",
            c"/modules/virtio_mmio.ko",
            c"/modules/virtio_blk.ko",
            c"/modules/crc16.ko",
            c"/modules/mbcache.ko",
            c"/modules/jbd2.ko",
            c"/modules/ext4.ko",
        ] {
            let fd = ok(openat(path, O_RDONLY, 0));
            let rc = sc(NR_FINIT_MODULE, fd, c"".as_ptr() as usize, 0, 0, 0, 0);
            assert!(matches!(rc, 0 | -17), "load {path:?}: {rc}");
            assert_eq!(close(fd), 0);
        }
    }
    let dev = match open_result(c"/dev/vdb", O_RDONLY, 0) {
        0 => c"/dev/vdb",
        -2 => c"/dev/vda",
        rc => panic!("probe /dev/vdb: {rc}"),
    };
    assert_eq!(mount(Some(dev), c"/ext4_work", Some(c"ext4"), 0), 0);
}

fn copy_payload(path: &CStr, uid: usize, gid: usize, mode: usize) {
    let src = ok(openat(c"/init", O_RDONLY, 0));
    let dst = ok(openat(path, O_CREAT | O_WRONLY | O_EXCL, 0o600));
    let mut buf = [0u8; 4096];
    loop {
        let count = ok(sc(
            NR_READ,
            src,
            buf.as_mut_ptr() as usize,
            buf.len(),
            0,
            0,
            0,
        ));
        if count == 0 {
            break;
        }
        let mut rest = &buf[..count];
        while !rest.is_empty() {
            let n = sc(NR_WRITE, dst, rest.as_ptr() as usize, rest.len(), 0, 0, 0);
            assert!(n > 0, "copy payload: {n}");
            rest = &rest[n as usize..];
        }
    }
    assert_eq!(close(dst), 0);
    assert_eq!(close(src), 0);
    assert_eq!(chown(path, uid, gid), 0);
    assert_eq!(chmod(path, mode), 0);
}

fn exec(path: &CStr, arg: &CStr) -> isize {
    let argv = [path.as_ptr(), arg.as_ptr(), ptr::null()];
    let envp = [ptr::null::<c_char>()];
    sc(
        NR_EXECVE,
        path.as_ptr() as usize,
        argv.as_ptr() as usize,
        envp.as_ptr() as usize,
        0,
        0,
        0,
    )
}

fn auxv(sp: *const usize, key: usize) -> usize {
    // SAFETY: Linux entry stack has argc, argv[argc], NULL, envp[..], NULL, auxv pairs.
    unsafe {
        let argc = *sp;
        let mut p = sp.add(1 + argc + 1);
        while *p != 0 {
            p = p.add(1);
        }
        p = p.add(1);
        while *p != 0 {
            if *p == key {
                return *p.add(1);
            }
            p = p.add(2);
        }
    }
    panic!("missing auxv key {key}");
}

fn write_pt_interp_elf(path: &CStr, interp: &[u8], uid: usize, gid: usize, mode: usize) {
    let mut init_hdr = [0u8; 64];
    assert_eq!(read_file(c"/init", &mut init_hdr).unwrap().len(), 64);
    let mut elf = [0u8; 256];
    elf[0..16].copy_from_slice(&init_hdr[0..16]);
    elf[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
    elf[18..20].copy_from_slice(&243u16.to_le_bytes()); // EM_RISCV
    elf[20..24].copy_from_slice(&1u32.to_le_bytes());
    elf[24..32].copy_from_slice(&0x4000_00c0u64.to_le_bytes());
    elf[32..40].copy_from_slice(&64u64.to_le_bytes());
    elf[48..52].copy_from_slice(&init_hdr[48..52]); // preserve RISC-V ABI e_flags
    elf[52..54].copy_from_slice(&64u16.to_le_bytes());
    elf[54..56].copy_from_slice(&56u16.to_le_bytes());
    elf[56..58].copy_from_slice(&2u16.to_le_bytes());

    elf[64..68].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
    elf[68..72].copy_from_slice(&5u32.to_le_bytes()); // PF_R | PF_X
    elf[80..88].copy_from_slice(&0x4000_0000u64.to_le_bytes());
    elf[88..96].copy_from_slice(&0x4000_0000u64.to_le_bytes());
    elf[96..104].copy_from_slice(&256u64.to_le_bytes());
    elf[104..112].copy_from_slice(&256u64.to_le_bytes());
    elf[112..120].copy_from_slice(&0x1000u64.to_le_bytes());

    let n = interp.len() as u64;
    elf[120..124].copy_from_slice(&3u32.to_le_bytes()); // PT_INTERP
    elf[124..128].copy_from_slice(&4u32.to_le_bytes()); // PF_R
    elf[128..136].copy_from_slice(&208u64.to_le_bytes());
    elf[136..144].copy_from_slice(&0x4000_00d0u64.to_le_bytes());
    elf[144..152].copy_from_slice(&0x4000_00d0u64.to_le_bytes());
    elf[152..160].copy_from_slice(&n.to_le_bytes());
    elf[160..168].copy_from_slice(&n.to_le_bytes());
    elf[168..176].copy_from_slice(&1u64.to_le_bytes());

    elf[192..196].copy_from_slice(&0x0000_0513u32.to_le_bytes()); // li a0, 0
    elf[196..200].copy_from_slice(&0x05e0_0893u32.to_le_bytes()); // li a7, 94
    elf[200..204].copy_from_slice(&0x0000_0073u32.to_le_bytes()); // ecall
    elf[208..208 + interp.len()].copy_from_slice(interp);

    write_file(path, &elf, 0o600);
    assert_eq!(chown(path, uid, gid), 0);
    assert_eq!(chmod(path, mode), 0);
}

fn check_exec_payload(sp: *const usize, arg: &CStr) -> ! {
    let (uid, gid, euid, egid, dumpable, nnp) = match arg.to_bytes() {
        b"probe-suid" => (USER, USER, 0, USER, 0, 0),
        b"probe-sgid" => (USER, USER, USER, GROUP, 0, 0),
        b"probe-nnp" => (USER, USER, USER, USER, 1, 1),
        b"probe-normal" | b"probe-script" => (USER, USER, USER, USER, 1, 0),
        b"probe-xonly" => (USER, USER, USER, USER, 0, 0),
        b"probe-root" => (0, 0, 0, 0, 1, 0),
        _ => panic!("unknown exec probe: {arg:?}"),
    };
    let secure = usize::from(euid != uid || egid != gid);
    assert_eq!(ids(NR_GETRESUID), [uid as u32, euid as u32, euid as u32]);
    assert_eq!(ids(NR_GETRESGID), [gid as u32, egid as u32, egid as u32]);
    assert_eq!(auxv(sp, 11), uid);
    assert_eq!(auxv(sp, 12), euid);
    assert_eq!(auxv(sp, 13), gid);
    assert_eq!(auxv(sp, 14), egid);
    assert_eq!(auxv(sp, 23), secure);
    assert_eq!(prctl(3, 0), dumpable);
    assert_eq!(prctl(39, 0), nnp);
    let mut groups = [0u32; 2];
    assert_eq!(
        sc(NR_GETGROUPS, 2, groups.as_mut_ptr() as usize, 0, 0, 0, 0),
        2
    );
    assert_eq!(groups, [100, GROUP as u32]);
    exit(0);
}

fn check_exec() {
    for (path, mode) in [
        (c"/tmp_work/suid", 0o4755),
        (c"/tmp_work/sgid", 0o2755),
        (c"/tmp_work/sgid_no_x", 0o2745),
        (c"/tmp_work/both", 0o6755),
        (c"/tmp_work/plain", 0o755),
        (c"/tmp_work/xonly", 0o111),
        (c"/tmp_work/noexec", 0o644),
    ] {
        let gid = if path == c"/tmp_work/sgid_no_x" {
            OTHER
        } else {
            GROUP
        };
        copy_payload(path, 0, gid, mode);
    }
    write_file(
        c"/tmp_work/script",
        b"#!/tmp_work/plain probe-script\n",
        0o6755,
    );
    file(c"/tmp_work/not_elf", 0, 0, 0o755);
    file(c"/tmp_work/bind", 0, 0, 0o644);
    assert_eq!(
        mount(Some(c"/tmp_work/suid"), c"/tmp_work/bind", None, 0x1000),
        0
    );
    assert_eq!(mount(None, c"/tmp_work/bind", None, 0x1000 | 0x20 | 2), 0);

    let run = |uid, path, arg, before: fn()| {
        as_user(uid, &[100, GROUP as u32], || {
            before();
            panic!("exec {path:?}: {}", exec(path, arg));
        });
    };

    run(USER, c"/tmp_work/suid", c"probe-suid", || {});
    case("exec_suid_updates_euid_suid_preserves_ruid_groups", 0);
    run(USER, c"/tmp_work/sgid", c"probe-sgid", || {});
    case("exec_sgid_with_ixgrp_updates_egid_sgid", 0);
    run(USER, c"/tmp_work/sgid_no_x", c"probe-normal", || {});
    case("exec_sgid_without_ixgrp_ignored", 0);
    run(USER, c"/tmp_work/both", c"probe-nnp", || {
        assert_eq!(prctl(38, 1), 0)
    });
    case("exec_no_new_privs_blocks_suid_sgid", 0);
    run(USER, c"/tmp_work/bind", c"probe-normal", || {});
    run(USER, c"/tmp_work/suid", c"probe-suid", || {});
    case("exec_ms_nosuid_bind_blocks_suid_source_allows", 0);
    run(USER, c"/tmp_work/script", c"unused", || {});
    case("exec_suid_shebang_script_does_not_elevate", 0);
    copy_payload(c"/tmp_work/suid_ld", 0, GROUP, 0o6755);
    write_pt_interp_elf(
        c"/tmp_work/dyn_main",
        b"/tmp_work/suid_ld\0",
        USER,
        USER,
        0o755,
    );
    run(USER, c"/tmp_work/dyn_main", c"probe-normal", || {});
    case("exec_pt_interp_suid_does_not_elevate", 0);

    as_user(USER, &[100, GROUP as u32], || {
        assert_eq!(prctl(4, 1), 0);
        for (path, errno) in [
            (c"/tmp_work/missing", -2),
            (c"/tmp_work/noexec", -13),
            (c"/tmp_work/not_elf", -8),
        ] {
            assert_eq!(exec(path, c"unused"), errno);
            assert_eq!(ids(NR_GETRESUID), [USER as u32; 3]);
            assert_eq!(ids(NR_GETRESGID), [USER as u32; 3]);
            assert_eq!(prctl(3, 0), 1);
        }
    });
    case("exec_failure_preserves_creds_and_dumpable", 0);

    run(USER, c"/tmp_work/plain", c"probe-normal", || {
        assert_eq!(prctl(4, 0), 0)
    });
    case("dumpable_reset_on_normal_readable_exec", 0);
    run(0, c"/tmp_work/plain", c"probe-suid", || {
        assert_eq!(sc(NR_SETRESUID, USER, 0, USER, 0, 0, 0), 0);
        assert_eq!(sc(NR_SETRESGID, USER, USER, USER, 0, 0, 0), 0);
        assert_eq!(prctl(4, 1), 0);
    });
    case("dumpable_zero_when_euid_ne_ruid_on_normal_exec", 0);
    run(USER, c"/tmp_work/xonly", c"probe-xonly", || {});
    run(0, c"/tmp_work/xonly", c"probe-root", || {});
    case("dumpable_xonly_elf_user_zero_root_one", 0);

    as_user(0, &[], || {
        assert_eq!(prctl(4, 1), 0);
        assert_eq!(sc(NR_SETRESUID, ID_KEEP, USER, ID_KEEP, 0, 0, 0), 0);
        assert_eq!(prctl(3, 0), 0);
    });
    case("setresuid_euid_change_clears_dumpable", 0);
    check_proc_exe();
}

fn pipe() -> [usize; 2] {
    let mut fds = [-1i32; 2];
    assert_eq!(sc(NR_PIPE2, fds.as_mut_ptr() as usize, 0, 0, 0, 0, 0), 0);
    fds.map(|fd| fd as usize)
}

fn check_proc_exe() {
    for dumpable in [1, 0] {
        let [ready_in, ready_out] = pipe();
        let [exit_in, exit_out] = pipe();
        let pid = clone_child(17);
        let mut byte = [0u8];
        if pid == 0 {
            drop_ids(USER);
            assert_eq!(prctl(4, dumpable), 0);
            assert_eq!(
                sc(NR_WRITE, ready_out, byte.as_ptr() as usize, 1, 0, 0, 0),
                1
            );
            assert_eq!(
                sc(NR_READ, exit_in, byte.as_mut_ptr() as usize, 1, 0, 0, 0),
                1
            );
            exit(0);
        }
        assert!(pid > 0);
        assert_eq!(
            sc(NR_READ, ready_in, byte.as_mut_ptr() as usize, 1, 0, 0, 0),
            1
        );
        let mut path = PathBuffer::new();
        proc_path(&mut path, pid, "exe");
        for (uid, allowed) in [(USER, dumpable == 1), (OTHER, false), (0, true)] {
            as_user(uid, &[], || {
                let mut target = [0u8; 256];
                let rc = sc(
                    NR_READLINKAT,
                    AT_FDCWD,
                    path.as_cstr().as_ptr() as usize,
                    target.as_mut_ptr() as usize,
                    target.len(),
                    0,
                    0,
                );
                if allowed {
                    assert!(rc > 0, "readlink pid exe as {uid}: {rc}");
                } else {
                    assert_eq!(rc, -13, "readlink pid exe as {uid}, dumpable={dumpable}");
                }
            });
        }
        assert_eq!(
            sc(NR_WRITE, exit_out, byte.as_ptr() as usize, 1, 0, 0, 0),
            1
        );
        assert_eq!(reap_code(pid), 0);
        for fd in [ready_in, ready_out, exit_in, exit_out] {
            assert_eq!(close(fd), 0);
        }
    }
    case("proc_pid_exe_enforces_dumpable", 0);
}

fn fs_case(name: &str, ext4: bool, value: isize) {
    if ext4 {
        writeln!(Serial, "CASE {name}_ext4 = {value}").unwrap();
    } else {
        case(name, value);
    }
}

fn check_dac(ext4: bool) {
    file(c"owner", USER, GROUP, 0o070);
    dir(c"search", 0, GROUP, 0o070);
    file(c"search/program", 0, GROUP, 0o070);
    dir(c"blocked", 0, GROUP, 0o066);
    file(c"blocked/file", 0, GROUP, 0o666);
    dir(c"zero", 0, 0, 0);
    file(c"zero/noexec", 0, 0, 0o644);
    dir(c"xonly_dir", 0, 0, 0o111);
    dir(c"readonly_dir", 0, 0, 0o555);
    file(c"readonly_dir/exists", USER, GROUP, 0o644);
    dir(c"real_only_dir", USER, USER, 0o700);
    file(c"real_only_dir/secret", USER, USER, 0o400);

    as_user(USER, &[GROUP as u32], || {
        assert_eq!(open_result(c"owner", O_RDONLY, 0), -13);
    });
    fs_case("dac_owner_triad_overrides_group_and_other", ext4, -13);
    as_user(USER, &[GROUP as u32], || {
        assert_eq!(open_result(c"search/program", 2, 0), 0);
        assert_eq!(exec(c"search/program", c"unused"), -8);
    });
    fs_case("dac_supplementary_group_rwx_access", ext4, 0);
    as_user(USER, &[GROUP as u32], || {
        assert_eq!(open_result(c"blocked/file", O_RDONLY, 0), -13);
    });
    fs_case("dac_intermediate_dir_missing_search_eacces", ext4, -13);
    assert_eq!(open_result(c"zero/noexec", O_RDONLY, 0), 0);
    assert_eq!(exec(c"zero/noexec", c"unused"), -13);
    fs_case("dac_root_traverses_000_dir_but_exec_0644_eacces", ext4, -13);
    as_user(USER, &[], || {
        assert_eq!(chdir(c"xonly_dir"), 0);
        assert_eq!(open_result(c".", O_RDONLY, 0), -13);
    });
    fs_case("dac_chdir_xonly_0111_ok_open_rdonly_eacces", ext4, 0);
    as_user(USER, &[], || {
        assert_eq!(
            open_result(c"readonly_dir/exists", O_WRONLY | O_CREAT, 0o600),
            0
        );
        assert_eq!(
            open_result(c"readonly_dir/missing", O_WRONLY | O_CREAT, 0o600),
            -13
        );
    });
    fs_case("dac_creat_existing_file_in_0555_dir_ok", ext4, 0);
    as_user(0, &[], || {
        assert_eq!(sc(NR_SETRESGID, USER, OTHER, OTHER, 0, 0, 0), 0);
        assert_eq!(sc(NR_SETRESUID, USER, OTHER, OTHER, 0, 0, 0), 0);
        let p = c"real_only_dir/secret".as_ptr() as usize;
        assert_eq!(sc(NR_FACCESSAT, AT_FDCWD, p, 4, 0, 0, 0), 0);
        assert_eq!(sc(NR_FACCESSAT2, AT_FDCWD, p, 4, 0, 0, 0), 0);
        assert_eq!(sc(NR_FACCESSAT2, AT_FDCWD, p, 4, 0x200, 0, 0), -13);
    });
}

fn unlink(path: &CStr, flags: usize) -> isize {
    sc(
        NR_UNLINKAT,
        AT_FDCWD,
        path.as_ptr() as usize,
        flags,
        0,
        0,
        0,
    )
}

fn rename(from: &CStr, to: &CStr) -> isize {
    sc(
        NR_RENAMEAT2,
        AT_FDCWD,
        from.as_ptr() as usize,
        AT_FDCWD,
        to.as_ptr() as usize,
        0,
        0,
    )
}

fn check_sticky_and_sgid(ext4: bool) {
    for (actor, expected) in [(3000, -1), (USER, 0), (OTHER, 0), (0, 0)] {
        dir(c"sticky", OTHER, 0, 0o1777);
        file(c"sticky/unlink", USER, 0, 0o666);
        dir(c"sticky/rmdir", USER, 0, 0o755);
        file(c"sticky/rename", USER, 0, 0o666);
        file(c"sticky/dest", USER, 0, 0o666);
        file(c"source", actor, 0, 0o666);
        assert_eq!(chmod(c".", 0o777), 0);
        as_user(actor, &[], || {
            assert_eq!(unlink(c"sticky/unlink", 0), expected);
            assert_eq!(unlink(c"sticky/rmdir", 0x200), expected);
            assert_eq!(rename(c"sticky/rename", c"sticky/moved"), expected);
            assert_eq!(rename(c"source", c"sticky/dest"), expected);
        });
        for path in [
            c"sticky/unlink",
            c"sticky/rename",
            c"sticky/moved",
            c"sticky/dest",
            c"source",
        ] {
            assert!(matches!(unlink(path, 0), 0 | -2));
        }
        assert!(matches!(unlink(c"sticky/rmdir", 0x200), 0 | -2));
        assert_eq!(unlink(c"sticky", 0x200), 0);
    }
    fs_case("sticky_unlink_rmdir_rename_src_dst_eperm", ext4, -1);

    dir(c"shared", 0, GROUP, 0o2777);
    for (uid, groups, new_dir, new_file, mode) in [
        (
            USER,
            &[GROUP as u32][..],
            c"shared/member_dir",
            c"shared/member",
            0o2755,
        ),
        (OTHER, &[][..], c"shared/guest_dir", c"shared/guest", 0o755),
    ] {
        as_user(uid, groups, || {
            assert_eq!(mkdir(new_dir, 0o755), 0);
            assert_eq!(
                open_result(new_file, O_WRONLY | O_CREAT | O_EXCL, 0o2755),
                0
            );
        });
        for path in [new_dir, new_file] {
            let st = stat_at(path, 0).unwrap();
            assert_eq!((st.uid, st.gid), (uid as u32, GROUP as u32));
        }
        assert_mode(new_dir, 0o2755);
        assert_mode(new_file, mode);
    }
    fs_case(
        "sgid_dir_mkdir_and_creat_group_inheritance_and_strip",
        ext4,
        0,
    );
}

fn check_protected_regular(ext4: bool) {
    dir(c"protected", 0, 0, 0o1777);
    file(c"protected/other", OTHER, 0, 0o666);
    file(c"protected/own", USER, 0, 0o666);
    file(c"protected/dirowned", 0, 0, 0o666);
    file(c"protected/ro", OTHER, 0, 0o644);
    dir(c"nonsticky", 0, 0, 0o777);
    file(c"nonsticky/other", OTHER, 0, 0o666);
    dir(c"groupsticky", 0, GROUP, 0o1775);
    file(c"groupsticky/other", OTHER, 0, 0o666);
    as_user(USER, &[GROUP as u32], || {
        for (name, path, flags, expected) in [
            (
                "protected_regular_other_file_o_creat_eacces",
                c"protected/other",
                O_WRONLY | O_CREAT,
                -13,
            ),
            (
                "protected_regular_own_file_o_creat_ok",
                c"protected/own",
                O_WRONLY | O_CREAT,
                0,
            ),
            (
                "protected_regular_dirowned_file_o_creat_ok",
                c"protected/dirowned",
                O_WRONLY | O_CREAT,
                0,
            ),
            (
                "protected_regular_without_o_creat_uses_dac",
                c"protected/other",
                O_WRONLY,
                0,
            ),
            (
                "protected_regular_non_sticky_0777_ok",
                c"nonsticky/other",
                O_WRONLY | O_CREAT,
                0,
            ),
            (
                "protected_regular_group_sticky_1775_ok",
                c"groupsticky/other",
                O_WRONLY | O_CREAT,
                0,
            ),
        ] {
            let rc = open_result(path, flags, 0o600);
            assert_eq!(rc, expected, "{name}");
            if path == c"protected/other" {
                let (path, flags, expected) = if flags & O_CREAT != 0 {
                    (path, O_RDONLY | O_CREAT, -13)
                } else {
                    (c"protected/ro", O_WRONLY, -13)
                };
                assert_eq!(open_result(path, flags, 0o600), expected);
            }
            fs_case(name, ext4, rc);
        }
        assert_eq!(
            open_result(c"protected/other", O_WRONLY | O_CREAT | O_EXCL, 0o600),
            -17
        );
    });
    let rc = open_result(c"protected/other", O_WRONLY | O_CREAT, 0o600);
    assert_eq!(rc, -13);
    fs_case("protected_regular_root_does_not_bypass_eacces", ext4, rc);
    let rc = open_result(c"protected/other", O_WRONLY | O_CREAT | O_EXCL, 0o600);
    assert_eq!(rc, -17);
    fs_case("protected_regular_creat_excl_eexist_precedence", ext4, rc);
}

fn check_utimensat(ext4: bool) {
    const NOW: i64 = (1 << 30) - 1;
    file(c"ut666", OTHER, 0, 0o666);
    file(c"ut644", OTHER, 0, 0o644);
    as_user(USER, &[], || {
        let now = [Timespec { sec: 0, nsec: NOW }; 2];
        let explicit = [Timespec { sec: 1, nsec: 0 }; 2];
        for (path, expected) in [(c"ut666", [0, 0, -1]), (c"ut644", [-13, -13, -1])] {
            for (times, expected) in [0, now.as_ptr() as usize, explicit.as_ptr() as usize]
                .into_iter()
                .zip(expected)
            {
                assert_eq!(
                    sc(
                        NR_UTIMENSAT,
                        AT_FDCWD,
                        path.as_ptr() as usize,
                        times,
                        0,
                        0,
                        0
                    ),
                    expected,
                    "{path:?}"
                );
            }
        }
    });
    fs_case("utimensat_dac_now_vs_explicit", ext4, 0);
}

fn check_ownership(ext4: bool) {
    file(c"owned", USER, OTHER, 0o644);
    as_user(USER, &[GROUP as u32], || {
        let fd = ok(openat(c"owned", O_RDONLY, 0));
        assert_eq!(sc(NR_FCHOWN, fd, ID_KEEP, GROUP, 0, 0, 0), 0);
        assert_eq!(stat_at(c"owned", 0).unwrap().gid, GROUP as u32);
        assert_eq!(chown(c"owned", ID_KEEP, OTHER), -1);
        assert_eq!(chown(c"owned", ID_KEEP, GROUP), 0);
        assert_eq!(close(fd), 0);
    });
    as_user(USER, &[], || {
        assert_eq!(chown(c"owned", ID_KEEP, GROUP), 0);
        assert_eq!(stat_at(c"owned", 0).unwrap().gid, GROUP as u32);
    });
    fs_case("chown_supp_group_ok_nonsupp_eperm", ext4, 0);

    for (groups, expected) in [(&[GROUP as u32][..], 0o2755), (&[][..], 0o755)] {
        as_user(USER, groups, || {
            let fd = ok(openat(c"owned", O_RDONLY, 0));
            for (nr, a, b, c) in [
                (NR_FCHMOD, fd, 0o2755, 0),
                (NR_FCHMODAT, AT_FDCWD, c"owned".as_ptr() as usize, 0o2755),
                (NR_FCHMODAT2, AT_FDCWD, c"owned".as_ptr() as usize, 0o2755),
            ] {
                assert_eq!(sc(nr, a, b, c, 0, 0, 0), 0);
                assert_mode(c"owned", expected);
                assert_eq!(chmod(c"owned", 0o755), 0);
            }
            assert_eq!(close(fd), 0);
        });
    }
    fs_case("chmod_supp_group_preserves_sgid_nonsupp_strips", ext4, 0);

    for (mode, uid, gid, expected) in [
        (0o6755, OTHER, OTHER, 0o755),
        (0o6745, OTHER, OTHER, 0o2745),
    ] {
        assert_eq!(chmod(c"owned", mode), 0);
        assert_eq!(chown(c"owned", uid, gid), 0);
        assert_mode(c"owned", expected);
    }
    // The caller belongs to the requested group, while the old group varies.
    for (old_gid, expected) in [(GROUP, 0o0745), (OTHER, 0o2745)] {
        assert_eq!(chown(c"owned", USER, old_gid), 0);
        assert_eq!(chmod(c"owned", 0o6745), 0);
        as_user(USER, &[OTHER as u32], || {
            let fd = ok(openat(c"owned", O_RDONLY, 0));
            assert_eq!(sc(NR_FCHOWN, fd, ID_KEEP, OTHER, 0, 0, 0), 0);
            assert_eq!(close(fd), 0);
        });
        let stat = stat_at(c"owned", 0).unwrap();
        assert_eq!((stat.gid, stat.mode & 0o7777), (OTHER as u32, expected));
    }
    assert_eq!(chmod(c"owned", 0o6755), 0);
    assert_eq!(chown(c"owned", ID_KEEP, ID_KEEP), 0);
    let mode = stat_at(c"owned", 0).unwrap().mode & 0o7777;
    fs_case(
        "chown_clears_suid_and_conditional_sgid",
        ext4,
        mode as isize,
    );
}

fn check_data_modification(ext4: bool) {
    let path = c"priv_data";
    file(path, USER, GROUP, 0o6755);
    file(c"input", USER, GROUP, 0o644);
    let data = b"w";
    let check = |uid, groups: &[u32], mode, expected| {
        for nr in [
            NR_WRITE,
            NR_PWRITE64,
            NR_TRUNCATE,
            NR_FTRUNCATE,
            NR_OPENAT,
            NR_WRITEV,
            NR_PWRITEV,
            NR_SENDFILE,
            NR_COPY_FILE_RANGE,
        ] {
            // Seed one byte so truncation can exercise the unchanged-size case.
            write_file(path, b"x", 0o755);
            assert_eq!(chmod(path, mode), 0);
            as_user(uid, groups, || {
                let name = path.as_ptr() as usize;
                let fd = ok(openat(path, O_WRONLY, 0));
                let vec = [(data.as_ptr() as usize, data.len())];
                let (rc, count) = match nr {
                    NR_WRITE | NR_PWRITE64 => {
                        (sc(nr, fd, data.as_ptr() as usize, data.len(), 0, 0, 0), 1)
                    }
                    NR_WRITEV | NR_PWRITEV => {
                        (sc(nr, fd, vec.as_ptr() as usize, vec.len(), 0, 0, 0), 1)
                    }
                    NR_TRUNCATE => (sc(nr, name, 1, 0, 0, 0, 0), 0),
                    NR_FTRUNCATE => (sc(nr, fd, 1, 0, 0, 0, 0), 0),
                    NR_OPENAT => (open_result(path, O_WRONLY | O_TRUNC, 0), 0),
                    NR_SENDFILE | NR_COPY_FILE_RANGE => {
                        let src = ok(openat(c"input", O_RDONLY, 0));
                        let rc = if nr == NR_SENDFILE {
                            sc(nr, fd, src, 0, 1, 0, 0)
                        } else {
                            sc(nr, src, 0, fd, 0, 1, 0)
                        };
                        assert_eq!(close(src), 0);
                        (rc, 1)
                    }
                    _ => unreachable!(),
                };
                assert_eq!(rc, count, "syscall {nr}, uid {uid}, initial mode {mode:o}");
                assert_eq!(
                    stat_at(path, 0).unwrap().mode & 0o7777,
                    expected,
                    "syscall {nr}, uid {uid}, initial mode {mode:o}"
                );
                assert_eq!(close(fd), 0);
            });
        }
    };
    check(USER, &[GROUP as u32], 0o6755, 0o0755);
    check(USER, &[GROUP as u32], 0o6745, 0o2745);
    check(0, &[], 0o6755, 0o6755);
    fs_case(
        "write_and_truncate_clear_suid_sgid_for_nonroot_only",
        ext4,
        0,
    );

    check(USER, &[], 0o6746, 0o0746);
    fs_case(
        "write_and_truncate_clear_sgid_for_nonmember_without_ixgrp",
        ext4,
        0,
    );

    assert_eq!(chmod(path, 0o6755), 0);
    as_user(USER, &[], || {
        let fd = ok(openat(path, O_WRONLY, 0));
        for nr in [NR_WRITE, NR_PWRITE64, NR_WRITEV, NR_PWRITEV] {
            assert_eq!(sc(nr, fd, BAD_PTR, 0, 0, 0, 0), 0);
            assert_mode(path, 0o6755);
        }
        assert_eq!(close(fd), 0);
    });
    fs_case("zero_length_write_preserves_suid_sgid", ext4, 0);
}

#[unsafe(no_mangle)]
extern "C" fn main_entry(sp: *const usize) -> ! {
    // SAFETY: Linux entry stack stores argc followed by that many argv pointers.
    unsafe {
        for i in 1..*sp {
            let arg = CStr::from_ptr(*sp.add(1 + i) as *const c_char);
            if arg.to_bytes().starts_with(b"probe-") {
                check_exec_payload(sp, arg);
            }
        }
    }
    prepare_environment();
    check_groups();
    check_exec();
    for (work, ext4) in [(c"/tmp_work", false), (c"/ext4_work", true)] {
        if ext4 {
            mount_ext4();
        }
        assert_eq!(chdir(work), 0);
        check_dac(ext4);
        check_sticky_and_sgid(ext4);
        check_protected_regular(ext4);
        check_utimensat(ext4);
        check_ownership(ext4);
        check_data_modification(ext4);
    }
    writeln!(Serial, "CREDS_DAC_DIFF_DONE").unwrap();
    exit(0);
}
