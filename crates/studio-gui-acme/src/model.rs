//! Application state: the editor document plus view, UI and tool state.

use std::path::PathBuf;

use studio_editor::doc::{Doc, Snapshot, ToolSettings};

use crate::contracts::ViewTransform;
use crate::strings::{StrKey, tr};

pub struct Model {
    pub doc: Doc,
    pub path: Option<PathBuf>,
    pub view: ViewTransform,
    /// Canvas viewport size in logical pixels.
    pub viewport: (f32, f32),
    pub zh: bool,
    pub settings: ToolSettings,
    pub last_point: Option<(f32, f32)>,
    pub status: String,
    /// True once the save target was confirmed for this document (a successful save
    /// through the dialog); only then may `Msg::Save` overwrite the file silently.
    pub save_confirmed: bool,
    /// Pre-stroke snapshot held until the active stroke first changes the document
    /// (then it is committed as the single undo step and dropped).
    pub stroke_before: Option<Snapshot>,
}

impl Model {
    /// A blank 1080x720 document with the default view and tool settings.
    pub fn new(zh: bool) -> Self {
        Self {
            doc: Doc::new(1080, 720),
            path: None,
            view: ViewTransform {
                zoom: 1.0,
                pan: (0.0, 0.0),
            },
            viewport: (0.0, 0.0),
            zh,
            settings: ToolSettings::default(),
            last_point: None,
            status: String::new(),
            save_confirmed: false,
            stroke_before: None,
        }
    }

    /// Window title: `<name or Untitled>[ *] - Pixel Studio`.
    pub fn window_title(&self) -> String {
        let name = self
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| tr(self.zh, StrKey::Untitled).to_owned());
        let star = if self.doc.is_modified() { " *" } else { "" };
        format!("{name}{star} - Pixel Studio")
    }

    /// True while a brush stroke is in progress (between `StrokeBegin` and `StrokeEnd`).
    pub fn stroke_active(&self) -> bool {
        self.last_point.is_some()
    }
}
