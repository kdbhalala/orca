//! Drift guard verifying generated tables match `main.css`, `docs/STYLEGUIDE.md`, and `locales/*.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use orca_theme::{
    CSS_DARK_TOKENS, CSS_LIGHT_TOKENS, CSS_ROOT_TOKENS, CSS_THEME_INLINE_TOKENS, CSS_THEME_TOKENS,
    CssTokenEntry, DEFAULT_LOCALE_DIR_REL, EN_KEY_COUNT, EN_KEYS_SHA256, I18nCatalog, LOCALES,
    Locale, STYLEGUIDE, sha256_sorted_keys,
};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .expect("repo root must exist")
}

fn strip_css_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out
}

fn normalize_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn parse_css_props(body: &str, target: &mut BTreeMap<String, String>) {
    for decl in body.split(';') {
        let Some((lhs, rhs)) = decl.split_once(':') else {
            continue;
        };
        let name = lhs.trim();
        if !name.starts_with("--") {
            continue;
        }
        let valid_name = name[2..]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !valid_name {
            continue;
        }
        target.insert(name.to_owned(), normalize_ws(rhs));
    }
}

struct ParsedCss {
    theme: BTreeMap<String, String>,
    theme_inline: BTreeMap<String, String>,
    root: BTreeMap<String, String>,
    light: BTreeMap<String, String>,
    dark: BTreeMap<String, String>,
}

fn parse_main_css(text: &str) -> ParsedCss {
    let clean = strip_css_comments(text);
    let mut parsed = ParsedCss {
        theme: BTreeMap::new(),
        theme_inline: BTreeMap::new(),
        root: BTreeMap::new(),
        light: BTreeMap::new(),
        dark: BTreeMap::new(),
    };
    let bytes = clean.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            let mut j = i;
            while j > 0 && bytes[j - 1] != b'}' && bytes[j - 1] != b';' {
                j -= 1;
            }
            let sel = normalize_ws(&clean[j..i]);
            let mut depth = 1usize;
            let mut k = i + 1;
            while k < bytes.len() && depth > 0 {
                if bytes[k] == b'{' {
                    depth += 1;
                } else if bytes[k] == b'}' {
                    depth -= 1;
                }
                k += 1;
            }
            let body = &clean[i + 1..k - 1];
            if sel == "@theme" {
                parse_css_props(body, &mut parsed.theme);
            } else if sel == "@theme inline" {
                parse_css_props(body, &mut parsed.theme_inline);
            } else {
                let items: Vec<&str> = sel.split(',').map(str::trim).collect();
                if items.contains(&":root") {
                    parse_css_props(body, &mut parsed.root);
                }
                if items.contains(&".light") {
                    parse_css_props(body, &mut parsed.light);
                }
                if items.contains(&".dark") {
                    parse_css_props(body, &mut parsed.dark);
                }
            }
            i = k;
        } else {
            i += 1;
        }
    }
    parsed
}

fn assert_token_map_eq(scope: &str, expected: &BTreeMap<String, String>, actual: &[CssTokenEntry]) {
    let actual_map: BTreeMap<String, String> = actual
        .iter()
        .map(|e| (e.name.to_owned(), e.value.to_owned()))
        .collect();
    let mut diffs = Vec::new();
    for (k, v) in expected {
        match actual_map.get(k) {
            None => diffs.push(format!("  missing {k}")),
            Some(av) if av != v => diffs.push(format!("  changed {k}: gen={av:?} src={v:?}")),
            Some(_) => {}
        }
    }
    for k in actual_map.keys() {
        if !expected.contains_key(k) {
            diffs.push(format!("  extra {k}"));
        }
    }
    assert!(
        diffs.is_empty(),
        "CSS token drift detected in {scope} (re-run rust/crates/orca-theme/scripts/generate.py):\n{}",
        diffs.join("\n")
    );
}

