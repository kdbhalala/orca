//! Remote URL parsing and provider detection.

/// A repository named by a remote URL. Userinfo is never kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteRepo {
    pub host: String,
    pub owner: String,
    pub name: String,
}

impl RemoteRepo {
    /// The `[HOST/]OWNER/REPO` form `gh --repo` takes; always qualified so `GH_HOST` cannot redirect.
    #[must_use]
    pub fn slug(&self) -> String {
        format!("{}/{}/{}", self.host, self.owner, self.name)
    }
}

/// Accepts `ssh://`, `https://`, `http://`, `git://` and scp-like `[user@]host:owner/repo`.
/// Anything that is not exactly `owner/repo` on a host (local paths included) is `None`.
#[must_use]
pub fn parse_remote_url(url: &str) -> Option<RemoteRepo> {
    let url = url.trim();
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let (authority, path) = if let Some((scheme, rest)) = url.split_once("://") {
        if !["ssh", "https", "http", "git", "git+ssh"]
            .iter()
            .any(|s| scheme.eq_ignore_ascii_case(s))
        {
            return None;
        }
        rest.split_once('/')?
    } else {
        let (authority, path) = url.split_once(':')?;
        // `C:\repo` and `./a:b` are paths, not scp-like remotes.
        if authority.len() < 2 || authority.contains(['/', '\\']) {
            return None;
        }
        (authority, path)
    };
    let host = authority.rsplit('@').next()?;
    let host = match host.rsplit_once(':') {
        Some((host, port)) if port.bytes().all(|b| b.is_ascii_digit()) => host,
        Some(_) => return None,
        None => host,
    }
    .to_ascii_lowercase();
    let host = match host.as_str() {
        "ssh.github.com" | "www.github.com" => "github.com".to_owned(),
        _ => host,
    };
    let path = path.trim_matches('/');
    let (owner, name) = path.strip_suffix(".git").unwrap_or(path).split_once('/')?;
    let part = |s: &str| {
        !s.is_empty()
            && !s.starts_with('-')
            && !matches!(s, "." | "..")
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    };
    (part(&host) && part(owner) && part(name)).then(|| RemoteRepo {
        host,
        owner: owner.to_owned(),
        name: name.to_owned(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    GitHub,
    Unsupported,
    /// A custom host: GitHub Enterprise only if `gh` is signed in to it.
    AskCli,
}

#[must_use]
pub fn provider_for_host(host: &str) -> Provider {
    const OTHERS: [&str; 7] = [
        "gitlab.com",
        "bitbucket.org",
        "dev.azure.com",
        "ssh.dev.azure.com",
        "vs-ssh.visualstudio.com",
        "codeberg.org",
        "gitea.com",
    ];
    if host == "github.com" || host.ends_with(".ghe.com") {
        Provider::GitHub
    } else if OTHERS.contains(&host) || host.ends_with(".visualstudio.com") {
        Provider::Unsupported
    } else {
        Provider::AskCli
    }
}

/// Whether `gh auth status` output names `host`. The untrusted host is never passed to `gh`.
#[must_use]
pub fn host_is_listed(status: &str, host: &str) -> bool {
    status
        .lines()
        .any(|line| line.trim().eq_ignore_ascii_case(host))
}
