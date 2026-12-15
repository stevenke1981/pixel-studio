//! Headless end-to-end tests: platform events in, document pixels, window requests and
//! CPU-rendered frames out. No window, GPU or native dialog is involved.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use acme_core::{DrawCommand, Scene};
use acme_platform::{
    Application, FrameContext, PlatformEvent, PlatformKey, WindowId, WindowRequest,
};
use acme_render_cpu::CpuRenderer;
use anyhow::{Result, bail};
use image::{DynamicImage, Rgba, RgbaImage};
use studio_gui_acme::app::App;
use studio_gui_acme::contracts::ViewTransform;
use studio_gui_acme::host::Host;

const WINDOW: WindowId = WindowId(0);
const RED: [u8; 4] = [230, 20, 40, 255];

#[derive(Default)]
struct HostLog {
    calls: Vec<String>,
    open_answers: VecDeque<PathBuf>,
    save_answers: VecDeque<PathBuf>,
    discard_answers: VecDeque<bool>,
    existing: Vec<PathBuf>,
    saved: Vec<(PathBuf, RgbaImage)>,
}

struct FakeHost(Rc<RefCell<HostLog>>);

impl Host for FakeHost {
    fn pick_open(&mut self, _zh: bool) -> Option<PathBuf> {
        let mut log = self.0.borrow_mut();
        log.calls.push("pick_open".into());
        log.open_answers.pop_front()
    }
    fn pick_save(&mut self, _zh: bool, _suggested: &str) -> Option<PathBuf> {
        let mut log = self.0.borrow_mut();
        log.calls.push("pick_save".into());
        log.save_answers.pop_front()
    }
    fn confirm_discard(&mut self, _zh: bool) -> bool {
        let mut log = self.0.borrow_mut();
        log.calls.push("confirm".into());
        log.discard_answers.pop_front().unwrap_or(false)
    }
    fn confirm_overwrite(&mut self, _zh: bool, p: &Path) -> bool {
        let mut log = self.0.borrow_mut();
        log.calls.push(format!("overwrite {}", p.display()));
        false
    }
    fn exists(&mut self, p: &Path) -> bool {
        self.0.borrow().existing.iter().any(|e| e == p)
    }
    fn load(&mut self, p: &Path) -> Result<DynamicImage> {
        self.0
            .borrow_mut()
            .calls
            .push(format!("load {}", p.display()));
        if p.to_string_lossy().contains("broken") {
            bail!("broken file");
        }
        Ok(DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            200,
            100,
            Rgba([200, 210, 220, 255]),
        )))
    }
    fn save(&mut self, img: &DynamicImage, p: &Path) -> Result<()> {
        let mut log = self.0.borrow_mut();
        log.calls.push(format!("save {}", p.display()));
        log.saved.push((p.to_path_buf(), img.to_rgba8()));
        Ok(())
    }
}

struct Rig {
    app: App,
    log: Rc<RefCell<HostLog>>,
    size: (f32, f32),
    scale: f32,
}

impl Rig {
    /// An application whose first frame was already built.
    fn new(size: (f32, f32), scale: f32) -> Self {
        let mut rig = Self::unsized_window(size, scale);
        rig.frame();
        rig
    }

    fn unsized_window(size: (f32, f32), scale: f32) -> Self {
        let log = Rc::new(RefCell::new(HostLog::default()));
        let mut app = App::with_language(Box::new(FakeHost(Rc::clone(&log))), false);
        app.model.settings.stroke_width = 12.0;
        app.model.settings.color1 = RED;
        Self {
            app,
            log,
            size,
            scale,
        }
    }

    fn frame(&mut self) -> Scene {
        self.app.frame(FrameContext {
            window: WINDOW,
            logical_width: self.size.0,
            logical_height: self.size.1,
            scale_factor: self.scale,
        })
    }

    fn render(&self, scene: &Scene) -> Screen {
        let width = (self.size.0 * self.scale).round() as u32;
        let height = (self.size.1 * self.scale).round() as u32;
        let mut cpu = CpuRenderer::new(width, height, self.scale).unwrap();
        cpu.render_scene(scene).unwrap();
        Screen {
            pixels: cpu.pixels().to_vec(),
            width,
            scale: self.scale,
        }
    }

    fn screen(&mut self) -> Screen {
        let scene = self.frame();
        self.render(&scene)
    }

    fn doc(&self) -> RgbaImage {
        self.app.model.doc.image.clone()
    }

    fn doc_px(&self, x: u32, y: u32) -> [u8; 4] {
        self.app.model.doc.image.get_pixel(x, y).0
    }

    /// Window position (logical) showing the document point `p`.
    fn at(&self, p: (f32, f32)) -> (f32, f32) {
        let rect = self.app.canvas_rect();
        let v = self.app.model.view;
        (
            rect.origin.x.get() + p.0 * v.zoom + v.pan.0,
            rect.origin.y.get() + p.1 * v.zoom + v.pan.1,
        )
    }

    fn button(&mut self, button: u16, pressed: bool, p: (f32, f32)) -> bool {
        self.app.event(PlatformEvent::PointerButton {
            window: WINDOW,
            pressed,
            x: p.0,
            y: p.1,
            button,
            pointer: 0,
            shift: false,
            ctrl: false,
            alt: false,
        })
    }
    fn press(&mut self, p: (f32, f32)) -> bool {
        self.button(0, true, p)
    }
    fn release(&mut self, p: (f32, f32)) -> bool {
        self.button(0, false, p)
    }
    fn drag_to(&mut self, p: (f32, f32)) -> bool {
        self.app.event(PlatformEvent::PointerMoved {
            window: WINDOW,
            x: p.0,
            y: p.1,
        })
    }

