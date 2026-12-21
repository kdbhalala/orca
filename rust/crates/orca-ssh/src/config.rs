//! OpenSSH config resolution matching Orca's behavior.
//!
//! For **connecting** to a host, Orca shells out to `ssh -G -- <host>` (honoring
//! `ORCA_SYSTEM_SSH_PATH`, 5 s timeout, and pinning `-F ~/.ssh/config` when `HOME`
//! diverges from the passwd home directory). That delegates `Include`, `Match`, and
//! wildcard precedence directly to OpenSSH.
//!
//! For **host-picker listing**, Orca also includes a lightweight config parser
//! (`parse_ssh_config`) for concrete `Host` entries.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::process::Command;

use crate::error::SshError;
use crate::timing::SSH_G_TIMEOUT;
use crate::types::SshTarget;

const PROGRAMDATA_TOKEN: &str = "__PROGRAMDATA__";
const MAX_SITE_CONFIG_VISITS: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshResolvedConfig {
    pub hostname: String,
    pub user: Option<String>,
    pub port: u16,
    pub identity_file: Vec<String>,
    pub identity_agent: Option<String>,
    pub identities_only: bool,
    pub forward_agent: bool,
    /// Explicit OpenSSH ForwardAgent socket path or `$ENV_VAR` (non-yes/non-no).
    pub forward_agent_socket: Option<String>,
    pub gssapi_authentication: bool,
    pub proxy_command: Option<String>,
    pub proxy_use_fdpass: bool,
    pub proxy_jump: Option<String>,
    pub control_master: String,
    pub control_path: Option<String>,
    pub control_persist: String,
    /// May hold the literal `none`, which OpenSSH prints for an explicit opt-out.
    pub user_known_hosts_files: Vec<String>,
    pub global_known_hosts_files: Vec<String>,
    pub strict_host_key_checking: String,
    pub host_key_alias: Option<String>,
    pub hash_known_hosts: bool,
    pub update_host_keys: String,
    /// Raw map kept for token expansion (`%h`, `%n`, `%p`, `%r`).
    pub(crate) raw_host: Option<String>,
}

impl Default for SshResolvedConfig {
    fn default() -> Self {
        Self {
            hostname: String::new(),
            user: None,
            port: 22,
            identity_file: Vec::new(),
            identity_agent: None,
            identities_only: false,
            forward_agent: false,
            forward_agent_socket: None,
            gssapi_authentication: false,
            proxy_command: None,
            proxy_use_fdpass: false,
            proxy_jump: None,
            control_master: "no".to_string(),
            control_path: None,
            control_persist: "no".to_string(),
            user_known_hosts_files: Vec::new(),
            global_known_hosts_files: Vec::new(),
            strict_host_key_checking: "ask".to_string(),
            host_key_alias: None,
            hash_known_hosts: false,
            update_host_keys: "no".to_string(),
            raw_host: None,
        }
    }
}

/// Lightweight entry parsed from `~/.ssh/config` for host-picker UIs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SshConfigHost {
    pub host: String,
    pub hostname: Option<String>,
    pub port: Option<u16>,
    pub user: Option<String>,
    pub identity_file: Option<String>,
    pub identity_file_none: bool,
    pub identity_agent: Option<String>,
    pub identities_only: Option<bool>,
    pub gssapi_authentication: Option<bool>,
    pub proxy_command: Option<String>,
    pub proxy_use_fdpass: Option<bool>,
    pub proxy_jump: Option<String>,
}

pub fn active_ssh_config_proxy(value: Option<&str>) -> Option<&str> {
    match value {
        Some(v) if !v.eq_ignore_ascii_case("none") && !v.is_empty() => Some(v),
        _ => None,
    }
}

