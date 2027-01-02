//! Bilingual (Simplified Chinese / English) UI localization runtime.
//!
//! Keeps language state single-sourced (`UiLanguage`) and zero-allocation for static labels
//! via [`tr`]. Default startup state is `ZhCn` so deterministic library tests never depend
//! on host OS locale; `TemplateApp::new` applies [`detect_system_language`] only when no
//! persisted user preference exists yet.

#[cfg(not(test))]
use std::sync::atomic::{AtomicU8, Ordering};

/// Supported application interface languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum UiLanguage {
    /// Simplified Chinese (`zh-CN`).
    #[default]
    ZhCn,
    /// English (`en-US`).
    EnUs,
}

impl UiLanguage {
    const fn to_u8(self) -> u8 {
        match self {
            Self::ZhCn => 0,
            Self::EnUs => 1,
        }
    }

    const fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::EnUs,
            _ => Self::ZhCn,
        }
    }

    /// Short pill label shown in the top bar toggle.
    #[must_use]
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::ZhCn => "中文",
            Self::EnUs => "EN",
        }
    }

    /// BCP-47 language tag.
    #[must_use]
    pub const fn bcp47(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en-US",
        }
    }

    /// Returns `true` when English UI is active.
    #[must_use]
    pub const fn is_english(self) -> bool {
        matches!(self, Self::EnUs)
    }
}

#[cfg(not(test))]
static ACTIVE_LANGUAGE: AtomicU8 = AtomicU8::new(UiLanguage::ZhCn.to_u8());

#[cfg(test)]
thread_local! {
    static ACTIVE_LANGUAGE: std::cell::Cell<u8> = const { std::cell::Cell::new(UiLanguage::ZhCn.to_u8()) };
}

/// Returns the currently active UI language.
#[must_use]
pub fn current_language() -> UiLanguage {
    #[cfg(not(test))]
    {
        UiLanguage::from_u8(ACTIVE_LANGUAGE.load(Ordering::Relaxed))
    }
    #[cfg(test)]
    {
        UiLanguage::from_u8(ACTIVE_LANGUAGE.with(std::cell::Cell::get))
    }
}

/// Sets the active UI language for subsequent frame rendering and localization queries.
pub fn set_language(lang: UiLanguage) {
    #[cfg(not(test))]
    {
        ACTIVE_LANGUAGE.store(lang.to_u8(), Ordering::Relaxed);
    }
    #[cfg(test)]
    {
        ACTIVE_LANGUAGE.with(|cell| cell.set(lang.to_u8()));
    }
}

/// Returns `true` when the active UI language is English.
#[must_use]
pub fn is_english() -> bool {
    current_language().is_english()
}

/// Selects between a Simplified Chinese and English static string using the active UI language.
#[inline]
#[must_use]
pub fn tr(zh: &'static str, en: &'static str) -> &'static str {
    tr_lang(current_language(), zh, en)
}

/// Selects between a Simplified Chinese and English static string for an explicit language.
#[inline]
#[must_use]
pub const fn tr_lang(lang: UiLanguage, zh: &'static str, en: &'static str) -> &'static str {
    match lang {
        UiLanguage::ZhCn => zh,
        UiLanguage::EnUs => en,
    }
}

/// Maps a locale identifier string (e.g. `"en-US"`, `"zh_CN.UTF-8"`) to a supported language.
#[must_use]
pub fn language_from_locale_tag(tag: &str) -> UiLanguage {
    let lower = tag.trim().to_ascii_lowercase();
    if lower.starts_with("zh") {
        UiLanguage::ZhCn
    } else {
        UiLanguage::EnUs
    }
}

