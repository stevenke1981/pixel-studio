//! Declarative widget tree for the window (toolbar plus canvas).

use acme_layout::{LayoutStyle, Length};
use acme_theme::Theme;
use acme_widgets::style::prelude::*;
use acme_widgets::{
    ButtonSize, WidgetNode, button, canvas, card, column, label_builder, row, separator,
};

use crate::chrome::chrome_theme;
use crate::contracts::Msg;
use crate::model::Model;
use crate::strings::{StrKey, tr};

/// Height of the toolbar row in logical pixels.
pub const TOOLBAR_HEIGHT: f32 = 44.0;
/// Height of the status bar row in logical pixels.
pub const STATUS_HEIGHT: f32 = 28.0;

/// Builds the window tree: toolbar, canvas slot, status bar.
///
/// The canvas node (key `canvas`) carries no click message on purpose: the canvas
/// presenter and the pointer adapter own everything that happens inside it.
pub fn view(m: &Model) -> WidgetNode<Msg> {
    let theme = chrome_theme();
    let zh = m.zh;
    let tool = |key: &'static str, text: StrKey, msg: Msg, enabled: bool| {
        button::<Msg>(key, tr(zh, text))
            .size(ButtonSize::Small)
            .disabled(!enabled)
            .on_click(msg)
    };

    let toolbar = card::<Msg>()
        .key("toolbar")
        .border_radius(0.0)
        .flex_row()
        .h(Length::px(TOOLBAR_HEIGHT))
        .px(12.0)
        .items_center()
        .gap(6.0)
        .child(tool("open", StrKey::Open, Msg::Open, true))
        .child(tool("save", StrKey::Save, Msg::Save, true))
        .child(tool("save-as", StrKey::SaveAs, Msg::SaveAs, true))
        .child(row::<Msg>().key("gap-history").width(10.0))
        .child(tool("undo", StrKey::Undo, Msg::Undo, m.doc.can_undo()))
        .child(tool("redo", StrKey::Redo, Msg::Redo, m.doc.can_redo()))
        .child(row::<Msg>().key("gap-view").width(10.0))
        .child(tool("fit", StrKey::Fit, Msg::FitView, true))
        .child(row::<Msg>().key("toolbar-spacer").flex_1())
        .child(tool("lang", StrKey::SwitchLanguage, Msg::ToggleLang, true));

    let canvas_slot = canvas::<Msg>()
        .key("canvas")
        .layout(LayoutStyle {
            flex_grow: 1.0,
            flex_shrink: 1.0,
            min_width: Length::px(0.0),
            min_height: Length::px(0.0),
            ..LayoutStyle::default()
        })
        .build();

    let statusbar = card::<Msg>()
        .key("statusbar")
        .border_radius(0.0)
        .flex_row()
        .h(Length::px(STATUS_HEIGHT))
        .px(12.0)
        .items_center()
        .gap(16.0)
        .child(
            label_builder::<Msg>(m.status.clone())
                .truncate(true)
                .font_size(theme.typography.caption)
                .line_height(theme.typography.caption * theme.typography.line_height)
                .color(theme.colors.foreground)
                .flex_1()
                .build(),
        )
        .child(status_label(
            &theme,
            format!("{} \u{d7} {} px", m.doc.width(), m.doc.height()),
        ))
        .child(status_label(&theme, zoom_text(m.view.zoom)));

    column::<Msg>()
        .key("root")
        .child(toolbar)
        .child(separator::<Msg>())
        .child(canvas_slot)
        .child(separator::<Msg>())
        .child(statusbar)
        .build()
}

/// Zoom as a whole percent, e.g. `100%`. Non-finite zoom reads as `100%`.
pub fn zoom_text(zoom: f32) -> String {
    let pct = if zoom.is_finite() {
        zoom * 100.0
    } else {
        100.0
    };
    format!("{}%", pct.round().max(0.0) as u32)
}

fn status_label(theme: &Theme, text: String) -> WidgetNode<Msg> {
    label_builder::<Msg>(text)
        .font_size(theme.typography.caption)
        .line_height(theme.typography.caption * theme.typography.line_height)
        .color(theme.colors.muted_foreground)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::walk;
    use acme_core::NodeId;

    fn keys(tree: &WidgetNode<Msg>) -> Vec<String> {
        let layout = tree.to_layout(NodeId::new(1));
        let mut out = Vec::new();
        walk(tree, &layout, &mut |node, _| {
            if let Some(key) = node.key() {
                out.push(key.as_str().to_owned());
            }
        });
        out
    }

    #[test]
    fn keys_are_stable_unique_and_independent_of_language_and_state() {
        let mut m = Model::new(false);
        let en = keys(&view(&m));
        m.zh = true;
        m.doc.checkpoint();
        m.status = "changed".to_owned();
        let zh = keys(&view(&m));
        assert_eq!(en, zh);
        let unique: std::collections::HashSet<_> = en.iter().collect();
        assert_eq!(unique.len(), en.len());
        for key in [
            "root",
            "toolbar",
            "open",
            "save",
            "save-as",
            "undo",
            "redo",
            "fit",
            "lang",
            "canvas",
            "statusbar",
        ] {
            assert!(en.iter().any(|k| k == key), "missing key {key}");
        }
    }

    #[test]
    fn view_is_deterministic_and_tracks_the_model() {
        let mut m = Model::new(false);
        // WidgetNode equality cannot be used: Canvas compares its paint callback with
        // Arc::ptr_eq, so two builds of the same tree are never equal. Debug output
        // prints the callback as "<fn>" and is stable.
        let dump = |m: &Model| format!("{:?}", view(m));
        assert_eq!(dump(&m), dump(&m));
        let before = dump(&m);
        m.view.zoom = 2.0;
        assert_ne!(before, dump(&m));
        assert_eq!(zoom_text(0.5), "50%");
        assert_eq!(zoom_text(f32::NAN), "100%");
        assert_eq!(zoom_text(0.004), "0%");
    }

    #[test]
    fn undo_and_redo_follow_the_document_history() {
        let disabled = |tree: &WidgetNode<Msg>, key: &str| {
            let layout = tree.to_layout(NodeId::new(1));
            let mut state = None;
            walk(tree, &layout, &mut |node, _| {
                if let WidgetNode::Button(b) = node
                    && b.key.as_str() == key
                {
                    state = Some(b.disabled);
                }
            });
            state.unwrap()
        };
        let mut m = Model::new(false);
        assert!(disabled(&view(&m), "undo") && disabled(&view(&m), "redo"));
        m.doc.checkpoint();
        assert!(!disabled(&view(&m), "undo") && disabled(&view(&m), "redo"));
        m.doc.undo();
        assert!(disabled(&view(&m), "undo") && !disabled(&view(&m), "redo"));
    }
}
