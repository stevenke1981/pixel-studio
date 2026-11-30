//! Pure state transition: applies one `Msg` to the `Model` and returns the effects.
//!
//! Stroke model: `StrokeBegin` takes the pre-stroke snapshot (`begin_gesture`) and
//! keeps it in `Model::stroke_before` until the stroke first changes the document;
//! at that moment it is committed as the single undo step and dropped. Later
//! `StrokeTo` segments never touch history and never clone a snapshot. A stroke that
//! never reaches the canvas leaves no undo step and no modified flag. "Finishing" a
//! stroke early (undo, open, save, close) only clears the stroke state.

use std::path::{Path, PathBuf};

use studio_core::SupportedFormat;
use studio_editor::doc::Tool;

use crate::contracts::{Effect, Msg, ViewTransform, ZOOM_MAX, ZOOM_MIN};
use crate::host::Host;
use crate::model::Model;
use crate::strings::{StrKey, tr};

/// Stroke segments are clipped to the canvas grown by this margin so a hostile
/// coordinate cannot make the rasteriser walk billions of pixels.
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
            end_stroke(m);
            if let Some(path) = host.pick_open(m.zh) {
                redraw |= open_path(m, host, path);
            }
        }
        Msg::OpenPath(path) => {
            end_stroke(m);
            redraw |= open_path(m, host, path);
        }
        Msg::Save => {
            end_stroke(m);
            redraw |= save(m, host, false);
        }
        Msg::SaveAs => {
            end_stroke(m);
            redraw |= save(m, host, true);
        }
        // With nothing to undo or redo the key does nothing, also not to a running stroke.
        Msg::Undo if m.doc.can_undo() => {
            end_stroke(m);
            redraw |= m.doc.undo();
        }
        Msg::Redo if m.doc.can_redo() => {
            end_stroke(m);
            redraw |= m.doc.redo();
        }
        Msg::Undo | Msg::Redo => {}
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
            end_stroke(m);
            redraw |= stroke_begin(m, p);
        }
        Msg::StrokeTo(p) => redraw |= stroke_to(m, p),
        Msg::StrokeEnd => {
            end_stroke(m);
        }
        Msg::CloseRequested => {
            end_stroke(m);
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
            m.save_confirmed = false;
            end_stroke(m);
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
    // Silent overwrite only after the target was confirmed for this document.
    let known = m.path.clone().filter(|p| writable(p) && m.save_confirmed);
    let mut via_dialog = false;
    let target = match known {
        Some(p) if !force_dialog => p,
        _ => {
            via_dialog = true;
            let fmt = m
                .path
                .as_deref()
                .and_then(SupportedFormat::from_path)
                .unwrap_or(SupportedFormat::Png);
            let suggested = studio_core::naming::suggested_output_name(m.path.as_deref(), fmt);
            let Some(raw) = host.pick_save(m.zh, &suggested) else {
                return false;
            };
            let target = studio_core::resolve_save_target(&raw, fmt).0;
            // The dialog asked about `raw`; an appended extension names another file.
            if target != raw && host.exists(&target) && !host.confirm_overwrite(m.zh, &target) {
                return false;
            }
            target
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
            if via_dialog {
                m.save_confirmed = true;
            }
            true
        }
        Err(e) => {
            m.status = format!("{} {e:#}", tr(m.zh, StrKey::SaveFailed));
            false
        }
    }
}

fn end_stroke(m: &mut Model) {
    m.last_point = None;
    m.stroke_before = None;
}

/// A clip-box edge: axis index and its exact coordinate.
type Edge = (usize, f64);

