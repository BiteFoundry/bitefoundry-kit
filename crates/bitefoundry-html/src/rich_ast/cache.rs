//! Bounded O(1) LRU cache for parsed [`RichBlock`] slices.

use std::collections::HashMap;
use std::sync::Arc;

use super::model::RichBlock;

/// Default maximum number of cached parse results.
pub const DEFAULT_CACHE_CAPACITY: usize = 1024;

/// Default upper bound (in bytes) on HTML payloads eligible for caching.
pub const DEFAULT_MAX_HTML_BYTES: usize = 256 * 1024;

/// Composite `(content_hash, options_hash)` cache key.
pub type HtmlCacheKey = (u64, u64);

const LRU_NONE: usize = usize::MAX;

/// Fast single-pass 64-bit word-chunked hasher with splitmix64 finalizer.
#[derive(Debug, Clone, Copy)]
pub struct FastHash64(u64);

impl FastHash64 {
    #[inline]
    pub const fn new(seed: u64) -> Self {
        Self(seed)
    }

    #[inline]
    pub fn mix_word(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    #[inline]
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.mix_word(bytes.len() as u64);
        let (chunks, rem) = bytes.as_chunks::<8>();
        for chunk in chunks {
            self.mix_word(u64::from_le_bytes(*chunk));
        }
        if !rem.is_empty() {
            let mut tail = 0u64;
            for (i, &b) in rem.iter().enumerate() {
                tail |= (b as u64) << (i * 8);
            }
            self.mix_word(tail);
        }
    }

    #[inline]
    pub fn write_str(&mut self, s: &str) {
        self.write_bytes(s.as_bytes());
    }

    #[inline]
    pub fn write_opt_str(&mut self, opt: Option<&str>) {
        match opt {
            Some(s) => {
                self.mix_word(1);
                self.write_bytes(s.as_bytes());
            }
            None => self.mix_word(0),
        }
    }

    #[inline]
    pub const fn finish(self) -> u64 {
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

/// Computes a deterministic `(content_hash, options_hash)` cache key from input content
/// and an app-supplied options/metadata fingerprint.
pub fn compute_cache_key(content: &str, options_fingerprint: u64) -> HtmlCacheKey {
    let mut h1 = FastHash64::new(0x4854_4d4c_9e37_79b9);
    h1.write_bytes(content.as_bytes());
    h1.mix_word(options_fingerprint);

    let mut h2 = FastHash64::new(0xd1b5_4a32_d192_ed03);
    h2.mix_word(content.len() as u64);
    h2.mix_word(options_fingerprint);
    if !content.is_empty() {
        let prefix_len = content.len().min(64);
        h2.write_bytes(&content.as_bytes()[..prefix_len]);
        let suffix_start = content.len().saturating_sub(64);
        h2.write_bytes(&content.as_bytes()[suffix_start..]);
    }

    (h1.finish(), h2.finish())
}

struct LruNode<Ext> {
    key: HtmlCacheKey,
    value: Arc<[RichBlock<Ext>]>,
    prev: usize,
    next: usize,
}

/// Bounded O(1) LRU cache mapping [`HtmlCacheKey`] to `Arc<[RichBlock<Ext>]>`.
pub struct HtmlParseCache<Ext = ()> {
    capacity: usize,
    index: HashMap<HtmlCacheKey, usize>,
    nodes: Vec<LruNode<Ext>>,
    head: usize,
    tail: usize,
}

impl<Ext> Default for HtmlParseCache<Ext> {
    fn default() -> Self {
        Self::new(DEFAULT_CACHE_CAPACITY)
    }
}

impl<Ext> HtmlParseCache<Ext> {
    /// Creates an LRU cache holding at most `capacity` entries (`0` disables caching).
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            index: HashMap::new(),
            nodes: Vec::new(),
            head: LRU_NONE,
            tail: LRU_NONE,
        }
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.index.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    pub fn clear(&mut self) {
        self.index.clear();
        self.nodes.clear();
        self.head = LRU_NONE;
        self.tail = LRU_NONE;
    }

    fn detach(&mut self, idx: usize) {
        let prev = self.nodes[idx].prev;
        let next = self.nodes[idx].next;
        if prev != LRU_NONE {
            self.nodes[prev].next = next;
        } else {
            self.head = next;
        }
        if next != LRU_NONE {
            self.nodes[next].prev = prev;
        } else {
            self.tail = prev;
        }
        self.nodes[idx].prev = LRU_NONE;
        self.nodes[idx].next = LRU_NONE;
    }

    fn attach_front(&mut self, idx: usize) {
        self.nodes[idx].prev = LRU_NONE;
        self.nodes[idx].next = self.head;
        if self.head != LRU_NONE {
            self.nodes[self.head].prev = idx;
        } else {
            self.tail = idx;
        }
        self.head = idx;
    }

    fn promote_to_front(&mut self, idx: usize) {
        if self.head == idx {
            return;
        }
        self.detach(idx);
        self.attach_front(idx);
    }

    /// Looks up `key`, promoting it to MRU on hit.
    pub fn get(&mut self, key: &HtmlCacheKey) -> Option<Arc<[RichBlock<Ext>]>> {
        let &idx = self.index.get(key)?;
        self.promote_to_front(idx);
        Some(Arc::clone(&self.nodes[idx].value))
    }

    /// Inserts or updates `key`, evicting the least-recently-used entry when at capacity.
    pub fn insert(&mut self, key: HtmlCacheKey, value: Arc<[RichBlock<Ext>]>) {
        if self.capacity == 0 {
            return;
        }
        if let Some(&idx) = self.index.get(&key) {
            self.nodes[idx].value = value;
            self.promote_to_front(idx);
            return;
        }
        if self.nodes.len() >= self.capacity {
            let victim = self.tail;
            if victim != LRU_NONE {
                let old_key = self.nodes[victim].key;
                self.index.remove(&old_key);
                self.detach(victim);
                self.nodes[victim].key = key;
                self.nodes[victim].value = value;
                self.attach_front(victim);
                self.index.insert(key, victim);
                return;
            }
        }
        let idx = self.nodes.len();
        self.nodes.push(LruNode {
            key,
            value,
            prev: LRU_NONE,
            next: LRU_NONE,
        });
        self.attach_front(idx);
        self.index.insert(key, idx);
    }

    /// Returns a cached parse result for `key` or computes, caches, and returns it.
    pub fn get_or_insert_with<F>(&mut self, key: HtmlCacheKey, build: F) -> Arc<[RichBlock<Ext>]>
    where
        F: FnOnce() -> Vec<RichBlock<Ext>>,
    {
        if let Some(cached) = self.get(&key) {
            return cached;
        }
        let parsed: Arc<[RichBlock<Ext>]> = Arc::from(build());
        self.insert(key, Arc::clone(&parsed));
        parsed
    }

    /// Looks up or parses `content`, skipping cache storage when `content.len() > max_bytes`.
    pub fn get_or_parse<F>(
        &mut self,
        content: &str,
        options_fingerprint: u64,
        max_bytes: usize,
        parse: F,
    ) -> Arc<[RichBlock<Ext>]>
    where
        F: FnOnce() -> Vec<RichBlock<Ext>>,
    {
        if content.len() > max_bytes {
            return Arc::from(parse());
        }
        let key = compute_cache_key(content, options_fingerprint);
        self.get_or_insert_with(key, parse)
    }
}
