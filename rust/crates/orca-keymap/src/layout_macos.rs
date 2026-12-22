//! macOS Carbon Text Input Sources snapshot reader and macOS 27 `NSMenu performKeyEquivalent:`
//! dead-key guard (port of `native/keyboard-layout-macos/main.swift` and
//! `native/macos-menu-dead-key/menu-dead-key.m`).

use std::collections::BTreeMap;
use std::ffi::{CStr, c_char, c_uint, c_void};
use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};

use core_foundation_sys::base::{CFRelease, CFTypeRef, OSStatus};
use core_foundation_sys::data::{CFDataGetBytePtr, CFDataGetLength, CFDataRef};
use core_foundation_sys::string::{CFStringEncoding, CFStringGetCString, CFStringRef};
use objc2::ffi::{
    class_getInstanceMethod, method_copyReturnType, method_getImplementation,
    method_getNumberOfArguments, method_setImplementation,
};
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::{Encode as _, msg_send, sel};
use objc2_foundation::{NSProcessInfo, NSThread};

use crate::layout::{KeyCharacters, KeyboardLayoutSnapshot};

const K_CF_STRING_ENCODING_UTF8: CFStringEncoding = 0x0800_0100;
const K_UC_KEY_ACTION_DOWN: u16 = 0;
const K_UC_KEY_TRANSLATE_NO_DEAD_KEYS_MASK: u32 = 1 << 0;
const SHIFT_KEY_MOD: u32 = 0x0200 >> 8;

const NS_EVENT_TYPE_KEY_DOWN: u64 = 10;
const NS_EVENT_MODIFIER_FLAG_NUMERIC_PAD: u64 = 1 << 21;

const DOM_KEY_CODES: &[(&str, u16)] = &[
    ("KeyA", 0),
    ("KeyS", 1),
    ("KeyD", 2),
    ("KeyF", 3),
    ("KeyH", 4),
    ("KeyG", 5),
    ("KeyZ", 6),
    ("KeyX", 7),
    ("KeyC", 8),
    ("KeyV", 9),
    ("KeyB", 11),
    ("KeyQ", 12),
    ("KeyW", 13),
    ("KeyE", 14),
    ("KeyR", 15),
    ("KeyY", 16),
    ("KeyT", 17),
    ("Digit1", 18),
    ("Digit2", 19),
    ("Digit3", 20),
    ("Digit4", 21),
    ("Digit6", 22),
    ("Digit5", 23),
    ("Equal", 24),
    ("Digit9", 25),
    ("Digit7", 26),
    ("Minus", 27),
    ("Digit8", 28),
    ("Digit0", 29),
    ("BracketRight", 30),
    ("KeyO", 31),
    ("KeyU", 32),
    ("BracketLeft", 33),
    ("KeyI", 34),
    ("KeyP", 35),
    ("KeyL", 37),
    ("KeyJ", 38),
    ("Quote", 39),
    ("KeyK", 40),
    ("Semicolon", 41),
    ("Backslash", 42),
    ("Comma", 43),
    ("Slash", 44),
    ("KeyN", 45),
    ("KeyM", 46),
    ("Period", 47),
    ("Space", 49),
    ("Backquote", 50),
    ("IntlBackslash", 10),
    ("IntlYen", 93),
    ("IntlRo", 94),
];

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyInputSourceID: CFStringRef;
    static kTISPropertyUnicodeKeyLayoutData: CFStringRef;

    fn TISCopyCurrentKeyboardInputSource() -> CFTypeRef;
    fn TISCopyCurrentKeyboardLayoutInputSource() -> CFTypeRef;
    fn TISGetInputSourceProperty(source: CFTypeRef, key: CFStringRef) -> *const c_void;
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(
        key_layout_ptr: *const u8,
        virtual_key_code: u16,
        key_action: u16,
        modifier_key_state: u32,
        keyboard_type: u32,
        key_translate_options: u32,
        dead_key_state: *mut u32,
        max_string_length: usize,
        actual_string_length: *mut usize,
        unicode_string: *mut u16,
    ) -> OSStatus;
}

unsafe extern "C" {
    fn free(ptr: *mut c_void);
}

struct RetainedCf(CFTypeRef);

impl RetainedCf {
    fn from_raw(ptr: CFTypeRef) -> Option<Self> {
        (!ptr.is_null()).then_some(Self(ptr))
    }
}

impl Drop for RetainedCf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was returned by a Carbon `Copy` function and is released once.
            unsafe { CFRelease(self.0) };
        }
    }
}

