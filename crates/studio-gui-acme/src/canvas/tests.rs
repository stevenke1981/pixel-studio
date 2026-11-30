use acme_core::{DrawCommand, Scene};
use acme_render_cpu::CpuRenderer;
use image::{Rgba, RgbaImage};
use studio_editor::doc::{Tool, ToolSettings};

use super::resample::CHECKER;
use super::*;

const KEY: ImageKey = ImageKey::new(77);

fn view(zoom: f32, x: f32, y: f32) -> ViewTransform {
    ViewTransform { zoom, pan: (x, y) }
}

fn doc_from(image: RgbaImage) -> Doc {
    let mut doc = Doc::new(1, 1);
    doc.load(image.into(), None);
    doc
}

/// Deterministic pseudo-random bytes.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as u32
    }
    fn unit(&mut self) -> f32 {
        (self.next() % 10_000) as f32 / 10_000.0
    }
}

fn noise(w: u32, h: u32, opaque: bool) -> RgbaImage {
    let mut rng = Rng(u64::from(w) * 31 + u64::from(h));
    RgbaImage::from_fn(w, h, |_, _| {
        let v = rng.next();
        let a = if opaque { 255 } else { (v >> 24) as u8 };
        Rgba([v as u8, (v >> 8) as u8, (v >> 16) as u8, a])
    })
}

fn paint(p: &mut CanvasPresenter, doc: &mut Doc, v: &ViewTransform, rect: Rect<Logical>, sf: f32) {
    let mut scene = Scene::new();
    p.paint(doc, v, rect, sf, &mut Painter::on(&mut scene));
}

/// Paints once with a fresh presenter and returns the image.
fn fresh(doc: &mut Doc, v: &ViewTransform, rect: Rect<Logical>, sf: f32) -> Option<Rgba8Image> {
    let mut p = CanvasPresenter::new(KEY);
    paint(&mut p, doc, v, rect, sf);
    p.image
}

fn pixel(image: &Rgba8Image, x: u32, y: u32) -> [u8; 4] {
    let i = (y as usize * image.width() as usize + x as usize) * 4;
    image.pixels()[i..i + 4].try_into().unwrap()
}

fn rect(w: f32, h: f32) -> Rect<Logical> {
    Rect::new(0.0, 0.0, w, h)
}

#[test]
fn nearest_shows_exact_document_pixels_at_high_zoom() {
    let src = noise(40, 30, true);
    let mut doc = doc_from(src.clone());
    for (zoom, sf) in [(2.0, 1.0), (3.0, 1.25), (4.0, 1.5), (32.0, 1.0)] {
        let v = view(zoom, -7.0, 5.0);
        let img = fresh(&mut doc, &v, rect(100.0, 80.0), sf).unwrap();
        assert_eq!(
            (img.width(), img.height()),
            ((100.0 * sf) as u32, (80.0 * sf) as u32)
        );
        for y in 0..img.height() {
            for x in 0..img.width() {
                let dx = ((x as f32 + 0.5) / sf + 7.0) / zoom;
                let dy = ((y as f32 + 0.5) / sf - 5.0) / zoom;
                // Skip pixels whose center sits on a document pixel edge.
                let on_edge = |d: f32| (d - d.round()).abs() < 1e-3;
                if on_edge(dx) || on_edge(dy) {
                    continue;
                }
                let inside = dx >= 0.0 && dy >= 0.0 && dx < 40.0 && dy < 30.0;
                let want = if inside {
                    src.get_pixel(dx as u32, dy as u32).0
                } else {
                    BACKGROUND
                };
                assert_eq!(pixel(&img, x, y), want, "zoom {zoom} sf {sf} at {x},{y}");
            }
        }
    }
}

#[test]
fn pan_and_clip_stay_inside_the_rect_on_the_cpu_renderer() {
    let src = noise(50, 50, true);
    let mut doc = doc_from(src.clone());
    let mut p = CanvasPresenter::new(KEY);
    let clear = Color::rgba(1.0, 0.0, 1.0, 1.0);
    let mut painter = Painter::with_clear(clear);
    // The document is larger than the rect in every direction.
    p.paint(
        &mut doc,
        &view(2.0, -20.0, -10.0),
        Rect::new(16.0, 8.0, 30.0, 20.0),
        1.0,
        &mut painter,
    );
    let scene = painter.finish();
    let mut cpu = CpuRenderer::new(64, 48, 1.0).unwrap();
    cpu.render_scene(&scene).unwrap();
    for y in 0..48u32 {
        for x in 0..64u32 {
            let got = cpu.pixels()[(y * 64 + x) as usize] & 0x00FF_FFFF;
            let want = if (16..46).contains(&x) && (8..28).contains(&y) {
                let s = src.get_pixel((x - 16 + 20) / 2, (y - 8 + 10) / 2).0;
                u32::from(s[0]) << 16 | u32::from(s[1]) << 8 | u32::from(s[2])
            } else {
                0x00FF_00FF
            };
            assert_eq!(got, want, "at {x},{y}");
        }
    }
}

