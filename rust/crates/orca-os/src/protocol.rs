//! `orca://` registration. macOS reads it from Info.plist and Linux packages from the desktop
//! entry, so only a packaged Windows desktop launch writes anything.

use crate::desktop::DesktopPermit;

/// Packaging sets `ORCA_PACKAGED_BUILD`; dev builds never take over the machine's handler.
pub fn register(_permit: DesktopPermit) {
    if option_env!("ORCA_PACKAGED_BUILD").is_some() {
        #[cfg(windows)]
        register_windows();
    }
}

#[cfg(windows)]
fn register_windows() {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};

    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    // `--` keeps a URL holding a quote from smuggling in launch flags.
    let command = format!("\"{}\" -- \"%1\"", exe.display());
    for (key, name, value) in [
        (r"Software\Classes\orca", "", "URL:Orca"),
        (r"Software\Classes\orca", "URL Protocol", ""),
        (r"Software\Classes\orca\shell\open\command", "", &*command),
    ] {
        let data = wide(value);
        // SAFETY: every pointer is a live NUL-terminated buffer and the size is its byte length.
        let status = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                wide(key).as_ptr(),
                wide(name).as_ptr(),
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
            )
        };
        if status != 0 {
            tracing::warn!("Failed to register orca:// links: error {status}");
            return;
        }
    }
}
