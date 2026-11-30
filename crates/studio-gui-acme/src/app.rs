//! Application shell: adapts AcmeUI platform events to [`Msg`], runs them through
//! [`update`], performs the resulting effects and builds one scene per frame.
//!
//! Pointer moves are applied to the document as they arrive and only request a redraw; the
//! platform merges those requests, so a frame shows every point received since the last one.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use acme_core::{
    ClickDetector, ClickDetectorConfig, CursorHint, ImageKey, Logical, Painter, Point, Rect, Scene,
};
use acme_platform::{
    Application, CursorIcon, FrameContext, KeyInput, PlatformEvent, PlatformKey, WindowConfig,
    WindowId, WindowRequest,
};
use acme_widgets::painter_bridge::theme_color;
use anyhow::Result;
use image::DynamicImage;

use crate::canvas::{CanvasPresenter, PaintStats};
use crate::chrome::{Chrome, ChromeCache, Interaction, TextCtx, chrome_theme};
use crate::contracts::{Effect, Msg, ViewTransform};
use crate::host::Host;
use crate::model::Model;
use crate::strings::{StrKey, detect_zh, tr};
use crate::update::update;

/// Texture identity of the document image.
const CANVAS_KEY: ImageKey = ImageKey::new(1);
/// Same steps as the Slint app: wheel notch, keyboard zoom in and out.
const WHEEL_ZOOM: f32 = 1.15;
const KEY_ZOOM_IN: f32 = 1.25;
const KEY_ZOOM_OUT: f32 = 0.8;
/// AcmeUI reports 32 logical px per wheel line, Slint 60; this keeps the Slint distance.
const WHEEL_LINE: f32 = 60.0 / 32.0;

const LEFT: u16 = 0;
const MIDDLE: u16 = 2;

/// What the held pointer button is doing. The press position decides, for the whole drag.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Drag {
    None,
    Chrome,
    Paint,
    Pan { button: u16, last: (f32, f32) },
}

/// Passes everything on and remembers whether a modal dialog was shown.
struct DialogWatch<'a> {
    host: &'a mut dyn Host,
    shown: bool,
}

impl Host for DialogWatch<'_> {
    fn pick_open(&mut self, zh: bool) -> Option<PathBuf> {
        self.shown = true;
        self.host.pick_open(zh)
    }
    fn pick_save(&mut self, zh: bool, suggested: &str) -> Option<PathBuf> {
        self.shown = true;
        self.host.pick_save(zh, suggested)
    }
    fn confirm_discard(&mut self, zh: bool) -> bool {
        self.shown = true;
        self.host.confirm_discard(zh)
    }
    fn confirm_overwrite(&mut self, zh: bool, p: &Path) -> bool {
        self.shown = true;
        self.host.confirm_overwrite(zh, p)
    }
    fn exists(&mut self, p: &Path) -> bool {
        self.host.exists(p)
    }
    fn load(&mut self, p: &Path) -> Result<DynamicImage> {
        self.host.load(p)
    }
    fn save(&mut self, img: &DynamicImage, p: &Path) -> Result<()> {
        self.host.save(img, p)
    }
}

/// Input that starts something. Releases always pass, so nothing stays held down.
fn starts_something(event: &PlatformEvent) -> bool {
    matches!(
        event,
        PlatformEvent::PointerButton { pressed: true, .. }
            | PlatformEvent::Key { pressed: true, .. }
            | PlatformEvent::Scroll { .. }
            | PlatformEvent::FileDropped { .. }
    )
}

/// Timings of the last [`Application::frame`] call.
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameStats {
    /// Chrome cache check (and rebuild) plus replay into the scene.
    pub chrome: Duration,
    /// Canvas presenter, including compositing and resampling.
    pub canvas: Duration,
    pub total: Duration,
    /// Details of the canvas part.
    pub paint: PaintStats,
}

