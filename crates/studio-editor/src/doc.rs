//! UI-independent document model: pixels, layers, selection, undo/redo, tools,
//! stickers and redaction. The Slint front-end only forwards input and displays
//! the composite; everything here is unit-testable.

use std::path::PathBuf;

use base64::{Engine as _, engine::general_purpose};
use image::{DynamicImage, Rgba, RgbaImage};
use studio_core::compose::StickerInstance;
use studio_core::redact::{RedactBox, RedactStyle, apply_redactions, redact_brush_dab};
use studio_core::stickers::{self, Sticker, StickerStyle};
use studio_core::transform::SelectionMask;
use studio_core::{
    BlendMode, ComposeDocument, ComposeLayer, FrameCardOptions, GradientKind, HistogramData,
    ImageLayer, ShapeKind, ShapeLayer, TextLayer, TrimMode, TrimResult, add_border_frame,
    auto_trim, clone_stamp_dab, compose_layer_bounds, compute_histogram, draw_gradient,
    flip_layer_horizontal, flip_layer_vertical, magic_wand_mask, remove_background_color,
    render_composition, rotate_layer_90,
};

const MAX_UNDO: usize = 40;
// Bound pixel storage for large canvases while retaining the most recent edit.
const UNDO_PIXEL_BUDGET: usize = 512 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tool {
    Select,
    Pencil,
    #[default]
    Brush,
    Highlighter,
    Airbrush,
    Calligraphy,
    Eraser,
    Fill,
    Picker,
    Text,
    Mosaic,
    Crop,
    Hand,
    Shapes,
    RedactBox,
    RedactBrush,
    Tape,
    Gradient,
    MagicWand,
    Clone,
}

impl Tool {
    pub const ALL: [Tool; 20] = [
        Tool::Select,
        Tool::Pencil,
        Tool::Brush,
        Tool::Highlighter,
        Tool::Airbrush,
        Tool::Calligraphy,
        Tool::Eraser,
        Tool::Fill,
        Tool::Picker,
        Tool::Text,
        Tool::Mosaic,
        Tool::Crop,
        Tool::Hand,
        Tool::Shapes,
        Tool::RedactBox,
        Tool::RedactBrush,
        Tool::Tape,
        Tool::Gradient,
        Tool::MagicWand,
        Tool::Clone,
    ];
    pub fn index(self) -> i32 {
        Self::ALL.iter().position(|t| *t == self).unwrap_or(0) as i32
    }
    pub fn from_index(i: i32) -> Self {
        Self::ALL
            .get(i.max(0) as usize)
            .copied()
            .unwrap_or_default()
    }
    pub fn is_raster(self) -> bool {
        matches!(
            self,
            Tool::Pencil
                | Tool::Brush
                | Tool::Highlighter
                | Tool::Airbrush
                | Tool::Calligraphy
                | Tool::Eraser
                | Tool::Mosaic
        )
    }
}

/// Integer pixel rectangle (x0, y0) inclusive .. (x1, y1) exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IRect {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

impl IRect {
    pub fn around(ax: f32, ay: f32, bx: f32, by: f32, pad: f32, w: u32, h: u32) -> Option<Self> {
        let x0 = (ax.min(bx) - pad).floor().max(0.0) as u32;
        let y0 = (ay.min(by) - pad).floor().max(0.0) as u32;
        let x1 = ((ax.max(bx) + pad).ceil().max(0.0) as u32).min(w);
        let y1 = ((ay.max(by) + pad).ceil().max(0.0) as u32).min(h);
        (x1 > x0 && y1 > y0).then_some(Self { x0, y0, x1, y1 })
    }
    pub fn union(self, o: Self) -> Self {
        Self {
            x0: self.x0.min(o.x0),
            y0: self.y0.min(o.y0),
            x1: self.x1.max(o.x1),
            y1: self.y1.max(o.y1),
        }
    }
    pub fn full(w: u32, h: u32) -> Self {
        Self {
            x0: 0,
            y0: 0,
            x1: w,
            y1: h,
        }
    }
}

/// Selection rectangle in image coordinates (float, may be circle).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Selection {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub circle: bool,
}

impl Selection {
    pub fn from_points(a: (f32, f32), b: (f32, f32), circle: bool, iw: u32, ih: u32) -> Self {
        let cl = |v: f32, m: u32| v.clamp(0.0, m as f32);
        let (x0, x1) = (cl(a.0.min(b.0), iw), cl(a.0.max(b.0), iw));
        let (y0, y1) = (cl(a.1.min(b.1), ih), cl(a.1.max(b.1), ih));
        let (mut w, mut h) = (x1 - x0, y1 - y0);
        if circle {
            let d = w.min(h);
            w = d;
            h = d;
        }
        Self {
            x: x0,
            y: y0,
            w,
            h,
            circle,
        }
    }
    pub fn mask(&self, iw: u32, ih: u32) -> Option<SelectionMask> {
        let x = (self.x.floor().max(0.0) as u32).min(iw.saturating_sub(1));
        let y = (self.y.floor().max(0.0) as u32).min(ih.saturating_sub(1));
        let w = (self.w.ceil().max(1.0) as u32).min(iw - x).max(1);
        let h = (self.h.ceil().max(1.0) as u32).min(ih - y).max(1);
        if self.w < 1.0 || self.h < 1.0 {
            return None;
        }
        Some(if self.circle {
            SelectionMask::Circle {
                x,
                y,
                diameter: w.min(h),
            }
        } else {
            SelectionMask::Rectangle {
                x,
                y,
                width: w,
                height: h,
            }
        })
    }
}

#[derive(Clone)]
pub struct Snapshot {
    image: RgbaImage,
    layers: Vec<ComposeLayer>,
    selected: Option<usize>,
    revision: u64,
    selection: Option<Selection>,
    selection_path: Vec<(f32, f32)>,
    selection_mask: Option<image::GrayImage>,
    boxes: Vec<RedactBox>,
    focused_box: Option<usize>,
}

impl Snapshot {
    fn pixel_bytes(&self) -> usize {
        self.image.len()
            + self.selection_mask.as_ref().map_or(0, |m| m.len())
            + self
                .layers
                .iter()
                .map(|layer| match layer {
                    ComposeLayer::Image(i) => i.image.as_bytes().len(),
                    _ => 0,
                })
                .sum::<usize>()
    }
}

/// Brush/tool settings shared by the UI.
#[derive(Debug, Clone)]
pub struct ToolSettings {
    pub stroke_width: f32,
    pub color1: [u8; 4],
    pub color2: [u8; 4],
    pub shape: ShapeKind,
    pub shape_filled: bool,
    pub fill_tolerance: u8,
    pub redact_color: [u8; 4],
    pub redact_brush_radius: f32,
    pub tape_width: f32,
    pub tape_pattern: usize,
    pub gradient_radial: bool,
    pub wand_tolerance: u8,
    pub wand_contiguous: bool,
    pub clone_source: Option<(f32, f32)>,
    pub clone_hardness: f32,
}

impl Default for ToolSettings {
    fn default() -> Self {
        Self {
            stroke_width: 4.0,
            color1: [0, 0, 0, 255],
            color2: [255, 255, 255, 255],
            shape: ShapeKind::Rectangle,
            shape_filled: false,
            fill_tolerance: 16,
            redact_color: [0, 0, 0, 255],
            redact_brush_radius: 12.0,
            tape_width: 36.0,
            tape_pattern: 0,
            gradient_radial: false,
            wand_tolerance: 24,
            wand_contiguous: true,
            clone_source: None,
            clone_hardness: 0.75,
        }
    }
}

pub struct Doc {
    pub image: RgbaImage,
    pub original: RgbaImage,
    pub layers: Vec<ComposeLayer>,
    pub selected: Option<usize>,
    pub selection: Option<Selection>,
    pub selection_path: Vec<(f32, f32)>,
    pub selection_mask: Option<image::GrayImage>,
    pub path: Option<PathBuf>,
    pub source_metadata: Option<studio_core::metadata::SourceMetadata>,
    pub font_bytes: Option<Vec<u8>>,
    pub boxes: Vec<RedactBox>,
    /// Single editing target, separate from each box's apply-redaction checkbox.
    pub focused_box: Option<usize>,
    pub library: Vec<Sticker>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    revision: u64,
    next_revision: u64,
    saved_revision: u64,
    /// Layers rendered over a transparent canvas (cached until layers change).
    overlay: Option<RgbaImage>,
    overlay_dirty: bool,
    /// Region of the composite that must be refreshed on screen.
    pub dirty: Option<IRect>,
    /// The canvas size changed (UI must reallocate its pixel buffer).
    pub resized: bool,
}

impl Doc {
    pub fn new(w: u32, h: u32) -> Self {
        let image = RgbaImage::from_pixel(w.max(1), h.max(1), Rgba([255, 255, 255, 255]));
        Self {
            original: image.clone(),
            image,
            layers: Vec::new(),
            selected: None,
            selection: None,
            selection_path: Vec::new(),
            selection_mask: None,
            path: None,
            source_metadata: None,
            font_bytes: None,
            boxes: Vec::new(),
            focused_box: None,
            library: stickers::library(),
            undo: Vec::new(),
            redo: Vec::new(),
            revision: 0,
            next_revision: 0,
            saved_revision: 0,
            overlay: None,
            overlay_dirty: true,
            dirty: None,
            resized: true,
        }
    }

    pub fn width(&self) -> u32 {
        self.image.width()
    }
    pub fn height(&self) -> u32 {
        self.image.height()
    }

    /// Replace the whole document with an image (open file / paste / new canvas).
    pub fn load(&mut self, image: DynamicImage, path: Option<PathBuf>) {
        self.image = image.to_rgba8();
        self.original = self.image.clone();
        self.layers.clear();
        self.selected = None;
        self.selection = None;
        self.selection_path.clear();
        self.selection_mask = None;
        self.boxes.clear();
        self.focused_box = None;
        self.undo.clear();
        self.redo.clear();
        self.path = path;
        self.source_metadata = None;
        self.invalidate_all();
        self.mark_saved();
    }

    pub fn invalidate_all(&mut self) {
        self.overlay_dirty = true;
        self.resized = true;
        self.mark(IRect::full(self.width(), self.height()));
    }

    pub fn layers_changed(&mut self) {
        self.overlay_dirty = true;
        self.mark(IRect::full(self.width(), self.height()));
    }

    fn mark(&mut self, r: IRect) {
        self.next_revision += 1;
        self.revision = self.next_revision;
        self.dirty = Some(match self.dirty {
            Some(d) => d.union(r),
            None => r,
        });
    }