/// Clips the segment `a`-`b` to the canvas plus `STROKE_MARGIN` along its own line
/// (Liang-Barsky), so the direction is preserved and work stays bounded for any
/// finite coordinates. `None` when no part of it can touch the canvas.
fn clip_segment(
    a: (f32, f32),
    b: (f32, f32),
    size: (u32, u32),
) -> Option<((f32, f32), (f32, f32))> {
    let m = f64::from(STROKE_MARGIN);
    let (lo, hi) = ((-m, -m), (f64::from(size.0) + m, f64::from(size.1) + m));
    let (ax, ay) = (f64::from(a.0), f64::from(a.1));
    let (dx, dy) = (f64::from(b.0) - ax, f64::from(b.1) - ay);
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    // Clip edge that set each end (axis, exact boundary value), so huge coordinates
    // cannot leave the endpoint off its boundary through rounding.
    let (mut e0, mut e1) = (None::<Edge>, None::<Edge>);
    for (k, (p, q)) in [
        (-dx, ax - lo.0),
        (dx, hi.0 - ax),
        (-dy, ay - lo.1),
        (dy, hi.1 - ay),
    ]
    .into_iter()
    .enumerate()
    {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            let edge = (k / 2, [lo.0, hi.0, lo.1, hi.1][k]);
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                if r > t0 {
                    t0 = r;
                    e0 = Some(edge);
                }
            } else {
                if r < t0 {
                    return None;
                }
                if r < t1 {
                    t1 = r;
                    e1 = Some(edge);
                }
            }
        }
    }
    let at = |t: f64, edge: Option<Edge>| {
        let mut c = [
            (ax + t * dx).clamp(lo.0, hi.0),
            (ay + t * dy).clamp(lo.1, hi.1),
        ];
        if let Some((axis, v)) = edge {
            c[axis] = v;
        }
        (c[0] as f32, c[1] as f32)
    };
    Some((at(t0, e0), at(t1, e1)))
}

/// Paints one segment and, on the first visible change, commits the held snapshot.
fn paint_segment(m: &mut Model, from: (f32, f32), to: (f32, f32)) -> bool {
    let Some((a, b)) = clip_segment(from, to, (m.doc.width(), m.doc.height())) else {
        return false;
    };
    let revision = m.doc.revision();
    m.doc.stroke(Tool::Brush, a, b, false, &m.settings);
    if m.doc.revision() == revision {
        return false;
    }
    if let Some(before) = m.stroke_before.take() {
        m.doc.commit_gesture(before);
    }
    true
}

fn stroke_begin(m: &mut Model, p: (f32, f32)) -> bool {
    if !finite2(p) {
        return false;
    }
    m.stroke_before = Some(m.doc.begin_gesture());
    m.last_point = Some(p);
    paint_segment(m, p, p)
}

