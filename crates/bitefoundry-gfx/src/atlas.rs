//! CPU side of the dual glyph atlas (R8 mask + RGBA8 color).
//!
//! `prepare` makes every glyph of a frame resident before any UV is handed out, so a clear or a
//! 2x growth can never invalidate UVs in the middle of a frame.

use std::collections::HashMap;
use std::hash::Hash;
use std::ops::Range;

use cosmic_text::{CacheKey, SwashContent, SwashImage};
use etagere::{AtlasAllocator, size2};
use swash::scale::Source;

pub const INITIAL_SIDE: u32 = 1024;
pub const MAX_SIDE: u32 = 4096;

/// A caller's own picture (an icon, a thumbnail) at one size. Sprites are drawn 1:1, so another
/// size is another sprite; so are other pixels, which need another `id`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SpriteKey {
    pub id: u64,
    pub size_px: u16,
}

/// What the atlas of a `TextSystem` holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AtlasKey {
    Glyph(CacheKey),
    Sprite(SpriteKey),
}

/// A rasterized glyph or sprite ready for upload: 1 byte/px coverage, or premultiplied RGBA.
pub struct Raster {
    pub width: u32,
    pub height: u32,
    pub left: i32,
    pub top: i32,
    pub is_color: bool,
    pub data: Vec<u8>,
}

impl Raster {
    /// Upload-boundary normalization. swash composites color outlines premultiplied, while
    /// embedded color bitmaps (PNG) come out as straight RGBA, so only those are multiplied.
    pub fn from_swash(image: &SwashImage) -> Option<Self> {
        let p = image.placement;
        if p.width == 0 || p.height == 0 {
            return None;
        }
        let mut data = image.data.clone();
        let is_color = match image.content {
            SwashContent::Mask => false,
            SwashContent::Color => {
                if matches!(image.source, Source::ColorBitmap(_)) {
                    premultiply(&mut data);
                }
                true
            }
            SwashContent::SubpixelMask => return None,
        };
        Some(Self {
            width: p.width,
            height: p.height,
            left: p.left,
            top: p.top,
            is_color,
            data,
        })
    }
}

/// Straight RGBA8 -> premultiplied RGBA8, in place.
pub fn premultiply(rgba: &mut [u8]) {
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = px[3] as u16;
        for c in &mut px[..3] {
            *c = ((*c as u16 * a + 127) / 255) as u8;
        }
    }
}

/// Where a glyph lives in its atlas texture (texels) plus its bearing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub left: i32,
    pub top: i32,
    pub is_color: bool,
}

/// Contiguous vertical row band in the CPU backing atlas ready for one GPU `write_texture`.
pub struct DirtyBand<'a> {
    pub y: u32,
    pub height: u32,
    pub is_color: bool,
    pub bytes_per_row: u32,
    pub data: &'a [u8],
}

pub struct Atlas<K> {
    side: u32,
    mask: AtlasAllocator,
    color: AtlasAllocator,
    /// `None`: the glyph has no pixels (e.g. a space).
    slots: HashMap<K, Option<Slot>>,
    mask_pixels: Vec<u8>,
    color_pixels: Vec<u8>,
    mask_dirty: Option<Range<u32>>,
    color_dirty: Option<Range<u32>>,
    /// Number of newly rasterized glyphs since the last `clear_dirty`.
    pub pending_glyphs: usize,
}

impl<K: Copy + Eq + Hash> Default for Atlas<K> {
    fn default() -> Self {
        let size = size2(INITIAL_SIDE as i32, INITIAL_SIDE as i32);
        let px = (INITIAL_SIDE * INITIAL_SIDE) as usize;
        Self {
            side: INITIAL_SIDE,
            mask: AtlasAllocator::new(size),
            color: AtlasAllocator::new(size),
            slots: HashMap::new(),
            mask_pixels: vec![0; px],
            color_pixels: vec![0; px * 4],
            mask_dirty: None,
            color_dirty: None,
            pending_glyphs: 0,
        }
    }
}

impl<K: Copy + Eq + Hash> Atlas<K> {
    /// Side length of both textures; the GPU recreates them when this changes.
    pub fn side(&self) -> u32 {
        self.side
    }