    // ------------------------------------------------------------ history

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            image: self.image.clone(),
            layers: self.layers.clone(),
            selected: self.selected,
            revision: self.revision,
            selection: self.selection,
            selection_path: self.selection_path.clone(),
            selection_mask: self.selection_mask.clone(),
            boxes: self.boxes.clone(),
            focused_box: self.focused_box,
        }
    }

    /// Record the current state before a modification.
    pub fn checkpoint(&mut self) {
        self.record_edit(self.snapshot());
    }

    fn record_edit(&mut self, before: Snapshot) {
        self.redo.clear();
        self.undo.push(before);
        let mut bytes = 0usize;
        let keep = self
            .undo
            .iter()
            .rev()
            .take(MAX_UNDO)
            .take_while(|s| {
                bytes = bytes.saturating_add(s.pixel_bytes());
                bytes <= UNDO_PIXEL_BUDGET
            })
            .count()
            .max(1);
        self.undo.drain(..self.undo.len() - keep);
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_modified(&self) -> bool {
        self.revision != self.saved_revision
    }

    pub fn mark_saved(&mut self) {
        self.saved_revision = self.revision;
    }

    fn restore(&mut self, s: Snapshot) {
        let resized = s.image.dimensions() != self.image.dimensions();
        self.image = s.image;
        self.layers = s.layers;
        self.selected = s.selected.filter(|i| *i < self.layers.len());
        self.selection = s.selection;
        self.selection_path = s.selection_path;
        self.selection_mask = s.selection_mask;
        self.boxes = s.boxes;
        self.focused_box = s.focused_box.filter(|i| *i < self.boxes.len());
        self.overlay_dirty = true;
        self.resized |= resized;
        self.mark(IRect::full(self.width(), self.height()));
        self.revision = s.revision;
    }

    pub fn undo(&mut self) -> bool {
        let Some(s) = self.undo.pop() else {
            return false;
        };
        self.redo.push(self.snapshot());
        self.restore(s);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(s) = self.redo.pop() else {
            return false;
        };
        self.undo.push(self.snapshot());
        self.restore(s);
        true
    }

    pub fn begin_gesture(&self) -> Snapshot {
        self.snapshot()
    }

    pub fn cancel_gesture(&mut self, before: Snapshot) {
        self.restore(before);
    }

    pub fn commit_gesture(&mut self, before: Snapshot) {
        if before.revision == self.revision && before.boxes == self.boxes {
            return;
        }
        self.record_edit(before);
    }

    // ------------------------------------------------------------ compositing

    fn ensure_overlay(&mut self) {
        if !self.overlay_dirty
            && self
                .overlay
                .as_ref()
                .is_some_and(|o| o.dimensions() == self.image.dimensions())
        {
            return;
        }
        self.refresh_stickers();
        self.overlay = if self.layers.iter().any(|l| l.is_visible()) {
            let transparent = DynamicImage::ImageRgba8(RgbaImage::new(self.width(), self.height()));
            let doc = ComposeDocument {
                background: transparent,
                layers: self.layers.clone(),
            };
            Some(render_composition(&doc, self.font_bytes.as_deref()).to_rgba8())
        } else {
            None
        };
        self.overlay_dirty = false;
    }

    /// Re-rasterize sticker layers whose size/style changed.
    pub fn refresh_stickers(&mut self) {
        for layer in &mut self.layers {
            if let ComposeLayer::Image(img) = layer
                && let Some(inst) = &mut img.sticker
            {
                let key = (img.width.max(1), img.height.max(1), inst.style);
                if inst.rendered != Some(key)
                    && let Some(s) = stickers::find(&self.library, &inst.id)
                {
                    img.image = stickers::render_sticker(s, &inst.style, key.0, key.1);
                    inst.rendered = Some(key);
                }
            }
        }
    }

    /// Write the composite (image + layers) for `r` into an RGBA8 buffer of the
    /// canvas size. Only the dirty rectangle is recomputed.
    pub fn composite_into(&mut self, buf: &mut [u8], r: IRect) {
        // Paint layers need no resampling. Blend only the touched rows, without
        // allocating or rerendering a full-size overlay on each pointer move.
        if self.layers.iter().filter(|l| l.is_visible()).all(|l| {
            matches!(l,
            ComposeLayer::Image(i) if i.sticker.is_none() && i.image.as_rgba8().is_some()
                && i.width == i.image.width() && i.height == i.image.height())
        }) {
            self.overlay = None;
            let stride = self.width() as usize * 4;
            for y in r.y0..r.y1 {
                let start = y as usize * stride + r.x0 as usize * 4;
                let end = y as usize * stride + r.x1 as usize * 4;
                buf[start..end].copy_from_slice(&self.image.as_raw()[start..end]);
            }
            for layer in &self.layers {
                let ComposeLayer::Image(l) = layer else {
                    continue;
                };
                if !l.visible || l.opacity.is_nan() || l.opacity <= 0.0 {
                    continue;
                }
                let Some(src) = l.image.as_rgba8() else {
                    continue;
                };
                let x0 = r.x0.max(l.x.max(0) as u32);
                let x1 = r.x1.min(l.x.saturating_add_unsigned(l.width).max(0) as u32);
                let y0 = r.y0.max(l.y.max(0) as u32);
                let y1 =
                    r.y1.min(l.y.saturating_add_unsigned(l.height).max(0) as u32);
                for y in y0..y1 {
                    for x in x0..x1 {
                        let pixel =
                            src.get_pixel(x.wrapping_sub_signed(l.x), y.wrapping_sub_signed(l.y));
                        if pixel[3] == 0 {
                            continue;
                        }
                        let offset = y as usize * stride + x as usize * 4;
                        let dst = <Rgba<u8> as image::Pixel>::from_slice_mut(
                            &mut buf[offset..offset + 4],
                        );
                        studio_core::compose::blend_pixel_mode(
                            dst,
                            pixel,
                            l.opacity.min(1.0),
                            l.blend_mode,
                        );
                    }
                }
            }
            return;
        }
        if self
            .layers
            .iter()
            .any(|l| l.is_visible() && l.blend_mode() != BlendMode::Normal)
        {
            self.refresh_stickers();
            let flat = self.flattened().to_rgba8();
            let w = self.width() as usize;
            for y in r.y0..r.y1 {
                let row = y as usize * w;
                for x in r.x0..r.x1 {
                    let i = (row + x as usize) * 4;
                    buf[i..i + 4].copy_from_slice(&flat.get_pixel(x, y).0);
                }
            }
            return;
        }
        self.ensure_overlay();
        let w = self.width() as usize;
        for y in r.y0..r.y1 {
            let row = y as usize * w;
            for x in r.x0..r.x1 {
                let i = (row + x as usize) * 4;
                let mut p = self.image.get_pixel(x, y).0;
                if let Some(o) = &self.overlay {
                    p = over(p, o.get_pixel(x, y).0);
                }
                buf[i..i + 4].copy_from_slice(&p);
            }
        }
    }

    /// Full-quality flattened output (used for export and redaction).
    pub fn flattened(&self) -> DynamicImage {
        let bg = DynamicImage::ImageRgba8(self.image.clone());
        if self.layers.is_empty() {
            return bg;
        }
        let mut layers = self.layers.clone();
        for l in &mut layers {
            if let ComposeLayer::Image(img) = l
                && let Some(inst) = &img.sticker
                && let Some(s) = stickers::find(&self.library, &inst.id)
                && inst.rendered != Some((img.width, img.height, inst.style))
            {
                img.image =
                    stickers::render_sticker(s, &inst.style, img.width.max(1), img.height.max(1));
            }
        }
        render_composition(
            &ComposeDocument {
                background: bg,
                layers,
            },
            self.font_bytes.as_deref(),
        )
    }

    /// Returns true if the flattened document currently contains any non-opaque pixel (`alpha < 255`).
    pub fn has_alpha_pixels(&self) -> bool {
        if !self.image.pixels().any(|p| p.0[3] < 255) {
            return false;
        }
        if !self.layers.iter().any(|l| l.is_visible()) {
            return true;
        }
        self.flattened().to_rgba8().pixels().any(|p| p.0[3] < 255)
    }

    pub fn sample(&self, x: f32, y: f32) -> Option<[u8; 4]> {
        let (x, y) = (x.floor(), y.floor());
        (x >= 0.0 && y >= 0.0 && (x as u32) < self.width() && (y as u32) < self.height())
            .then(|| self.image.get_pixel(x as u32, y as u32).0)
    }

    // ------------------------------------------------------------ painting

    /// Ordinary image layers keep painted pixels editable in v2 projects.
    pub fn add_paint_layer(&mut self, name: String) {
        let mut layer = ImageLayer::new(name, DynamicImage::new_rgba8(self.width(), self.height()));
        layer.x = 0;
        layer.y = 0;
        self.push_layer(ComposeLayer::Image(layer));
    }

    /// No selection means the base. Never silently redirect an invalid target to it.
    pub fn can_paint(&self) -> bool {
        self.selected.is_none_or(|i| {
            matches!(self.layers.get(i),
            Some(ComposeLayer::Image(l)) if l.visible && l.opacity > 0.0 && l.sticker.is_none()
                && l.width > 0 && l.height > 0)
        })
    }

    fn paint_point(&self, (x, y): (f32, f32)) -> (f32, f32) {
        if let Some(ComposeLayer::Image(l)) = self.selected.and_then(|i| self.layers.get(i)) {
            (
                (x - l.x as f32) * l.image.width() as f32 / l.width as f32,
                (y - l.y as f32) * l.image.height() as f32 / l.height as f32,
            )
        } else {
            (x, y)
        }
    }

    fn paint_pixels(&mut self) -> Option<&mut RgbaImage> {
        let Some(i) = self.selected else {
            return Some(&mut self.image);
        };
        let ComposeLayer::Image(l) = self.layers.get_mut(i)? else {
            return None;
        };
        if l.image.as_rgba8().is_none() {
            l.image = DynamicImage::ImageRgba8(l.image.to_rgba8());
        }
        self.overlay_dirty = true;
        l.image.as_mut_rgba8()
    }

    pub fn begin_tape_stroke(&mut self) {
        let image = DynamicImage::ImageRgba8(RgbaImage::new(self.width(), self.height()));
        let mut layer = ImageLayer::new("Tape".into(), image);
        layer.x = 0;
        layer.y = 0;
        self.layers.push(ComposeLayer::Image(layer));
        self.selected = None;
        self.layers_changed();
    }

    pub fn finish_tape_stroke(&mut self) {
        if let Some(ComposeLayer::Image(layer)) = self.layers.last_mut()
            && let Some(image) = layer.image.as_rgba8()
        {
            let (mut x0, mut y0, mut x1, mut y1) = (image.width(), image.height(), 0, 0);
            for (x, y, pixel) in image.enumerate_pixels() {
                if pixel.0[3] != 0 {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x + 1);
                    y1 = y1.max(y + 1);
                }
            }
            if x1 > x0 && y1 > y0 {
                let cropped = image::imageops::crop_imm(image, x0, y0, x1 - x0, y1 - y0).to_image();
                layer.x = x0 as i32;
                layer.y = y0 as i32;
                layer.width = cropped.width();
                layer.height = cropped.height();
                layer.image = DynamicImage::ImageRgba8(cropped);
            }
            self.layers_changed();
        }
    }

    /// Apply one raster stroke segment. Returns false for non-raster tools.
    pub fn stroke(
        &mut self,
        tool: Tool,
        from: (f32, f32),
        to: (f32, f32),
        secondary: bool,
        s: &ToolSettings,
    ) -> bool {
        use studio_core::drawing as d;
        if tool == Tool::Tape {
            if let Some(ComposeLayer::Image(layer)) = self.layers.last_mut()
                && let Some(image) = layer.image.as_mut_rgba8()
            {
                crate::tape::draw_segment(image, from, to, s.tape_width, s.tape_pattern);
                self.layers_changed();
                return true;
            }
            return false;
        }
        let canvas_from = from;
        let canvas_to = to;
        let on_layer = self.selected.is_some() && tool.is_raster() && tool != Tool::Mosaic;
        let mut scale = 1.0;
        let mut scaled = false;
        let (from, to) = if on_layer {
            if !self.can_paint() {
                return false;
            }
            let Some(ComposeLayer::Image(l)) = self.selected.and_then(|i| self.layers.get(i))
            else {
                return false;
            };
            scale = (l.image.width() as f32 / l.width as f32)
                .min(l.image.height() as f32 / l.height as f32);
            scaled = l.width != l.image.width() || l.height != l.image.height();
            let Some((from, to)) = clip_segment(from, to, self.width(), self.height(), 0.) else {
                return false;
            };
            let (a, b) = (self.paint_point(from), self.paint_point(to));
            // Clip in source space before calling line tools, even for tiny, scaled layers.
            let Some(segment) = clip_segment(
                a,
                b,
                l.image.width(),
                l.image.height(),
                (s.stroke_width * scale * 1.5).clamp(4.0, 256.0),
            ) else {
                return false;
            };
            segment
        } else {
            (from, to)
        };
        let pixel = |v: f32| {
            if on_layer {
                v.floor() as i32
            } else {
                v.round() as i32
            }
        };
        let (x0, y0, x1, y1) = (pixel(from.0), pixel(from.1), pixel(to.0), pixel(to.1));
        let color = Rgba(if on_layer && tool == Tool::Eraser {
            [0; 4]
        } else if secondary || tool == Tool::Eraser {
            s.color2
        } else {
            s.color1
        });
        let width = (s.stroke_width * scale).clamp(1.0, 512.0);
        let r = width / 2.0;
        let img = if on_layer {
            let Some(img) = self.paint_pixels() else {
                return false;
            };
            img
        } else {
            &mut self.image
        };
        let pad = match tool {
            Tool::Pencil => {
                d::draw_pencil_line(img, x0, y0, x1, y1, color);
                2.0
            }
            Tool::Brush => {
                d::draw_brush_stroke(img, x0, y0, x1, y1, r, color);
                r + 2.0
            }
            Tool::Highlighter => {
                d::draw_highlighter_stroke(img, x0, y0, x1, y1, r, color, 128);
                r + 2.0
            }
            Tool::Airbrush => {
                let ar = (width * 1.5).clamp(4.0, 64.0);
                d::draw_airbrush(img, x1, y1, ar, 25, color);
                ar + 2.0
            }
            Tool::Calligraphy => {
                let cw = (width * 1.5).clamp(3.0, 64.0);
                d::draw_calligraphy_stroke(img, x0, y0, x1, y1, cw, 45.0, color);
                cw + 2.0
            }
            Tool::Eraser => {
                d::draw_eraser(img, x0, y0, x1, y1, r, color);
                r + 2.0
            }
            Tool::Mosaic => {
                let block = (s.stroke_width as u32).clamp(4, 32);
                let bs = block * 3;
                let rx = (x1.max(0) as u32).saturating_sub(bs / 2);
                let ry = (y1.max(0) as u32).saturating_sub(bs / 2);
                d::apply_mosaic_region(img, rx, ry, bs, bs, block);
                // mosaic snaps to the box it touched
                if let Some(rect) = IRect::around(
                    rx as f32,
                    ry as f32,
                    (rx + bs) as f32,
                    (ry + bs) as f32,
                    1.0,
                    self.image.width(),
                    self.image.height(),
                ) {
                    self.mark(rect);
                }
                return true;
            }
            Tool::RedactBrush => {
                let rr = s.redact_brush_radius;
                let steps = (((to.0 - from.0).hypot(to.1 - from.1)) / (rr * 0.4).max(1.0))
                    .ceil()
                    .max(1.0) as usize;
                for i in 0..=steps {
                    let t = i as f32 / steps as f32;
                    redact_brush_dab(
                        img,
                        from.0 + (to.0 - from.0) * t,
                        from.1 + (to.1 - from.1) * t,
                        rr,
                        s.redact_color,
                    );
                }
                rr + 2.0
            }
            _ => return false,
        };
        if scaled {
            // Resampling can affect pixels beyond the native brush footprint.
            self.layers_changed();
        } else if let Some(rect) = IRect::around(
            canvas_from.0,
            canvas_from.1,
            canvas_to.0,
            canvas_to.1,
            pad,
            self.width(),
            self.height(),
        ) {
            self.mark(rect);
        }
        true
    }

    pub fn flood_fill(&mut self, x: f32, y: f32, color: [u8; 4], tolerance: u8) -> bool {
        if !self.can_paint() || self.sample(x, y).is_none() {
            return false;
        }
        let (x, y) = self.paint_point((x, y));
        if let Some(ComposeLayer::Image(l)) = self.selected.and_then(|i| self.layers.get(i))
            && (x < 0.0 || y < 0.0 || x >= l.image.width() as f32 || y >= l.image.height() as f32)
        {
            return false;
        }
        self.checkpoint();
        let Some(img) = self.paint_pixels() else {
            return false;
        };
        studio_core::drawing::flood_fill(img, x as u32, y as u32, Rgba(color), tolerance);
        self.mark(IRect::full(self.width(), self.height()));
        true
    }

    // ------------------------------------------------------------ whole-image ops

    /// Apply an image→image filter, limited to the selection if there is one.
    pub fn apply_filter(&mut self, f: impl FnOnce(&DynamicImage) -> DynamicImage) {
        self.checkpoint();
        let src = DynamicImage::ImageRgba8(self.image.clone());
        let edited = f(&src);
        let out = if edited.width() == src.width() && edited.height() == src.height() {
            if self.selection_mask.is_some()
                || (self.selection.is_some() && !self.selection_path.is_empty())
            {
                let mut out = src.to_rgba8();
                let changed = edited.to_rgba8();
                let bitmap = self.selection_bitmap();
                for (x, y, pixel) in out.enumerate_pixels_mut() {
                    if bitmap.get_pixel(x, y).0[0] != 0 {
                        *pixel = *changed.get_pixel(x, y);
                    }
                }
                DynamicImage::ImageRgba8(out)
            } else if let Some(m) = self
                .selection
                .and_then(|s| s.mask(self.width(), self.height()))
            {
                studio_core::transform::apply_selection_mask(&src, &edited, m)
            } else {
                edited
            }
        } else {
            edited
        };
        self.set_image(out.to_rgba8());
    }

    /// Geometry ops apply to the visible composition. The UI confirms flattening
    /// first; undo restores the original editable layers in one step.
    pub fn apply_transform(&mut self, f: impl FnOnce(&DynamicImage) -> DynamicImage) {
        self.checkpoint();
        let out = f(&self.flattened()).to_rgba8();
        self.layers.clear();
        self.selected = None;
        self.boxes.clear();
        self.focused_box = None;
        self.overlay_dirty = true;
        self.selection = None;
        self.selection_path.clear();
        self.selection_mask = None;
        self.set_image(out);
    }

    fn set_image(&mut self, img: RgbaImage) {
        if img.dimensions() != self.image.dimensions() {
            self.resized = true;
            self.overlay_dirty = true;
        }
        self.image = img;
        self.mark(IRect::full(self.width(), self.height()));
    }

    /// Clear any active rectangular, circular, freehand, or magic-wand selection.
    pub fn clear_selection(&mut self) {
        self.selection = None;
        self.selection_path.clear();
        self.selection_mask = None;
        self.mark(IRect::full(self.width(), self.height()));
    }

    /// Select pixels matching the color at `(x, y)` into `selection_mask` and its
    /// tight bounding box into `selection`.
    pub fn magic_wand_select(&mut self, x: f32, y: f32, tolerance: u8, contiguous: bool) -> bool {
        self.checkpoint();
        if !x.is_finite()
            || !y.is_finite()
            || x < 0.0
            || y < 0.0
            || x >= self.width() as f32
            || y >= self.height() as f32
        {
            self.clear_selection();
            return false;
        }
        let mask = magic_wand_mask(
            &DynamicImage::ImageRgba8(self.image.clone()),
            x.floor() as u32,
            y.floor() as u32,
            tolerance,
            contiguous,
        );
        if let Some(sel) = mask_bounding_selection(&mask) {
            self.selection = Some(sel);
            self.selection_path.clear();
            self.selection_mask = Some(mask);
            self.mark(IRect::full(self.width(), self.height()));
            true
        } else {
            self.clear_selection();
            false
        }
    }

    /// Test a pixel centre against the current selection, including freehand paths and masks.
    pub fn selection_contains(&self, x: u32, y: u32) -> bool {
        if let Some(mask) = &self.selection_mask {
            return x < mask.width() && y < mask.height() && mask.get_pixel(x, y).0[0] != 0;
        }
        let Some(sel) = self.selection else {
            return false;
        };
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        if !self.selection_path.is_empty() {
            let points = &self.selection_path;
            let mut inside = false;
            let mut prev = points[points.len() - 1];
            for &point in points {
                if (point.1 > py) != (prev.1 > py)
                    && px < (prev.0 - point.0) * (py - point.1) / (prev.1 - point.1) + point.0
                {
                    inside = !inside;
                }
                prev = point;
            }
            inside
        } else if sel.circle {
            let r = sel.w / 2.0;
            let (dx, dy) = (px - sel.x - r, py - sel.y - r);
            dx * dx + dy * dy <= r * r
        } else {
            px >= sel.x && py >= sel.y && px < sel.x + sel.w && py < sel.y + sel.h
        }
    }

    /// Rasterize freehand paths by scanline, avoiding a polygon test per pixel.
    pub fn selection_bitmap(&self) -> image::GrayImage {
        let mut bitmap = image::GrayImage::new(self.width(), self.height());
        if let Some(mask) = &self.selection_mask {
            if mask.dimensions() == (self.width(), self.height()) {
                return mask.clone();
            }
            for y in 0..self.height().min(mask.height()) {
                for x in 0..self.width().min(mask.width()) {
                    bitmap.put_pixel(x, y, *mask.get_pixel(x, y));
                }
            }
            return bitmap;
        }
        if self.selection_path.is_empty() {
            for (x, y, pixel) in bitmap.enumerate_pixels_mut() {
                if self.selection_contains(x, y) {
                    *pixel = image::Luma([255]);
                }
            }
        } else {
            let points = &self.selection_path;
            for y in 0..self.height() {
                let py = y as f32 + 0.5;
                let mut crossings = Vec::new();
                let mut prev = points[points.len() - 1];
                for &point in points {
                    if (point.1 > py) != (prev.1 > py) {
                        crossings.push(
                            (prev.0 - point.0) * (py - point.1) / (prev.1 - point.1) + point.0,
                        );
                    }
                    prev = point;
                }
                crossings.sort_by(f32::total_cmp);
                for pair in crossings.as_chunks::<2>().0 {
                    let start = (pair[0] - 0.5).ceil().max(0.0) as u32;
                    let end = ((pair[1] - 0.5).ceil().max(0.0) as u32).min(self.width());
                    for x in start.min(self.width())..end {
                        bitmap.put_pixel(x, y, image::Luma([255]));
                    }
                }
            }
        }
        bitmap
    }

    /// Mosaic the visible selection, sampling only covered, visible pixels.
    /// A zero block size chooses roughly ten blocks across the shorter side.
    pub fn mosaic_selection(&mut self, block_size: u32) -> bool {
        if block_size == 1 || (self.selection.is_none() && self.selection_mask.is_none()) {
            return false;
        }
        let mask = self.selection_bitmap();
        let Some(bounds) = mask_bounding_selection(&mask) else {
            return false;
        };
        let (x, y, w, h) = (
            bounds.x as u32,
            bounds.y as u32,
            bounds.w as u32,
            bounds.h as u32,
        );
        let size = if block_size == 0 {
            w.min(h).div_ceil(10).clamp(2, 64)
        } else {
            block_size.clamp(2, 64)
        };
        let mut out = self.flattened().into_rgba8();
        let mut changed = false;
        for by in (y..y + h).step_by(size as usize) {
            for bx in (x..x + w).step_by(size as usize) {
                let rows = by..by.saturating_add(size).min(y + h);
                let cols = bx..bx.saturating_add(size).min(x + w);
                let mut sum = [0u32; 3];
                let mut weight = 0;
                for py in rows.clone() {
                    for px in cols.clone() {
                        if mask.get_pixel(px, py)[0] != 0 {
                            let p = out.get_pixel(px, py);
                            let alpha = u32::from(p[3]);
                            weight += alpha;
                            for (total, &channel) in sum.iter_mut().zip(&p.0) {
                                *total += u32::from(channel) * alpha;
                            }
                        }
                    }
                }
                if weight == 0 {
                    continue;
                }
                let rgb = sum.map(|total| ((total + weight / 2) / weight) as u8);
                for py in rows {
                    for px in cols.clone() {
                        let p = out.get_pixel_mut(px, py);
                        if mask.get_pixel(px, py)[0] != 0 && p[3] != 0 && p.0[..3] != rgb {
                            p.0[..3].copy_from_slice(&rgb);
                            changed = true;
                        }
                    }
                }
            }
        }
        if changed {
            self.checkpoint();
            self.layers.clear();
            self.selected = None;
            self.overlay_dirty = true;
            self.set_image(out);
        }
        changed
    }

    /// Keep the selection or remove it from the visible composition. Masked
    /// operations flatten layers so transparent pixels cannot reveal them.
    pub fn crop_selection(&mut self, remove: bool) -> bool {
        let Some(sel) = self.selection.or_else(|| {
            self.selection_mask
                .as_ref()
                .and_then(mask_bounding_selection)
        }) else {
            return false;
        };
        let Some(SelectionMask::Rectangle {
            x,
            y,
            width,
            height,
        }) = (Selection {
            circle: false,
            ..sel
        })
        .mask(self.width(), self.height())
        else {
            return false;
        };
        self.checkpoint();
        if !remove && !sel.circle && self.selection_path.is_empty() && self.selection_mask.is_none()
        {
            let cropped = image::imageops::crop_imm(&self.image, x, y, width, height).to_image();
            for layer in &mut self.layers {
                move_layer(layer, -(x as i32), -(y as i32));
            }
            for b in &mut self.boxes {
                b.x -= x as i32;
                b.y -= y as i32;
            }
            self.overlay_dirty = true;
            self.set_image(cropped);
        } else {
            let mut out = self.flattened().to_rgba8();
            let bitmap = self.selection_bitmap();
            for py in 0..out.height() {
                for px in 0..out.width() {
                    if (bitmap.get_pixel(px, py).0[0] != 0) == remove {
                        out.put_pixel(px, py, Rgba([0, 0, 0, 0]));
                    }
                }
            }
            if !remove {
                out = image::imageops::crop_imm(&out, x, y, width, height).to_image();
            }
            self.layers.clear();
            self.selected = None;
            self.boxes.clear();
            self.focused_box = None;
            self.overlay_dirty = true;
            self.set_image(out);
        }
        self.selection = None;
        self.selection_path.clear();
        self.selection_mask = None;
        true
    }

    pub fn crop_to_selection(&mut self) -> bool {
        self.crop_selection(false)
    }

    /// Apply a linear or radial gradient on the base image, clipped to any active selection.
    pub fn apply_gradient(
        &mut self,
        a: (f32, f32),
        b: (f32, f32),
        color1: [u8; 4],
        color2: [u8; 4],
        radial: bool,
    ) {
        self.checkpoint();
        let mask = (self.selection.is_some() || self.selection_mask.is_some())
            .then(|| self.selection_bitmap());
        let kind = if radial {
            GradientKind::Radial
        } else {
            GradientKind::Linear
        };
        draw_gradient(
            &mut self.image,
            a.0,
            a.1,
            b.0,
            b.1,
            Rgba(color1),
            Rgba(color2),
            kind,
            mask.as_ref(),
        );
        self.mark(IRect::full(self.width(), self.height()));
    }

    /// Stamp one circular clone dab from `src` to `dst` onto the base image.
    pub fn clone_dab(&mut self, src: (f32, f32), dst: (f32, f32), radius: f32, hardness: f32) {
        if !radius.is_finite() || radius <= 0.0 {
            return;
        }
        clone_stamp_dab(
            &mut self.image,
            src.0.round() as i32,
            src.1.round() as i32,
            dst.0.round() as i32,
            dst.1.round() as i32,
            radius,
            hardness,
        );
        if let Some(rect) = IRect::around(
            dst.0,
            dst.1,
            dst.0,
            dst.1,
            radius + 2.0,
            self.width(),
            self.height(),
        ) {
            self.mark(rect);
        }
    }

    /// Compute RGB and BT.709 luminance histogram of the flattened composition.
    pub fn compute_histogram(&self) -> HistogramData {
        compute_histogram(&self.flattened())
    }

    /// Remove background pixels matching `target` via selection-aware `apply_filter`.
    pub fn apply_remove_background(
        &mut self,
        target: [u8; 3],
        tolerance: f32,
        feather: f32,
        edge_connected: bool,
    ) {
        self.apply_filter(|img| {
            remove_background_color(img, target, tolerance, feather, edge_connected)
        });
    }

    /// Trim uniform or transparent borders from the flattened document in one undoable step.
    pub fn apply_auto_trim(&mut self, mode: TrimMode) -> TrimResult {
        let mut result = TrimResult {
            x: 0,
            y: 0,
            width: self.width(),
            height: self.height(),
        };
        self.apply_transform(|img| {
            let (trimmed, res) = auto_trim(img, mode);
            result = res;
            trimmed
        });
        result
    }

    /// Wrap the flattened document in a rounded border/shadow card frame.
    pub fn apply_frame_card(&mut self, opts: FrameCardOptions) {
        self.apply_transform(|img| add_border_frame(img, opts));
    }

    /// Resize the canvas (not the pixels), filling new area with colour 2.
    pub fn resize_canvas(&mut self, w: u32, h: u32, bg: [u8; 4]) {
        if w == 0 || h == 0 || (w, h) == self.image.dimensions() {
            return;
        }
        self.checkpoint();
        let out = studio_core::canvas_resize(&self.image, w, h, Rgba(bg));
        self.set_image(out);
    }

    pub fn reset_to_original(&mut self) {
        self.checkpoint();
        self.layers.clear();
        self.selected = None;
        self.overlay_dirty = true;
        let o = self.original.clone();
        self.set_image(o);
    }

    pub fn flatten(&mut self) {
        if self.layers.is_empty() {
            return;
        }
        self.checkpoint();
        let flat = self.flattened().to_rgba8();
        self.layers.clear();
        self.selected = None;
        self.overlay_dirty = true;
        self.set_image(flat);
    }

    // ------------------------------------------------------------ layers

    pub fn layer_bounds(&self, i: usize) -> Option<(f32, f32, f32, f32)> {
        let l = self.layers.get(i)?;
        let b = compose_layer_bounds(l, self.font_bytes.as_deref());
        Some((b.x as f32, b.y as f32, b.width as f32, b.height as f32))
    }

    pub fn hit_test(&self, x: f32, y: f32) -> Option<usize> {
        (0..self.layers.len()).rev().find(|&i| {
            self.layers[i].is_visible()
                && self.layer_bounds(i).is_some_and(|(bx, by, bw, bh)| {
                    if !(x >= bx && y >= by && x < bx + bw && y < by + bh) {
                        return false;
                    }
                    if let ComposeLayer::Image(l) = &self.layers[i]
                        && l.sticker.is_none()
                        && let Some(img) = l.image.as_rgba8()
                    {
                        let px = ((x - bx) * img.width() as f32 / bw) as u32;
                        let py = ((y - by) * img.height() as f32 / bh) as u32;
                        return l.opacity > 0.
                            && img.get_pixel_checked(px, py).is_some_and(|p| p[3] != 0);
                    }
                    true
                })
        })
    }

    /// Is (x, y) on the bottom-right resize handle of the selected image/sticker layer?
    pub fn on_resize_handle(&self, x: f32, y: f32, tolerance: f32) -> bool {
        let Some(i) = self.selected else { return false };
        let Some(ComposeLayer::Image(l)) = self.layers.get(i) else {
            return false;
        };
        let (cx, cy) = (
            (l.x + l.width as i32) as f32,
            (l.y + l.height as i32) as f32,
        );
        (x - cx).abs() <= tolerance && (y - cy).abs() <= tolerance
    }

    pub fn move_selected(&mut self, dx: i32, dy: i32) {
        if let Some(i) = self.selected
            && let Some(l) = self.layers.get_mut(i)
        {
            move_layer(l, dx, dy);
            self.layers_changed();
        }
    }

    /// A keyboard move is its own undoable edit (pointer drags checkpoint once).
    pub fn nudge_selected(&mut self, dx: i32, dy: i32) -> bool {
        if (dx == 0 && dy == 0) || self.selected.is_none_or(|i| i >= self.layers.len()) {
            return false;
        }
        self.checkpoint();
        self.move_selected(dx, dy);
        true
    }

    /// Resize the selected image layer so its bottom-right corner is at (x, y), keeping aspect.
    pub fn resize_selected_to(&mut self, x: f32, aspect: f32) {
        if let Some(i) = self.selected
            && let Some(ComposeLayer::Image(l)) = self.layers.get_mut(i)
        {
            let w = (x - l.x as f32).max(8.0);
            l.width = w.round() as u32;
            l.height = (w * aspect).round().max(1.0) as u32;
            self.layers_changed();
        }
    }

    pub fn push_layer(&mut self, layer: ComposeLayer) {
        self.checkpoint();
        self.layers.push(layer);
        self.selected = Some(self.layers.len() - 1);
        self.focused_box = None;
        self.layers_changed();
    }

    pub fn add_text(&mut self, x: f32, y: f32, name: String) {
        let layer = TextLayer {
            name,
            x: x.round().max(0.0) as i32,
            y: y.round().max(0.0) as i32,
            font_size: (self.height() as f32 / 12.0).clamp(24.0, 96.0),
            ..Default::default()
        };
        self.push_layer(ComposeLayer::Text(layer));
    }

    /// Quick text styles: 0 outlined, 1 shadow, 2 outline+shadow, 3 plain.
    pub fn add_styled_text(&mut self, preset: usize, text: &str, color1: [u8; 4]) {
        let size = (self.height() as f32 * 0.09).clamp(28.0, 200.0);
        let (color, stroke, shadow, name) = match preset {
            0 => ([255, 255, 255, 255], true, false, "Outlined title"),
            1 => (color1, false, true, "Shadow title"),
            2 => ([255, 214, 0, 255], true, true, "Outline + shadow"),
            _ => (color1, false, false, "Plain text"),
        };
        self.push_layer(ComposeLayer::Text(TextLayer {
            name: name.to_owned(),
            text: text.to_owned(),
            x: (self.width() as f32 * 0.08) as i32,
            y: (self.height() as f32 * 0.08) as i32,
            font_size: size,
            color,
            stroke,
            shadow,
            ..Default::default()
        }));
    }

    pub fn add_shape(&mut self, kind: ShapeKind, a: (f32, f32), b: (f32, f32), s: &ToolSettings) {
        let mut layer = ShapeLayer::new(
            kind,
            a.0.round() as i32,
            a.1.round() as i32,
            b.0.round() as i32,
            b.1.round() as i32,
        );
        layer.stroke_color = s.color1;
        layer.fill_color = s.color2;
        layer.stroke_width = s.stroke_width;
        layer.filled = s.shape_filled;
        self.push_layer(ComposeLayer::Shape(layer));
    }

    pub fn add_image_layer(&mut self, name: String, img: DynamicImage) {
        let mut l = ImageLayer::new(name, img);
        // fit inside the canvas
        let (cw, ch) = (self.width() as f32, self.height() as f32);
        let k = (cw * 0.8 / l.width as f32)
            .min(ch * 0.8 / l.height as f32)
            .min(1.0);
        l.width = ((l.width as f32 * k).round() as u32).max(1);
        l.height = ((l.height as f32 * k).round() as u32).max(1);
        self.push_layer(ComposeLayer::Image(l));
    }

    pub fn insert_sticker(&mut self, id: &str, at: Option<(f32, f32)>, base: StickerStyle) -> bool {
        let Some(s) = stickers::find(&self.library, id).cloned() else {
            return false;
        };
        let side = ((self.width().min(self.height()) as f32) * 0.22).clamp(48.0, 480.0) as u32;
        let mut style = base;
        style.fill = s.default_fill;
        if s.default_fill[..3] == [255, 255, 255] {
            style.stroke = [40, 40, 40, 255];
        }
        let (cx, cy) = at.unwrap_or((self.width() as f32 / 2.0, self.height() as f32 / 2.0));
        let mut layer = ImageLayer::new(
            s.id.clone(),
            stickers::render_sticker(&s, &style, side, side),
        );
        layer.x = (cx - side as f32 / 2.0) as i32;
        layer.y = (cy - side as f32 / 2.0) as i32;
        layer.sticker = Some(StickerInstance {
            id: s.id.clone(),
            style,
            rendered: Some((side, side, style)),
        });
        self.push_layer(ComposeLayer::Image(layer));
        true
    }

    pub fn delete_selected(&mut self) -> bool {
        let Some(i) = self.selected.filter(|i| *i < self.layers.len()) else {
            return false;
        };
        self.checkpoint();
        self.layers.remove(i);
        self.selected = None;
        self.layers_changed();
        true
    }

    pub fn duplicate_selected(&mut self) {
        if let Some(i) = self.selected
            && let Some(l) = self.layers.get(i).cloned()
        {
            let mut l = l;
            move_layer(&mut l, 16, 16);
            *l.name_mut() = format!("{} copy", l.name());
            self.push_layer(l);
        }
    }

    /// Move the selected layer up (+1, towards the top) or down (-1).
    pub fn reorder_selected(&mut self, dir: i32) {
        let Some(i) = self.selected else { return };
        let j = i as i32 + dir;
        if j < 0 || j as usize >= self.layers.len() {
            return;
        }
        self.checkpoint();
        self.layers.swap(i, j as usize);
        self.selected = Some(j as usize);
        self.layers_changed();
    }

    /// Mutate the selected layer (no history: caller checkpoints at edit start).
    pub fn with_selected(&mut self, f: impl FnOnce(&mut ComposeLayer)) {
        if let Some(i) = self.selected
            && let Some(l) = self.layers.get_mut(i)
        {
            f(l);
            self.layers_changed();
        }
    }

    /// Set the blend mode of the selected layer with an undo checkpoint.
    pub fn set_selected_blend_mode(&mut self, mode: BlendMode) {
        let Some(i) = self.selected.filter(|i| *i < self.layers.len()) else {
            return;
        };
        if self.layers[i].blend_mode() == mode {
            return;
        }
        self.checkpoint();
        self.with_selected(|l| l.set_blend_mode(mode));
    }

    /// Center the selected layer horizontally and vertically within the canvas bounds.
    pub fn center_selected_layer(&mut self) {
        let Some(i) = self.selected.filter(|i| *i < self.layers.len()) else {
            return;
        };
        let b = compose_layer_bounds(&self.layers[i], self.font_bytes.as_deref());
        let target_x = ((self.width() as f32 - b.width as f32) / 2.0).round() as i32;
        let target_y = ((self.height() as f32 - b.height as f32) / 2.0).round() as i32;
        let dx = target_x - b.x;
        let dy = target_y - b.y;
        if dx == 0 && dy == 0 {
            return;
        }
        self.checkpoint();
        move_layer(&mut self.layers[i], dx, dy);
        self.layers_changed();
    }

    /// Flip the selected layer horizontally or vertically around its own center.
    pub fn flip_selected_layer(&mut self, horizontal: bool) {
        let Some(i) = self.selected.filter(|i| *i < self.layers.len()) else {
            return;
        };
        self.checkpoint();
        if horizontal {
            flip_layer_horizontal(&mut self.layers[i]);
        } else {
            flip_layer_vertical(&mut self.layers[i]);
        }
        self.layers_changed();
    }

    /// Rotate the selected layer 90 degrees clockwise or counter-clockwise around its center.
    pub fn rotate_selected_layer(&mut self, clockwise: bool) {
        let Some(i) = self.selected.filter(|i| *i < self.layers.len()) else {
            return;
        };
        self.checkpoint();
        rotate_layer_90(&mut self.layers[i], clockwise);
        self.layers_changed();
    }

    /// Merge the selected layer down into the layer below it (or into the base canvas if index 0).
    pub fn merge_selected_down(&mut self) -> bool {
        let Some(idx) = self.selected.filter(|i| *i < self.layers.len()) else {
            return false;
        };
        self.checkpoint();
        self.refresh_stickers();
        if idx == 0 {
            let layer0 = self.layers.remove(0);
            let merged = render_composition(
                &ComposeDocument {
                    background: DynamicImage::ImageRgba8(self.image.clone()),
                    layers: vec![layer0],
                },
                self.font_bytes.as_deref(),
            )
            .to_rgba8();
            self.selected = None;
            self.overlay_dirty = true;
            self.set_image(merged);
            return true;
        }

        let b0 = merge_layer_bounds(&self.layers[idx - 1], self.font_bytes.as_deref());
        let b1 = merge_layer_bounds(&self.layers[idx], self.font_bytes.as_deref());
        let min_x = b0.x.min(b1.x);
        let min_y = b0.y.min(b1.y);
        let max_x =
            b0.x.saturating_add(b0.width as i32)
                .max(b1.x.saturating_add(b1.width as i32));
        let max_y =
            b0.y.saturating_add(b0.height as i32)
                .max(b1.y.saturating_add(b1.height as i32));
        let uw = (max_x - min_x).max(1) as u32;
        let uh = (max_y - min_y).max(1) as u32;

        let mut lower = self.layers[idx - 1].clone();
        let mut upper = self.layers[idx].clone();
        let name = lower.name().to_owned();
        let blend_mode = lower.blend_mode();
        let visible = lower.is_visible() || upper.is_visible();
        move_layer(&mut lower, -min_x, -min_y);
        move_layer(&mut upper, -min_x, -min_y);

        let transparent = DynamicImage::ImageRgba8(RgbaImage::new(uw, uh));
        let rendered = render_composition(
            &ComposeDocument {
                background: transparent,
                layers: vec![lower, upper],
            },
            self.font_bytes.as_deref(),
        );
        let mut merged = ImageLayer::new(name, rendered);
        merged.x = min_x;
        merged.y = min_y;
        merged.blend_mode = blend_mode;
        merged.visible = visible;

        self.layers[idx - 1] = ComposeLayer::Image(merged);
        self.layers.remove(idx);
        self.selected = Some(idx - 1);
        self.layers_changed();
        true
    }

    // ------------------------------------------------------------ redaction

    pub fn focus_box(&mut self, index: Option<usize>) {
        self.focused_box = index.filter(|i| *i < self.boxes.len());
        if self.focused_box.is_some() {
            self.selected = None;
            self.selection = None;
            self.selection_path.clear();
            self.selection_mask = None;
        }
    }

    /// Rows are an unfiltered, synchronous projection of boxes. Validate before
    /// checkpointing so a stale/invalid index never clears the redo branch.
    pub fn delete_box(&mut self, index: usize) -> bool {
        if index >= self.boxes.len() {
            return false;
        }
        self.checkpoint();
        self.boxes.remove(index);
        self.focused_box = None;
        true
    }

    /// Flatten layers and apply selected redaction boxes destructively.
    pub fn apply_redaction(&mut self, style: RedactStyle, padding: u32) -> usize {
        if !self.boxes.iter().any(|b| b.selected) {
            return 0;
        }
        self.checkpoint();
        let flat = self.flattened();
        let (out, n) = apply_redactions(&flat, &self.boxes, style, padding);
        self.layers.clear();
        self.selected = None;
        self.overlay_dirty = true;
        self.boxes.retain(|b| !b.selected);
        self.focused_box = None;
        self.set_image(out.to_rgba8());
        n
    }

    pub fn box_at(&self, x: f32, y: f32) -> Option<usize> {
        self.boxes.iter().rposition(|b| b.contains(x, y))
    }

    // ------------------------------------------------------------ projects

    pub fn to_project_json(&self) -> Result<String, String> {
        let mut layers = Vec::new();
        for l in &self.layers {
            layers.push(match l {
                ComposeLayer::Text(t) => ProjectLayer::Text {
                    name: t.name.clone(),
                    text: t.text.clone(),
                    font_path: t.font_path.as_ref().map(|p| p.display().to_string()),
                    x: t.x,
                    y: t.y,
                    font_size: t.font_size,
                    color: t.color,
                    opacity: t.opacity,
                    stroke: t.stroke,
                    shadow: t.shadow,
                    visible: t.visible,
                    blend_mode: t.blend_mode,
                },
                ComposeLayer::Image(i) => ProjectLayer::Image {
                    name: i.name.clone(),
                    image_png: png_b64(&i.image)?,
                    x: i.x,
                    y: i.y,
                    width: i.width,
                    height: i.height,
                    opacity: i.opacity,
                    visible: i.visible,
                    sticker_id: i.sticker.as_ref().map(|s| s.id.clone()),
                    sticker_fill: i.sticker.as_ref().map(|s| s.style.fill),
                    sticker_stroke: i.sticker.as_ref().map(|s| s.style.stroke),
                    sticker_stroke_width: i.sticker.as_ref().map(|s| s.style.stroke_width),
                    sticker_shadow: i.sticker.as_ref().map(|s| s.style.shadow),
                    blend_mode: i.blend_mode,
                },
                ComposeLayer::Shape(s) => ProjectLayer::Shape {
                    name: s.name.clone(),
                    shape_kind: s.kind,
                    x1: s.x1,
                    y1: s.y1,
                    x2: s.x2,
                    y2: s.y2,
                    stroke_color: s.stroke_color,
                    stroke_width: s.stroke_width,
                    opacity: s.opacity,
                    filled: s.filled,
                    fill_color: s.fill_color,
                    visible: s.visible,
                    blend_mode: s.blend_mode,
                },
            });
        }
        let p = ProjectFile {
            version: 2,
            background_png: png_b64(&DynamicImage::ImageRgba8(self.image.clone()))?,
            layers,
        };
        serde_json::to_string_pretty(&p).map_err(|e| e.to_string())
    }

    pub fn load_project_json(&mut self, json: &str) -> Result<(), String> {
        let p: ProjectFile = serde_json::from_str(json).map_err(|e| e.to_string())?;
        let bg = png_decode(&p.background_png)?;
        let mut layers = Vec::new();
        for l in p.layers {
            layers.push(match l {
                ProjectLayer::Text {
                    name,
                    text,
                    font_path,
                    x,
                    y,
                    font_size,
                    color,
                    opacity,
                    stroke,
                    shadow,
                    visible,
                    blend_mode,
                } => ComposeLayer::Text(TextLayer {
                    name,
                    text,
                    font_path: font_path.map(PathBuf::from),
                    x,
                    y,
                    font_size,
                    color,
                    opacity,
                    stroke,
                    shadow,
                    visible,
                    blend_mode,
                }),
                ProjectLayer::Image {
                    name,
                    image_png,
                    x,
                    y,
                    width,
                    height,
                    opacity,
                    visible,
                    sticker_id,
                    sticker_fill,
                    sticker_stroke,
                    sticker_stroke_width,
                    sticker_shadow,
                    blend_mode,
                } => ComposeLayer::Image(ImageLayer {
                    name,
                    image: png_decode(&image_png)?,
                    x,
                    y,
                    width,
                    height,
                    opacity,
                    visible,
                    sticker: sticker_id.map(|id| {
                        let d = StickerStyle::default();
                        StickerInstance {
                            id,
                            style: StickerStyle {
                                fill: sticker_fill.unwrap_or(d.fill),
                                stroke: sticker_stroke.unwrap_or(d.stroke),
                                stroke_width: sticker_stroke_width.unwrap_or(d.stroke_width),
                                shadow: sticker_shadow.unwrap_or(d.shadow),
                            },
                            rendered: None,
                        }
                    }),
                    blend_mode,
                }),
                ProjectLayer::Shape {
                    name,
                    shape_kind,
                    x1,
                    y1,
                    x2,
                    y2,
                    stroke_color,
                    stroke_width,
                    opacity,
                    filled,
                    fill_color,
                    visible,
                    blend_mode,
                } => ComposeLayer::Shape(ShapeLayer {
                    name,
                    kind: shape_kind,
                    x1,
                    y1,
                    x2,
                    y2,
                    stroke_color,
                    stroke_width,
                    opacity,
                    filled,
                    fill_color,
                    visible,
                    blend_mode,
                }),
            });
        }
        self.load(bg, None);
        self.layers = layers;
        self.layers_changed();
        self.mark_saved();
        Ok(())
    }
}

