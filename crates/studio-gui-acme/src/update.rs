//! Pure state transition: applies one `Msg` to the `Model` and returns the effects.
//!
//! Stroke model: `StrokeBegin` paints the first dab and immediately commits the
//! pre-stroke snapshot as one undo step (`begin_gesture` + `commit_gesture`); the
//! following `StrokeTo` segments mutate the document without touching history, so a
//! whole stroke is exactly one undo step. Because the step already exists, "finishing"
//! a stroke early (undo, open, save, close) only has to clear `Model::last_point`.

use std::path::{Path, PathBuf};

use studio_core::SupportedFormat;
use studio_editor::doc::Tool;

use crate::contracts::{Effect, Msg, ViewTransform, ZOOM_MAX, ZOOM_MIN};
use crate::host::Host;
use crate::model::Model;
use crate::strings::{StrKey, tr};

/// Points further than this outside the canvas are clamped so a hostile coordinate
/// cannot make the rasteriser walk billions of pixels.
const STROKE_MARGIN: f32 = 1024.0;
/// Pan offsets are kept within this magnitude so the view always stays finite.
const PAN_LIMIT: f32 = 1.0e9;

pub fn update(m: &mut Model, msg: Msg, host: &mut dyn Host) -> Vec<Effect> {
    let title_before = m.window_title();
    let status_before = m.status.clone();
    let mut redraw = false;
    let mut close = false;

    match msg {
        Msg::Open => {
            m.last_point = None;
            if let Some(path) = host.pick_open(m.zh) {
                redraw |= open_path(m, host, path);
            }
        }
        Msg::OpenPath(path) => {
            m.last_point = None;
            redraw |= open_path(m, host, path);
        }
        Msg::Save => {
            m.last_point = None;
            redraw |= save(m, host, false);
        }
        Msg::SaveAs => {
            m.last_point = None;
            redraw |= save(m, host, true);
        }
        Msg::Undo => {
            m.last_point = None;
            redraw |= m.doc.undo();
        }
        Msg::Redo => {
            m.last_point = None;
            redraw |= m.doc.redo();
        }
        Msg::ZoomAbout { anchor, factor } => {
            if finite2(anchor) {
                m.view.zoom_about(anchor, factor);
                sanitize_view(&mut m.view);
                redraw = true;
            }
        }
        Msg::PanBy(dx, dy) => {
            if finite2((dx, dy)) {
                m.view.pan = (m.view.pan.0 + dx, m.view.pan.1 + dy);
                sanitize_view(&mut m.view);
                redraw = true;
            }
        }
        Msg::FitView => {
            fit_view(m);
            redraw = true;
        }
        Msg::StrokeBegin(p) => {
            m.last_point = None;
            redraw |= stroke_begin(m, p);
        }
        Msg::StrokeTo(p) => redraw |= stroke_to(m, p),
        Msg::StrokeEnd => {
            m.last_point = None;
        }
        Msg::CloseRequested => {
            m.last_point = None;
            close = !m.doc.is_modified() || host.confirm_discard(m.zh);
        }
        Msg::ToggleLang => {
            m.zh = !m.zh;
            m.status = tr(m.zh, StrKey::LanguageNow).to_owned();
            redraw = true;
        }
    }

    let mut effects = Vec::new();
    let title_after = m.window_title();
    if title_after != title_before {
        effects.push(Effect::SetTitle(title_after));
    }
    if redraw || m.status != status_before {
        effects.push(Effect::Redraw);
    }
    if close {
        effects.push(Effect::CloseWindow);
    }
    effects
}

fn finite2(p: (f32, f32)) -> bool {
    p.0.is_finite() && p.1.is_finite()
}

fn sanitize_view(v: &mut ViewTransform) {
    if !v.zoom.is_finite() {
        v.zoom = 1.0;
    }
    v.zoom = v.zoom.clamp(ZOOM_MIN, ZOOM_MAX);
    for c in [&mut v.pan.0, &mut v.pan.1] {
        *c = if c.is_finite() {
            c.clamp(-PAN_LIMIT, PAN_LIMIT)
        } else {
            0.0
        };
    }
}

