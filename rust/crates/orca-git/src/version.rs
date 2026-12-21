/// Parsed `git --version`; only the numeric prefix matters for capability checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct GitVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl GitVersion {
    /// Parses "git version 2.43.0.windows.1" and "git version 2.54.0 (Apple Git-157)".
    pub fn parse(output: &str) -> Option<Self> {
        let token = output
            .trim()
            .strip_prefix("git version ")?
            .split_whitespace()
            .next()?;
        let mut parts = token.split('.').map(|p| p.parse::<u32>().ok());
        Some(Self {
            major: parts.next()??,
            minor: parts.next()??,
            patch: parts.next().flatten().unwrap_or(0),
        })
    }

    pub fn at_least(self, major: u32, minor: u32) -> bool {
        (self.major, self.minor) >= (major, minor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vendor_suffixes() {
        let apple = GitVersion::parse("git version 2.54.0 (Apple Git-157)\n").unwrap();
        assert_eq!((apple.major, apple.minor, apple.patch), (2, 54, 0));
        let win = GitVersion::parse("git version 2.43.0.windows.1").unwrap();
        assert!(win.at_least(2, 36));
        assert!(
            !GitVersion::parse("git version 2.25.1")
                .unwrap()
                .at_least(2, 36)
        );
        assert_eq!(GitVersion::parse("nonsense"), None);
    }
}