fn mask_bounding_selection(mask: &image::GrayImage) -> Option<Selection> {
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut any = false;
    for (px, py, pixel) in mask.enumerate_pixels() {
        if pixel.0[0] != 0 {
            any = true;
            min_x = min_x.min(px);
            min_y = min_y.min(py);
            max_x = max_x.max(px);
            max_y = max_y.max(py);
        }
    }
    any.then(|| Selection {
        x: min_x as f32,
        y: min_y as f32,
        w: (max_x - min_x + 1) as f32,
        h: (max_y - min_y + 1) as f32,
        circle: false,
    })
}

fn merge_layer_bounds(l: &ComposeLayer, font_bytes: Option<&[u8]>) -> studio_core::LayerBounds {
    let mut b = compose_layer_bounds(l, font_bytes);
    if let ComposeLayer::Shape(s) = l
        && s.kind == ShapeKind::Arrow
    {
        let width = s.stroke_width.max(1.0).round();
        let pad = ((10.0 + width * 2.0) * 0.6).ceil() as i32 + 2;
        b.x -= pad;
        b.y -= pad;
        b.width = b.width.saturating_add((pad * 2) as u32);
        b.height = b.height.saturating_add((pad * 2) as u32);
    }
    b
}

pub fn move_layer(l: &mut ComposeLayer, dx: i32, dy: i32) {
    match l {
        ComposeLayer::Text(t) => {
            t.x += dx;
            t.y += dy;
        }
        ComposeLayer::Image(i) => {
            i.x += dx;
            i.y += dy;
        }
        ComposeLayer::Shape(s) => {
            s.x1 += dx;
            s.y1 += dy;
            s.x2 += dx;
            s.y2 += dy;
        }
    }
}

