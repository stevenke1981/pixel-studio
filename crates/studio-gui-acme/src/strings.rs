//! Bilingual UI strings (`zh-TW` and `en`).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrKey {
    Open,
    Save,
    SaveAs,
    Undo,
    Redo,
    Fit,
    Language,
    Untitled,
    UnsavedTitle,
    UnsavedBody,
}

pub fn tr(zh: bool, key: StrKey) -> &'static str {
    match (zh, key) {
        (true, StrKey::Open) => "開啟",
        (false, StrKey::Open) => "Open",
        (true, StrKey::Save) => "儲存",
        (false, StrKey::Save) => "Save",
        (true, StrKey::SaveAs) => "另存新檔",
        (false, StrKey::SaveAs) => "Save as",
        (true, StrKey::Undo) => "復原",
        (false, StrKey::Undo) => "Undo",
        (true, StrKey::Redo) => "重做",
        (false, StrKey::Redo) => "Redo",
        (true, StrKey::Fit) => "符合視窗",
        (false, StrKey::Fit) => "Fit to view",
        (true, StrKey::Language) => "語言",
        (false, StrKey::Language) => "Language",
        (true, StrKey::Untitled) => "未命名",
        (false, StrKey::Untitled) => "Untitled",
        (true, StrKey::UnsavedTitle) => "尚未儲存",
        (false, StrKey::UnsavedTitle) => "Unsaved changes",
        (true, StrKey::UnsavedBody) => "目前的變更尚未儲存，確定要捨棄嗎？",
        (false, StrKey::UnsavedBody) => "You have unsaved changes. Discard them?",
    }
}

/// Chooses the UI language: `PIXEL_STUDIO_LANG=zh|en` wins, otherwise a `zh*`
/// `LANG`/`LC_ALL` locale selects Chinese. Defaults to English.
pub fn detect_zh() -> bool {
    if let Ok(v) = std::env::var("PIXEL_STUDIO_LANG") {
        return v.starts_with("zh");
    }
    ["LC_ALL", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .any(|v| v.starts_with("zh"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_has_both_languages() {
        for key in [
            StrKey::Open,
            StrKey::Save,
            StrKey::SaveAs,
            StrKey::Undo,
            StrKey::Redo,
            StrKey::Fit,
            StrKey::Language,
            StrKey::Untitled,
            StrKey::UnsavedTitle,
            StrKey::UnsavedBody,
        ] {
            assert!(!tr(true, key).is_empty());
            assert!(!tr(false, key).is_empty());
            assert_ne!(tr(true, key), tr(false, key));
        }
    }
}
