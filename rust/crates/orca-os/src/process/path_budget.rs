//! Windows PATH budgeting, ported from `src/shared/shell/launch/windows-path-budget.ts`.
//!
//! Pure string logic, so it compiles and is tested on every OS. Lengths are
//! UTF-16 code units because that is what the Windows limit counts.
//! Never log PATH contents: warnings carry lengths only.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

pub const WINDOWS_SAFE_PATH_MAX_CHARS: usize = 30_720;
/// Absolute ceiling when a leading Orca CLI launcher directory earns its allowance.
pub const WINDOWS_PATH_WITH_PREFIX_MAX_CHARS: usize = WINDOWS_SAFE_PATH_MAX_CHARS + 1024;
const PREFIX_ALLOWANCE_MAX: usize = 1024;
const STATUS_NO_MEMORY: u32 = 0xc000_0017;

static WARNED: AtomicBool = AtomicBool::new(false);

pub fn is_windows_no_memory_exit_code(code: i64) -> bool {
    code == i64::from(STATUS_NO_MEMORY) || code == i64::from(STATUS_NO_MEMORY as i32)
}

fn len16(s: &str) -> usize {
    s.encode_utf16().count()
}

fn unquote(segment: &str) -> &str {
    let t = segment.trim();
    let inner = if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        &t[1..t.len() - 1]
    } else {
        t
    };
    inner.trim()
}

/// Canonical comparison key for one PATH entry (quotes, slashes, trailing `\`, case).
pub fn normalize_segment_key(segment: &str) -> String {
    let normalized = unquote(segment).replace('/', "\\");
    if normalized.is_empty() {
        return String::new();
    }
    let stripped = normalized.trim_end_matches('\\');
    if stripped.is_empty() {
        // Root-relative `\` stays a distinct non-empty key.
        return "\\".to_string();
    }
    let b = stripped.as_bytes();
    let bare_drive = b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    // `C:` is drive-relative, unlike `C:\`; keep the root separator only when present.
    if bare_drive && stripped != normalized {
        format!("{stripped}\\").to_lowercase()
    } else {
        stripped.to_lowercase()
    }
}

fn env_lookup_ci<'a>(env: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    env.iter()
        .find(|(k, v)| k.eq_ignore_ascii_case(name) && !v.is_empty())
        .map(|(_, v)| v.as_str())
}

#[derive(Clone)]
struct Entry {
    segment: String,
    key: String,
    system: bool,
}

fn joined_len<'a>(segments: impl ExactSizeIterator<Item = &'a str>) -> usize {
    let n = segments.len();
    let total: usize = segments.map(len16).sum();
    if n > 1 { total + n - 1 } else { total }
}

fn entries_len(entries: &[Entry]) -> usize {
    joined_len(entries.iter().map(|e| e.segment.as_str()))
}

fn drop_from_tail(entries: &mut Vec<Entry>, max: usize, pred: impl Fn(&Entry) -> bool) -> usize {
    let mut length = entries_len(entries);
    let mut i = entries.len();
    while i > 0 && length > max {
        i -= 1;
        if !pred(&entries[i]) {
            continue;
        }
        let seg = len16(&entries[i].segment);
        length -= if entries.len() > 1 { seg + 1 } else { seg };
        entries.remove(i);
    }
    length
}

#[derive(Default, Clone)]
pub struct FitOptions<'a> {
    /// Defaults to [`WINDOWS_SAFE_PATH_MAX_CHARS`].
    pub max_chars: Option<usize>,
    /// Source of `SystemRoot`/`WINDIR` for system-directory priority.
    pub env: Option<&'a HashMap<String, String>>,
    /// Normalized keys of injected seeds that lose to user directories.
    pub low_priority_keys: Option<&'a HashSet<String>>,
}