fn stroke_to(m: &mut Model, p: (f32, f32)) -> bool {
    let Some(from) = m.last_point else {
        return false;
    };
    if !finite2(p) {
        return false;
    }
    m.last_point = Some(p);
    paint_segment(m, from, p)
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
        overwrite_answers: VecDeque<bool>,
        existing: Vec<PathBuf>,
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
        fn confirm_overwrite(&mut self, _zh: bool, p: &Path) -> bool {
            self.calls.push(format!("overwrite {}", p.display()));
            self.overwrite_answers.pop_front().unwrap_or(false)
        }
        fn exists(&mut self, p: &Path) -> bool {
            self.existing.iter().any(|e| e == p)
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
        update(&mut m, Msg::StrokeTo((-3.0e38, 3.0e38)), &mut h);
        update(&mut m, Msg::StrokeEnd, &mut h);
        assert!(!m.stroke_active() && m.stroke_before.is_none());
    }

    #[test]
    fn drag_in_from_outside_paints_as_one_undo_step() {
        let (mut m, mut h) = (model(), FakeHost::default());
        let clean = pixels(&m);
        let fx = update(&mut m, Msg::StrokeBegin((-200.0, 20.0)), &mut h);
        assert!(m.stroke_active());
        assert!(fx.is_empty(), "nothing visible yet");
        assert!(!m.doc.is_modified() && !m.doc.can_undo());
        update(&mut m, Msg::StrokeTo((-100.0, 20.0)), &mut h);
        assert!(!m.doc.is_modified());
        let fx = update(&mut m, Msg::StrokeTo((30.0, 20.0)), &mut h);
        update(&mut m, Msg::StrokeTo((40.0, 30.0)), &mut h);
        update(&mut m, Msg::StrokeEnd, &mut h);
        assert!(fx.contains(&Effect::Redraw));
        assert!(
            fx.iter()
                .any(|e| matches!(e, Effect::SetTitle(t) if t.contains('*')))
        );
        assert_ne!(pixels(&m), clean);
        assert!(m.stroke_before.is_none());
        update(&mut m, Msg::Undo, &mut h);
        assert_eq!(pixels(&m), clean);
        assert!(!m.doc.is_modified() && !m.doc.can_undo());
    }

    #[test]
    fn stroke_fully_outside_leaves_document_clean() {
        let (mut m, mut h) = (model(), FakeHost::default());
        let clean = pixels(&m);
        draw(
            &mut m,
            &mut h,
            &[(-500.0, -500.0), (-300.0, -400.0), (-10000.0, 9000.0)],
        );
        draw(&mut m, &mut h, &[(5000.0, 5000.0), (6000.0, 10.0)]);
        assert_eq!(pixels(&m), clean);
        assert!(!m.doc.is_modified() && !m.doc.can_undo());
    }

    #[test]
    fn far_segment_keeps_its_direction() {
        let (mut m, mut h) = (model(), FakeHost::default());
        // Slope 1/2 line through (32, 24); per-axis clamping would bend it.
        update(&mut m, Msg::StrokeBegin((-4000.0, -1992.0)), &mut h);
        update(&mut m, Msg::StrokeTo((4064.0, 2040.0)), &mut h);
        update(&mut m, Msg::StrokeEnd, &mut h);
        let img = pixels(&m);
        let clean = Doc::new(64, 48).image;
        assert_ne!(*img.get_pixel(10, 13), *clean.get_pixel(10, 13));
        assert_ne!(*img.get_pixel(52, 34), *clean.get_pixel(52, 34));
        assert_eq!(*img.get_pixel(10, 1), *clean.get_pixel(10, 1));
        assert_eq!(*img.get_pixel(10, 40), *clean.get_pixel(10, 40));
    }

    #[test]
    fn clip_segment_cases() {
        let size = (64, 48);
        assert!(clip_segment((-5000.0, 0.0), (-4000.0, 10.0), size).is_none());
        assert!(clip_segment((0.0, 0.0), (5.0, 5.0), size).is_some());
        let (a, b) = clip_segment((-1.0e30, 0.0), (1.0e30, 0.0), size).unwrap();
        assert!(a.0 <= -1000.0 && b.0 >= 1000.0 && a.1 == 0.0 && b.1 == 0.0);
        assert!(clip_segment((3.0, 3.0), (3.0, 3.0), size).is_some());
        assert!(clip_segment((-3.0e38, 3.0e38), (3.0e38, -3.0e38), size).is_some());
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
    fn undo_and_redo_without_history_leave_the_stroke_alone() {
        // Redo after the first dab: painting cleared the redo history.
        let (mut m, mut h) = (model(), FakeHost::default());
        update(&mut m, Msg::StrokeBegin((10.0, 10.0)), &mut h);
        assert!(update(&mut m, Msg::Redo, &mut h).is_empty());
        assert!(m.stroke_active());
        let before = pixels(&m);
        update(&mut m, Msg::StrokeTo((40.0, 40.0)), &mut h);
        assert_ne!(pixels(&m), before, "the rest of the drag still paints");
        update(&mut m, Msg::StrokeEnd, &mut h);
        update(&mut m, Msg::Undo, &mut h);
        assert!(!m.doc.can_undo(), "still one undo step");

        // Undo while a stroke from outside has not reached the canvas yet.
        let (mut m, mut h) = (model(), FakeHost::default());
        update(&mut m, Msg::StrokeBegin((-500.0, 10.0)), &mut h);
        assert!(update(&mut m, Msg::Undo, &mut h).is_empty());
        update(&mut m, Msg::StrokeTo((40.0, 10.0)), &mut h);
        assert!(m.doc.can_undo());
    }

    #[test]
    fn redo_before_the_first_paint_ends_the_stroke() {
        let (mut m, mut h) = (model(), FakeHost::default());
        draw(&mut m, &mut h, &[(5.0, 5.0), (30.0, 20.0)]);
        let painted = pixels(&m);
        update(&mut m, Msg::Undo, &mut h);
        update(&mut m, Msg::StrokeBegin((-500.0, 10.0)), &mut h);
        update(&mut m, Msg::Redo, &mut h);
        assert!(!m.stroke_active());
        assert_eq!(pixels(&m), painted);
    }

    #[test]
    fn an_appended_extension_never_replaces_a_file_without_asking() {
        for (typed, target) in [("photo", "photo.png"), ("report.v2", "report.v2.png")] {
            let (mut m, mut h) = (model(), FakeHost::default());
            h.existing.push(PathBuf::from(target));
            draw(&mut m, &mut h, &[(5.0, 5.0)]);
            let asked = format!("overwrite {target}");

            // Refused: nothing is written and the target stays unconfirmed.
            h.save_answers.push_back(Some(PathBuf::from(typed)));
            assert!(update(&mut m, Msg::Save, &mut h).is_empty());
            assert_eq!(h.calls, ["pick_save", asked.as_str()]);
            assert!(h.saved.is_empty());
            assert!(m.doc.is_modified() && !m.save_confirmed);
            assert_eq!(m.path, None);

            // Accepted: written, and later saves are silent.
            h.calls.clear();
            h.save_answers.push_back(Some(PathBuf::from(typed)));
            h.overwrite_answers.push_back(true);
            update(&mut m, Msg::Save, &mut h);
            update(&mut m, Msg::Save, &mut h);
            assert_eq!(h.calls, ["pick_save", asked.as_str(), "save", "save"]);
            assert_eq!(h.saved[0].0, PathBuf::from(target));
        }
    }

    #[test]
    fn a_path_the_dialog_already_asked_about_is_not_asked_again() {
        let (mut m, mut h) = (model(), FakeHost::default());
        h.existing.push(PathBuf::from("photo.png"));
        for name in ["photo.png", "new"] {
            h.save_answers.push_back(Some(PathBuf::from(name)));
            update(&mut m, Msg::SaveAs, &mut h);
        }
        assert_eq!(h.calls, ["pick_save", "save", "pick_save", "save"]);
        assert_eq!(h.saved[1].0, PathBuf::from("new.png"));
    }

    #[test]
    fn open_save_close_during_stroke_end_it() {
        for msg in [
            Msg::Save,
            Msg::SaveAs,
            Msg::OpenPath(PathBuf::from("a.png")),
            Msg::Open,
            Msg::CloseRequested,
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
        // First save of an opened file goes through the dialog; the second is silent.
        h.save_answers.push_back(Some(PathBuf::from("dir/pic.png")));
        update(&mut m, Msg::Save, &mut h);
        assert_eq!(h.calls.iter().filter(|c| *c == "pick_save").count(), 1);
        draw(&mut m, &mut h, &[(9.0, 9.0)]);
        let fx = update(&mut m, Msg::Save, &mut h);
        assert_eq!(h.calls.iter().filter(|c| *c == "pick_save").count(), 1);
        assert_eq!(h.saved.len(), 2);
        assert_eq!(h.saved[1].0, PathBuf::from("dir/pic.png"));
        assert_eq!(h.saved[1].1, pixels(&m));
        assert!(!m.doc.is_modified());
        assert!(fx.contains(&Effect::SetTitle("pic.png - Pixel Studio".into())));
        assert!(fx.contains(&Effect::Redraw));
        assert!(m.status.contains("pic.png"));
        // Undo makes it modified again relative to the saved state.
        update(&mut m, Msg::Undo, &mut h);
        assert!(m.doc.is_modified());
    }

    #[test]
    fn save_after_open_asks_and_cancel_never_writes() {
        let (mut m, mut h) = (model(), FakeHost::default());
        open_file(&mut m, &mut h, "a.png");
        draw(&mut m, &mut h, &[(5.0, 5.0)]);
        h.save_answers.push_back(None);
        let fx = update(&mut m, Msg::Save, &mut h);
        assert!(fx.is_empty());
        assert!(h.calls.contains(&"pick_save".to_owned()));
        assert!(!h.calls.contains(&"save".to_owned()));
        assert!(!m.save_confirmed && m.doc.is_modified());
    }

    #[test]
    fn save_confirmation_lifecycle() {
        let (mut m, mut h) = (model(), FakeHost::default());
        assert!(!m.save_confirmed);
        open_file(&mut m, &mut h, "a.png");
        assert!(!m.save_confirmed);
        // Failed dialog save does not confirm.
        h.save_fails = true;
        h.save_answers.push_back(Some(PathBuf::from("a.png")));
        update(&mut m, Msg::Save, &mut h);
        assert!(!m.save_confirmed);
        h.save_fails = false;
        h.save_answers.push_back(Some(PathBuf::from("a.png")));
        update(&mut m, Msg::Save, &mut h);
        assert!(m.save_confirmed);
        // A later failed silent save keeps the flag; the document stays modified.
        draw(&mut m, &mut h, &[(5.0, 5.0)]);
        h.save_fails = true;
        update(&mut m, Msg::Save, &mut h);
        assert!(m.save_confirmed && m.doc.is_modified());
        h.save_fails = false;
        // Failed open and discard veto leave it alone.
        h.load_fails = true;
        h.discard_answers.push_back(true);
        update(&mut m, Msg::OpenPath(PathBuf::from("b.png")), &mut h);
        assert!(m.save_confirmed);
        h.load_fails = false;
        h.discard_answers.clear();
        h.discard_answers.push_back(false);
        update(&mut m, Msg::OpenPath(PathBuf::from("b.png")), &mut h);
        assert!(m.save_confirmed);
        // Successful open clears it.
        h.discard_answers.push_back(true);
        update(&mut m, Msg::OpenPath(PathBuf::from("b.png")), &mut h);
        assert!(!m.save_confirmed);
        // Save As through the dialog confirms.
        h.save_answers.push_back(Some(PathBuf::from("c.png")));
        update(&mut m, Msg::SaveAs, &mut h);
        assert!(m.save_confirmed);
    }

    #[test]
    fn opened_file_bytes_survive_cancelled_save() {
        struct Spy {
            inner: crate::host::NativeHost,
            saves: usize,
        }
        impl Host for Spy {
            fn pick_open(&mut self, _: bool) -> Option<PathBuf> {
                None
            }
            fn pick_save(&mut self, _: bool, _: &str) -> Option<PathBuf> {
                None
            }
            fn confirm_discard(&mut self, _: bool) -> bool {
                true
            }
            fn confirm_overwrite(&mut self, _: bool, _: &Path) -> bool {
                false
            }
            fn exists(&mut self, p: &Path) -> bool {
                self.inner.exists(p)
            }
            fn load(&mut self, p: &Path) -> Result<DynamicImage> {
                self.inner.load(p)
            }
            fn save(&mut self, img: &DynamicImage, p: &Path) -> Result<()> {
                self.saves += 1;
                self.inner.save(img, p)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("orig.png");
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(32, 32, Rgba([9, 8, 7, 255])))
            .save(&p)
            .unwrap();
        let bytes = std::fs::read(&p).unwrap();
        let mut h = Spy {
            inner: crate::host::NativeHost,
            saves: 0,
        };
        let mut m = model();
        update(&mut m, Msg::OpenPath(p.clone()), &mut h);
        assert_eq!(m.path.as_deref(), Some(p.as_path()));
        update(&mut m, Msg::StrokeBegin((5.0, 5.0)), &mut h);
        update(&mut m, Msg::StrokeEnd, &mut h);
        update(&mut m, Msg::Save, &mut h);
        assert_eq!(h.saves, 0);
        assert_eq!(std::fs::read(&p).unwrap(), bytes);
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
        h.save_answers.push_back(Some(PathBuf::from("a.png")));
        let fx = update(&mut m, Msg::Save, &mut h);
        assert!(!m.save_confirmed);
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
        h.save_answers.push_back(Some(PathBuf::from("a.png")));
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
            h.suggestions.clear();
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
            let confirmed_before = m.save_confirmed;
            h.calls.clear();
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
            // Save-confirmation rules.
            if m.save_confirmed {
                assert!(m.path.as_deref().is_some_and(writable), "step {i}");
            }
            if !confirmed_before && h.calls.contains(&"save".to_owned()) {
                assert!(
                    h.calls.contains(&"pick_save".to_owned()),
                    "step {i} {msg:?}"
                );
            }
            if confirmed_before && !m.save_confirmed {
                assert!(
                    matches!(msg, Msg::Open | Msg::OpenPath(_)),
                    "step {i} {msg:?}"
                );
            }
            if !confirmed_before && m.save_confirmed {
                assert!(matches!(msg, Msg::Save | Msg::SaveAs), "step {i} {msg:?}");
            }
            // A pending snapshot only exists while a stroke is active.
            if m.stroke_before.is_some() {
                assert!(m.stroke_active(), "step {i}");
            }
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