    pub fn get(&self, key: K) -> Option<Slot> {
        self.slots.get(&key).copied().flatten()
    }

    /// Dirty vertical bands (at most 1 mask + 1 color) waiting for GPU upload.
    pub fn dirty_bands(&self) -> [Option<DirtyBand<'_>>; 2] {
        fn make_band<'a>(
            side: u32,
            dirty: &Option<Range<u32>>,
            pixels: &'a [u8],
            is_color: bool,
        ) -> Option<DirtyBand<'a>> {
            let range = dirty.as_ref()?;
            let bytes_per_row = side * if is_color { 4 } else { 1 };
            let start = range.start as usize * bytes_per_row as usize;
            let end = range.end as usize * bytes_per_row as usize;
            Some(DirtyBand {
                y: range.start,
                height: range.end - range.start,
                is_color,
                bytes_per_row,
                data: &pixels[start..end],
            })
        }
        [
            make_band(self.side, &self.mask_dirty, &self.mask_pixels, false),
            make_band(self.side, &self.color_dirty, &self.color_pixels, true),
        ]
    }

    pub fn clear_dirty(&mut self) {
        self.mask_dirty = None;
        self.color_dirty = None;
        self.pending_glyphs = 0;
    }

    /// Makes every key of the current frame resident. On overflow the atlas is cleared and only
    /// this frame's glyphs are re-added; if they still do not fit, the side doubles
    /// (1024 -> 2048 -> 4096) and the frame is re-added again.
    pub fn prepare(&mut self, keys: &[K], mut raster: impl FnMut(K) -> Option<Raster>) {
        let mut cleared = false;
        while !keys.iter().all(|&key| self.ensure(key, &mut raster)) {
            if cleared {
                if self.side == MAX_SIDE {
                    return;
                }
                self.side *= 2;
            }
            cleared = true;
            let size = size2(self.side as i32, self.side as i32);
            let px = (self.side * self.side) as usize;
            self.mask = AtlasAllocator::new(size);
            self.color = AtlasAllocator::new(size);
            self.slots.clear();
            self.mask_pixels.clear();
            self.mask_pixels.resize(px, 0);
            self.color_pixels.clear();
            self.color_pixels.resize(px * 4, 0);
            self.clear_dirty();
        }
    }

    fn ensure(&mut self, key: K, raster: &mut impl FnMut(K) -> Option<Raster>) -> bool {
        if self.slots.contains_key(&key) {
            return true;
        }
        let Some(r) = raster(key) else {
            self.slots.insert(key, None);
            return true;
        };
        let allocator = if r.is_color {
            &mut self.color
        } else {
            &mut self.mask
        };
        let Some(alloc) = allocator.allocate(size2(r.width as i32, r.height as i32)) else {
            return false;
        };
        let slot = Slot {
            x: alloc.rectangle.min.x as u32,
            y: alloc.rectangle.min.y as u32,
            width: r.width,
            height: r.height,
            left: r.left,
            top: r.top,
            is_color: r.is_color,
        };
        let (bpp, pixels, dirty) = if r.is_color {
            (4usize, &mut self.color_pixels, &mut self.color_dirty)
        } else {
            (1usize, &mut self.mask_pixels, &mut self.mask_dirty)
        };
        let stride = self.side as usize * bpp;
        let row_bytes = slot.width as usize * bpp;
        for row in 0..slot.height as usize {
            let dst = (slot.y as usize + row) * stride + slot.x as usize * bpp;
            let src = row * row_bytes;
            pixels[dst..dst + row_bytes].copy_from_slice(&r.data[src..src + row_bytes]);
        }
        let y_range = slot.y..(slot.y + slot.height);
        *dirty = Some(match dirty.take() {
            Some(prev) => prev.start.min(y_range.start)..prev.end.max(y_range.end),
            None => y_range,
        });
        self.slots.insert(key, Some(slot));
        self.pending_glyphs += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glyph(side: u32, is_color: bool) -> Option<Raster> {
        let bpp = if is_color { 4 } else { 1 };
        Some(Raster {
            width: side,
            height: side,
            left: 0,
            top: 0,
            is_color,
            data: vec![0xff; (side * side * bpp) as usize],
        })
    }

    /// Every key of the frame has a slot inside the atlas that overlaps no other slot of the
    /// same texture, and has exactly one pending upload.
    fn assert_frame_valid(atlas: &Atlas<u32>, keys: &[u32]) {
        let slots: Vec<Slot> = keys
            .iter()
            .map(|&k| atlas.get(k).expect("glyph resolved"))
            .collect();
        for (i, a) in slots.iter().enumerate() {
            assert!(a.x + a.width <= atlas.side() && a.y + a.height <= atlas.side());
            for b in &slots[i + 1..] {
                let apart = a.x + a.width <= b.x
                    || b.x + b.width <= a.x
                    || a.y + a.height <= b.y
                    || b.y + b.height <= a.y;
                assert!(a.is_color != b.is_color || apart, "{a:?} overlaps {b:?}");
            }
        }
        assert_eq!(atlas.pending_glyphs, keys.len());
        let [mask_band, color_band] = atlas.dirty_bands();
        for s in &slots {
            let band = if s.is_color { &color_band } else { &mask_band }
                .as_ref()
                .expect("dirty band covers uploaded slot");
            assert!(s.y >= band.y && s.y + s.height <= band.y + band.height);
            let bpp = if s.is_color { 4 } else { 1 };
            let off = ((s.y - band.y) * band.bytes_per_row + s.x * bpp) as usize;
            assert_eq!(band.data[off], 0xff);
        }
    }

    #[test]
    fn overflow_clears_then_grows_with_valid_uvs_for_the_whole_frame() {
        let mut atlas = Atlas::<u32>::default();
        // Frame 1 fills most of the 1024² mask atlas with 64² glyphs.
        let frame1: Vec<u32> = (0..200).collect();
        atlas.prepare(&frame1, |_| glyph(64, false));
        assert_eq!(atlas.side(), INITIAL_SIDE);
        assert_frame_valid(&atlas, &frame1);
        atlas.clear_dirty(); // the GPU drained them

        // Frame 2 does not fit next to frame 1, but fits alone: clear, no growth.
        let frame2: Vec<u32> = (1000..1200).collect();
        atlas.prepare(&frame2, |_| glyph(64, false));
        assert_eq!(atlas.side(), INITIAL_SIDE);
        assert_frame_valid(&atlas, &frame2);
        assert!(
            atlas.get(0).is_none(),
            "frame 1 glyphs were evicted by the clear"
        );
        atlas.clear_dirty();

        // Frame 3 cannot fit in 1024² even alone (600 x 64² > 1024²): 2x growth, and a mix of
        // mask and color glyphs all end up resident.
        let frame3: Vec<u32> = (2000..2600).collect();
        atlas.prepare(&frame3, |k| glyph(64, k % 10 == 0));
        assert_eq!(atlas.side(), 2 * INITIAL_SIDE);
        assert_frame_valid(&atlas, &frame3);
        assert!(atlas.get(2000).unwrap().is_color && !atlas.get(2001).unwrap().is_color);

        // A later frame that already fits changes nothing: same UVs, no re-upload.
        let before = atlas.get(2001);
        atlas.clear_dirty();
        atlas.prepare(&frame3[..10], |_| panic!("already resident"));
        assert_eq!(atlas.get(2001), before);
        assert_eq!(atlas.pending_glyphs, 0);
        assert!(atlas.dirty_bands().iter().all(Option::is_none));
    }

    #[test]
    fn empty_glyphs_resolve_without_a_slot() {
        let mut atlas = Atlas::<u32>::default();
        atlas.prepare(&[7, 7], |_| None);
        assert!(atlas.get(7).is_none() && atlas.pending_glyphs == 0);
    }

    #[test]
    fn straight_rgba_is_premultiplied_once() {
        let mut px = [255, 128, 0, 128, 10, 20, 30, 0, 9, 8, 7, 255];
        premultiply(&mut px);
        assert_eq!(px, [128, 64, 0, 128, 0, 0, 0, 0, 9, 8, 7, 255]);
    }
}
