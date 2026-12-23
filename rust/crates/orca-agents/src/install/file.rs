//! Reads and publishes user-owned config files. A write is atomic, keeps the mode and a
//! symlink, rolls one `.bak`, and never replaces bytes other than the ones it was made from.

use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::InstallError;

/// `None` only when the file is absent; any other failure must not lead to a write.
pub(super) fn read(path: &Path) -> Result<Option<String>, InstallError> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(InstallError::io(path, e)),
    }
}

/// A symlinked config is written at its target; a dangling link fails.
fn resolve(path: &Path) -> Result<PathBuf, InstallError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            fs::canonicalize(path).map_err(|e| InstallError::io(path, e))
        }
        Ok(_) => Ok(path.to_owned()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(path.to_owned()),
        Err(e) => Err(InstallError::io(path, e)),
    }
}

fn write_new(path: &Path, content: &str, mode: Option<u32>) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if let Some(mode) = mode {
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
    }
    let mut file = options.open(path)?;
    file.write_all(content.as_bytes())?;
    #[cfg(unix)]
    if let Some(mode) = mode {
        // The umask must not narrow the mode the user's file had.
        file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    file.sync_all()
}

fn mode_of(path: &Path) -> Option<u32> {
    #[cfg(unix)]
    return fs::metadata(path)
        .ok()
        .map(|m| std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o777);
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

fn temp_beside(path: &Path) -> PathBuf {
    path.with_file_name(format!(".{}.tmp", uuid::Uuid::new_v4()))
}

/// Publishes `next` if the file still holds `seen`; `Ok(false)` when another writer got there.
pub(super) fn publish(
    path: &Path,
    seen: Option<&str>,
    next: &str,
    default_mode: Option<u32>,
) -> Result<bool, InstallError> {
    if seen == Some(next) {
        return Ok(true);
    }
    let target = resolve(path)?;
    let fail = |e| InstallError::io(&target, e);
    if let Some(dir) = target.parent() {
        fs::create_dir_all(dir).map_err(fail)?;
    }
    let tmp = temp_beside(&target);
    let outcome = (|| {
        write_new(&tmp, next, mode_of(&target).or(default_mode)).map_err(fail)?;
        if read(&target)?.as_deref() != seen {
            return Ok(false);
        }
        if let Some(seen) = seen
            && !seen.trim_matches(['\0', ' ', '\t', '\r', '\n']).is_empty()
        {
            let mut backup = target.clone().into_os_string();
            backup.push(".bak");
            let backup = PathBuf::from(backup);
            if fs::symlink_metadata(&backup).is_ok_and(|m| m.file_type().is_symlink()) {
                return Err(InstallError::Refused(format!(
                    "{} is a symlink, so it is not overwritten",
                    backup.display()
                )));
            }
            let staged = temp_beside(&backup);
            fs::copy(&target, &staged)
                .and_then(|_| fs::rename(&staged, &backup))
                .map_err(fail)?;
        }
        fs::rename(&tmp, &target).map_err(fail)?;
        Ok(true)
    })();
    let _ = fs::remove_file(&tmp);
    outcome
}

/// Reads, edits and publishes, redoing the edit when another writer saved in between.
/// `edit` returns `None` to leave the file alone.
pub(super) fn edit(
    path: &Path,
    default_mode: Option<u32>,
    mut edit: impl FnMut(Option<&str>) -> Result<Option<String>, InstallError>,
) -> Result<(), InstallError> {
    for _ in 0..3 {
        let seen = read(path)?;
        let Some(next) = edit(seen.as_deref())? else {
            return Ok(());
        };
        if publish(path, seen.as_deref(), &next, default_mode)? {
            return Ok(());
        }
    }
    Err(InstallError::Refused(format!(
        "{} kept changing while Orca was updating it",
        path.display()
    )))
}

/// A JSON object file. An absent file is an empty object; anything unparsable is an error.
pub(super) fn parse_object(
    path: &Path,
    text: Option<&str>,
) -> Result<Map<String, Value>, InstallError> {
    let Some(text) = text else {
        return Ok(Map::new());
    };
    match serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(text)) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(InstallError::Unparsable(path.to_owned())),
    }
}

/// `JSON.stringify(value, null, 2)` plus a newline, as the TypeScript app writes it.
pub(super) fn to_json(value: &Map<String, Value>) -> Result<String, InstallError> {
    serde_json::to_string_pretty(value)
        .map(|text| text + "\n")
        .map_err(|e| InstallError::Refused(e.to_string()))
}

/// Rewrites a JSON object file only when `change` altered its content.
pub(super) fn edit_json(
    path: &Path,
    mut change: impl FnMut(&mut Map<String, Value>) -> Result<(), InstallError>,
) -> Result<(), InstallError> {
    edit(path, None, |seen| {
        let before = parse_object(path, seen)?;
        let mut after = before.clone();
        change(&mut after)?;
        if after == before {
            return Ok(None);
        }
        to_json(&after).map(Some)
    })
}

/// The managed script, readable by hooks that run while it is replaced. Mode 0755.
pub(super) fn write_script(path: &Path, content: &str) -> Result<(), InstallError> {
    let fail = |e| InstallError::io(path, e);
    if fs::read(path).is_ok_and(|held| held == content.as_bytes()) {
        #[cfg(unix)]
        if mode_of(path) != Some(0o755) {
            fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
                .map_err(fail)?;
        }
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(fail)?;
    }
    let tmp = temp_beside(path);
    let written = write_new(&tmp, content, Some(0o755))
        .and_then(|()| fs::rename(&tmp, path))
        .map_err(fail);
    let _ = fs::remove_file(&tmp);
    written
}