/// Fits an oversized PATH without changing short ones: dedupes spellings, drops whole
/// entries from the tail (non-system first), then refills slack in original order.
pub fn fit_segments(segments: &[String], opts: &FitOptions<'_>) -> Vec<String> {
    let max = opts.max_chars.unwrap_or(WINDOWS_SAFE_PATH_MAX_CHARS);
    let before = joined_len(segments.iter().map(String::as_str));
    if before <= max {
        return segments.to_vec();
    }
    let root_raw = opts
        .env
        .and_then(|e| env_lookup_ci(e, "SystemRoot").or_else(|| env_lookup_ci(e, "WINDIR")))
        .unwrap_or("C:\\Windows");
    let root_key = normalize_segment_key(root_raw);
    let prefix = if root_key.ends_with('\\') {
        root_key.clone()
    } else {
        format!("{root_key}\\")
    };
    let mut seen = HashSet::new();
    let mut entries: Vec<Entry> = Vec::new();
    for raw in segments {
        let segment = raw.trim();
        if segment.is_empty() {
            continue;
        }
        let key = normalize_segment_key(segment);
        if key.is_empty() || !seen.insert(key.clone()) {
            continue;
        }
        let system = !root_key.is_empty() && (key == root_key || key.starts_with(&prefix));
        entries.push(Entry {
            segment: segment.to_string(),
            key,
            system,
        });
    }
    let mut length = entries_len(&entries);
    if length > max {
        let low = opts.low_priority_keys.filter(|k| !k.is_empty());
        let is_low = |e: &Entry| low.is_some_and(|k| k.contains(&e.key));
        let original = entries.clone();
        if low.is_some() {
            length = drop_from_tail(&mut entries, max, |e| !e.system && is_low(e));
        }
        if length > max {
            length = drop_from_tail(&mut entries, max, |e| !e.system);
        }
        if length > max {
            length = drop_from_tail(&mut entries, max, |_| true);
        }
        let mut retained: HashSet<String> = entries.iter().map(|e| e.key.clone()).collect();
        let mut refill = |pred: &dyn Fn(&Entry) -> bool| {
            for e in &original {
                if retained.contains(&e.key) || !pred(e) {
                    continue;
                }
                let added = len16(&e.segment) + usize::from(!retained.is_empty());
                if length + added <= max {
                    retained.insert(e.key.clone());
                    length += added;
                }
            }
        };
        // Displaced system and user directories beat injected seeds; original order is kept.
        refill(&|e| e.system);
        refill(&|e| !e.system && !is_low(e));
        if low.is_some() {
            refill(&|e| !e.system && is_low(e));
        }
        entries = original
            .into_iter()
            .filter(|e| retained.contains(&e.key))
            .collect();
    }
    if !WARNED.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            before,
            after = length,
            "shortened oversized Windows PATH for child startup; some tool directories may be omitted"
        );
    }
    entries.into_iter().map(|e| e.segment).collect()
}

fn prefix_allowance(path: &str, prefix: Option<&str>) -> usize {
    let Some(prefix) = prefix.filter(|p| !p.is_empty()) else {
        return 0;
    };
    let first = path.split(';').next().unwrap_or("");
    if normalize_segment_key(first) == normalize_segment_key(prefix) {
        (len16(first) + 1).min(PREFIX_ALLOWANCE_MAX)
    } else {
        0
    }
}

#[derive(Default, Clone)]
pub struct BoundOptions<'a> {
    pub path_prefix: Option<&'a str>,
    pub max_chars: Option<usize>,
    pub low_priority_keys: Option<&'a HashSet<String>>,
}

