//! What orcad confirmed, kept apart from changes it has not answered yet.

use std::collections::VecDeque;

use serde_json::{Map, Value};

use super::model::{Values, apply};

type Writes = Vec<(String, Value)>;

#[derive(Default)]
pub struct State {
    confirmed: Map<String, Value>,
    /// Sent to orcad, oldest first; each is answered exactly once.
    in_flight: VecDeque<Writes>,
    /// Still debounced.
    pending: Writes,
}

impl State {
    #[must_use]
    pub fn new(confirmed: Map<String, Value>) -> Self {
        Self {
            confirmed,
            ..Self::default()
        }
    }

    /// Confirmed values with every unanswered change on top.
    #[must_use]
    pub fn values(&self) -> Values {
        let mut values = self.confirmed.clone();
        for writes in self.in_flight.iter().chain([&self.pending]) {
            apply(&mut values, writes);
        }
        Values(values)
    }

    pub fn edit(&mut self, writes: Writes) {
        for (key, value) in writes {
            self.pending.retain(|(k, _)| *k != key);
            self.pending.push((key, value));
        }
    }

    /// The debounced changes, now waiting for orcad's answer.
    pub fn send(&mut self) -> Option<Writes> {
        if self.pending.is_empty() {
            return None;
        }
        let writes = std::mem::take(&mut self.pending);
        self.in_flight.push_back(writes.clone());
        Some(writes)
    }

    /// The oldest write was saved; `stored` is what orcad holds now.
    pub fn saved(&mut self, stored: Map<String, Value>) {
        self.in_flight.pop_front();
        self.confirmed = stored;
    }

    /// The oldest write failed; later ones stay.
    pub fn failed(&mut self) {
        self.in_flight.pop_front();
    }

    pub fn loaded(&mut self, stored: Map<String, Value>) {
        self.confirmed = stored;
    }

    /// Nothing unanswered will ever be saved.
    pub fn abandon(&mut self) {
        self.in_flight.clear();
        self.pending.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write(state: &mut State, key: &str, value: Value) {
        state.edit(vec![(key.into(), value)]);
    }

    #[test]
    fn only_confirmed_and_unanswered_values_survive_a_failure() {
        let stored = json!({"theme":"system","terminalFontSize":14});
        let mut state = State::new(stored.as_object().cloned().unwrap_or_default());
        write(&mut state, "theme", json!("dark"));
        state.send();
        write(&mut state, "terminalFontSize", json!(16));
        state.send();
        write(&mut state, "terminalCursorStyle", json!("bar"));

        state.failed();
        let values = state.values().0;
        assert_eq!(values["theme"], "system");
        assert_eq!(values["terminalFontSize"], 16);
        assert_eq!(values["terminalCursorStyle"], "bar");

        state.abandon();
        assert_eq!(Value::Object(state.values().0), stored);
    }
}
