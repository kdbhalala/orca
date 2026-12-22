//! Untrusted links: what may leave the app, and which `orca://` routes come in.
//! Route rules mirror `src/shared/bot-deep-link.ts`, `skill-share-link.ts` and `plugin-install-link.ts`.

use url::Url;

const MAX_LINK: usize = 4096;
const MAX_PLUGIN_LINK: usize = 2048;
const MAX_CATALOG_URL: usize = 512;
const SHARE_HOSTS: [&str; 3] = ["app.orca.dev", "share.orca.dev", "share.onorca.dev"];
const LOCAL_HOSTS: [&str; 2] = ["localhost", "127.0.0.1"];
const CONNECT_SOURCES: [&str; 4] = ["linear", "github", "slack", "discord"];
const CONVERSATION_SOURCES: [&str; 7] = [
    "slack", "github", "linear", "discord", "telegram", "lark", "imessage",
];
const RESERVED_PUBLISHERS: [&str; 5] = ["stablyai", "official", "anthropic", "openai", "github"];

/// The only URLs handed to the OS: lowercase `https`, `http` and `mailto`, with no whitespace,
/// control characters, `"<>` or backtick. Windows handlers splice the URL into a command line.
#[must_use]
pub fn is_external_url(url: &str) -> bool {
    let forbidden = |c: char| c.is_control() || c.is_whitespace() || "\"<>`".contains(c);
    if url.chars().any(forbidden) {
        return false;
    }
    if let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    {
        return !rest.is_empty();
    }
    url.strip_prefix("mailto:")
        .is_some_and(|rest| rest.contains('@'))
}

#[derive(Clone, PartialEq, Eq)]
pub enum Catalog {
    Official,
    Community,
    Url(String),
}

/// A link Orca routes. None of them runs anything: the receiver must confirm before acting.
/// No `Debug`: some variants carry one-time tokens.
#[derive(Clone, PartialEq, Eq)]
pub enum DeepLink {
    AccessRequest {
        token: String,
    },
    Bot {
        bot_id: String,
        conversation: Option<(String, String)>,
        session_id: Option<String>,
        item_id: Option<String>,
        bot_item: Option<u64>,
    },
    Connector {
        source: String,
        token: String,
    },
    BotShare {
        share_id: String,
    },
    SkillShare {
        share_id: String,
    },
    PluginInstall {
        plugin_key: String,
        catalog: Catalog,
    },
}

impl DeepLink {
    /// Safe to log.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::AccessRequest { .. } => "access-request",
            Self::Bot { .. } => "bot",
            Self::Connector { .. } => "connector-link",
            Self::BotShare { .. } => "bot-share",
            Self::SkillShare { .. } => "skill-share",
            Self::PluginInstall { .. } => "plugin-install",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        if value.len() > MAX_LINK || value.chars().any(char::is_control) {
            return None;
        }
        let url = Url::parse(value).ok()?;
        if url.scheme() != "orca" {
            return share(&url, value);
        }
        if !url.username().is_empty() || url.password().is_some() || url.port().is_some() {
            return None;
        }
        let host = url.host_str()?;
        match host {
            "bot" if url.path() == "/access-request" => {
                let token = param(&url, "t").filter(|t| is_code(t))?;
                Some(Self::AccessRequest { token })
            }
            "bot" => bot(&url),
            "plugins" => plugin(&url, value),
            _ if CONNECT_SOURCES.contains(&host) && matches!(url.path(), "/link" | "/link/") => {
                let token = param(&url, "t").filter(|t| is_code(t))?;
                Some(Self::Connector {
                    source: host.to_owned(),
                    token,
                })
            }
            _ => share(&url, value),
        }
    }
}