fn fit_view(m: &mut Model) {
    let (w, h) = m.viewport;
    m.view = if w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 {
        ViewTransform::fit((m.doc.width(), m.doc.height()), (w, h))
    } else {
        ViewTransform {
            zoom: 1.0,
            pan: (0.0, 0.0),
        }
    };
}

fn writable(path: &Path) -> bool {
    SupportedFormat::from_path(path).is_some()
}

/// Loads `path` after the discard check. Returns whether anything visible changed.
fn open_path(m: &mut Model, host: &mut dyn Host, path: PathBuf) -> bool {
    if m.doc.is_modified() && !host.confirm_discard(m.zh) {
        return false;
    }
    match host.load(&path) {
        Ok(img) if img.width() > 0 && img.height() > 0 => {
            let (w, h) = (img.width(), img.height());
            m.doc.load(img, Some(path.clone()));
            // Same as the Slint app: remember EXIF/ICC so an opt-in export could keep it.
            m.doc.source_metadata = studio_core::metadata::read_metadata(&path);
            m.status = format!("{} ({w}\u{d7}{h})", path.display());
            m.path = Some(path);
            m.last_point = None;
            fit_view(m);
            true
        }
        Ok(_) => {
            m.status = format!("{} {}", tr(m.zh, StrKey::CannotOpen), path.display());
            false
        }
        Err(e) => {
            m.status = format!("{} {e:#}", tr(m.zh, StrKey::CannotOpen));
            false
        }
    }
}

/// Saves to the current path (when writable) or asks for one. Returns redraw need.
fn save(m: &mut Model, host: &mut dyn Host, force_dialog: bool) -> bool {
    let known = m.path.clone().filter(|p| writable(p));
    let target = match known {
        Some(p) if !force_dialog => p,
        _ => {
            let fmt = m
                .path
                .as_deref()
                .and_then(SupportedFormat::from_path)
                .unwrap_or(SupportedFormat::Png);
            let suggested = studio_core::naming::suggested_output_name(m.path.as_deref(), fmt);
            let Some(raw) = host.pick_save(m.zh, &suggested) else {
                return false;
            };
            studio_core::resolve_save_target(raw, fmt).0
        }
    };

    let img = m.doc.flattened();
    match host.save(&img, &target) {
        Ok(()) => {
            m.doc.path = Some(target.clone());
            m.doc.source_metadata = studio_core::metadata::read_metadata(&target);
            let mut status = format!(
                "{} {} ({}\u{d7}{})",
                tr(m.zh, StrKey::Saved),
                target.display(),
                img.width(),
                img.height()
            );
            // A flattened export does not preserve editable layers (same rule as Slint).
            if m.doc.layers.is_empty() {
                m.doc.mark_saved();
            } else {
                status.push_str(tr(m.zh, StrKey::FlattenedNote));
            }
            m.status = status;
            m.path = Some(target);
            true
        }
        Err(e) => {
            m.status = format!("{} {e:#}", tr(m.zh, StrKey::SaveFailed));
            false
        }
    }
}

fn clamp_to_canvas(m: &Model, p: (f32, f32)) -> (f32, f32) {
    let (w, h) = (m.doc.width() as f32, m.doc.height() as f32);
    (
        p.0.clamp(-STROKE_MARGIN, w + STROKE_MARGIN),
        p.1.clamp(-STROKE_MARGIN, h + STROKE_MARGIN),
    )
}

fn stroke_begin(m: &mut Model, p: (f32, f32)) -> bool {
    if !finite2(p) {
        return false;
    }
    let p = clamp_to_canvas(m, p);
    let before = m.doc.begin_gesture();
    let revision = m.doc.revision();
    m.doc.stroke(Tool::Brush, p, p, false, &m.settings);
    if m.doc.revision() == revision {
        // The first dab landed fully outside the canvas: no stroke, no history entry.
        return false;
    }
    m.doc.commit_gesture(before);
    m.last_point = Some(p);
    true
}