    /// A whole stroke through document points.
    fn stroke(&mut self, points: &[(f32, f32)]) {
        let first = self.at(points[0]);
        self.press(first);
        let mut last = first;
        for p in &points[1..] {
            last = self.at(*p);
            self.drag_to(last);
        }
        self.release(last);
    }

    fn click(&mut self, p: (f32, f32)) {
        self.drag_to(p);
        self.press(p);
        self.release(p);
    }

    fn wheel(&mut self, delta_y: f32, ctrl: bool, p: (f32, f32)) -> bool {
        self.app.event(PlatformEvent::Scroll {
            window: WINDOW,
            delta_x: 0.0,
            delta_y,
            lines: true,
            x: p.0,
            y: p.1,
            shift: false,
            ctrl,
            alt: false,
            meta: false,
        })
    }

    fn key_event(&mut self, key: PlatformKey, ch: Option<&str>, mods: Mods, pressed: bool) -> bool {
        self.app.event(PlatformEvent::Key {
            window: WINDOW,
            key,
            pressed,
            shift: mods.shift,
            ctrl: mods.primary && !PRIMARY_IS_META,
            alt: mods.alt,
            meta: mods.primary && PRIMARY_IS_META,
            repeat: mods.repeat,
            text: None,
            character: ch.map(str::to_owned),
        })
    }
    fn primary(&mut self, ch: &str) -> bool {
        self.key_event(PlatformKey::Other, Some(ch), PRIMARY, true)
    }
    fn primary_shift(&mut self, ch: &str) -> bool {
        let mods = Mods {
            shift: true,
            ..PRIMARY
        };
        self.key_event(PlatformKey::Other, Some(ch), mods, true)
    }
    fn space(&mut self, pressed: bool) -> bool {
        self.key_event(PlatformKey::Space, None, Mods::default(), pressed)
    }

    fn drop_file(&mut self, path: &str) {
        self.app.event(PlatformEvent::FileDropped {
            window: WINDOW,
            paths: vec![path.to_owned()],
        });
    }
    /// What the platform does between event batches.
    fn idle(&mut self) -> bool {
        let mut redraw = false;
        while self.app.background_poll_interval().is_some() {
            redraw |= self.app.background_tick();
        }
        redraw
    }
    fn focus(&mut self, gained: bool) -> bool {
        self.app.event(PlatformEvent::FocusChanged {
            window: WINDOW,
            gained,
            node_id: 0,
        })
    }
    fn resize(&mut self, size: (f32, f32), scale: f32) {
        (self.size, self.scale) = (size, scale);
        self.app.event(PlatformEvent::Resized {
            window: WINDOW,
            logical_width: size.0,
            logical_height: size.1,
            scale_factor: scale,
        });
    }
    /// The close decision exactly as the runtime asks for it.
    fn close(&mut self) -> bool {
        self.app.event(PlatformEvent::WindowCloseRequested(WINDOW));
        self.app.close_requested(WINDOW)
    }
    fn requests(&mut self) -> Vec<WindowRequest> {
        self.app.take_window_requests(WINDOW)
    }
    fn titles(&mut self) -> Vec<String> {
        self.requests()
            .into_iter()
            .filter_map(|r| match r {
                WindowRequest::SetTitle(t) => Some(t),
                _ => None,
            })
            .collect()
    }
    fn calls(&self) -> Vec<String> {
        self.log.borrow().calls.clone()
    }

    /// Centre of the `index`-th toolbar button from the left, found by scanning the toolbar
    /// with the pointer (the hover cursor turns into a hand over a button).
    fn button_centre(&mut self, index: usize) -> (f32, f32) {
        let (mut spans, mut start, mut over) = (Vec::new(), 0.0, false);
        self.requests();
        for x in 0..self.size.0 as u32 {
            self.drag_to((x as f32, 22.0));
            for r in self.requests() {
                let WindowRequest::SetCursor(icon) = r else {
                    continue;
                };
                let now = icon == acme_platform::CursorIcon::Pointer;
                if now && !over {
                    start = x as f32;
                } else if !now && over {
                    spans.push((start, x as f32));
                }
                over = now;
            }
        }
        let (a, b) = spans[index];
        ((a + b) / 2.0, 22.0)
    }
}

#[derive(Clone, Copy, Default)]
struct Mods {
    primary: bool,
    shift: bool,
    alt: bool,
    repeat: bool,
}

/// Shortcuts use Cmd on macOS and Ctrl elsewhere.
const PRIMARY_IS_META: bool = cfg!(target_os = "macos");

const PRIMARY: Mods = Mods {
    primary: true,
    shift: false,
    alt: false,
    repeat: false,
};

struct Screen {
    pixels: Vec<u32>,
    width: u32,
    scale: f32,
}

impl Screen {
    fn at(&self, p: (f32, f32)) -> [u8; 3] {
        let x = (p.0 * self.scale) as usize;
        let y = (p.1 * self.scale) as usize;
        let v = self.pixels[y * self.width as usize + x];
        [(v >> 16) as u8, (v >> 8) as u8, v as u8]
    }
    /// Distinct colors inside a logical rectangle: text leaves many, blank chrome few.
    fn colors(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> usize {
        let px = |v: f32| (v * self.scale) as usize;
        let mut seen = std::collections::HashSet::new();
        for y in px(y0)..px(y1) {
            for x in px(x0)..px(x1) {
                seen.insert(self.pixels[y * self.width as usize + x]);
            }
        }
        seen.len()
    }
}

fn near(a: [u8; 3], b: [u8; 4]) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 3)
}

// ----- painting -----

