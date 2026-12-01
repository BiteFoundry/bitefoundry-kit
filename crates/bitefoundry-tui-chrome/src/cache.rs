//! Zero-dependency render caching primitives: collision-resistant [`DualHasher`],
//! frame-pinned [`FrameLruCache`], compact vec-backed [`SmallLru`], and `O(log S)`
//! prefix-sum [`SegmentedLineStream`] for viewport-sliced virtual scrolling.

use std::collections::hash_map::{DefaultHasher, RandomState};
use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::Arc;

const FNV64_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV64_PRIME: u64 = 0x0000_0100_0000_01b3;
const DUAL_DOMAIN_MIX: u64 = 0x9e37_79b9_7f4a_7c15;

/// Minimal zero-dependency 64-bit FNV-1a hasher paired with `DefaultHasher` inside [`DualHasher`].
#[derive(Debug, Clone)]
struct Fnv64Hasher {
    state: u64,
}

impl Fnv64Hasher {
    const fn new(seed: u64) -> Self {
        Self {
            state: FNV64_OFFSET_BASIS ^ seed,
        }
    }
}

impl Hasher for Fnv64Hasher {
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.state ^= u64::from(b);
            self.state = self.state.wrapping_mul(FNV64_PRIME);
        }
    }

    fn finish(&self) -> u64 {
        self.state
    }
}

/// 128-bit (`(u64, u64)`) collision-resistant signature builder pairing `std`'s
/// [`DefaultHasher`] (SipHash-1-3) with a domain-separated 64-bit FNV-1a stream.
///
/// Designed for invalidation signatures of virtualized TUI streams, rendered theme palettes,
/// and document caches with zero external dependencies.
#[derive(Debug, Clone)]
pub struct DualHasher {
    sip: DefaultHasher,
    fnv: Fnv64Hasher,
}

impl Default for DualHasher {
    fn default() -> Self {
        Self::new(0)
    }
}

impl DualHasher {
    /// Creates a new [`DualHasher`] seeded with a domain separation constant.
    #[must_use]
    pub fn new(domain: u64) -> Self {
        let mut sip = DefaultHasher::new();
        domain.hash(&mut sip);
        let fnv = Fnv64Hasher::new(domain ^ DUAL_DOMAIN_MIX);
        Self { sip, fnv }
    }

    /// Feeds any `Hash` value into both independent hash streams.
    pub fn write_hash<T: Hash>(&mut self, val: &T) {
        val.hash(&mut self.sip);
        val.hash(&mut self.fnv);
    }

    /// Feeds a length-prefixed UTF-8 string into both independent hash streams.
    pub fn write_str(&mut self, s: &str) {
        s.len().hash(&mut self.sip);
        self.sip.write(s.as_bytes());
        s.len().hash(&mut self.fnv);
        self.fnv.write(s.as_bytes());
    }

    /// Feeds a length-prefixed byte slice into both independent hash streams.
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        bytes.len().hash(&mut self.sip);
        self.sip.write(bytes);
        bytes.len().hash(&mut self.fnv);
        self.fnv.write(bytes);
    }

    /// Returns the 128-bit `(sip_hash, fnv_hash)` pair without consuming the hasher.
    #[must_use]
    pub fn finish(&self) -> (u64, u64) {
        (self.sip.finish(), self.fnv.finish())
    }

    /// Folds both 64-bit lanes into a single mixed 64-bit digest.
    #[must_use]
    pub fn finish_mixed(&self) -> u64 {
        let (a, b) = self.finish();
        a ^ b.rotate_left(17)
    }
}

/// Frame-pinned LRU cache backed by [`HashMap`] and generic over [`BuildHasher`].
///
/// Entries touched during the active `frame` are preserved during half-eviction so
/// mid-draw eviction can never thrash visible viewport rows. When capacity is exceeded,
/// older frames are dropped first; if a single frame still exceeds capacity, `select_nth_unstable`
/// performs `O(N)` median-sequence half-eviction without sorting the entire map.
#[derive(Debug, Clone)]
pub struct FrameLruCache<K, V, S = RandomState> {
    entries: HashMap<K, (u64, u64, V), S>,
    max_entries: usize,
    frame_clock: u64,
    access_seq: u64,
}

