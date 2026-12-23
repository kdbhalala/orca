//! `orca.yaml`: capped reads that never leave the workspace, and the keys this app runs.
//! Unlike TypeScript, a wrong type in one of those keys is an error, not a silent skip.

use std::io::Read as _;
use std::path::Path;

use serde_yaml_ng::Value;

/// `MAX_ORCA_YAML_BYTES`, `MAX_ORCA_YAML_FIELD_BYTES`, `MAX_ORCA_YAML_COLLECTION_ENTRIES`.
pub const MAX_BYTES: usize = 256 * 1024;
const MAX_FIELD: usize = 64 * 1024;
const MAX_ENTRIES: usize = 256;

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
#[error("orca.yaml: {0}")]
pub struct YamlError(pub String);

fn fail<T>(reason: impl Into<String>) -> Result<T, YamlError> {
    Err(YamlError(reason.into()))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DefaultTab {
    pub title: Option<String>,
    pub color: Option<String>,
    pub command: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hooks {
    pub setup: Option<String>,
    pub archive: Option<String>,
    pub default_tabs: Vec<DefaultTab>,
}

/// JavaScript's `trim`, so hashes match TypeScript's.
#[must_use]
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}

/// `orca.yaml` in `root`; `None` when there is no file.
pub fn load(root: &Path) -> Result<Option<Hooks>, YamlError> {
    match read(root)? {
        Some(text) => parse(&text).map(Some),
        None => Ok(None),
    }
}

fn read(root: &Path) -> Result<Option<String>, YamlError> {
    let path = root.join("orca.yaml");
    let io = |e: std::io::Error| YamlError(format!("cannot read the file: {e}"));
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io(e)),
        Ok(_) => {}
    }
    let target = path.canonicalize().map_err(io)?;
    if !target.starts_with(root.canonicalize().map_err(io)?) {
        return fail("it is a link that leaves the workspace");
    }
    // A pipe or device would block or never end.
    if !std::fs::symlink_metadata(&target).map_err(io)?.is_file() {
        return fail("it is not a regular file");
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&target)
        .map_err(io)?
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(io)?;
    decode(bytes).map(Some)
}

pub fn decode(bytes: Vec<u8>) -> Result<String, YamlError> {
    if bytes.len() > MAX_BYTES {
        return fail("the file is larger than 256 KiB");
    }
    String::from_utf8(bytes).map_or_else(|_| fail("the file is not UTF-8"), Ok)
}

pub fn parse(text: &str) -> Result<Hooks, YamlError> {
    if text.len() > MAX_BYTES {
        return fail("the file is larger than 256 KiB");
    }
    // Duplicate keys and alias bombs are refused by the parser.
    let mut root: Value = serde_yaml_ng::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| YamlError(e.to_string()))?;
    root.apply_merge().map_err(|e| YamlError(e.to_string()))?;
    let mut hooks = Hooks::default();
    if root.is_null() {
        return Ok(hooks);
    }
    if !root.is_mapping() {
        return fail("the top level must be a mapping");
    }
    if let Some(scripts) = root.get("scripts").filter(|v| !v.is_null()) {
        if !scripts.is_mapping() {
            return fail("`scripts` must be a mapping");
        }
        hooks.setup = text_field(scripts, "setup", "scripts.setup")?;
        hooks.archive = text_field(scripts, "archive", "scripts.archive")?;
    }
    if let Some(tabs) = root.get("defaultTabs").filter(|v| !v.is_null()) {
        let Some(tabs) = tabs.as_sequence() else {
            return fail("`defaultTabs` must be a list");
        };
        if tabs.len() > MAX_ENTRIES {
            return fail("`defaultTabs` has more than 256 entries");
        }
        for entry in tabs {
            if !entry.is_mapping() {
                return fail("each `defaultTabs` entry must be a mapping");
            }
            let tab = DefaultTab {
                title: text_field(entry, "title", "defaultTabs.title")?,
                color: text_field(entry, "color", "defaultTabs.color")?.filter(|c| is_color(c)),
                command: text_field(entry, "command", "defaultTabs.command")?,
            };
            if tab
                .title
                .as_deref()
                .is_some_and(|t| t.contains(['\n', '\r']))
            {
                return fail("`defaultTabs.title` must be one line");
            }
            if tab != DefaultTab::default() {
                hooks.default_tabs.push(tab);
            }
        }
    }
    let tab_commands = hooks.default_tabs.iter().filter_map(|t| t.command.as_ref());
    // The approved text joins these under `# defaultTabs[n]` headers. A script holding such a line
    // could make two different files hash alike.
    if hooks
        .setup
        .iter()
        .chain(tab_commands)
        .flat_map(|script| script.lines())
        .any(|line| line.starts_with("# defaultTabs["))
    {
        return fail("a script line may not start with `# defaultTabs[`");
    }
    Ok(hooks)
}

fn text_field(map: &Value, key: &str, name: &str) -> Result<Option<String>, YamlError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.len() <= MAX_FIELD => {
            Ok(Some(js_trim(text).to_owned()).filter(|t| !t.is_empty()))
        }
        Some(Value::String(_)) => fail(format!("`{name}` is larger than 64 KiB")),
        Some(_) => fail(format!("`{name}` must be text")),
    }
}

fn is_color(color: &str) -> bool {
    color
        .strip_prefix('#')
        .is_some_and(|hex| matches!(hex.len(), 3 | 6) && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_todays_keys_and_ignores_the_rest() {
        let hooks = parse(
            "x: &s |\n  pnpm i\nscripts:\n  setup: *s\n  refresh: later\ndefaultTabs:\n  - title: Dev\n    command: ' pnpm dev '\n    color: '#fff'\nissueCommand: nope\n",
        )
        .unwrap();
        assert_eq!(hooks.setup.as_deref(), Some("pnpm i"));
        assert_eq!(hooks.archive, None);
        assert_eq!(hooks.default_tabs[0].command.as_deref(), Some("pnpm dev"));
    }

    #[test]
    fn refuses_bombs_wrong_types_and_duplicates() {
        let mut bomb = String::from("a0: &a0 [x,x,x,x,x,x,x,x,x,x]\n");
        for i in 1..12 {
            let p = i - 1;
            let refs = vec![format!("*a{p}"); 10].join(",");
            bomb.push_str(&format!("a{i}: &a{i} [{refs}]\n"));
        }
        assert!(parse(&bomb).is_err());
        for bad in [
            "scripts:\n  setup: [rm]\n",
            "scripts: run\n",
            "defaultTabs: 3\n",
            "scripts:\n  setup: a\n  setup: b\n",
            "- a\n",
            "scripts:\n  setup: \"a\\n\\n# defaultTabs[1]\\nb\"\n",
            "defaultTabs:\n  - title: \"a\\nb\"\n",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn read_is_capped_and_stays_in_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("ws");
        std::fs::create_dir(&root).unwrap();
        assert_eq!(load(&root), Ok(None));
        std::fs::write(root.join("orca.yaml"), vec![b'#'; MAX_BYTES + 1]).unwrap();
        assert!(load(&root).is_err());
        #[cfg(unix)]
        {
            let outside = dir.path().join("outside.yaml");
            std::fs::write(&outside, "scripts:\n  setup: evil\n").unwrap();
            std::fs::remove_file(root.join("orca.yaml")).unwrap();
            std::os::unix::fs::symlink(&outside, root.join("orca.yaml")).unwrap();
            assert!(load(&root).unwrap_err().0.contains("leaves the workspace"));
        }
    }
}