/// Clip a brush centre line to the padded source rectangle.
fn clip_segment(
    a: (f32, f32),
    b: (f32, f32),
    w: u32,
    h: u32,
    pad: f32,
) -> Option<((f32, f32), (f32, f32))> {
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for (start, end, size) in [(a.0, b.0, w), (a.1, b.1, h)] {
        let d = end - start;
        if !d.is_finite() {
            return None;
        }
        if d == 0.0 {
            if start < -pad || start >= size as f32 + pad {
                return None;
            }
        } else {
            let t0 = (-pad - start) / d;
            let t1 = (size as f32 + pad - start) / d;
            lo = lo.max(t0.min(t1));
            hi = hi.min(t0.max(t1));
        }
    }
    let point = |t| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
    (lo <= hi).then(|| (point(lo), point(hi)))
}

fn over(dst: [u8; 4], src: [u8; 4]) -> [u8; 4] {
    let sa = src[3] as u32;
    if sa == 0 {
        return dst;
    }
    if sa == 255 {
        return src;
    }
    let da = dst[3] as u32;
    let oa = sa + da * (255 - sa) / 255;
    if oa == 0 {
        return [0, 0, 0, 0];
    }
    let mut out = [0u8; 4];
    for c in 0..3 {
        out[c] = ((src[c] as u32 * sa + dst[c] as u32 * da * (255 - sa) / 255) / oa) as u8;
    }
    out[3] = oa as u8;
    out
}