/// OpenSSH `match_pattern` glob (`*`, `?`), case-sensitive.
pub fn ssh_host_glob_matches(pattern: &str, candidate: &str) -> bool {
    let p = pattern.as_bytes();
    let c = candidate.as_bytes();
    let (mut pi, mut ci) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0usize;

    while ci < c.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == c[ci]) {
            pi += 1;
            ci += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_idx = Some(pi);
            match_idx = ci;
            pi += 1;
        } else if let Some(star) = star_idx {
            pi = star + 1;
            match_idx += 1;
            ci = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

pub fn home_dir() -> PathBuf {
    if let Some(h) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(h);
    }
    if let Some(h) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
        return PathBuf::from(h);
    }
    directories::BaseDirs::new()
        .map(|d| d.home_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn passwd_home_dir() -> PathBuf {
    #[cfg(unix)]
    {
        if let Some(dir) = unix_passwd_home() {
            return dir;
        }
    }
    home_dir()
}

pub fn local_username() -> Option<String> {
    #[cfg(unix)]
    {
        if let Some(name) = unix_passwd_username() {
            return Some(name);
        }
    }
    std::env::var("USER")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("USERNAME").ok().filter(|s| !s.is_empty()))
}

#[cfg(unix)]
fn unix_passwd_entry() -> Option<(PathBuf, String)> {
    use std::ffi::CStr;
    // SAFETY: getpwuid_r writes into our stack-allocated passwd and buffer and is thread-safe.
    unsafe {
        let uid = libc::getuid();
        let mut pwd = std::mem::zeroed::<libc::passwd>();
        let mut buf = vec![0u8; 4096];
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        let rc = libc::getpwuid_r(
            uid,
            &mut pwd,
            buf.as_mut_ptr().cast::<libc::c_char>(),
            buf.len(),
            &mut result,
        );
        if rc != 0 || result.is_null() {
            return None;
        }
        let dir = if pwd.pw_dir.is_null() {
            return None;
        } else {
            PathBuf::from(CStr::from_ptr(pwd.pw_dir).to_string_lossy().into_owned())
        };
        let name = if pwd.pw_name.is_null() {
            String::new()
        } else {
            CStr::from_ptr(pwd.pw_name).to_string_lossy().into_owned()
        };
        Some((dir, name))
    }
}

#[cfg(unix)]
fn unix_passwd_home() -> Option<PathBuf> {
    unix_passwd_entry().map(|(dir, _)| dir)
}

#[cfg(unix)]
fn unix_passwd_username() -> Option<String> {
    unix_passwd_entry()
        .map(|(_, name)| name)
        .filter(|s| !s.is_empty())
}

pub fn local_hostname() -> String {
    if let Ok(h) = std::env::var("HOSTNAME")
        && !h.is_empty()
    {
        return h;
    }
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: gethostname writes at most buf.len() bytes into buf.
        let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast::<libc::c_char>(), buf.len()) };
        if rc == 0 {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            if let Ok(s) = std::str::from_utf8(&buf[..end])
                && !s.is_empty()
            {
                return s.to_string();
            }
        }
    }
    std::env::var("COMPUTERNAME")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "localhost".to_string())
}

fn program_data_token_remainder(filepath: &str) -> Option<&str> {
    let rest = filepath.strip_prefix(PROGRAMDATA_TOKEN)?;
    if rest.is_empty() || rest.starts_with('\\') || rest.starts_with('/') {
        Some(rest)
    } else {
        None
    }
}

/// Expands `~`, `~/`, `~\`, and Windows `__PROGRAMDATA__` token emitted by `ssh -G`.
pub fn resolve_ssh_config_home_path(filepath: &str) -> String {
    if let Some(rest) = program_data_token_remainder(filepath) {
        return match std::env::var("ProgramData").ok().filter(|v| !v.is_empty()) {
            Some(pd) => Path::new(&pd)
                .join(rest.trim_start_matches(['\\', '/']))
                .to_string_lossy()
                .into_owned(),
            None => filepath.to_string(),
        };
    }
    if filepath == "~" {
        return home_dir().to_string_lossy().into_owned();
    }
    if let Some(rest) = filepath
        .strip_prefix("~/")
        .or_else(|| filepath.strip_prefix("~\\"))
    {
        let mut out = home_dir();
        for seg in rest.split(['/', '\\']).filter(|s| !s.is_empty()) {
            out.push(seg);
        }
        return out.to_string_lossy().into_owned();
    }
    filepath.to_string()
}

