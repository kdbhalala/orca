//! Path filtering and shallow `.git` allowlists ported from `native/orca-sidecar/src/filter.rs`.

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use regex::{Regex, RegexBuilder, RegexSet, RegexSetBuilder};

use crate::ops::path_guard::{canonicalize_clean, strip_windows_verbatim};
use crate::watch::types::{WatchError, WatchMode, WatchOptions};

#[cfg(any(target_os = "windows", target_os = "macos"))]
const CASE_INSENSITIVE_PATHS: bool = true;
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
const CASE_INSENSITIVE_PATHS: bool = false;

enum RegexMatcher {
    Set(RegexSet),
    Individual(Vec<Regex>),
}

impl RegexMatcher {
    fn compile(
        patterns: &[String],
        case_insensitive: bool,
        error_prefix: &str,
    ) -> Result<Option<Self>, WatchError> {
        if patterns.is_empty() {
            return Ok(None);
        }
        match RegexSetBuilder::new(patterns)
            .case_insensitive(case_insensitive)
            .build()
        {
            Ok(set) => Ok(Some(Self::Set(set))),
            Err(regex::Error::CompiledTooBig(_)) => {
                let mut compiled = Vec::with_capacity(patterns.len());
                for pattern in patterns {
                    let re = RegexBuilder::new(pattern)
                        .case_insensitive(case_insensitive)
                        .build()
                        .map_err(|err| {
                            WatchError::InvalidFilter(format!("{error_prefix}: {err}"))
                        })?;
                    compiled.push(re);
                }
                Ok(Some(Self::Individual(compiled)))
            }
            Err(err) => Err(WatchError::InvalidFilter(format!("{error_prefix}: {err}"))),
        }
    }

    fn is_match(&self, text: &str) -> bool {
        match self {
            Self::Set(set) => set.is_match(text),
            Self::Individual(regexes) => regexes.iter().any(|re| re.is_match(text)),
        }
    }
}

/// String-only path filter avoiding `stat()` on excluded trees and macOS TCC-protected directories.
pub struct WatchFilter {
    root: PathBuf,
    shallow: bool,
    ignore_paths: Vec<PathBuf>,
    ignore_glob_set: Option<RegexMatcher>,
    ignore_pattern_set: Option<RegexMatcher>,
    include_rel: HashSet<String>,
    include_paths: Vec<PathBuf>,
    shallow_subdirs: Vec<PathBuf>,
}

/// On macOS, normalize strings to Unicode NFC via CoreFoundation so APFS/HFS+ NFD filenames match NFC rules.
#[cfg(target_os = "macos")]
fn normalize_macos_unicode(input: &str) -> Cow<'_, str> {
    if input.is_ascii() {
        return Cow::Borrowed(input);
    }
    use std::ffi::c_void;
    type CFIndex = isize;
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_STRING_NORMALIZATION_FORM_C: CFIndex = 2;
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithBytes(
            alloc: *const c_void,
            bytes: *const u8,
            num_bytes: CFIndex,
            encoding: u32,
            is_external_representation: u8,
        ) -> *const c_void;
        fn CFStringCreateMutableCopy(
            alloc: *const c_void,
            max_length: CFIndex,
            the_string: *const c_void,
        ) -> *mut c_void;
        fn CFStringNormalize(the_string: *mut c_void, the_form: CFIndex);
        fn CFStringGetLength(the_string: *const c_void) -> CFIndex;
        fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
        fn CFStringGetCString(
            the_string: *const c_void,
            buffer: *mut u8,
            buffer_size: CFIndex,
            encoding: u32,
        ) -> u8;
        fn CFRelease(cf: *const c_void);
    }
    // SAFETY: All CF objects created here are null-checked and released before returning.
    unsafe {
        let cf_str = CFStringCreateWithBytes(
            std::ptr::null(),
            input.as_ptr(),
            input.len() as CFIndex,
            K_CF_STRING_ENCODING_UTF8,
            0,
        );
        if cf_str.is_null() {
            return Cow::Borrowed(input);
        }
        let mutable = CFStringCreateMutableCopy(std::ptr::null(), 0, cf_str);
        CFRelease(cf_str);
        if mutable.is_null() {
            return Cow::Borrowed(input);
        }
        CFStringNormalize(mutable, K_CF_STRING_NORMALIZATION_FORM_C);
        let len = CFStringGetLength(mutable);
        let max_bytes = CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) + 1;
        let mut out = if max_bytes > 0 {
            vec![0u8; max_bytes as usize]
        } else {
            Vec::new()
        };
        let ok = if !out.is_empty() {
            CFStringGetCString(
                mutable,
                out.as_mut_ptr(),
                max_bytes,
                K_CF_STRING_ENCODING_UTF8,
            ) != 0
        } else {
            false
        };
        CFRelease(mutable.cast());
        if ok {
            let nul = out.iter().position(|&b| b == 0).unwrap_or(out.len());
            if let Ok(s) = std::str::from_utf8(&out[..nul]) {
                return Cow::Owned(s.to_string());
            }
        }
    }
    Cow::Borrowed(input)
}

