//! A red dot over the taskbar button.

use std::ptr;

use windows::Win32::{
    Foundation::HWND,
    System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    UI::{
        Shell::{ITaskbarList3, TaskbarList},
        WindowsAndMessaging::{CreateIcon, DestroyIcon, HICON},
    },
};
use windows::core::w;

const SIZE: usize = 16;

pub(super) struct Badge;

impl Badge {
    pub(super) fn new() -> Self {
        Self
    }

    pub(super) fn apply(&mut self, count: u32, window: Option<isize>) -> bool {
        let Some(window) = window else {
            return false;
        };
        overlay(
            HWND(ptr::with_exposed_provenance_mut(window as usize)),
            count > 0,
        )
        .inspect_err(|error| tracing::warn!("Failed to set the taskbar overlay: {error}"))
        .is_ok()
    }
}

fn overlay(window: HWND, visible: bool) -> windows::core::Result<()> {
    // SAFETY: GPUI's UI thread has COM initialized, and the bitmaps outlive `CreateIcon`.
    unsafe {
        let taskbar: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)?;
        taskbar.HrInit()?;
        if !visible {
            return taskbar.SetOverlayIcon(window, HICON::default(), None);
        }
        let mut color = [0u8; SIZE * SIZE * 4];
        for (i, pixel) in color.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (dx, dy) = ((i % SIZE) as i32 * 2 - 15, (i / SIZE) as i32 * 2 - 15);
            if dx * dx + dy * dy <= 15 * 15 {
                pixel.copy_from_slice(&[0x30, 0x3b, 0xff, 0xff]); // BGRA
            }
        }
        // Alpha carries the shape, so the AND mask stays clear.
        let mask = [0u8; SIZE * SIZE / 8];
        let icon = CreateIcon(
            None,
            SIZE as i32,
            SIZE as i32,
            1,
            32,
            mask.as_ptr(),
            color.as_ptr(),
        )?;
        let result = taskbar.SetOverlayIcon(window, icon, w!("Unread"));
        let _ = DestroyIcon(icon);
        result
    }
}