/// Bounds every `PATH` alias in `env` in place. Returns true if any value changed.
/// The caller applies this only for Windows children.
pub fn bound_path_env(env: &mut HashMap<String, String>, opts: &BoundOptions<'_>) -> bool {
    let max = opts.max_chars.unwrap_or(WINDOWS_SAFE_PATH_MAX_CHARS);
    let mut keys: Vec<String> = env
        .keys()
        .filter(|k| k.eq_ignore_ascii_case("path"))
        .cloned()
        .collect();
    keys.sort();
    let mut changed = false;
    for key in keys {
        let current = env[&key].clone();
        if len16(&current) <= max {
            continue;
        }
        let mut path_max = max + prefix_allowance(&current, opts.path_prefix);
        if len16(&current) <= path_max {
            continue;
        }
        let mut fitted = current;
        while len16(&fitted) > path_max {
            let segs: Vec<String> = fitted.split(';').map(str::to_string).collect();
            fitted = fit_segments(
                &segs,
                &FitOptions {
                    max_chars: Some(path_max),
                    env: Some(env),
                    low_priority_keys: opts.low_priority_keys,
                },
            )
            .join(";");
            let next = max + prefix_allowance(&fitted, opts.path_prefix);
            if next >= path_max {
                break;
            }
            path_max = next;
        }
        env.insert(key, fitted);
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_string()).collect()
    }
    fn keys(v: &[&str]) -> HashSet<String> {
        v.iter().map(|x| normalize_segment_key(x)).collect()
    }
    fn fit(segs: &[&str], max: usize, low: Option<&HashSet<String>>) -> Vec<String> {
        fit_segments(
            &s(segs),
            &FitOptions {
                max_chars: Some(max),
                env: None,
                low_priority_keys: low,
            },
        )
    }

    #[test]
    fn bounds_every_alias_without_losing_system_dirs() {
        let long: Vec<String> = std::iter::once("C:\\managed".to_string())
            .chain((0..400).map(|i| format!("C:\\tools\\{i}\\{}", "x".repeat(80))))
            .chain(std::iter::once("C:\\Windows\\System32".to_string()))
            .collect();
        let mut env = HashMap::from([
            ("PATH".to_string(), "C:\\Windows\\System32".to_string()),
            ("Path".to_string(), long.join(";")),
        ]);
        assert!(bound_path_env(&mut env, &BoundOptions::default()));
        let p = &env["Path"];
        assert!(len16(p) <= 30_720);
        assert_eq!(p.split(';').next(), Some("C:\\managed"));
        assert_eq!(p.split(';').next_back(), Some("C:\\Windows\\System32"));
        assert_eq!(env["PATH"], "C:\\Windows\\System32");
    }

    #[test]
    fn dedupes_spellings_without_merging_drive_relative_and_root() {
        assert_eq!(
            fit(
                &["C:", "C:\\", "\\", "\"C:/Tools/\"", "c:\\tools"],
                25,
                None
            ),
            s(&["C:", "C:\\", "\\", "\"C:/Tools/\""])
        );
        let low = keys(&["C:\\seed"]);
        assert_eq!(
            fit(&["C:\\seed", "C:\\agent", "C:\\Windows"], 19, Some(&low)),
            s(&["C:\\agent", "C:\\Windows"])
        );
    }

    #[test]
    fn refills_low_priority_entries_in_original_order() {
        let long = "x".repeat(100);
        let segs = ["C:/tools", long.as_str(), "C:/one", "C:/two"];
        let low = keys(&["C:/one", "C:/two"]);
        assert_eq!(
            fit(&segs, 22, Some(&low)),
            s(&["C:/tools", "C:/one", "C:/two"])
        );
        assert_eq!(fit(&segs, 17, Some(&low)), s(&["C:/tools", "C:/one"]));
    }

    #[test]
    fn prefers_user_dirs_over_seeds_when_refilling() {
        let long = "x".repeat(100);
        let segs = ["C:/tools", long.as_str(), "C:/user", "C:/seed"];
        let low = keys(&["C:/seed"]);
        assert_eq!(fit(&segs, 17, Some(&low)), s(&["C:/tools", "C:/user"]));
        assert_eq!(
            fit(&segs, 24, Some(&low)),
            s(&["C:/tools", "C:/user", "C:/seed"])
        );
        assert_eq!(
            fit(&["C:/tools", long.as_str(), "C:/user"], 17, None),
            s(&["C:/tools", "C:/user"])
        );
    }

    #[test]
    fn only_a_matching_leading_prefix_earns_the_allowance() {
        let base = format!("C:/user;{}", "x".repeat(30_712));
        let path = format!("C:/Orca/bin;{base}");
        let opts = BoundOptions {
            path_prefix: Some("C:/Orca/bin"),
            ..Default::default()
        };
        let mut env = HashMap::from([("PATH".to_string(), path.clone())]);
        assert!(!bound_path_env(&mut env, &opts));
        assert_eq!(env["PATH"], path);

        let mut other = HashMap::from([("Path".to_string(), format!("C:/other;{base}"))]);
        assert!(bound_path_env(&mut other, &opts));
        assert!(len16(&other["Path"]) <= 30_720);

        let long = format!("C:/{}", "y".repeat(1500));
        let mut big = HashMap::from([(
            "PATH".to_string(),
            format!(
                "{long};C:/Windows/System32;C:/Windows/{}",
                "x".repeat(30_700)
            ),
        )]);
        let opts = BoundOptions {
            path_prefix: Some(&long),
            ..Default::default()
        };
        assert!(bound_path_env(&mut big, &opts));
        assert_eq!(big["PATH"], "C:/Windows/System32");
    }

    #[test]
    fn forty_kib_synthetic_path_fits_the_budget() {
        let segs: Vec<String> = std::iter::once("C:\\Windows\\System32".to_string())
            .chain((0..1600).map(|i| format!("C:\\Program Files\\Tool{i}\\bin")))
            .collect();
        let mut env = HashMap::from([("Path".to_string(), segs.join(";"))]);
        assert!(len16(&env["Path"]) > 40_000);
        assert!(bound_path_env(&mut env, &BoundOptions::default()));
        assert!(len16(&env["Path"]) <= 30_720);
        assert!(env["Path"].starts_with("C:\\Windows\\System32;"));
    }

    #[test]
    fn short_paths_are_untouched() {
        let mut env = HashMap::from([("PATH".to_string(), "C:\\a;C:\\a;C:\\b".to_string())]);
        assert!(!bound_path_env(&mut env, &BoundOptions::default()));
        assert_eq!(env["PATH"], "C:\\a;C:\\a;C:\\b");
    }

    #[test]
    fn no_memory_exit_code_matches_signed_and_unsigned() {
        assert!(is_windows_no_memory_exit_code(0xc000_0017));
        assert!(is_windows_no_memory_exit_code(-1_073_741_801));
        assert!(!is_windows_no_memory_exit_code(1));
    }
}
