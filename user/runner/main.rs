#![no_std]
#![no_main]

#[path = "../common/mod.rs"]
mod common;
mod environment;
mod suites;

use common::{fs, print, process, syscall::*};
use core::ffi::CStr;

fn select<'a>(csv: &CStr, allowed: &[&'a CStr], out: &mut [&'a CStr], kind: &str) -> Result<usize> {
    let mut len = 0;
    for item in csv.to_bytes().split(|&byte| byte == b',') {
        let Some(name) = allowed.iter().copied().find(|name| name.to_bytes() == item) else {
            print(
                2,
                format_args!(
                    "runner: invalid {kind} {:?}\n",
                    core::str::from_utf8(item).unwrap_or("<non-UTF-8>")
                ),
            );
            return Err(EINVAL);
        };
        *out.get_mut(len).ok_or(E2BIG)? = name;
        len += 1;
    }
    Ok(len)
}

fn run(cli: &[&CStr]) -> Result<i32> {
    let mut input = [0; process::CMDLINE_SIZE];
    let mut storage = [0; process::CMDLINE_SIZE];
    let mut words = [c""; process::MAX_WORDS];
    let input = fs::read_text(c"/proc/cmdline", &mut input)?;
    let len = process::parse_cmdline_words(input, &mut storage, &mut words)?;
    let (boot_options, boot_command) = process::split_words(&words[..len]);
    let (cli_options, cli_command) = process::split_words(cli);
    let option = |name: &[u8]| {
        process::option(cli_options, name).or_else(|| process::option(boot_options, name))
    };

    if let Some(suite) = option(b"focos.exec-suite=") {
        if !suites::SUITES.contains(&suite) {
            print(2, format_args!("runner: invalid exec suite {suite:?}\n"));
            return Err(EINVAL);
        }
        let Some(command) = cli_command.or(boot_command).filter(|args| !args.is_empty()) else {
            print(
                2,
                format_args!("runner: focos.exec-suite requires -- <prog> [args...]\n"),
            );
            return Err(EINVAL);
        };
        return Ok(suites::command(suite, option(b"focos.exec-cwd="), command));
    }

    let mut suite_list = [c""; process::MAX_WORDS];
    let nr_suites = select(
        option(b"focos.suites=").unwrap_or(c"musl,glibc"),
        suites::SUITES,
        &mut suite_list,
        "suite",
    )?;
    let groups = option(b"focos.groups=");
    let mut group_list = [c""; process::MAX_WORDS];
    let selected = match groups.unwrap_or(c"basic") {
        all if all == c"all" => suites::GROUPS,
        csv => {
            let len = select(csv, suites::GROUPS, &mut group_list, "group")?;
            &group_list[..len]
        }
    };
    Ok(suites::groups(
        &suite_list[..nr_suites],
        selected,
        groups.is_some(),
    ))
}

#[unsafe(no_mangle)]
extern "C" fn user_main(sp: *const usize) -> ! {
    let mut cli = [c""; process::MAX_WORDS];
    // SAFETY: _start passes the original Linux entry stack.
    let code = match unsafe { process::startup_args(sp, &mut cli) }.and_then(|len| run(&cli[..len]))
    {
        Ok(code) => code,
        Err(errno) => {
            print(
                2,
                format_args!("runner: read or parse command line failed errno={errno}\n"),
            );
            1
        }
    };
    exit_group(code)
}
