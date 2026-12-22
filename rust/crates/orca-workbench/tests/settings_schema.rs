//! The page must agree with the TypeScript app: same keys, same defaults, same catalog text.
//! The fixture is copied from `src/shared/settings` and `notification-settings-defaults.ts`.

use orca_workbench::settings::model::default_of;
use orca_workbench::settings::schema::{Kind, SECTIONS, Text, rows};
use serde_json::{Map, Value};

#[test]
fn keys_and_defaults_match_typescript() {
    let expected: Map<String, Value> =
        serde_json::from_str(include_str!("fixtures/settings-defaults.json")).unwrap();
    let actual: Map<String, Value> = rows()
        // The terminal font default differs per platform.
        .filter(|row| row.key != "terminalFontFamily")
        .map(|row| (row.key.to_owned(), default_of(row.kind)))
        .collect();
    assert_eq!(actual, expected);
}

#[test]
fn text_matches_the_english_catalog() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../src/renderer/src/i18n/locales/en.json"
    );
    let catalog: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let options = rows().flat_map(|row| match row.kind {
        Kind::Select { options, .. } => options.iter().map(|(_, text)| *text).collect(),
        _ => Vec::new(),
    });
    let titles = SECTIONS
        .iter()
        .flat_map(|s| std::iter::once(s.title).chain(s.groups.iter().filter_map(|g| g.title)));
    let texts: Vec<Text> = rows()
        .flat_map(|row| std::iter::once(row.label).chain(row.help))
        .chain(options)
        .chain(titles)
        .collect();
    for (id, english) in texts {
        let stored = id.split('.').try_fold(&catalog, |node, key| node.get(key));
        assert_eq!(stored.and_then(Value::as_str), Some(english), "{id}");
    }
}
