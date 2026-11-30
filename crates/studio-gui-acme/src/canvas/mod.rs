//! Canvas presenter: paints the document composite as an AcmeUI image inside the
//! canvas rect, using the view transform for placement.
//!
//! AcmeUI images have no source rectangle, only linear GPU sampling, a device size limit
//! and whole-texture uploads, so the presenter resamples in-app and always hands over one
//! viewport-sized image. The document composite is retained and refreshed only where
//! `Doc::dirty` says so, and only the screen pixels depending on that area are resampled.

mod resample;
#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::{Duration, Instant};

use acme_core::{Color, ImageFit, ImageKey, Logical, Painter, Rect, Rgba8Image};
use studio_editor::doc::{Doc, IRect};

use crate::contracts::ViewTransform;
use resample::{BACKGROUND, Geometry, Layout, PxRect, copy_region, fill_background};

/// wgpu's default `max_texture_dimension_2d`; AcmeUI silently drops larger images.
const MAX_EDGE: u32 = 8192;
/// Viewport buffers kept for reuse. The renderer holds the previous frame's image while a
/// new one is built, so a few are needed to avoid reallocating every frame.
const POOL_LIMIT: usize = 3;

/// Timings and sizes of the last [`CanvasPresenter::paint`] call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PaintStats {
    /// Refreshing the retained document composite.
    pub composite: Duration,
    /// Resampling the changed screen pixels.
    pub resample: Duration,
    /// Acquiring the output buffer and constructing the `Rgba8Image`.
    pub image: Duration,
    /// Screen pixels resampled (0 when the cached image was reused).
    pub resampled_px: u64,
    /// Bytes the GPU backend uploads for this frame (a new revision uploads everything).
    pub upload_bytes: u64,
    /// No pooled buffer was free, so a new one was allocated.
    pub allocated: bool,
}

/// One reusable viewport buffer. `stale` is where it lags behind the current frame.
struct Slot {
    pixels: Arc<[u8]>,
    stale: Option<PxRect>,
}

/// Placement of the viewport image: snapped physical size plus the sub-pixel shift that
/// snapping introduced.
struct Placement {
    rect: Rect<Logical>,
    size: (u32, u32),
    subpixel: (f64, f64),
    scale_factor: f64,
}

/// Owns the stable texture identity used for the document composite.
pub struct CanvasPresenter {
    key: ImageKey,
    revision: u64,
    /// Document-sized RGBA8 composite.
    composite: Vec<u8>,
    doc_size: (u32, u32),
    /// Document area changed in `composite` but not yet resampled.
    pending: Option<IRect>,
    /// Size and layout of `image`; the layout is `None` when the view is degenerate.
    size: (u32, u32),
    layout: Option<Layout>,
    image: Option<Rgba8Image>,
    pool: Vec<Slot>,
    /// Index into `pool` of the buffer behind `image`.
    front: usize,
    stats: PaintStats,
}

impl CanvasPresenter {
    pub fn new(key: ImageKey) -> Self {
        Self {
            key,
            revision: 0,
            composite: Vec::new(),
            doc_size: (0, 0),
            pending: None,
            size: (0, 0),
            layout: None,
            image: None,
            pool: Vec::new(),
            front: 0,
            stats: PaintStats::default(),
        }
    }

    /// The application-owned image key reused across frames.
    pub fn key(&self) -> ImageKey {
        self.key
    }

    /// Timings of the last `paint` call.
    pub fn stats(&self) -> PaintStats {
        self.stats
    }

    /// Paints the document into `rect` (logical px) according to `view`. Consumes
    /// `doc.dirty` and `doc.resized`, so one document must feed only one presenter.
    pub fn paint(
        &mut self,
        doc: &mut Doc,
        view: &ViewTransform,
        rect: Rect<Logical>,
        scale_factor: f32,
        painter: &mut Painter<'_>,
    ) {
        self.stats = PaintStats::default();
        // With nothing to show the dirty region stays in the document for later.
        let Some(place) = place(rect, scale_factor, painter.current_offset()) else {
            return;
        };
        let start = Instant::now();
        self.sync_composite(doc);
        self.stats.composite = start.elapsed();
        self.update_image(view, &place);
        if let Some(image) = self.image.clone() {
            painter.with_clip(rect, |p| {
                // Covers the sub-pixel edge left by snapping and oversized viewports.
                let [r, g, b, _] = BACKGROUND.map(|c| f32::from(c) / 255.0);
                p.fill_rect(rect, Color::rgba(r, g, b, 1.0));
                p.image_fit(place.rect, image, ImageFit::Fill);
            });
        }
    }

    /// Brings `composite` up to date and records the changed area in `pending`.
    fn sync_composite(&mut self, doc: &mut Doc) {
        let (w, h) = (doc.width(), doc.height());
        if doc.resized || self.doc_size != (w, h) {
            self.composite.clear();
            self.composite.resize(w as usize * h as usize * 4, 0);
            self.doc_size = (w, h);
            doc.resized = false;
            doc.dirty = Some(IRect::full(w, h));
            self.pending = None;
            // Forces a full resample even if the size happens to be unchanged.
            self.layout = None;
            self.image = None;
        }
        let Some(dirty) = doc.dirty.take() else {
            return;
        };
        // The dirty area may predate a resize, so clamp it to the current canvas.
        let r = IRect {
            x0: dirty.x0.min(w),
            y0: dirty.y0.min(h),
            x1: dirty.x1.min(w),
            y1: dirty.y1.min(h),
        };
        if r.x0 < r.x1 && r.y0 < r.y1 {
            doc.composite_into(&mut self.composite, r);
            self.pending = Some(self.pending.map_or(r, |p| p.union(r)));
        }
    }