/// Expands `%d/%u/%i/%l/%L/%h/%n/%p/%r/%%` and `${ENV}` tokens on `ssh -G` IdentityFile output.
pub fn expand_identity_file_tokens(value: &str, map: &HashMap<String, String>) -> String {
    if !value.contains('%') && !value.contains("${") {
        return value.to_string();
    }
    let bytes = value.as_bytes();
    let mut out = String::with_capacity(value.len());
    let mut i = 0;
    while i < bytes.len() {
        let Some(ch) = value[i..].chars().next() else {
            break;
        };
        if ch == '$' && value[i..].starts_with("${") {
            let Some(rel_end) = value[i + 2..].find('}') else {
                return value.to_string();
            };
            let name = &value[i + 2..i + 2 + rel_end];
            match std::env::var(name) {
                Ok(val) => {
                    out.push_str(&val);
                    i += 2 + rel_end + 1;
                    continue;
                }
                Err(_) => return value.to_string(),
            }
        }
        if ch != '%' {
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let Some(token) = value[i + 1..].chars().next() else {
            out.push('%');
            break;
        };
        let replacement: Option<String> = match token {
            '%' => Some("%".to_string()),
            'd' => Some(passwd_home_dir().to_string_lossy().into_owned()),
            'u' => local_username(),
            'i' => current_uid_string(),
            'l' => Some(local_hostname()),
            'L' => {
                let h = local_hostname();
                Some(h.split('.').next().unwrap_or(&h).to_string())
            }
            'h' => map.get("hostname").cloned(),
            'n' => map.get("host").cloned(),
            'p' => map.get("port").cloned(),
            'r' => map.get("user").cloned(),
            _ => None,
        };
        match replacement {
            Some(r) => {
                out.push_str(&r);
                i += 1 + token.len_utf8();
            }
            None => return value.to_string(),
        }
    }
    out
}

fn current_uid_string() -> Option<String> {
    #[cfg(unix)]
    {
        // SAFETY: getuid takes no arguments and cannot fail.
        Some(unsafe { libc::getuid() }.to_string())
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Args for `ssh -G`; pins `-F ~/.ssh/config` only when HOME diverges from passwd home and the file exists.
pub fn ssh_g_args_for_host(host: &str) -> (Vec<String>, bool) {
    let home_config = home_dir().join(".ssh").join("config");
    let passwd_config = passwd_home_dir().join(".ssh").join("config");
    if home_config != passwd_config && home_config.exists() {
        (
            vec![
                "-F".to_string(),
                home_config.to_string_lossy().into_owned(),
                "-G".to_string(),
                "--".to_string(),
                host.to_string(),
            ],
            true,
        )
    } else {
        (
            vec!["-G".to_string(), "--".to_string(), host.to_string()],
            false,
        )
    }
}

pub fn default_site_ssh_config_files() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let pd = std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".to_string());
        vec![Path::new(&pd).join("ssh").join("ssh_config")]
    }
    #[cfg(not(windows))]
    {
        vec![PathBuf::from("/etc/ssh/ssh_config")]
    }
}

/// `-F` hides site config, so inspect it conservatively. Any unreadable file, unsupported Include,
/// or `StrictHostKeyChecking` directive returns `true` (doubt wins).
pub async fn site_config_may_restrict_host_keys(files: Option<&[PathBuf]>) -> bool {
    let defaults = default_site_ssh_config_files();
    let roots = files.unwrap_or(&defaults);
    let site_dir = roots
        .first()
        .and_then(|p| p.parent())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("/etc/ssh"));
    let mut seen = HashSet::new();
    let mut pending: VecDeque<PathBuf> = roots.iter().cloned().collect();
    let mut visited = 0usize;

    while let Some(file) = pending.pop_front() {
        if visited >= MAX_SITE_CONFIG_VISITS {
            return true;
        }
        if !seen.insert(file.clone()) {
            continue;
        }
        visited += 1;
        let contents = match tokio::fs::read_to_string(&file).await {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return true,
        };
        for line in contents.lines() {
            let trimmed = line.trim_start();
            let first = trimmed
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if first == "stricthostkeychecking" {
                return true;
            }
            if first == "include" {
                let rest = trimmed["include".len()..].trim();
                let Some(expanded) = expand_site_include(rest, &site_dir).await else {
                    return true;
                };
                pending.extend(expanded);
            }
        }
    }
    !pending.is_empty()
}