#[test]
fn painter_offset_moves_the_image_with_the_rect() {
    let mut doc = doc_from(noise(8, 8, true));
    let mut p = CanvasPresenter::new(KEY);
    let mut painter = Painter::new();
    painter.push_offset(10.5, 3.0);
    p.paint(
        &mut doc,
        &view(2.0, 0.0, 0.0),
        Rect::new(1.0, 2.0, 16.0, 16.0),
        1.5,
        &mut painter,
    );
    painter.pop_offset();
    let scene = painter.finish();
    let prim = scene
        .commands()
        .iter()
        .find_map(|c| match c {
            DrawCommand::Image(i) => Some(i),
            _ => None,
        })
        .unwrap();
    // 11.5 * 1.5 = 17.25 snaps to physical pixel 17.
    assert!((prim.rect.origin.x.get() * 1.5 - 17.0).abs() < 1e-3);
    assert!((prim.rect.size.width.get() * 1.5 - prim.image.width() as f32).abs() < 1e-3);
}

#[test]
fn minification_averages_the_covered_area() {
    // One-pixel black/white checks average to mid grey; nearest would pick one color.
    let src = RgbaImage::from_fn(64, 64, |x, y| {
        let v = if (x + y) % 2 == 0 { 0 } else { 255 };
        Rgba([v, v, v, 255])
    });
    let mut doc = doc_from(src);
    let img = fresh(&mut doc, &view(0.25, 0.0, 0.0), rect(16.0, 16.0), 1.0).unwrap();
    for px in img.pixels().as_chunks::<4>().0.iter() {
        assert_eq!(*px, [128, 128, 128, 255]);
    }

    // Transparent pixels must not bleed their hidden color into the average.
    let src = RgbaImage::from_fn(8, 8, |x, _| {
        if x % 2 == 0 {
            Rgba([0, 0, 255, 255])
        } else {
            Rgba([255, 0, 0, 0])
        }
    });
    let mut doc = doc_from(src);
    let img = fresh(&mut doc, &view(0.5, 0.0, 0.0), rect(4.0, 4.0), 1.0).unwrap();
    let c = CHECKER[0][0];
    let half = (f32::from(c) * 0.5 + 0.5) as u8;
    let blue = (127.5 + f32::from(c) * 0.5 + 0.5) as u8;
    assert_eq!(pixel(&img, 0, 0), [half, half, blue, 255]);
}

#[test]
fn bilinear_is_used_between_one_and_two() {
    let src = RgbaImage::from_fn(2, 1, |x, _| Rgba([(x * 200) as u8, 0, 0, 255]));
    let mut doc = doc_from(src);
    let img = fresh(&mut doc, &view(1.5, 0.0, 0.0), rect(3.0, 2.0), 1.0).unwrap();
    let row: Vec<u8> = (0..3).map(|x| pixel(&img, x, 0)[0]).collect();
    assert_eq!(row, [0, 100, 200]);
}

#[test]
fn one_to_one_is_exact_even_with_fractional_pan() {
    let src = noise(20, 20, true);
    let mut doc = doc_from(src.clone());
    // zoom 0.8 * 1.25 is physical 1:1; pan 2.1 logical is 2.625 physical, snapped to 3.
    let img = fresh(&mut doc, &view(0.8, 2.1, 0.0), rect(24.0, 16.0), 1.25).unwrap();
    for y in 0..20 {
        for x in 0..20 {
            assert_eq!(pixel(&img, x + 3, y), src.get_pixel(x, y).0);
        }
    }
}

