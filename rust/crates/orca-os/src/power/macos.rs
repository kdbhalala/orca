use std::ffi::{CStr, c_char, c_void};
use std::io;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};

use super::{Assertion, PowerEvent, publish};

type CFStringRef = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopCommonModes: CFStringRef;
    fn CFStringCreateWithCString(alloc: *const c_void, s: *const c_char, enc: u32) -> CFStringRef;
    fn CFRelease(value: *const c_void);
    fn CFRunLoopGetCurrent() -> *mut c_void;
    fn CFRunLoopAddSource(run_loop: *mut c_void, source: *mut c_void, mode: CFStringRef);
    fn CFRunLoopRun();
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionCreateWithName(
        kind: CFStringRef,
        level: u32,
        name: CFStringRef,
        id: *mut u32,
    ) -> i32;
    fn IOPMAssertionRelease(id: u32) -> i32;
    fn IORegisterForSystemPower(
        context: *mut c_void,
        port: *mut *mut c_void,
        callback: extern "C" fn(*mut c_void, u32, u32, *mut c_void),
        notifier: *mut u32,
    ) -> u32;
    fn IONotificationPortGetRunLoopSource(port: *mut c_void) -> *mut c_void;
    fn IOAllowPowerChange(root: u32, notification: isize) -> i32;
}

const UTF8: u32 = 0x0800_0100;
const LEVEL_ON: u32 = 255;

struct Held(Vec<u32>);

impl Drop for Held {
    fn drop(&mut self) {
        for &id in &self.0 {
            // SAFETY: each id came from a successful create and is released once.
            unsafe { IOPMAssertionRelease(id) };
        }
    }
}

fn cf_string(value: &CStr) -> CFStringRef {
    // SAFETY: `value` is a NUL-terminated string that the call copies.
    unsafe { CFStringCreateWithCString(ptr::null(), value.as_ptr(), UTF8) }
}

fn create(kind: &CStr) -> io::Result<u32> {
    let (kind, name) = (
        cf_string(kind),
        cf_string(c"Orca is keeping this computer awake"),
    );
    let mut id = 0;
    // SAFETY: both strings are live CFStrings and `id` outlives the call.
    let status = unsafe { IOPMAssertionCreateWithName(kind, LEVEL_ON, name, &mut id) };
    // SAFETY: we own both strings; the assertion keeps its own references.
    unsafe {
        CFRelease(kind);
        CFRelease(name);
    }
    if status == 0 {
        Ok(id)
    } else {
        Err(io::Error::other(format!("IOKit error {status:#x}")))
    }
}

/// Electron's `caffeinate -i -s` (`-d` with the screen on). The OS applies `-s` on AC power only,
/// and neither stops lid-close sleep.
pub(super) fn acquire(keep_screen_on: bool) -> io::Result<Assertion> {
    let mut held = Held(vec![create(c"PreventUserIdleSystemSleep")?]);
    held.0.push(create(c"PreventSystemSleep")?);
    if keep_screen_on {
        held.0.push(create(c"PreventUserIdleDisplaySleep")?);
    }
    Ok(Box::new(held))
}

static ROOT_PORT: AtomicU32 = AtomicU32::new(0);

extern "C" fn power_changed(_: *mut c_void, _: u32, message: u32, argument: *mut c_void) {
    const CAN_SLEEP: u32 = 0xe000_0270;
    const WILL_SLEEP: u32 = 0xe000_0280;
    const HAS_POWERED_ON: u32 = 0xe000_0300;
    if message == WILL_SLEEP {
        publish(PowerEvent::Suspend);
    }
    if message == HAS_POWERED_ON {
        publish(PowerEvent::Resume);
    }
    // Unanswered, these two stall system sleep for 30 s.
    if message == CAN_SLEEP || message == WILL_SLEEP {
        // SAFETY: the port and argument come from this registration's own notification.
        unsafe { IOAllowPowerChange(ROOT_PORT.load(Ordering::SeqCst), argument as isize) };
    }
}

/// A thread parked in a run loop: it runs only when the kernel sends a power message.
pub(super) fn watch() -> io::Result<()> {
    let (ready, registered) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("orca-power".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            let (mut port, mut notifier) = (ptr::null_mut(), 0);
            // SAFETY: the out pointers live as long as this thread, which never leaves the loop.
            let root = unsafe {
                IORegisterForSystemPower(ptr::null_mut(), &mut port, power_changed, &mut notifier)
            };
            ROOT_PORT.store(root, Ordering::SeqCst);
            let _ = ready.send(root != 0);
            if root != 0 {
                // SAFETY: `port` is valid after a successful registration.
                unsafe {
                    let source = IONotificationPortGetRunLoopSource(port);
                    CFRunLoopAddSource(CFRunLoopGetCurrent(), source, kCFRunLoopCommonModes);
                    CFRunLoopRun();
                }
            }
        })?;
    match registered.recv() {
        Ok(true) => Ok(()),
        _ => Err(io::Error::other("IORegisterForSystemPower failed")),
    }
}