pub fn split_include_arguments(pattern: &str, backslash_is_separator: bool) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' && i + 1 < chars.len() && chars[i + 1].is_whitespace() {
            current.push(chars[i + 1]);
            i += 2;
            started = true;
            continue;
        }
        if ch == '\\' && !backslash_is_separator {
            return None;
        }
        if quote == Some(ch) {
            quote = None;
            started = true;
        } else if quote.is_none() && (ch == '"' || ch == '\'') {
            quote = Some(ch);
            started = true;
        } else if quote.is_none() && ch.is_whitespace() {
            if started {
                tokens.push(std::mem::take(&mut current));
                started = false;
            }
        } else {
            current.push(ch);
            started = true;
        }
        i += 1;
    }
    if quote.is_some() {
        return None;
    }
    if started {
        tokens.push(current);
    }
    Some(tokens)
}

async fn expand_site_include(pattern: &str, base_dir: &Path) -> Option<Vec<PathBuf>> {
    let tokens = split_include_arguments(pattern, cfg!(windows))?;
    let mut resolved = Vec::new();
    for token in tokens {
        if token.starts_with('~') || token.contains('%') {
            return None;
        }
        let abs = if Path::new(&token).is_absolute() {
            PathBuf::from(&token)
        } else {
            base_dir.join(&token)
        };
        let abs_str = abs.to_string_lossy();
        if abs_str.contains(['?', '[', ']']) {
            return None;
        }
        let Some(star) = abs_str.find('*') else {
            resolved.push(abs);
            continue;
        };
        if abs_str[star + 1..].contains(['/', '\\']) {
            return None;
        }
        let dir = Path::new(&abs_str[..=star])
            .parent()
            .unwrap_or(base_dir)
            .to_path_buf();
        match tokio::fs::read_dir(&dir).await {
            Ok(mut rd) => {
                while let Ok(Some(entry)) = rd.next_entry().await {
                    resolved.push(entry.path());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    Some(resolved)
}

/// Shells out to `ssh -G -- <host>` (5 s timeout) and returns `(resolved, used_dash_f)`.
/// Returns `Ok(None)` when `ssh` is missing, times out, or exits non-zero.
pub async fn resolve_with_ssh_g(
    host: &str,
    ssh_binary: Option<&str>,
) -> Result<Option<(SshResolvedConfig, bool)>, SshError> {
    let (args, used_dash_f) = ssh_g_args_for_host(host);
    let program = ssh_binary
        .map(str::to_string)
        .or_else(|| {
            std::env::var("ORCA_SYSTEM_SSH_PATH")
                .ok()
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "ssh".to_string());

    let mut cmd = Command::new(&program);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        // Avoid console window creation (matches process-host hiding windows on Windows).
        cmd.creation_flags(0x0800_0000);
    }

    let output = match tokio::time::timeout(SSH_G_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(_)) | Err(_) => return Ok(None),
    };
    if !output.status.success() {
        return Ok(None);
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(Some((parse_ssh_g_output(&stdout), used_dash_f)))
}

pub fn parse_ssh_g_output(stdout: &str) -> SshResolvedConfig {
    let mut map: HashMap<String, String> = HashMap::new();
    let mut raw_identity_files: Vec<String> = Vec::new();

    for line in stdout.lines() {
        let Some(space_idx) = line.find(' ') else {
            continue;
        };
        let key = line[..space_idx].to_ascii_lowercase();
        let value = line[space_idx + 1..].trim();
        if key == "identityfile" {
            if !value.eq_ignore_ascii_case("none") {
                raw_identity_files.push(value.to_string());
            }
        } else {
            map.insert(key, value.to_string());
        }
    }

    let identity_file = raw_identity_files
        .into_iter()
        .map(|v| resolve_ssh_config_home_path(&expand_identity_file_tokens(&v, &map)))
        .collect();

    let proxy_command = map
        .get("proxycommand")
        .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("none"))
        .cloned();
    let proxy_jump = map
        .get("proxyjump")
        .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("none"))
        .cloned();
    let identity_agent = map
        .get("identityagent")
        .map(|v| resolve_ssh_config_home_path(v));
    let control_path = map
        .get("controlpath")
        .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("none"))
        .map(|v| resolve_ssh_config_home_path(v));

    let raw_forward_agent = map.get("forwardagent").map(|s| s.trim());
    let forward_agent = raw_forward_agent
        .map(|s| s.eq_ignore_ascii_case("yes"))
        .unwrap_or(false);
    let forward_agent_socket = raw_forward_agent
        .filter(|s| {
            !s.is_empty() && !s.eq_ignore_ascii_case("yes") && !s.eq_ignore_ascii_case("no")
        })
        .map(str::to_string);

    SshResolvedConfig {
        hostname: map.get("hostname").cloned().unwrap_or_default(),
        user: map.get("user").filter(|s| !s.is_empty()).cloned(),
        port: map
            .get("port")
            .and_then(|s| s.parse::<u16>().ok())
            .filter(|&p| p > 0)
            .unwrap_or(22),
        identity_file,
        identity_agent,
        identities_only: map
            .get("identitiesonly")
            .is_some_and(|s| s.eq_ignore_ascii_case("yes")),
        forward_agent,
        forward_agent_socket,
        gssapi_authentication: map
            .get("gssapiauthentication")
            .is_some_and(|s| s.eq_ignore_ascii_case("yes")),
        proxy_command,
        proxy_use_fdpass: map
            .get("proxyusefdpass")
            .is_some_and(|s| s.eq_ignore_ascii_case("yes")),
        proxy_jump,
        control_master: map
            .get("controlmaster")
            .cloned()
            .unwrap_or_else(|| "no".to_string()),
        control_path,
        control_persist: map
            .get("controlpersist")
            .cloned()
            .unwrap_or_else(|| "no".to_string()),
        user_known_hosts_files: parse_known_hosts_file_list(
            map.get("userknownhostsfile").map(String::as_str),
        ),
        global_known_hosts_files: parse_known_hosts_file_list(
            map.get("globalknownhostsfile").map(String::as_str),
        ),
        strict_host_key_checking: map
            .get("stricthostkeychecking")
            .cloned()
            .unwrap_or_else(|| "ask".to_string()),
        host_key_alias: map.get("hostkeyalias").filter(|s| !s.is_empty()).cloned(),
        hash_known_hosts: map
            .get("hashknownhosts")
            .is_some_and(|s| s.eq_ignore_ascii_case("yes")),
        update_host_keys: map
            .get("updatehostkeys")
            .cloned()
            .unwrap_or_else(|| "no".to_string()),
        raw_host: map.get("host").cloned(),
    }
}

fn parse_known_hosts_file_list(value: Option<&str>) -> Vec<String> {
    let Some(value) = value else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut has_token = false;

    for ch in value.chars() {
        if ch == '"' {
            in_quotes = !in_quotes;
            has_token = true;
            continue;
        }
        if !in_quotes && ch.is_whitespace() {
            if has_token {
                paths.push(std::mem::take(&mut current));
                has_token = false;
            }
            continue;
        }
        current.push(ch);
        has_token = true;
    }
    if has_token {
        paths.push(current);
    }
    paths
        .into_iter()
        .map(|p| resolve_ssh_config_home_path(&p))
        .collect()
}

pub fn resolve_effective_ssh_endpoint(
    target: &SshTarget,
    resolved: Option<&SshResolvedConfig>,
) -> (String, u16, String) {
    let host = if target.is_openssh_config_backed()
        && let Some(r) = resolved
        && !r.hostname.is_empty()
    {
        r.hostname.clone()
    } else if should_use_resolved_endpoint(target, resolved) {
        resolved
            .map(|r| r.hostname.clone())
            .unwrap_or_else(|| target.host.clone())
    } else if !target.host.is_empty() {
        target.host.clone()
    } else if let Some(r) = resolved
        && !r.hostname.is_empty()
    {
        r.hostname.clone()
    } else {
        target.label.clone()
    };

    let port = if target.is_openssh_config_backed()
        && let Some(r) = resolved
    {
        if r.port > 0 {
            r.port
        } else {
            target.port.max(1)
        }
    } else if target.config_host.is_some()
        && target.port == 22
        && let Some(r) = resolved
        && r.port > 0
    {
        r.port
    } else if target.port > 0 {
        target.port
    } else {
        resolved.map(|r| r.port).filter(|&p| p > 0).unwrap_or(22)
    };

    let username = if target.is_openssh_config_backed()
        && let Some(r) = resolved
    {
        r.user.clone().unwrap_or_else(|| target.username.clone())
    } else if !target.username.is_empty() {
        target.username.clone()
    } else {
        resolved.and_then(|r| r.user.clone()).unwrap_or_default()
    };

    (host, port, username)
}

fn should_use_resolved_endpoint(target: &SshTarget, resolved: Option<&SshResolvedConfig>) -> bool {
    let Some(r) = resolved else {
        return false;
    };
    if target.config_host.is_none() || r.hostname.is_empty() {
        return false;
    }
    let host = target.host.trim();
    host.is_empty() || target.config_host.as_deref() == Some(host) || host == target.label
}

mod picker;
pub use picker::{parse_ssh_config, split_openssh_arguments};
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ssh_g_output_including_multiple_identities_and_none_proxies() {
        let out = "\
user alice
hostname 10.0.0.5
port 2222
identityfile ~/.ssh/id_one
identityfile none
identityfile %d/.ssh/%r_key
proxycommand none
proxyjump bastion
identitiesonly yes
stricthostkeychecking accept-new
userknownhostsfile ~/.ssh/known_hosts /etc/custom_kh
";
        let resolved = parse_ssh_g_output(out);
        assert_eq!(resolved.user.as_deref(), Some("alice"));
        assert_eq!(resolved.hostname, "10.0.0.5");
        assert_eq!(resolved.port, 2222);
        assert_eq!(resolved.identity_file.len(), 2);
        assert!(resolved.identity_file[0].ends_with("/.ssh/id_one"));
        assert!(resolved.identity_file[1].ends_with("/.ssh/alice_key"));
        assert_eq!(resolved.proxy_command, None);
        assert_eq!(resolved.proxy_jump.as_deref(), Some("bastion"));
        assert!(resolved.identities_only);
        assert_eq!(resolved.strict_host_key_checking, "accept-new");
        assert_eq!(resolved.user_known_hosts_files.len(), 2);
    }

    #[test]
    fn parses_concrete_ssh_config_hosts_and_skips_wildcards_and_negations() {
        let cfg = "\
Host *
  User root

Host prod !prod
  HostName ignored.example

Host app web
  HostName %h.internal
  Port 2200
  ProxyJump jump.example
  ProxyCommand should-not-override

Host app
  User deploy
  IdentityFile ~/.ssh/app_key
";
        let hosts = parse_ssh_config(cfg);
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].host, "app");
        assert_eq!(hosts[0].hostname.as_deref(), Some("app.internal"));
        assert_eq!(hosts[0].port, Some(2200));
        assert_eq!(hosts[0].user.as_deref(), Some("deploy"));
        assert_eq!(hosts[0].proxy_jump.as_deref(), Some("jump.example"));
        assert_eq!(hosts[0].proxy_command, None);
        assert_eq!(hosts[1].host, "web");
    }

    #[test]
    fn glob_matching_handles_star_and_question() {
        assert!(ssh_host_glob_matches("*.example.com", "a.b.example.com"));
        assert!(ssh_host_glob_matches("node-?.lan", "node-3.lan"));
        assert!(!ssh_host_glob_matches("node-?.lan", "node-12.lan"));
    }

    #[test]
    fn include_arg_splitting_handles_quotes_and_escaped_spaces() {
        let tokens = split_include_arguments(r#""a b.conf" c\ d.conf 'e f'"#, false);
        assert_eq!(
            tokens,
            Some(vec![
                "a b.conf".to_string(),
                "c d.conf".to_string(),
                "e f".to_string()
            ])
        );
        assert_eq!(split_include_arguments(r#""unterminated"#, false), None);
    }
}