#[test]
fn dragging_paints_the_expected_pixels_at_every_scale_zoom_and_pan() {
    for scale in [1.0, 1.25, 1.5, 2.0] {
        for (zoom, pan) in [
            (1.0, (0.0, 0.0)),
            (0.5, (37.0, 21.0)),
            (1.5, (-120.5, -80.25)),
            (3.0, (-310.0, -240.0)),
        ] {
            let mut rig = Rig::new((1000.0, 700.0), scale);
            rig.app.model.view = ViewTransform { zoom, pan };
            let clean = rig.doc();
            rig.stroke(&[(150.0, 130.0), (200.0, 150.0), (260.0, 200.0)]);
            let ctx = format!("scale {scale} zoom {zoom} pan {pan:?}");
            for (x, y) in [(150, 130), (175, 140), (200, 150), (230, 175), (260, 200)] {
                assert_eq!(rig.doc_px(x, y), RED, "({x},{y}) {ctx}");
            }
            for (x, y) in [(150, 150), (250, 150), (130, 130), (290, 220)] {
                assert_eq!(rig.doc_px(x, y), clean.get_pixel(x, y).0, "({x},{y}) {ctx}");
            }
            // The same pixels are on screen.
            let screen = rig.screen();
            for p in [(150.0, 130.0), (200.0, 150.0), (260.0, 200.0)] {
                assert!(near(screen.at(rig.at(p)), RED), "screen {p:?} {ctx}");
            }
            assert!(
                !near(screen.at(rig.at((250.0, 150.0))), RED),
                "screen {ctx}"
            );
        }
    }
}

#[test]
fn undo_and_redo_shortcuts_restore_exact_pixels() {
    let mut rig = Rig::new((1000.0, 700.0), 1.5);
    let clean = rig.doc();
    rig.stroke(&[(100.0, 100.0), (300.0, 200.0)]);
    let one = rig.doc();
    rig.stroke(&[(400.0, 100.0), (300.0, 400.0)]);
    let two = rig.doc();
    assert!(clean != one && one != two);
    assert!(rig.primary("z"));
    assert!(rig.doc() == one);
    assert!(rig.primary("z"));
    assert!(rig.doc() == clean);
    assert!(!rig.primary("z"), "nothing left to undo");
    assert!(rig.primary_shift("Z"));
    assert!(rig.doc() == one);
    assert!(rig.primary("y"));
    assert!(rig.doc() == two);
    assert!(!rig.primary("y"), "nothing left to redo");
}

#[test]
fn a_stroke_keeps_going_over_the_chrome_and_outside_the_window() {
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    rig.press(rig.at((300.0, 200.0)));
    // Up over the toolbar, then out of the window: winit reports the cursor as left but
    // keeps delivering captured moves.
    rig.drag_to((500.0, 10.0));
    for event in [
        PlatformEvent::PointerLeft { window: WINDOW },
        PlatformEvent::CursorLeft { window: WINDOW },
    ] {
        rig.app.event(event);
    }
    rig.drag_to((500.0, -50.0));
    rig.app.event(PlatformEvent::CursorEntered {
        window: WINDOW,
        x: 500.0,
        y: 5.0,
    });
    assert!(rig.app.model.stroke_active());
    rig.drag_to(rig.at((700.0, 300.0)));
    assert_eq!(rig.doc_px(700, 300), RED);
    // Released over the toolbar: the stroke ends and no button is clicked.
    let open = rig.button_like_open();
    rig.drag_to(open);
    rig.release(open);
    assert!(!rig.app.model.stroke_active());
    assert!(rig.calls().is_empty());
    let done = rig.doc();
    rig.drag_to(rig.at((500.0, 600.0)));
    assert!(rig.doc() == done);
    assert!(rig.primary("z"));
    assert!(!rig.app.model.doc.can_undo(), "one stroke, one undo step");
}

impl Rig {
    /// A point that certainly lies on the first toolbar button.
    fn button_like_open(&self) -> (f32, f32) {
        (30.0, 22.0)
    }
}

#[test]
fn a_press_on_the_toolbar_never_paints() {
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    let clean = rig.doc();
    for x in [5.0, 30.0, 400.0, 600.0] {
        rig.press((x, 22.0));
        rig.drag_to(rig.at((300.0, 300.0)));
        rig.drag_to(rig.at((500.0, 300.0)));
        rig.release(rig.at((500.0, 300.0)));
    }
    // Status bar too.
    rig.press((300.0, 690.0));
    rig.drag_to(rig.at((300.0, 300.0)));
    rig.release(rig.at((300.0, 300.0)));
    assert!(rig.doc() == clean);
    assert!(
        rig.calls().is_empty(),
        "released elsewhere: no click either"
    );
}

#[test]
fn focus_loss_ends_the_stroke() {
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    rig.press(rig.at((300.0, 200.0)));
    rig.drag_to(rig.at((350.0, 200.0)));
    rig.focus(false);
    assert!(!rig.app.model.stroke_active());
    let done = rig.doc();
    rig.focus(true);
    rig.drag_to(rig.at((500.0, 400.0)));
    rig.release(rig.at((500.0, 400.0)));
    assert!(rig.doc() == done);
    assert!(rig.primary("z"));
    assert!(!rig.app.model.doc.can_undo());
}

#[test]
fn losing_the_pointer_without_capture_ends_the_stroke() {
    for entered in [true, false] {
        let mut rig = Rig::new((1000.0, 700.0), 1.0);
        rig.press(rig.at((300.0, 200.0)));
        rig.drag_to(rig.at((350.0, 200.0)));
        let done = rig.doc();
        rig.app.event(PlatformEvent::PointerLeft { window: WINDOW });
        rig.app.event(PlatformEvent::CursorLeft { window: WINDOW });
        // No captured move followed: the button was released somewhere else.
        if entered {
            rig.app.event(PlatformEvent::CursorEntered {
                window: WINDOW,
                x: 1.0,
                y: 1.0,
            });
            assert!(!rig.app.model.stroke_active());
        }
        rig.drag_to(rig.at((500.0, 400.0)));
        assert!(!rig.app.model.stroke_active());
        assert!(rig.doc() == done);
    }
}

