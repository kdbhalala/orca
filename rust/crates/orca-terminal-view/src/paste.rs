//! Clipboard item -> paste content, matching Electron's `terminal-clipboard-paste.ts`.

use std::io::{Cursor, Write as _};
use std::path::{Path, PathBuf};

use gpui::{ClipboardEntry, ClipboardItem, Image, ImageFormat};

/// Electron's `CLIPBOARD_IMAGE_MAX_SOURCE_BYTES`: cap on the PNG that is saved or uploaded.
pub const MAX_PNG_BYTES: usize = 18 * 1024 * 1024;
/// Electron's `CLIPBOARD_IMAGE_MAX_PIXELS`.
pub const MAX_IMAGE_PIXELS: u64 = 32 * 1024 * 1024;
/// An uncompressed TIFF of the largest accepted picture, plus its headers.
const MAX_INPUT_BYTES: u64 = MAX_IMAGE_PIXELS * 4 + 1024 * 1024;
pub const MAX_TEXT_BYTES: usize = 16 * 1024 * 1024;
pub const TEXT_TOO_LARGE: &str =
    "Paste failed: clipboard text is too large for a safe terminal paste.";
const TOO_LARGE: &str = "Clipboard image is too large";

#[derive(Debug, PartialEq)]
pub enum PasteContent {
    Text(String),
    Files(Vec<PathBuf>),
    Image(Image),
    Empty,
}

/// Copied files win unless real text or (with no text) a picture sits beside them; then text, then image.
#[must_use]
pub fn paste_content(item: ClipboardItem) -> PasteContent {
    let mut text = String::new();
    let mut files = Vec::new();
    let mut image = None;
    for entry in item.entries {
        match entry {
            ClipboardEntry::String(string) => text.push_str(string.text()),
            ClipboardEntry::ExternalPaths(paths) => files.extend(paths.paths().iter().cloned()),
            ClipboardEntry::Image(found) => image = image.or(Some(found)),
        }
    }
    let use_files = !files.is_empty()
        && if text.is_empty() {
            image.is_none()
        } else {
            labels_files(&text, &files)
        };
    if use_files {
        PasteContent::Files(files)
    } else if !text.is_empty() {
        PasteContent::Text(text)
    } else if let Some(image) = image {
        PasteContent::Image(image)
    } else {
        PasteContent::Empty
    }
}