impl<K: Eq + Hash, V> FrameLruCache<K, V, RandomState> {
    /// Creates a [`FrameLruCache`] using `std`'s default [`RandomState`] hasher.
    #[must_use]
    pub fn new(max_entries: usize) -> Self {
        Self::with_capacity_and_hasher(max_entries, RandomState::new())
    }
}

impl<K: Eq + Hash, V, S: BuildHasher> FrameLruCache<K, V, S> {
    /// Creates a [`FrameLruCache`] bounded to `max_entries` (minimum `1`) with a custom `hasher`
    /// (such as `FxBuildHasher` or `RandomState`).
    #[must_use]
    pub fn with_capacity_and_hasher(max_entries: usize, hasher: S) -> Self {
        let max_entries = max_entries.max(1);
        Self {
            entries: HashMap::with_capacity_and_hasher(max_entries.min(64), hasher),
            max_entries,
            frame_clock: 0,
            access_seq: 0,
        }
    }

    /// Advances the logical frame counter and returns the new frame id.
    pub fn bump_frame(&mut self) -> u64 {
        self.frame_clock = self.frame_clock.wrapping_add(1);
        self.frame_clock
    }

    /// Returns the current logical frame id.
    #[must_use]
    pub const fn frame(&self) -> u64 {
        self.frame_clock
    }

    /// Returns the configured maximum entry cap before eviction triggers.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.max_entries
    }

    /// Returns the number of cached entries currently stored.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when the cache contains no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Removes all cached entries.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    fn next_seq(&mut self) -> u64 {
        self.access_seq = self.access_seq.wrapping_add(1);
        self.access_seq
    }

    /// Looks up `key`, marking it as touched in `frame` and updating its LRU recency sequence.
    pub fn get(&mut self, key: &K, frame: u64) -> Option<&V> {
        let seq = self.next_seq();
        let entry = self.entries.get_mut(key)?;
        entry.0 = frame;
        entry.1 = seq;
        Some(&entry.2)
    }

    /// Looks up `key` and returns a cloned value while pinning it to `frame`.
    pub fn get_cloned(&mut self, key: &K, frame: u64) -> Option<V>
    where
        V: Clone,
    {
        self.get(key, frame).cloned()
    }

    /// Inserts `val` under `key` pinned to `frame`, triggering frame-preserving LRU eviction
    /// if the cache exceeds `max_entries`.
    pub fn insert(&mut self, key: K, frame: u64, val: V) {
        let seq = self.next_seq();
        self.entries.insert(key, (frame, seq, val));
        if self.entries.len() > self.max_entries {
            self.evict_half(frame);
        }
    }

    fn evict_half(&mut self, current_frame: u64) {
        let target_keep = (self.max_entries / 2).max(1);
        if self.entries.len() <= target_keep {
            return;
        }
        let current_frame_count = self
            .entries
            .values()
            .filter(|(f, _, _)| *f == current_frame)
            .count();
        let old_count = self.entries.len() - current_frame_count;
        if old_count > 0
            && current_frame_count > target_keep
            && current_frame_count <= self.max_entries
        {
            self.entries.retain(|_, (f, _, _)| *f == current_frame);
            return;
        }

        let mut seqs: Vec<u64> = self.entries.values().map(|(_, seq, _)| *seq).collect();
        let pivot_idx = seqs.len().saturating_sub(target_keep);
        let (_, pivot, _) = seqs.select_nth_unstable(pivot_idx);
        let cutoff = *pivot;
        self.entries.retain(|_, (_, seq, _)| *seq >= cutoff);
    }
}

/// Compact `Vec`-backed MRU cache tuned for 4–16 entry stream or document caches where linear
/// scans beat hash-table overhead.
#[derive(Debug, Clone)]
pub struct SmallLru<K, V> {
    entries: Vec<(K, V)>,
    max_entries: usize,
}

impl<K, V> SmallLru<K, V> {
    /// Creates an empty [`SmallLru`] bounded to `max_entries` (minimum `1`).
    #[must_use]
    pub fn new(max_entries: usize) -> Self {
        let max_entries = max_entries.max(1);
        Self {
            entries: Vec::with_capacity(max_entries),
            max_entries,
        }
    }

