use std::path::{Path, PathBuf};

/// Mirrors `config/bundled-ripgrep-resources.cjs:5-12` and `src/shared/ripgrep/bundled-ripgrep.ts:7`.
pub const BUNDLED_RIPGREP_PLATFORMS: &[&str] = &[
    "linux-x64",
    "linux-arm64",
    "darwin-x64",
    "darwin-arm64",
    "win32-x64",
    "win32-arm64",
];

/// Mirrors `config/bundled-ripgrep-resources.cjs:14` and `src/shared/ripgrep/bundled-ripgrep.ts:10`.
pub const BUNDLED_RIPGREP_RESOURCE_DIR: &str = "ripgrep";

/// Mirrors `config/bundled-ripgrep-resources.cjs:13` and `src/shared/ripgrep/bundled-ripgrep.ts:12`.
pub const BUNDLED_RIPGREP_PACKAGE_BIN_DIR: &str = "node_modules/@vscode/ripgrep-universal/bin";

/// Only unpackaged dev/test hosts may fall back to bare `rg`; see `src/main/ripgrep/bundled-ripgrep-path.ts:19`.
pub const PATH_RIPGREP_COMMAND: &str = "rg";

/// Mirrors `config/bundled-ripgrep-resources.cjs:16-18` and `src/shared/ripgrep/bundled-ripgrep.ts:15-17`.
pub fn bundled_ripgrep_binary_name(platform: &str) -> &'static str {
    if platform.starts_with("win32-") {
        "rg.exe"
    } else {
        "rg"
    }
}

/// Maps OS/arch labels (Rust `std::env::consts` or Node names) to Orca's `<os>-<arch>` bundle label.
/// Mirrors `src/shared/ripgrep/bundled-ripgrep.ts:19-25`.
pub fn to_bundled_ripgrep_platform(os: &str, arch: &str) -> Option<&'static str> {
    let normalized_os = match os {
        "macos" | "darwin" => "darwin",
        "windows" | "win32" => "win32",
        "linux" => "linux",
        _ => return None,
    };
    let normalized_arch = match arch {
        "x86_64" | "x64" => "x64",
        "aarch64" | "arm64" => "arm64",
        _ => return None,
    };
    let candidate = format!("{normalized_os}-{normalized_arch}");
    BUNDLED_RIPGREP_PLATFORMS
        .iter()
        .copied()
        .find(|&entry| entry == candidate)
}

#[derive(Debug, Clone, Default)]
pub struct BundledRipgrepEnv {
    pub resources_path: Option<PathBuf>,
    pub app_path: Option<PathBuf>,
    pub dev_checkout_root: Option<PathBuf>,
    pub is_packaged: bool,
}

impl BundledRipgrepEnv {
    /// Default unpackaged discovery using compile-time checkout root when present.
    /// Never uses `std::env::current_dir()`, matching `src/main/ripgrep/bundled-ripgrep-path.ts:44`.
    pub fn current_dev() -> Self {
        let dev_checkout_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .map(Path::to_path_buf);
        Self {
            resources_path: None,
            app_path: None,
            dev_checkout_root,
            is_packaged: false,
        }
    }
}

/// Candidate paths for `platform`, mirroring `src/main/ripgrep/bundled-ripgrep-path.ts:29-56`.
pub fn candidate_paths(platform: &str, env: &BundledRipgrepEnv) -> Vec<PathBuf> {
    let binary_name = bundled_ripgrep_binary_name(platform);
    let mut candidates = Vec::new();
    if let Some(resources_path) = &env.resources_path {
        candidates.push(
            resources_path
                .join(BUNDLED_RIPGREP_RESOURCE_DIR)
                .join(platform)
                .join(binary_name),
        );
    }
    if env.is_packaged {
        if let Some(app_path) = &env.app_path {
            candidates.push(
                app_path
                    .join(BUNDLED_RIPGREP_RESOURCE_DIR)
                    .join(platform)
                    .join(binary_name),
            );
        }
        return candidates;
    }
    for root in [&env.app_path, &env.dev_checkout_root]
        .into_iter()
        .flatten()
    {
        candidates.push(
            root.join(BUNDLED_RIPGREP_PACKAGE_BIN_DIR)
                .join(platform)
                .join(binary_name),
        );
    }
    candidates
}

fn canonicalize_or_self(path: PathBuf) -> PathBuf {
    std::fs::canonicalize(&path).unwrap_or(path)
}

/// Absolute path to Orca's own ripgrep for `platform`, or `None` when absent.
/// Mirrors `src/main/ripgrep/bundled-ripgrep-path.ts:79-86`.
pub fn resolve_bundled_ripgrep_path(platform: &str, env: &BundledRipgrepEnv) -> Option<PathBuf> {
    candidate_paths(platform, env)
        .into_iter()
        .find(|p| p.exists())
        .map(canonicalize_or_self)
}

/// Mirrors `src/main/ripgrep/bundled-ripgrep-path.ts:89-101`.
/// Packaged apps never fall back to bare `rg` (avoids executing checkout-local `rg.exe` on Windows).
pub fn bundled_ripgrep_command(wsl: bool, env: &BundledRipgrepEnv) -> PathBuf {
    let os = if wsl { "linux" } else { std::env::consts::OS };
    let arch = std::env::consts::ARCH;
    let platform = to_bundled_ripgrep_platform(os, arch);
    if let Some(plat) = platform
        && let Some(resolved) = resolve_bundled_ripgrep_path(plat, env)
    {
        return resolved;
    }
    if !env.is_packaged {
        return PathBuf::from(PATH_RIPGREP_COMMAND);
    }
    let fallback_label = match platform {
        Some(plat) => plat.to_string(),
        None => {
            let node_os = match os {
                "macos" => "darwin",
                "windows" => "win32",
                other => other,
            };
            format!("{node_os}-{arch}")
        }
    };
    candidate_paths(&fallback_label, env)
        .into_iter()
        .next()
        .unwrap_or_else(|| PathBuf::from(PATH_RIPGREP_COMMAND))
}

/// Quotes a string for POSIX single-quoted shell usage.
fn quote_posix_shell(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 2);
    out.push('\'');
    for ch in input.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Mirrors `src/main/ripgrep/bundled-ripgrep-path.ts:105-113`.
pub fn bundled_ripgrep_wsl_shell_command(command: &str) -> Option<String> {
    if command == PATH_RIPGREP_COMMAND {
        return None;
    }
    let ripgrep_root = strip_last_two_segments(command)?;
    Some(format!(
        "\"$(d=$(wslpath -u {} 2>/dev/null); case \"$(uname -m)\" in aarch64|arm64) a=linux-arm64;; *) a=linux-x64;; esac; if [ -n \"$d\" ]; then printf %s \"$d/$a/rg\"; else printf /dev/null/orca-ripgrep-unavailable; fi)\"",
        quote_posix_shell(ripgrep_root)
    ))
}

fn strip_last_two_segments(path: &str) -> Option<&str> {
    let idx1 = path.rfind(['/', '\\'])?;
    let idx2 = path[..idx1].rfind(['/', '\\'])?;
    Some(&path[..idx2])
}
