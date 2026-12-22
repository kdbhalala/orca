//! What a paste does in a terminal: type it, or copy it to the SSH host first.

use std::path::PathBuf;
use std::sync::Arc;

use alacritty_terminal::term::TermMode;
use gpui::{AppContext as _, ClipboardItem, Context, SharedString};

use super::TerminalView;
use crate::keys::encode_paste;
use crate::paste::{self, PasteContent, TargetShell};

/// The host of an SSH terminal. Calls block, so they run off the UI thread.
pub trait RemoteHost: Send + Sync {
    /// Saves a pasted PNG there and returns its path.
    fn upload_image(&self, png: Vec<u8>) -> Result<String, String>;
    fn upload_files(&self, paths: Vec<PathBuf>) -> Result<Uploaded, String>;
}

pub struct Uploaded {
    pub paths: Vec<String>,
    /// What was skipped or failed, for the user.
    pub notice: Option<String>,
}

impl TerminalView {
    fn paste_text(&self, text: &str, cx: &mut Context<Self>) {
        self.send_input(encode_paste(text, self.session.mode()), cx);
    }

    pub(super) fn send_input(&self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        self.session.scroll_to_bottom();
        self.session.clear_selection();
        self.session.write_bytes(bytes);
        cx.notify();
    }

    fn fail_paste(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.paste_error = Some(message.into());
        cx.notify();
    }

    pub(super) fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        if let Some(item) = cx.read_from_clipboard() {
            self.paste_item(item, cx);
        }
    }

    pub(super) fn paste_item(&mut self, item: ClipboardItem, cx: &mut Context<Self>) {
        self.paste_error = None;
        if self.search.open && self.search.focused {
            if let Some(text) = item.text() {
                self.search.query.push_str(&text);
                self.search.active_index = None;
                self.refresh_search(true);
                cx.notify();
            }
            return;
        }
        match paste::paste_content(item) {
            PasteContent::Text(text) if text.len() > paste::MAX_TEXT_BYTES => {
                self.fail_paste(paste::TEXT_TOO_LARGE, cx);
            }
            PasteContent::Text(text) => self.paste_text(&text, cx),
            PasteContent::Files(paths) => match self.remote.clone() {
                Some(remote) => self.upload_files(remote, paths, cx),
                None => {
                    let shell = if cfg!(windows) {
                        TargetShell::Windows
                    } else {
                        TargetShell::Posix
                    };
                    self.send_paths(&paths, shell, cx);
                }
            },
            PasteContent::Image(image) => self.paste_image(image, cx),
            PasteContent::Empty => {}
        }
    }

    fn send_paths(&mut self, paths: &[PathBuf], shell: TargetShell, cx: &mut Context<Self>) {
        let (bytes, skipped) = paste::path_input(paths, shell);
        self.send_input(bytes, cx);
        if skipped {
            self.fail_paste("Skipped a file name this shell cannot quote", cx);
        }
    }

    /// The weak handle keeps a closed terminal from receiving anything.
    fn upload_files(
        &mut self,
        remote: Arc<dyn RemoteHost>,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.uploads += 1;
        cx.notify();
        let upload = cx.background_spawn(async move { remote.upload_files(paths) });
        cx.spawn(async move |this, cx| {
            let uploaded = upload.await;
            let _ = this.update(cx, |view, cx| {
                view.uploads -= 1;
                match uploaded {
                    Ok(uploaded) => {
                        let paths: Vec<PathBuf> =
                            uploaded.paths.into_iter().map(PathBuf::from).collect();
                        view.send_paths(&paths, TargetShell::Posix, cx);
                        if let Some(notice) = uploaded.notice {
                            view.fail_paste(notice, cx);
                        }
                    }
                    Err(error) => view.fail_paste(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Saves off the UI thread. The weak handle drops the path if this terminal has closed.
    fn paste_image(&mut self, image: gpui::Image, cx: &mut Context<Self>) {
        let remote = self.remote.clone();
        let uploading = usize::from(remote.is_some());
        self.uploads += uploading;
        cx.notify();
        let save = cx.background_spawn::<Result<String, String>>(async move {
            let png = paste::image_png(image)?;
            match remote {
                Some(remote) => remote.upload_image(png),
                None => paste::write_temp_image(&std::env::temp_dir(), &png)
                    .map(|path| path.to_string_lossy().into_owned())
                    .map_err(|error| format!("Could not save the pasted image: {error}")),
            }
        });
        cx.spawn(async move |this, cx| {
            let saved = save.await;
            let _ = this.update(cx, |view, cx| {
                view.uploads -= uploading;
                match saved {
                    // Always framed, as in Electron: agent TUIs attach a pasted image path.
                    Ok(path) => {
                        view.send_input(encode_paste(&path, TermMode::BRACKETED_PASTE), cx);
                    }
                    Err(error) => view.fail_paste(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