    /// Returns the configured maximum capacity.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.max_entries
    }

    /// Returns the number of cached entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no entries are cached.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Removes all entries while preserving allocated capacity.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Looks up `key`, promoting it to most-recently-used position and returning `&V`.
    pub fn get(&mut self, key: &K) -> Option<&V>
    where
        K: PartialEq,
    {
        let pos = self.entries.iter().position(|(k, _)| k == key)?;
        let item = self.entries.remove(pos);
        self.entries.push(item);
        self.entries.last().map(|(_, v)| v)
    }

    /// Looks up `key`, promoting it to MRU position and returning a cloned value.
    pub fn get_cloned(&mut self, key: &K) -> Option<V>
    where
        K: PartialEq,
        V: Clone,
    {
        self.get(key).cloned()
    }

    /// Inserts or updates `key` at MRU position, evicting the oldest entry if full.
    pub fn insert(&mut self, key: K, val: V)
    where
        K: PartialEq,
    {
        if let Some(pos) = self.entries.iter().position(|(k, _)| *k == key) {
            self.entries.remove(pos);
        } else if self.entries.len() >= self.max_entries {
            self.entries.remove(0);
        }
        self.entries.push((key, val));
    }
}

/// Immutable prefix-sum stream of shared `Arc<[L]>` line segments with optional per-segment
/// metadata `M`, enabling `O(log S)` visible viewport slicing without flattening into a `Vec`.
#[derive(Debug)]
pub struct SegmentedLineStream<L, M = ()> {
    segments: Arc<[(M, Arc<[L]>)]>,
    prefix_sums: Arc<[usize]>,
}

impl<L, M> Clone for SegmentedLineStream<L, M> {
    fn clone(&self) -> Self {
        Self {
            segments: Arc::clone(&self.segments),
            prefix_sums: Arc::clone(&self.prefix_sums),
        }
    }
}

impl<L, M> Default for SegmentedLineStream<L, M> {
    fn default() -> Self {
        Self::empty()
    }
}

impl<L, M> SegmentedLineStream<L, M> {
    /// Creates an empty [`SegmentedLineStream`].
    #[must_use]
    pub fn empty() -> Self {
        Self {
            segments: Arc::from([]),
            prefix_sums: Arc::from([]),
        }
    }

    /// Starts a new [`SegmentedLineStreamBuilder`].
    #[must_use]
    pub fn builder() -> SegmentedLineStreamBuilder<L, M> {
        SegmentedLineStreamBuilder::new()
    }

    /// Returns the total number of lines across all segments.
    #[must_use]
    pub fn total_lines(&self) -> usize {
        self.prefix_sums.last().copied().unwrap_or(0)
    }

    /// Returns the number of non-empty segments in the stream.
    #[must_use]
    pub fn segment_count(&self) -> usize {
        self.segments.len()
    }

    /// Returns `true` when the stream contains zero lines.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.total_lines() == 0
    }

    /// Returns the underlying shared segment slice.
    #[must_use]
    pub fn segments(&self) -> &[(M, Arc<[L]>)] {
        &self.segments
    }

    /// Returns the cumulative line counts per segment (`prefix_sums[i]` = total lines in `0..=i`).
    #[must_use]
    pub fn prefix_sums(&self) -> &[usize] {
        &self.prefix_sums
    }

    /// Looks up a single line by `global_idx` in `O(log S)`, returning `(local_idx, &meta, &line)`.
    #[must_use]
    pub fn line_at(&self, global_idx: usize) -> Option<(usize, &M, &L)> {
        if global_idx >= self.total_lines() {
            return None;
        }
        let seg_idx = self.prefix_sums.partition_point(|&cum| cum <= global_idx);
        let (meta, lines) = self.segments.get(seg_idx)?;
        let seg_start = if seg_idx == 0 {
            0
        } else {
            self.prefix_sums[seg_idx - 1]
        };
        let local_idx = global_idx.saturating_sub(seg_start);
        let line = lines.get(local_idx)?;
        Some((local_idx, meta, line))
    }

    /// Iterates only the visible viewport `offset..(offset + height)` in `O(log S + height)`
    /// via binary search (`partition_point`) over `prefix_sums`, invoking
    /// `f(global_idx, local_idx, &meta, &line)` for each visible line.
    pub fn for_each_visible_line(
        &self,
        offset: usize,
        height: usize,
        mut f: impl FnMut(usize, usize, &M, &L),
    ) {
        let total = self.total_lines();
        let end = offset.saturating_add(height).min(total);
        if offset >= end {
            return;
        }
        let mut seg_idx = self.prefix_sums.partition_point(|&cum| cum <= offset);
        let mut global_idx = offset;
        while global_idx < end && seg_idx < self.segments.len() {
            let seg_start = if seg_idx == 0 {
                0
            } else {
                self.prefix_sums[seg_idx - 1]
            };
            let local_start = global_idx.saturating_sub(seg_start);
            let (meta, lines) = &self.segments[seg_idx];
            if local_start < lines.len() {
                let take = (end - global_idx).min(lines.len() - local_start);
                for (delta, line) in lines[local_start..local_start + take].iter().enumerate() {
                    f(global_idx, local_start + delta, meta, line);
                    global_idx += 1;
                }
            }
            seg_idx += 1;
        }
    }
}

