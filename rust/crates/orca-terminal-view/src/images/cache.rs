//! Bounded LRU GPU texture cache with idle freeing and deferred `window.drop_image` queue.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::RenderImage;

use super::DecodedImage;

/// Default GPU texture memory cap per terminal (32 MiB).
pub const DEFAULT_MAX_CACHE_BYTES: usize = 32 * 1024 * 1024;
/// Default idle duration before unused inline image textures are released.
pub const DEFAULT_MAX_IDLE: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImageCacheStats {
    pub entries: usize,
    pub total_bytes: usize,
    pub max_bytes: usize,
    pub evictions: u64,
    pub idle_freed: u64,
}

struct CacheEntry {
    image: Arc<RenderImage>,
    bytes: usize,
    width: u32,
    height: u32,
    last_used: Instant,
}

/// LRU cache mapping logical image IDs to GPUI `RenderImage` textures.
pub struct ImageTextureCache {
    max_bytes: usize,
    max_idle: Duration,
    total_bytes: usize,
    entries: HashMap<u64, CacheEntry>,
    /// Front = least recently used, back = most recently used.
    lru: VecDeque<u64>,
    /// Textures evicted from cache awaiting `window.drop_image`.
    pending_drops: Vec<Arc<RenderImage>>,
    next_id: u64,
    evictions: u64,
    idle_freed: u64,
}

impl Default for ImageTextureCache {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_CACHE_BYTES, DEFAULT_MAX_IDLE)
    }
}

impl ImageTextureCache {
    #[must_use]
    pub fn new(max_bytes: usize, max_idle: Duration) -> Self {
        Self {
            max_bytes,
            max_idle,
            total_bytes: 0,
            entries: HashMap::new(),
            lru: VecDeque::new(),
            pending_drops: Vec::new(),
            next_id: 1,
            evictions: 0,
            idle_freed: 0,
        }
    }

    #[must_use]
    pub const fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    #[must_use]
    pub fn stats(&self) -> ImageCacheStats {
        ImageCacheStats {
            entries: self.entries.len(),
            total_bytes: self.total_bytes,
            max_bytes: self.max_bytes,
            evictions: self.evictions,
            idle_freed: self.idle_freed,
        }
    }

