//! What a chat view knows: stored items joined by id and revision, and the asks still open.

use serde_json::Value;
use std::collections::HashMap;

/// Images one message may carry, and their bytes before base64.
pub const MAX_IMAGES: usize = orca_rpc::local_client::MAX_IMAGES;
pub const MAX_IMAGE_BYTES: usize = orca_rpc::local_client::MAX_IMAGE_BYTES;

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub id: String,
    pub revision: u64,
    pub sequence: i64,
    pub body: Value,
    /// The tool call that spawned the subagent which wrote this.
    pub parent: Option<String>,
}

impl Item {
    fn parse(v: &Value) -> Option<Self> {
        Some(Self {
            id: v["itemId"].as_str()?.to_owned(),
            revision: v["revision"].as_u64()?,
            sequence: v["sequence"].as_i64()?,
            parent: v["providerParentRef"].as_str().map(str::to_owned),
            body: v["body"].clone(),
        })
    }
    pub fn kind(&self) -> &str {
        self.body["kind"].as_str().unwrap_or_default()
    }
}

#[derive(Default)]
pub struct Transcript {
    /// Oldest first, by creation.
    items: Vec<Item>,
    ids: HashMap<String, i64>,
    /// Cursor of the next older page; `None` when the first item is loaded.
    pub older: Option<String>,
}

impl Transcript {
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    fn position(&self, sequence: i64, id: &str) -> Option<usize> {
        let from = self.items.partition_point(|i| i.sequence < sequence);
        self.items[from..]
            .iter()
            .position(|i| i.id == id)
            .map(|at| from + at)
    }

    /// Adds or replaces. Returns false when nothing changed.
    fn put(&mut self, item: Item) -> bool {
        if let Some(&sequence) = self.ids.get(&item.id) {
            let Some(at) = self.position(sequence, &item.id) else {
                return false;
            };
            if item.revision <= self.items[at].revision {
                return false;
            }
            self.items[at] = item;
            return true;
        }
        let at = self.items.partition_point(|i| i.sequence <= item.sequence);
        self.ids.insert(item.id.clone(), item.sequence);
        self.items.insert(at, item);
        true
    }

    /// A history page: the newest one, or one older than what is loaded.
    pub fn page(&mut self, page: &Value) -> bool {
        let older = page["cursor"].as_str().map(str::to_owned);
        let items: Vec<Item> = page["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Item::parse)
            .collect();
        let oldest = items.first().map(|i| i.sequence);
        // A newest page that starts after all that is loaded left a hole: start from it.
        // `sequence` is the creation order, so a later change never moves an item.
        let hole = self
            .items
            .last()
            .is_some_and(|last| oldest.is_some_and(|o| o > last.sequence));
        if hole {
            self.items.clear();
            self.ids.clear();
        }
        let first = self.items.first().map(|i| i.sequence);
        let mut changed = hole;
        for item in items {
            changed |= self.put(item);
        }
        // A newest page read again after a reconnect must not forget older pages.
        if first.is_none() || oldest.is_some_and(|o| first.is_some_and(|f| o <= f)) {
            changed |= self.older != older;
            self.older = older;
        }
        changed
    }

    /// Items written after the page. One of an older page is left for paging.
    pub fn changes(&mut self, items: &Value) -> bool {
        let mut changed = false;
        for item in items.as_array().into_iter().flatten() {
            let Some(item) = Item::parse(item) else {
                continue;
            };
            let unloaded = self.older.is_some()
                && !self.ids.contains_key(&item.id)
                && self
                    .items
                    .first()
                    .is_some_and(|f| item.sequence < f.sequence);
            if !unloaded {
                changed |= self.put(item);
            }
        }
        changed
    }

    pub fn running_turn(&self) -> bool {
        self.items
            .iter()
            .rev()
            .find(|i| i.kind() == "turn")
            .is_some_and(|i| i.body["state"] == "running")
    }

    pub fn pending_ask(&self) -> bool {
        self.items.iter().rev().any(|i| {
            matches!(i.kind(), "approval" | "question")
                && i.body["resolution"]["state"] == "pending"
        })
    }
}

/// Open asks with their full input, from the live events only.
#[derive(Default)]
pub struct Asks(Vec<(String, Value)>);

impl Asks {
    pub fn replace(&mut self, open: &Value) {
        self.0.clear();
        for ask in open.as_array().into_iter().flatten() {
            self.event(ask);
        }
    }

    pub fn event(&mut self, event: &Value) {
        let Some(key) = event["askKey"].as_str() else {
            if event["type"] == "ended" {
                self.0.clear();
            }
            return;
        };
        match event["type"].as_str() {
            Some("ask") => {
                self.0.retain(|(k, _)| k != key);
                // A truncated record has no input, so it can never be allowed.
                if event["truncated"] != true {
                    self.0.push((key.to_owned(), event["input"].clone()));
                }
            }
            Some("answered" | "notAnswered") => self.0.retain(|(k, _)| k != key),
            _ => {}
        }
    }

