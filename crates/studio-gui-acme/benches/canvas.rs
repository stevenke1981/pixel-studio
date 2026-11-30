//! Canvas painting benchmark: a continuous brush stroke on a 12 MP document plus
//! full-view (pan/zoom) frames. Run with `cargo bench -p studio-gui-acme --bench canvas`.
//!
//! Under `cargo test --all-targets` only a tiny smoke pass runs.
//! `BENCH_PACE_MS` (default 16) is the frame interval; 0 runs frames back to back.

use std::time::{Duration, Instant};

use acme_core::{DrawCommand, ImageKey, Painter, Rect, Rgba8Image, Scene};
use acme_render_cpu::CpuRenderer;
use image::{DynamicImage, Rgba, RgbaImage};
use studio_core::{BlendMode, ComposeLayer, ImageLayer};
use studio_editor::doc::{Doc, Tool, ToolSettings};
use studio_gui_acme::canvas::CanvasPresenter;
use studio_gui_acme::contracts::ViewTransform;

struct Config {
    doc: (u32, u32),
    viewports: &'static [(u32, u32)],
    frames: usize,
    view_frames: usize,
    cpu_frames: usize,
    layered_frames: usize,
    gestures: usize,
    runs: usize,
    pace: Duration,
}

fn main() {
    let heavy = std::env::args().any(|a| a == "--bench");
    let pace_ms = std::env::var("BENCH_PACE_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(16);
    let config = if heavy {
        Config {
            doc: (4000, 3000),
            viewports: &[(1920, 1080), (3840, 2160)],
            frames: 240,
            view_frames: 120,
            cpu_frames: 20,
            layered_frames: 10,
            gestures: 20,
            runs: 3,
            pace: Duration::from_millis(pace_ms),
        }
    } else {
        Config {
            doc: (200, 150),
            viewports: &[(96, 54)],
            frames: 3,
            view_frames: 2,
            cpu_frames: 1,
            layered_frames: 1,
            gestures: 1,
            runs: 1,
            pace: Duration::ZERO,
        }
    };
    println!(
        "document {}x{}, 40 px brush, {} stroke frames/run, pace {:?}, {} rayon threads",
        config.doc.0,
        config.doc.1,
        config.frames,
        config.pace,
        rayon::current_num_threads()
    );
    println!("all times in ms as p50/p95/max; copy = full-frame Arc copy without buffer reuse\n");
    for run in 1..=config.runs {
        println!("== run {run}");
        for &viewport in config.viewports {
            for zoom in [None, Some(1.0), Some(4.0)] {
                stroke_case(&config, viewport, zoom);
            }
        }
        for &viewport in config.viewports {
            for zoom in [None, Some(1.0), Some(4.0)] {
                view_case(&config, viewport, zoom);
            }
        }
        gesture_case(&config);
        composite_case(&config);
        layered_case(&config);
        println!();
    }
}

/// p50 / p95 / max of a set of durations.
#[derive(Default)]
struct Samples(Vec<Duration>);

impl Samples {
    fn push(&mut self, d: Duration) {
        self.0.push(d);
    }
    fn ms(&self) -> [f64; 3] {
        let mut v = self.0.clone();
        v.sort_unstable();
        // Nearest-rank percentiles.
        let at = |p: f64| {
            let i = (p * v.len() as f64).ceil() as usize;
            v.get(i.clamp(1, v.len().max(1)) - 1)
                .map_or(0.0, |d| d.as_secs_f64() * 1e3)
        };
        [at(0.5), at(0.95), at(1.0)]
    }
}

impl std::fmt::Display for Samples {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [a, b, c] = self.ms();
        write!(f, "{a:6.2}/{b:6.2}/{c:6.2}")
    }
}

fn document(config: &Config) -> Doc {
    let mut seed = 1u32;
    let image = RgbaImage::from_fn(config.doc.0, config.doc.1, |x, y| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let n = (seed >> 27) as u8;
        Rgba([(x / 16) as u8 ^ n, (y / 12) as u8 ^ n, 96 + n, 255])
    });
    let mut doc = Doc::new(1, 1);
    doc.load(DynamicImage::ImageRgba8(image), None);
    doc
}

fn view_for(config: &Config, viewport: (u32, u32), zoom: Option<f32>) -> ViewTransform {
    let size = (viewport.0 as f32, viewport.1 as f32);
    match zoom {
        None => ViewTransform::fit(config.doc, size),
        Some(zoom) => ViewTransform {
            zoom,
            pan: (
                ((size.0 - config.doc.0 as f32 * zoom) / 2.0).round(),
                ((size.1 - config.doc.1 as f32 * zoom) / 2.0).round(),
            ),
        },
    }
}

