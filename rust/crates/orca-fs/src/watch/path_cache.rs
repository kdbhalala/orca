//! Bounded FIFO path observation cache ported from `native/orca-sidecar/src/macos_path_cache.rs`.

use std::collections::{HashMap, VecDeque};

/// Bounded FIFO observations of watched paths; updating a path keeps its FIFO position.
/// Per-entry monotonic generations prevent stale FIFO entries from evicting newer incarnations.
pub(crate) struct PathCache<T> {
    map: HashMap<String, (u64, T)>,
    order: VecDeque<(String, u64)>,
    next_gen: u64,
    cap: usize,
}

impl<T> PathCache<T> {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            next_gen: 1,
            cap: cap.max(1),
        }
    }

    /// Returns the previous value; allocates only when `path` is new.
    pub(crate) fn insert(&mut self, path: &str, value: T) -> Option<T> {
        if let Some((_, existing)) = self.map.get_mut(path) {
            return Some(std::mem::replace(existing, value));
        }
        while self.map.len() >= self.cap {
            let Some((oldest, gen_id)) = self.order.pop_front() else {
                break;
            };
            if self.map.get(&oldest).map(|(g, _)| *g) == Some(gen_id) {
                self.map.remove(&oldest);
            }
        }
        let gen_id = self.next_gen;
        self.next_gen = self.next_gen.wrapping_add(1).max(1);
        self.order.push_back((path.to_owned(), gen_id));
        self.map.insert(path.to_owned(), (gen_id, value));
        None
    }

    pub(crate) fn remove_subtree(&mut self, path: &str) {
        self.map.remove(path);
        let prefix_slash = format!("{path}/");
        self.map.retain(|k, _| !k.starts_with(&prefix_slash));
        self.compact_order();
    }

    fn compact_order(&mut self) {
        if self.order.len() > self.cap.saturating_mul(2) {
            self.order
                .retain(|(p, g)| self.map.get(p).map(|(gen_id, _)| *gen_id) == Some(*g));
        }
    }

    pub(crate) fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }
}
