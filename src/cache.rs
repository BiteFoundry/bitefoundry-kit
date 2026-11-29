//! Bounded FIFO memory cache for decoded [`RenderedTerminalImage`] entries.

use std::collections::{HashMap, VecDeque};

use crate::protocol::{DEFAULT_MAX_IMAGE_CACHE_ENTRIES, MAX_IMAGE_CACHE_BYTES};
use crate::render::RenderedTerminalImage;

/// Memory-bounded cache of rendered terminal images enforcing both a byte budget and an entry cap.
#[derive(Debug, Clone)]
pub struct DecodedImageCache {
    entries: HashMap<String, RenderedTerminalImage>,
    order: VecDeque<String>,
    total_bytes: usize,
    max_bytes: usize,
    max_entries: usize,
}

impl Default for DecodedImageCache {
    fn default() -> Self {
        Self::new()
    }
}

impl DecodedImageCache {
    /// Creates a decoded image cache with the default 8 MiB memory budget ([`MAX_IMAGE_CACHE_BYTES`])
    /// and 64-entry cap ([`DEFAULT_MAX_IMAGE_CACHE_ENTRIES`]).
    pub fn new() -> Self {
        Self::with_limits(MAX_IMAGE_CACHE_BYTES, DEFAULT_MAX_IMAGE_CACHE_ENTRIES)
    }

    /// Creates a decoded image cache with explicit byte and entry limits.
    pub fn with_limits(max_bytes: usize, max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            total_bytes: 0,
            max_bytes: max_bytes.max(64),
            max_entries: max_entries.max(1),
        }
    }

    fn entry_bytes(img: &RenderedTerminalImage) -> usize {
        img.approx_heap_bytes().max(64)
    }

    /// Inserts or replaces an entry, evicting oldest entries until within byte and entry budgets.
    /// Returns the list of evicted cache keys.
    pub fn insert(&mut self, key: String, rendered: RenderedTerminalImage) -> Vec<String> {
        let mut evicted_keys = Vec::new();
        if let Some(prev) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(Self::entry_bytes(&prev));
            self.order.retain(|k| k != &key);
        }

        let entry_bytes = Self::entry_bytes(&rendered);
        self.entries.insert(key.clone(), rendered);
        self.order.push_back(key);
        self.total_bytes = self.total_bytes.saturating_add(entry_bytes);

        while self.order.len() > self.max_entries {
            let Some(evicted) = self.order.pop_front() else {
                break;
            };
            if let Some(removed) = self.entries.remove(&evicted) {
                self.total_bytes = self.total_bytes.saturating_sub(Self::entry_bytes(&removed));
                evicted_keys.push(evicted);
            }
        }

        while self.total_bytes > self.max_bytes && self.order.len() > 1 {
            let Some(evicted) = self.order.pop_front() else {
                break;
            };
            if let Some(removed) = self.entries.remove(&evicted) {
                self.total_bytes = self.total_bytes.saturating_sub(Self::entry_bytes(&removed));
                evicted_keys.push(evicted);
            }
        }

        evicted_keys
    }

    pub fn get(&self, key: &str) -> Option<&RenderedTerminalImage> {
        self.entries.get(key)
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    pub fn remove(&mut self, key: &str) -> Option<RenderedTerminalImage> {
        let removed = self.entries.remove(key)?;
        self.total_bytes = self.total_bytes.saturating_sub(Self::entry_bytes(&removed));
        self.order.retain(|k| k != key);
        Some(removed)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.total_bytes = 0;
    }
}