fn zoom_name(zoom: Option<f32>) -> String {
    zoom.map_or_else(|| "fit".into(), |z| format!("{z:.1}"))
}

fn rect(viewport: (u32, u32)) -> Rect<acme_core::Logical> {
    Rect::new(0.0, 0.0, viewport.0 as f32, viewport.1 as f32)
}

fn paint(
    presenter: &mut CanvasPresenter,
    doc: &mut Doc,
    view: &ViewTransform,
    viewport: (u32, u32),
) -> Scene {
    let mut scene = Scene::new();
    presenter.paint(doc, view, rect(viewport), 1.0, &mut Painter::on(&mut scene));
    scene
}

fn scene_image(scene: &Scene) -> Option<Rgba8Image> {
    scene.commands().iter().find_map(|c| match c {
        DrawCommand::Image(i) => Some(i.image.clone()),
        _ => None,
    })
}

/// Sleeps until the next frame slot, as a vsync-driven application would.
fn wait_frame(start: Instant, pace: Duration) {
    if let Some(left) = pace.checked_sub(start.elapsed())
        && !left.is_zero()
    {
        std::thread::sleep(left);
    }
}

/// Points of a looping stroke that stays inside the visible part of the document and moves
/// about 40 screen pixels per frame.
fn stroke_point(
    config: &Config,
    viewport: (u32, u32),
    view: &ViewTransform,
    i: usize,
) -> (f32, f32) {
    let t = i as f32 * 40.0 / viewport.0 as f32;
    let x = viewport.0 as f32 * (0.5 + 0.4 * (t * 2.3).sin());
    let y = viewport.1 as f32 * (0.5 + 0.4 * (t * 3.1).cos());
    let p = view.to_doc((x, y));
    (
        p.0.clamp(0.0, config.doc.0 as f32),
        p.1.clamp(0.0, config.doc.1 as f32),
    )
}

fn settings() -> ToolSettings {
    ToolSettings {
        stroke_width: 40.0,
        color1: [200, 30, 60, 255],
        ..ToolSettings::default()
    }
}

fn stroke_case(config: &Config, viewport: (u32, u32), zoom: Option<f32>) {
    let mut doc = document(config);
    let view = view_for(config, viewport, zoom);
    let mut presenter = CanvasPresenter::new(ImageKey::new(1));
    let s = settings();
    // The GPU renderer keeps the last presented image alive while the next one is built.
    let mut renderer_holds = scene_image(&paint(&mut presenter, &mut doc, &view, viewport));

    let (mut a, mut b, mut c, mut bc, mut wall, mut copy) = (
        Samples::default(),
        Samples::default(),
        Samples::default(),
        Samples::default(),
        Samples::default(),
        Samples::default(),
    );
    let (mut px, mut upload, mut allocated) = (0u64, 0u64, 0usize);
    let before = doc.begin_gesture();
    for i in 0..config.frames {
        let frame = Instant::now();
        let from = stroke_point(config, viewport, &view, i);
        let to = stroke_point(config, viewport, &view, i + 1);
        let t = Instant::now();
        doc.stroke(Tool::Brush, from, to, false, &s);
        a.push(t.elapsed());
        let t = Instant::now();
        let scene = paint(&mut presenter, &mut doc, &view, viewport);
        wall.push(t.elapsed());
        renderer_holds = scene_image(&scene).or(renderer_holds);
        let stats = presenter.stats();
        b.push(stats.composite + stats.resample);
        c.push(stats.image);
        bc.push(stats.composite + stats.resample + stats.image);
        px += stats.resampled_px;
        upload += stats.upload_bytes;
        allocated += usize::from(stats.allocated);
        drop(scene);
        wait_frame(frame, config.pace);
    }
    for _ in 0..config.frames.min(60) {
        if let Some(image) = &renderer_holds {
            let t = Instant::now();
            let copied = Rgba8Image::new(
                image.key(),
                image.revision(),
                image.width(),
                image.height(),
                std::sync::Arc::<[u8]>::from(image.pixels()),
            );
            copy.push(t.elapsed());
            drop(copied);
        }
    }
    doc.commit_gesture(before);

    let mut d = Samples::default();
    let mut cpu = CpuRenderer::new(viewport.0, viewport.1, 1.0).expect("cpu renderer");
    for i in 0..config.cpu_frames {
        let from = stroke_point(config, viewport, &view, i);
        doc.stroke(Tool::Brush, from, from, false, &s);
        let scene = paint(&mut presenter, &mut doc, &view, viewport);
        let t = Instant::now();
        cpu.render_scene(&scene).expect("cpu render");
        d.push(t.elapsed());
    }
    println!(
        "stroke {:>4}x{:<4} zoom {:>3} | a {a} | b {b} | c {c} | b+c {bc} | paint {wall} | d {d} | copy {copy} | {:.0} kpx/frame, {:.2} MB upload/frame, {allocated} allocs",
        viewport.0,
        viewport.1,
        zoom_name(zoom),
        px as f64 / config.frames as f64 / 1e3,
        upload as f64 / config.frames as f64 / 1e6,
    );
}

