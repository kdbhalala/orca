//! The ways Orca hands something to the desktop. GPUI covers each: `NSWorkspace`, `ShellExecuteW`
//! (never a shell) and the XDG portal. All need a permit, so agent launches open nothing.

use std::path::{Path, PathBuf};

use gpui::{App, PathPromptOptions, Task};
use orca_os::desktop::DesktopPermit;

/// The one way a URL leaves the app. Returns false for anything but `https`, `http` and `mailto`.
pub fn open_external(cx: &App, _permit: DesktopPermit, url: &str) -> bool {
    let allowed = orca_os::links::is_external_url(url);
    if allowed {
        cx.open_url(url);
    }
    allowed
}

/// Show a local path in Finder, Explorer or the file manager, without opening it.
pub fn reveal_in_file_manager(cx: &App, _permit: DesktopPermit, path: &Path) -> bool {
    let found = path.is_absolute() && path.exists();
    if found {
        cx.reveal_path(path);
    }
    found
}

/// Native open dialog; `None` when the user cancels.
pub fn prompt_open(
    cx: &App,
    _permit: DesktopPermit,
    options: PathPromptOptions,
) -> Task<Option<Vec<PathBuf>>> {
    let answer = cx.prompt_for_paths(options);
    cx.background_executor()
        .spawn(async move { answer.await.ok()?.ok()? })
}

/// Native save dialog; `None` when the user cancels.
pub fn prompt_save(
    cx: &App,
    _permit: DesktopPermit,
    directory: &Path,
    suggested_name: Option<&str>,
) -> Task<Option<PathBuf>> {
    let answer = cx.prompt_for_new_path(directory, suggested_name);
    cx.background_executor()
        .spawn(async move { answer.await.ok()?.ok()? })
}