fn last_segment(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(path)
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%')
            .then(|| value.get(i + 1..i + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(hex.unwrap_or(bytes[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// True when the text is only one name, path or file URL per copied file.
fn labels_files(text: &str, files: &[PathBuf]) -> bool {
    let mut names: Vec<String> = files
        .iter()
        .map(|path| last_segment(&path.to_string_lossy()).to_owned())
        .collect();
    let mut labels: Vec<String> = text
        .trim()
        .split('\n')
        .take(names.len() + 1)
        .map(|line| {
            let line = line.trim();
            let drive = line.get(1..3).is_some_and(|s| s == ":\\" || s == ":/");
            match line.strip_prefix("file://") {
                Some(url) => {
                    let path = url.find('/').map_or("", |at| &url[at..]);
                    last_segment(&percent_decode(path)).to_owned()
                }
                None if line.starts_with('/') || drive => last_segment(line).to_owned(),
                None => line.to_owned(),
            }
        })
        .collect();
    names.sort();
    labels.sort();
    names == labels
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetShell {
    Posix,
    Windows,
}

fn is_plain(path: &str, extra: &str) -> bool {
    !path.is_empty()
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_./@:-".contains(c) || extra.contains(c))
}

/// One shell word for `path`; `None` when it cannot be spelled safely.
#[must_use]
pub fn quote_path(path: &str, shell: TargetShell) -> Option<String> {
    // Includes C1: U+009B is a one-character CSI and could end a paste frame.
    let control = path.chars().any(char::is_control);
    match shell {
        // PowerShell, cmd and Git Bash disagree on escapes, so names any of them expands are refused.
        TargetShell::Windows
            if control
                || path.contains(['$', '`', '%', '!', '"', '\u{201c}', '\u{201d}', '\u{201e}']) =>
        {
            None
        }
        TargetShell::Windows if is_plain(path, "\\") => Some(path.to_owned()),
        TargetShell::Windows => Some(format!("\"{path}\"")),
        TargetShell::Posix if control => {
            let mut out = String::from("$'");
            for c in path.chars() {
                match c {
                    // Shells without `$'..'` read `\'` as a closing quote, so neither may appear.
                    '\\' => out.push_str("\\x5c"),
                    '\'' => out.push_str("\\x27"),
                    '\t' => out.push_str("\\t"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    c if c.is_control() => {
                        for byte in c.encode_utf8(&mut [0; 4]).bytes() {
                            out.push_str(&format!("\\x{byte:02x}"));
                        }
                    }
                    c => out.push(c),
                }
            }
            out.push('\'');
            Some(out)
        }
        TargetShell::Posix if is_plain(path, "") => Some(path.to_owned()),
        // fish reads `\\` and `\'` inside single quotes, so both go outside them.
        TargetShell::Posix => Some(format!(
            "'{}'",
            path.chars()
                .map(|c| match c {
                    '\\' => r"'\\'".to_owned(),
                    '\'' => r"'\''".to_owned(),
                    c => c.to_string(),
                })
                .collect::<String>()
        )),
    }
}

fn is_image_path(path: &Path) -> bool {
    const EXTENSIONS: [&str; 8] = ["png", "jpg", "jpeg", "gif", "svg", "webp", "bmp", "ico"];
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| EXTENSIONS.iter().any(|e| ext.eq_ignore_ascii_case(e)))
}

/// Bytes to type for copied files, plus whether any path had to be skipped.
/// Image paths go in a paste frame (agent TUIs attach them); others are typed shell-quoted.
#[must_use]
pub fn path_input(paths: &[PathBuf], shell: TargetShell) -> (Vec<u8>, bool) {
    let mut out = String::new();
    let mut skipped = false;
    let raw_image = |path: &Path| {
        let text = path.to_string_lossy();
        let unsafe_chars = match shell {
            TargetShell::Posix => " \"'`$;&|<>(){}[]*?!#\\",
            TargetShell::Windows => " \"'`$;&|<>(){}[]*?!#^%",
        };
        is_image_path(path)
            && !text
                .chars()
                .any(|c| c.is_control() || unsafe_chars.contains(c))
    };
    for (index, path) in paths.iter().enumerate() {
        let text = path.to_string_lossy();
        let next = paths.get(index + 1);
        let Some(word) = quote_path(&text, shell) else {
            skipped = true;
            continue;
        };
        if is_image_path(path) && !text.chars().any(char::is_control) {
            let framed = if raw_image(path) {
                text.to_string()
            } else if shell == TargetShell::Windows {
                word
            } else {
                text.chars()
                    .flat_map(|c| {
                        let keep =
                            !c.is_ascii() || c.is_ascii_alphanumeric() || "_./@:-".contains(c);
                        (!keep).then_some('\\').into_iter().chain([c])
                    })
                    .collect()
            };
            out.push_str(&format!("\x1b[200~{framed}\x1b[201~"));
            if next.is_some_and(|next| !(raw_image(path) && raw_image(next))) {
                out.push(' ');
            }
        } else {
            out.push_str(&word);
            out.push(' ');
        }
    }
    (out.into_bytes(), skipped)
}

/// PNG bytes for a clipboard image. Sizes are checked from the header, before any decode.
pub fn image_png(image: Image) -> Result<Vec<u8>, String> {
    let bytes = image.bytes;
    if bytes.len() as u64 > MAX_INPUT_BYTES {
        return Err(TOO_LARGE.into());
    }
    let unreadable = |_| String::from("Clipboard image could not be read");
    let reader = || {
        image::ImageReader::new(Cursor::new(&bytes))
            .with_guessed_format()
            .map_err(|_| String::from("Clipboard image could not be read"))
    };
    let (width, height) = reader()?.into_dimensions().map_err(unreadable)?;
    let pixels = u64::from(width) * u64::from(height);
    if pixels == 0 || pixels > MAX_IMAGE_PIXELS {
        return Err(TOO_LARGE.into());
    }
    if image.format == ImageFormat::Png
        && bytes.starts_with(b"\x89PNG")
        && bytes.len() <= MAX_PNG_BYTES
    {
        return Ok(bytes);
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(width);
    limits.max_image_height = Some(height);
    limits.max_alloc = Some(MAX_IMAGE_PIXELS * 8);
    let mut limited = reader()?;
    limited.limits(limits);
    let mut decoded = limited.decode().map_err(unreadable)?;
    drop(bytes);
    // Electron shrinks a re-encoded picture that outgrows the cap instead of refusing it.
    for _ in 0..6 {
        let mut png = Cursor::new(Vec::new());
        decoded
            .write_to(&mut png, image::ImageFormat::Png)
            .map_err(unreadable)?;
        let png = png.into_inner();
        if png.len() <= MAX_PNG_BYTES {
            return Ok(png);
        }
        let scale = 0.9 * (MAX_PNG_BYTES as f64 / png.len() as f64).sqrt().min(1.0);
        let edge = |side: u32| ((f64::from(side) * scale) as u32).max(1);
        decoded = decoded.resize_exact(
            edge(decoded.width()),
            edge(decoded.height()),
            image::imageops::FilterType::Triangle,
        );
    }
    Err(TOO_LARGE.into())
}

/// Electron's `orca-paste-<ms>-<uuid>.png`.
#[must_use]
pub fn pasted_image_name() -> String {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    format!("orca-paste-{ms}-{}.png", uuid::Uuid::new_v4())
}

/// Writes a new owner-only file in `dir`. Like Electron, the OS owns temp cleanup.
pub fn write_temp_image(dir: &Path, png: &[u8]) -> std::io::Result<PathBuf> {
    let path = dir.join(pasted_image_name());
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    if let Err(error) = options.open(&path)?.write_all(png) {
        let _ = std::fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{ClipboardString, ExternalPaths};

    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        image::RgbaImage::new(1, 1)
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out[16..20].copy_from_slice(&width.to_be_bytes());
        out[20..24].copy_from_slice(&height.to_be_bytes());
        let mut crc = flate2::Crc::new();
        crc.update(&out[12..29]);
        out[29..33].copy_from_slice(&crc.sum().to_be_bytes());
        out
    }

    #[test]
    fn declared_size_is_refused_before_decoding() {
        let png = |bytes| image_png(Image::from_bytes(ImageFormat::Png, bytes));
        assert_eq!(png(png_header(60_000, 60_000)), Err(TOO_LARGE.into()));
        assert_eq!(png(png_header(5_793, 5_793)), Err(TOO_LARGE.into()));
        assert!(png(png_header(6_016, 3_384)).is_ok());
        assert!(png(png_header(1, 1)).is_ok());
    }

    #[test]
    fn hostile_names_stay_one_inert_word() {
        let posix = |p| quote_path(p, TargetShell::Posix).unwrap();
        assert_eq!(posix("/a b'; rm -rf ~ #"), r#"'/a b'\''; rm -rf ~ #'"#);
        assert_eq!(posix("/x\n\x1b[201~'y"), r"$'/x\n\x1b[201~\x27y'");
        assert_eq!(posix("$(id)"), "'$(id)'");
        assert_eq!(posix(r"a\';id"), r"'a'\\''\'';id'");
        assert_eq!(
            quote_path(r"C:\a & calc", TargetShell::Windows).unwrap(),
            r#""C:\a & calc""#
        );
        for name in [
            "x !#;calc;#.txt",
            "$(calc).png",
            "`calc`",
            "%x%",
            "a\u{201d};calc;#",
        ] {
            assert_eq!(
                path_input(&[name.into()], TargetShell::Windows),
                (vec![], true)
            );
        }
        assert_eq!(quote_path("a\rb", TargetShell::Windows), None);
        let (bytes, _) = path_input(&["/t/$(id);\x1b.png".into()], TargetShell::Posix);
        assert_eq!(bytes, br"$'/t/$(id);\x1b.png' ");
        let (bytes, _) = path_input(&["/t/a\u{9b}201~;id.png".into()], TargetShell::Posix);
        assert_eq!(bytes, br"$'/t/a\xc2\x9b201~;id.png' ");
        assert_eq!(quote_path("a\u{85}", TargetShell::Windows), None);
        let pasted = crate::encode_paste(
            "a\u{9b}201~b",
            alacritty_terminal::term::TermMode::BRACKETED_PASTE,
        );
        assert_eq!(pasted, b"\x1b[200~a201~b\x1b[201~");
        let (bytes, _) = path_input(&["/t/$(id).png".into()], TargetShell::Posix);
        assert_eq!(bytes, b"\x1b[200~/t/\\$\\(id\\).png\x1b[201~");
    }

    #[test]
    fn priority_is_files_then_text_then_image() {
        let text = |t: &str| ClipboardEntry::String(ClipboardString::new(t.into()));
        let files = || {
            ClipboardEntry::ExternalPaths(ExternalPaths(
                ["/d/a b.txt".into()].into_iter().collect(),
            ))
        };
        let image = || ClipboardEntry::Image(Image::from_bytes(ImageFormat::Png, vec![1]));
        let of = |entries| paste_content(ClipboardItem { entries });
        let is_files = |content| matches!(content, PasteContent::Files(_));
        assert!(is_files(of(vec![files()])));
        assert!(is_files(of(vec![files(), text("a b.txt"), image()])));
        assert!(is_files(of(vec![files(), text("file:///d/a%20b.txt")])));
        assert_eq!(
            of(vec![files(), text("hi")]),
            PasteContent::Text("hi".into())
        );
        assert!(matches!(of(vec![files(), image()]), PasteContent::Image(_)));
        assert_eq!(
            of(vec![image(), text("hi")]),
            PasteContent::Text("hi".into())
        );
    }

    #[cfg(unix)]
    #[test]
    fn hostile_control_name_runs_nothing_in_real_shells() {
        let name = "a\x01\\'; : > ran; echo '";
        let quoted = quote_path(name, TargetShell::Posix).unwrap();
        for shell in ["/bin/sh", "/bin/dash", "/bin/bash", "/bin/zsh"] {
            if !std::path::Path::new(shell).exists() {
                continue;
            }
            let dir = tempfile::tempdir().unwrap();
            let out = std::process::Command::new(shell)
                .args(["-c", &format!("printf %s {quoted}")])
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(!dir.path().join("ran").exists(), "{shell} ran the name");
            if shell.ends_with("bash") || shell.ends_with("zsh") {
                assert_eq!(out.stdout, name.as_bytes(), "{shell}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn saved_image_is_owner_only() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = write_temp_image(dir.path(), b"png").unwrap();
        let mode = std::fs::metadata(path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
