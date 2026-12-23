//! Remote URL parsing and provider detection.

/// A repository named by a remote URL. Userinfo is never kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteRepo {
    pub host: String,
    /// GitLab groups may nest: `group/sub`.
    pub owner: String,
    pub name: String,
    /// Set for `http(s)` remotes only; ssh ports are transport.
    pub port: Option<u16>,
    pub http: bool,
}

impl RemoteRepo {
    /// The `[HOST/]OWNER/REPO` form `gh --repo` takes; always qualified so `GH_HOST` cannot redirect.
    #[must_use]
    pub fn slug(&self) -> String {
        format!("{}/{}/{}", self.host, self.owner, self.name)
    }

    /// The host the web and API answer on.
    #[must_use]
    pub fn web_host(&self) -> String {
        self.port
            .map_or_else(|| self.host.clone(), |p| format!("{}:{p}", self.host))
    }

    /// `group/sub/project`.
    #[must_use]
    pub fn path(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}

/// Accepts `ssh://`, `https://`, `http://`, `git://` and scp-like `[user@]host:owner/repo`.
/// Nested `group/sub/repo` paths are kept, except on GitHub. Local paths are `None`.
#[must_use]
pub fn parse_remote_url(url: &str) -> Option<RemoteRepo> {
    let url = url.trim();
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let mut http = false;
    let (authority, path) = if let Some((scheme, rest)) = url.split_once("://") {
        if !["ssh", "https", "http", "git", "git+ssh"]
            .iter()
            .any(|s| scheme.eq_ignore_ascii_case(s))
        {
            return None;
        }
        http = scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http");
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
    let mut port = None;
    let host = match host.rsplit_once(':') {
        Some((host, p)) if p.bytes().all(|b| b.is_ascii_digit()) => {
            port = p.parse::<u16>().ok().filter(|_| http);
            host
        }
        Some(_) => return None,
        None => host,
    }
    .to_ascii_lowercase();
    let host = match host.as_str() {
        "ssh.github.com" | "www.github.com" => "github.com".to_owned(),
        "altssh.gitlab.com" | "www.gitlab.com" => "gitlab.com".to_owned(),
        _ => host,
    };
    let path = path.trim_matches('/');
    let (owner, name) = path.strip_suffix(".git").unwrap_or(path).rsplit_once('/')?;
    let part = |s: &str| {
        !s.is_empty()
            && !s.starts_with('-')
            && !matches!(s, "." | "..")
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    };
    let nested = owner.contains('/');
    (part(&host)
        && owner.split('/').all(part)
        && part(name)
        && !(nested && provider_for_host(&host) == Provider::GitHub))
        .then(|| RemoteRepo {
            host,
            owner: owner.to_owned(),
            name: name.to_owned(),
            port,
            http,
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    GitHub,
    GitLab,
    Unsupported,
    /// A custom host: whichever of `gh` or `glab` is signed in to it.
    AskCli,
}

impl Provider {
    /// What the provider calls a review.
    #[must_use]
    pub const fn noun(self) -> &'static str {
        match self {
            Self::GitLab => "merge request",
            _ => "pull request",
        }
    }

    #[must_use]
    pub const fn sigil(self) -> char {
        match self {
            Self::GitLab => '!',
            _ => '#',
        }
    }
}

#[must_use]
pub fn provider_for_host(host: &str) -> Provider {
    const OTHERS: [&str; 6] = [
        "bitbucket.org",
        "dev.azure.com",
        "ssh.dev.azure.com",
        "vs-ssh.visualstudio.com",
        "codeberg.org",
        "gitea.com",
    ];
    if host == "github.com" || host.ends_with(".ghe.com") {
        Provider::GitHub
    } else if host == "gitlab.com" {
        Provider::GitLab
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
