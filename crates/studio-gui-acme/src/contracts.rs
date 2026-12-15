//! Frozen public contracts shared by every module of `studio-gui-acme`.
//! Changing these signatures affects all parallel workstreams; extend with care.

use std::path::PathBuf;

/// Smallest allowed zoom factor (document pixels to logical pixels).
pub const ZOOM_MIN: f32 = 0.02;
/// Largest allowed zoom factor.
pub const ZOOM_MAX: f32 = 32.0;

/// Maps document pixels to canvas-local logical pixels: `screen = doc * zoom + pan`.
/// `pan` is in logical pixels relative to the canvas rect's top-left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewTransform {
    pub zoom: f32,
    pub pan: (f32, f32),
}

impl ViewTransform {
    /// Converts a canvas-local screen point into document coordinates.
    /// `zoom` must be positive (every constructor and `zoom_about` keeps it in range).
    pub fn to_doc(&self, p: (f32, f32)) -> (f32, f32) {
        (
            (p.0 - self.pan.0) / self.zoom,
            (p.1 - self.pan.1) / self.zoom,
        )
    }

    /// Multiplies the zoom by `factor` (clamped to `ZOOM_MIN..=ZOOM_MAX`) while keeping
    /// the document point under `anchor` fixed on screen. Non-positive or non-finite
    /// factors are ignored.
    pub fn zoom_about(&mut self, anchor: (f32, f32), factor: f32) {
        if !(factor.is_finite() && factor > 0.0) {
            return;
        }
        let doc = self.to_doc(anchor);
        self.zoom = (self.zoom * factor).clamp(ZOOM_MIN, ZOOM_MAX);
        self.pan = (anchor.0 - doc.0 * self.zoom, anchor.1 - doc.1 * self.zoom);
    }

    /// Scales the document (`doc` in pixels) to fit inside `viewport` (logical pixels)
    /// and centers it. Zero-sized documents are treated as 1 pixel wide or tall.
    pub fn fit(doc: (u32, u32), viewport: (f32, f32)) -> Self {
        let dw = doc.0.max(1) as f32;
        let dh = doc.1.max(1) as f32;
        let zoom = (viewport.0 / dw)
            .min(viewport.1 / dh)
            .clamp(ZOOM_MIN, ZOOM_MAX);
        Self {
            zoom,
            pan: (
                (viewport.0 - dw * zoom) / 2.0,
                (viewport.1 - dh * zoom) / 2.0,
            ),
        }
    }
}

/// Every input the application can receive. Produced by the view, the host and
/// keyboard/pointer adapters; consumed only by `update::update`.
#[derive(Clone, Debug, PartialEq)]
pub enum Msg {
    Open,
    OpenPath(PathBuf),
    Save,
    SaveAs,
    Undo,
    Redo,
    ZoomAbout { anchor: (f32, f32), factor: f32 },
    PanBy(f32, f32),
    FitView,
    StrokeBegin((f32, f32)),
    StrokeTo((f32, f32)),
    StrokeEnd,
    CloseRequested,
    ToggleLang,
}

/// Side effects requested by `update::update` for the runtime to perform.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Redraw,
    SetTitle(String),
    CloseWindow,
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f32 = 1e-4;

    fn close(a: (f32, f32), b: (f32, f32)) -> bool {
        (a.0 - b.0).abs() < EPS && (a.1 - b.1).abs() < EPS
    }

    #[test]
    fn to_doc_inverts_screen_mapping() {
        let v = ViewTransform {
            zoom: 2.5,
            pan: (40.0, -10.0),
        };
        let doc = (13.0, 7.0);
        let screen = (doc.0 * v.zoom + v.pan.0, doc.1 * v.zoom + v.pan.1);
        assert!(close(v.to_doc(screen), doc));
    }

    #[test]
    fn zoom_about_keeps_anchor_document_point_fixed() {
        let mut v = ViewTransform {
            zoom: 1.0,
            pan: (12.0, 34.0),
        };
        let anchor = (150.0, 90.0);
        let before = v.to_doc(anchor);
        v.zoom_about(anchor, 3.0);
        assert!((v.zoom - 3.0).abs() < EPS);
        assert!(close(v.to_doc(anchor), before));
    }

    #[test]
    fn zoom_is_clamped_to_range() {
        let mut v = ViewTransform {
            zoom: 1.0,
            pan: (0.0, 0.0),
        };
        v.zoom_about((0.0, 0.0), 1e9);
        assert_eq!(v.zoom, ZOOM_MAX);
        v.zoom_about((0.0, 0.0), 1e-12);
        assert_eq!(v.zoom, ZOOM_MIN);
    }

    #[test]
    fn invalid_zoom_factors_are_ignored() {
        let start = ViewTransform {
            zoom: 2.0,
            pan: (5.0, 5.0),
        };
        for factor in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            let mut v = start;
            v.zoom_about((30.0, 30.0), factor);
            assert_eq!(v, start);
        }
    }

    #[test]
    fn fit_scales_and_centers_document() {
        let v = ViewTransform::fit((1000, 500), (500.0, 500.0));
        assert!((v.zoom - 0.5).abs() < EPS);
        assert!(close(v.pan, (0.0, 125.0)));
        let corner = v.to_doc((0.0, 125.0));
        assert!(close(corner, (0.0, 0.0)));
    }

    #[test]
    fn fit_clamps_tiny_and_empty_documents() {
        let tiny = ViewTransform::fit((1, 1), (1000.0, 1000.0));
        assert_eq!(tiny.zoom, ZOOM_MAX);
        let empty = ViewTransform::fit((0, 0), (100.0, 100.0));
        assert!(empty.zoom.is_finite());
        assert!(empty.zoom >= ZOOM_MIN);
    }
}