    /// Rebuilds the viewport image if anything visible changed.
    fn update_image(&mut self, view: &ViewTransform, place: &Placement) {
        let geometry = Geometry::new(
            self.doc_size,
            place.size,
            view.zoom,
            view.pan,
            place.scale_factor,
            place.subpixel,
        );
        let unchanged = self.image.is_some()
            && self.size == place.size
            && self.layout.as_ref().map(|l| l.geometry) == geometry;
        let pending = self.pending.take();
        let region = if unchanged {
            pending.and_then(|r| {
                self.layout
                    .as_ref()
                    .and_then(|l| l.affected(r.x0..r.x1, r.y0..r.y1))
            })
        } else {
            let start = Instant::now();
            self.layout = geometry.map(Layout::new);
            self.stats.resample += start.elapsed();
            Some(PxRect::full(place.size.0, place.size.1))
        };
        let Some(region) = region else {
            return;
        };

        let start = Instant::now();
        if self.size != place.size {
            self.pool.clear();
            self.size = place.size;
        }
        let full = region == PxRect::full(place.size.0, place.size.1);
        self.image = None;
        let back = self.back_buffer(full);
        self.stats.image += start.elapsed();

        let start = Instant::now();
        let out = Arc::get_mut(&mut self.pool[back].pixels)
            .expect("back buffer is not shared with a live image");
        match &self.layout {
            Some(layout) => layout.render(&self.composite, out, region),
            None => fill_background(out),
        }
        self.stats.resample += start.elapsed();

        let start = Instant::now();
        for (i, slot) in self.pool.iter_mut().enumerate() {
            slot.stale = if i == back {
                None
            } else {
                Some(slot.stale.map_or(region, |s| s.union(region)))
            };
        }
        self.front = back;
        self.revision += 1;
        self.image = Rgba8Image::new(
            self.key,
            self.revision,
            place.size.0,
            place.size.1,
            Arc::clone(&self.pool[back].pixels),
        )
        .ok();
        self.stats.image += start.elapsed();
        self.stats.resampled_px = region.area();
        self.stats.upload_bytes = self.pool[back].pixels.len() as u64;
    }

    /// Returns the index of an unshared buffer that matches the current frame everywhere
    /// except the region about to be rendered (`full` means that is everything).
    fn back_buffer(&mut self, full: bool) -> usize {
        let (w, h) = self.size;
        let len = w as usize * h as usize * 4;
        // Updating the front buffer in place is cheapest, if no renderer still holds it.
        if self.pool.get_mut(self.front).is_some_and(is_free) {
            return self.front;
        }
        if let Some(i) = self.pool.iter_mut().position(is_free) {
            if !full && let Some(stale) = self.pool[i].stale {
                let front = Arc::clone(&self.pool[self.front].pixels);
                if let Some(pixels) = Arc::get_mut(&mut self.pool[i].pixels) {
                    copy_region(&front, pixels, w, stale);
                }
            }
            return i;
        }
        self.stats.allocated = true;
        let pixels = match self.pool.get(self.front) {
            Some(front) if !full => Arc::from(&front.pixels[..]),
            _ => std::iter::repeat_n(0u8, len).collect(),
        };
        if self.pool.len() >= POOL_LIMIT {
            // Every buffer is still shared; release the oldest one that is not on screen.
            let oldest = usize::from(self.front == 0);
            self.pool.remove(oldest);
            if oldest < self.front {
                self.front -= 1;
            }
        }
        self.pool.push(Slot {
            pixels,
            stale: None,
        });
        self.pool.len() - 1
    }
}

fn is_free(slot: &mut Slot) -> bool {
    Arc::get_mut(&mut slot.pixels).is_some()
}

/// Snaps the canvas rect to whole physical pixels. `None` when it covers no pixel.
fn place(rect: Rect<Logical>, scale_factor: f32, offset: (f32, f32)) -> Option<Placement> {
    let sf = f64::from(scale_factor);
    let sf = if sf.is_finite() && sf > 0.0 { sf } else { 1.0 };
    let snap = |origin: f32, len: f32, offset: f32| -> Option<(u32, f64, f32, f32)> {
        let start = (f64::from(origin) + f64::from(offset)) * sf;
        let end = start + f64::from(len) * sf;
        if !start.is_finite() || !end.is_finite() {
            return None;
        }
        let (a, b) = (start.round(), end.round());
        let px = (b - a).clamp(0.0, f64::from(MAX_EDGE)) as u32;
        // Back to the painter's local logical coordinates.
        let local = (a / sf - f64::from(offset)) as f32;
        let logical = (f64::from(px) / sf) as f32;
        (px > 0).then_some((px, start - a, local, logical))
    };
    let (w, dx, x, lw) = snap(rect.origin.x.get(), rect.size.width.get(), offset.0)?;
    let (h, dy, y, lh) = snap(rect.origin.y.get(), rect.size.height.get(), offset.1)?;
    Some(Placement {
        rect: Rect::new(x, y, lw, lh),
        size: (w, h),
        subpixel: (dx, dy),
        scale_factor: sf,
    })
}
