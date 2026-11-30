//! Screen-space resampling of the document composite. Every output pixel is a pure
//! function of the source pixels and the [`Layout`], so rendering a sub-region produces
//! exactly the bytes a full render would.

use std::ops::Range;

use rayon::prelude::*;

/// Neutral color shown outside the document (opaque).
pub(super) const BACKGROUND: [u8; 4] = [0x3A, 0x3D, 0x42, 0xFF];
/// The two checkerboard shades shown behind transparent pixels.
pub(super) const CHECKER: [[u8; 3]; 2] = [[0xFF, 0xFF, 0xFF], [0xCC, 0xCC, 0xCC]];
/// Checkerboard cell edge in logical pixels.
const CHECKER_CELL: f64 = 8.0;
/// Regions below this many pixels are resampled on the calling thread.
const PARALLEL_MIN_PIXELS: u64 = 32 * 1024;

/// Half-open rectangle in physical pixels, relative to the viewport image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PxRect {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

impl PxRect {
    pub fn full(w: u32, h: u32) -> Self {
        Self {
            x0: 0,
            y0: 0,
            x1: w,
            y1: h,
        }
    }
    pub fn union(self, o: Self) -> Self {
        Self {
            x0: self.x0.min(o.x0),
            y0: self.y0.min(o.y0),
            x1: self.x1.max(o.x1),
            y1: self.y1.max(o.y1),
        }
    }
    pub fn area(self) -> u64 {
        u64::from(self.x1 - self.x0) * u64::from(self.y1 - self.y0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Filter {
    /// One tap: the document pixel under the screen pixel center.
    Nearest,
    /// Two taps per axis.
    Bilinear,
    /// Exact area average of the document region covered by the screen pixel.
    Area,
}

/// Source taps for every screen column (or row) that shows the document.
pub(super) struct Axis {
    /// Screen pixels covered by the document.
    pub screen: Range<u32>,
    /// First source pixel per screen pixel.
    first: Vec<u32>,
    /// Start of each screen pixel's weights (length `first.len() + 1`); empty for nearest.
    offset: Vec<u32>,
    weights: Vec<f32>,
}

impl Axis {
    /// `screen = doc * scale + origin`, all in physical pixels.
    fn new(scale: f64, origin: f64, src: u32, view: u32, filter: Filter) -> Self {
        let end = origin + f64::from(src) * scale;
        let clamp = |v: f64| v.clamp(0.0, f64::from(view)) as u32;
        // A screen pixel shows the document when its center lies inside it. A document
        // thinner than one pixel still gets one, so it never disappears.
        let (mut s0, mut s1) = (clamp((origin - 0.5).ceil()), clamp((end - 0.5).ceil()));
        if s1 <= s0 && end >= 0.0 && origin < f64::from(view) && view > 0 {
            s0 = clamp(origin.floor()).min(view - 1);
            s1 = s0 + 1;
        }
        let screen = s0..s1.max(s0);
        let n = screen.len();
        let max = src - 1;
        let mut axis = Self {
            screen: screen.clone(),
            first: Vec::with_capacity(n),
            offset: Vec::new(),
            weights: Vec::new(),
        };
        let nearest = |x: u32| {
            let v = ((f64::from(x) + 0.5 - origin) / scale).floor();
            v.clamp(0.0, f64::from(max)) as u32
        };
        if filter == Filter::Nearest {
            axis.first.extend(screen.map(nearest));
            return axis;
        }
        axis.offset.push(0);
        for x in screen {
            if filter == Filter::Bilinear {
                let c = (f64::from(x) + 0.5 - origin) / scale - 0.5;
                let i = c.floor();
                let f = (c - i) as f32;
                if i < 0.0 {
                    axis.push(0, &[1.0]);
                } else if i >= f64::from(max) {
                    axis.push(max, &[1.0]);
                } else {
                    axis.push(i as u32, &[1.0 - f, f]);
                }
            } else {
                let lo = ((f64::from(x) - origin) / scale).clamp(0.0, f64::from(src));
                let hi = ((f64::from(x) + 1.0 - origin) / scale).clamp(0.0, f64::from(src));
                let first = (lo.floor() as u32).min(max);
                let last = (hi.ceil() as u32).clamp(first + 1, src);
                if hi - lo <= 1e-9 {
                    axis.push(nearest(x), &[1.0]);
                    continue;
                }
                let total = hi - lo;
                axis.first.push(first);
                axis.weights.extend((first..last).map(|s| {
                    let covered = hi.min(f64::from(s) + 1.0) - lo.max(f64::from(s));
                    (covered.max(0.0) / total) as f32
                }));
                axis.offset.push(axis.weights.len() as u32);
            }
        }
        axis
    }

    fn push(&mut self, first: u32, weights: &[f32]) {
        self.first.push(first);
        self.weights.extend_from_slice(weights);
        self.offset.push(self.weights.len() as u32);
    }

    fn taps(&self, i: usize) -> &[f32] {
        &self.weights[self.offset[i] as usize..self.offset[i + 1] as usize]
    }

    fn tap_count(&self, i: usize) -> u32 {
        if self.offset.is_empty() {
            1
        } else {
            self.offset[i + 1] - self.offset[i]
        }
    }

    /// Screen pixels whose taps touch any source pixel in `src`.
    fn affected(&self, src: Range<u32>) -> Range<u32> {
        // Both ends of the tap windows are non-decreasing along the axis.
        let mut lo = 0;
        let mut hi = self.first.len();
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.first[mid] + self.tap_count(mid) <= src.start {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let hi = self.first.partition_point(|&f| f < src.end);
        let start = self.screen.start;
        start + lo as u32..start + hi.max(lo) as u32
    }
}

/// Everything that determines the viewport pixels apart from the document pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Geometry {
    pub doc: (u32, u32),
    /// Viewport size in physical pixels.
    pub size: (u32, u32),
    /// Physical pixels per document pixel.
    pub scale: f64,
    /// Document origin in physical pixels relative to the viewport.
    pub origin: (f64, f64),
    pub filter: Filter,
    /// Checkerboard cell edge in physical pixels.
    pub cell: u32,
}

impl Geometry {
    /// Returns `None` when the view cannot place the document (non-finite or
    /// non-positive zoom, non-finite pan): only the background is shown then.
    pub fn new(
        doc: (u32, u32),
        size: (u32, u32),
        zoom: f32,
        pan: (f32, f32),
        scale_factor: f64,
        subpixel: (f64, f64),
    ) -> Option<Self> {
        let scale = f64::from(zoom) * scale_factor;
        let mut origin = (
            f64::from(pan.0) * scale_factor + subpixel.0,
            f64::from(pan.1) * scale_factor + subpixel.1,
        );
        let valid = scale.is_finite()
            && scale > 0.0
            && origin.0.is_finite()
            && origin.1.is_finite()
            && doc.0 > 0
            && doc.1 > 0;
        if !valid {
            return None;
        }
        let filter = if zoom >= 2.0 {
            Filter::Nearest
        } else if (scale - 1.0).abs() < 1e-6 {
            // Physical 1:1. Snapping the origin keeps every pixel crisp.
            origin = (origin.0.round(), origin.1.round());
            Filter::Nearest
        } else if scale < 1.0 {
            Filter::Area
        } else {
            Filter::Bilinear
        };
        Some(Self {
            doc,
            size,
            scale,
            origin,
            filter,
            cell: ((CHECKER_CELL * scale_factor).round().clamp(1.0, 4096.0)) as u32,
        })
    }
}

/// Precomputed taps for one [`Geometry`].
pub(super) struct Layout {
    pub geometry: Geometry,
    pub x: Axis,
    pub y: Axis,
}

impl Layout {
    pub fn new(g: Geometry) -> Self {
        Self {
            geometry: g,
            x: Axis::new(g.scale, g.origin.0, g.doc.0, g.size.0, g.filter),
            y: Axis::new(g.scale, g.origin.1, g.doc.1, g.size.1, g.filter),
        }
    }

    /// Screen pixels that depend on the document rectangle, or `None` if none do.
    pub fn affected(&self, x: Range<u32>, y: Range<u32>) -> Option<PxRect> {
        let (cols, rows) = (self.x.affected(x), self.y.affected(y));
        (!cols.is_empty() && !rows.is_empty()).then_some(PxRect {
            x0: cols.start,
            y0: rows.start,
            x1: cols.end,
            y1: rows.end,
        })
    }

    /// Checkerboard shade at a screen pixel; anchored to the document origin.
    fn checker(&self, x: u32, y: u32) -> [u8; 3] {
        let cell = i64::from(self.geometry.cell);
        let ox = self.geometry.origin.0.floor() as i64;
        let oy = self.geometry.origin.1.floor() as i64;
        let cx = i64::from(x).saturating_sub(ox).div_euclid(cell);
        let cy = i64::from(y).saturating_sub(oy).div_euclid(cell);
        CHECKER[((cx ^ cy) & 1) as usize]
    }

    /// Renders `region` of the viewport into `out` (a `size`-sized RGBA8 buffer) from the
    /// document composite `src` (a `doc`-sized RGBA8 buffer).
    pub fn render(&self, src: &[u8], out: &mut [u8], region: PxRect) {
        if region.area() == 0 {
            return;
        }
        let stride = self.geometry.size.0 as usize * 4;
        let rows = &mut out[region.y0 as usize * stride..region.y1 as usize * stride];
        let draw = |acc: &mut Vec<[f32; 4]>, (i, row): (usize, &mut [u8])| {
            self.render_row(src, row, region.y0 + i as u32, region.x0..region.x1, acc);
        };
        if region.area() < PARALLEL_MIN_PIXELS {
            let mut acc = Vec::new();
            for item in rows.chunks_exact_mut(stride).enumerate() {
                draw(&mut acc, item);
            }
        } else {
            rows.par_chunks_exact_mut(stride)
                .enumerate()
                .for_each_init(Vec::new, draw);
        }
    }

    fn render_row(
        &self,
        src: &[u8],
        row: &mut [u8],
        y: u32,
        cols: Range<u32>,
        acc: &mut Vec<[f32; 4]>,
    ) {
        let inside = if self.y.screen.contains(&y) {
            let start = cols.start.max(self.x.screen.start);
            start..cols.end.min(self.x.screen.end).max(start)
        } else {
            cols.start..cols.start
        };
        let background = |px: &mut [u8]| {
            for p in px.as_chunks_mut::<4>().0 {
                *p = BACKGROUND;
            }
        };
        let byte = |x: u32| x as usize * 4;
        if inside.is_empty() {
            background(&mut row[byte(cols.start)..byte(cols.end)]);
            return;
        }
        background(&mut row[byte(cols.start)..byte(inside.start)]);
        background(&mut row[byte(inside.end)..byte(cols.end)]);
        let line = &mut row[byte(inside.start)..byte(inside.end)];
        match self.geometry.filter {
            Filter::Nearest => self.nearest_row(src, line, y, inside.start),
            Filter::Bilinear | Filter::Area => self.weighted_row(src, line, y, inside.start, acc),
        }
    }

    fn source_row<'s>(&self, src: &'s [u8], sy: u32) -> &'s [[u8; 4]] {
        let stride = self.geometry.doc.0 as usize * 4;
        src[sy as usize * stride..][..stride].as_chunks::<4>().0
    }

    fn nearest_row(&self, src: &[u8], line: &mut [u8], y: u32, x0: u32) {
        let source = self.source_row(src, self.y.first[(y - self.y.screen.start) as usize]);
        let first = &self.x.first[(x0 - self.x.screen.start) as usize..];
        let out = line.as_chunks_mut::<4>().0;
        for (i, (px, &sx)) in out.iter_mut().zip(first).enumerate() {
            let p = source[sx as usize];
            *px = match p[3] {
                255 => p,
                a => {
                    let c = self.checker(x0 + i as u32, y);
                    let mix = |v: u8, c: u8| {
                        let a = u32::from(a);
                        ((u32::from(v) * a + u32::from(c) * (255 - a) + 127) / 255) as u8
                    };
                    [mix(p[0], c[0]), mix(p[1], c[1]), mix(p[2], c[2]), 255]
                }
            };
        }
    }

    fn weighted_row(&self, src: &[u8], line: &mut [u8], y: u32, x0: u32, acc: &mut Vec<[f32; 4]>) {
        let out = line.as_chunks_mut::<4>().0;
        acc.clear();
        acc.resize(out.len(), [0.0; 4]);
        let yi = (y - self.y.screen.start) as usize;
        let xi = (x0 - self.x.screen.start) as usize;
        for (k, &wy) in self.y.taps(yi).iter().enumerate() {
            let source = self.source_row(src, self.y.first[yi] + k as u32);
            for (i, sum) in acc.iter_mut().enumerate() {
                let taps = self.x.taps(xi + i);
                let sx = self.x.first[xi + i] as usize;
                let mut h = [0.0f32; 4];
                for (p, &wx) in source[sx..sx + taps.len()].iter().zip(taps) {
                    // Premultiplied, so transparent pixels never bleed their color.
                    let wa = wx * f32::from(p[3]);
                    h[0] += wa * f32::from(p[0]);
                    h[1] += wa * f32::from(p[1]);
                    h[2] += wa * f32::from(p[2]);
                    h[3] += wa;
                }
                for c in 0..4 {
                    sum[c] += wy * h[c];
                }
            }
        }
        for (i, (px, s)) in out.iter_mut().zip(acc.iter()).enumerate() {
            let c = self.checker(x0 + i as u32, y);
            let see_through = 1.0 - s[3] / 255.0;
            let mix = |v: f32, c: u8| (v / 255.0 + f32::from(c) * see_through + 0.5) as u8;
            *px = [mix(s[0], c[0]), mix(s[1], c[1]), mix(s[2], c[2]), 255];
        }
    }
}

/// Fills the whole buffer with the neutral background.
pub(super) fn fill_background(out: &mut [u8]) {
    for p in out.as_chunks_mut::<4>().0 {
        *p = BACKGROUND;
    }
}

/// Copies `region` between two viewport buffers of width `w`.
pub(super) fn copy_region(src: &[u8], dst: &mut [u8], w: u32, region: PxRect) {
    let stride = w as usize * 4;
    let (a, b) = (region.x0 as usize * 4, region.x1 as usize * 4);
    for y in region.y0 as usize..region.y1 as usize {
        let at = y * stride;
        dst[at + a..at + b].copy_from_slice(&src[at + a..at + b]);
    }
}
