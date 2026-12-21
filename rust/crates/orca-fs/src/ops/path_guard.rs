//! Strict workspace path boundary, symlink canonicalization, and Windows name guards (T26).

use std::collections::HashSet;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::ops::FsError;

#[cfg(any(target_os = "windows", target_os = "macos"))]
const CASE_INSENSITIVE_PATHS: bool = true;
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
const CASE_INSENSITIVE_PATHS: bool = false;

/// Strips Windows `\\?\` verbatim prefixes so lexical and canonical paths compare uniformly.
pub fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let text = path.to_string_lossy();
        if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{unc}"));
        }
        if let Some(stripped) = text.strip_prefix(r"\\?\") {
            let bytes = stripped.as_bytes();
            if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
                return PathBuf::from(stripped);
            }
        }
    }
    path
}

/// Canonicalizes `path`, or its deepest existing ancestor when missing, stripping Windows verbatim prefixes.
pub fn canonicalize_clean(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return strip_windows_verbatim(canonical);
    }
    let mut tail = Vec::new();
    let mut cursor = path;
    while let Some(parent) = cursor.parent() {
        if parent.parent().is_none() {
            break;
        }
        if let Some(name) = cursor.file_name() {
            tail.push(name.to_os_string());
        }
        if let Ok(canonical_parent) = std::fs::canonicalize(parent) {
            let mut result = strip_windows_verbatim(canonical_parent);
            for part in tail.into_iter().rev() {
                result.push(part);
            }
            return result;
        }
        cursor = parent;
    }
    strip_windows_verbatim(path.to_path_buf())
}

/// Lexically resolves `.` and `..` without touching the filesystem.
/// Returns `None` if a relative path escapes above root via `..`.
pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() && !path.is_absolute() {
                    out.push("..");
                }
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    out
}

fn components_equal(a: Component<'_>, b: Component<'_>) -> bool {
    if a == b {
        return true;
    }
    if !CASE_INSENSITIVE_PATHS {
        return false;
    }
    let a_str = a.as_os_str().to_string_lossy();
    let b_str = b.as_os_str().to_string_lossy();
    a_str.eq_ignore_ascii_case(&b_str) || a_str.to_lowercase() == b_str.to_lowercase()
}

/// Checks containment strictly by path spelling without filesystem I/O.
pub fn is_descendant_or_equal_exact(target: &Path, base: &Path) -> bool {
    let mut target_iter = target.components();
    for base_comp in base.components() {
        match target_iter.next() {
            Some(target_comp) if components_equal(target_comp, base_comp) => {}
            _ => return false,
        }
    }
    true
}

/// Returns true if `a` and `b` denote the same filesystem object (nonzero dev+ino on Unix).
#[cfg(unix)]
fn is_same_filesystem_object(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(ma), Ok(mb)) => ma.ino() != 0 && ma.dev() == mb.dev() && ma.ino() == mb.ino(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn is_same_filesystem_object(_a: &Path, _b: &Path) -> bool {
    false
}

/// Strips `base` from `target` if contained, respecting platform case rules.
pub fn strip_prefix_clean(target: &Path, base: &Path) -> Option<PathBuf> {
    let mut target_iter = target.components();
    for base_comp in base.components() {
        let target_comp = target_iter.next()?;
        if !components_equal(target_comp, base_comp) {
            return None;
        }
    }
    let mut rel = PathBuf::new();
    for rest in target_iter {
        rel.push(rest.as_os_str());
    }
    Some(rel)
}

/// Validates a relative path from an untrusted caller and joins it onto `root`.
/// Rejects NUL bytes, absolute paths, Windows drive prefixes, and `..` escapes.
pub fn join_safe_relative_path(root: &Path, relative_path: &str) -> Result<PathBuf, FsError> {
    if relative_path.contains('\0') {
        return Err(FsError::InvalidPath("path contains NUL byte".into()));
    }
    let rel = Path::new(relative_path);
    if rel.is_absolute() || has_windows_drive_or_root_prefix(relative_path) {
        return Err(FsError::PathOutsideAllowedRoots(relative_path.into()));
    }
    let mut depth: usize = 0;
    let mut clean = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => {
                clean.push(seg);
                depth += 1;
            }
            Component::ParentDir => {
                if depth == 0 {
                    return Err(FsError::PathOutsideAllowedRoots(relative_path.into()));
                }
                clean.pop();
                depth -= 1;
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(FsError::PathOutsideAllowedRoots(relative_path.into()));
            }
        }
    }
    Ok(if clean.as_os_str().is_empty() {
        root.to_path_buf()
    } else {
        root.join(clean)
    })
}

