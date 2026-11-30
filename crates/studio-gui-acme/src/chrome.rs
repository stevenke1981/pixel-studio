//! Chrome painting and hit registration around the canvas (toolbar, status bar).
//!
//! AcmeUI ships layout, hit testing and quad painting for widgets, but no widget
//! painter that draws text. This module closes that gap for the editor chrome:
//! it lays out the [`crate::view::view`] tree, lets `painter_bridge` draw the
//! card, button and separator quads, and then shapes and emits every button and
//! label as a [`TextPrimitive`] itself.

use std::collections::HashSet;
use std::sync::OnceLock;

use acme_core::{
    AtlasUpload, Color, DrawCommand, GlyphDraw, GlyphFormat, Logical, NodeId, Painter, Point, Rect,
    RectStyle, Scene, TextPrimitive,
};
use acme_layout::{LayoutEngine, LayoutNode, LayoutSnapshot, WidgetLayoutContext};
use acme_text::{
    AtlasFormat, FontSystem, GlyphAtlas, PreparedText, TextConstraints, TextLayout, TextStyle,
    TextWrap,
};
use acme_theme::Theme;
use acme_widgets::hit_bridge::{HitRegistry, build_hit_layer};
use acme_widgets::painter_bridge::{
    node_logical_rect, paint_widget_tree_overlays_or_primitives, theme_color,
};
use acme_widgets::{ButtonState, LabelWrap, WidgetNode, label_align_offset};

use crate::contracts::Msg;
use crate::model::Model;
use crate::view::{view, zoom_text};

/// Text shaping state shared across frames.
pub struct TextCtx {
    pub fonts: FontSystem,
    /// Private on purpose: every chrome build clears it and [`merge_uploads`] zero-fills the
    /// gaps between glyphs, so a second user would lose its glyphs. Others need their own.
    atlas: GlyphAtlas,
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

/// The theme every chrome surface is drawn with.
pub fn chrome_theme() -> Theme {
    Theme::dark()
}

/// Pointer feedback for chrome controls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Interaction {
    pub hovered: Option<NodeId>,
    pub pressed: Option<NodeId>,
}

/// Builds the chrome from scratch. The glyph atlas starts empty on every build, so the
/// emitted scene carries every glyph it draws and depends on no earlier frame.
pub fn build_chrome(
    m: &Model,
    size: (f32, f32),
    scale: f32,
    text: &mut TextCtx,
    painter: &mut Painter<'_>,
) -> Chrome {
    build_chrome_with(m, size, scale, Interaction::default(), text, painter)
}

fn build_chrome_with(
    m: &Model,
    size: (f32, f32),
    scale: f32,
    interaction: Interaction,
    text: &mut TextCtx,
    painter: &mut Painter<'_>,
) -> Chrome {
    text.atlas.clear();
    text.atlas.begin_frame();
    let Some(frame) = layout_frame(m, size, scale, text) else {
        return Chrome {
            canvas_rect: Rect::new(0.0, 0.0, 0.0, 0.0),
            hits: HitRegistry::default(),
        };
    };
    paint_frame(&frame, interaction, text, painter);
    Chrome {
        canvas_rect: frame.canvas_rect,
        hits: build_hit_layer(&frame.tree, &frame.layout, &frame.snapshot, frame.window),
    }
}

// ---------------------------------------------------------------------------
// Cache
// ---------------------------------------------------------------------------

/// Everything the chrome's pixels and layout depend on.
#[derive(Debug, PartialEq)]
struct ChromeKey {
    size: (f32, f32),
    scale: f32,
    zh: bool,
    status: String,
    doc: (u32, u32),
    zoom: String,
    history: (bool, bool),
    interaction: Interaction,
}

impl ChromeKey {
    fn new(m: &Model, size: (f32, f32), scale: f32, interaction: Interaction) -> Self {
        Self {
            size: (clean_extent(size.0), clean_extent(size.1)),
            scale: clean_scale(scale),
            zh: m.zh,
            status: m.status.clone(),
            doc: (m.doc.width(), m.doc.height()),
            zoom: zoom_text(m.view.zoom),
            history: (m.doc.can_undo(), m.doc.can_redo()),
            interaction,
        }
    }
}

/// Retained chrome drawing, rebuilt only when one of its inputs changes.
///
/// The retained commands carry all glyph bitmaps they need in one upload per atlas page,
/// and [`ChromeCache::replay`] sends them with every frame. AcmeUI gives an application no
/// way to learn whether a scene reached the renderer, so this is what keeps labels intact
/// after a dropped scene, a lost device or a replaced renderer.
#[derive(Default)]
pub struct ChromeCache {
    built: Option<(ChromeKey, Chrome)>,
    commands: Vec<DrawCommand>,
    builds: u64,
}

impl ChromeCache {
    /// Makes the chrome current and returns it.
    pub fn update(
        &mut self,
        m: &Model,
        size: (f32, f32),
        scale: f32,
        interaction: Interaction,
        text: &mut TextCtx,
    ) -> &Chrome {
        let key = ChromeKey::new(m, size, scale, interaction);
        let current = self.built.take().filter(|(old, _)| *old == key);
        let entry = current.unwrap_or_else(|| {
            let mut painter = Painter::new();
            let chrome = build_chrome_with(m, size, scale, interaction, text, &mut painter);
            self.commands = painter.finish().commands().to_vec();
            merge_uploads(&mut self.commands);
            self.builds += 1;
            (key, chrome)
        });
        &self.built.insert(entry).1
    }