    /// Inserts `decoded` under `requested_id` (or allocates a fresh unique id if `None`).
    /// Evicts least-recently-used entries until `total_bytes <= max_bytes`.
    pub fn insert(&mut self, requested_id: Option<u64>, decoded: DecodedImage) -> Option<u64> {
        let bytes = decoded.byte_len();
        if bytes > self.max_bytes {
            return None;
        }
        let width = decoded.width;
        let height = decoded.height;
        let render_image = decoded.into_render_image()?;
        let id = requested_id.unwrap_or_else(|| self.alloc_id());
        if id >= self.next_id {
            self.next_id = id.saturating_add(1);
        }

        if let Some(prev) = self.entries.remove(&id) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.bytes);
            self.pending_drops.push(prev.image);
            self.remove_from_lru(id);
        }

        while self.total_bytes.saturating_add(bytes) > self.max_bytes {
            if !self.evict_one_lru() {
                break;
            }
        }

        let now = Instant::now();
        self.entries.insert(
            id,
            CacheEntry {
                image: render_image,
                bytes,
                width,
                height,
                last_used: now,
            },
        );
        self.lru.push_back(id);
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        Some(id)
    }

    /// Fetch image texture by id and promote it to most-recently-used.
    pub fn get_touch(&mut self, id: u64, now: Instant) -> Option<(Arc<RenderImage>, u32, u32)> {
        let entry = self.entries.get_mut(&id)?;
        entry.last_used = now;
        let result = (Arc::clone(&entry.image), entry.width, entry.height);
        self.remove_from_lru(id);
        self.lru.push_back(id);
        Some(result)
    }

    pub fn remove(&mut self, id: u64) -> bool {
        let Some(entry) = self.entries.remove(&id) else {
            return false;
        };
        self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
        self.pending_drops.push(entry.image);
        self.remove_from_lru(id);
        true
    }

    pub fn clear(&mut self) {
        for (_, entry) in self.entries.drain() {
            self.pending_drops.push(entry.image);
        }
        self.lru.clear();
        self.total_bytes = 0;
    }

    /// Evict entries unused for at least `self.max_idle` as of `now`.
    pub fn evict_idle(&mut self, now: Instant) -> usize {
        let mut stale = Vec::new();
        for (&id, entry) in &self.entries {
            if now.saturating_duration_since(entry.last_used) >= self.max_idle {
                stale.push(id);
            }
        }
        let count = stale.len();
        for id in stale {
            if let Some(entry) = self.entries.remove(&id) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
                self.pending_drops.push(entry.image);
                self.remove_from_lru(id);
                self.idle_freed += 1;
            }
        }
        count
    }

    /// Drain textures awaiting `window.drop_image` in the paint phase.
    pub fn take_pending_drops(&mut self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut self.pending_drops)
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    fn evict_one_lru(&mut self) -> bool {
        while let Some(id) = self.lru.pop_front() {
            if let Some(entry) = self.entries.remove(&id) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
                self.pending_drops.push(entry.image);
                self.evictions += 1;
                return true;
            }
        }
        false
    }

    fn remove_from_lru(&mut self, id: u64) {
        if let Some(pos) = self.lru.iter().position(|&k| k == id) {
            self.lru.remove(pos);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::images::{ImageLimits, ImageProtocol};

    fn solid_img(w: u32, h: u32, fill: u8) -> DecodedImage {
        let pixels = vec![fill; (w * h * 4) as usize];
        DecodedImage::from_rgba(ImageProtocol::Kitty, w, h, pixels, &ImageLimits::default())
            .expect("valid test image")
    }

    #[test]
    fn lru_eviction_and_byte_budget_cap() {
        // Each 10x10 RGBA image = 400 bytes; cap at 900 bytes -> at most 2 images fit.
        let mut cache = ImageTextureCache::new(900, Duration::from_secs(60));
        let id1 = cache.insert(None, solid_img(10, 10, 1)).expect("insert 1");
        let id2 = cache.insert(None, solid_img(10, 10, 2)).expect("insert 2");
        assert_eq!(cache.stats().total_bytes, 800);

        // Touch id1 so id2 becomes LRU.
        assert!(cache.get_touch(id1, Instant::now()).is_some());

        let id3 = cache.insert(None, solid_img(10, 10, 3)).expect("insert 3");
        let stats = cache.stats();
        assert_eq!(stats.entries, 2);
        assert_eq!(stats.total_bytes, 800);
        assert_eq!(stats.evictions, 1);
        assert!(cache.get_touch(id2, Instant::now()).is_none());
        assert!(cache.get_touch(id1, Instant::now()).is_some());
        assert!(cache.get_touch(id3, Instant::now()).is_some());
        assert_eq!(cache.take_pending_drops().len(), 1);

        // Single image exceeding max_bytes is rejected cleanly.
        assert!(cache.insert(None, solid_img(20, 20, 9)).is_none());
    }

    #[test]
    fn idle_freeing_drops_stale_textures() {
        let mut cache = ImageTextureCache::new(4096, Duration::from_secs(5));
        let id1 = cache.insert(None, solid_img(4, 4, 1)).expect("insert 1");
        let base = Instant::now();
        assert!(cache.get_touch(id1, base).is_some());

        let freed = cache.evict_idle(base + Duration::from_secs(4));
        assert_eq!(freed, 0);

        let freed = cache.evict_idle(base + Duration::from_secs(6));
        assert_eq!(freed, 1);
        assert_eq!(cache.stats().entries, 0);
        assert_eq!(cache.stats().total_bytes, 0);
        assert_eq!(cache.stats().idle_freed, 1);
        assert_eq!(cache.take_pending_drops().len(), 1);
    }
}