#[test]
fn checkerboard_shows_behind_transparency_only() {
    let mut doc = doc_from(RgbaImage::new(32, 32));
    let img = fresh(&mut doc, &view(2.0, 0.0, 0.0), rect(80.0, 64.0), 1.0).unwrap();
    for (x, y) in [(0, 0), (7, 7), (8, 0), (0, 8), (8, 8), (63, 63)] {
        let want = CHECKER[((x / 8 + y / 8) % 2) as usize];
        assert_eq!(pixel(&img, x, y), [want[0], want[1], want[2], 255]);
    }
    assert_eq!(pixel(&img, 64, 10), BACKGROUND);
    // A half-transparent pixel blends with the shade behind it.
    let mut doc = doc_from(RgbaImage::from_pixel(4, 4, Rgba([0, 0, 0, 128])));
    let img = fresh(&mut doc, &view(4.0, 0.0, 0.0), rect(16.0, 16.0), 1.0).unwrap();
    assert_eq!(pixel(&img, 0, 0), [127, 127, 127, 255]);
}

#[test]
fn dirty_updates_match_a_full_recompute() {
    let r = Rect::new(3.3, 1.7, 173.0, 131.0);
    let views = [
        view(0.02, 30.0, 20.0),
        view(0.13, 1.3, 2.7),
        view(0.5, -20.0, -11.5),
        view(0.97, -3.3, 4.4),
        view(1.0, 0.0, 0.0),
        view(1.0, 2.5, -30.25),
        view(1.6, -50.1, -20.9),
        view(2.0, -30.5, 12.0),
        view(3.7, -200.0, -90.0),
        view(32.0, -900.0, -700.0),
    ];
    let mut settings = ToolSettings::default();
    let mut rng = Rng(9);
    for opaque in [true, false] {
        for sf in [1.0, 1.25, 1.5] {
            let mut doc = doc_from(noise(240, 160, opaque));
            let mut p = CanvasPresenter::new(KEY);
            let mut held = Vec::new();
            for v in &views {
                paint(&mut p, &mut doc, v, r, sf);
                for step in 0..8 {
                    let mut at = || (rng.unit() * 280.0 - 20.0, rng.unit() * 200.0 - 20.0);
                    let (from, to) = (at(), at());
                    settings.stroke_width = 1.0 + rng.unit() * 24.0;
                    let mut channel = || rng.next() as u8;
                    settings.color1 = [channel(), channel(), channel(), channel()];
                    let tool =
                        [Tool::Brush, Tool::Pencil, Tool::Highlighter, Tool::Eraser][step % 4];
                    let before = doc.begin_gesture();
                    doc.stroke(tool, from, to, false, &settings);
                    doc.commit_gesture(before);
                    paint(&mut p, &mut doc, v, r, sf);
                    // Renderers keep old frames alive; vary how many stay shared.
                    held.extend(p.image.clone());
                    if held.len() > step % 5 {
                        held.drain(..held.len() - step % 5);
                    }
                    let full = fresh(&mut doc, v, r, sf).unwrap();
                    let got = p.image.as_ref().unwrap();
                    assert!(
                        got.pixels() == full.pixels(),
                        "view {v:?} sf {sf} opaque {opaque} step {step}"
                    );
                }
            }
        }
    }
}

#[test]
fn images_already_handed_out_never_change() {
    let mut doc = doc_from(noise(64, 64, true));
    let mut p = CanvasPresenter::new(KEY);
    let v = view(1.0, 0.0, 0.0);
    let settings = ToolSettings::default();
    let mut kept = Vec::new();
    for i in 0..6 {
        let at = (8.0 * i as f32, 10.0);
        doc.stroke(Tool::Brush, at, (at.0 + 9.0, 30.0), false, &settings);
        paint(&mut p, &mut doc, &v, rect(64.0, 64.0), 1.0);
        let image = p.image.clone().unwrap();
        kept.push((image.pixels().to_vec(), image));
    }
    for (bytes, image) in &kept {
        assert!(bytes == image.pixels());
    }
    assert!(p.pool.len() <= POOL_LIMIT);
}

#[test]
fn buffers_are_recycled_when_the_renderer_drops_old_frames() {
    let mut doc = Doc::new(200, 200);
    let mut p = CanvasPresenter::new(KEY);
    let v = view(1.0, 0.0, 0.0);
    let settings = ToolSettings::default();
    let mut renderer_holds: Option<Rgba8Image> = None;
    for i in 0..12 {
        let x = i as f32 * 10.0;
        doc.stroke(Tool::Brush, (x, 50.0), (x + 10.0, 60.0), false, &settings);
        paint(&mut p, &mut doc, &v, rect(200.0, 200.0), 1.0);
        renderer_holds = p.image.clone();
        if i >= 2 {
            assert!(!p.stats().allocated, "frame {i}");
        }
    }
    assert!(renderer_holds.is_some());
    assert_eq!(p.pool.len(), 2);
}

