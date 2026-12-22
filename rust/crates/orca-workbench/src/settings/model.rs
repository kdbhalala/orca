//! Stored settings as the page and the app see them: validated, with TypeScript's defaults.

use serde_json::{Map, Value, json};

use super::schema::{Kind, Row, find};

const MAX_TEXT: usize = 128;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Values(pub Map<String, Value>);

impl Values {
    fn raw(&self, key: &str) -> Option<&Value> {
        match key.split_once('.') {
            Some((object, field)) => self.0.get(object)?.get(field),
            None => self.0.get(key),
        }
    }

    /// The stored value if it is one the TypeScript app accepts, else its default.
    fn value(&self, row: &Row) -> Value {
        if row.key == "computerAwakeMode" {
            return json!(self.awake_mode());
        }
        self.raw(row.key)
            .and_then(|v| accept(row.kind, v))
            .unwrap_or_else(|| default_of(row.kind))
    }

    #[must_use]
    pub fn flag(&self, key: &str) -> bool {
        find(key).is_some_and(|row| self.value(row).as_bool().unwrap_or_default())
    }

    #[must_use]
    pub fn number(&self, key: &str) -> f64 {
        find(key).map_or(0.0, |row| self.value(row).as_f64().unwrap_or_default())
    }

    #[must_use]
    pub fn text(&self, key: &str) -> String {
        find(key)
            .and_then(|row| self.value(row).as_str().map(str::to_owned))
            .unwrap_or_default()
    }

    /// `normalizeComputerAwakeMode`: older builds only write the boolean, so it wins a disagreement.
    fn awake_mode(&self) -> &'static str {
        let legacy = self
            .raw("keepComputerAwakeWhileAgentsRun")
            .and_then(Value::as_bool);
        let explicit = match self.raw("computerAwakeMode").and_then(Value::as_str) {
            Some("on") => Some("on"),
            Some("auto") => Some("auto"),
            Some("off") => Some("off"),
            _ => None,
        };
        match (explicit, legacy) {
            (None, Some(true)) => "auto",
            (None, _) => "off",
            (Some(mode), Some(on)) if on != (mode != "off") => {
                if on {
                    "auto"
                } else {
                    "off"
                }
            }
            (Some(mode), _) => mode,
        }
    }

    /// The `key = value` writes one row change means, applied to `self`.
    pub fn set(&mut self, row: &Row, value: &Value) -> Vec<(String, Value)> {
        let Some(value) = accept(row.kind, value) else {
            return Vec::new();
        };
        let mut writes = vec![(row.key.to_owned(), value.clone())];
        if row.key == "computerAwakeMode" {
            writes.push((
                "keepComputerAwakeWhileAgentsRun".to_owned(),
                json!(value != "off"),
            ));
        }
        apply(&mut self.0, &writes);
        writes
    }
}

/// Merges writes into a settings object; `a.b` keeps the other fields of `a`.
pub fn apply(settings: &mut Map<String, Value>, writes: &[(String, Value)]) {
    for (key, value) in writes {
        match key.split_once('.') {
            Some((object, field)) => {
                let slot = settings.entry(object).or_insert_with(|| json!({}));
                if !slot.is_object() {
                    *slot = json!({});
                }
                if let Some(slot) = slot.as_object_mut() {
                    slot.insert(field.to_owned(), value.clone());
                }
            }
            None => {
                settings.insert(key.clone(), value.clone());
            }
        }
    }
}

fn accept(kind: Kind, value: &Value) -> Option<Value> {
    match kind {
        Kind::Toggle { .. } => value.as_bool().map(Value::from),
        Kind::Select { options, .. } => {
            let wanted = value.as_str()?;
            options
                .iter()
                .any(|(v, _)| *v == wanted)
                .then(|| value.clone())
        }
        Kind::Number { min, max, .. } => {
            let n = value.as_f64().filter(|n| n.is_finite())?.clamp(min, max);
            // Whole numbers stay integers in the database, as JavaScript writes them.
            Some(if n.fract() == 0.0 {
                Value::from(n as i64)
            } else {
                Value::from((n * 100.0).round() / 100.0)
            })
        }
        Kind::Font { .. } => {
            let name = value.as_str()?.trim();
            (!name.is_empty() && name.len() <= MAX_TEXT && !name.chars().any(char::is_control))
                .then(|| Value::from(name))
        }
    }
}

#[must_use]
pub fn default_of(kind: Kind) -> Value {
    match kind {
        Kind::Toggle { default, .. } => json!(default),
        Kind::Select { default, .. } | Kind::Font { default } => json!(default),
        Kind::Number { default, .. } => accept(kind, &json!(default)).unwrap_or(Value::Null),
    }
}
