//! Canvas presenter: paints the document composite as an AcmeUI image inside the
//! canvas rect, using the view transform for placement.

use acme_core::{ImageKey, Logical, Painter, Rect};
use studio_editor::doc::Doc;

use crate::contracts::ViewTransform;

/// Owns the stable texture identity used for the document composite.
pub struct CanvasPresenter {
    key: ImageKey,
}

impl CanvasPresenter {
    pub fn new(key: ImageKey) -> Self {
        Self { key }
    }

    /// The application-owned image key reused across frames.
    pub fn key(&self) -> ImageKey {
        self.key
    }

    /// Paints the document into `rect` (logical px) according to `view`.
    pub fn paint(
        &mut self,
        doc: &mut Doc,
        view: &ViewTransform,
        rect: Rect<Logical>,
        scale_factor: f32,
        painter: &mut Painter<'_>,
    ) {
        let _ = (doc, view, rect, scale_factor, painter);
        todo!("canvas painting is not implemented yet")
    }
}