fn cf_string_to_rust(ptr: CFStringRef) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let mut buf = [0u8; 256];
    // SAFETY: `ptr` is a valid non-null CFStringRef borrowed from TIS; buffer length matches.
    let ok = unsafe {
        CFStringGetCString(
            ptr,
            buf.as_mut_ptr().cast::<c_char>(),
            buf.len() as isize,
            K_CF_STRING_ENCODING_UTF8,
        )
    };
    if ok == 0 {
        return None;
    }
    let c_str = CStr::from_bytes_until_nul(&buf).ok()?;
    Some(c_str.to_string_lossy().into_owned())
}

fn input_source_id(source: &RetainedCf) -> Option<String> {
    // SAFETY: `source.0` is a valid TISInputSourceRef; returned CFString is unretained.
    let raw = unsafe { TISGetInputSourceProperty(source.0, kTISPropertyInputSourceID) };
    if raw.is_null() {
        return None;
    }
    cf_string_to_rust(raw.cast())
}

fn translate_char(
    layout: *const u8,
    layout_len: usize,
    key_code: u16,
    mods: u32,
) -> Option<String> {
    if layout.is_null() || layout_len == 0 {
        return None;
    }
    let mut dead_key_state: u32 = 0;
    let mut actual_len: usize = 0;
    let mut chars = [0u16; 8];
    // SAFETY: `layout` points to valid UCKeyboardLayout bytes for the lifetime of the retained
    // layout source; output buffer size matches `chars.len()`.
    let status = unsafe {
        UCKeyTranslate(
            layout,
            key_code,
            K_UC_KEY_ACTION_DOWN,
            mods,
            u32::from(LMGetKbdType()),
            K_UC_KEY_TRANSLATE_NO_DEAD_KEYS_MASK,
            &mut dead_key_state,
            chars.len(),
            &mut actual_len,
            chars.as_mut_ptr(),
        )
    };
    if status != 0 || actual_len == 0 {
        return None;
    }
    let count = actual_len.min(chars.len());
    Some(String::from_utf16_lossy(&chars[..count]))
}

fn read_stable_once() -> Option<KeyboardLayoutSnapshot> {
    // SAFETY: Carbon TIS Copy functions return +1 retained CF objects released by `RetainedCf`.
    let input_src = RetainedCf::from_raw(unsafe { TISCopyCurrentKeyboardInputSource() });
    // SAFETY: Same as above.
    let layout_src = RetainedCf::from_raw(unsafe { TISCopyCurrentKeyboardLayoutInputSource() });

    let captured_input_id = input_src.as_ref().and_then(input_source_id);
    let captured_layout_id = layout_src.as_ref().and_then(input_source_id);
    let mut key_characters = BTreeMap::new();

    if let Some(ref src) = layout_src {
        // SAFETY: `src.0` is retained for this scope; property data pointer is unretained.
        let raw_data =
            unsafe { TISGetInputSourceProperty(src.0, kTISPropertyUnicodeKeyLayoutData) };
        if !raw_data.is_null() {
            let data_ref: CFDataRef = raw_data.cast();
            // SAFETY: `data_ref` is a valid CFDataRef obtained from TIS.
            let bytes = unsafe { CFDataGetBytePtr(data_ref) };
            // SAFETY: Same as above.
            let len = unsafe { CFDataGetLength(data_ref) };
            if !bytes.is_null() && len > 0 {
                let layout_len = len as usize;
                for &(code, vk) in DOM_KEY_CODES {
                    key_characters.insert(
                        code.to_owned(),
                        KeyCharacters {
                            unmodified: translate_char(bytes, layout_len, vk, 0),
                            shifted: translate_char(bytes, layout_len, vk, SHIFT_KEY_MOD),
                        },
                    );
                }
            }
        }
    }

    // SAFETY: Re-read active sources to ensure layout did not change mid-snapshot.
    let final_input = RetainedCf::from_raw(unsafe { TISCopyCurrentKeyboardInputSource() });
    // SAFETY: Same as above.
    let final_layout = RetainedCf::from_raw(unsafe { TISCopyCurrentKeyboardLayoutInputSource() });
    if captured_input_id != final_input.as_ref().and_then(input_source_id)
        || captured_layout_id != final_layout.as_ref().and_then(input_source_id)
    {
        return None;
    }

    Some(KeyboardLayoutSnapshot {
        input_source_id: captured_input_id,
        layout_source_id: captured_layout_id,
        key_characters,
    })
}

