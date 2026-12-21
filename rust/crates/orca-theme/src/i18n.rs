use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::ThemeError;
use crate::generated::i18n_manifest::{self, Locale};

/// Metadata generated for each built-in locale from `src/renderer/src/i18n/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocaleInfo {
    pub locale: Locale,
    pub code: &'static str,
    pub native_name: &'static str,
    pub label_key: &'static str,
    pub file_name: &'static str,
    pub key_count: usize,
    pub missing_from_en: usize,
    pub extra_from_en: usize,
    pub keys_sha256: &'static str,
}

/// User-facing language preference (`system` or a specific built-in locale).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LanguagePreference {
    System,
    Locale(Locale),
}

/// Result of detecting a supported UI locale from OS/browser language tags.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanguageDetection {
    pub detected_tag: Option<String>,
    pub supported: bool,
    pub locale: Locale,
}

const PLURAL_SUFFIXES: &[&str] = &["_zero", "_one", "_two", "_few", "_many", "_other"];

/// Normalizes POSIX/BCP-47 locale tags like `zh_TW.UTF-8` or `sr@latin`.
/// Mirrors `normalizeUiLocaleTag` in `src/shared/i18n/ui-locale.ts`.
#[must_use]
pub fn normalize_locale_tag(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return None;
    }
    let (raw_tag, modifier) = match trimmed.split_once('@') {
        Some((t, m)) => (t, Some(m.trim())),
        None => (trimmed, None),
    };
    let without_encoding = raw_tag.split('.').next().unwrap_or(raw_tag);
    let tag = without_encoding.replace('_', "-");
    if tag.eq_ignore_ascii_case("c") || tag.eq_ignore_ascii_case("posix") || tag.is_empty() {
        return None;
    }
    let script_override = modifier.and_then(|m| match m.to_ascii_lowercase().as_str() {
        "hans" => Some("Hans"),
        "hant" => Some("Hant"),
        "latin" => Some("Latn"),
        "cyrillic" => Some("Cyrl"),
        _ => None,
    });
    if let Some(script) = script_override {
        let mut parts = tag.split('-');
        let lang = parts.next()?.to_ascii_lowercase();
        let rest: Vec<&str> = parts
            .filter(|p| p.len() != 4 || !p.chars().all(|c| c.is_ascii_alphabetic()))
            .collect();
        let mut out = format!("{lang}-{script}");
        for part in rest {
            out.push('-');
            out.push_str(part);
        }
        return Some(out);
    }
    Some(tag)
}

/// Maps parsed BCP-47 subtags to a supported built-in locale.
/// Mirrors `matchUiLocaleParts` in `src/shared/i18n/ui-locale.ts`.
#[must_use]
pub fn match_ui_locale_parts(
    language: &str,
    script: Option<&str>,
    region: Option<&str>,
) -> Option<Locale> {
    let base = language.to_ascii_lowercase();
    if base == "zh" {
        if let Some(s) = script {
            return match s.to_ascii_lowercase().as_str() {
                "hans" => Some(Locale::Zh),
                "hant" => Some(Locale::ZhHant),
                _ => None,
            };
        }
        let is_hant = region
            .map(|r| matches!(r.to_ascii_uppercase().as_str(), "TW" | "HK" | "MO"))
            .unwrap_or(false);
        return Some(if is_hant { Locale::ZhHant } else { Locale::Zh });
    }
    Locale::from_code(&base)
}

/// Detects the best supported locale from an ordered list of preferred tags.
#[must_use]
pub fn detect_ui_language(preferences: &[&str]) -> LanguageDetection {
    let detected_tag = preferences.iter().find_map(|p| normalize_locale_tag(p));
    let matched = detected_tag.as_deref().and_then(match_normalized_tag);
    LanguageDetection {
        supported: matched.is_some(),
        locale: matched.unwrap_or(i18n_manifest::DEFAULT_LOCALE),
        detected_tag,
    }
}

/// Resolves a user preference to a concrete built-in locale.
#[must_use]
pub fn resolve_ui_locale(preference: LanguagePreference, system_locale: Option<&str>) -> Locale {
    match preference {
        LanguagePreference::Locale(locale) => locale,
        LanguagePreference::System => system_locale
            .map(|s| detect_ui_language(&[s]).locale)
            .unwrap_or(i18n_manifest::DEFAULT_LOCALE),
    }
}