/// Incremental builder for [`SegmentedLineStream`].
#[derive(Debug)]
pub struct SegmentedLineStreamBuilder<L, M = ()> {
    segments: Vec<(M, Arc<[L]>)>,
    prefix_sums: Vec<usize>,
    total: usize,
}

impl<L, M> Default for SegmentedLineStreamBuilder<L, M> {
    fn default() -> Self {
        Self::new()
    }
}

impl<L, M> SegmentedLineStreamBuilder<L, M> {
    /// Creates an empty builder.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            segments: Vec::new(),
            prefix_sums: Vec::new(),
            total: 0,
        }
    }

    /// Creates a builder with pre-allocated segment capacity.
    #[must_use]
    pub fn with_capacity(segment_capacity: usize) -> Self {
        Self {
            segments: Vec::with_capacity(segment_capacity),
            prefix_sums: Vec::with_capacity(segment_capacity),
            total: 0,
        }
    }

    /// Appends a shared `Arc<[L]>` segment with metadata `meta`. Empty segments are ignored
    /// so `prefix_sums` remains strictly increasing.
    pub fn push_segment(&mut self, meta: M, lines: Arc<[L]>) -> usize {
        let len = lines.len();
        if len == 0 {
            return self.total;
        }
        self.total = self.total.saturating_add(len);
        self.segments.push((meta, lines));
        self.prefix_sums.push(self.total);
        self.total
    }

    /// Convenience helper appending a single line as a 1-element segment.
    pub fn push_line(&mut self, meta: M, line: L) -> usize {
        self.push_segment(meta, Arc::from([line]))
    }

    /// Returns the running total line count accumulated so far.
    #[must_use]
    pub const fn total_lines(&self) -> usize {
        self.total
    }

    /// Finalizes the builder into an immutable [`SegmentedLineStream`].
    #[must_use]
    pub fn build(self) -> SegmentedLineStream<L, M> {
        SegmentedLineStream {
            segments: Arc::from(self.segments),
            prefix_sums: Arc::from(self.prefix_sums),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dual_hasher_is_deterministic_domain_separated_and_length_prefixed() {
        let mut h1 = DualHasher::new(0x1111);
        h1.write_str("alpha");
        h1.write_str("beta");

        let mut h2 = DualHasher::new(0x1111);
        h2.write_str("alpha");
        h2.write_str("beta");
        assert_eq!(h1.finish(), h2.finish());
        assert_eq!(h1.finish_mixed(), h2.finish_mixed());

        // Length prefixing separates ("alpha", "beta") from ("alphab", "eta").
        let mut h3 = DualHasher::new(0x1111);
        h3.write_str("alphab");
        h3.write_str("eta");
        assert_ne!(h1.finish(), h3.finish());

        // Different domain produces a distinct pair.
        let mut h4 = DualHasher::new(0x2222);
        h4.write_str("alpha");
        h4.write_str("beta");
        assert_ne!(h1.finish(), h4.finish());
    }

    #[test]
    fn frame_lru_cache_preserves_current_frame_entries_during_eviction() {
        let mut cache: FrameLruCache<u32, String> = FrameLruCache::new(6);
        let f1 = cache.bump_frame();
        assert_eq!(f1, 1);
        assert_eq!(cache.frame(), 1);

        // Insert 4 old entries in frame 1.
        for k in 0..4 {
            cache.insert(k, f1, format!("old-{k}"));
        }
        assert_eq!(cache.len(), 4);

        // Frame 2 inserts 4 new entries (total 8 > max 6).
        // Because current_frame_count (4) > target_keep (3) and <= max_entries (6),
        // eviction drops old frame 1 entries and preserves ALL 4 active frame 2 entries!
        let f2 = cache.bump_frame();
        for k in 10..14 {
            cache.insert(k, f2, format!("active-{k}"));
        }
        assert_eq!(cache.len(), 4);
        for k in 10..14 {
            assert_eq!(
                cache.get(&k, f2).map(String::as_str),
                Some(format!("active-{k}").as_str())
            );
        }
        for k in 0..4 {
            assert!(cache.get(&k, f2).is_none());
        }

        // Inserting more than max_entries within a single frame falls back to sequence LRU eviction.
        let f3 = cache.bump_frame();
        for k in 100..110 {
            cache.insert(k, f3, format!("burst-{k}"));
        }
        assert!(cache.len() <= cache.capacity());
        // Most recent entries survive.
        assert_eq!(cache.get_cloned(&109, f3), Some("burst-109".to_string()));

        cache.clear();
        assert!(cache.is_empty());
    }

    #[test]
    fn small_lru_promotes_hits_and_evicts_least_recently_used() {
        let mut lru = SmallLru::new(3);
        lru.insert("a", 1);
        lru.insert("b", 2);
        lru.insert("c", 3);
        assert_eq!(lru.len(), 3);

        // Touch "a" so "b" becomes LRU.
        assert_eq!(lru.get(&"a"), Some(&1));
        lru.insert("d", 4);
        assert_eq!(lru.len(), 3);
        assert_eq!(lru.get(&"b"), None);
        assert_eq!(lru.get_cloned(&"a"), Some(1));
        assert_eq!(lru.get_cloned(&"c"), Some(3));
        assert_eq!(lru.get_cloned(&"d"), Some(4));

        // Updating existing key replaces in place without growing.
        lru.insert("c", 30);
        assert_eq!(lru.len(), 3);
        assert_eq!(lru.get(&"c"), Some(&30));

        lru.clear();
        assert!(lru.is_empty());
    }

    #[test]
    fn segmented_line_stream_slices_viewport_across_segment_boundaries() {
        let mut b = SegmentedLineStream::<String, &'static str>::builder();
        b.push_line("header", "H0".to_string());
        b.push_segment("empty", Arc::from([]));
        b.push_segment(
            "msg-1",
            Arc::from(["M1-0".to_string(), "M1-1".to_string(), "M1-2".to_string()]),
        );
        b.push_segment("msg-2", Arc::from(["M2-0".to_string(), "M2-1".to_string()]));
        let stream = b.build();
        assert_eq!(stream.total_lines(), 6);
        assert_eq!(stream.segment_count(), 3);
        assert!(!stream.is_empty());

        // Single-line lookup via binary search.
        let (local, meta, line) = stream.line_at(2).unwrap();
        assert_eq!((local, *meta, line.as_str()), (1, "msg-1", "M1-1"));
        assert!(stream.line_at(6).is_none());

        // Viewport spanning msg-1 tail + msg-2 head: global indices 2..5.
        let mut visited = Vec::new();
        stream.for_each_visible_line(2, 3, |global_idx, local_idx, meta, line| {
            visited.push((global_idx, local_idx, *meta, line.clone()));
        });
        assert_eq!(
            visited,
            vec![
                (2, 1, "msg-1", "M1-1".to_string()),
                (3, 2, "msg-1", "M1-2".to_string()),
                (4, 0, "msg-2", "M2-0".to_string()),
            ]
        );

        // Out-of-bounds offset or zero height yields zero iterations cleanly.
        let mut empty_visit = 0usize;
        stream.for_each_visible_line(99, 10, |_, _, _, _| empty_visit += 1);
        stream.for_each_visible_line(0, 0, |_, _, _, _| empty_visit += 1);
        assert_eq!(empty_visit, 0);
    }
}