#[cfg(not(target_os = "macos"))]
fn normalize_macos_unicode(input: &str) -> Cow<'_, str> {
    Cow::Borrowed(input)
}

fn is_glob_pattern(pattern: &str) -> bool {
    let bytes = pattern.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if matches!(b, b'*' | b'?' | b'[' | b']' | b'{' | b'}') {
            return true;
        }
        if matches!(b, b'@' | b'+') && bytes.get(idx + 1) == Some(&b'(') {
            return true;
        }
    }
    false
}

/// Converts a Parcel-style glob (including extglobs like `**/*.@(log|bak)`) to an anchored regex.
fn glob_to_regex_source(pattern: &str) -> String {
    #[cfg(target_os = "windows")]
    let normalized = pattern.replace('\\', "/");
    #[cfg(not(target_os = "windows"))]
    let normalized = pattern.to_string();
    let chars: Vec<char> = normalized.chars().collect();
    let mut out = String::from("^");
    let mut i = 0usize;
    let mut brace_depth = 0usize;
    let mut literal_paren_depth = 0usize;
    let mut extglob_stack: Vec<char> = Vec::new();
    while i < chars.len() {
        if matches!(chars[i], '@' | '+' | '*' | '?') && i + 1 < chars.len() && chars[i + 1] == '(' {
            extglob_stack.push(chars[i]);
            i += 2;
            out.push_str("(?:");
            continue;
        }
        match chars[i] {
            '(' => {
                if !extglob_stack.is_empty() {
                    literal_paren_depth += 1;
                }
                out.push_str("\\(");
                i += 1;
            }
            ')' if literal_paren_depth > 0 => {
                literal_paren_depth -= 1;
                out.push_str("\\)");
                i += 1;
            }
            ')' if !extglob_stack.is_empty() => {
                let kind = extglob_stack.pop().unwrap_or('@');
                i += 1;
                out.push(')');
                match kind {
                    '+' => out.push('+'),
                    '*' => out.push('*'),
                    '?' => out.push('?'),
                    _ => {}
                }
            }
            '|' if !extglob_stack.is_empty() && literal_paren_depth == 0 => {
                i += 1;
                out.push('|');
            }
            '*' => {
                if i + 1 < chars.len() && chars[i + 1] == '*' {
                    i += 2;
                    if i < chars.len() && chars[i] == '/' {
                        i += 1;
                        out.push_str("(?:.*/)?");
                    } else {
                        out.push_str(".*");
                    }
                } else {
                    i += 1;
                    out.push_str("[^/]*");
                }
            }
            '?' => {
                i += 1;
                out.push_str("[^/]");
            }
            '{' => {
                brace_depth += 1;
                i += 1;
                out.push_str("(?:");
            }
            '}' if brace_depth > 0 => {
                brace_depth -= 1;
                i += 1;
                out.push(')');
            }
            ',' if brace_depth > 0 => {
                i += 1;
                out.push('|');
            }
            '[' => {
                let start = i;
                i += 1;
                let mut cls = String::from("[");
                if i < chars.len() && (chars[i] == '!' || chars[i] == '^') {
                    cls.push('^');
                    i += 1;
                }
                let mut has_member = false;
                let mut closed = false;
                while i < chars.len() {
                    if chars[i] == ']' && has_member {
                        cls.push(']');
                        i += 1;
                        closed = true;
                        break;
                    }
                    if chars[i] == ']' {
                        cls.push_str("\\]");
                    } else {
                        cls.push(chars[i]);
                    }
                    has_member = true;
                    i += 1;
                }
                if closed {
                    out.push_str(&cls);
                } else {
                    out.push_str("\\[");
                    i = start + 1;
                }
            }
            c => {
                if matches!(
                    c,
                    '.' | '+' | '^' | '$' | '(' | ')' | '|' | '\\' | ']' | '{' | '}'
                ) {
                    out.push('\\');
                }
                out.push(c);
                i += 1;
            }
        }
    }
    while let Some(kind) = extglob_stack.pop() {
        out.push(')');
        match kind {
            '+' => out.push('+'),
            '*' => out.push('*'),
            '?' => out.push('?'),
            _ => {}
        }
    }
    while brace_depth > 0 {
        out.push(')');
        brace_depth -= 1;
    }
    out.push_str("(?:/.*)?$");
    out
}