/// Detects the preferred initial UI language from the host OS or browser locale.
///
/// Falls back to [`UiLanguage::EnUs`] for non-Chinese locales so international Steam users
/// land directly in English while Chinese systems open in Simplified Chinese.
#[must_use]
pub fn detect_system_language() -> UiLanguage {
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(lang) = web_sys::window().and_then(|w| w.navigator().language()) {
            return language_from_locale_tag(&lang);
        }
        UiLanguage::EnUs
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        for key in ["SEKAI_LANG", "LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(val) = std::env::var(key) {
                let trimmed = val.trim();
                if !trimmed.is_empty() && trimmed != "C" && trimmed != "POSIX" {
                    return language_from_locale_tag(trimmed);
                }
            }
        }
        #[cfg(target_os = "windows")]
        {
            if let Some(lang) = detect_windows_ui_language() {
                return lang;
            }
        }
        #[cfg(target_os = "macos")]
        {
            if let Some(lang) = detect_macos_ui_language() {
                return lang;
            }
        }
        UiLanguage::EnUs
    }
}

#[cfg(target_os = "macos")]
fn detect_macos_ui_language() -> Option<UiLanguage> {
    let out = std::process::Command::new("defaults")
        .args(["read", "-g", "AppleLanguages"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let first = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && *line != "(" && *line != ")")?
        .trim_matches(|c| matches!(c, '"' | ',' | ' '));
    (!first.is_empty()).then(|| language_from_locale_tag(first))
}

#[cfg(target_os = "windows")]
fn detect_windows_ui_language() -> Option<UiLanguage> {
    // Primary language ID for Chinese in Win32 LANGID (`LANG_CHINESE = 0x04`).
    const LANG_CHINESE_PRIMARY: u16 = 0x04;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    // SAFETY: `GetUserDefaultUILanguage` takes no pointers and returns a plain `LANGID` value.
    let lang_id = unsafe { GetUserDefaultUILanguage() };
    let primary = lang_id & 0x03FF;
    if primary == LANG_CHINESE_PRIMARY {
        Some(UiLanguage::ZhCn)
    } else if lang_id != 0 {
        Some(UiLanguage::EnUs)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{language_from_locale_tag, tr_lang, UiLanguage};

    #[test]
    fn locale_tag_maps_chinese_and_non_chinese_locales() {
        assert_eq!(language_from_locale_tag("zh-CN"), UiLanguage::ZhCn);
        assert_eq!(language_from_locale_tag("zh_TW.UTF-8"), UiLanguage::ZhCn);
        assert_eq!(language_from_locale_tag("ZH-Hans"), UiLanguage::ZhCn);
        assert_eq!(language_from_locale_tag("en-US"), UiLanguage::EnUs);
        assert_eq!(language_from_locale_tag("ja-JP"), UiLanguage::EnUs);
        assert_eq!(language_from_locale_tag("de_DE.UTF-8"), UiLanguage::EnUs);
    }

    #[test]
    fn tr_lang_selects_expected_variant() {
        assert_eq!(tr_lang(UiLanguage::ZhCn, "关于", "About"), "关于");
        assert_eq!(tr_lang(UiLanguage::EnUs, "关于", "About"), "About");
    }

    #[test]
    fn ui_language_roundtrips_json_and_ron() {
        struct TestStorage(std::collections::HashMap<String, String>);
        impl eframe::Storage for TestStorage {
            fn get_string(&self, key: &str) -> Option<String> {
                self.0.get(key).cloned()
            }
            fn set_string(&mut self, key: &str, value: String) {
                self.0.insert(key.to_owned(), value);
            }
            fn flush(&mut self) {}
        }

        let mut storage = TestStorage(std::collections::HashMap::new());
        for lang in [UiLanguage::ZhCn, UiLanguage::EnUs] {
            let json = serde_json::to_string(&lang).expect("serialize json");
            let parsed_json: UiLanguage = serde_json::from_str(&json).expect("deserialize json");
            assert_eq!(parsed_json, lang);

            eframe::set_value(&mut storage, "ui_language", &lang);
            let parsed_ron: Option<UiLanguage> = eframe::get_value(&storage, "ui_language");
            assert_eq!(parsed_ron, Some(lang));
        }
    }
}
