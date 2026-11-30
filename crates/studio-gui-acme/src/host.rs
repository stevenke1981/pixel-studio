//! Platform bridge for file dialogs, document I/O and the discard prompt.
//! `update` only talks to this trait so tests can substitute a fake host.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use image::DynamicImage;
use studio_core::{ConvertOptions, SupportedFormat};

use crate::strings::{StrKey, tr};

pub trait Host {
    fn pick_open(&mut self, zh: bool) -> Option<PathBuf>;
    /// The path exactly as chosen; the dialog asked about overwriting this path only.
    fn pick_save(&mut self, zh: bool, suggested: &str) -> Option<PathBuf>;
    fn confirm_discard(&mut self, zh: bool) -> bool;
    /// Asks whether `p`, which the save dialog did not ask about, may be replaced.
    fn confirm_overwrite(&mut self, zh: bool, p: &Path) -> bool;
    fn exists(&mut self, p: &Path) -> bool;
    fn load(&mut self, p: &Path) -> Result<DynamicImage>;
    fn save(&mut self, img: &DynamicImage, p: &Path) -> Result<()>;
}

/// File-dialog filters for the save dialog: the format implied by `suggested` first.
pub fn save_filters(zh: bool, suggested: &str) -> Vec<(String, &'static [&'static str])> {
    SupportedFormat::save_filter_entries(preferred_format(suggested), zh, false)
}

fn preferred_format(suggested: &str) -> SupportedFormat {
    SupportedFormat::from_path(suggested).unwrap_or(SupportedFormat::Png)
}

/// Makes the main window the dialog's owner where its handle is known, so it cannot be
/// clicked while the dialog is open.
fn owned_file_dialog() -> rfd::FileDialog {
    let dialog = rfd::FileDialog::new();
    #[cfg(windows)]
    if let Some(window) = crate::native_window::MainWindow::find() {
        return dialog.set_parent(&window);
    }
    dialog
}

/// A yes/no question owned by the main window; closing it means no.
fn ask(title: &str, body: String) -> bool {
    let dialog = rfd::MessageDialog::new()
        .set_title(title)
        .set_description(body)
        .set_buttons(rfd::MessageButtons::YesNo);
    #[cfg(windows)]
    let dialog = match crate::native_window::MainWindow::find() {
        Some(window) => dialog.set_parent(&window),
        None => dialog,
    };
    dialog.show() == rfd::MessageDialogResult::Yes
}

/// Encoding options used for every save: JPEG 92, lossless WebP, white matte for
/// formats without alpha. Metadata is never carried over (privacy default).
fn save_options(format: SupportedFormat) -> ConvertOptions {
    ConvertOptions {
        format,
        quality: if format == SupportedFormat::Webp {
            100
        } else {
            92
        },
        background: [255, 255, 255, 255],
    }
}

/// Host backed by native file dialogs (`rfd`) and studio-core's atomic encoders.
#[derive(Debug, Default)]
pub struct NativeHost;

impl Host for NativeHost {
    fn pick_open(&mut self, zh: bool) -> Option<PathBuf> {
        let mut dialog = owned_file_dialog().set_title(tr(zh, StrKey::Open));
        for (label, exts) in SupportedFormat::open_filter_entries(zh) {
            dialog = dialog.add_filter(label, exts);
        }
        dialog.pick_file()
    }

    fn pick_save(&mut self, zh: bool, suggested: &str) -> Option<PathBuf> {
        let mut dialog = owned_file_dialog()
            .set_title(tr(zh, StrKey::SaveAs))
            .set_file_name(suggested);
        for (label, exts) in save_filters(zh, suggested) {
            dialog = dialog.add_filter(label, exts);
        }
        dialog.save_file()
    }

    fn confirm_discard(&mut self, zh: bool) -> bool {
        ask(
            tr(zh, StrKey::UnsavedTitle),
            tr(zh, StrKey::UnsavedBody).to_owned(),
        )
    }

    fn confirm_overwrite(&mut self, zh: bool, p: &Path) -> bool {
        let body = format!("{}\n{}", tr(zh, StrKey::OverwriteBody), p.display());
        ask(tr(zh, StrKey::OverwriteTitle), body)
    }