fn param(url: &Url, name: &str) -> Option<String> {
    url.query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

/// `[A-Za-z0-9_-]{1,128}`.
fn is_id(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_code(value: &str) -> bool {
    value.len() == 43 && is_id(value)
}

fn is_printable(value: &str, max: usize) -> bool {
    (1..=max).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_graphic())
}

/// The one path segment of `/x` or `/x/`.
fn segment(path: &str) -> Option<&str> {
    let rest = path.strip_prefix('/')?;
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    (!rest.is_empty() && !rest.contains('/')).then_some(rest)
}

fn bot(url: &Url) -> Option<DeepLink> {
    let bot_id = segment(url.path()).filter(|id| is_id(id) && *id != "access-request")?;
    let bot_item = match param(url, "botItem") {
        None => None,
        Some(n) => {
            let valid = (1..=10).contains(&n.len())
                && !n.starts_with('0')
                && n.bytes().all(|b| b.is_ascii_digit());
            Some(valid.then(|| n.parse::<u64>().ok()).flatten()?)
        }
    };
    let (mut conversation, mut session_id, mut item_id) = (None, None, None);
    if let Some(value) = param(url, "conversation") {
        let (source, external) = value.split_once(':')?;
        if !CONVERSATION_SOURCES.contains(&source) || !is_printable(external, 512) {
            return None;
        }
        conversation = Some((source.to_owned(), external.to_owned()));
        session_id = param(url, "session");
        item_id = param(url, "item");
        if session_id.as_deref().is_some_and(|s| !is_id(s))
            || item_id
                .as_deref()
                .is_some_and(|i| session_id.is_none() || !is_printable(i, 128))
        {
            return None;
        }
    }
    Some(DeepLink::Bot {
        bot_id: bot_id.to_owned(),
        conversation,
        session_id,
        item_id,
        bot_item,
    })
}

/// `orca://<kind>/share/<id>`, or an Orca share page's URL.
fn share(url: &Url, value: &str) -> Option<DeepLink> {
    let path = match url.scheme() {
        "orca" => format!("{}{}", url.host_str()?, url.path()),
        scheme => {
            let host = url.host_str()?;
            let local = LOCAL_HOSTS.contains(&host);
            let web = scheme == "https" || (scheme == "http" && local);
            if !web || !(local || SHARE_HOSTS.contains(&host)) {
                return None;
            }
            url.path().to_owned()
        }
    };
    let path = path.strip_prefix('/').unwrap_or(&path);
    let path = path.strip_suffix('/').unwrap_or(path);
    let (kind, share_id) = path.split_once("/share/")?;
    // A launch argument must spell the route out, so normalized `..` tricks do not count.
    if !is_id(share_id) || !(url.scheme() == "orca" || value.contains("/share/")) {
        return None;
    }
    let share_id = share_id.to_owned();
    match kind {
        "skills" => Some(DeepLink::SkillShare { share_id }),
        "bots" => Some(DeepLink::BotShare { share_id }),
        _ => None,
    }
}

fn is_plugin_id(id: &str) -> bool {
    id.len() <= 64
        && !matches!(id, "prototype" | "constructor")
        && id.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

fn plugin(url: &Url, value: &str) -> Option<DeepLink> {
    if value.len() > MAX_PLUGIN_LINK || url.fragment().is_some_and(|f| !f.is_empty()) {
        return None;
    }
    let key = segment(url.path())?;
    let (publisher, id) = key.split_once('.')?;
    if !is_plugin_id(publisher) || !is_plugin_id(id) {
        return None;
    }
    let mut catalog = None;
    for (name, value) in url.query_pairs() {
        if name != "catalog" || catalog.replace(value.into_owned()).is_some() {
            return None;
        }
    }
    let catalog = match catalog.as_deref() {
        None | Some("official") => Catalog::Official,
        Some("community") => Catalog::Community,
        Some(git) if git.len() <= MAX_CATALOG_URL && is_plugin_git_url(git.trim()) => {
            if is_official_marketplace(git.trim()) {
                Catalog::Official
            } else {
                Catalog::Url(git.trim().to_owned())
            }
        }
        Some(_) => return None,
    };
    let reserved = publisher.starts_with("orca")
        || RESERVED_PUBLISHERS.contains(&publisher)
        || id.starts_with("orca-");
    // A reserved name from another catalog is a spoof.
    if reserved && catalog != Catalog::Official {
        return None;
    }
    Some(DeepLink::PluginInstall {
        plugin_key: key.to_owned(),
        catalog,
    })
}

/// `user@host:path`, as `(user, host, path)`.
fn scp_parts(url: &str) -> Option<(&str, &str, &str)> {
    let (user, rest) = url.split_once('@')?;
    let (host, path) = rest.split_once(':')?;
    (!user.is_empty() && !user.contains(['/', ':']) && !host.is_empty() && !path.is_empty())
        .then_some((user, host, path))
}

/// HTTPS or SSH only: git's `ext::` and custom transports run commands.
fn is_plugin_git_url(git: &str) -> bool {
    let safe = |user: &str, host: &str| {
        !user.starts_with('-') && !host.starts_with('-') && !host.contains("..")
    };
    if git.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    if let Some((user, host, _)) = scp_parts(git)
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return safe(user, host);
    }
    let Ok(url) = Url::parse(git) else {
        return false;
    };
    let Some(host) = url.host_str().filter(|h| !h.is_empty()) else {
        return false;
    };
    url.password().is_none()
        && safe(url.username(), host)
        && match url.scheme() {
            "https" => url.username().is_empty(),
            "ssh" => true,
            _ => false,
        }
}

fn is_official_marketplace(git: &str) -> bool {
    let parsed = Url::parse(git).ok();
    let (host, path) = match (scp_parts(git), &parsed) {
        (Some((_, host, path)), _) => (host, path),
        (None, Some(url)) => (url.host_str().unwrap_or_default(), url.path()),
        (None, None) => return false,
    };
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let [owner, .., repository] = segments.as_slice() else {
        return false;
    };
    let repository = repository.to_ascii_lowercase();
    host.eq_ignore_ascii_case("github.com")
        && !segments.contains(&"..")
        && owner.eq_ignore_ascii_case("stablyai")
        && repository.strip_suffix(".git").unwrap_or(&repository) == "orca-plugins"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lowercase_web_and_mail_urls_leave_the_app() {
        for ok in [
            "https://a.test/x?y=1",
            "http://localhost:1",
            "mailto:a@b.test",
        ] {
            assert!(is_external_url(ok), "{ok}");
        }
        for bad in [
            "HTTPS://a.test",
            "Https://a.test",
            " https://a.test",
            "https://a.test ",
            "\thttps://a.test",
            "https://a.test/\n",
            "https://a.test/\u{0}",
            "https://a b",
            "https://",
            "mailto:",
            "mailto:a@b.test\"--x",
            "https://a.test/\"",
            "https://a.test/<x>",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "cmd:calc",
            "data:text/html,x",
            "orca://bot/a",
            "//a.test",
            "\\\\host\\share",
            "",
        ] {
            assert!(!is_external_url(bad), "{bad:?}");
        }
    }

    #[test]
    fn deep_links_accept_the_routes_and_reject_hostile_input() {
        let code = "a".repeat(43);
        let kind = |link: &str| DeepLink::parse(link).map(|l| l.kind());
        for (link, want) in [
            (
                format!("orca://bot/access-request?t={code}"),
                "access-request",
            ),
            (
                "orca://bot/b1?conversation=slack:C1&session=s&item=i&botItem=7".into(),
                "bot",
            ),
            (format!("orca://linear/link?t={code}"), "connector-link"),
            ("orca://bots/share/abc".into(), "bot-share"),
            ("orca://skills/share/abc/".into(), "skill-share"),
            (
                "https://share.orca.dev/skills/share/abc".into(),
                "skill-share",
            ),
            (
                "orca://plugins/acme.tool?catalog=community".into(),
                "plugin-install",
            ),
            (
                "orca://plugins/stablyai.x?catalog=git%40github.com%3Astablyai%2Forca-plugins.git"
                    .into(),
                "plugin-install",
            ),
        ] {
            assert_eq!(kind(&link), Some(want), "{link}");
        }
        for link in [
            "orca://",
            "orca://run?cmd=calc",
            "orca://open?path=/etc/passwd",
            "orca://bot/",
            "orca://bot/a/b",
            "orca://bot/%2e%2e%2f",
            "orca://bot:1/a",
            "orca://u@bot/a",
            "orca://BOT/a",
            "orca://bot/a?botItem=0",
            "orca://bot/a?botItem=99999999999",
            "orca://bot/a?conversation=evil:x",
            "orca://bot/a?conversation=slack:x&item=i",
            "orca://bot/access-request?t=short",
            "orca://linear/link?t=short",
            "orca://jira/link?t=x",
            "orca://skills/share/../../x",
            "orca://skills/share/a.b",
            "https://evil.test/skills/share/abc",
            "http://share.orca.dev/skills/share/abc",
            "abc",
            "--headless-screenshot",
            "orca://plugins/acme.tool?catalog=ext::sh%20-c%20calc",
            "orca://plugins/acme.tool?catalog=ssh://-oProxyCommand=x@h/r",
            "orca://plugins/acme.tool?catalog=http://h/r",
            "orca://plugins/acme.tool?x=1",
            "orca://plugins/acme.tool?catalog=official&catalog=community",
            "orca://plugins/stablyai.x?catalog=community",
            "orca://plugins/__proto__.a",
            "orca://plugins/acme.tool#x",
            "orca://bot/a\u{0}b",
        ] {
            assert_eq!(kind(link), None, "{link}");
        }
        assert_eq!(
            kind(&format!("orca://bot/a?x={}", "a".repeat(MAX_LINK))),
            None
        );
    }
}