#[test]
fn source_tokens_and_catalog_keys_match_generated() {
    let root = repo_root();

    // 1. Verify every CSS token in main.css matches generated tables verbatim.
    let css = fs::read_to_string(root.join("src/renderer/src/assets/main.css"))
        .expect("read src/renderer/src/assets/main.css");
    let parsed = parse_main_css(&css);
    assert_token_map_eq("@theme", &parsed.theme, CSS_THEME_TOKENS);
    assert_token_map_eq(
        "@theme inline",
        &parsed.theme_inline,
        CSS_THEME_INLINE_TOKENS,
    );
    assert_token_map_eq(":root", &parsed.root, CSS_ROOT_TOKENS);
    assert_token_map_eq(".light", &parsed.light, CSS_LIGHT_TOKENS);
    assert_token_map_eq(".dark", &parsed.dark, CSS_DARK_TOKENS);

    // 2. Verify every locale file under src/renderer/src/i18n/locales/ matches generated metadata.
    let locales_dir = root.join(DEFAULT_LOCALE_DIR_REL);
    let en = I18nCatalog::load_from_dir(&locales_dir, Locale::En).expect("load en.json");
    let en_keys = en.keys_sorted();
    assert_eq!(
        en_keys.len(),
        EN_KEY_COUNT,
        "en.json key count drifted (re-run scripts/generate.py)"
    );
    assert_eq!(
        sha256_sorted_keys(&en_keys),
        EN_KEYS_SHA256,
        "en.json key set drifted (re-run scripts/generate.py)"
    );
    let en_set: BTreeSet<&str> = en_keys.iter().copied().collect();

    for info in LOCALES {
        let catalog = I18nCatalog::load_from_dir(&locales_dir, info.locale)
            .unwrap_or_else(|e| panic!("load {}: {e}", info.file_name));
        let keys = catalog.keys_sorted();
        let key_set: BTreeSet<&str> = keys.iter().copied().collect();
        let missing = en_set.difference(&key_set).count();
        let extra = key_set.difference(&en_set).count();
        let digest = sha256_sorted_keys(&keys);

        assert_eq!(
            keys.len(),
            info.key_count,
            "locale {} key count drifted",
            info.code
        );
        assert_eq!(
            missing, info.missing_from_en,
            "locale {} missing_from_en count drifted",
            info.code
        );
        assert_eq!(
            extra, info.extra_from_en,
            "locale {} extra_from_en count drifted",
            info.code
        );
        assert_eq!(
            digest, info.keys_sha256,
            "locale {} key set SHA-256 drifted (re-run scripts/generate.py)",
            info.code
        );
    }

    // 3. Verify no extra .json locale files appeared unindexed.
    let on_disk_files: BTreeSet<String> = fs::read_dir(&locales_dir)
        .expect("read locales dir")
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.ends_with(".json").then_some(name)
        })
        .collect();
    let indexed_files: BTreeSet<String> = LOCALES.iter().map(|i| i.file_name.to_owned()).collect();
    assert_eq!(
        on_disk_files, indexed_files,
        "locale JSON file set drifted (re-run scripts/generate.py)"
    );

    // 4. Verify STYLEGUIDE.md rules remain consistent with generated constants.
    let styleguide_md =
        fs::read_to_string(root.join("docs/STYLEGUIDE.md")).expect("read docs/STYLEGUIDE.md");
    assert!(
        styleguide_md.contains(&format!("Sans is `{}`", STYLEGUIDE.sans_font_family)),
        "STYLEGUIDE sans font drifted"
    );
    assert!(
        styleguide_md.contains("Three elevation levels, no fourth")
            && STYLEGUIDE.elevation_levels == 3,
        "STYLEGUIDE elevation levels drifted"
    );
    assert!(
        styleguide_md.contains(&format!(
            "at most {}px",
            STYLEGUIDE.settings_content_max_width_px as u32
        )),
        "STYLEGUIDE settings max width drifted"
    );
    assert!(
        styleguide_md.contains(&format!(
            "({}px minimum)",
            STYLEGUIDE.settings_row_min_height_px as u32
        )),
        "STYLEGUIDE settings row min height drifted"
    );
    assert!(
        styleguide_md.contains(&format!(
            "selects are {}px",
            STYLEGUIDE.settings_select_height_px as u32
        )),
        "STYLEGUIDE settings select height drifted"
    );
}