/// Whole-viewport recompute, as in every pan or zoom frame.
fn view_case(config: &Config, viewport: (u32, u32), zoom: Option<f32>) {
    let mut doc = document(config);
    let start = view_for(config, viewport, zoom);
    let mut presenter = CanvasPresenter::new(ImageKey::new(1));
    let mut holds = scene_image(&paint(&mut presenter, &mut doc, &start, viewport));
    let mut line = String::new();
    for kind in ["pan", "zoom"] {
        let mut view = start;
        let (mut b, mut c, mut wall) = (Samples::default(), Samples::default(), Samples::default());
        for i in 0..config.view_frames {
            let frame = Instant::now();
            if kind == "pan" {
                let d = if i % 40 < 20 { 3.7 } else { -3.7 };
                view.pan = (view.pan.0 + d, view.pan.1 - d);
            } else {
                let anchor = (viewport.0 as f32 * 0.5, viewport.1 as f32 * 0.5);
                let factor = if i % 20 < 10 { 1.01 } else { 1.0 / 1.01 };
                view.zoom_about(anchor, factor);
            }
            let t = Instant::now();
            let scene = paint(&mut presenter, &mut doc, &view, viewport);
            wall.push(t.elapsed());
            holds = scene_image(&scene).or(holds);
            let stats = presenter.stats();
            b.push(stats.composite + stats.resample);
            c.push(stats.image);
            drop(scene);
            wait_frame(frame, config.pace);
        }
        line += &format!(" | {kind}: b {b} c {c} paint {wall}");
    }
    println!(
        "view   {:>4}x{:<4} zoom {:>3}{line}",
        viewport.0,
        viewport.1,
        zoom_name(zoom)
    );
}

fn gesture_case(config: &Config) {
    let mut doc = document(config);
    let mut begin = Samples::default();
    for _ in 0..config.gestures {
        let t = Instant::now();
        let before = doc.begin_gesture();
        begin.push(t.elapsed());
        // Snapshots stay alive on the undo stack, as they do in the application.
        doc.stroke(Tool::Brush, (50.0, 50.0), (60.0, 60.0), false, &settings());
        doc.commit_gesture(before);
    }
    println!("begin_gesture (undo snapshot) {begin}");
}

/// Full-document composite, needed after load, undo, resize and whole-image filters.
fn composite_case(config: &Config) {
    let mut doc = document(config);
    let mut presenter = CanvasPresenter::new(ImageKey::new(1));
    let viewport = config.viewports[0];
    let view = view_for(config, viewport, None);
    let mut composite = Samples::default();
    for _ in 0..config.gestures {
        doc.layers_changed();
        paint(&mut presenter, &mut doc, &view, viewport);
        composite.push(presenter.stats().composite);
    }
    println!("full document composite_into {composite}");
}

/// Stroke frames with a visible non-Normal blend layer: `Doc::composite_into` flattens the
/// whole document for every dirty region in that case.
fn layered_case(config: &Config) {
    let mut doc = document(config);
    let tint = RgbaImage::from_pixel(200, 200, Rgba([250, 220, 180, 255]));
    let mut layer = ImageLayer::new("tint".into(), DynamicImage::ImageRgba8(tint));
    layer.blend_mode = BlendMode::Multiply;
    doc.layers.push(ComposeLayer::Image(layer));
    doc.layers_changed();
    let viewport = config.viewports[0];
    let view = view_for(config, viewport, None);
    let mut presenter = CanvasPresenter::new(ImageKey::new(1));
    paint(&mut presenter, &mut doc, &view, viewport);
    let mut wall = Samples::default();
    for i in 0..config.layered_frames {
        let from = stroke_point(config, viewport, &view, i);
        let to = stroke_point(config, viewport, &view, i + 1);
        doc.stroke(Tool::Brush, from, to, false, &settings());
        let t = Instant::now();
        paint(&mut presenter, &mut doc, &view, viewport);
        wall.push(t.elapsed());
    }
    println!("stroke frame with a Multiply layer, paint {wall}");
}