#[test]
fn a_lost_release_does_not_merge_two_strokes() {
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    rig.press(rig.at((100.0, 100.0)));
    rig.press(rig.at((500.0, 400.0)));
    rig.release(rig.at((500.0, 400.0)));
    assert_eq!(rig.doc_px(100, 100), RED);
    assert_eq!(rig.doc_px(500, 400), RED);
    assert_ne!(rig.doc_px(300, 250), RED, "no line between the presses");
}

#[test]
fn other_buttons_do_not_disturb_a_stroke_or_paint() {
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    let clean = rig.doc();
    for button in [1, 3, 4] {
        rig.button(button, true, rig.at((100.0, 100.0)));
        rig.drag_to(rig.at((200.0, 100.0)));
        rig.button(button, false, rig.at((200.0, 100.0)));
    }
    assert!(rig.doc() == clean);
    let view = rig.app.model.view;
    rig.press(rig.at((100.0, 300.0)));
    rig.button(2, true, rig.at((150.0, 300.0)));
    rig.drag_to(rig.at((300.0, 300.0)));
    rig.button(2, false, rig.at((300.0, 300.0)));
    assert!(rig.app.model.stroke_active());
    rig.release(rig.at((300.0, 300.0)));
    assert_eq!(rig.app.model.view, view);
    assert_eq!(rig.doc_px(250, 300), RED);
}

#[test]
fn every_move_between_two_frames_is_painted_by_one_redraw() {
    let points: Vec<_> = (0..400)
        .map(|i| {
            let t = i as f32 / 20.0;
            (300.0 + 200.0 * t.sin(), 300.0 + 150.0 * (t * 1.7).cos())
        })
        .collect();
    let mut batched = Rig::new((1000.0, 700.0), 1.0);
    batched.press(batched.at(points[0]));
    for p in &points[1..] {
        assert!(batched.drag_to(batched.at(*p)), "every move asks to redraw");
    }
    let after_batch = batched.screen();
    let mut stepped = Rig::new((1000.0, 700.0), 1.0);
    stepped.press(stepped.at(points[0]));
    for p in &points[1..] {
        stepped.drag_to(stepped.at(*p));
        stepped.frame();
    }
    assert!(batched.doc() == stepped.doc());
    let stepped = stepped.screen();
    assert!(after_batch.pixels == stepped.pixels);
}

// ----- view -----

#[test]
fn middle_and_space_drags_pan_without_painting() {
    let mut rig = Rig::new((1000.0, 700.0), 1.5);
    let clean = rig.doc();
    let start = rig.app.model.view;
    rig.button(2, true, (400.0, 300.0));
    assert!(rig.drag_to((430.0, 280.0)));
    rig.button(2, false, (430.0, 280.0));
    let v = rig.app.model.view;
    assert_eq!(v.pan, (start.pan.0 + 30.0, start.pan.1 - 20.0));
    assert!(!rig.drag_to((500.0, 500.0)), "released");

    rig.space(true);
    rig.press((400.0, 300.0));
    rig.space(false); // the drag keeps its meaning
    rig.drag_to((390.0, 310.0));
    rig.release((390.0, 310.0));
    assert_eq!(rig.app.model.view.pan, (v.pan.0 - 10.0, v.pan.1 + 10.0));
    assert!(rig.doc() == clean);

    // Space held while the focus is lost does not stick.
    rig.space(true);
    rig.focus(false);
    rig.focus(true);
    rig.stroke(&[(300.0, 300.0), (310.0, 300.0)]);
    assert!(rig.doc() != clean);
}

#[test]
fn wheel_pans_vertically_and_ctrl_wheel_zooms_about_the_cursor() {
    let mut rig = Rig::new((1000.0, 700.0), 1.5);
    let at = rig.at((200.0, 300.0));
    let before = rig.app.model.view;
    assert!(rig.wheel(32.0, true, at));
    let v = rig.app.model.view;
    assert!((v.zoom / before.zoom - 1.15).abs() < 1e-4);
    let moved = rig.at((200.0, 300.0));
    assert!((moved.0 - at.0).abs() < 0.01 && (moved.1 - at.1).abs() < 0.01);
    assert!(rig.wheel(-32.0, true, at));
    assert!((rig.app.model.view.zoom / before.zoom - 1.0).abs() < 1e-4);

    let v = rig.app.model.view;
    assert!(rig.wheel(-32.0, false, at));
    // One line moves 60 logical pixels, as in the Slint app.
    assert_eq!(rig.app.model.view.pan, (v.pan.0, v.pan.1 - 60.0));
    assert_eq!(rig.app.model.view.zoom, v.zoom);

    let v = rig.app.model.view;
    assert!(!rig.wheel(32.0, false, (300.0, 10.0)), "over the toolbar");
    assert!(!rig.wheel(0.0, true, at));
    assert_eq!(rig.app.model.view, v);
}

#[test]
fn zoom_shortcuts_work_about_the_canvas_centre() {
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    let fitted = rig.app.model.view;
    let (w, h) = rig.app.model.viewport;
    let centre = fitted.to_doc((w / 2.0, h / 2.0));
    for plus in ["+", "="] {
        let z = rig.app.model.view.zoom;
        assert!(rig.primary(plus));
        assert!((rig.app.model.view.zoom / z - 1.25).abs() < 1e-4);
    }
    let z = rig.app.model.view.zoom;
    assert!(rig.primary("-"));
    assert!((rig.app.model.view.zoom / z - 0.8).abs() < 1e-4);
    let now = rig.app.model.view.to_doc((w / 2.0, h / 2.0));
    assert!((now.0 - centre.0).abs() < 0.01 && (now.1 - centre.1).abs() < 0.01);
    assert!(rig.primary("0"));
    assert_eq!(rig.app.model.view, fitted);
}