fn normalize_rel_key(rel: &Path) -> String {
    #[cfg(target_os = "windows")]
    {
        let raw = rel.to_string_lossy().replace('\\', "/");
        if CASE_INSENSITIVE_PATHS {
            raw.to_lowercase()
        } else {
            raw
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let lossy = rel.to_string_lossy();
        let raw = normalize_macos_unicode(&lossy);
        if CASE_INSENSITIVE_PATHS {
            raw.to_lowercase()
        } else {
            raw.into_owned()
        }
    }
}

/// Strips `base` from `path` using case-insensitive component comparison on Windows/macOS.
pub fn strip_prefix_clean(path: &Path, base: &Path) -> Option<PathBuf> {
    if !CASE_INSENSITIVE_PATHS {
        return path.strip_prefix(base).ok().map(Path::to_path_buf);
    }
    let mut path_iter = path.components();
    for base_comp in base.components() {
        let path_comp = path_iter.next()?;
        if !components_equal(path_comp, base_comp) {
            return None;
        }
    }
    let mut rel = PathBuf::new();
    for rest in path_iter {
        rel.push(rest.as_os_str());
    }
    Some(rel)
}

pub fn paths_equal_clean(a: &Path, b: &Path) -> bool {
    if !CASE_INSENSITIVE_PATHS {
        return a == b;
    }
    let mut a_iter = a.components();
    let mut b_iter = b.components();
    loop {
        match (a_iter.next(), b_iter.next()) {
            (Some(ac), Some(bc)) => {
                if !components_equal(ac, bc) {
                    return false;
                }
            }
            (None, None) => return true,
            _ => return false,
        }
    }
}

fn components_equal(a: Component<'_>, b: Component<'_>) -> bool {
    if a == b {
        return true;
    }
    let a_lossy = a.as_os_str().to_string_lossy();
    let b_lossy = b.as_os_str().to_string_lossy();
    let a_str = normalize_macos_unicode(&a_lossy);
    let b_str = normalize_macos_unicode(&b_lossy);
    a_str.eq_ignore_ascii_case(&b_str) || a_str.to_lowercase() == b_str.to_lowercase()
}

fn starts_with_clean(path: &Path, prefix: &Path) -> bool {
    strip_prefix_clean(path, prefix).is_some()
}

/// Returns a canonicalized deduplication key for a watch root.
pub fn root_dedupe_key(path: &Path) -> String {
    let clean = canonicalize_clean(path);
    normalize_rel_key(&clean)
}

#[cfg(target_os = "macos")]
fn resolve_macos_account_homes() -> Vec<PathBuf> {
    let mut homes = Vec::new();
    if let Ok(env_home) = std::env::var("HOME")
        && !env_home.is_empty()
    {
        homes.push(PathBuf::from(env_home));
    }
    // SAFETY: POSIX geteuid() has no preconditions.
    let uid = unsafe { libc::geteuid() };
    let mut buf_size = 4096usize;
    while buf_size <= 1024 * 1024 {
        let mut pwd = std::mem::MaybeUninit::<libc::passwd>::zeroed();
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        let mut buf = vec![0u8; buf_size];
        // SAFETY: pwd and buf are valid writable buffers of length buf.len().
        let rc = unsafe {
            libc::getpwuid_r(
                uid,
                pwd.as_mut_ptr(),
                buf.as_mut_ptr().cast::<libc::c_char>(),
                buf.len(),
                &mut result,
            )
        };
        if rc == libc::ERANGE {
            buf_size = buf_size.saturating_mul(2);
            continue;
        }
        if rc == 0 && !result.is_null() {
            // SAFETY: getpwuid_r succeeded with non-null result, initializing pwd inside buf.
            let pwd = unsafe { pwd.assume_init() };
            if !pwd.pw_dir.is_null() {
                // SAFETY: pw_dir is a NUL-terminated C string inside buf.
                if let Ok(dir) = unsafe { std::ffi::CStr::from_ptr(pwd.pw_dir) }.to_str()
                    && !dir.is_empty()
                {
                    let p = PathBuf::from(dir);
                    if !homes.iter().any(|h| paths_equal_clean(h, &p)) {
                        homes.push(p);
                    }
                }
            }
        }
        break;
    }
    homes
}

fn normalize_literal_ignore_path(
    raw: &Path,
    requested_root: &Path,
    canonical_root: &Path,
) -> PathBuf {
    let clean = strip_windows_verbatim(raw.to_path_buf());
    if let Some(rel) = strip_prefix_clean(&clean, requested_root) {
        return canonical_root.join(rel);
    }
    if let (Some(parent), Some(file_name)) = (clean.parent(), clean.file_name())
        && !parent.as_os_str().is_empty()
    {
        return canonicalize_clean(parent).join(file_name);
    }
    clean
}

fn validate_relative_include(inc: &str) -> Result<PathBuf, WatchError> {
    let mut clean = PathBuf::new();
    for comp in Path::new(inc).components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) | Component::ParentDir => {
                return Err(WatchError::InvalidFilter(format!(
                    "invalid shallow include path (must be relative within root): {inc}"
                )));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(WatchError::InvalidFilter(format!(
            "empty shallow include path: {inc}"
        )));
    }
    Ok(clean)
}