    /// The chrome of the last [`Self::update`].
    pub fn chrome(&self) -> Option<&Chrome> {
        self.built.as_ref().map(|(_, chrome)| chrome)
    }

    /// Appends the retained drawing to `scene`.
    pub fn replay(&self, scene: &mut Scene) {
        for command in &self.commands {
            scene.push(command.clone());
        }
    }

    /// Forces the next update to rebuild.
    pub fn invalidate(&mut self) {
        self.built = None;
    }

    /// How many times the chrome was built.
    pub fn builds(&self) -> u64 {
        self.builds
    }
}

/// Replaces the per-glyph uploads by one bounding rectangle per page and format, attached
/// to the first text command. Every upload becomes its own staging buffer on the GPU path,
/// so sending one per glyph with every frame would be wasteful.
fn merge_uploads(commands: &mut [DrawCommand]) {
    type Group = ((u32, GlyphFormat), Vec<AtlasUpload>);
    let mut groups: Vec<Group> = Vec::new();
    for command in commands.iter_mut() {
        let DrawCommand::Text(text) = command else {
            continue;
        };
        for upload in text.uploads.drain(..) {
            let id = (upload.page, upload.format);
            match groups.iter_mut().find(|(other, _)| *other == id) {
                Some((_, group)) => group.push(upload),
                None => groups.push((id, vec![upload])),
            }
        }
    }
    let merged: Vec<AtlasUpload> = groups.into_iter().map(merge_group).collect();
    let first_text = commands.iter_mut().find_map(|command| match command {
        DrawCommand::Text(text) => Some(text),
        _ => None,
    });
    if let Some(text) = first_text {
        text.uploads = merged;
    }
}

fn merge_group(((page, format), group): ((u32, GlyphFormat), Vec<AtlasUpload>)) -> AtlasUpload {
    let bpp = match format {
        GlyphFormat::Alpha8 => 1,
        GlyphFormat::Rgba8 => 4,
    };
    let (mut lo, mut hi) = ([u32::MAX; 2], [0; 2]);
    for upload in &group {
        for axis in 0..2 {
            lo[axis] = lo[axis].min(upload.origin[axis]);
            hi[axis] = hi[axis].max(upload.origin[axis] + upload.size[axis]);
        }
    }
    let size = [hi[0] - lo[0], hi[1] - lo[1]];
    let stride = size[0] as usize * bpp;
    let mut pixels = vec![0u8; stride * size[1] as usize];
    for upload in &group {
        let row_len = upload.size[0] as usize * bpp;
        let left = (upload.origin[0] - lo[0]) as usize * bpp;
        let top = (upload.origin[1] - lo[1]) as usize;
        for (row, src) in upload.pixels.chunks_exact(row_len).enumerate() {
            let at = (top + row) * stride + left;
            pixels[at..at + row_len].copy_from_slice(src);
        }
    }
    AtlasUpload {
        page,
        origin: lo,
        size,
        format,
        pixels,
    }
}

// ---------------------------------------------------------------------------
// Layout
// ---------------------------------------------------------------------------

/// One laid-out window: the widget tree, its layout nodes and their rects.
pub(crate) struct Frame {
    pub tree: WidgetNode<Msg>,
    pub layout: LayoutNode,
    pub snapshot: LayoutSnapshot,
    pub theme: Theme,
    pub ctx: WidgetLayoutContext,
    pub scale: f32,
    pub window: Rect<Logical>,
    pub canvas_rect: Rect<Logical>,
}

fn clean_extent(v: f32) -> f32 {
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

fn clean_scale(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 { v } else { 1.0 }
}

pub(crate) fn walk<'a>(
    widget: &'a WidgetNode<Msg>,
    layout: &'a LayoutNode,
    f: &mut dyn FnMut(&'a WidgetNode<Msg>, &'a LayoutNode),
) {
    f(widget, layout);
    for (child, child_layout) in widget.children().iter().zip(&layout.children) {
        walk(child, child_layout, f);
    }
}

pub(crate) fn layout_frame(
    m: &Model,
    size: (f32, f32),
    scale: f32,
    text: &mut TextCtx,
) -> Option<Frame> {
    let (w, h) = (clean_extent(size.0), clean_extent(size.1));
    let scale = clean_scale(scale);
    select_font(m.zh, &mut text.fonts);
    let theme = chrome_theme();
    let ctx = WidgetLayoutContext {
        body_font_size: theme.typography.body,
        body_line_height: theme.typography.body * theme.typography.line_height,
        label_font_size: theme.typography.label,
        control_height: theme.control_heights.md,
        scale_factor: scale,
    };
    let mut tree = view(m);
    // The root column must be exactly window sized; auto sizing is not guaranteed
    // to stretch a root flex container.
    if let WidgetNode::Column(root) = &mut tree {
        root.width = Some(w);
        root.height = Some(h);
    }
    let layout = tree.to_layout_with_context(NodeId::new(1), &ctx);
    let snapshot = LayoutEngine::new()
        .compute_with_text(&layout, (w, h), &mut text.fonts, scale)
        .ok()?;
    let window = Rect::new(0.0, 0.0, w, h);
    let mut canvas = None;
    walk(&tree, &layout, &mut |node, node_layout| {
        if matches!(node, WidgetNode::Canvas(_)) {
            canvas = node_logical_rect(&snapshot, node_layout.id);
        }
    });
    let canvas_rect = canvas
        .and_then(|rect| rect.intersect(&window))
        .unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0));
    Some(Frame {
        tree,
        layout,
        snapshot,
        theme,
        ctx,
        scale,
        window,
        canvas_rect,
    })
}