pub(crate) fn read_keyboard_layout_snapshot() -> Option<KeyboardLayoutSnapshot> {
    for _ in 0..2 {
        if let Some(snap) = read_stable_once() {
            return Some(snap);
        }
    }
    None
}

static ORIGINAL_PERFORM_KEY_EQUIVALENT: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());

extern "C" fn guarded_perform_key_equivalent(
    receiver: *mut AnyObject,
    selector: Sel,
    event: *mut AnyObject,
) -> Bool {
    if !event.is_null() {
        // SAFETY: AppKit passes a valid NSEvent* to `-[NSMenu performKeyEquivalent:]`.
        let event_type: u64 = unsafe { msg_send![event, type] };
        // SAFETY: Same as above.
        let mod_flags: u64 = unsafe { msg_send![event, modifierFlags] };
        if event_type == NS_EVENT_TYPE_KEY_DOWN
            && (mod_flags & NS_EVENT_MODIFIER_FLAG_NUMERIC_PAD) != 0
        {
            // SAFETY: Same as above.
            let chars: *mut AnyObject = unsafe { msg_send![event, charactersIgnoringModifiers] };
            if !chars.is_null() {
                // SAFETY: `charactersIgnoringModifiers` returns an NSString*.
                let len: usize = unsafe { msg_send![chars, length] };
                if len == 0 {
                    return Bool::NO;
                }
            }
        }
    }
    let orig = ORIGINAL_PERFORM_KEY_EQUIVALENT.load(Ordering::Acquire);
    if orig.is_null() {
        return Bool::NO;
    }
    // SAFETY: `orig` is the original `-[NSMenu performKeyEquivalent:]` IMP verified to
    // take `(id, SEL, NSEvent *)` and return `BOOL`.
    let func: unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject) -> Bool =
        unsafe { std::mem::transmute(orig) };
    // SAFETY: Forwarding exact arguments to the original IMP.
    unsafe { func(receiver, selector, event) }
}

pub(crate) fn install_menu_dead_key_guard() -> bool {
    let major = NSProcessInfo::processInfo()
        .operatingSystemVersion()
        .majorVersion;
    if major < 27 {
        return true;
    }
    if !ORIGINAL_PERFORM_KEY_EQUIVALENT
        .load(Ordering::Acquire)
        .is_null()
    {
        return true;
    }
    if !NSThread::isMainThread_class() {
        return false;
    }
    let Some(menu_class) = AnyClass::get(c"NSMenu") else {
        return false;
    };
    let selector = sel!(performKeyEquivalent:);
    // SAFETY: `menu_class` is the live AppKit `NSMenu` class.
    let method = unsafe { class_getInstanceMethod(menu_class, selector) };
    if method.is_null() {
        return false;
    }
    // SAFETY: `method` is verified non-null.
    let arg_count: c_uint = unsafe { method_getNumberOfArguments(method) };
    if arg_count != 3 {
        return false;
    }
    // SAFETY: `method` is verified non-null; returned buffer is freed below.
    let ret_type = unsafe { method_copyReturnType(method) };
    if ret_type.is_null() {
        return false;
    }
    // SAFETY: `ret_type` is a NUL-terminated ObjC type encoding allocated by malloc.
    let enc = unsafe { CStr::from_ptr(ret_type) }.to_str().ok();
    let is_bool = enc.is_some_and(|s| s == Bool::ENCODING.to_string());
    // SAFETY: `ret_type` was allocated by `method_copyReturnType` and must be freed via libc free.
    unsafe { free(ret_type.cast()) };
    if !is_bool {
        return false;
    }
    // SAFETY: `method` is verified non-null.
    let Some(orig_imp) = (unsafe { method_getImplementation(method) }) else {
        return false;
    };
    ORIGINAL_PERFORM_KEY_EQUIVALENT.store(orig_imp as *mut c_void, Ordering::Release);
    // SAFETY: `guarded_perform_key_equivalent` matches `(id, SEL, NSEvent *) -> BOOL`.
    let new_imp: Imp = unsafe {
        std::mem::transmute::<extern "C" fn(*mut AnyObject, Sel, *mut AnyObject) -> Bool, Imp>(
            guarded_perform_key_equivalent,
        )
    };
    // SAFETY: Replacing IMP on the main thread after capturing the original IMP.
    unsafe {
        let _ = method_setImplementation(method, new_imp);
    }
    true
}