pub struct App {
    pub model: Model,
    pub host: Box<dyn Host>,
    text: TextCtx,
    canvas: CanvasPresenter,
    chrome: ChromeCache,
    clicks: ClickDetector,
    /// Client size in logical pixels and scale factor, once known.
    window: Option<((f32, f32), f32)>,
    fitted: bool,
    pointer: (f32, f32),
    drag: Drag,
    /// The pointer left the window mid-drag and it is not yet known whether the window
    /// still captures it.
    left_window: bool,
    space: bool,
    cursor: CursorIcon,
    dropped: Vec<PathBuf>,
    /// A modal dialog was just open. Input meant for the window behind it was queued and is
    /// replayed next; it is ignored until the event queue has drained (`background_tick`).
    after_dialog: bool,
    requests: Vec<WindowRequest>,
    started: Instant,
    stats: FrameStats,
}

impl App {
    pub fn new(host: Box<dyn Host>) -> Self {
        Self::with_language(host, detect_zh())
    }

    pub fn with_language(host: Box<dyn Host>, zh: bool) -> Self {
        Self {
            model: Model::new(zh),
            host,
            text: TextCtx::new(),
            canvas: CanvasPresenter::new(CANVAS_KEY),
            chrome: ChromeCache::default(),
            // Buttons cannot be dragged, so small movement during a click is fine.
            clicks: ClickDetector::with_config(ClickDetectorConfig {
                drag_threshold_px: f32::MAX,
                ..ClickDetectorConfig::default()
            }),
            window: None,
            fitted: false,
            pointer: (-1.0, -1.0),
            drag: Drag::None,
            left_window: false,
            space: false,
            cursor: CursorIcon::Default,
            dropped: Vec::new(),
            after_dialog: false,
            // There is no text field; an active IME would swallow Space and shortcuts.
            requests: vec![WindowRequest::SetImeAllowed(false)],
            started: Instant::now(),
            stats: FrameStats::default(),
        }
    }

    /// Opens a file; failures are shown in the status bar.
    pub fn open_path(&mut self, path: &Path) -> bool {
        self.dispatch(Msg::OpenPath(path.to_path_buf()))
    }

    /// Where the canvas is drawn, in logical pixels (empty before the size is known).
    pub fn canvas_rect(&self) -> Rect<Logical> {
        self.chrome
            .chrome()
            .map_or(Rect::new(0.0, 0.0, 0.0, 0.0), |c| c.canvas_rect)
    }

    pub fn frame_stats(&self) -> FrameStats {
        self.stats
    }

    /// How many times the chrome was laid out and shaped.
    pub fn chrome_builds(&self) -> u64 {
        self.chrome.builds()
    }

    /// Runs one message and performs its effects. Returns whether to redraw.
    fn dispatch(&mut self, msg: Msg) -> bool {
        let effects = self.run(msg);
        let (redraw, close) = self.perform(effects);
        if close {
            self.requests.push(WindowRequest::Close);
        }
        redraw
    }

    fn run(&mut self, msg: Msg) -> Vec<Effect> {
        let mut host = DialogWatch {
            host: self.host.as_mut(),
            shown: false,
        };
        let effects = update(&mut self.model, msg, &mut host);
        if host.shown {
            // Whatever was held when the dialog opened was released over the dialog.
            self.after_dialog = true;
            self.drag = Drag::None;
            self.left_window = false;
            self.space = false;
            self.clicks.cancel();
        }
        effects
    }

    /// Returns (redraw, close).
    fn perform(&mut self, effects: Vec<Effect>) -> (bool, bool) {
        let (mut redraw, mut close) = (false, false);
        for effect in effects {
            match effect {
                Effect::Redraw => redraw = true,
                Effect::SetTitle(title) => self.requests.push(WindowRequest::SetTitle(title)),
                Effect::CloseWindow => close = true,
            }
        }
        (redraw, close)
    }

    // ----- layout -----

    fn update_chrome(&mut self) {
        let Some((size, scale)) = self.window else {
            return;
        };
        let interaction = self.interaction();
        self.chrome
            .update(&self.model, size, scale, interaction, &mut self.text);
    }

    /// Adopts a window size: lays out the chrome and adapts the view to the new canvas.
    fn set_window(&mut self, size: (f32, f32), scale: f32) {
        self.window = Some((size, scale));
        self.update_chrome();
        let rect = self.canvas_rect();
        let new = (rect.size.width.get(), rect.size.height.get());
        let old = self.model.viewport;
        if new == old || !(new.0 > 0.0 && new.1 > 0.0) {
            return;
        }
        let doc = (self.model.doc.width(), self.model.doc.height());
        let was_fit = !self.fitted || self.model.view == ViewTransform::fit(doc, old);
        self.model.viewport = new;
        self.fitted = true;
        if was_fit {
            self.dispatch(Msg::FitView);
        } else {
            // Keep the document point in the middle of the canvas where it is.
            self.dispatch(Msg::PanBy((new.0 - old.0) / 2.0, (new.1 - old.1) / 2.0));
        }
    }