// ---------------------------------------------------------------------------
// Fonts
// ---------------------------------------------------------------------------

/// Every character of the zh-TW chrome labels, used to prove glyph coverage.
const CJK_PROBE: &str = "開啟儲存另存新檔復原重做符合視窗語言";

/// Outcome of looking for a font that can draw the zh-TW chrome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZhFont {
    /// Family forced as the default for zh-TW text; `None` keeps the system default.
    pub family: Option<String>,
    /// Whether every probe character resolved to its own real glyph.
    pub usable: bool,
}

static ZH_FONT: OnceLock<ZhFont> = OnceLock::new();

/// True when `fonts` draws each distinct probe character as a distinct glyph with
/// a bitmap. A missing font yields either no bitmap (counted in
/// `FallbackDiagnostics::missing_glyphs`) or one shared .notdef glyph, which
/// collapses the distinct atlas ids.
pub fn cjk_glyphs_render(fonts: &mut FontSystem) -> bool {
    let mut atlas = GlyphAtlas::new(512, 512);
    let layout = fonts.shape(
        CJK_PROBE,
        &TextStyle::default(),
        TextConstraints::default(),
        1.0,
    );
    let prepared = fonts.prepare(&layout, &mut atlas);
    let wanted = CJK_PROBE.chars().collect::<HashSet<_>>().len();
    let distinct = prepared
        .glyphs
        .iter()
        .map(|glyph| glyph.atlas_id)
        .collect::<HashSet<_>>()
        .len();
    fonts.diagnostics().missing_glyphs == 0
        && prepared.glyphs.len() == CJK_PROBE.chars().count()
        && distinct == wanted
}

/// Finds (once per process) the first installed family that draws the zh-TW
/// labels, trying `studio_editor`'s UI family first.
pub fn zh_font(fonts: &mut FontSystem) -> &'static ZhFont {
    ZH_FONT.get_or_init(|| {
        let preferred = studio_editor::fonts::ui_font_family();
        let candidates = [
            preferred,
            "Microsoft JhengHei UI",
            "Noto Sans CJK TC",
            "Noto Sans TC",
            "PingFang TC",
            "WenQuanYi Micro Hei",
        ];
        let mut tried = HashSet::new();
        for family in candidates {
            if family.is_empty() || !tried.insert(family) {
                continue;
            }
            fonts.set_default_family(Some(family));
            if cjk_glyphs_render(fonts) {
                return ZhFont {
                    family: Some(family.to_owned()),
                    usable: true,
                };
            }
        }
        fonts.set_default_family(None);
        ZhFont {
            family: None,
            usable: cjk_glyphs_render(fonts),
        }
    })
}

/// Applies the per-language default family. English keeps the system default.
fn select_font(zh: bool, fonts: &mut FontSystem) {
    if zh {
        let family = zh_font(fonts).family.clone();
        fonts.set_default_family(family.as_deref());
    } else {
        fonts.set_default_family(None);
    }
}

/// Font family for a button label. In the English UI only the language button holds CJK
/// text; it uses the same font as the zh-TW UI instead of whatever the fallback picks.
fn label_family(label: &str, fonts: &mut FontSystem) -> String {
    if label.is_ascii() || fonts.default_family().is_some() {
        return TextStyle::default().family;
    }
    let family = zh_font(fonts).family.clone();
    fonts.set_default_family(None); // probing may have left another family selected
    family.unwrap_or_else(|| TextStyle::default().family)
}

// ---------------------------------------------------------------------------
// Painting
// ---------------------------------------------------------------------------

fn snap(v: f32, scale: f32) -> f32 {
    (v * scale).round() / scale
}

fn glyph_format(format: AtlasFormat) -> GlyphFormat {
    match format {
        AtlasFormat::Alpha8 => GlyphFormat::Alpha8,
        AtlasFormat::Rgba8 => GlyphFormat::Rgba8,
    }
}

fn primitive(origin: (f32, f32), color: Color, prepared: PreparedText) -> TextPrimitive {
    TextPrimitive {
        origin: Point::new(origin.0, origin.1),
        color,
        glyphs: prepared
            .glyphs
            .iter()
            .map(|glyph| GlyphDraw {
                x: glyph.x as f32,
                y: glyph.y as f32,
                width: glyph.width as f32,
                height: glyph.height as f32,
                atlas_x: glyph.atlas_x,
                atlas_y: glyph.atlas_y,
                atlas_page: glyph.atlas_page,
                format: glyph_format(glyph.format),
            })
            .collect(),
        uploads: prepared
            .uploads
            .iter()
            .map(|region| AtlasUpload {
                page: region.page,
                origin: [region.x, region.y],
                size: [region.width, region.height],
                format: glyph_format(region.format),
                pixels: region.pixels.clone(),
            })
            .collect(),
    }
}

