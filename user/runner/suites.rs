use crate::common::{fs, print, process, syscall::*};
use crate::environment;
use core::ffi::CStr;

pub const SUITES: &[&CStr] = &[c"musl", c"glibc"];
pub const GROUPS: &[&CStr] = &[
    c"basic",
    c"busybox",
    c"lua",
    c"libctest",
    c"libcbench",
    c"iozone",
    c"unixbench",
    c"lmbench",
    c"iperf",
    c"netperf",
    c"cyclictest",
    c"ltp",
];

pub fn setup(suite: &CStr) {
    if let Err(error) = environment::setup(suite) {
        print(
            2,
            format_args!(
                "runner: {} ({suite:?}) failed errno={}\n",
                error.step, error.errno
            ),
        );
        exit_group(1);
    }
}

pub fn directory<'a>(suite: &CStr, buf: &'a mut [u8]) -> Result<&'a CStr> {
    fs::path(buf, &[b"/mnt/contest/", suite.to_bytes()])
}

fn fail(step: &str, errno: i32) -> ! {
    print(2, format_args!("runner: {step} failed errno={errno}\n"));
    exit_group(1)
}

fn check<T>(step: &str, result: Result<T>) -> T {
    result.unwrap_or_else(|errno| fail(step, errno))
}

pub fn command(suite: &CStr, cwd: Option<&CStr>, argv: &[&CStr]) -> i32 {
    let pid = check("fork command", fork());
    if pid == 0 {
        setup(suite);
        let mut dir = [0; 64];
        let dir = check("build suite cwd", directory(suite, &mut dir));
        check("chdir exec cwd", chdir(cwd.unwrap_or(dir)));
        let errno = process::exec(argv[0], argv).err().unwrap_or(EIO);
        print(
            2,
            format_args!("runner: execve {:?} failed errno={errno}\n", argv[0]),
        );
        exit_group(127);
    }
    let (_, status) = check("wait4 command", process::wait(pid as i32));
    process::exit_code(status)
}

pub fn groups(suites: &[&CStr], groups: &[&CStr], explicit: bool) -> i32 {
    let mut ran = 0;
    let mut ok = 0;
    let mut failed = 0;
    let mut fatal = false;
    'suites: for &suite in suites {
        for &group in groups {
            let (started, status) = group_run(suite, group);
            if started == b'R' {
                ran += 1;
                print(
                    1,
                    format_args!(
                        "FocOS group done {}/{} status={status}\n",
                        name(suite),
                        name(group)
                    ),
                );
            }
            if started == b'R' && status == 0 {
                ok += 1;
            } else {
                failed += 1;
            }
            // EOF before a start/skip report means environment setup failed.
            if started == 0 {
                fatal = true;
                break 'suites;
            }
        }
    }
    print(
        1,
        format_args!("FocOS groups summary: ran={ran} ok={ok} failed={failed}\n"),
    );
    i32::from(fatal || (!explicit && failed != 0))
}

fn group_run(suite: &CStr, group: &CStr) -> (u8, i32) {
    let mut fds = [0; 2];
    check("pipe2 group result", pipe2(&mut fds, O_CLOEXEC));
    let [reader, writer] = fds.map(|fd| fd as usize);
    let pid = check("fork group", fork());
    if pid == 0 {
        check("close group pipe reader", close(reader));
        setup(suite);
        run_group(suite, group, writer);
    }
    check("close group pipe writer", close(writer));
    let mut report = [0];
    loop {
        match read(reader, &mut report) {
            Ok(_) => break,
            Err(EINTR) => continue,
            Err(errno) => fail("read group result", errno),
        }
    }
    check("close group pipe reader", close(reader));
    let (_, status) = check("wait4 group", process::wait(pid as i32));
    check("kill group background processes", process::kill_remaining());
    check("yield for PID 1 to reap", sched_yield());
    (report[0], status)
}

fn report(writer: usize, state: u8) {
    loop {
        match write(writer, &[state]) {
            Ok(1) => break,
            Ok(_) => fail("write group result", EIO),
            Err(EINTR) => continue,
            Err(errno) => fail("write group result", errno),
        }
    }
    check("close group pipe writer", close(writer));
}

fn run_group(suite: &CStr, group: &CStr, writer: usize) -> ! {
    let mut mounts = [0; 8192];
    let read_only = check("read /proc/mounts", fs::contest_read_only(&mut mounts))
        .unwrap_or_else(|| fail("find /mnt/contest in /proc/mounts", ENOENT));
    if read_only
        && matches!(
            group.to_bytes(),
            b"basic" | b"busybox" | b"lua" | b"iozone" | b"unixbench" | b"lmbench" | b"ltp"
        )
    {
        print(
            2,
            format_args!(
                "runner: /mnt/contest is read-only; write-requiring group {}/{} cannot be marked passed\n",
                name(suite),
                name(group)
            ),
        );
        report(writer, b'S');
        exit_group(1);
    }

    let mut dir = [0; 64];
    let dir = check("build suite cwd", directory(suite, &mut dir));
    check("chdir suite cwd", chdir(dir));
    let mut script = [0; 64];
    let script = check(
        "build test script path",
        fs::path(&mut script, &[b"./", group.to_bytes(), b"_testcode.sh"]),
    );
    let wrap_basic = group == c"basic"
        && match fs::stat_mode(c"./basic/run-all.sh") {
            Ok(mode) => mode & S_IFMT == S_IFREG && mode & 0o111 == 0,
            Err(ENOENT) => false,
            Err(errno) => fail("stat ./basic/run-all.sh", errno),
        };
    if !wrap_basic && !check("stat group script", fs::path_exists(script)) {
        print(
            2,
            format_args!("FocOS group missing {}/{}\n", name(suite), name(group)),
        );
        report(writer, b'S');
        exit_group(1);
    }

    let entry = if wrap_basic {
        c"./basic/run-all.sh"
    } else {
        script
    };
    print(
        1,
        format_args!(
            "FocOS group start {}/{} script={}\n",
            name(suite),
            name(group),
            name(entry)
        ),
    );
    report(writer, b'R');
    if wrap_basic {
        basic(suite);
    }
    shell(script)
}

fn basic(suite: &CStr) -> ! {
    let suite_name = name(suite);
    print(
        1,
        format_args!("#### OS COMP TEST GROUP START basic-{suite_name} ####\n"),
    );
    check("chdir ./basic", chdir(c"./basic"));
    let pid = check("fork basic shell", fork());
    if pid == 0 {
        // 原版 chdir 用例只给 getcwd 30 字节。通过已绑定的短路径进入同一目录。
        let mut alias = [0; 32];
        let alias = check(
            "build basic cwd alias",
            fs::path(&mut alias, &[b"/", suite.to_bytes(), b"/basic"]),
        );
        check("chdir basic bind alias", chdir(alias));
        shell(c"./run-all.sh");
    }
    let (_, status) = check("wait4 basic shell", process::wait(pid as i32));
    check("chdir ..", chdir(c".."));
    print(
        1,
        format_args!("#### OS COMP TEST GROUP END basic-{suite_name} ####\n"),
    );
    exit_group(process::exit_code(status))
}

fn shell(script: &CStr) -> ! {
    let errno = process::exec(c"/bin/sh", &[c"/bin/sh", script])
        .err()
        .unwrap_or(EIO);
    print(
        2,
        format_args!("runner: execve /bin/sh {script:?} failed errno={errno}\n"),
    );
    exit_group(127)
}

fn name(value: &CStr) -> &str {
    value.to_str().unwrap()
}