#[test]
fn the_view_is_fitted_once_and_survives_resizes_and_scale_changes() {
    let mut rig = Rig::unsized_window((1000.0, 700.0), 1.0);
    assert!(rig.app.open_path(Path::new("a.png")));
    assert_eq!(rig.app.model.viewport, (0.0, 0.0));
    rig.frame();
    let doc = (200, 100);
    let fit = |rig: &Rig| ViewTransform::fit(doc, rig.app.model.viewport);
    assert_eq!(rig.app.model.viewport, (1000.0, 700.0 - 74.0));
    assert_eq!(rig.app.model.view, fit(&rig));

    // A fitted view stays fitted.
    rig.resize((1300.0, 900.0), 1.0);
    assert_eq!(rig.app.model.viewport, (1300.0, 900.0 - 74.0));
    assert_eq!(rig.app.model.view, fit(&rig));
    rig.resize((1040.0, 720.0), 1.25);
    rig.frame();
    assert_eq!(rig.app.model.view, fit(&rig));

    // A view the user changed keeps its zoom and centre.
    rig.wheel(32.0, true, (300.0, 300.0));
    let v = rig.app.model.view;
    let (w, h) = rig.app.model.viewport;
    let centre = v.to_doc((w / 2.0, h / 2.0));
    for (size, scale) in [((1400.0, 800.0), 1.25), ((933.0, 533.0), 1.5)] {
        rig.resize(size, scale);
        let now = rig.app.model.view;
        let (w, h) = rig.app.model.viewport;
        let c = now.to_doc((w / 2.0, h / 2.0));
        assert_eq!(now.zoom, v.zoom);
        assert!((c.0 - centre.0).abs() < 0.01 && (c.1 - centre.1).abs() < 0.01);
    }
    // Minimizing reports an empty size and must not disturb anything.
    let v = rig.app.model.view;
    let size = rig.size;
    rig.resize((0.0, 0.0), 1.5);
    assert_eq!(rig.app.model.view, v);
    rig.resize(size, 1.5);
    assert_eq!(rig.app.model.view, v);
    // Painting still lands where the pointer is.
    rig.stroke(&[(100.0, 50.0), (110.0, 50.0)]);
    assert_eq!(rig.doc_px(105, 50), RED);
}

// ----- files and window -----

#[test]
fn a_dropped_file_opens_and_changes_the_title() {
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    assert!(rig.titles().is_empty());
    rig.drop_file("pictures/first.png");
    assert!(rig.idle());
    assert_eq!(rig.calls(), ["load pictures/first.png"]);
    assert_eq!(
        (rig.app.model.doc.width(), rig.app.model.doc.height()),
        (200, 100)
    );
    assert_eq!(rig.titles(), ["first.png - Pixel Studio"]);
    assert_eq!(
        rig.app.model.view,
        ViewTransform::fit((200, 100), rig.app.model.viewport)
    );
    assert!(!rig.idle(), "handled once");
    assert_eq!(rig.app.background_poll_interval(), None);
}

#[test]
fn of_several_dropped_files_the_first_opens_and_the_rest_are_named() {
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    for p in ["d/one.png", "d/two.png", "d/three.jpg"] {
        rig.drop_file(p);
    }
    assert!(rig.idle());
    assert_eq!(rig.calls(), ["load d/one.png"]);
    let status = rig.app.model.status.clone();
    for part in ["one.png", "Ignored", "two.png, three.jpg"] {
        assert!(status.contains(part), "{part} missing in {status:?}");
    }
    // A single event naming several files behaves the same.
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    rig.app.event(PlatformEvent::FileDropped {
        window: WINDOW,
        paths: vec!["x.png".into(), "y.png".into()],
    });
    assert!(rig.idle());
    assert_eq!(rig.calls(), ["load x.png"]);
    assert!(rig.app.model.status.contains("y.png"));
}

#[test]
fn a_broken_dropped_file_is_reported_and_keeps_the_document() {
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    let before = rig.doc();
    rig.drop_file("broken.png");
    assert!(rig.idle());
    assert!(rig.doc() == before);
    assert!(rig.app.model.status.contains("broken file"));
    assert!(rig.titles().is_empty());
}

#[test]
fn opening_over_unsaved_work_asks_first() {
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    rig.stroke(&[(100.0, 100.0), (200.0, 100.0)]);
    let painted = rig.doc();
    rig.drop_file("a.png");
    rig.idle();
    assert_eq!(rig.calls(), ["confirm"]);
    assert!(rig.doc() == painted);
    rig.log.borrow_mut().discard_answers.push_back(true);
    rig.drop_file("a.png");
    assert!(rig.idle());
    assert_eq!(rig.doc().dimensions(), (200, 100));
}

#[test]
fn closing_is_vetoed_by_unsaved_work_and_accepted_otherwise() {
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    assert!(rig.close(), "a clean document closes without asking");
    assert!(rig.calls().is_empty());

    rig.stroke(&[(100.0, 100.0), (200.0, 100.0)]);
    assert!(!rig.close(), "the user kept the document");
    assert_eq!(rig.calls(), ["confirm"]);
    assert!(!rig.requests().contains(&WindowRequest::Close));
    rig.idle();
    rig.log.borrow_mut().discard_answers.push_back(true);
    assert!(rig.close(), "the user discarded it");
    rig.idle();

    // Vetoing mid-stroke ends the stroke.
    rig.press(rig.at((300.0, 300.0)));
    assert!(!rig.close());
    let done = rig.doc();
    rig.drag_to(rig.at((600.0, 300.0)));
    assert!(rig.doc() == done);
}