    // ----- pointer -----

    fn canvas_local(&self, p: (f32, f32)) -> (f32, f32) {
        let origin = self.canvas_rect().origin;
        (p.0 - origin.x.get(), p.1 - origin.y.get())
    }

    fn in_canvas(&self, p: (f32, f32)) -> bool {
        let size = self.canvas_rect().size;
        let (x, y) = self.canvas_local(p);
        x >= 0.0 && y >= 0.0 && x < size.width.get() && y < size.height.get()
    }

    fn doc_point(&self, p: (f32, f32)) -> (f32, f32) {
        self.model.view.to_doc(self.canvas_local(p))
    }

    fn interaction(&self) -> Interaction {
        let pressed = self.clicks.pressed().filter(|id| {
            let point = Point::new(self.pointer.0, self.pointer.1);
            let hit = self.chrome.chrome().and_then(|c| c.hits.hit_test(point));
            hit.is_some_and(|hit| hit.id == *id)
        });
        Interaction {
            hovered: self.clicks.hovered(),
            pressed,
        }
    }

    /// Feeds the pointer position to the chrome. Returns whether its look changed.
    fn hover(&mut self) -> bool {
        let before = self.interaction();
        if let Some(Chrome { hits, .. }) = self.chrome.chrome() {
            hits.handle_pointer_move(&mut self.clicks, Point::new(self.pointer.0, self.pointer.1));
        }
        self.interaction() != before
    }

    /// Feeds a primary button change to the chrome.
    fn chrome_button(&mut self, pressed: bool) -> bool {
        let Some(Chrome { hits, .. }) = self.chrome.chrome() else {
            return false;
        };
        let messages = hits
            .handle_pointer_button(
                &mut self.clicks,
                LEFT,
                pressed,
                Point::new(self.pointer.0, self.pointer.1),
                self.started.elapsed().as_secs_f64(),
            )
            .messages;
        for msg in messages {
            self.dispatch(msg);
        }
        true
    }

    fn pointer_pressed(&mut self, button: u16) -> bool {
        let mut redraw = false;
        match self.drag {
            Drag::None => {}
            // The release of an earlier press got lost.
            Drag::Paint | Drag::Chrome if button == LEFT => redraw |= self.cancel_drag(),
            Drag::Pan { button: held, .. } if button == held => redraw |= self.cancel_drag(),
            _ => return false,
        }
        let p = self.pointer;
        if !self.in_canvas(p) {
            if button == LEFT {
                self.drag = Drag::Chrome;
                redraw |= self.chrome_button(true);
            }
        } else if button == MIDDLE || (button == LEFT && self.space) {
            self.drag = Drag::Pan { button, last: p };
        } else if button == LEFT {
            self.drag = Drag::Paint;
            redraw |= self.dispatch(Msg::StrokeBegin(self.doc_point(p)));
        }
        redraw
    }

    fn pointer_released(&mut self, button: u16) -> bool {
        let drag = self.drag;
        let redraw = match drag {
            Drag::Paint if button == LEFT => {
                self.drag = Drag::None;
                self.dispatch(Msg::StrokeEnd)
            }
            Drag::Pan { button: held, .. } if button == held => {
                self.drag = Drag::None;
                false
            }
            Drag::Chrome if button == LEFT => {
                self.drag = Drag::None;
                self.chrome_button(false)
            }
            _ => return false,
        };
        self.left_window = false;
        redraw | self.hover()
    }

    fn pointer_moved(&mut self, p: (f32, f32)) -> bool {
        let mut redraw = false;
        if std::mem::take(&mut self.left_window) && self.in_window(p) {
            // It came back without any captured move outside: the capture was lost there.
            redraw |= self.cancel_drag();
        }
        self.pointer = p;
        redraw
            | match self.drag {
                Drag::Paint => self.dispatch(Msg::StrokeTo(self.doc_point(p))),
                Drag::Pan { button, last } => {
                    self.drag = Drag::Pan { button, last: p };
                    self.dispatch(Msg::PanBy(p.0 - last.0, p.1 - last.1))
                }
                Drag::Chrome | Drag::None => self.hover(),
            }
    }

