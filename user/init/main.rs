#![no_std]
#![no_main]

#[path = "../common/mod.rs"]
mod common;

use common::{fs, print, process, syscall::*};
use core::ffi::CStr;

type InitResult<T> = core::result::Result<T, (&'static str, i32)>;

fn setup() -> InitResult<()> {
    if !fs::path_exists(c"/dev/null").map_err(|e| ("stat /dev/null", e))? {
        mount(Some(c"devtmpfs"), c"/dev", Some(c"devtmpfs"), 0).map_err(|e| ("mount /dev", e))?;
    }
    // Linux initramfs may have no /dev/console when the kernel first opens stdio.
    for fd in 0..=2 {
        match fstat(fd, &mut Stat::default()) {
            Ok(_) => {}
            Err(EBADF) => {
                let console =
                    open(c"/dev/console", O_RDWR, 0).map_err(|e| ("open /dev/console", e))?;
                if console != fd {
                    dup3(console, fd, 0).map_err(|e| ("dup3 /dev/console", e))?;
                    close(console).map_err(|e| ("close /dev/console", e))?;
                }
            }
            Err(e) => return Err(("fstat stdio", e)),
        }
    }
    match open(c"/proc/cmdline", O_RDONLY | O_CLOEXEC, 0) {
        Ok(fd) => {
            close(fd).map_err(|e| ("close /proc/cmdline", e))?;
        }
        Err(ENOENT) => {
            mount(Some(c"proc"), c"/proc", Some(c"proc"), 0).map_err(|e| ("mount /proc", e))?;
        }
        Err(e) => return Err(("open /proc/cmdline", e)),
    }
    if !fs::path_exists(c"/dev/shm").map_err(|e| ("stat /dev/shm", e))? {
        mkdir(c"/dev/shm", 0o1777).map_err(|e| ("mkdir /dev/shm", e))?;
    }
    Ok(())
}

fn mount_contest() -> InitResult<()> {
    match mount(Some(c"/dev/vda"), c"/mnt/contest", Some(c"ext4"), 0) {
        Ok(_) => print(
            1,
            format_args!("init: mounted /dev/vda on /mnt/contest (ext4, rw)\n"),
        ),
        Err(rw_errno @ (EROFS | EACCES)) => {
            if let Err(ro_errno) =
                mount(Some(c"/dev/vda"), c"/mnt/contest", Some(c"ext4"), MS_RDONLY)
            {
                print(
                    2,
                    format_args!("init: mount /mnt/contest (rw) failed errno={rw_errno}\n"),
                );
                return Err(("mount /mnt/contest (ro)", ro_errno));
            }
            print(
                1,
                format_args!(
                    "init: mounted /dev/vda on /mnt/contest (ext4, ro fallback from errno={rw_errno})\n"
                ),
            );
        }
        Err(e) => return Err(("mount /mnt/contest (rw)", e)),
    }
    Ok(())
}

fn run_child(path: &CStr, args: &[&CStr]) -> InitResult<i32> {
    let pid = fork().map_err(|e| ("fork runner", e))?;
    if pid == 0 {
        let errno = process::exec(path, args).err().unwrap_or(EIO);
        print(
            2,
            format_args!("init: execve {path:?} failed errno={errno}\n"),
        );
        exit_group(127);
    }
    loop {
        let (waited, status) = process::wait(-1).map_err(|e| ("wait4 runner", e))?;
        if waited == pid {
            return Ok(process::exit_code(status));
        }
    }
}

fn reap_remaining() -> InitResult<()> {
    process::kill_remaining().map_err(|e| ("kill remaining processes", e))?;
    loop {
        match process::wait(-1) {
            Ok(_) => {}
            Err(ECHILD) => return Ok(()),
            Err(e) => return Err(("wait4 remaining processes", e)),
        }
    }
}

fn run() -> InitResult<i32> {
    setup()?;

    let mut input = [0; process::CMDLINE_SIZE];
    let mut storage = [0; process::CMDLINE_SIZE];
    let mut words = [c""; process::MAX_WORDS];
    let input =
        fs::read_text(c"/proc/cmdline", &mut input).map_err(|e| ("read /proc/cmdline", e))?;
    let len = process::parse_cmdline_words(input, &mut storage, &mut words)
        .map_err(|e| ("parse /proc/cmdline", e))?;
    let (options, command) = process::split_words(&words[..len]);
    let user_init = process::option(options, b"focos.user-init=");
    let path = user_init.unwrap_or(c"/sbin/runner");
    let mut args = [c""; process::MAX_WORDS];
    args[0] = path;
    let forward = if user_init.is_some() {
        command.unwrap_or_default()
    } else {
        &[]
    };
    args[1..1 + forward.len()].copy_from_slice(forward);
    if !fs::path_exists(c"/dev/vda").map_err(|e| ("stat /dev/vda", e))? {
        if [
            b"focos.suites=".as_slice(),
            b"focos.groups=",
            b"focos.exec-suite=",
        ]
        .iter()
        .any(|option| process::option(options, option).is_some())
        {
            return Err(("/dev/vda absent for explicitly requested command", ENOENT));
        }
        if let Some(path) = user_init {
            if !fs::path_exists(path).map_err(|e| ("stat user init", e))? {
                return Err(("/dev/vda absent for explicitly requested command", ENOENT));
            }
            let code = run_child(path, &args[..1 + forward.len()]);
            reap_remaining()?;
            return code;
        }
        print(1, format_args!("init: /dev/vda absent, nothing to run\n"));
        return Ok(0);
    }

    let mut mounts = [0; 8192];
    let mounted_here = fs::contest_read_only(&mut mounts)
        .map_err(|e| ("read /proc/mounts", e))?
        .is_none();
    if mounted_here {
        mount_contest()?;
    }

    let mut code = report(run_child(path, &args[..1 + forward.len()]));
    if report(reap_remaining().map(|()| 0)) != 0 {
        code = 1;
    }
    if mounted_here
        && report(
            umount(c"/mnt/contest")
                .map(|_| 0)
                .map_err(|e| ("umount /mnt/contest", e)),
        ) != 0
    {
        code = 1;
    }
    Ok(code)
}

fn report(result: InitResult<i32>) -> i32 {
    match result {
        Ok(code) => code,
        Err((step, errno)) => {
            print(2, format_args!("init: {step} failed errno={errno}\n"));
            1
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn user_main() -> ! {
    let mut code = report(run());
    if report(sync().map(|_| 0).map_err(|e| ("sync", e))) != 0 {
        code = 1;
    }
    exit_group(code)
}