#[test]
fn the_title_follows_the_document_state() {
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    assert_eq!(rig.app.window_config().title, "Untitled - Pixel Studio");
    rig.stroke(&[(100.0, 100.0), (200.0, 100.0)]);
    assert_eq!(rig.titles(), ["Untitled * - Pixel Studio"]);
    rig.primary("z");
    assert_eq!(rig.titles(), ["Untitled - Pixel Studio"]);
    rig.primary("y");
    rig.titles();
    rig.log
        .borrow_mut()
        .save_answers
        .push_back(PathBuf::from("out/pic.png"));
    rig.primary("s");
    assert_eq!(rig.titles(), ["pic.png - Pixel Studio"]);
    // A file given on the command line is in the first title already.
    let mut rig = Rig::unsized_window((1000.0, 700.0), 1.0);
    rig.app.open_path(Path::new("start.png"));
    assert_eq!(rig.app.window_config().title, "start.png - Pixel Studio");
}

#[test]
fn save_shortcuts_use_the_dialog_until_the_target_is_confirmed() {
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    rig.drop_file("a.png");
    rig.idle();
    rig.stroke(&[(50.0, 50.0), (60.0, 50.0)]);
    rig.primary("s"); // cancelled dialog
    rig.idle();
    assert_eq!(rig.calls(), ["load a.png", "pick_save"]);
    rig.log.borrow_mut().calls.clear();
    rig.log
        .borrow_mut()
        .save_answers
        .push_back(PathBuf::from("b.png"));
    rig.primary("s");
    rig.idle();
    assert_eq!(rig.calls(), ["pick_save", "save b.png"]);
    assert_eq!(rig.log.borrow().saved[0].1.get_pixel(55, 50).0, RED);
    rig.log.borrow_mut().calls.clear();
    rig.stroke(&[(50.0, 70.0), (60.0, 70.0)]);
    rig.primary("s");
    assert_eq!(rig.calls(), ["save b.png"], "now silent");
    rig.log.borrow_mut().calls.clear();
    rig.primary_shift("S");
    assert_eq!(rig.calls(), ["pick_save"], "Save as always asks");
}

/// Input for the window behind a modal dialog is replayed as soon as the dialog closes.
#[test]
fn input_queued_behind_a_dialog_is_ignored() {
    for answer in [Some("a.png"), None] {
        let mut rig = Rig::new((1000.0, 700.0), 1.0);
        rig.log
            .borrow_mut()
            .open_answers
            .extend(answer.map(PathBuf::from));
        rig.primary("o");
        let (doc, view) = (rig.doc(), rig.app.model.view);
        let calls = rig.calls();
        let middle = rig.at((50.0, 50.0));
        rig.press(middle);
        rig.drag_to(rig.at((90.0, 50.0)));
        rig.release(rig.at((90.0, 50.0)));
        rig.wheel(1.0, true, middle);
        rig.primary("s");
        rig.drop_file("b.png");
        assert!(!rig.close());
        assert!(rig.doc() == doc);
        assert!(!rig.app.model.doc.is_modified() && !rig.app.model.doc.can_undo());
        assert_eq!(rig.app.model.view, view);
        assert_eq!(rig.calls(), calls);

        // Once the queue is empty everything works again, without any further polling.
        rig.idle();
        assert_eq!(rig.app.background_poll_interval(), None);
        assert_eq!(rig.calls(), calls, "the queued drop was not kept");
        rig.stroke(&[(50.0, 50.0), (90.0, 50.0)]);
        assert_eq!(rig.doc_px(70, 50), RED);
    }
}

#[test]
fn a_vetoed_close_ignores_queued_input_but_not_the_next_close() {
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    rig.stroke(&[(50.0, 50.0), (60.0, 50.0)]);
    assert!(!rig.close());
    assert!(!rig.close());
    assert_eq!(
        rig.calls(),
        ["confirm"],
        "a queued second close asks nothing"
    );
    let doc = rig.doc();
    rig.press(rig.at((200.0, 200.0)));
    rig.release(rig.at((200.0, 200.0)));
    assert!(rig.doc() == doc);
    rig.idle();
    rig.log.borrow_mut().discard_answers.push_back(true);
    assert!(rig.close());
}

#[test]
fn a_dialog_releases_whatever_was_held() {
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    rig.space(true);
    rig.primary("o");
    rig.space(false); // a release is never swallowed
    rig.idle();
    rig.stroke(&[(50.0, 50.0), (90.0, 50.0)]);
    assert_eq!(rig.doc_px(70, 50), RED, "Space is not stuck");
    let done = rig.doc();
    rig.press(rig.at((300.0, 200.0)));
    rig.primary_shift("S");
    let after_press = rig.doc();
    rig.idle();
    rig.drag_to(rig.at((500.0, 400.0)));
    assert!(rig.doc() == after_press, "the drag ended with the dialog");
    assert!(after_press != done);
}

#[test]
fn a_silent_save_does_not_block_input() {
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    rig.log
        .borrow_mut()
        .save_answers
        .push_back(PathBuf::from("b.png"));
    rig.primary("s");
    rig.idle();
    rig.primary("s");
    assert_eq!(rig.calls(), ["pick_save", "save b.png", "save b.png"]);
    assert_eq!(rig.app.background_poll_interval(), None);
}

#[test]
fn saving_never_replaces_a_file_the_dialog_did_not_ask_about() {
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    rig.log
        .borrow_mut()
        .existing
        .push(PathBuf::from("photo.png"));
    rig.log
        .borrow_mut()
        .save_answers
        .push_back(PathBuf::from("photo"));
    rig.primary("s");
    assert_eq!(rig.calls(), ["pick_save", "overwrite photo.png"]);
    assert!(rig.log.borrow().saved.is_empty());
}