#[test]
fn unchanged_frames_keep_the_revision() {
    let mut doc = doc_from(noise(100, 100, true));
    let mut p = CanvasPresenter::new(KEY);
    let v = view(1.5, 4.0, 4.0);
    let revision = |p: &CanvasPresenter| p.image.as_ref().unwrap().revision();
    paint(&mut p, &mut doc, &v, rect(90.0, 70.0), 1.0);
    let first = revision(&p);
    paint(&mut p, &mut doc, &v, rect(90.0, 70.0), 1.0);
    assert_eq!(revision(&p), first);
    assert_eq!(p.stats().upload_bytes, 0);

    // A stroke outside the visible area changes no visible pixel.
    let s = ToolSettings::default();
    doc.stroke(Tool::Brush, (90.0, 90.0), (95.0, 95.0), false, &s);
    paint(&mut p, &mut doc, &v, rect(90.0, 70.0), 1.0);
    assert_eq!(revision(&p), first);

    // Moving the canvas by whole pixels reuses the image too.
    paint(&mut p, &mut doc, &v, Rect::new(5.0, 6.0, 90.0, 70.0), 1.0);
    assert_eq!(revision(&p), first);

    let mut last = first;
    doc.stroke(Tool::Brush, (10.0, 10.0), (15.0, 15.0), false, &s);
    paint(&mut p, &mut doc, &v, rect(90.0, 70.0), 1.0);
    assert!(revision(&p) > last);
    last = revision(&p);
    // The off-screen stroke shows up once panned into view.
    let panned = view(1.5, -60.0, -70.0);
    paint(&mut p, &mut doc, &panned, rect(90.0, 70.0), 1.0);
    assert!(revision(&p) > last);
    last = revision(&p);
    let full = fresh(&mut doc, &panned, rect(90.0, 70.0), 1.0).unwrap();
    assert!(p.image.as_ref().unwrap().pixels() == full.pixels());
    paint(&mut p, &mut doc, &panned, rect(91.0, 70.0), 1.0);
    assert!(revision(&p) > last);
    last = revision(&p);
    paint(&mut p, &mut doc, &panned, rect(91.0, 70.0), 1.25);
    assert!(revision(&p) > last);
}

#[test]
fn resize_and_undo_are_followed() {
    let mut doc = doc_from(noise(60, 40, true));
    let mut p = CanvasPresenter::new(KEY);
    let v = view(1.0, 0.0, 0.0);
    let r = rect(80.0, 80.0);
    paint(&mut p, &mut doc, &v, r, 1.0);
    let original = p.image.clone().unwrap();

    // A dirty region larger than the new canvas must not read out of bounds.
    doc.dirty = Some(IRect::full(60, 40));
    doc.apply_transform(|i| i.crop_imm(10, 10, 5, 5));
    paint(&mut p, &mut doc, &v, r, 1.0);
    assert_eq!(p.doc_size, (5, 5));
    assert_eq!(
        pixel(p.image.as_ref().unwrap(), 0, 0),
        pixel(&original, 10, 10)
    );
    assert_eq!(pixel(p.image.as_ref().unwrap(), 6, 0), BACKGROUND);

    assert!(doc.undo());
    paint(&mut p, &mut doc, &v, r, 1.0);
    assert!(p.image.as_ref().unwrap().pixels() == original.pixels());
    assert!(doc.redo());
    paint(&mut p, &mut doc, &v, r, 1.0);
    assert_eq!(p.doc_size, (5, 5));

    // Same-size replacement through `load` is a full refresh as well.
    doc.load(noise(5, 5, false).into(), None);
    paint(&mut p, &mut doc, &v, r, 1.0);
    let full = fresh(&mut doc, &v, r, 1.0).unwrap();
    assert!(p.image.as_ref().unwrap().pixels() == full.pixels());
}