    fn exists(&mut self, p: &Path) -> bool {
        // When it cannot be told, asking is the safe side.
        p.try_exists().unwrap_or(true)
    }

    fn load(&mut self, p: &Path) -> Result<DynamicImage> {
        studio_core::load_dynamic_image(p)
            .with_context(|| format!("failed to open {}", p.display()))
    }

    fn save(&mut self, img: &DynamicImage, p: &Path) -> Result<()> {
        let format = SupportedFormat::from_path(p)
            .with_context(|| format!("unsupported output format {}", p.display()))?;
        // `save_dynamic_image` flattens alpha for formats without it and stages the
        // encoded file next to the target, so a failure never touches an existing file.
        studio_core::save_dynamic_image(img, p, save_options(format))
            .with_context(|| format!("failed to save {}", p.display()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    fn sample() -> DynamicImage {
        let mut img = RgbaImage::new(16, 12);
        for (x, y, p) in img.enumerate_pixels_mut() {
            *p = Rgba([(x * 15) as u8, (y * 20) as u8, 90, 255]);
        }
        DynamicImage::ImageRgba8(img)
    }

    #[test]
    fn png_and_webp_round_trip_exactly() {
        let dir = tempfile::tempdir().unwrap();
        let mut host = NativeHost;
        let img = sample();
        for name in ["a.png", "a.webp", "a.bmp", "a.tiff"] {
            let p = dir.path().join(name);
            host.save(&img, &p).unwrap();
            let back = host.load(&p).unwrap().to_rgba8();
            assert_eq!(back, img.to_rgba8(), "{name}");
        }
    }

    #[test]
    fn jpeg_with_alpha_saves_flattened_on_white() {
        let dir = tempfile::tempdir().unwrap();
        let mut host = NativeHost;
        let mut img = RgbaImage::new(8, 8);
        for p in img.pixels_mut() {
            *p = Rgba([0, 0, 0, 0]);
        }
        let p = dir.path().join("t.jpg");
        host.save(&DynamicImage::ImageRgba8(img), &p).unwrap();
        let back = host.load(&p).unwrap().to_rgb8();
        assert_eq!(back.dimensions(), (8, 8));
        assert!(back.pixels().all(|p| p.0.iter().all(|c| *c >= 250)));
    }

    #[test]
    fn saved_files_carry_no_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let mut host = NativeHost;
        let p = dir.path().join("m.jpg");
        host.save(&sample(), &p).unwrap();
        let meta = studio_core::metadata::read_metadata(&p);
        assert!(meta.is_none_or(|m| m.exif.is_none() && m.icc_profile.is_none()));
    }

    #[test]
    fn failed_save_leaves_existing_file_and_directory_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let mut host = NativeHost;
        let p = dir.path().join("keep.png");
        std::fs::write(&p, b"precious").unwrap();
        // Unsupported extension.
        assert!(host.save(&sample(), &dir.path().join("x.xyz")).is_err());
        // Encoder failure after the staging file was created (empty image).
        assert!(host.save(&DynamicImage::new_rgba8(0, 0), &p).is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"precious");
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "no staging leftovers: {names:?}");
    }

    #[test]
    fn load_missing_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(NativeHost.load(&dir.path().join("nope.png")).is_err());
    }

    #[test]
    fn save_filters_prefer_suggested_format_and_localize() {
        let en = save_filters(false, "photo.jpg");
        assert!(en[0].0.contains("JPEG"));
        assert!(en[1].0.contains("All Supported"));
        let zh = save_filters(true, "photo.png");
        assert!(zh[0].0.contains("PNG"));
        assert!(zh[1].0.contains("所有支援"));
        assert!(zh.iter().any(|(_, e)| e.contains(&"webp")));
    }

    #[test]
    fn exists_sees_files_only_where_they_are() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.png");
        assert!(!NativeHost.exists(&p));
        std::fs::write(&p, b"x").unwrap();
        assert!(NativeHost.exists(&p));
    }
}
