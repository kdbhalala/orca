//! Where a link or image destination points. Everything not listed here does nothing.

use std::path::{Component, Path, PathBuf};

#[derive(Debug, PartialEq)]
pub enum Target {
    Anchor(String),
    External(String),
    /// A file in the workspace, with its `#fragment`.
    File(PathBuf, Option<String>),
    /// A path that leaves the workspace.
    Outside(PathBuf),
}

/// Resolves `url` written in a document in folder `base`, inside workspace `root`.
pub fn target(base: &Path, root: &Path, url: &str) -> Option<Target> {
    if orca_os::links::is_external_url(url) {
        return Some(Target::External(url.to_owned()));
    }
    if let Some(id) = url.strip_prefix('#') {
        return Some(Target::Anchor(decode(id)?.to_lowercase()));
    }
    // A colon before any slash is a scheme (or a Windows drive); both are refused.
    if url.split(['/', '#', '?']).next()?.contains(':') || url.starts_with("//") {
        return None;
    }
    let (path, fragment) = url.split_once('#').unwrap_or((url, ""));
    let path = decode(path.split('?').next()?)?;
    // `%2F%2Fhost` decodes to a Windows network path, which would send credentials.
    if path.is_empty()
        || path.starts_with("//")
        || path.contains(['\\', ':'])
        || path.chars().any(char::is_control)
    {
        return None;
    }
    let mut file = base.to_owned();
    // `join` replaces the base for an absolute path.
    for part in Path::new(&path).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if !file.pop() {
                    return None;
                }
            }
            part => file.push(part),
        }
    }
    let inside =
        file.starts_with(root) && !file.components().any(|c| matches!(c, Component::ParentDir));
    Some(if inside {
        Target::File(
            file,
            (!fragment.is_empty())
                .then(|| decode(fragment).map(|f| f.to_lowercase()))
                .flatten(),
        )
    } else {
        Target::Outside(file)
    })
}

fn decode(text: &str) -> Option<String> {
    Some(
        percent_encoding::percent_decode_str(text)
            .decode_utf8()
            .ok()?
            .into_owned(),
    )
}
