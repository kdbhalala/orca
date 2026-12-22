use crate::{Buffer, syntax::Syntax};
use ropey::Rope;
use std::path::Path;

pub fn file_key(path: &Path) -> String {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    match name.as_str() {
        ".zshrc" | ".zprofile" | ".bashrc" | ".bash_profile" | ".profile" => "sh".into(),
        "makefile" | "gnumakefile" => "make".into(),
        ".gitignore" => "gitignore".into(),
        "dockerfile" => "dockerfile".into(),
        _ if name.starts_with("dockerfile.") => "dockerfile".into(),
        _ => path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase(),
    }
}

pub fn detect<'a>(key: &'a str, source: &Rope) -> &'a str {
    match key {
        "rust" => "rs",
        "cts" | "mts" | "typescript" => "ts",
        "javascript" | "mjs" | "cjs" => "js",
        "markdown" => "md",
        "python" => "py",
        "htm" => "html",
        "ruby" => "rb",
        "bash" | "zsh" | "zshrc" => "sh",
        "makefile" | "mk" => "make",
        "rs" | "ts" | "tsx" | "js" | "jsx" | "json" | "jsonc" | "md" | "py" | "sh" | "css"
        | "html" | "go" | "c" | "h" | "java" | "rb" | "php" | "yaml" | "yml" | "toml" | "lua"
        | "zig" | "xml" | "make" | "diff" | "patch" | "scss" | "dockerfile" | "gitignore" => key,
        _ if source.get_char(0) == Some('#') && source.get_char(1) == Some('!') => {
            let head = source.slice(2..source.len_chars().min(256)).to_string();
            let cmd = head
                .lines()
                .next()
                .unwrap_or_default()
                .split_whitespace()
                .find(|w| !w.ends_with("env") && !w.starts_with('-'))
                .unwrap_or_default()
                .rsplit('/')
                .next();
            match cmd {
                Some("node" | "deno") => "js",
                Some("bash" | "sh" | "zsh") => "sh",
                Some("ruby") => "rb",
                Some("lua") => "lua",
                Some("php") => "php",
                Some(x) if x.starts_with("python") => "py",
                _ => key,
            }
        }
        _ => key,
    }
}

pub fn type_text(b: &mut Buffer, key: &str, syntax: Option<&Syntax>, s: &str) {
    if s.len() != 1 || !r#"{}[]()<>"'`"#.contains(s) {
        return b.type_text(s);
    }
    let lang = detect(key, b.text());
    let pairs = match lang {
        "rs" => "{}[]()\"",
        "md" => "{}[]()<>",
        "json" | "jsonc" => "{}[]\"",
        "xml" => "<>\"'",
        "ts" | "tsx" | "js" | "jsx" | "go" | "sh" => "{}[]()\"'`",
        "py" | "css" | "scss" | "html" | "lua" | "java" | "php" | "rb" | "yaml" | "yml"
        | "dockerfile" | "c" | "h" | "cpp" => "{}[]()\"'",
        _ if b.state.selections.iter().all(|r| !r.is_empty()) => "{}[]()<>\"'`",
        _ => "{}[]()",
    };
    if !pairs.contains(s) {
        return b.type_text(s);
    }
    if matches!(s, "\"" | "'" | "`")
        && b.state.selections.iter().any(|r| {
            let pos = r.end;
            if !r.is_empty() || b.text().get_char(pos).is_some_and(|c| s.starts_with(c)) {
                return false;
            }
            let triple =
                lang == "py" && pos >= 2 && (pos - 2..pos).all(|i| s.starts_with(b.text().char(i)));
            triple || syntax.is_some_and(|tree| tree.in_literal(b.text().char_to_byte(pos)))
        })
    {
        return b.type_text(s);
    }
    b.type_code(s);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_languages() {
        for (file, want) in [
            (".zshrc", "sh"),
            (".zprofile", "sh"),
            (".bashrc", "sh"),
            (".bash_profile", "sh"),
            (".profile", "sh"),
            ("Dockerfile", "dockerfile"),
            ("Dockerfile.dev", "dockerfile"),
            ("Makefile", "make"),
            ("GNUmakefile", "make"),
            (".gitignore", "gitignore"),
            ("script", "py"),
        ] {
            let key = file_key(Path::new(file));
            assert_eq!(
                detect(&key, &Rope::from_str("#!/usr/bin/env python3\n")),
                want,
                "{file}"
            );
        }
    }
    #[test]
    fn quote_context() {
        for (key, initial, typed, want) in [
            ("rs", "&", "'a str", "&'a str"),
            ("md", "a ", "'", "a '"),
            ("txt", "", "'", "'"),
            ("py", "", "\"\"\"", "\"\"\""),
            ("py", "# ", "\"", "# \""),
            ("rs", "\"a \"", "'", "\"a '\""),
            ("js", "\"a \"", "'", "\"a '\""),
            ("py", "", "'", "''"),
        ] {
            let mut b = Buffer::new(initial);
            let pos = initial.trim_end_matches('"').len();
            b.select_one(pos..pos);
            let tree = crate::syntax::parse(key, b.text().clone(), None);
            for c in typed.chars() {
                type_text(&mut b, key, tree.as_ref(), &c.to_string());
            }
            assert_eq!(b.text().to_string(), want, "{key}");
        }
    }
}
