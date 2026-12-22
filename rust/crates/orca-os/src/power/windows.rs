use std::ffi::c_void;
use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Power::{
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, GetPwrCapabilities, PowerCreateRequest,
    PowerRegisterSuspendResumeNotification, PowerRequestDisplayRequired,
    PowerRequestExecutionRequired, PowerRequestSystemRequired, PowerSetRequest,
    SYSTEM_POWER_CAPABILITIES,
};
use windows_sys::Win32::System::Threading::{
    POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND,
};

use super::{Assertion, PowerEvent, publish};

/// The handle value, so the holder stays `Send`; closing it ends every request on it.
struct Request(usize);

impl Drop for Request {
    fn drop(&mut self) {
        // SAFETY: the handle came from `PowerCreateRequest` and is closed once.
        unsafe { CloseHandle(self.0 as HANDLE) };
    }
}

/// Unknown hardware counts as Modern Standby.
fn modern_standby() -> bool {
    // SAFETY: a zeroed capabilities struct is a valid out parameter.
    unsafe {
        let mut capabilities: SYSTEM_POWER_CAPABILITIES = std::mem::zeroed();
        !GetPwrCapabilities(&mut capabilities) || capabilities.AoAc
    }
}

/// Lid-close sleep is left alone: stopping it means editing the user's power plan.
pub(super) fn acquire(keep_screen_on: bool) -> io::Result<Assertion> {
    // Resume renews the request, so the watcher must run while anything is held.
    let _ = super::power_events();
    let mut reason: Vec<u16> = "Orca is keeping this computer awake\0"
        .encode_utf16()
        .collect();
    let context = REASON_CONTEXT {
        Version: 0,
        Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
        Reason: REASON_CONTEXT_0 {
            SimpleReasonString: reason.as_mut_ptr(),
        },
    };
    // SAFETY: `context` and its string outlive the call, which copies them.
    let handle = unsafe { PowerCreateRequest(&context) };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let request = Request(handle as usize);
    for kind in [PowerRequestSystemRequired, PowerRequestExecutionRequired] {
        // SAFETY: `handle` is a live power request.
        if unsafe { PowerSetRequest(handle, kind) } == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    // Modern Standby starts at display-off. A non-interactive session may refuse the display.
    if keep_screen_on || modern_standby() {
        // SAFETY: as above.
        if unsafe { PowerSetRequest(handle, PowerRequestDisplayRequired) } == 0 {
            tracing::warn!("Windows refused to keep the display on");
        }
    }
    Ok(Box::new(request))
}

unsafe extern "system" fn power_changed(_: *const c_void, kind: u32, _: *const c_void) -> u32 {
    if kind == PBT_APMSUSPEND {
        publish(PowerEvent::Suspend);
    }
    if kind == PBT_APMRESUMEAUTOMATIC {
        publish(PowerEvent::Resume);
    }
    0
}

pub(super) fn watch() -> io::Result<()> {
    // Registered for the life of the process, so the parameters are never freed.
    let parameters = Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
        Callback: Some(power_changed),
        Context: ptr::null_mut(),
    }));
    let mut registration = ptr::null_mut();
    // SAFETY: `parameters` is 'static and `registration` outlives the call.
    let status = unsafe {
        PowerRegisterSuspendResumeNotification(
            DEVICE_NOTIFY_CALLBACK,
            (parameters as *mut DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS).cast(),
            &mut registration,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}