fn match_normalized_tag(tag: &str) -> Option<Locale> {
    let mut parts = tag.split('-');
    let language = parts.next()?;
    let mut script = None;
    let mut region = None;
    for part in parts {
        if script.is_none() && part.len() == 4 && part.chars().all(|c| c.is_ascii_alphabetic()) {
            script = Some(part);
        } else if region.is_none()
            && ((part.len() == 2 && part.chars().all(|c| c.is_ascii_alphabetic()))
                || (part.len() == 3 && part.chars().all(|c| c.is_ascii_digit())))
        {
            region = Some(part);
        }
    }
    match_ui_locale_parts(language, script, region)
}

/// Runtime translation catalog loaded on demand for the active locale only.
///
/// Mirrors Orca's i18next dot-separated key space and English fallback behavior
/// without embedding all 24 MB of locale files in the binary or heap.
#[derive(Clone, Debug)]
pub struct I18nCatalog {
    locale: Locale,
    entries: HashMap<Box<str>, Box<str>>,
    fallback: Option<Box<I18nCatalog>>,
}

impl I18nCatalog {
    /// Parses a single locale JSON payload into a flattened key/value catalog.
    pub fn from_json_str(locale: Locale, json: &str) -> Result<Self, ThemeError> {
        let value: Value =
            serde_json::from_str(json).map_err(|source| ThemeError::InvalidJson {
                locale: locale.code(),
                source,
            })?;
        let Value::Object(root) = value else {
            return Err(ThemeError::ExpectedJsonObject {
                locale: locale.code(),
            });
        };
        let mut entries = HashMap::new();
        let mut prefix = String::new();
        flatten_object(&root, &mut prefix, &mut entries)?;
        Ok(Self {
            locale,
            entries,
            fallback: None,
        })
    }

    /// Loads one locale JSON file from disk.
    pub fn load_file(locale: Locale, path: &Path) -> Result<Self, ThemeError> {
        let raw = fs::read_to_string(path).map_err(|source| ThemeError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_json_str(locale, &raw)
    }

    /// Loads `<dir>/<locale>.json` without loading any other locale.
    pub fn load_from_dir(dir: &Path, locale: Locale) -> Result<Self, ThemeError> {
        let path = dir.join(locale.info().file_name);
        Self::load_file(locale, &path)
    }

    /// Loads `<dir>/<locale>.json` and, for non-English locales, attaches `en.json` as fallback.
    pub fn load_with_fallback(dir: &Path, locale: Locale) -> Result<Self, ThemeError> {
        let catalog = Self::load_from_dir(dir, locale)?;
        if locale == Locale::En {
            return Ok(catalog);
        }
        let en = Self::load_from_dir(dir, Locale::En)?;
        Ok(catalog.with_fallback(en))
    }

    /// Attaches a fallback catalog consulted when a key is absent from this locale.
    #[must_use]
    pub fn with_fallback(mut self, fallback: Self) -> Self {
        self.fallback = Some(Box::new(fallback));
        self
    }

    #[must_use]
    pub const fn locale(&self) -> Locale {
        self.locale
    }

    #[must_use]
    pub fn key_count(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub const fn has_fallback(&self) -> bool {
        self.fallback.is_some()
    }

    /// Returns all keys present in this locale (excluding fallback-only keys), sorted.
    #[must_use]
    pub fn keys_sorted(&self) -> Vec<&str> {
        let mut keys: Vec<&str> = self.entries.keys().map(Box::as_ref).collect();
        keys.sort_unstable();
        keys
    }

    /// Zero-allocation lookup with fallback chain; returns `None` when missing everywhere.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        if let Some(value) = self.entries.get(key) {
            return Some(value.as_ref());
        }
        self.fallback.as_deref().and_then(|fb| fb.get(key))
    }

    /// Zero-allocation lookup returning the active translation, fallback, or the key itself.
    #[must_use]
    pub fn t<'a>(&'a self, key: &'a str) -> &'a str {
        self.get(key).unwrap_or(key)
    }

    /// Looks up `key` and substitutes i18next `{{name}}` placeholders.
    #[must_use]
    pub fn format(&self, key: &str, args: &[(&str, &str)]) -> String {
        let template = self.t(key);
        interpolate(template, args)
    }

