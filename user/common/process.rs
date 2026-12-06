use super::syscall::{self, *};
use core::ffi::{CStr, c_char};
use core::ptr;

// The UnixBench setup command carries a compressed fixture in bootargs.
pub const CMDLINE_SIZE: usize = 8192;
pub const MAX_WORDS: usize = 128;

/// Linux enters _start with argc followed by argv on the initial stack.
///
/// SAFETY: sp must be the untouched Linux process entry stack pointer.
pub unsafe fn startup_args(sp: *const usize, words: &mut [&'static CStr]) -> Result<usize> {
    // SAFETY: The startup code passes the initial stack, whose argv owns its strings.
    let argc = unsafe { *sp };
    if argc.saturating_sub(1) > words.len() {
        return Err(E2BIG);
    }
    for (i, word) in words.iter_mut().take(argc.saturating_sub(1)).enumerate() {
        *word = unsafe { CStr::from_ptr(*sp.add(i + 2) as *const c_char) };
    }
    Ok(argc.saturating_sub(1))
}

pub fn parse_cmdline_words<'a>(
    input: &str,
    mut storage: &'a mut [u8],
    words: &mut [&'a CStr],
) -> Result<usize> {
    let mut chars = input.chars().peekable();
    let mut end = 0;
    let mut count = 0;
    let mut quoted = false;
    let mut started = false;
    loop {
        match chars.next() {
            Some('"') => {
                quoted = !quoted;
                started = true;
            }
            ch if ch.is_none() || (!quoted && ch.is_some_and(char::is_whitespace)) => {
                if quoted {
                    return Err(EINVAL);
                }
                if started {
                    *storage.get_mut(end).ok_or(E2BIG)? = 0;
                    end += 1;
                    let (word, rest) = storage.split_at_mut(end);
                    *words.get_mut(count).ok_or(E2BIG)? =
                        CStr::from_bytes_with_nul(word).map_err(|_| EINVAL)?;
                    storage = rest;
                    count += 1;
                    end = 0;
                    started = false;
                }
                if ch.is_none() {
                    return Ok(count);
                }
            }
            Some(ch) => {
                let ch = if ch == '\\' && quoted && matches!(chars.peek(), Some('"' | '\\')) {
                    chars.next().unwrap()
                } else {
                    ch
                };
                let mut utf8 = [0; 4];
                let bytes = ch.encode_utf8(&mut utf8).as_bytes();
                storage
                    .get_mut(end..end + bytes.len())
                    .ok_or(E2BIG)?
                    .copy_from_slice(bytes);
                end += bytes.len();
                started = true;
            }
            None => unreachable!(),
        }
    }
}

pub fn split_words<'a, 'b>(words: &'a [&'b CStr]) -> (&'a [&'b CStr], Option<&'a [&'b CStr]>) {
    match words.iter().position(|&word| word == c"--") {
        Some(i) => (&words[..i], Some(&words[i + 1..])),
        None => (words, None),
    }
}

pub fn option<'a>(words: &[&'a CStr], name: &[u8]) -> Option<&'a CStr> {
    words
        .iter()
        .find_map(|arg| CStr::from_bytes_with_nul(arg.to_bytes_with_nul().strip_prefix(name)?).ok())
}

pub fn exec(path: &CStr, args: &[&CStr]) -> Result<()> {
    let mut argv = [ptr::null(); MAX_WORDS + 1];
    if args.is_empty() || args.len() > MAX_WORDS {
        return Err(E2BIG);
    }
    for (dest, arg) in argv.iter_mut().zip(args) {
        *dest = arg.as_ptr();
    }
    let env = [
        c"PATH=/bin:/sbin".as_ptr(),
        c"HOME=/root".as_ptr(),
        ptr::null(),
    ];
    syscall::execve(path, &argv, &env)?;
    Ok(())
}

pub fn wait(pid: i32) -> Result<(usize, i32)> {
    let mut status = 0;
    loop {
        match wait4(pid, &mut status) {
            Err(EINTR) => continue,
            result => return result.map(|pid| (pid, status)),
        }
    }
}

pub fn exit_code(status: i32) -> i32 {
    let signal = status & 0x7f;
    if signal == 0 {
        (status >> 8) & 0xff
    } else {
        128 + signal
    }
}

pub fn kill_remaining() -> Result<()> {
    match kill(-1, SIGKILL) {
        Ok(_) | Err(ESRCH) => Ok(()),
        Err(errno) => Err(errno),
    }
}