#[test]
fn shortcuts_ignore_alt_repeat_and_releases() {
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    let alt = Mods {
        alt: true,
        ..PRIMARY
    };
    rig.key_event(PlatformKey::Other, Some("o"), alt, true);
    let repeat = Mods {
        repeat: true,
        ..PRIMARY
    };
    for ch in ["o", "s"] {
        rig.key_event(PlatformKey::Other, Some(ch), repeat, true);
        rig.key_event(PlatformKey::Other, Some(ch), PRIMARY, false);
        rig.key_event(PlatformKey::Other, Some(ch), Mods::default(), true);
    }
    assert!(rig.calls().is_empty());
    rig.primary("o");
    assert_eq!(rig.calls(), ["pick_open"]);
}

#[test]
fn toolbar_clicks_run_their_commands() {
    let mut rig = Rig::new((1000.0, 700.0), 1.5);
    let names = ["open", "save", "save-as", "fit", "lang"];
    let centres: Vec<_> = (0..names.len()).map(|i| rig.button_centre(i)).collect();
    for centre in &centres[..3] {
        rig.click(*centre);
        rig.idle(); // each of them opened a dialog
    }
    assert_eq!(rig.calls(), ["pick_open", "pick_save", "pick_save"]);
    rig.wheel(32.0, true, (300.0, 300.0));
    let fitted = ViewTransform::fit((1080, 720), rig.app.model.viewport);
    assert_ne!(rig.app.model.view, fitted);
    rig.click(centres[3]);
    assert_eq!(rig.app.model.view, fitted);
    rig.click(centres[4]);
    assert!(rig.app.model.zh);
    rig.frame();

    // Undo and redo join the toolbar once they are enabled.
    rig.click((970.0, 22.0)); // the language button keeps its right edge
    assert!(!rig.app.model.zh);
    let clean = rig.doc();
    rig.stroke(&[(100.0, 100.0), (300.0, 100.0)]);
    let painted = rig.doc();
    rig.frame();
    let undo = rig.button_centre(3);
    rig.click(undo);
    assert!(rig.doc() == clean);
    rig.frame();
    let redo = rig.button_centre(3); // undo is disabled again
    assert!(redo.0 > undo.0);
    rig.click(redo);
    assert!(rig.doc() == painted);
    // A small movement during the click does not cancel it; leaving the button does.
    rig.frame();
    rig.press(undo);
    rig.drag_to((undo.0 + 6.0, undo.1 + 2.0));
    rig.release((undo.0 + 6.0, undo.1 + 2.0));
    assert!(rig.doc() == clean);
    rig.frame();
    rig.press(redo);
    rig.release((redo.0, 300.0));
    assert!(rig.doc() == clean);
}

// ----- idle behavior and caching -----

#[test]
fn nothing_redraws_while_idle() {
    let mut rig = Rig::new((1000.0, 700.0), 1.5);
    rig.requests();
    assert!(!rig.drag_to((500.0, 400.0)));
    for i in 0..50 {
        assert!(!rig.drag_to((400.0 + i as f32, 300.0)), "canvas hover");
    }
    for key in [PlatformKey::Tab, PlatformKey::Escape, PlatformKey::Other] {
        assert!(!rig.key_event(key, Some("q"), Mods::default(), true));
        assert!(!rig.key_event(key, Some("q"), PRIMARY, true));
    }
    assert!(!rig.focus(true));
    assert!(!rig.focus(false));
    assert!(!rig.app.event(PlatformEvent::CursorLeft { window: WINDOW }));
    assert!(!rig.app.event(PlatformEvent::CursorEntered {
        window: WINDOW,
        x: 1.0,
        y: 1.0
    }));
    assert!(!rig.app.event(PlatformEvent::Moved {
        window: WINDOW,
        x: 1.0,
        y: 1.0
    }));
    assert!(!rig.primary("z"), "nothing to undo");
    assert_eq!(rig.app.background_poll_interval(), None);
    assert!(!rig.app.wake());
    assert!(!rig.app.background_tick());
    assert!(rig.requests().is_empty());
    // Hovering changes the look exactly when entering and leaving a button.
    assert!(rig.drag_to((30.0, 22.0)));
    assert!(!rig.drag_to((31.0, 22.0)));
    assert!(rig.drag_to((500.0, 400.0)));
}

#[test]
fn frames_without_changes_reuse_chrome_and_canvas() {
    let mut rig = Rig::new((1000.0, 700.0), 1.5);
    let first = rig.frame();
    let builds = rig.app.chrome_builds();
    for _ in 0..10 {
        let scene = rig.frame();
        assert_eq!(scene, first);
        assert_eq!(rig.app.frame_stats().paint.upload_bytes, 0);
    }
    assert_eq!(rig.app.chrome_builds(), builds);
}

#[test]
fn strokes_and_pans_reuse_the_chrome() {
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    rig.press(rig.at((100.0, 100.0)));
    rig.frame(); // the first dab enables undo
    let builds = rig.app.chrome_builds();
    for i in 0..60 {
        rig.drag_to(rig.at((100.0 + 5.0 * i as f32, 150.0)));
        rig.frame();
    }
    rig.release(rig.at((400.0, 150.0)));
    rig.frame();
    rig.button(2, true, (400.0, 300.0));
    for i in 0..60 {
        rig.drag_to((400.0 + i as f32, 300.0));
        rig.frame();
    }
    assert_eq!(rig.app.chrome_builds(), builds);
    rig.button(2, false, (460.0, 300.0));
    rig.wheel(32.0, true, (300.0, 300.0));
    rig.frame();
    assert_eq!(
        rig.app.chrome_builds(),
        builds + 1,
        "the zoom label changed"
    );
}

