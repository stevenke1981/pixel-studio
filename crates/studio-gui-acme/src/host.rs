//! Platform bridge for file dialogs, document I/O and the discard prompt.
//! `update` only talks to this trait so tests can substitute a fake host.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use image::{DynamicImage, ImageFormat};

use crate::strings::{StrKey, tr};

pub trait Host {
    fn pick_open(&mut self, zh: bool) -> Option<PathBuf>;
    fn pick_save(&mut self, zh: bool, suggested: &str) -> Option<PathBuf>;
    fn confirm_discard(&mut self, zh: bool) -> bool;
    fn load(&mut self, p: &Path) -> Result<DynamicImage>;
    fn save(&mut self, img: &DynamicImage, p: &Path) -> Result<()>;
}

/// Host backed by native file dialogs (`rfd`) and the shared atomic writer.
#[derive(Debug, Default)]
pub struct NativeHost;

impl Host for NativeHost {
    fn pick_open(&mut self, _zh: bool) -> Option<PathBuf> {
        rfd::FileDialog::new()
            .add_filter("Images", studio_core::SupportedFormat::all_extensions())
            .pick_file()
    }

    fn pick_save(&mut self, _zh: bool, suggested: &str) -> Option<PathBuf> {
        rfd::FileDialog::new().set_file_name(suggested).save_file()
    }

    fn confirm_discard(&mut self, zh: bool) -> bool {
        rfd::MessageDialog::new()
            .set_title(tr(zh, StrKey::UnsavedTitle))
            .set_description(tr(zh, StrKey::UnsavedBody))
            .set_buttons(rfd::MessageButtons::YesNo)
            .show()
            == rfd::MessageDialogResult::Yes
    }

    fn load(&mut self, p: &Path) -> Result<DynamicImage> {
        image::open(p).with_context(|| format!("failed to open {}", p.display()))
    }

    fn save(&mut self, img: &DynamicImage, p: &Path) -> Result<()> {
        let format = ImageFormat::from_path(p)
            .with_context(|| format!("unsupported output format {}", p.display()))?;
        // JPEG has no alpha channel; drop it before encoding.
        let encoded = if format == ImageFormat::Jpeg {
            DynamicImage::ImageRgb8(img.to_rgb8())
        } else {
            img.clone()
        };
        let mut buf = Cursor::new(Vec::new());
        encoded.write_to(&mut buf, format)?;
        studio_core::atomic_file::write(p, buf.get_ref())?;
        Ok(())
    }
}