fn stroke_to(m: &mut Model, p: (f32, f32)) -> bool {
    let Some(from) = m.last_point else {
        return false;
    };
    if !finite2(p) {
        return false;
    }
    let to = clamp_to_canvas(m, p);
    m.doc.stroke(Tool::Brush, from, to, false, &m.settings);
    m.last_point = Some(to);
    true
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use anyhow::{Result, anyhow};
    use image::{DynamicImage, Rgba, RgbaImage};
    use studio_editor::doc::Doc;

    use super::*;

    /// Scripted host: records every call, answers from queues (defaults: cancel / veto).
    #[derive(Default)]
    struct FakeHost {
        calls: Vec<String>,
        open_answers: VecDeque<Option<PathBuf>>,
        save_answers: VecDeque<Option<PathBuf>>,
        discard_answers: VecDeque<bool>,
        load_fails: bool,
        save_fails: bool,
        load_size: (u32, u32),
        saved: Vec<(PathBuf, RgbaImage)>,
        suggestions: Vec<String>,
    }

    impl Host for FakeHost {
        fn pick_open(&mut self, _zh: bool) -> Option<PathBuf> {
            self.calls.push("pick_open".into());
            self.open_answers.pop_front().flatten()
        }
        fn pick_save(&mut self, _zh: bool, suggested: &str) -> Option<PathBuf> {
            self.calls.push("pick_save".into());
            self.suggestions.push(suggested.to_owned());
            self.save_answers.pop_front().flatten()
        }
        fn confirm_discard(&mut self, _zh: bool) -> bool {
            self.calls.push("confirm".into());
            self.discard_answers.pop_front().unwrap_or(false)
        }
        fn load(&mut self, p: &Path) -> Result<DynamicImage> {
            self.calls.push("load".into());
            if self.load_fails {
                return Err(anyhow!("boom"));
            }
            let (w, h) = if self.load_size == (0, 0) {
                (32, 24)
            } else {
                self.load_size
            };
            let _ = p;
            Ok(DynamicImage::ImageRgba8(RgbaImage::from_pixel(
                w,
                h,
                Rgba([200, 200, 200, 255]),
            )))
        }
        fn save(&mut self, img: &DynamicImage, p: &Path) -> Result<()> {
            self.calls.push("save".into());
            if self.save_fails {
                return Err(anyhow!("disk full"));
            }
            self.saved.push((p.to_path_buf(), img.to_rgba8()));
            Ok(())
        }
    }

    fn model() -> Model {
        let mut m = Model::new(false);
        m.doc = Doc::new(64, 48);
        m.viewport = (640.0, 480.0);
        m
    }

    fn pixels(m: &Model) -> RgbaImage {
        m.doc.image.clone()
    }

    fn draw(m: &mut Model, h: &mut FakeHost, pts: &[(f32, f32)]) {
        update(m, Msg::StrokeBegin(pts[0]), h);
        for p in &pts[1..] {
            update(m, Msg::StrokeTo(*p), h);
        }
        update(m, Msg::StrokeEnd, h);
    }

    fn open_file(m: &mut Model, h: &mut FakeHost, name: &str) {
        h.discard_answers.push_back(true);
        update(m, Msg::OpenPath(PathBuf::from(name)), h);
    }

    #[test]
    fn stroke_undo_redo_restores_exact_pixels() {
        let (mut m, mut h) = (model(), FakeHost::default());
        let clean = pixels(&m);
        draw(&mut m, &mut h, &[(5.0, 5.0), (30.0, 20.0), (50.0, 40.0)]);
        let painted = pixels(&m);
        assert_ne!(painted, clean);
        assert!(m.doc.is_modified());
        update(&mut m, Msg::Undo, &mut h);
        assert_eq!(pixels(&m), clean);
        assert!(!m.doc.is_modified());
        update(&mut m, Msg::Redo, &mut h);
        assert_eq!(pixels(&m), painted);
        assert!(m.doc.is_modified());
    }

    #[test]
    fn one_stroke_is_one_undo_step() {
        let (mut m, mut h) = (model(), FakeHost::default());
        let clean = pixels(&m);
        draw(
            &mut m,
            &mut h,
            &[(5.0, 5.0), (10.0, 10.0), (20.0, 10.0), (30.0, 30.0)],
        );
        draw(&mut m, &mut h, &[(40.0, 5.0), (40.0, 40.0)]);
        let after_two = pixels(&m);
        update(&mut m, Msg::Undo, &mut h);
        assert_ne!(pixels(&m), after_two);
        assert_ne!(pixels(&m), clean);
        update(&mut m, Msg::Undo, &mut h);
        assert_eq!(pixels(&m), clean);
        assert!(!m.doc.can_undo());
    }

    #[test]
    fn click_without_movement_paints_a_dab() {
        let (mut m, mut h) = (model(), FakeHost::default());
        let clean = pixels(&m);
        let fx = update(&mut m, Msg::StrokeBegin((20.0, 20.0)), &mut h);
        update(&mut m, Msg::StrokeEnd, &mut h);
        assert_ne!(pixels(&m), clean);
        assert!(fx.contains(&Effect::Redraw));
        assert!(
            fx.iter()
                .any(|e| matches!(e, Effect::SetTitle(t) if t.contains('*')))
        );
        update(&mut m, Msg::Undo, &mut h);
        assert_eq!(pixels(&m), clean);
    }

    #[test]
    fn stroke_to_without_begin_is_ignored() {
        let (mut m, mut h) = (model(), FakeHost::default());
        let clean = pixels(&m);
        let fx = update(&mut m, Msg::StrokeTo((10.0, 10.0)), &mut h);
        assert!(fx.is_empty());
        assert_eq!(pixels(&m), clean);
        assert!(!m.doc.can_undo());
        // Also after the stroke ended.
        draw(&mut m, &mut h, &[(5.0, 5.0)]);
        let done = pixels(&m);
        update(&mut m, Msg::StrokeTo((50.0, 40.0)), &mut h);
        assert_eq!(pixels(&m), done);
    }

    #[test]
    fn non_finite_and_far_points_are_safe() {
        let (mut m, mut h) = (model(), FakeHost::default());
        update(&mut m, Msg::StrokeBegin((f32::NAN, 1.0)), &mut h);
        assert!(!m.stroke_active());
        update(&mut m, Msg::StrokeBegin((5.0, 5.0)), &mut h);
        update(&mut m, Msg::StrokeTo((f32::INFINITY, 0.0)), &mut h);
        update(&mut m, Msg::StrokeTo((1.0e30, -1.0e30)), &mut h);
        update(&mut m, Msg::StrokeEnd, &mut h);
        update(&mut m, Msg::StrokeBegin((-5000.0, -5000.0)), &mut h);
        assert!(!m.stroke_active());
        assert!(!m.doc.can_redo());
    }

    #[test]
    fn undo_during_stroke_finishes_it_safely() {
        let (mut m, mut h) = (model(), FakeHost::default());
        let clean = pixels(&m);
        update(&mut m, Msg::StrokeBegin((10.0, 10.0)), &mut h);
        update(&mut m, Msg::StrokeTo((30.0, 30.0)), &mut h);
        update(&mut m, Msg::Undo, &mut h);
        assert!(!m.stroke_active());
        assert_eq!(pixels(&m), clean);
        // A stray move afterwards must not paint.
        update(&mut m, Msg::StrokeTo((40.0, 40.0)), &mut h);
        assert_eq!(pixels(&m), clean);
    }

    #[test]
    fn open_save_close_during_stroke_end_it() {
        for msg in [
            Msg::Save,
            Msg::SaveAs,
            Msg::OpenPath(PathBuf::from("a.png")),
            Msg::Open,
            Msg::CloseRequested,
            Msg::Redo,
        ] {
            let (mut m, mut h) = (model(), FakeHost::default());
            h.discard_answers.push_back(true);
            h.save_answers.push_back(None);
            h.open_answers.push_back(None);
            update(&mut m, Msg::StrokeBegin((10.0, 10.0)), &mut h);
            update(&mut m, msg.clone(), &mut h);
            assert!(!m.stroke_active(), "{msg:?}");
        }
    }

    #[test]
    fn modified_save_clean_round_trip() {
        let (mut m, mut h) = (model(), FakeHost::default());
        open_file(&mut m, &mut h, "dir/pic.png");
        assert_eq!(m.window_title(), "pic.png - Pixel Studio");
        let fx = update(&mut m, Msg::StrokeBegin((5.0, 5.0)), &mut h);
        assert!(fx.contains(&Effect::SetTitle("pic.png * - Pixel Studio".into())));
        let fx = update(&mut m, Msg::Save, &mut h);
        assert_eq!(h.calls.iter().filter(|c| *c == "pick_save").count(), 0);
        assert_eq!(h.saved.len(), 1);
        assert_eq!(h.saved[0].0, PathBuf::from("dir/pic.png"));
        assert_eq!(h.saved[0].1, pixels(&m));
        assert!(!m.doc.is_modified());
        assert!(fx.contains(&Effect::SetTitle("pic.png - Pixel Studio".into())));
        assert!(fx.contains(&Effect::Redraw));
        assert!(m.status.contains("pic.png"));
        // Undo makes it modified again relative to the saved state.
        update(&mut m, Msg::Undo, &mut h);
        assert!(m.doc.is_modified());
    }

    #[test]
    fn save_without_path_asks_for_target_and_resolves_extension() {
        let (mut m, mut h) = (model(), FakeHost::default());
        draw(&mut m, &mut h, &[(5.0, 5.0)]);
        h.save_answers.push_back(Some(PathBuf::from("out/new")));
        update(&mut m, Msg::Save, &mut h);
        assert_eq!(h.calls.last().map(String::as_str), Some("save"));
        assert!(h.suggestions[0].ends_with(".png"));
        assert_eq!(h.saved[0].0, PathBuf::from("out/new.png"));
        assert_eq!(m.path.as_deref(), Some(Path::new("out/new.png")));
        assert_eq!(m.doc.path.as_deref(), Some(Path::new("out/new.png")));
        assert!(!m.doc.is_modified());
        assert_eq!(m.window_title(), "new.png - Pixel Studio");
    }

    #[test]
    fn save_as_always_asks_and_cancel_changes_nothing() {
        let (mut m, mut h) = (model(), FakeHost::default());
        open_file(&mut m, &mut h, "a.jpg");
        draw(&mut m, &mut h, &[(5.0, 5.0)]);
        let status = m.status.clone();
        let fx = update(&mut m, Msg::SaveAs, &mut h);
        assert!(fx.is_empty());
        assert!(h.saved.is_empty());
        assert!(m.doc.is_modified());
        assert_eq!(m.status, status);
        assert_eq!(m.path.as_deref(), Some(Path::new("a.jpg")));
        assert_eq!(h.suggestions[0], "a.jpg");
        h.save_answers.push_back(Some(PathBuf::from("b.webp")));
        update(&mut m, Msg::SaveAs, &mut h);
        assert_eq!(m.path.as_deref(), Some(Path::new("b.webp")));
        assert!(!m.doc.is_modified());
    }

    #[test]
    fn unwritable_current_path_falls_back_to_save_as() {
        let (mut m, mut h) = (model(), FakeHost::default());
        m.path = Some(PathBuf::from("project.pixel-project"));
        h.save_answers.push_back(None);
        update(&mut m, Msg::Save, &mut h);
        assert!(h.calls.contains(&"pick_save".to_owned()));
        assert!(h.saved.is_empty());
    }

    #[test]
    fn save_failure_keeps_document_modified() {
        let (mut m, mut h) = (model(), FakeHost::default());
        open_file(&mut m, &mut h, "a.png");
        draw(&mut m, &mut h, &[(5.0, 5.0)]);
        h.save_fails = true;
        let fx = update(&mut m, Msg::Save, &mut h);
        assert!(m.doc.is_modified());
        assert!(m.status.contains("disk full"));
        assert!(m.status.starts_with("Save failed"));
        assert!(fx.contains(&Effect::Redraw));
        assert!(!fx.iter().any(|e| matches!(e, Effect::SetTitle(_))));
        assert_eq!(m.path.as_deref(), Some(Path::new("a.png")));
        // A failed Save As must not retarget the document either.
        h.save_answers.push_back(Some(PathBuf::from("z.png")));
        update(&mut m, Msg::SaveAs, &mut h);
        assert_eq!(m.path.as_deref(), Some(Path::new("a.png")));
        assert!(m.doc.is_modified());
    }

    #[test]
    fn layered_save_is_a_flattened_export_and_stays_modified() {
        let (mut m, mut h) = (model(), FakeHost::default());
        open_file(&mut m, &mut h, "a.png");
        m.doc.add_text(5.0, 5.0, "hi".into());
        assert!(!m.doc.layers.is_empty());
        assert!(m.doc.is_modified());
        update(&mut m, Msg::Save, &mut h);
        assert_eq!(h.saved.len(), 1);
        assert!(m.doc.is_modified());
        assert!(m.status.contains("flattened"));
    }

    #[test]
    fn open_veto_leaves_everything_unchanged() {
        let (mut m, mut h) = (model(), FakeHost::default());
        draw(&mut m, &mut h, &[(5.0, 5.0)]);
        let img = pixels(&m);
        let (path, status) = (m.path.clone(), m.status.clone());
        h.discard_answers.push_back(false);
        let fx = update(&mut m, Msg::OpenPath(PathBuf::from("x.png")), &mut h);
        assert!(fx.is_empty());
        assert!(!h.calls.contains(&"load".to_owned()));
        assert_eq!(
            (pixels(&m), m.path.clone(), m.status.clone()),
            (img.clone(), path, status)
        );
        // Same through the Open dialog.
        h.open_answers.push_back(Some(PathBuf::from("x.png")));
        h.discard_answers.push_back(false);
        update(&mut m, Msg::Open, &mut h);
        assert_eq!(pixels(&m), img);
        assert!(m.doc.is_modified());
    }

    #[test]
    fn open_dialog_cancel_does_nothing_and_skips_prompt() {
        let (mut m, mut h) = (model(), FakeHost::default());
        draw(&mut m, &mut h, &[(5.0, 5.0)]);
        h.calls.clear();
        let fx = update(&mut m, Msg::Open, &mut h);
        assert!(fx.is_empty());
        assert_eq!(h.calls, vec!["pick_open".to_owned()]);
    }

    #[test]
    fn open_replaces_document_fits_view_and_sets_status() {
        let (mut m, mut h) = (model(), FakeHost::default());
        h.load_size = (100, 50);
        draw(&mut m, &mut h, &[(5.0, 5.0)]);
        h.discard_answers.push_back(true);
        h.open_answers.push_back(Some(PathBuf::from("d/p.png")));
        let fx = update(&mut m, Msg::Open, &mut h);
        assert_eq!((m.doc.width(), m.doc.height()), (100, 50));
        assert!(!m.doc.is_modified());
        assert!(!m.doc.can_undo());
        assert_eq!(m.view, ViewTransform::fit((100, 50), (640.0, 480.0)));
        assert!(m.status.contains("p.png") && m.status.contains("100"));
        assert!(fx.contains(&Effect::SetTitle("p.png - Pixel Studio".into())));
        assert!(fx.contains(&Effect::Redraw));
    }

    #[test]
    fn open_unmodified_does_not_prompt() {
        let (mut m, mut h) = (model(), FakeHost::default());
        update(&mut m, Msg::OpenPath(PathBuf::from("a.png")), &mut h);
        assert!(!h.calls.contains(&"confirm".to_owned()));
        assert_eq!(m.path.as_deref(), Some(Path::new("a.png")));
    }

    #[test]
    fn load_failure_keeps_document_and_reports_status() {
        let (mut m, mut h) = (model(), FakeHost::default());
        draw(&mut m, &mut h, &[(5.0, 5.0)]);
        let img = pixels(&m);
        h.load_fails = true;
        h.discard_answers.push_back(true);
        let fx = update(&mut m, Msg::OpenPath(PathBuf::from("bad.png")), &mut h);
        assert_eq!(pixels(&m), img);
        assert!(m.doc.is_modified());
        assert!(m.path.is_none());
        assert!(m.status.starts_with("Cannot open") && m.status.contains("boom"));
        assert_eq!(fx, vec![Effect::Redraw]);
    }

    #[test]
    fn close_rules() {
        let (mut m, mut h) = (model(), FakeHost::default());
        assert_eq!(
            update(&mut m, Msg::CloseRequested, &mut h),
            vec![Effect::CloseWindow]
        );
        assert!(h.calls.is_empty());
        draw(&mut m, &mut h, &[(5.0, 5.0)]);
        h.discard_answers.push_back(false);
        let fx = update(&mut m, Msg::CloseRequested, &mut h);
        assert!(!fx.contains(&Effect::CloseWindow));
        h.discard_answers.push_back(true);
        let fx = update(&mut m, Msg::CloseRequested, &mut h);
        assert!(fx.contains(&Effect::CloseWindow));
    }

    #[test]
    fn view_messages_and_fit() {
        let (mut m, mut h) = (model(), FakeHost::default());
        update(&mut m, Msg::FitView, &mut h);
        assert_eq!(m.view, ViewTransform::fit((64, 48), (640.0, 480.0)));
        let anchor = (100.0, 80.0);
        let doc_pt = m.view.to_doc(anchor);
        let fx = update(
            &mut m,
            Msg::ZoomAbout {
                anchor,
                factor: 2.0,
            },
            &mut h,
        );
        assert_eq!(fx, vec![Effect::Redraw]);
        let after = m.view.to_doc(anchor);
        assert!((after.0 - doc_pt.0).abs() < 1e-3 && (after.1 - doc_pt.1).abs() < 1e-3);
        let pan = m.view.pan;
        update(&mut m, Msg::PanBy(7.0, -3.0), &mut h);
        assert_eq!(m.view.pan, (pan.0 + 7.0, pan.1 - 3.0));
        let v = m.view;
        for msg in [
            Msg::PanBy(f32::NAN, 0.0),
            Msg::ZoomAbout {
                anchor: (f32::NAN, 0.0),
                factor: 2.0,
            },
        ] {
            assert!(update(&mut m, msg, &mut h).is_empty());
            assert_eq!(m.view, v);
        }
    }

    #[test]
    fn fit_with_empty_viewport_is_finite() {
        let (mut m, mut h) = (model(), FakeHost::default());
        m.viewport = (0.0, 0.0);
        update(&mut m, Msg::FitView, &mut h);
        assert!(m.view.zoom.is_finite() && m.view.pan.0.is_finite());
    }

    #[test]
    fn toggle_lang_flips_title_status_and_strings() {
        let (mut m, mut h) = (model(), FakeHost::default());
        assert_eq!(m.window_title(), "Untitled - Pixel Studio");
        let fx = update(&mut m, Msg::ToggleLang, &mut h);
        assert!(m.zh);
        assert_eq!(fx[0], Effect::SetTitle("未命名 - Pixel Studio".into()));
        assert!(fx.contains(&Effect::Redraw));
        assert_eq!(m.status, tr(true, StrKey::LanguageNow));
        update(&mut m, Msg::ToggleLang, &mut h);
        assert!(!m.zh);
    }

    #[test]
    fn undo_redo_with_empty_history_is_a_no_op() {
        let (mut m, mut h) = (model(), FakeHost::default());
        assert!(update(&mut m, Msg::Undo, &mut h).is_empty());
        assert!(update(&mut m, Msg::Redo, &mut h).is_empty());
    }

    #[test]
    fn zh_status_is_localized() {
        let (mut m, mut h) = (model(), FakeHost::default());
        m.zh = true;
        h.load_fails = true;
        update(&mut m, Msg::OpenPath(PathBuf::from("x.png")), &mut h);
        assert!(m.status.starts_with("無法開啟"));
    }

    /// Small deterministic xorshift so the fuzz run is reproducible without a dependency.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
        fn coord(&mut self) -> f32 {
            match self.below(12) {
                0 => f32::NAN,
                1 => f32::INFINITY,
                2 => -1.0e12,
                3 => 1.0e12,
                _ => self.below(160) as f32 - 40.0,
            }
        }
    }

    #[test]
    fn message_order_fuzz_never_panics_and_keeps_invariants() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let mut m = model();
        let mut h = FakeHost::default();
        let mut shown_title = m.window_title();
        let mut closes = 0;
        for i in 0..4000 {
            // Re-script the host answers every step.
            h.open_answers.push_back(match rng.below(3) {
                0 => None,
                _ => Some(PathBuf::from(format!("f{}.png", rng.below(4)))),
            });
            h.save_answers.push_back(match rng.below(3) {
                0 => None,
                1 => Some(PathBuf::from("s")),
                _ => Some(PathBuf::from("s.jpg")),
            });
            h.discard_answers.push_back(rng.below(2) == 0);
            h.load_fails = rng.below(5) == 0;
            h.save_fails = rng.below(5) == 0;
            h.load_size = (1 + rng.below(80) as u32, 1 + rng.below(80) as u32);
            h.saved.clear();
            if h.calls.len() > 64 {
                h.calls.clear();
                h.suggestions.clear();
            }
            let msg = match rng.below(16) {
                0 => Msg::Open,
                1 => Msg::OpenPath(PathBuf::from(format!("g{}.png", rng.below(3)))),
                2 => Msg::Save,
                3 => Msg::SaveAs,
                4 | 5 => Msg::Undo,
                6 => Msg::Redo,
                7 => Msg::ZoomAbout {
                    anchor: (rng.coord(), rng.coord()),
                    factor: [0.5, 2.0, 0.0, -1.0, f32::NAN, 1e30][rng.below(6) as usize],
                },
                8 => Msg::PanBy(rng.coord(), rng.coord()),
                9 => Msg::FitView,
                10 | 11 => Msg::StrokeBegin((rng.coord(), rng.coord())),
                12 | 13 => Msg::StrokeTo((rng.coord(), rng.coord())),
                14 => Msg::StrokeEnd,
                _ => match rng.below(3) {
                    0 => Msg::ToggleLang,
                    1 => Msg::CloseRequested,
                    _ => Msg::StrokeEnd,
                },
            };
            let was_modified = m.doc.is_modified();
            let fx = update(&mut m, msg.clone(), &mut h);

            // Effects keep the shown title in sync with the model.
            for e in &fx {
                match e {
                    Effect::SetTitle(t) => shown_title = t.clone(),
                    Effect::CloseWindow => closes += 1,
                    Effect::Redraw => {}
                }
            }
            assert_eq!(shown_title, m.window_title(), "step {i} {msg:?}");
            // View always usable.
            assert!(m.view.zoom.is_finite() && (ZOOM_MIN..=ZOOM_MAX).contains(&m.view.zoom));
            assert!(m.view.pan.0.is_finite() && m.view.pan.1.is_finite());
            // Document and path stay coherent.
            assert!(m.doc.width() > 0 && m.doc.height() > 0);
            if let Some(p) = m.last_point {
                assert!(p.0.is_finite() && p.1.is_finite());
            }
            // Only a successful save/open/undo/redo may clear the modified flag.
            if was_modified && !m.doc.is_modified() {
                assert!(
                    matches!(
                        msg,
                        Msg::Save
                            | Msg::SaveAs
                            | Msg::Undo
                            | Msg::Redo
                            | Msg::Open
                            | Msg::OpenPath(_)
                    ),
                    "step {i} {msg:?}"
                );
            }
            // A save never reports success on the status line while the host failed.
            if matches!(msg, Msg::Save | Msg::SaveAs) && h.save_fails {
                assert!(h.saved.is_empty());
            }
            // Vetoed or cancelled close never closes a modified document.
            if fx.contains(&Effect::CloseWindow) {
                assert!(h.calls.last().is_some_and(|c| c == "confirm") || !was_modified);
            }
        }
        assert!(closes > 0);
    }
}