/// Catches Unix-hosted checks against Windows-style absolute paths such as `C:\foo` or `\\host\share`.
fn has_windows_drive_or_root_prefix(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return true;
    }
    raw.starts_with(r"\\")
}

/// Checks whether a filename is reserved or unusable on Windows (device names, trailing dot/space, forbidden chars).
pub fn is_windows_unusable_name(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." {
        return false;
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return true;
    }
    if name
        .bytes()
        .any(|b| matches!(b, b'<' | b'>' | b':' | b'"' | b'|' | b'?' | b'*'))
    {
        return true;
    }
    is_windows_reserved_device_name(name)
}

/// Matches Windows reserved device stems (`CON`, `PRN`, `AUX`, `NUL`, `COM0-9`, `LPT0-9`, `CONIN$`, `CONOUT$`, `CLOCK$`).
pub fn is_windows_reserved_device_name(name: &str) -> bool {
    let stem = name.split(['.', ':']).next().unwrap_or(name);
    let trimmed = stem.trim_end_matches(' ');
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "con" | "prn" | "aux" | "nul" | "conin$" | "conout$" | "clock$"
    ) {
        return true;
    }
    if let Some(rest) = lower
        .strip_prefix("com")
        .or_else(|| lower.strip_prefix("lpt"))
    {
        let mut chars = rest.chars();
        if let (Some(ch), None) = (chars.next(), chars.next()) {
            return ch.is_ascii_digit() || matches!(ch, '\u{00B9}' | '\u{00B2}' | '\u{00B3}');
        }
    }
    false
}

/// Enforces Windows-usable entry names on the current platform (skipping WSL UNC paths).
pub fn assert_windows_usable_entry_name(path: &Path) -> Result<(), FsError> {
    if cfg!(target_os = "windows") {
        let text = path.to_string_lossy();
        if text.starts_with(r"\\wsl") {
            return Ok(());
        }
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && is_windows_unusable_name(name)
        {
            return Err(FsError::InvalidPath(format!(
                "'{name}' cannot be used as a file or folder name on Windows"
            )));
        }
    }
    Ok(())
}

/// Options controlling how `WorkspacePathGuard` resolves a path.
#[derive(Debug, Clone, Copy, Default)]
pub struct ResolveOptions {
    /// Canonicalize parent directories while keeping the leaf symlink intact (for rename/delete).
    pub preserve_symlink: bool,
}

/// Allowed workspace roots enforced on every filesystem read, write, preview, and mutation.
#[derive(Debug, Clone)]
pub struct WorkspacePathGuard {
    /// Roots whose own ancestor symlinks (e.g. macOS `/var` -> `/private/var`) may resolve.
    canonicalizable_roots: Vec<PathBuf>,
    /// Precomputed canonical equivalents of `canonicalizable_roots`.
    canonical_roots: Vec<PathBuf>,
    /// Roots matched strictly as spelled; if replaced by a symlink, containment fails closed.
    exact_roots: Vec<PathBuf>,
}