    /// Resolves a plural family key using English `count == 1 -> _one` else `_other` fallback,
    /// mirroring `resolvePluralFamilyKey` / `withEnglishPluralDefault` in `src/shared/i18n/`.
    #[must_use]
    pub fn t_count(&self, key: &str, count: u64, args: &[(&str, &str)]) -> String {
        let base = strip_plural_suffix(key);
        let category = if count == 1 { "one" } else { "other" };
        let preferred = format!("{base}_{category}");
        let fallback_other = format!("{base}_other");
        let template = self
            .entries
            .get(preferred.as_str())
            .map(Box::as_ref)
            .or_else(|| self.entries.get(fallback_other.as_str()).map(Box::as_ref))
            .or_else(|| self.fallback.as_deref().and_then(|fb| fb.get(&preferred)))
            .or_else(|| {
                self.fallback
                    .as_deref()
                    .and_then(|fb| fb.get(&fallback_other))
            })
            .or_else(|| self.get(key))
            .unwrap_or(key);

        let count_str = count.to_string();
        let mut combined = Vec::with_capacity(args.len() + 1);
        combined.push(("count", count_str.as_str()));
        combined.extend_from_slice(args);
        interpolate(template, &combined)
    }
}

/// Strips a trailing i18next plural suffix (`_zero`, `_one`, `_two`, `_few`, `_many`, `_other`).
#[must_use]
pub fn strip_plural_suffix(key: &str) -> &str {
    for suffix in PLURAL_SUFFIXES {
        if let Some(base) = key.strip_suffix(suffix) {
            return base;
        }
    }
    key
}

fn flatten_object(
    obj: &serde_json::Map<String, Value>,
    prefix: &mut String,
    out: &mut HashMap<Box<str>, Box<str>>,
) -> Result<(), ThemeError> {
    let saved_len = prefix.len();
    for (k, v) in obj {
        if saved_len > 0 {
            prefix.push('.');
        }
        prefix.push_str(k);
        match v {
            Value::Object(child) => flatten_object(child, prefix, out)?,
            Value::String(s) => {
                out.insert(Box::from(prefix.as_str()), Box::from(s.as_str()));
            }
            other => {
                return Err(ThemeError::NonStringValue {
                    key: prefix.clone(),
                    found: json_kind(other),
                });
            }
        }
        prefix.truncate(saved_len);
    }
    Ok(())
}

fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn interpolate(template: &str, args: &[(&str, &str)]) -> String {
    if args.is_empty() || !template.contains("{{") {
        return template.to_owned();
    }
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + 2..];
        if let Some(end) = after_open.find("}}") {
            let name = after_open[..end].trim();
            if let Some((_, val)) = args.iter().find(|(k, _)| *k == name) {
                out.push_str(val);
            } else {
                out.push_str("{{");
                out.push_str(&after_open[..end]);
                out.push_str("}}");
            }
            rest = &after_open[end + 2..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_falls_back_and_interpolates() {
        let en = I18nCatalog::from_json_str(
            Locale::En,
            r#"{
                "greeting": "Hello, {{name}}!",
                "onlyEn": "English fallback",
                "items_one": "{{count}} item",
                "items_other": "{{count}} items"
            }"#,
        )
        .expect("valid en json");
        let fr = I18nCatalog::from_json_str(
            Locale::Fr,
            r#"{
                "greeting": "Bonjour, {{name}}!",
                "items_one": "{{count}} élément",
                "items_other": "{{count}} éléments"
            }"#,
        )
        .expect("valid fr json")
        .with_fallback(en);

        assert_eq!(fr.t("onlyEn"), "English fallback");
        assert_eq!(fr.t("missing.key"), "missing.key");
        assert_eq!(fr.format("greeting", &[("name", "Orca")]), "Bonjour, Orca!");
        assert_eq!(fr.t_count("items_other", 1, &[]), "1 élément");
        assert_eq!(fr.t_count("items_one", 3, &[]), "3 éléments");
    }

    #[test]
    fn locale_tag_matching_handles_chinese_scripts_and_regions() {
        assert_eq!(normalize_locale_tag("C.UTF-8"), None);
        assert_eq!(
            normalize_locale_tag("zh_TW.UTF-8"),
            Some("zh-TW".to_owned())
        );
        assert_eq!(detect_ui_language(&["zh_TW.UTF-8"]).locale, Locale::ZhHant);
        assert_eq!(detect_ui_language(&["zh-HK"]).locale, Locale::ZhHant);
        assert_eq!(detect_ui_language(&["zh-Hans-CN"]).locale, Locale::Zh);
        let unsupported = detect_ui_language(&["xx-YY", "de-DE"]);
        assert_eq!(unsupported.locale, Locale::En);
        assert!(!unsupported.supported);
        assert_eq!(unsupported.detected_tag.as_deref(), Some("xx-YY"));
        assert_eq!(detect_ui_language(&["C.UTF-8", "de-DE"]).locale, Locale::De);
        assert_eq!(detect_ui_language(&["xx-YY"]).locale, Locale::En);
        assert_eq!(
            resolve_ui_locale(LanguagePreference::System, Some("ja_JP.UTF-8")),
            Locale::Ja
        );
    }
}