fn png_b64(img: &DynamicImage) -> Result<String, String> {
    let mut bytes = Vec::new();
    img.write_to(
        &mut std::io::Cursor::new(&mut bytes),
        image::ImageFormat::Png,
    )
    .map_err(|e| e.to_string())?;
    Ok(general_purpose::STANDARD.encode(bytes))
}

fn png_decode(s: &str) -> Result<DynamicImage, String> {
    let bytes = general_purpose::STANDARD
        .decode(s)
        .map_err(|e| e.to_string())?;
    image::load_from_memory(&bytes).map_err(|e| e.to_string())
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ProjectFile {
    version: u32,
    background_png: String,
    layers: Vec<ProjectLayer>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind")]
enum ProjectLayer {
    Text {
        name: String,
        text: String,
        font_path: Option<String>,
        x: i32,
        y: i32,
        font_size: f32,
        color: [u8; 4],
        opacity: f32,
        stroke: bool,
        shadow: bool,
        visible: bool,
        #[serde(default)]
        blend_mode: BlendMode,
    },
    Image {
        name: String,
        image_png: String,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        opacity: f32,
        visible: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sticker_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sticker_fill: Option<[u8; 4]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sticker_stroke: Option<[u8; 4]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sticker_stroke_width: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sticker_shadow: Option<bool>,
        #[serde(default)]
        blend_mode: BlendMode,
    },
    Shape {
        name: String,
        shape_kind: ShapeKind,
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        stroke_color: [u8; 4],
        stroke_width: f32,
        opacity: f32,
        filled: bool,
        fill_color: [u8; 4],
        visible: bool,
        #[serde(default)]
        blend_mode: BlendMode,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_revision_tracks_undo_redo_and_new_edit_branch() {
        let mut d = Doc::new(50, 50);
        assert!(!d.is_modified());
        d.add_text(5.0, 5.0, "title".into());
        d.mark_saved();
        let saved = d.revision();
        assert!(d.nudge_selected(4, 0));
        assert!(d.is_modified());
        assert!(d.undo());
        assert!(!d.is_modified());
        assert_eq!(d.layers.len(), 1);
        assert!(d.redo());
        assert!(d.is_modified());
        assert!(d.undo());
        d.nudge_selected(0, 3);
        assert!(!d.can_redo());
        assert_ne!(d.revision(), saved);
        d.load(DynamicImage::new_rgba8(10, 10), None);
        assert!(!d.is_modified());
        assert_ne!(d.revision(), saved);
    }

    #[test]
    fn cancelled_gesture_restores_pixels_layers_and_redo() {
        let mut d = Doc::new(50, 50);
        d.add_text(5.0, 5.0, "title".into());
        d.nudge_selected(4, 0);
        d.undo();
        let json = d.to_project_json().unwrap();
        let revision = d.revision();
        let before = d.begin_gesture();
        d.move_selected(12, 8);
        d.stroke(
            Tool::Pencil,
            (0.0, 0.0),
            (10.0, 0.0),
            false,
            &ToolSettings::default(),
        );
        d.cancel_gesture(before);
        assert_eq!(d.to_project_json().unwrap(), json);
        assert_eq!(d.revision(), revision);
        assert!(d.can_redo());
        d.redo();
        assert!(matches!(&d.layers[0], ComposeLayer::Text(t) if t.x == 9));
    }

    #[test]
    fn committed_gesture_is_one_undo_step() {
        let mut d = Doc::new(50, 50);
        d.add_text(5.0, 5.0, "title".into());
        let before = d.begin_gesture();
        d.move_selected(2, 0);
        d.move_selected(3, 0);
        d.commit_gesture(before);
        d.undo();
        assert!(matches!(&d.layers[0], ComposeLayer::Text(t) if t.x == 5));
        d.redo();
        assert!(matches!(&d.layers[0], ComposeLayer::Text(t) if t.x == 10));
    }

    #[test]
    fn redaction_box_gesture_can_be_undone_and_cancelled() {
        let mut d = Doc::new(100, 100);
        d.boxes.push(RedactBox::manual(10, 20, 30, 40));
        let before = d.begin_gesture();
        d.boxes[0].x = 25;
        d.commit_gesture(before);
        assert!(d.undo());
        assert_eq!(d.boxes[0].x, 10);
        assert!(d.redo());
        assert_eq!(d.boxes[0].x, 25);
        let before = d.begin_gesture();
        d.boxes[0].width = 80;
        d.cancel_gesture(before);
        assert_eq!(d.boxes[0].width, 30);
    }

    #[test]
    fn delete_one_redaction_box_preserves_mixed_boxes_and_history() {
        let mut d = Doc::new(100, 100);
        let mut auto = RedactBox::manual(10, 10, 20, 10);
        auto.text = "sample@example.com".into();
        auto.kind = Some(studio_core::redact::SensitiveKind::Email);
        let mut unchecked = auto.clone();
        unchecked.x = 40;
        unchecked.selected = false;
        d.boxes = vec![auto, unchecked, RedactBox::manual(70, 20, 10, 10)];
        let before = d.boxes.clone();
        let pixels = d.image.clone();
        assert!(d.delete_box(0));
        assert_eq!(d.boxes, before[1..]);
        assert_eq!(d.image, pixels);
        assert!(d.undo());
        assert_eq!(d.boxes, before);
        assert!(d.redo());
        assert_eq!(d.boxes, before[1..]);
        assert!(d.delete_box(1)); // manual box, leave the unchecked OCR box
        assert_eq!(d.boxes, before[1..2]);
    }

    #[test]
    fn delete_last_redaction_box_and_invalid_index_do_not_remove_other_history() {
        let mut d = Doc::new(20, 20);
        assert!(!d.delete_box(0));
        assert!(!d.can_undo());
        d.boxes.push(RedactBox::manual(2, 2, 5, 5));
        let before = d.boxes.clone();
        assert!(!d.delete_box(usize::MAX));
        assert!(!d.can_undo());
        assert!(d.delete_box(0));
        assert!(d.boxes.is_empty());
        assert!(d.undo());
        assert_eq!(d.boxes, before);
        assert!(!d.delete_box(1));
        assert!(d.can_redo());
        assert!(d.redo());
        assert!(d.boxes.is_empty());
    }

    #[test]
    fn deleted_redaction_box_is_absent_from_applied_and_exported_pixels() {
        let mut d = Doc::new(300, 120);
        d.boxes = vec![
            RedactBox::manual(20, 20, 80, 60),
            RedactBox::manual(180, 20, 80, 60),
        ];
        d.boxes[0].text = "sample@example.com".into();
        d.boxes[0].kind = Some(studio_core::redact::SensitiveKind::Email);
        assert!(d.delete_box(0));
        assert_eq!(d.apply_redaction(RedactStyle::Solid([0, 0, 0, 255]), 0), 1);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("redacted.png");
        d.flattened().save(&file).unwrap();
        let output = image::open(file).unwrap().to_rgba8();
        assert_eq!(output.get_pixel(30, 30).0, [255; 4]);
        assert_eq!(output.get_pixel(190, 30).0, [0, 0, 0, 255]);
        // Optional retained synthetic output for review; never used by the app.
        if let Some(dir) = std::env::var_os("PIXEL_STUDIO_TEST_OUTPUT_DIR") {
            let dir = PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            output
                .save(dir.join("deleted-left-retained-right.png"))
                .unwrap();
        }
        assert!(d.undo()); // undo applying: only the retained box is restored
        assert_eq!(d.boxes.len(), 1);
        assert!(d.undo()); // undo deleting: both boxes are restored
        assert_eq!(d.boxes.len(), 2);
    }

    #[test]
    fn geometry_transforms_composition_and_undo_restores_editable_layers() {
        let mut d = Doc::new(100, 60);
        d.add_shape(
            ShapeKind::Rectangle,
            (70.0, 10.0),
            (90.0, 30.0),
            &ToolSettings {
                shape_filled: true,
                color2: [255, 0, 0, 255],
                ..Default::default()
            },
        );
        let json = d.to_project_json().unwrap();
        let expected = studio_core::transform::rotate_right(&d.flattened()).to_rgba8();
        d.apply_transform(studio_core::transform::rotate_right);
        assert_eq!(d.image, expected);
        assert!(d.layers.is_empty());
        d.undo();
        assert_eq!(d.to_project_json().unwrap(), json);
    }

    #[test]
    fn invalid_project_keeps_existing_document_and_history() {
        let mut d = Doc::new(50, 50);
        d.add_text(5.0, 5.0, "title".into());
        let json = d.to_project_json().unwrap();
        assert!(d.load_project_json("not a project").is_err());
        assert_eq!(d.to_project_json().unwrap(), json);
        assert!(d.can_undo());
        assert!(d.is_modified());
    }

    fn buf(d: &mut Doc) -> Vec<u8> {
        let mut b = vec![0u8; (d.width() * d.height() * 4) as usize];
        d.composite_into(&mut b, IRect::full(d.width(), d.height()));
        b
    }

    #[test]
    fn transparent_layer_edits_survive_history_and_project_roundtrip() {
        let mut d = Doc::new(90, 70);
        let base = d.image.clone();
        d.add_paint_layer("Ink".into());
        assert_eq!(d.selected, Some(0));
        assert_eq!(buf(&mut d), base.as_raw().clone());
        let before = d.begin_gesture();
        d.dirty = None;
        let tools = ToolSettings::default();
        for x in 15..25 {
            assert!(d.stroke(
                Tool::Brush,
                (x as f32, 20.),
                (x as f32 + 1., 20.),
                false,
                &tools
            ));
        }
        d.commit_gesture(before);
        assert!(d.dirty.unwrap().x1 < 40);
        let painted = buf(&mut d);
        assert_ne!(painted, *base.as_raw());
        assert_eq!(d.hit_test(20., 20.), Some(0));
        assert_eq!(d.hit_test(60., 60.), None);
        assert_eq!(d.image, base);
        assert!(d.undo());
        assert_eq!(buf(&mut d), *base.as_raw());
        assert!(d.redo());
        assert_eq!(buf(&mut d), painted);
        let mut copy = Doc::new(1, 1);
        copy.load_project_json(&d.to_project_json().unwrap())
            .unwrap();
        copy.selected = Some(0);
        assert_eq!(buf(&mut copy), painted);
        assert!(copy.stroke(Tool::Eraser, (20., 20.), (20., 20.), false, &tools));
        let ComposeLayer::Image(i) = &copy.layers[0] else {
            panic!()
        };
        assert_eq!(i.image.as_rgba8().unwrap().get_pixel(20, 20)[3], 0);
        assert_eq!(copy.image, base);
    }

    #[test]
    fn stroke_outside_canvas_cannot_change_offset_layer_without_history() {
        let mut d = Doc::new(80, 80);
        d.add_paint_layer("Ink".into());
        d.move_selected(-30, 0);
        let saved = d.to_project_json().unwrap();
        d.mark_saved();
        let before = d.begin_gesture();
        assert!(!d.stroke(
            Tool::Pencil,
            (-20., 20.),
            (-20., 20.),
            false,
            &ToolSettings::default()
        ));
        d.commit_gesture(before);
        assert!(!d.is_modified());
        assert_eq!(saved, d.to_project_json().unwrap());
    }

    #[test]
    fn layer_coordinates_fill_and_invalid_targets_protect_base() {
        let mut d = Doc::new(80, 80);
        let base = d.image.clone();
        let mut l = ImageLayer::new("photo".into(), DynamicImage::new_rgb8(20, 20));
        l.x = 10;
        l.y = 20;
        l.width = 40;
        l.height = 40;
        d.push_layer(ComposeLayer::Image(l));
        let tools = ToolSettings::default();
        assert!(!d.flood_fill(9., 20., [1; 4], 0));
        assert!(d.flood_fill(11., 21., [38, 70, 220, 255], 0));
        assert!(d.stroke(Tool::Pencil, (20., 30.), (20., 30.), false, &tools));
        assert!(d.stroke(Tool::Pencil, (49., 59.), (49., 59.), false, &tools));
        let ComposeLayer::Image(i) = &mut d.layers[0] else {
            panic!()
        };
        let img = i.image.as_rgba8().unwrap();
        assert_eq!(img.get_pixel(5, 5).0, tools.color1);
        assert_eq!(img.get_pixel(19, 19).0, tools.color1);
        assert_eq!(img.get_pixel(0, 0).0, [38, 70, 220, 255]);
        i.visible = false;
        for target in [Some(0), Some(5)] {
            d.selected = target;
            assert!(!d.stroke(Tool::Brush, (20., 30.), (22., 30.), false, &tools));
            assert!(!d.flood_fill(20., 30., [1; 4], 0));
        }
        d.add_text(0., 0., "Text".into());
        assert!(!d.can_paint());
        assert_eq!(d.image, base);
    }

    #[test]
    fn dirty_native_image_stack_matches_export_including_offset_and_blend() {
        let mut d = Doc::new(40, 30);
        d.add_paint_layer("bottom".into());
        d.flood_fill(0., 0., [120, 100, 65, 170], 0);
        d.add_paint_layer("top".into());
        d.flood_fill(0., 0., [30, 50, 65, 170], 0);
        d.move_selected(-5, 3);
        d.set_selected_blend_mode(BlendMode::Multiply);
        let mut bytes = buf(&mut d);
        assert_eq!(bytes, d.flattened().into_rgba8().into_raw());
        d.dirty = None;
        d.stroke(
            Tool::Eraser,
            (5., 10.),
            (9., 10.),
            false,
            &ToolSettings::default(),
        );
        let r = d.dirty.unwrap();
        d.composite_into(&mut bytes, r);
        assert_eq!(bytes, d.flattened().into_rgba8().into_raw());
    }

    #[test]
    fn stroke_marks_only_a_small_dirty_region() {
        let mut d = Doc::new(400, 300);
        d.dirty = None;
        let s = ToolSettings::default();
        assert!(d.stroke(Tool::Brush, (10.0, 10.0), (20.0, 12.0), false, &s));
        let r = d.dirty.unwrap();
        assert!(r.x0 <= 8 && r.x1 >= 22 && r.x1 < 40 && r.y1 < 30, "{r:?}");
        assert_eq!(d.image.get_pixel(15, 11).0, [0, 0, 0, 255]);
    }

    #[test]
    fn undo_redo_roundtrip_including_layers() {
        let mut d = Doc::new(50, 50);
        d.checkpoint();
        d.stroke(
            Tool::Pencil,
            (0.0, 0.0),
            (10.0, 0.0),
            false,
            &ToolSettings::default(),
        );
        d.add_text(5.0, 5.0, "t".into());
        assert_eq!(d.layers.len(), 1);
        assert!(d.undo());
        assert_eq!(d.layers.len(), 0);
        assert!(d.undo());
        assert_eq!(d.image.get_pixel(5, 0).0, [255, 255, 255, 255]);
        assert!(d.redo() && d.redo());
        assert_eq!(d.layers.len(), 1);
        assert!(!d.redo());
    }

    #[test]
    fn composite_blends_layers_and_matches_flatten_for_opaque_layers() {
        let mut d = Doc::new(40, 40);
        d.add_shape(
            ShapeKind::Rectangle,
            (5.0, 5.0),
            (30.0, 30.0),
            &ToolSettings {
                shape_filled: true,
                color2: [0, 0, 255, 255],
                ..Default::default()
            },
        );
        let b = buf(&mut d);
        let i = ((20 * 40 + 20) * 4) as usize;
        assert_eq!(&b[i..i + 4], &[0, 0, 255, 255]);
        let flat = d.flattened().to_rgba8();
        assert_eq!(flat.get_pixel(20, 20).0, [0, 0, 255, 255]);
    }

    #[test]
    fn sticker_insert_move_resize_and_hit_test() {
        let mut d = Doc::new(500, 500);
        assert!(d.insert_sticker("heart", Some((250.0, 250.0)), StickerStyle::default()));
        let i = d.selected.unwrap();
        let (x, y, w, h) = d.layer_bounds(i).unwrap();
        assert_eq!(d.hit_test(x + w / 2.0, y + h / 2.0), Some(i));
        assert!(d.on_resize_handle(x + w, y + h, 6.0));
        d.resize_selected_to(x + w * 2.0, 1.0);
        let (_, _, w2, _) = d.layer_bounds(i).unwrap();
        assert!((w2 - w * 2.0).abs() < 2.0);
        d.move_selected(10, 0);
        assert_eq!(d.layer_bounds(i).unwrap().0, x + 10.0);
        let _ = buf(&mut d); // re-rasterizes at the new size
        if let ComposeLayer::Image(l) = &d.layers[i] {
            assert_eq!(l.image.width(), l.width);
        }
    }

    #[test]
    fn filter_respects_selection_and_crop_shifts_layers() {
        let mut d = Doc::new(20, 20);
        d.selection = Some(Selection {
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: 20.0,
            circle: false,
        });
        d.apply_filter(studio_core::transform::invert);
        assert_eq!(d.image.get_pixel(2, 2).0, [0, 0, 0, 255]);
        assert_eq!(d.image.get_pixel(15, 2).0, [255, 255, 255, 255]);
        d.add_text(12.0, 12.0, "t".into());
        d.selection = Some(Selection {
            x: 10.0,
            y: 10.0,
            w: 10.0,
            h: 10.0,
            circle: false,
        });
        assert!(d.crop_to_selection());
        assert_eq!(d.image.dimensions(), (10, 10));
        if let ComposeLayer::Text(t) = &d.layers[0] {
            assert_eq!((t.x, t.y), (2, 2));
        }
    }

    #[test]
    fn crop_shapes_keep_or_remove_pixels_and_undo() {
        let selection = Selection {
            x: 1.0,
            y: 1.0,
            w: 4.0,
            h: 4.0,
            circle: false,
        };
        let mut d = Doc::new(6, 6);
        d.selection = Some(selection);
        d.selection_path = vec![(1.0, 1.0), (5.0, 1.0), (1.0, 5.0)];
        assert!(d.crop_selection(false));
        assert_eq!(d.image.dimensions(), (4, 4));
        assert_eq!(d.image.get_pixel(0, 0).0, [255, 255, 255, 255]);
        assert_eq!(d.image.get_pixel(3, 3).0[3], 0);
        assert!(d.undo());
        assert_eq!(d.image.dimensions(), (6, 6));
        assert_eq!(d.selection_path.len(), 3);
        assert!(d.crop_selection(true));
        assert_eq!(d.image.dimensions(), (6, 6));
        assert_eq!(d.image.get_pixel(1, 1).0[3], 0);
        assert_eq!(d.image.get_pixel(4, 4).0[3], 255);
        assert!(d.undo());
        assert_eq!(d.image.get_pixel(1, 1).0[3], 255);
    }

    #[test]
    fn mosaic_selection_samples_only_selected_colors_and_preserves_alpha_and_history() {
        let mut d = Doc::new(4, 1);
        let mut layer = RgbaImage::from_pixel(4, 1, Rgba([0, 255, 0, 255]));
        layer.put_pixel(0, 0, Rgba([255, 0, 0, 255]));
        layer.put_pixel(2, 0, Rgba([0, 0, 255, 128]));
        layer.put_pixel(3, 0, Rgba([0, 255, 0, 0]));
        d.image = layer;
        assert!(!d.mosaic_selection(4));
        assert!(!d.can_undo());
        d.selection_mask = Some(image::GrayImage::new(4, 1));
        assert!(!d.mosaic_selection(4));
        d.selection_mask = image::GrayImage::from_raw(4, 1, vec![255, 0, 255, 255]);
        let before = d.image.clone();
        assert!(!d.mosaic_selection(1));
        assert!(!d.can_undo());
        assert!(d.mosaic_selection(4));
        assert_eq!(d.image.get_pixel(0, 0).0, [170, 0, 85, 255]);
        assert_eq!(d.image.get_pixel(2, 0).0, [170, 0, 85, 128]);
        for x in [1, 3] {
            assert_eq!(d.image.get_pixel(x, 0), before.get_pixel(x, 0));
        }
        let after = d.image.clone();
        assert!(d.undo());
        assert_eq!(d.image, before);
        assert!(d.redo());
        assert_eq!(d.image, after);
        assert!(!d.mosaic_selection(4));
    }

    #[test]
    fn automatic_mosaic_uses_visible_layers_and_selection_aligned_blocks() {
        let mut d = Doc::new(32, 32);
        let layer = RgbaImage::from_fn(32, 32, |x, _| Rgba([x as u8 * 6, 0, 0, 255]));
        let mut layer = ImageLayer::new("layer".into(), DynamicImage::ImageRgba8(layer));
        layer.x = 0;
        layer.y = 0;
        d.push_layer(ComposeLayer::Image(layer));
        d.selection = Some(Selection::from_points((1., 1.), (31., 31.), false, 32, 32));
        let before = d.flattened().into_rgba8();
        assert!(d.mosaic_selection(0));
        assert_eq!(d.image.get_pixel(0, 1), before.get_pixel(0, 1));
        assert_eq!(d.image.get_pixel(1, 1), before.get_pixel(2, 1));
        assert_eq!(d.image.get_pixel(3, 1), before.get_pixel(2, 1));
        assert_eq!(d.image.get_pixel(4, 1), before.get_pixel(5, 1));
        assert!(d.layers.is_empty());
        assert!(d.undo());
        assert_eq!(d.layers.len(), 1);
        assert_eq!(d.flattened().into_rgba8(), before);
    }

    #[test]
    fn circle_crop_masks_corners_and_preserves_visible_layers_on_undo() {
        let mut d = Doc::new(8, 8);
        let mut layer = ImageLayer::new(
            "layer".into(),
            DynamicImage::ImageRgba8(RgbaImage::from_pixel(8, 8, Rgba([10, 20, 30, 255]))),
        );
        layer.x = 0;
        layer.y = 0;
        d.push_layer(ComposeLayer::Image(layer));
        d.selection = Some(Selection {
            x: 1.0,
            y: 1.0,
            w: 6.0,
            h: 6.0,
            circle: true,
        });
        assert!(d.crop_to_selection());
        assert!(d.layers.is_empty());
        assert_eq!(d.image.get_pixel(0, 0).0[3], 0);
        assert_eq!(d.image.get_pixel(3, 3).0, [10, 20, 30, 255]);
        assert!(d.undo());
        assert_eq!(d.layers.len(), 1);
        assert_eq!(d.image.dimensions(), (8, 8));
    }

    #[test]
    fn rectangle_crop_remove_keeps_canvas_and_transparency() {
        let mut d = Doc::new(6, 6);
        d.selection = Some(Selection {
            x: 2.0,
            y: 1.0,
            w: 2.0,
            h: 3.0,
            circle: false,
        });
        assert!(d.crop_selection(true));
        assert_eq!(d.image.dimensions(), (6, 6));
        assert_eq!(d.image.get_pixel(2, 1).0[3], 0);
        assert_eq!(d.image.get_pixel(1, 1).0[3], 255);
    }

    #[test]
    fn tape_stroke_covers_existing_layers_and_undoes_as_one_edit() {
        let mut d = Doc::new(80, 60);
        let mut layer = ImageLayer::new(
            "under".into(),
            DynamicImage::ImageRgba8(RgbaImage::from_pixel(80, 60, Rgba([0, 0, 0, 255]))),
        );
        layer.x = 0;
        layer.y = 0;
        d.push_layer(ComposeLayer::Image(layer));
        let before = d.begin_gesture();
        d.begin_tape_stroke();
        let settings = ToolSettings::default();
        d.stroke(Tool::Tape, (10.0, 30.0), (60.0, 30.0), false, &settings);
        d.finish_tape_stroke();
        d.commit_gesture(before);
        assert_eq!(d.layers.len(), 2);
        let flat = d.flattened().to_rgba8();
        assert!(flat.get_pixel(30, 30).0[0] > 100);
        assert_eq!(flat.get_pixel(30, 0).0, [0, 0, 0, 255]);
        assert!(d.undo());
        assert_eq!(d.layers.len(), 1);
        assert_eq!(d.flattened().to_rgba8().get_pixel(30, 30).0, [0, 0, 0, 255]);
        assert!(d.redo());
        assert_eq!(d.layers.len(), 2);
    }

    #[test]
    fn redaction_flattens_and_is_undoable() {
        let mut d = Doc::new(30, 30);
        d.add_text(0.0, 0.0, "x".into());
        d.boxes.push(RedactBox::manual(5, 5, 10, 10));
        assert_eq!(d.apply_redaction(RedactStyle::default(), 0), 1);
        assert!(d.layers.is_empty());
        assert_eq!(d.image.get_pixel(8, 8).0, [0, 0, 0, 255]);
        assert!(d.undo());
        assert_eq!(d.layers.len(), 1);
    }

    #[test]
    fn project_roundtrip_keeps_sticker_identity() {
        let mut d = Doc::new(100, 100);
        d.insert_sticker("star", None, StickerStyle::default());
        d.add_text(1.0, 1.0, "hello".into());
        let json = d.to_project_json().unwrap();
        let mut e = Doc::new(1, 1);
        e.load_project_json(&json).unwrap();
        assert_eq!(e.layers.len(), 2);
        assert!(
            matches!(&e.layers[0], ComposeLayer::Image(l) if l.sticker.as_ref().is_some_and(|s| s.id == "star"))
        );
        assert_eq!(e.image.dimensions(), (100, 100));
    }

    #[test]
    fn over_blend() {
        assert_eq!(
            over([255, 255, 255, 255], [0, 0, 0, 0]),
            [255, 255, 255, 255]
        );
        assert_eq!(over([255, 255, 255, 255], [0, 0, 0, 255]), [0, 0, 0, 255]);
        let m = over([255, 255, 255, 255], [0, 0, 0, 128]);
        assert!(m[0] > 120 && m[0] < 135 && m[3] == 255);
    }

    #[test]
    fn has_alpha_pixels_inspects_canvas_and_visible_layers() {
        let mut d = Doc::new(4, 4);
        assert!(!d.has_alpha_pixels());

        d.image.put_pixel(1, 1, Rgba([10, 20, 30, 0]));
        assert!(d.has_alpha_pixels());

        let mut cover = ImageLayer::new(
            "cover".into(),
            DynamicImage::ImageRgba8(RgbaImage::from_pixel(4, 4, Rgba([40, 50, 60, 255]))),
        );
        cover.x = 0;
        cover.y = 0;
        d.push_layer(ComposeLayer::Image(cover));
        assert!(!d.has_alpha_pixels());

        d.layers[0].set_visible(false);
        assert!(d.has_alpha_pixels());
    }

    #[test]
    fn new_tools_keep_existing_indices_and_append_pro_tools() {
        assert_eq!(Tool::ALL.len(), 20);
        assert_eq!(Tool::Select.index(), 0);
        assert_eq!(Tool::Tape.index(), 16);
        assert_eq!(Tool::Gradient.index(), 17);
        assert_eq!(Tool::MagicWand.index(), 18);
        assert_eq!(Tool::Clone.index(), 19);
        assert_eq!(Tool::from_index(17), Tool::Gradient);
        assert_eq!(Tool::from_index(18), Tool::MagicWand);
        assert_eq!(Tool::from_index(19), Tool::Clone);
        assert!(!Tool::Gradient.is_raster());
        assert!(!Tool::MagicWand.is_raster());
        assert!(!Tool::Clone.is_raster());

        let settings = ToolSettings::default();
        assert!(!settings.gradient_radial);
        assert_eq!(settings.wand_tolerance, 24);
        assert!(settings.wand_contiguous);
        assert_eq!(settings.clone_source, None);
        assert!((settings.clone_hardness - 0.75).abs() < 1e-6);
    }

    #[test]
    fn magic_wand_select_masks_filter_crop_and_undo_redo() {
        let mut d = Doc::new(12, 10);
        // Main 5x5 red island at (4..9, 3..8)
        for y in 3..8 {
            for x in 4..9 {
                d.image.put_pixel(x, y, Rgba([255, 0, 0, 255]));
            }
        }
        // Disconnected 2x2 red island at (0..2, 0..2)
        for y in 0..2 {
            for x in 0..2 {
                d.image.put_pixel(x, y, Rgba([255, 0, 0, 255]));
            }
        }

        // Contiguous magic wand selects only the main island
        assert!(d.magic_wand_select(5.0, 4.0, 10, true));
        assert_eq!(
            d.selection,
            Some(Selection {
                x: 4.0,
                y: 3.0,
                w: 5.0,
                h: 5.0,
                circle: false,
            })
        );
        assert!(d.selection_mask.is_some());
        assert!(d.selection_contains(5, 4));
        assert!(!d.selection_contains(0, 0));
        assert!(!d.selection_contains(11, 9));
        let bitmap = d.selection_bitmap();
        assert_eq!(bitmap.get_pixel(5, 4).0[0], 255);
        assert_eq!(bitmap.get_pixel(0, 0).0[0], 0);

        // Filter applies only inside magic-wand mask
        d.apply_filter(studio_core::transform::invert);
        assert_eq!(d.image.get_pixel(5, 4).0, [0, 255, 255, 255]);
        assert_eq!(d.image.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(d.image.get_pixel(11, 9).0, [255, 255, 255, 255]);

        // Undo filter, then undo selection, then redo both
        assert!(d.undo());
        assert_eq!(d.image.get_pixel(5, 4).0, [255, 0, 0, 255]);
        assert!(d.selection_mask.is_some());
        assert!(d.undo());
        assert!(d.selection.is_none());
        assert!(d.selection_mask.is_none());
        assert!(d.redo());
        assert!(d.selection_mask.is_some());
        assert!(d.redo());
        assert_eq!(d.image.get_pixel(5, 4).0, [0, 255, 255, 255]);

        // Non-contiguous magic wand selects both islands
        assert!(d.magic_wand_select(0.0, 0.0, 10, false));
        assert!(d.selection_contains(0, 0));
        assert!(!d.selection_contains(5, 4)); // main island was inverted to cyan
        assert!(d.undo()); // back to inverted state

        // Out-of-bounds clears selection and returns false
        assert!(!d.magic_wand_select(-1.0, 4.0, 10, true));
        assert!(d.selection.is_none());
        assert!(d.selection_mask.is_none());

        // Non-rectangular magic wand crop preserves mask shape transparency
        let mut l_doc = Doc::new(6, 6);
        for (x, y) in [(1, 1), (2, 1), (1, 2), (1, 3)] {
            l_doc.image.put_pixel(x, y, Rgba([0, 0, 255, 255]));
        }
        assert!(l_doc.magic_wand_select(1.0, 1.0, 5, true));
        assert_eq!(
            l_doc.selection,
            Some(Selection {
                x: 1.0,
                y: 1.0,
                w: 2.0,
                h: 3.0,
                circle: false,
            })
        );
        assert!(l_doc.crop_selection(false));
        assert_eq!(l_doc.image.dimensions(), (2, 3));
        assert_eq!(l_doc.image.get_pixel(0, 0).0, [0, 0, 255, 255]);
        assert_eq!(l_doc.image.get_pixel(1, 2).0[3], 0);
        assert!(l_doc.undo());
        assert_eq!(l_doc.image.dimensions(), (6, 6));
        assert!(l_doc.selection_mask.is_some());

        l_doc.dirty = None;
        l_doc.clear_selection();
        assert!(l_doc.selection.is_none());
        assert!(l_doc.selection_path.is_empty());
        assert!(l_doc.selection_mask.is_none());
        assert!(l_doc.dirty.is_some());
    }

    #[test]
    fn apply_gradient_full_and_masked_with_undo() {
        let mut d = Doc::new(11, 5);
        d.apply_gradient(
            (0.0, 2.0),
            (10.0, 2.0),
            [255, 0, 0, 255],
            [0, 0, 255, 255],
            false,
        );
        assert_eq!(d.image.get_pixel(0, 2).0, [255, 0, 0, 255]);
        assert_eq!(d.image.get_pixel(10, 2).0, [0, 0, 255, 255]);
        let mid = d.image.get_pixel(5, 2).0;
        assert!((mid[0] as i32 - 128).abs() <= 2);
        assert!((mid[2] as i32 - 128).abs() <= 2);
        assert!(d.undo());
        assert_eq!(d.image.get_pixel(0, 2).0, [255, 255, 255, 255]);

        // Masked radial gradient
        d.selection = Some(Selection {
            x: 2.0,
            y: 1.0,
            w: 5.0,
            h: 3.0,
            circle: false,
        });
        d.apply_gradient(
            (4.0, 2.0),
            (6.0, 2.0),
            [0, 255, 0, 255],
            [0, 0, 0, 255],
            true,
        );
        assert_eq!(d.image.get_pixel(4, 2).0, [0, 255, 0, 255]);
        assert_eq!(d.image.get_pixel(6, 2).0, [0, 0, 0, 255]);
        assert_eq!(d.image.get_pixel(0, 0).0, [255, 255, 255, 255]);
        assert_eq!(d.image.get_pixel(10, 4).0, [255, 255, 255, 255]);
    }

    #[test]
    fn clone_dab_copies_source_marks_dirty_and_undoes() {
        let mut d = Doc::new(24, 24);
        for y in 2..7 {
            for x in 2..7 {
                d.image.put_pixel(x, y, Rgba([220, 30, 40, 255]));
            }
        }
        d.dirty = None;
        d.checkpoint();
        d.clone_dab((4.0, 4.0), (16.0, 16.0), 2.0, 1.0);
        assert_eq!(d.image.get_pixel(16, 16).0, [220, 30, 40, 255]);
        assert_eq!(d.image.get_pixel(0, 0).0, [255, 255, 255, 255]);
        let r = d.dirty.unwrap();
        assert!(
            r.x0 >= 12 && r.x1 <= 20 && r.y0 >= 12 && r.y1 <= 20,
            "{r:?}"
        );
        assert!(d.undo());
        assert_eq!(d.image.get_pixel(16, 16).0, [255, 255, 255, 255]);
    }

    #[test]
    fn blend_mode_project_json_roundtrip_and_legacy_compat() {
        let mut d = Doc::new(20, 20);
        d.image = RgbaImage::from_pixel(20, 20, Rgba([200, 100, 255, 255]));

        d.add_text(1.0, 1.0, "txt".into());
        d.set_selected_blend_mode(BlendMode::Screen);

        let mut img_layer = ImageLayer::new(
            "mul".into(),
            DynamicImage::ImageRgba8(RgbaImage::from_pixel(20, 20, Rgba([128, 255, 0, 255]))),
        );
        img_layer.x = 0;
        img_layer.y = 0;
        d.push_layer(ComposeLayer::Image(img_layer));
        d.set_selected_blend_mode(BlendMode::Multiply);

        // Live viewport composite matches flattened() for Multiply blend mode
        let composite = buf(&mut d);
        let flat = d.flattened().to_rgba8();
        let px = ((10 * 20 + 10) * 4) as usize;
        assert_eq!(&composite[px..px + 4], &flat.get_pixel(10, 10).0);

        d.add_shape(
            ShapeKind::Rectangle,
            (2.0, 2.0),
            (10.0, 10.0),
            &ToolSettings::default(),
        );
        d.set_selected_blend_mode(BlendMode::Overlay);

        let json = d.to_project_json().unwrap();
        let mut loaded = Doc::new(1, 1);
        loaded.load_project_json(&json).unwrap();
        assert_eq!(loaded.layers.len(), 3);
        assert_eq!(loaded.layers[0].blend_mode(), BlendMode::Screen);
        assert_eq!(loaded.layers[1].blend_mode(), BlendMode::Multiply);
        assert_eq!(loaded.layers[2].blend_mode(), BlendMode::Overlay);

        // Legacy JSON without `blend_mode` fields deserializes cleanly to BlendMode::Normal
        let bg_b64 = png_b64(&DynamicImage::ImageRgba8(RgbaImage::new(4, 4))).unwrap();
        let layer_b64 = png_b64(&DynamicImage::ImageRgba8(RgbaImage::new(2, 2))).unwrap();
        let legacy_json = format!(
            r#"{{
              "version": 2,
              "background_png": "{bg_b64}",
              "layers": [
                {{
                  "kind": "Text",
                  "name": "T",
                  "text": "hi",
                  "font_path": null,
                  "x": 0,
                  "y": 0,
                  "font_size": 12.0,
                  "color": [0, 0, 0, 255],
                  "opacity": 1.0,
                  "stroke": false,
                  "shadow": false,
                  "visible": true
                }},
                {{
                  "kind": "Image",
                  "name": "I",
                  "image_png": "{layer_b64}",
                  "x": 0,
                  "y": 0,
                  "width": 2,
                  "height": 2,
                  "opacity": 1.0,
                  "visible": true
                }},
                {{
                  "kind": "Shape",
                  "name": "S",
                  "shape_kind": "rectangle",
                  "x1": 0,
                  "y1": 0,
                  "x2": 3,
                  "y2": 3,
                  "stroke_color": [255, 0, 0, 255],
                  "stroke_width": 1.0,
                  "opacity": 1.0,
                  "filled": false,
                  "fill_color": [0, 0, 0, 0],
                  "visible": true
                }}
              ]
            }}"#
        );
        let mut legacy = Doc::new(1, 1);
        legacy.load_project_json(&legacy_json).unwrap();
        assert_eq!(legacy.layers.len(), 3);
        assert!(
            legacy
                .layers
                .iter()
                .all(|l| l.blend_mode() == BlendMode::Normal)
        );
    }

    #[test]
    fn merge_selected_down_handles_layer_stack_and_canvas_base() {
        let mut d = Doc::new(40, 40);
        d.image = RgbaImage::from_pixel(40, 40, Rgba([200, 120, 80, 255]));
        assert!(!d.merge_selected_down());

        let mut bottom = ImageLayer::new(
            "bottom".into(),
            DynamicImage::ImageRgba8(RgbaImage::from_pixel(10, 10, Rgba([255, 0, 0, 255]))),
        );
        bottom.x = 4;
        bottom.y = 4;
        d.push_layer(ComposeLayer::Image(bottom));

        let mut top = ImageLayer::new(
            "top".into(),
            DynamicImage::ImageRgba8(RgbaImage::from_pixel(10, 10, Rgba([0, 255, 0, 128]))),
        );
        top.x = 8;
        top.y = 8;
        d.push_layer(ComposeLayer::Image(top));

        let before_merge_flat = d.flattened().to_rgba8();
        d.selected = Some(1);
        assert!(d.merge_selected_down());
        assert_eq!(d.layers.len(), 1);
        assert_eq!(d.selected, Some(0));
        assert_eq!(d.layers[0].name(), "bottom");
        assert_eq!(d.layers[0].blend_mode(), BlendMode::Normal);
        assert_eq!(d.layer_bounds(0), Some((4.0, 4.0, 14.0, 14.0)));
        assert_eq!(d.flattened().to_rgba8(), before_merge_flat);

        // Undo restores both layers
        assert!(d.undo());
        assert_eq!(d.layers.len(), 2);
        assert_eq!(d.selected, Some(1));
        assert!(d.redo());
        assert_eq!(d.layers.len(), 1);
        assert_eq!(d.selected, Some(0));

        // Merge layer 0 into canvas base (preserving Multiply blend against base)
        d.set_selected_blend_mode(BlendMode::Multiply);
        assert_eq!(d.layers[0].blend_mode(), BlendMode::Multiply);
        let expected_canvas = d.flattened().to_rgba8();
        assert!(d.merge_selected_down());
        assert!(d.layers.is_empty());
        assert_eq!(d.selected, None);
        assert_eq!(d.image, expected_canvas);
        assert!(d.undo());
        assert_eq!(d.layers.len(), 1);
        assert_eq!(d.selected, Some(0));
        assert_eq!(d.layers[0].blend_mode(), BlendMode::Multiply);
    }

    #[test]
    fn center_flip_and_rotate_selected_layer_with_undo() {
        let mut d = Doc::new(100, 80);
        let mut img = RgbaImage::from_pixel(4, 2, Rgba([0, 0, 0, 255]));
        img.put_pixel(0, 0, Rgba([255, 0, 0, 255]));
        img.put_pixel(3, 0, Rgba([0, 0, 255, 255]));
        img.put_pixel(0, 1, Rgba([0, 255, 0, 255]));
        img.put_pixel(3, 1, Rgba([255, 255, 0, 255]));
        let mut layer = ImageLayer::new("tile".into(), DynamicImage::ImageRgba8(img));
        layer.x = 0;
        layer.y = 0;
        d.push_layer(ComposeLayer::Image(layer));

        d.center_selected_layer();
        assert_eq!(d.layer_bounds(0), Some((48.0, 39.0, 4.0, 2.0)));
        assert!(d.undo());
        assert_eq!(d.layer_bounds(0), Some((0.0, 0.0, 4.0, 2.0)));

        d.flip_selected_layer(true);
        if let ComposeLayer::Image(l) = &d.layers[0] {
            let rgba = l.image.to_rgba8();
            assert_eq!(rgba.get_pixel(0, 0).0, [0, 0, 255, 255]);
            assert_eq!(rgba.get_pixel(3, 0).0, [255, 0, 0, 255]);
        } else {
            panic!("expected image layer");
        }
        assert!(d.undo());

        d.flip_selected_layer(false);
        if let ComposeLayer::Image(l) = &d.layers[0] {
            let rgba = l.image.to_rgba8();
            assert_eq!(rgba.get_pixel(0, 0).0, [0, 255, 0, 255]);
            assert_eq!(rgba.get_pixel(0, 1).0, [255, 0, 0, 255]);
        } else {
            panic!("expected image layer");
        }
        assert!(d.undo());

        d.rotate_selected_layer(true);
        assert_eq!(
            d.layer_bounds(0).map(|(_, _, w, h)| (w, h)),
            Some((2.0, 4.0))
        );
        assert!(d.undo());
        assert_eq!(
            d.layer_bounds(0).map(|(_, _, w, h)| (w, h)),
            Some((4.0, 2.0))
        );
    }

    #[test]
    fn pro_doc_ops_histogram_remove_bg_auto_trim_and_frame_card() {
        let mut d = Doc::new(10, 10);
        let mut half = ImageLayer::new(
            "half".into(),
            DynamicImage::ImageRgba8(RgbaImage::from_pixel(5, 10, Rgba([255, 0, 0, 255]))),
        );
        half.x = 0;
        half.y = 0;
        d.push_layer(ComposeLayer::Image(half));

        let hist = d.compute_histogram();
        assert_eq!(hist.pixel_count, 100);
        assert_eq!(hist.r[255], 100);
        assert_eq!(hist.g[0], 50);
        assert_eq!(hist.g[255], 50);

        // Remove white background while preserving center square
        let mut bg_doc = Doc::new(10, 10);
        for y in 3..7 {
            for x in 3..7 {
                bg_doc.image.put_pixel(x, y, Rgba([0, 0, 0, 255]));
            }
        }
        bg_doc.apply_remove_background([255, 255, 255], 10.0, 0.0, true);
        assert_eq!(bg_doc.image.get_pixel(0, 0).0[3], 0);
        assert_eq!(bg_doc.image.get_pixel(5, 5).0, [0, 0, 0, 255]);
        assert!(bg_doc.undo());
        assert_eq!(bg_doc.image.get_pixel(0, 0).0, [255, 255, 255, 255]);

        // Auto-trim transparent border
        let mut trim_doc = Doc::new(12, 10);
        trim_doc.image = RgbaImage::from_pixel(12, 10, Rgba([0, 0, 0, 0]));
        for y in 3..6 {
            for x in 4..8 {
                trim_doc.image.put_pixel(x, y, Rgba([10, 20, 30, 255]));
            }
        }
        trim_doc.resized = false;
        let res = trim_doc.apply_auto_trim(TrimMode::Transparent);
        assert_eq!(
            res,
            TrimResult {
                x: 4,
                y: 3,
                width: 4,
                height: 3,
            }
        );
        assert_eq!(trim_doc.image.dimensions(), (4, 3));
        assert!(trim_doc.resized);
        assert!(trim_doc.undo());
        assert_eq!(trim_doc.image.dimensions(), (12, 10));

        // Frame card expands canvas and can be undone
        let mut frame_doc = Doc::new(20, 16);
        frame_doc.resized = false;
        frame_doc.apply_frame_card(FrameCardOptions {
            padding: 8,
            corner_radius: 4.0,
            shadow_sigma: 0.0,
            shadow_offset_x: 0,
            shadow_offset_y: 0,
            background_color: [240, 240, 240, 255],
            border_width: 2,
            border_color: [100, 100, 100, 255],
        });
        assert!(frame_doc.width() > 20 && frame_doc.height() > 16);
        assert!(frame_doc.resized);
        assert!(frame_doc.undo());
        assert_eq!(frame_doc.image.dimensions(), (20, 16));
    }
}