fn has_symlink_component_within_root(root: &Path, candidate: &Path, check_leaf: bool) -> bool {
    let Some(rel) = strip_prefix_clean(candidate, root) else {
        return true;
    };
    let comps: Vec<Component<'_>> = rel.components().collect();
    let check_len = if check_leaf {
        comps.len()
    } else {
        comps.len().saturating_sub(1)
    };
    let mut cur = root.to_path_buf();
    for comp in comps.into_iter().take(check_len) {
        cur.push(comp.as_os_str());
        if let Ok(meta) = std::fs::symlink_metadata(&cur)
            && meta.file_type().is_symlink()
        {
            return true;
        }
    }
    false
}

impl WatchFilter {
    pub fn new(root: PathBuf, opts: &WatchOptions) -> Result<Self, WatchError> {
        let requested_root = strip_windows_verbatim(root.clone());
        let canonical_root = canonicalize_clean(&root);
        let shallow = opts.mode == WatchMode::Shallow;
        let mut ignore_paths: Vec<PathBuf> = opts
            .ignore_paths
            .iter()
            .map(|p| normalize_literal_ignore_path(Path::new(p), &requested_root, &canonical_root))
            .collect();
        let mut ignore_glob_sources = Vec::with_capacity(opts.ignore.len());

        for entry in &opts.ignore {
            if entry.is_empty() {
                continue;
            }
            if is_glob_pattern(entry) {
                ignore_glob_sources.push(glob_to_regex_source(entry));
            } else {
                let p = Path::new(entry);
                let resolved = if p.is_absolute() {
                    normalize_literal_ignore_path(p, &requested_root, &canonical_root)
                } else {
                    normalize_literal_ignore_path(
                        &requested_root.join(p),
                        &requested_root,
                        &canonical_root,
                    )
                };
                ignore_paths.push(resolved);
            }
        }
        let ignore_glob_set = RegexMatcher::compile(
            &ignore_glob_sources,
            CASE_INSENSITIVE_PATHS,
            "invalid ignore glob",
        )?;

        #[cfg(target_os = "macos")]
        if !shallow {
            for home in resolve_macos_account_homes() {
                let library = canonicalize_clean(&home.join("Library"));
                for protected in [
                    library.clone(),
                    library.join("Containers"),
                    library.join("Group Containers"),
                ] {
                    if starts_with_clean(&protected, &canonical_root)
                        && !paths_equal_clean(&protected, &canonical_root)
                        && !ignore_paths
                            .iter()
                            .any(|p| paths_equal_clean(p, &protected))
                    {
                        ignore_paths.push(protected);
                    }
                }
            }
        }

        let anchored_patterns: Vec<String> = opts
            .ignore_globs
            .iter()
            .map(|pattern| format!("^(?:{pattern})$"))
            .collect();
        let ignore_pattern_set =
            RegexMatcher::compile(&anchored_patterns, false, "invalid ignoreGlob pattern")?;

        let mut include_rel = HashSet::new();
        let mut include_paths = Vec::new();
        let mut shallow_subdirs = Vec::new();
        let mut seen_subdirs: HashSet<String> = HashSet::new();
        for inc in &opts.include {
            let rel_path = validate_relative_include(inc)?;
            include_rel.insert(normalize_rel_key(&rel_path));
            include_paths.push(canonical_root.join(&rel_path));
            if shallow {
                let mut ancestors = Vec::new();
                let mut cur = rel_path.parent();
                while let Some(parent) = cur {
                    if parent.as_os_str().is_empty() {
                        break;
                    }
                    ancestors.push(parent);
                    cur = parent.parent();
                }
                for parent in ancestors.into_iter().rev() {
                    let key = normalize_rel_key(parent);
                    if seen_subdirs.insert(key) {
                        shallow_subdirs.push(canonical_root.join(parent));
                    }
                }
            }
        }

        Ok(Self {
            root: canonical_root,
            shallow,
            ignore_paths,
            ignore_glob_set,
            ignore_pattern_set,
            include_rel,
            include_paths,
            shallow_subdirs,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn is_shallow(&self) -> bool {
        self.shallow
    }

    pub fn is_shallow_include_parent(&self, path: &Path) -> bool {
        self.shallow
            && !self.is_ignored(path)
            && self
                .shallow_subdirs
                .iter()
                .any(|sub| paths_equal_clean(sub, path))
            && !has_symlink_component_within_root(&self.root, path, true)
    }

    pub fn configured_included_files_under(&self, dir: &Path) -> Vec<PathBuf> {
        if !self.shallow {
            return Vec::new();
        }
        self.include_paths
            .iter()
            .filter(|p| starts_with_clean(p, dir) && self.should_emit(p))
            .cloned()
            .collect()
    }

    /// Evaluates all ignore/include rules purely on path strings (never calling `stat()`).
    pub fn should_emit(&self, path: &Path) -> bool {
        if paths_equal_clean(path, &self.root) {
            return false;
        }
        if self.is_ignored(path) {
            return false;
        }
        if self.shallow {
            let Some(rel) = strip_prefix_clean(path, &self.root) else {
                return false;
            };
            if self.include_rel.is_empty() {
                return false;
            }
            return self.include_rel.contains(&normalize_rel_key(&rel));
        }
        true
    }

    pub fn is_ignored(&self, path: &Path) -> bool {
        for excluded in &self.ignore_paths {
            if starts_with_clean(path, excluded) {
                return true;
            }
        }
        if self.ignore_glob_set.is_some() || self.ignore_pattern_set.is_some() {
            let rel = strip_prefix_clean(path, &self.root).unwrap_or_else(|| path.to_path_buf());
            #[cfg(target_os = "windows")]
            let rel_text = rel.to_string_lossy().replace('\\', "/");
            #[cfg(not(target_os = "windows"))]
            let rel_lossy = rel.to_string_lossy();
            #[cfg(not(target_os = "windows"))]
            let rel_text = normalize_macos_unicode(&rel_lossy);
            if self
                .ignore_glob_set
                .as_ref()
                .is_some_and(|set| set.is_match(&rel_text))
                || self
                    .ignore_pattern_set
                    .as_ref()
                    .is_some_and(|set| set.is_match(&rel_text))
            {
                return true;
            }
        }
        false
    }
}
