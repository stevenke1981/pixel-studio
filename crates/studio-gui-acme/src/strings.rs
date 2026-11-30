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
    OverwriteTitle,
    OverwriteBody,
    CannotOpen,
    Saved,
    SaveFailed,
    FlattenedNote,
    LanguageNow,
    /// Language button label: the language a click switches to.
    SwitchLanguage,
    DropIgnored,
}

impl StrKey {
    /// Every key, so completeness checks cannot miss a newly added variant.
    pub const ALL: [StrKey; 19] = [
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
        StrKey::OverwriteTitle,
        StrKey::OverwriteBody,
        StrKey::CannotOpen,
        StrKey::Saved,
        StrKey::SaveFailed,
        StrKey::FlattenedNote,
        StrKey::LanguageNow,
        StrKey::SwitchLanguage,
        StrKey::DropIgnored,
    ];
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
        (true, StrKey::OverwriteTitle) => "檔案已存在",
        (false, StrKey::OverwriteTitle) => "File already exists",
        (true, StrKey::OverwriteBody) => "加上副檔名後的檔案已存在，要取代嗎？",
        (false, StrKey::OverwriteBody) => {
            "A file with the added extension already exists. Replace it?"
        }
        (true, StrKey::CannotOpen) => "無法開啟：",
        (false, StrKey::CannotOpen) => "Cannot open:",
        (true, StrKey::Saved) => "已儲存：",
        (false, StrKey::Saved) => "Saved:",
        (true, StrKey::SaveFailed) => "儲存失敗：",
        (false, StrKey::SaveFailed) => "Save failed:",
        (true, StrKey::FlattenedNote) => "（已合併圖層匯出，原文件仍有未儲存的變更）",
        (false, StrKey::FlattenedNote) => " (flattened export; layers are still unsaved)",
        (true, StrKey::LanguageNow) => "語言：繁體中文",
        (false, StrKey::LanguageNow) => "Language: English",
        (true, StrKey::SwitchLanguage) => "English",
        (false, StrKey::SwitchLanguage) => "繁體中文",
        (true, StrKey::DropIgnored) => "已忽略其他拖放的檔案：",
        (false, StrKey::DropIgnored) => "Ignored the other dropped files:",
    }
}

/// Pure language rule shared with the Slint app: an explicit `PIXEL_STUDIO_LANG`
/// value wins (anything not starting with `en`, case-insensitively, means Chinese);
/// otherwise the system locale decides (`zh*` means Chinese, default English).
pub fn zh_from(env_lang: Option<&str>, sys_locale: Option<&str>) -> bool {
    if let Some(l) = env_lang {
        return !l.to_lowercase().starts_with("en");
    }
    sys_locale.is_some_and(|l| l.to_lowercase().starts_with("zh"))
}

/// Chooses the UI language from `PIXEL_STUDIO_LANG` and the system locale.
pub fn detect_zh() -> bool {
    let env = std::env::var("PIXEL_STUDIO_LANG").ok();
    let locale = sys_locale::get_locale();
    zh_from(env.as_deref(), locale.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_has_both_languages() {
        for key in StrKey::ALL {
            assert!(!tr(true, key).is_empty());
            assert!(!tr(false, key).is_empty());
            assert_ne!(tr(true, key), tr(false, key), "{key:?}");
        }
    }

    #[test]
    fn all_lists_each_variant_once() {
        for (i, a) in StrKey::ALL.iter().enumerate() {
            for b in &StrKey::ALL[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    fn language_rule_matches_slint_app() {
        assert!(!zh_from(Some("en"), Some("zh-TW")));
        assert!(!zh_from(Some("EN-us"), None));
        assert!(zh_from(Some("zh"), Some("en-US")));
        assert!(zh_from(Some("fr"), None));
        assert!(zh_from(Some(""), None));
        assert!(zh_from(None, Some("zh-TW")));
        assert!(zh_from(None, Some("ZH_hant")));
        assert!(!zh_from(None, Some("en-US")));
        assert!(!zh_from(None, None));
    }
}
