use std::{
    fs,
    io::{self, Write},
    path::Path,
};

pub fn writable(root: &Path) -> Result<(), String> {
    fn probe(root: &Path) -> io::Result<()> {
        fs::create_dir_all(root)?;
        let path = root.join(format!(
            ".write-check-{}",
            getrandom::u64().map_err(|_| io::Error::other("random source unavailable"))?
        ));
        let mut file = fs::File::create_new(&path)?;
        let result = file.write_all(b"1");
        drop(file);
        result.and(fs::remove_file(path))
    }
    probe(root).map_err(|e| {
        format!(
            "Cannot write to the Orca data directory {}: {e}",
            root.display()
        )
    })
}

pub fn check_os(desktop: bool) -> Result<(), &'static str> {
    let Some((version, unsupported)) = platform() else {
        eprintln!("Could not determine the OS version. Continuing startup.");
        return Ok(());
    };
    if desktop {
        if let Some(message) = unsupported {
            return Err(message);
        }
    } else {
        tracing::info!(%version, "Host operating system");
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn platform() -> Option<(String, Option<&'static str>)> {
    let v = objc2_foundation::NSProcessInfo::processInfo().operatingSystemVersion();
    let (major, minor, patch) = (v.majorVersion, v.minorVersion, v.patchVersion);
    (major > 0).then(|| {
        (
            format!("macOS {major}.{minor}.{patch}"),
            ((major, minor) < (13, 4)).then_some("Orca requires macOS 13.4 or later."),
        )
    })
}

#[cfg(windows)]
fn platform() -> Option<(String, Option<&'static str>)> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let key: Vec<u16> = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"
        .encode_utf16()
        .chain([0])
        .collect();
    let name: Vec<u16> = "CurrentBuildNumber".encode_utf16().chain([0]).collect();
    let mut buf = [0u16; 32];
    let mut size = std::mem::size_of_val(&buf) as u32;
    // SAFETY: Both names are terminated and size is the writable byte count.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != 0 {
        return None;
    }
    let build = String::from_utf16(&buf)
        .ok()?
        .trim_end_matches('\0')
        .parse::<u32>()
        .ok()?;
    Some((
        format!("Windows build {build}"),
        (build < 17763).then_some("Orca requires Windows 10 build 17763 or later."),
    ))
}

#[cfg(target_os = "linux")]
fn platform() -> Option<(String, Option<&'static str>)> {
    let kernel = fs::read_to_string("/proc/sys/kernel/osrelease").ok()?;
    #[cfg(target_env = "gnu")]
    let libc = {
        unsafe extern "C" {
            fn gnu_get_libc_version() -> *const std::ffi::c_char;
        }
        // SAFETY: glibc returns a static, terminated version string.
        let v = unsafe { std::ffi::CStr::from_ptr(gnu_get_libc_version()) }.to_string_lossy();
        format!(" glibc {v} (baseline 2.31)")
    };
    #[cfg(not(target_env = "gnu"))]
    let libc = "";
    Some((format!("Linux {}{libc}", kernel.trim()), None))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn platform() -> Option<(String, Option<&'static str>)> {
    None
}

pub fn show_fatal(message: &str) {
    if crate::desktop::DesktopPermit::acquire().is_none() {
        return;
    }
    #[cfg(any(windows, target_os = "macos"))]
    dialog(message);
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = message;
}

#[cfg(target_os = "macos")]
fn dialog(message: &str) {
    use objc2_app_kit::{NSAlert, NSApplication};
    use objc2_foundation::NSString;
    let Some(main) = objc2::MainThreadMarker::new() else {
        return;
    };
    let _app = NSApplication::sharedApplication(main);
    let alert = NSAlert::new(main);
    alert.setMessageText(&NSString::from_str("Orca cannot start"));
    alert.setInformativeText(&NSString::from_str(message));
    let _ = alert.addButtonWithTitle(&NSString::from_str("Quit"));
    alert.runModal();
}

#[cfg(windows)]
fn dialog(message: &str) {
    use std::ptr::null_mut;
    use windows_sys::{
        Win32::{System::Threading::GetCurrentThreadId, UI::WindowsAndMessaging::*},
        core::w,
    };
    unsafe extern "system" fn label(code: i32, wparam: usize, lparam: isize) -> isize {
        // SAFETY: HCBT_ACTIVATE supplies the current thread's dialog handle.
        unsafe {
            if code == HCBT_ACTIVATE as i32 {
                SetDlgItemTextW(wparam as _, IDOK, w!("Quit"));
            }
            CallNextHookEx(null_mut(), code, wparam, lparam)
        }
    }
    let text: Vec<u16> = message.encode_utf16().chain([0]).collect();
    // SAFETY: The hook is thread-local and removed before the terminated text buffer drops.
    unsafe {
        let hook = SetWindowsHookExW(WH_CBT, Some(label), null_mut(), GetCurrentThreadId());
        MessageBoxW(
            null_mut(),
            text.as_ptr(),
            w!("Orca cannot start"),
            MB_OK | MB_ICONERROR,
        );
        if !hook.is_null() {
            UnhookWindowsHookEx(hook);
        }
    }
}
