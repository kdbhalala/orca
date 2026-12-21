use super::*;
/// Split OpenSSH directive arguments like `argv_split`: quotes, `\"`/`\'`/`\\`/unquoted `\ `, and token-boundary `#` comments.
pub fn split_openssh_arguments(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut in_token = false;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '\\'
            && let Some(&next) = chars.peek()
            && (matches!(next, '"' | '\'' | '\\') || (quote.is_none() && next == ' '))
        {
            current.push(next);
            chars.next();
            in_token = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                current.push(ch);
            }
            continue;
        }
        if ch == '#' && current.is_empty() {
            break;
        }
        if ch.is_whitespace() {
            if in_token {
                args.push(std::mem::take(&mut current));
                in_token = false;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            in_token = true;
            continue;
        }
        current.push(ch);
        in_token = true;
    }
    if in_token {
        args.push(current);
    }
    args
}

fn parse_directive(raw_line: &str) -> Option<(String, &str)> {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let split_idx = trimmed
        .find(|c: char| c.is_whitespace() || c == '=')
        .unwrap_or(trimmed.len());
    let key = trimmed[..split_idx].to_ascii_lowercase();
    let rest = trimmed[split_idx..].trim_start();
    let raw_value = rest.strip_prefix('=').unwrap_or(rest).trim();
    Some((key, raw_value))
}

/// Parses concrete `Host` entries from an SSH config file (matching `parseSshConfig`).
pub fn parse_ssh_config(content: &str) -> Vec<SshConfigHost> {
    let mut order: Vec<String> = Vec::new();
    let mut hosts: HashMap<String, SshConfigHost> = HashMap::new();
    let mut current: Vec<String> = Vec::new();

    for line in content.lines() {
        let Some((key, raw_value)) = parse_directive(line) else {
            continue;
        };
        if key == "host" {
            let patterns = split_openssh_arguments(raw_value);
            let negated: Vec<&str> = patterns
                .iter()
                .filter_map(|p| p.strip_prefix('!'))
                .map(String::as_str)
                .collect();
            current.clear();
            for pat in &patterns {
                if pat.starts_with('!') || pat.contains('*') || pat.contains('?') {
                    continue;
                }
                if negated.iter().any(|n| ssh_host_glob_matches(n, pat)) {
                    continue;
                }
                if !hosts.contains_key(pat) {
                    order.push(pat.clone());
                    hosts.insert(
                        pat.clone(),
                        SshConfigHost {
                            host: pat.clone(),
                            ..Default::default()
                        },
                    );
                }
                current.push(pat.clone());
            }
            continue;
        }
        if key == "match" {
            current.clear();
            continue;
        }
        if current.is_empty() {
            continue;
        }
        let value = split_openssh_arguments(raw_value)
            .into_iter()
            .next()
            .unwrap_or_default();

        for alias in &current {
            let Some(entry) = hosts.get_mut(alias) else {
                continue;
            };
            match key.as_str() {
                "hostname" if entry.hostname.is_none() => {
                    entry.hostname = Some(expand_hostname_tokens(&value, &entry.host));
                }
                "port" if entry.port.is_none() => {
                    entry.port = Some(value.parse::<u16>().unwrap_or(22).max(1));
                }
                "user" if entry.user.is_none() => {
                    entry.user = Some(value.clone());
                }
                "identityfile" if !value.is_empty() => {
                    if value.eq_ignore_ascii_case("none") {
                        if entry.identity_file.is_none() {
                            entry.identity_file_none = true;
                        }
                    } else if entry.identity_file.is_none() {
                        entry.identity_file = Some(resolve_ssh_config_home_path(&value));
                        entry.identity_file_none = false;
                    }
                }
                "identityagent" if entry.identity_agent.is_none() => {
                    entry.identity_agent = Some(resolve_ssh_config_home_path(&value));
                }
                "identitiesonly" if entry.identities_only.is_none() => {
                    entry.identities_only = Some(is_flag_on(&value));
                }
                "gssapiauthentication" if entry.gssapi_authentication.is_none() => {
                    entry.gssapi_authentication = Some(is_flag_on(&value));
                }
                "proxycommand"
                    if active_ssh_config_proxy(entry.proxy_jump.as_deref()).is_none() =>
                {
                    if entry.proxy_command.is_none() {
                        entry.proxy_command = Some(raw_value.trim().to_string());
                    }
                }
                "proxyusefdpass" if entry.proxy_use_fdpass.is_none() => {
                    entry.proxy_use_fdpass = Some(is_flag_on(&value));
                }
                "proxyjump" if entry.proxy_command.is_none() && entry.proxy_jump.is_none() => {
                    entry.proxy_jump = Some(value.clone());
                }
                _ => {}
            }
        }
    }

    order
        .into_iter()
        .filter_map(|alias| hosts.remove(&alias))
        .collect()
}

fn expand_hostname_tokens(value: &str, alias: &str) -> String {
    let lower = alias.to_ascii_lowercase();
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch == '%' {
            match chars.next() {
                Some('%') => out.push('%'),
                Some('h') => out.push_str(&lower),
                Some(other) => {
                    out.push('%');
                    out.push(other);
                }
                None => out.push('%'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn is_flag_on(value: &str) -> bool {
    value.eq_ignore_ascii_case("yes") || value.eq_ignore_ascii_case("true")
}