impl WorkspacePathGuard {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root_path = normalize_lexical(&strip_windows_verbatim(root.into()));
        let canonical = canonicalize_clean(&root_path);
        let mut canonical_roots = vec![canonical];
        let canonicalizable_roots = vec![root_path];
        canonical_roots.dedup();
        Self {
            canonicalizable_roots,
            canonical_roots,
            exact_roots: Vec::new(),
        }
    }

    pub fn with_extra_roots<I, P>(mut self, roots: I) -> Self
    where
        I: IntoIterator<Item = P>,
        P: Into<PathBuf>,
    {
        for root in roots {
            let clean = normalize_lexical(&strip_windows_verbatim(root.into()));
            let canon = canonicalize_clean(&clean);
            self.canonicalizable_roots.push(clean);
            self.canonical_roots.push(canon);
        }
        self
    }

    pub fn with_exact_roots<I, P>(mut self, roots: I) -> Self
    where
        I: IntoIterator<Item = P>,
        P: Into<PathBuf>,
    {
        for root in roots {
            self.exact_roots
                .push(normalize_lexical(&strip_windows_verbatim(root.into())));
        }
        self
    }

    /// Primary workspace root as configured (normalized lexically).
    pub fn primary_root(&self) -> Option<&Path> {
        self.canonicalizable_roots.first().map(PathBuf::as_path)
    }

    /// Canonicalized primary workspace root.
    pub fn primary_canonical_root(&self) -> Option<&Path> {
        self.canonical_roots.first().map(PathBuf::as_path)
    }

    /// Returns true if `target` (already lexically normalized) sits within any allowed root.
    fn is_contained_lexical(&self, target: &Path) -> bool {
        if self
            .exact_roots
            .iter()
            .any(|r| is_descendant_or_equal_exact(target, r))
        {
            return true;
        }
        if self
            .canonicalizable_roots
            .iter()
            .any(|r| is_descendant_or_equal_exact(target, r))
        {
            return true;
        }
        if self
            .canonical_roots
            .iter()
            .any(|r| is_descendant_or_equal_exact(target, r))
        {
            return true;
        }
        // Identity proof fallback for distinct Unicode normalization forms pointing to the same dir.
        if !target.as_os_str().is_ascii() {
            for base in self
                .canonicalizable_roots
                .iter()
                .chain(self.canonical_roots.iter())
            {
                if !base.as_os_str().is_ascii()
                    && target.components().count() >= base.components().count()
                {
                    let mut ancestor = target.to_path_buf();
                    let extra = target.components().count() - base.components().count();
                    for _ in 0..extra {
                        ancestor.pop();
                    }
                    if is_same_filesystem_object(&ancestor, base) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Checks containment against canonical roots only (after realpath resolution).
    fn is_contained_real(&self, real_target: &Path, lexical_source: &Path) -> bool {
        if self
            .exact_roots
            .iter()
            .any(|r| is_descendant_or_equal_exact(real_target, r))
        {
            return true;
        }
        if self
            .canonical_roots
            .iter()
            .any(|r| is_descendant_or_equal_exact(real_target, r))
        {
            return true;
        }
        for (raw_root, canon_root) in self
            .canonicalizable_roots
            .iter()
            .zip(self.canonical_roots.iter())
        {
            if is_descendant_or_equal_exact(lexical_source, raw_root)
                && is_descendant_or_equal_exact(real_target, canon_root)
            {
                return true;
            }
        }
        false
    }

    /// Resolves and authorizes an arbitrary path (absolute or relative to the primary root).
    pub fn resolve(&self, target: &Path, options: ResolveOptions) -> Result<PathBuf, FsError> {
        let raw_text = target.to_string_lossy();
        if raw_text.contains('\0') {
            return Err(FsError::InvalidPath("path contains NUL byte".into()));
        }

        let lexical = if target.is_absolute() {
            normalize_lexical(&strip_windows_verbatim(target.to_path_buf()))
        } else {
            let root = self
                .primary_root()
                .ok_or_else(|| FsError::PathOutsideAllowedRoots(target.display().to_string()))?;
            let joined = join_safe_relative_path(root, &raw_text)?;
            normalize_lexical(&strip_windows_verbatim(joined))
        };

        if !self.is_contained_lexical(&lexical) {
            return Err(FsError::PathOutsideAllowedRoots(
                target.display().to_string(),
            ));
        }

        if options.preserve_symlink {
            let Some(parent) = lexical.parent() else {
                return Err(FsError::PathOutsideAllowedRoots(
                    target.display().to_string(),
                ));
            };
            let Some(file_name) = lexical.file_name() else {
                return self.resolve_existing_or_missing(&lexical);
            };
            match std::fs::canonicalize(parent) {
                Ok(real_parent) => {
                    let clean_parent = strip_windows_verbatim(real_parent);
                    let candidate = clean_parent.join(file_name);
                    if !self.is_contained_real(&candidate, &lexical) {
                        return Err(FsError::PathOutsideAllowedRoots(
                            target.display().to_string(),
                        ));
                    }
                    return Ok(candidate);
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    return self.resolve_missing_path(&lexical);
                }
                Err(err) => return Err(FsError::Io(err)),
            }
        }

        self.resolve_existing_or_missing(&lexical)
    }

    /// Resolves and authorizes a relative path strictly beneath the primary workspace root.
    pub fn resolve_relative(
        &self,
        relative_path: &str,
        options: ResolveOptions,
    ) -> Result<PathBuf, FsError> {
        let root = self
            .primary_root()
            .ok_or_else(|| FsError::PathOutsideAllowedRoots(relative_path.into()))?;
        let joined = join_safe_relative_path(root, relative_path)?;
        self.resolve(&joined, options)
    }

    fn resolve_existing_or_missing(&self, lexical: &Path) -> Result<PathBuf, FsError> {
        match std::fs::canonicalize(lexical) {
            Ok(real) => {
                let real_clean = strip_windows_verbatim(real);
                if !self.is_contained_real(&real_clean, lexical) {
                    return Err(FsError::PathOutsideAllowedRoots(
                        lexical.display().to_string(),
                    ));
                }
                Ok(real_clean)
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => self.resolve_missing_path(lexical),
            Err(err) => Err(FsError::Io(err)),
        }
    }

    fn resolve_missing_path(&self, lexical: &Path) -> Result<PathBuf, FsError> {
        let mut existing_ancestor = lexical.to_path_buf();
        let mut missing_segments = Vec::new();
        let mut visited_depth = 0usize;

        loop {
            match std::fs::canonicalize(&existing_ancestor) {
                Ok(real_ancestor) => {
                    let mut candidate = strip_windows_verbatim(real_ancestor);
                    for seg in missing_segments.into_iter().rev() {
                        candidate.push(seg);
                    }
                    if !self.is_contained_real(&candidate, lexical) {
                        return Err(FsError::PathOutsideAllowedRoots(
                            lexical.display().to_string(),
                        ));
                    }
                    return Ok(candidate);
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    // Reject dangling symlinks: writes would create a target canonicalize cannot authorize.
                    if is_symlink(&existing_ancestor)? {
                        return Err(FsError::PathOutsideAllowedRoots(
                            lexical.display().to_string(),
                        ));
                    }
                    let Some(name) = existing_ancestor.file_name().map(PathBuf::from) else {
                        return Err(FsError::Io(err));
                    };
                    let Some(parent) = existing_ancestor.parent().map(PathBuf::from) else {
                        return Err(FsError::Io(err));
                    };
                    if parent == existing_ancestor || visited_depth > 256 {
                        return Err(FsError::Io(err));
                    }
                    missing_segments.push(name);
                    existing_ancestor = parent;
                    visited_depth += 1;
                }
                Err(err) => return Err(FsError::Io(err)),
            }
        }
    }

    /// Returns unique canonical roots for deduplicating checks or diagnostics.
    pub fn canonical_roots_set(&self) -> HashSet<PathBuf> {
        self.canonical_roots.iter().cloned().collect()
    }
}

fn is_symlink(path: &Path) -> Result<bool, FsError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => Ok(meta.file_type().is_symlink()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(FsError::Io(err)),
    }
}
