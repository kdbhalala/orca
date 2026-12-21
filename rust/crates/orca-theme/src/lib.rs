//! Plain-data design tokens, light/dark themes, styleguide rules, and i18n catalog lookup.
//!
//! Intentionally free of GPUI dependencies so both headless tools and the future GPUI shell (T73)
//! can share the same generated values sourced from `src/renderer/src/assets/main.css`,
//! `docs/STYLEGUIDE.md`, and `src/renderer/src/i18n/`.

mod color;
mod generated;
mod i18n;
mod sha256;
mod tokens;

use std::path::PathBuf;

use thiserror::Error;

pub use color::{ColorValue, Rgba, parse_css_color};
pub use generated::css_tokens::{
    CSS_DARK_TOKENS, CSS_LIGHT_TOKENS, CSS_ROOT_TOKENS, CSS_THEME_INLINE_TOKENS, CSS_THEME_TOKENS,
};
pub use generated::i18n_manifest::{
    DEFAULT_LOCALE, DEFAULT_LOCALE_DIR_REL, EN_KEY_COUNT, EN_KEYS_SHA256, LOCALES, Locale,
    UI_LANGUAGE_CHOICES,
};
pub use generated::styleguide::STYLEGUIDE;
pub use generated::tokens::{DARK_THEME, FONT_TOKENS, LIGHT_THEME, RADIUS_TOKENS, SPACING_TOKENS};
pub use i18n::{
    I18nCatalog, LanguageDetection, LanguagePreference, LocaleInfo, detect_ui_language,
    match_ui_locale_parts, normalize_locale_tag, resolve_ui_locale, strip_plural_suffix,
};
pub use sha256::{sha256_bytes, sha256_hex, sha256_sorted_keys};
pub use tokens::{
    CssTokenEntry, FontSize, FontTokens, RadiusTokens, Shadow, ShadowLayer, ShadowTokens,
    SpacingTokens, StyleguideRules, ThemeColors, ThemeScheme, ThemeTokens,
};

/// Errors produced when loading or parsing runtime locale catalogs.
#[derive(Debug, Error)]
pub enum ThemeError {
    #[error("failed to read locale catalog at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid JSON in locale catalog '{locale}': {source}")]
    InvalidJson {
        locale: &'static str,
        #[source]
        source: serde_json::Error,
    },
    #[error("locale catalog '{locale}' root value must be a JSON object")]
    ExpectedJsonObject { locale: &'static str },
    #[error("locale catalog key '{key}' has non-string value of type {found}")]
    NonStringValue { key: String, found: &'static str },
}
