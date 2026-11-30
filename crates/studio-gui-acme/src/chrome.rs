//! Chrome painting and hit registration around the canvas (toolbar, status bar).

use acme_core::{Logical, Painter, Rect};
use acme_text::{FontSystem, GlyphAtlas};
use acme_widgets::hit_bridge::HitRegistry;

use crate::contracts::Msg;
use crate::model::Model;

/// Text shaping state shared across frames.
pub struct TextCtx {
    pub fonts: FontSystem,
    pub atlas: GlyphAtlas,
}

impl TextCtx {
    pub fn new() -> Self {
        Self {
            fonts: FontSystem::new(),
            atlas: GlyphAtlas::default(),
        }
    }
}

impl Default for TextCtx {
    fn default() -> Self {
        Self::new()
    }
}

/// Result of building the chrome for one frame.
pub struct Chrome {
    /// Where the canvas is drawn, in logical pixels.
    pub canvas_rect: Rect<Logical>,
    /// Hit regions for chrome controls, resolved to messages.
    pub hits: HitRegistry<Msg>,
}

pub fn build_chrome(
    m: &Model,
    size: (f32, f32),
    scale: f32,
    text: &mut TextCtx,
    painter: &mut Painter<'_>,
) -> Chrome {
    let _ = (m, size, scale, text, painter);
    todo!("chrome is not implemented yet")
}