    fn in_window(&self, p: (f32, f32)) -> bool {
        self.window
            .is_some_and(|((w, h), _)| p.0 >= 0.0 && p.1 >= 0.0 && p.0 < w && p.1 < h)
    }

    /// The pointer left the window. While a button is held the window normally captures the
    /// pointer and keeps receiving moves, so a drag only ends if those do not follow.
    fn pointer_left(&mut self) -> bool {
        let before = self.interaction();
        self.left_window = self.drag != Drag::None;
        self.clicks.on_pointer_leave();
        self.interaction() != before
    }

    /// Ends whatever the pointer is doing, keeping what a stroke has painted so far.
    fn cancel_drag(&mut self) -> bool {
        let before = self.interaction();
        self.drag = Drag::None;
        self.left_window = false;
        self.clicks.cancel();
        let redraw = self.dispatch(Msg::StrokeEnd);
        redraw | (self.interaction() != before)
    }

    fn scrolled(&mut self, delta_y: f32, lines: bool, ctrl: bool, p: (f32, f32)) -> bool {
        if !self.in_canvas(p) || delta_y == 0.0 || !delta_y.is_finite() {
            return false;
        }
        if ctrl {
            let factor = if delta_y > 0.0 {
                WHEEL_ZOOM
            } else {
                1.0 / WHEEL_ZOOM
            };
            let anchor = self.canvas_local(p);
            self.dispatch(Msg::ZoomAbout { anchor, factor })
        } else {
            let dy = if lines { delta_y * WHEEL_LINE } else { delta_y };
            self.dispatch(Msg::PanBy(0.0, dy))
        }
    }

    fn sync_cursor(&mut self) {
        let cursor = match self.drag {
            Drag::Pan { .. } => CursorIcon::Grabbing,
            Drag::None if self.space => CursorIcon::Grab,
            Drag::None | Drag::Chrome if self.clicks.cursor() == CursorHint::Pointer => {
                CursorIcon::Pointer
            }
            _ => CursorIcon::Default,
        };
        if cursor != self.cursor {
            self.cursor = cursor;
            self.requests.push(WindowRequest::SetCursor(cursor));
        }
    }

    // ----- keyboard -----

    fn key(&mut self, key: &KeyInput) -> bool {
        if key.key == PlatformKey::Space {
            self.space = key.pressed;
            return false;
        }
        match self.shortcut(key) {
            Some(msg) => self.dispatch(msg),
            None => false,
        }
    }

    fn shortcut(&self, key: &KeyInput) -> Option<Msg> {
        let modifiers = key.modifiers;
        // Ctrl+Alt is AltGr, which types characters on many layouts.
        if !key.pressed || !modifiers.primary_shortcut() || modifiers.alt {
            return None;
        }
        let zoom = |factor| {
            let (w, h) = self.model.viewport;
            Some(Msg::ZoomAbout {
                anchor: (w / 2.0, h / 2.0),
                factor,
            })
        };
        let character = key.character.as_deref()?.to_lowercase();
        match (character.as_str(), modifiers.shift) {
            ("o", false) if !key.repeat => Some(Msg::Open),
            ("s", false) if !key.repeat => Some(Msg::Save),
            ("s", true) if !key.repeat => Some(Msg::SaveAs),
            ("z", false) => Some(Msg::Undo),
            ("z", true) | ("y", false) => Some(Msg::Redo),
            ("0", false) => Some(Msg::FitView),
            ("+" | "=", _) => zoom(KEY_ZOOM_IN),
            ("-" | "_", _) => zoom(KEY_ZOOM_OUT),
            _ => None,
        }
    }

    // ----- files -----