#[test]
fn empty_and_tiny_rects_do_not_panic_or_lose_changes() {
    let mut doc = doc_from(noise(30, 30, true));
    let mut p = CanvasPresenter::new(KEY);
    let v = view(1.0, 0.0, 0.0);
    for (w, h) in [
        (0.0, 0.0),
        (0.0, 10.0),
        (10.0, 0.0),
        (0.2, 0.2),
        (-5.0, 4.0),
    ] {
        paint(&mut p, &mut doc, &v, rect(w, h), 1.0);
        assert!(p.image.is_none(), "{w}x{h}");
    }
    assert!(doc.dirty.is_some(), "hidden frames keep the dirty region");
    for sf in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        paint(&mut p, &mut doc, &v, rect(3.0, 3.0), sf);
        assert_eq!(p.image.as_ref().unwrap().width(), 3);
    }
    for sf in [1.0, 1.25, 1.5, 3.0] {
        paint(&mut p, &mut doc, &v, rect(1.0, 1.0), sf);
        assert!(p.image.is_some());
    }
    paint(&mut p, &mut doc, &v, rect(f32::NAN, f32::INFINITY), 1.0);
}

#[test]
fn degenerate_views_show_only_the_background() {
    let mut doc = doc_from(noise(30, 30, true));
    let mut p = CanvasPresenter::new(KEY);
    for v in [
        view(0.0, 0.0, 0.0),
        view(-1.0, 0.0, 0.0),
        view(f32::NAN, 0.0, 0.0),
        view(f32::INFINITY, 0.0, 0.0),
        view(1.0, f32::NAN, 0.0),
        view(1.0, 0.0, f32::INFINITY),
        view(1.0, 1.0e30, -1.0e30),
        view(32.0, f32::MAX, f32::MIN),
        view(1.0, -5000.0, 0.0),
    ] {
        paint(&mut p, &mut doc, &v, rect(20.0, 10.0), 1.5);
        let image = p.image.as_ref().unwrap();
        assert!(
            image
                .pixels()
                .as_chunks::<4>()
                .0
                .iter()
                .all(|px| *px == BACKGROUND),
            "{v:?}"
        );
        // Strokes on an invisible document are harmless.
        let s = ToolSettings::default();
        doc.stroke(Tool::Brush, (1.0, 1.0), (9.0, 9.0), false, &s);
        paint(&mut p, &mut doc, &v, rect(20.0, 10.0), 1.5);
    }
}

#[test]
fn extreme_zooms_and_thin_documents_stay_visible() {
    for (w, h) in [(1, 1), (1, 3000), (3000, 1), (7, 5)] {
        let mut doc = doc_from(RgbaImage::from_pixel(w, h, Rgba([255, 0, 0, 255])));
        for zoom in [0.02, 0.3, 1.0, 1.99, 2.0, 31.7, 32.0] {
            for sf in [1.0, 1.25, 1.5] {
                let img = fresh(&mut doc, &view(zoom, 5.3, 5.3), rect(40.0, 40.0), sf).unwrap();
                assert!(
                    img.pixels().as_chunks::<4>().0.contains(&[255, 0, 0, 255]),
                    "{w}x{h} zoom {zoom} sf {sf}"
                );
            }
        }
    }
}

#[test]
fn documents_beyond_the_texture_limit_present_a_viewport_sized_image() {
    let mut doc = doc_from(RgbaImage::from_fn(9001, 40, |x, _| {
        Rgba([(x / 100) as u8, 0, 0, 255])
    }));
    let mut p = CanvasPresenter::new(KEY);
    for zoom in [0.02, 0.1, 1.0, 4.0] {
        let v = view(zoom, -zoom * 8900.0, 0.0);
        paint(&mut p, &mut doc, &v, rect(300.0, 60.0), 1.0);
        let img = p.image.clone().unwrap();
        assert_eq!((img.width(), img.height()), (300, 60));
        assert_eq!(pixel(&img, 0, 0)[0], 89, "zoom {zoom}");
        let s = ToolSettings::default();
        doc.stroke(Tool::Brush, (8930.0, 5.0), (8990.0, 30.0), false, &s);
        paint(&mut p, &mut doc, &v, rect(300.0, 60.0), 1.0);
        let full = fresh(&mut doc, &v, rect(300.0, 60.0), 1.0).unwrap();
        assert!(p.image.as_ref().unwrap().pixels() == full.pixels());
    }
}

#[test]
fn oversized_viewports_are_capped_to_the_texture_limit() {
    let mut doc = Doc::new(4, 4);
    let img = fresh(&mut doc, &view(1.0, 0.0, 0.0), rect(20_000.0, 2.0), 1.0).unwrap();
    assert_eq!((img.width(), img.height()), (MAX_EDGE, 2));
}