#[test]
fn hover_press_and_language_change_the_picture() {
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    let rest = rig.screen();
    rig.drag_to((30.0, 22.0));
    let hovered = rig.screen();
    rig.press((30.0, 22.0));
    let pressed = rig.screen();
    rig.drag_to((30.0, 300.0));
    let dragged_off = rig.screen();
    rig.release((30.0, 300.0));
    let released = rig.screen();
    let corner = (14.0, 22.0);
    assert_ne!(rest.at(corner), hovered.at(corner));
    assert_ne!(hovered.at(corner), pressed.at(corner));
    assert_ne!(pressed.at(corner), dragged_off.at(corner));
    assert!(released.pixels == rest.pixels);
    rig.click((970.0, 22.0));
    assert!(rig.app.model.zh);
    rig.drag_to((500.0, 300.0));
    assert!(rig.screen().pixels != rest.pixels);
}

// ----- rendering -----

#[test]
fn a_frame_shows_chrome_and_document_together() {
    for scale in [1.0, 1.5] {
        let mut rig = Rig::new((1000.0, 700.0), scale);
        rig.drop_file("a.png");
        rig.idle();
        rig.stroke(&[(80.0, 50.0), (120.0, 50.0)]);
        let screen = rig.screen();
        assert!(near(screen.at(rig.at((100.0, 50.0))), RED));
        assert!(near(screen.at(rig.at((100.0, 20.0))), [200, 210, 220, 255]));
        // Toolbar, status text and zoom label carry text.
        assert!(screen.colors(20.0, 8.0, 90.0, 36.0) > 8);
        assert!(screen.colors(12.0, 676.0, 200.0, 698.0) > 8);
        assert!(screen.colors(900.0, 676.0, 990.0, 698.0) > 8);
    }
}

#[test]
fn any_frame_renders_completely_on_a_renderer_that_saw_no_other_frame() {
    let mut rig = Rig::new((1000.0, 700.0), 1.5);
    let mut persistent = CpuRenderer::new(1500, 1050, 1.5).unwrap();
    let mut check = |rig: &mut Rig, what: &str| {
        // A scene that is built but never presented.
        drop(rig.frame());
        let scene = rig.frame();
        let fresh = rig.render(&scene);
        persistent.render_scene(&scene).unwrap();
        assert!(fresh.pixels == persistent.pixels(), "{what}");
        assert!(fresh.colors(20.0, 8.0, 90.0, 36.0) > 8, "{what}: blank");
        assert!(fresh.colors(900.0, 676.0, 990.0, 698.0) > 8, "{what}");
        fresh.pixels
    };
    let first = check(&mut rig, "first");
    assert!(check(&mut rig, "unchanged") == first);
    rig.app.on_gpu_recovered(WINDOW);
    assert!(check(&mut rig, "recovered device") == first);
    rig.drag_to((30.0, 22.0));
    check(&mut rig, "hover");
    rig.stroke(&[(100.0, 100.0), (300.0, 100.0)]);
    check(&mut rig, "after a stroke");
    rig.click((970.0, 22.0));
    check(&mut rig, "other language");
    // Many different labels: the glyph atlas must neither run full nor evict what is shown.
    for i in 0..300u32 {
        rig.app.model.status = (0..40)
            .filter_map(|k| char::from_u32(0x4e00 + i * 40 + k))
            .collect();
        rig.frame();
    }
    rig.app.model.status.clear();
    check(&mut rig, "after 12000 distinct glyphs");
    rig.resize((1000.0, 700.0), 1.5);
    check(&mut rig, "after a resize");
}

/// What goes wrong without complete uploads: AcmeUI's atlas hands out each glyph bitmap
/// once, so stripping them (as on any later frame) leaves a fresh renderer without text.
#[test]
fn labels_vanish_when_uploads_are_missing() {
    let mut rig = Rig::new((1000.0, 700.0), 1.0);
    let scene = rig.frame();
    let mut stripped = Scene::with_clear(scene.clear_color());
    for command in scene.commands() {
        let mut command = command.clone();
        if let DrawCommand::Text(text) = &mut command {
            text.uploads.clear();
        }
        stripped.push(command);
    }
    let complete = rig.render(&scene).colors(20.0, 8.0, 90.0, 36.0);
    let blank = rig.render(&stripped).colors(20.0, 8.0, 90.0, 36.0);
    assert!(blank < complete, "{blank} < {complete}");
    assert!(rig.render(&stripped).pixels != rig.render(&scene).pixels);
}

/// The loss reproduced with AcmeUI's own types: an atlas that persists between builds emits
/// the glyphs only once.
#[test]
fn acme_atlas_emits_each_glyph_once() {
    let mut fonts = acme_text::FontSystem::new();
    let mut atlas = acme_text::GlyphAtlas::default();
    let layout = fonts.shape(
        "Open",
        &acme_text::TextStyle::default(),
        acme_text::TextConstraints::default(),
        1.0,
    );
    atlas.begin_frame();
    let first = fonts.prepare(&layout, &mut atlas);
    atlas.begin_frame();
    let second = fonts.prepare(&layout, &mut atlas);
    assert!(!first.uploads.is_empty());
    assert_eq!(second.glyphs.len(), first.glyphs.len());
    assert!(second.uploads.is_empty(), "lost if `first` was dropped");
}

#[test]
fn chrome_uploads_are_merged_into_few_regions() {
    let mut rig = Rig::new((1000.0, 700.0), 1.5);
    let scene = rig.frame();
    let (mut uploads, mut bytes, mut glyphs) = (0, 0, 0);
    for command in scene.commands() {
        if let DrawCommand::Text(text) = command {
            uploads += text.uploads.len();
            bytes += text.uploads.iter().map(|u| u.pixels.len()).sum::<usize>();
            glyphs += text.glyphs.len();
        }
    }
    assert!(glyphs > 40);
    assert!((1..=2).contains(&uploads), "{uploads} uploads");
    assert!(bytes < 256 * 1024, "{bytes} bytes per frame");
}