    /// Opens the first dropped file and names the others in the status bar.
    fn open_dropped(&mut self) -> bool {
        let mut paths = std::mem::take(&mut self.dropped).into_iter();
        let Some(first) = paths.next() else {
            return false;
        };
        let mut redraw = self.dispatch(Msg::OpenPath(first));
        let ignored: Vec<String> = paths
            .map(|p| {
                p.file_name()
                    .unwrap_or(p.as_os_str())
                    .to_string_lossy()
                    .into()
            })
            .collect();
        if !ignored.is_empty() {
            let note = tr(self.model.zh, StrKey::DropIgnored);
            let separator = if self.model.status.is_empty() {
                ""
            } else {
                "  "
            };
            let status = &mut self.model.status;
            *status = format!("{status}{separator}{note} {}", ignored.join(", "));
            redraw = true;
        }
        redraw
    }
}

impl Application for App {
    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            title: self.model.window_title(),
            width: 1100.0,
            height: 640.0,
            min_width: Some(900.0),
            min_height: Some(500.0),
            ..WindowConfig::default()
        }
    }

    fn event(&mut self, event: PlatformEvent) -> bool {
        if self.after_dialog && starts_something(&event) {
            return false;
        }
        let redraw = match event {
            PlatformEvent::Resized {
                logical_width,
                logical_height,
                scale_factor,
                ..
            } => {
                // A minimized window reports an empty size; the last real one stays.
                if logical_width > 0.0 && logical_height > 0.0 {
                    self.set_window((logical_width, logical_height), scale_factor);
                }
                true
            }
            PlatformEvent::PointerMoved { x, y, .. } => self.pointer_moved((x, y)),
            PlatformEvent::PointerButton {
                pressed,
                x,
                y,
                button,
                ..
            } => {
                self.pointer = (x, y);
                if pressed {
                    self.pointer_pressed(button)
                } else {
                    self.pointer_released(button)
                }
            }
            PlatformEvent::Scroll {
                delta_y,
                lines,
                x,
                y,
                ctrl,
                ..
            } => self.scrolled(delta_y, lines, ctrl, (x, y)),
            PlatformEvent::PointerLeft { .. } | PlatformEvent::CursorLeft { .. } => {
                self.pointer_left()
            }
            PlatformEvent::CursorEntered { .. } => {
                std::mem::take(&mut self.left_window) && self.cancel_drag()
            }
            PlatformEvent::FocusChanged { gained: false, .. } => {
                self.space = false;
                self.cancel_drag()
            }
            PlatformEvent::Key { .. } => event.key_input().is_some_and(|key| self.key(&key)),
            PlatformEvent::FileDropped { paths, .. } => {
                // One event arrives per file of a drop; `background_tick` sees them all.
                self.dropped.extend(paths.into_iter().map(PathBuf::from));
                false
            }
            _ => false,
        };
        self.sync_cursor();
        redraw
    }

    fn take_window_requests(&mut self, _window: WindowId) -> Vec<WindowRequest> {
        std::mem::take(&mut self.requests)
    }

    fn close_requested(&mut self, _window: WindowId) -> bool {
        if self.after_dialog {
            return false;
        }
        self.drag = Drag::None;
        let effects = self.run(Msg::CloseRequested);
        self.perform(effects).1
    }

    fn on_gpu_recovered(&mut self, _window: WindowId) {
        self.chrome.invalidate();
    }

    /// Polls only while dropped files wait or a dialog has just closed, so an idle application
    /// never wakes up.
    fn background_poll_interval(&self) -> Option<Duration> {
        (self.after_dialog || !self.dropped.is_empty()).then_some(Duration::from_millis(1))
    }

    /// Runs once the queued events were delivered.
    fn background_tick(&mut self) -> bool {
        self.after_dialog = false;
        self.open_dropped()
    }

    fn frame(&mut self, context: FrameContext) -> Scene {
        let start = Instant::now();
        let mut scene = Scene::with_clear(theme_color(chrome_theme().colors.background));
        let size = (context.logical_width, context.logical_height);
        self.set_window(size, context.scale_factor);
        // `set_window` may have fitted the view, which changes the zoom label.
        self.update_chrome();
        self.chrome.replay(&mut scene);
        let chrome = start.elapsed();

        let canvas_start = Instant::now();
        let rect = self.canvas_rect();
        self.canvas.paint(
            &mut self.model.doc,
            &self.model.view,
            rect,
            context.scale_factor,
            &mut Painter::on(&mut scene),
        );
        self.stats = FrameStats {
            chrome,
            canvas: canvas_start.elapsed(),
            total: start.elapsed(),
            paint: self.canvas.stats(),
        };
        scene
    }
}