/// Shapes one unwrapped line. `ellipsis_width` shortens it to fit that width.
fn shape_line(
    fonts: &mut FontSystem,
    s: &str,
    style: &TextStyle,
    scale: f32,
    ellipsis_width: Option<f32>,
) -> TextLayout {
    match ellipsis_width {
        Some(width) => fonts.shape_with_ellipsis(s, style, width, scale),
        None => fonts.shape(
            s,
            style,
            TextConstraints {
                max_width: None,
                wrap: TextWrap::None,
            },
            scale,
        ),
    }
}

/// Emits `shaped` with its left edge at `x`, vertically centred in `top..top + height`.
#[allow(clippy::too_many_arguments)]
fn emit_run(
    painter: &mut Painter<'_>,
    text: &mut TextCtx,
    shaped: &TextLayout,
    x: f32,
    top: f32,
    height: f32,
    color: Color,
    scale: f32,
) {
    let y = top + (height - shaped.height).max(0.0) / 2.0 + shaped.baseline;
    let prepared = text.fonts.prepare(shaped, &mut text.atlas);
    painter.text_primitive(primitive((snap(x, scale), snap(y, scale)), color, prepared));
}

fn paint_frame(
    frame: &Frame,
    interaction: Interaction,
    text: &mut TextCtx,
    painter: &mut Painter<'_>,
) {
    // Quads: card backgrounds, button chrome, separators. The canvas widget has no
    // paint callback, so the canvas interior stays untouched.
    paint_widget_tree_overlays_or_primitives(
        &frame.tree,
        &frame.layout,
        &frame.snapshot,
        &frame.theme,
        painter,
    );
    let (theme, ctx, scale) = (&frame.theme, &frame.ctx, frame.scale);
    walk(&frame.tree, &frame.layout, &mut |node, layout| {
        let Some(rect) = node_logical_rect(&frame.snapshot, layout.id) else {
            return;
        };
        let (x, y) = (rect.origin.x.get(), rect.origin.y.get());
        let (w, h) = (rect.size.width.get(), rect.size.height.get());
        match node {
            WidgetNode::Button(button) => {
                let style = TextStyle {
                    font_size: button.style.font_size.unwrap_or(ctx.label_font_size),
                    line_height: button.style.line_height.unwrap_or(ctx.body_line_height),
                    family: label_family(&button.label, &mut text.fonts),
                    ..TextStyle::default()
                };
                let shaped = shape_line(&mut text.fonts, &button.label, &style, scale, None);
                let state = ButtonState {
                    hovered: interaction.hovered == Some(layout.id),
                    pressed: interaction.pressed == Some(layout.id),
                    focused: false,
                };
                let resolved = button.resolve_style(theme, ButtonState::default());
                // The bridge only paints the resting state; cover it. The tint amounts are
                // AcmeUI's own for custom backgrounds: the dark theme's hover token equals
                // the resting color of these buttons, so it would not show.
                if !button.disabled && state != ButtonState::default() {
                    let amount = if state.pressed { 0.16 } else { 0.08 };
                    let fill = resolved.background.lerp(theme.colors.foreground, amount);
                    painter.rect(
                        rect,
                        RectStyle::solid(theme_color(fill))
                            .radius(button.style.border_radius.unwrap_or(theme.radii.md))
                            .border(button.resolved_border_width(), theme_color(resolved.border)),
                    );
                }
                let color = theme_color(resolved.foreground);
                let left = button.label_x(x, w, shaped.width);
                emit_run(painter, text, &shaped, left, y, h, color, scale);
            }
            WidgetNode::Label(label) => {
                let style = TextStyle {
                    font_size: label
                        .style
                        .font_size
                        .or(label.font_size)
                        .unwrap_or(ctx.body_font_size),
                    line_height: label
                        .style
                        .line_height
                        .or(label.line_height)
                        .unwrap_or(ctx.body_line_height),
                    ..TextStyle::default()
                };
                let truncate = label.style.truncate == Some(true) && label.wrap == LabelWrap::None;
                let shaped = shape_line(
                    &mut text.fonts,
                    &label.text,
                    &style,
                    scale,
                    truncate.then_some(w),
                );
                let left = x + label_align_offset(
                    label.style.text_align.unwrap_or_default(),
                    w,
                    shaped.width,
                );
                let color = theme_color(label.color.unwrap_or(theme.colors.foreground));
                if truncate {
                    painter.with_clip(rect, |p| {
                        emit_run(p, text, &shaped, left, y, h, color, scale);
                    });
                } else {
                    emit_run(painter, text, &shaped, left, y, h, color, scale);
                }
            }
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use acme_core::ClickDetector;
    use acme_render_cpu::CpuRenderer;

    const SIZES: [(f32, f32); 5] = [
        (900.0, 600.0),
        (1000.0, 700.0),
        (1400.0, 860.0),
        (1920.0, 1080.0),
        (2560.0, 1440.0),
    ];
    const SCALES: [f32; 4] = [1.0, 1.25, 1.5, 2.0];
    const SHOT_DIR: &str = "C:\\Users\\steven\\AppData\\Local\\Temp\\claude\\8cb659282242362f\\e01b3997-791e-44c9-a0a4-a9a527142c00\\scratchpad\\chrome-shots";

    fn model(zh: bool, history: bool) -> Model {
        let mut m = Model::new(zh);
        m.status = if zh { "已就緒" } else { "Ready" }.to_owned();
        if history {
            m.doc.checkpoint();
            m.doc.checkpoint();
            assert!(m.doc.undo());
            assert!(m.doc.can_undo() && m.doc.can_redo());
        }
        m
    }

    /// Reports (never fails) whether this machine can draw zh-TW text.
    fn zh_available() -> bool {
        let mut fonts = FontSystem::new();
        let font = zh_font(&mut fonts).clone();
        eprintln!(
            "[chrome] system faces: {}; zh-TW font: family={:?} usable={}{}",
            fonts.diagnostics().system_faces,
            font.family,
            font.usable,
            if font.usable {
                ""
            } else {
                " -> NO CJK-capable font installed: glyph/ink assertions for zh-TW are SKIPPED on this machine"
            }
        );
        font.usable
    }

    fn languages() -> Vec<bool> {
        if zh_available() {
            vec![false, true]
        } else {
            vec![false]
        }
    }

    struct Control {
        key: String,
        text: String,
        rect: Rect<Logical>,
        disabled: bool,
        button: bool,
    }

    fn xywh(r: Rect<Logical>) -> (f32, f32, f32, f32) {
        (
            r.origin.x.get(),
            r.origin.y.get(),
            r.size.width.get(),
            r.size.height.get(),
        )
    }

    fn controls(frame: &Frame) -> Vec<Control> {
        let mut out = Vec::new();
        walk(&frame.tree, &frame.layout, &mut |node, layout| {
            let rect = node_logical_rect(&frame.snapshot, layout.id).expect("laid out");
            match node {
                WidgetNode::Button(b) => out.push(Control {
                    key: b.key.as_str().to_owned(),
                    text: b.label.clone(),
                    rect,
                    disabled: b.disabled,
                    button: true,
                }),
                WidgetNode::Label(l) if !l.text.is_empty() => out.push(Control {
                    key: format!("label:{}", l.text),
                    text: l.text.clone(),
                    rect,
                    disabled: false,
                    button: false,
                }),
                _ => {}
            }
        });
        out
    }

    fn expected(key: &str) -> Msg {
        match key {
            "open" => Msg::Open,
            "save" => Msg::Save,
            "save-as" => Msg::SaveAs,
            "undo" => Msg::Undo,
            "redo" => Msg::Redo,
            "fit" => Msg::FitView,
            "lang" => Msg::ToggleLang,
            other => panic!("unexpected button key {other}"),
        }
    }

    fn click(reg: &HitRegistry<Msg>, button: u16, at: (f32, f32)) -> Vec<Msg> {
        let mut detector = ClickDetector::new();
        let point = Point::new(at.0, at.1);
        reg.handle_pointer_button(&mut detector, button, true, point, 1.0);
        reg.handle_pointer_button(&mut detector, button, false, point, 1.05)
            .messages
    }

    fn centre(r: Rect<Logical>) -> (f32, f32) {
        let (x, y, w, h) = xywh(r);
        (x + w / 2.0, y + h / 2.0)
    }

    fn registry(m: &Model, size: (f32, f32), scale: f32) -> Chrome {
        let mut text = TextCtx::new();
        let mut painter = Painter::new();
        build_chrome(m, size, scale, &mut text, &mut painter)
    }

    #[test]
    fn enabled_buttons_emit_exactly_their_message() {
        for zh in languages() {
            for size in [(900.0, 600.0), (1400.0, 860.0)] {
                for scale in SCALES {
                    let m = model(zh, true);
                    let mut text = TextCtx::new();
                    let frame = layout_frame(&m, size, scale, &mut text).unwrap();
                    let chrome = registry(&m, size, scale);
                    let buttons: Vec<_> =
                        controls(&frame).into_iter().filter(|c| c.button).collect();
                    assert_eq!(buttons.len(), 7);
                    for b in buttons {
                        assert!(!b.disabled, "{} should be enabled", b.key);
                        assert_eq!(
                            click(&chrome.hits, 0, centre(b.rect)),
                            vec![expected(&b.key)],
                            "{} zh={zh} size={size:?} scale={scale}",
                            b.key
                        );
                        // Only the primary button activates.
                        assert!(click(&chrome.hits, 1, centre(b.rect)).is_empty());
                    }
                }
            }
        }
    }

    #[test]
    fn disabled_undo_and_redo_emit_nothing() {
        for zh in languages() {
            let m = model(zh, false);
            let size = (900.0, 600.0);
            let mut text = TextCtx::new();
            let frame = layout_frame(&m, size, 1.0, &mut text).unwrap();
            let chrome = registry(&m, size, 1.0);
            let mut seen = 0;
            for c in controls(&frame).into_iter().filter(|c| c.button) {
                let got = click(&chrome.hits, 0, centre(c.rect));
                if c.key == "undo" || c.key == "redo" {
                    seen += 1;
                    assert!(c.disabled);
                    assert!(got.is_empty(), "{} must not emit while disabled", c.key);
                } else {
                    assert_eq!(got, vec![expected(&c.key)]);
                }
            }
            assert_eq!(seen, 2);
        }
    }

    #[test]
    fn clicks_inside_the_canvas_emit_nothing_and_register_no_hit() {
        for size in SIZES {
            for scale in [1.0, 2.0] {
                let m = model(false, true);
                let chrome = registry(&m, size, scale);
                let (x, y, w, h) = xywh(chrome.canvas_rect);
                assert!(w > 0.0 && h > 0.0);
                for fx in [0.0, 0.25, 0.5, 0.75, 0.999] {
                    for fy in [0.0, 0.25, 0.5, 0.75, 0.999] {
                        let at = (x + w * fx, y + h * fy);
                        assert!(chrome.hits.hit_test(Point::new(at.0, at.1)).is_none());
                        assert!(click(&chrome.hits, 0, at).is_empty());
                    }
                }
            }
        }
    }

    #[test]
    fn layout_invariants_hold_across_sizes_scales_and_languages() {
        for zh in languages() {
            for size in SIZES {
                for scale in SCALES {
                    let mut m = model(zh, true);
                    m.status = "x".repeat(400); // must truncate, not push the bar apart
                    let mut text = TextCtx::new();
                    let f = layout_frame(&m, size, scale, &mut text).unwrap();
                    let ctx = format!("zh={zh} size={size:?} scale={scale}");
                    let (cx, cy, cw, ch) = xywh(f.canvas_rect);
                    assert!(cw > 0.0 && ch > 0.0, "{ctx}");
                    assert!(cx >= 0.0 && cy >= 0.0, "{ctx}");
                    assert!(
                        cx + cw <= size.0 + 0.01 && cy + ch <= size.1 + 0.01,
                        "{ctx}"
                    );
                    let find = |key: &str| {
                        let mut rect = None;
                        walk(&f.tree, &f.layout, &mut |n, l| {
                            if n.key().is_some_and(|k| k.as_str() == key) {
                                rect = node_logical_rect(&f.snapshot, l.id);
                            }
                        });
                        xywh(rect.unwrap_or_else(|| panic!("{key} missing: {ctx}")))
                    };
                    let (_, ty, tw, th) = find("toolbar");
                    let (_, sy, sw, sh) = find("statusbar");
                    assert!(ty + th <= cy + 0.01, "toolbar overlaps canvas: {ctx}");
                    assert!(sy >= cy + ch - 0.01, "status bar overlaps canvas: {ctx}");
                    assert!(
                        (tw - size.0).abs() < 0.01 && (sw - size.0).abs() < 0.01,
                        "{ctx}"
                    );
                    assert!(sy + sh <= size.1 + 0.01, "{ctx}");
                    if size == (900.0, 600.0) {
                        // 44 toolbar + 1 + 1 separators + 28 status bar.
                        assert_eq!(ch, 600.0 - 44.0 - 1.0 - 1.0 - 28.0, "{ctx}");
                    }

                    let all = controls(&f);
                    let buttons: Vec<_> = all.iter().filter(|c| c.button).collect();
                    for pair in buttons.windows(2) {
                        let (a, b) = (xywh(pair[0].rect), xywh(pair[1].rect));
                        assert!(a.0 + a.2 <= b.0 + 0.01, "buttons overlap: {ctx}");
                    }
                    for c in &all {
                        let (x, y, w, h) = xywh(c.rect);
                        assert!(
                            x >= 0.0 && x + w <= size.0 + 0.01,
                            "{} outside: {ctx}",
                            c.key
                        );
                        if c.button {
                            assert!(y >= ty && y + h <= ty + th + 0.01, "{ctx}");
                        } else {
                            assert!(y >= sy && y + h <= sy + sh + 0.01, "{ctx}");
                        }
                    }
                    // Labels fit: a button is at least as wide as its shaped text plus
                    // the layout padding; non-truncating labels are as wide as their text.
                    for c in all.iter().filter(|c| c.button) {
                        let style = TextStyle {
                            font_size: f.ctx.label_font_size,
                            line_height: f.ctx.body_line_height,
                            ..TextStyle::default()
                        };
                        let shaped = shape_line(&mut text.fonts, &c.text, &style, scale, None);
                        assert!(
                            xywh(c.rect).2 >= shaped.width + 20.0 - 0.01,
                            "button {} clips its label at {ctx}",
                            c.key
                        );
                    }
                    let zoom = all.last().unwrap();
                    assert!(
                        zoom.key.starts_with("label:") && zoom.text.ends_with('%'),
                        "zoom label must stay last and visible: {ctx}"
                    );
                }
            }
        }
    }

    #[test]
    fn tiny_zero_and_hostile_sizes_do_not_panic() {
        let sizes = [
            (0.0, 0.0),
            (1.0, 1.0),
            (10.0, 10.0),
            (100.0, 50.0),
            (300.0, 20.0),
            (900.0, 0.0),
            (0.0, 600.0),
            (-5.0, 10.0),
            (f32::NAN, 100.0),
            (f32::INFINITY, f32::INFINITY),
        ];
        for zh in languages() {
            for size in sizes {
                for scale in [0.0, -1.0, f32::NAN, 1.0, 1.25, 2.0] {
                    let m = model(zh, true);
                    let mut text = TextCtx::new();
                    let mut painter = Painter::with_clear(Color::TRANSPARENT);
                    let chrome = build_chrome(&m, size, scale, &mut text, &mut painter);
                    painter.finish_checked().expect("scene balanced");
                    let (_, _, w, h) = xywh(chrome.canvas_rect);
                    assert!(w.is_finite() && h.is_finite() && w >= 0.0 && h >= 0.0);
                    if size.0.is_finite() && size.1.is_finite() {
                        let (x, y, ..) = xywh(chrome.canvas_rect);
                        assert!(x + w <= size.0.max(0.0) + 0.01);
                        assert!(y + h <= size.1.max(0.0) + 0.01);
                    }
                }
            }
        }
    }

    /// Renders one fresh frame (fresh text context, so every glyph upload is in the
    /// scene) and returns the scene, the CPU pixels and the frame layout.
    fn render(m: &Model, size: (f32, f32), scale: f32) -> (Scene, Vec<u32>, (u32, u32), Frame) {
        let mut text = TextCtx::new();
        let frame = layout_frame(m, size, scale, &mut text).unwrap();
        let mut painter = Painter::with_clear(theme_color(frame.theme.colors.background));
        build_chrome(m, size, scale, &mut text, &mut painter);
        let scene = painter.finish_checked().expect("scene validates");
        scene.validate().expect("scene validates");
        let dims = (
            (size.0 * scale).ceil() as u32,
            (size.1 * scale).ceil() as u32,
        );
        let mut renderer = CpuRenderer::new(dims.0, dims.1, scale).unwrap();
        renderer.render_scene(&scene).expect("cpu render");
        let pixels = renderer.pixels().to_vec();
        (scene, pixels, dims, frame)
    }

    fn ink_bounds(prim: &TextPrimitive, scale: f32) -> (f32, f32, f32, f32) {
        let (ox, oy) = (prim.origin.x.get() * scale, prim.origin.y.get() * scale);
        let mut b = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for g in &prim.glyphs {
            b.0 = b.0.min(ox + g.x);
            b.1 = b.1.min(oy + g.y);
            b.2 = b.2.max(ox + g.x + g.width);
            b.3 = b.3.max(oy + g.y + g.height);
        }
        b
    }

    #[test]
    fn painted_scene_shows_ink_inside_every_label_and_is_not_clipped() {
        for zh in languages() {
            for size in [(900.0, 600.0), (1400.0, 860.0)] {
                for scale in SCALES {
                    let m = model(zh, true);
                    let (scene, pixels, dims, frame) = render(&m, size, scale);
                    let ctx = format!("zh={zh} size={size:?} scale={scale}");
                    let all = controls(&frame);
                    let texts: Vec<&TextPrimitive> = scene
                        .commands()
                        .iter()
                        .filter_map(|c| match c {
                            DrawCommand::Text(t) => Some(t),
                            _ => None,
                        })
                        .collect();
                    assert_eq!(texts.len(), all.len(), "one text run per label: {ctx}");
                    for control in &all {
                        let (x, y, w, h) = xywh(control.rect);
                        let (px, py, pw, ph) = (x * scale, y * scale, w * scale, h * scale);
                        // Ink pixel count: pixels differing from the local background.
                        let reference_x = if control.button { px + 3.0 } else { 2.0 };
                        let reference_y = py + ph / 2.0;
                        let at = |fx: f32, fy: f32| {
                            pixels[(fy as usize).min(dims.1 as usize - 1) * dims.0 as usize
                                + (fx as usize).min(dims.0 as usize - 1)]
                        };
                        let background = at(reference_x, reference_y);
                        let mut ink = 0;
                        for yy in py.floor() as u32..((py + ph).ceil() as u32).min(dims.1) {
                            for xx in px.floor() as u32..((px + pw).ceil() as u32).min(dims.0) {
                                if pixels[yy as usize * dims.0 as usize + xx as usize] != background
                                {
                                    ink += 1;
                                }
                            }
                        }
                        assert!(
                            ink >= 8,
                            "no ink in '{}' rect ({ink} px) at {ctx}",
                            control.text
                        );
                        // The run belonging to this rect has its ink fully inside it.
                        let run = texts
                            .iter()
                            .find(|t| {
                                let b = ink_bounds(t, scale);
                                let (cx, cy) = ((b.0 + b.2) / 2.0, (b.1 + b.3) / 2.0);
                                cx >= px && cx <= px + pw && cy >= py && cy <= py + ph
                            })
                            .unwrap_or_else(|| panic!("no run for '{}' at {ctx}", control.text));
                        let b = ink_bounds(run, scale);
                        assert!(
                            b.0 >= px - 1.0 && b.2 <= px + pw + 1.0,
                            "'{}' clipped horizontally {b:?} vs {:?} at {ctx}",
                            control.text,
                            (px, pw)
                        );
                        assert!(
                            b.1 >= py - 1.0 && b.3 <= py + ph + 1.0,
                            "'{}' clipped vertically {b:?} vs {:?} at {ctx}",
                            control.text,
                            (py, ph)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn zh_and_en_render_different_text_with_real_glyphs() {
        if !zh_available() {
            eprintln!(
                "[chrome] SKIP zh_and_en_render_different_text_with_real_glyphs: no CJK font"
            );
            return;
        }
        let size = (900.0, 600.0);
        let (en_scene, en_pixels, ..) = render(&model(false, true), size, 1.0);
        let (zh_scene, zh_pixels, ..) = render(&model(true, true), size, 1.0);
        assert_ne!(en_pixels, zh_pixels);
        let glyph_counts = |scene: &Scene| {
            scene
                .commands()
                .iter()
                .filter_map(|c| match c {
                    DrawCommand::Text(t) => Some(t.glyphs.len()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_ne!(glyph_counts(&en_scene), glyph_counts(&zh_scene));
        // acme_text diagnostics: every zh label resolves each character to a real,
        // distinct glyph bitmap (no missing glyphs, no shared .notdef tofu).
        let mut text = TextCtx::new();
        select_font(true, &mut text.fonts);
        for key in [
            crate::strings::StrKey::Open,
            crate::strings::StrKey::Save,
            crate::strings::StrKey::SaveAs,
            crate::strings::StrKey::Undo,
            crate::strings::StrKey::Redo,
            crate::strings::StrKey::Fit,
            crate::strings::StrKey::Language,
        ] {
            let label = crate::strings::tr(true, key);
            let layout = text.fonts.shape(
                label,
                &TextStyle::default(),
                TextConstraints::default(),
                1.0,
            );
            let prepared = text.fonts.prepare(&layout, &mut text.atlas);
            let distinct_chars = label.chars().collect::<HashSet<_>>().len();
            let distinct_glyphs = prepared
                .glyphs
                .iter()
                .map(|g| g.atlas_id)
                .collect::<HashSet<_>>()
                .len();
            assert_eq!(text.fonts.diagnostics().missing_glyphs, 0, "{label}");
            assert_eq!(prepared.glyphs.len(), label.chars().count(), "{label}");
            assert_eq!(distinct_glyphs, distinct_chars, "tofu in {label}");
        }
    }

    #[test]
    fn repeated_frames_do_not_grow_the_glyph_atlas() {
        let mut text = TextCtx::new();
        let langs = languages();
        let mut after_warmup = 0;
        for frame in 0..120usize {
            let zh = langs[frame % langs.len()];
            let mut m = model(zh, frame % 3 != 0);
            m.status = format!("Frame {}", frame % 10); // few distinct glyphs, many frames
            m.view.zoom = 0.5 + (frame % 5) as f32;
            let mut painter = Painter::new();
            build_chrome(&m, (900.0, 600.0), 1.25, &mut text, &mut painter);
            painter.finish_checked().unwrap();
            if frame == 59 {
                after_warmup = text.atlas.len();
            }
        }
        assert!(after_warmup > 0);
        assert_eq!(
            text.atlas.len(),
            after_warmup,
            "atlas kept growing after warm-up"
        );
        assert_eq!(text.atlas.page_evictions(), 0);
    }

    /// Writes CPU-rendered PNGs of the chrome for a human to look at.
    /// Run with `cargo test -p studio-gui-acme -- --ignored write_chrome_screenshots`.
    #[test]
    #[ignore = "writes PNG files for manual review"]
    fn write_chrome_screenshots() {
        std::fs::create_dir_all(SHOT_DIR).unwrap();
        for zh in languages() {
            for size in [(900.0, 600.0), (1400.0, 860.0)] {
                let mut m = model(zh, true);
                m.status = if zh {
                    "已開啟 photo.png".to_owned()
                } else {
                    "Opened photo.png".to_owned()
                };
                m.view.zoom = 0.75;
                // Mid-grey stand-in so the canvas slot is visible in the shot.
                let (_, pixels, dims, frame) = render(&m, size, 1.0);
                let mut img = image::RgbImage::new(dims.0, dims.1);
                for (i, px) in pixels.iter().enumerate() {
                    img.put_pixel(
                        (i as u32) % dims.0,
                        (i as u32) / dims.0,
                        image::Rgb([(px >> 16) as u8, (px >> 8) as u8, *px as u8]),
                    );
                }
                let (cx, cy, cw, ch) = xywh(frame.canvas_rect);
                for y in cy as u32..(cy + ch) as u32 {
                    for x in cx as u32..(cx + cw) as u32 {
                        img.put_pixel(x, y, image::Rgb([0x3a, 0x3a, 0x3a]));
                    }
                }
                let name = format!(
                    "chrome_{}_{}x{}.png",
                    if zh { "zh" } else { "en" },
                    size.0,
                    size.1
                );
                let path = std::path::Path::new(SHOT_DIR).join(name);
                img.save(&path).unwrap();
                eprintln!("[chrome] wrote {}", path.display());
            }
        }
    }
}