    /// The key and full input of the ask that a stored item shows.
    pub fn of(&self, item_id: &str) -> Option<(&str, &Value)> {
        self.0
            .iter()
            .find(|(key, _)| item_id.ends_with(key.as_str()))
            .map(|(k, v)| (k.as_str(), v))
    }
}

/// Whether a key press on a focused ask button answers it. A held key never does.
pub fn answers(key: &str, held: bool, modified: bool) -> bool {
    !held && !modified && matches!(key, "enter" | "space")
}

/// The media type of image bytes that Claude accepts.
pub fn image_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        _ => None,
    }
}

/// Why `bytes` cannot join a message that already holds `count` images of `held` bytes.
pub fn refuse_image(count: usize, held: usize, bytes: &[u8]) -> Option<&'static str> {
    if image_type(bytes).is_none() {
        Some("Only PNG, JPEG, GIF and WebP images can be sent.")
    } else if count >= MAX_IMAGES {
        Some("A message can carry 8 images.")
    } else if held + bytes.len() > MAX_IMAGE_BYTES {
        Some("Images in one message can total 5 MB.")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(id: &str, sequence: i64, revision: u64, text: &str) -> Value {
        json!({"itemId": id, "sequence": sequence, "revision": revision,
            "body": {"kind": "message", "text": text}})
    }

    fn texts(t: &Transcript) -> Vec<&str> {
        t.items()
            .iter()
            .filter_map(|i| i.body["text"].as_str())
            .collect()
    }

    #[test]
    fn pages_and_the_live_stream_join_without_gap_or_double() {
        let mut t = Transcript::default();
        t.page(
            &json!({"items": [item("c", 30, 1, "c"), item("d", 40, 2, "d")],
            "cursor": "30:3"}),
        );
        // A repeat, an old revision, a new one, a new item, and a change of an unloaded item.
        assert!(!t.changes(&json!([item("d", 40, 2, "d")])));
        assert!(!t.changes(&json!([item("d", 40, 1, "old")])));
        assert!(!t.changes(&json!([item("a", 10, 9, "unloaded")])));
        assert!(t.changes(&json!([item("d", 40, 3, "D"), item("e", 50, 1, "e")])));
        assert_eq!(texts(&t), ["c", "D", "e"]);
        t.page(&json!({"items": [item("a", 10, 9, "a"), item("b", 20, 1, "b")]}));
        assert_eq!(texts(&t), ["a", "b", "c", "D", "e"]);
        assert_eq!(t.older, None);
        // The newest page read again after a reconnect keeps what is loaded.
        t.page(&json!({"items": [item("e", 50, 2, "E")], "cursor": "50:5"}));
        assert_eq!(texts(&t), ["a", "b", "c", "D", "E"]);
        assert_eq!(t.older, None);
        // More was written meanwhile than one page holds: the loaded items would leave a hole.
        t.page(&json!({"items": [item("y", 90, 1, "y")], "cursor": "90:9"}));
        assert_eq!(texts(&t), ["y"]);
        assert_eq!(t.older.as_deref(), Some("90:9"));
    }

    #[test]
    fn only_a_fresh_plain_press_answers_an_ask() {
        assert!(answers("enter", false, false) && answers("space", false, false));
        assert!(!answers("enter", true, false));
        assert!(!answers("enter", false, true));
        assert!(!answers("y", false, false));
    }

    #[test]
    fn an_ask_needs_its_full_input() {
        let mut asks = Asks::default();
        asks.replace(&json!([{"type": "ask", "askKey": "k1", "input": {"command": "ls"}}]));
        asks.event(&json!({"type": "ask", "askKey": "k2", "truncated": true}));
        assert!(asks.of("orca:claude-prompt%3As%3Ak1").is_some());
        assert!(asks.of("orca:claude-prompt%3As%3Ak2").is_none());
        asks.event(&json!({"type": "answered", "askKey": "k1"}));
        assert!(asks.of("orca:claude-prompt%3As%3Ak1").is_none());
    }

    #[test]
    fn images_are_typed_and_bounded() {
        let png = [0x89, b'P', b'N', b'G', 0];
        assert_eq!(refuse_image(0, 0, &png), None);
        assert!(refuse_image(0, 0, b"<svg/>").is_some());
        assert!(refuse_image(MAX_IMAGES, 0, &png).is_some());
        assert!(refuse_image(1, MAX_IMAGE_BYTES - 4, &png).is_some());
    }
}
