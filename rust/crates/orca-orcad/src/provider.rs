//! Run before Tokio starts. The POSIX helper forks and requires a single thread.
#[cfg(unix)]
pub fn run() -> u8 {
    use std::{
        ffi::{CString, c_char},
        os::unix::ffi::OsStrExt,
    };
    unsafe extern "C" {
        fn orca_provider_main(argc: i32, argv: *mut *mut c_char) -> i32;
    }
    let Ok(args) = std::env::args_os()
        .skip(1)
        .map(|s| CString::new(s.as_bytes()))
        .collect::<Result<Vec<_>, _>>()
    else {
        return 1;
    };
    let mut argv: Vec<_> = args.iter().map(|s| s.as_ptr().cast_mut()).collect();
    argv.push(std::ptr::null_mut());
    // SAFETY: argv is null terminated and the helper never mutates its backing strings.
    unsafe { orca_provider_main(args.len() as i32, argv.as_mut_ptr()) as u8 }
}

#[cfg(windows)]
pub fn run() -> u8 {
    use std::io::{Read, Write};
    use std::os::windows::process::CommandExt;
    // Wait for assignment to the kill-on-close job before spawning any descendants.
    let mut gate = [0];
    if std::io::stdin().read_exact(&mut gate).is_err() || gate != [1] {
        return 1;
    }
    let mut args = std::env::args_os().skip(2);
    let Some(program) = args.next() else { return 1 };
    if std::io::stdout()
        .write_all(&[1])
        .and_then(|_| std::io::stdout().flush())
        .is_err()
    {
        return 1;
    }
    std::process::Command::new(program)
        .args(args)
        .creation_flags(0x08000000)
        .status()
        .ok()
        .and_then(|s| s.code())
        .unwrap_or(1) as u8
}
