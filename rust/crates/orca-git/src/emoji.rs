//! Shares the catalog and alias preferences of src/shared/text/emoji-shortcode-catalog.ts.
use serde_json::Value;
use std::{borrow::Cow, sync::LazyLock};
use unicode_segmentation::UnicodeSegmentation;

static CATALOG: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../../src/shared/text/emojibase-en-shortcodes.json"
    ))
    .unwrap_or_default()
});

fn lookup(cluster: &str) -> Option<&'static str> {
    let key = cluster
        .chars()
        .filter(|c| !matches!(*c, '\u{fe0f}' | '\u{1f3fb}'..='\u{1f3ff}'))
        .map(|c| format!("{:04X}", c as u32))
        .collect::<Vec<_>>()
        .join("-");
    let entry = CATALOG.get(key)?;
    if let Some(alias) = entry.as_str() {
        return Some(alias);
    }
    entry
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .min_by_key(|s| {
            if !s.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
                3
            } else if s.len() < 3 {
                2
            } else if s.starts_with("flag_") {
                1
            } else {
                0
            }
        })
}

pub fn expand(input: &str) -> Cow<'_, str> {
    if input.is_ascii() {
        return Cow::Borrowed(input);
    }
    let mut out = String::new();
    for cluster in input.graphemes(true) {
        if !cluster.is_ascii()
            && let Some(alias) = lookup(cluster)
        {
            out.push(' ');
            out.push_str(&alias.replace('_', "-"));
            out.push(' ');
        } else {
            out.push_str(cluster)
        }
    }
    Cow::Owned(out)
}
