//! Zero-dependency UI language support shared by `host-windows` and `client-windows`.
//!
//! UI code keeps the Italian literal as the lookup key and wraps it with a per-crate
//! `tr("...")` helper built on [`tr_with`]. When the active language is English the helper
//! returns the English translation (or the Italian original if a translation is missing, so
//! the UI never shows empty text).

use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize};

/// Supported UI languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum UiLanguage {
    #[default]
    Italian,
    English,
}

impl UiLanguage {
    /// Stable short code persisted in `settings.json` (`"it"` / `"en"`).
    pub fn as_code(self) -> &'static str {
        match self {
            Self::Italian => "it",
            Self::English => "en",
        }
    }

    /// Native display name shown in language pickers.
    pub fn native_name(self) -> &'static str {
        match self {
            Self::Italian => "Italiano",
            Self::English => "English",
        }
    }

    /// Parses codes and names (`it`, `italian`, `italiano`, `en`, `english`, `en-US`, ...).
    pub fn parse_str(raw: &str) -> Option<Self> {
        let lower = raw.trim().to_ascii_lowercase();
        let base = lower.split(['-', '_']).next().unwrap_or("");
        match base {
            "it" | "ita" | "italian" | "italiano" => Some(Self::Italian),
            "en" | "eng" | "english" | "inglese" => Some(Self::English),
            _ => None,
        }
    }

    fn to_u8(self) -> u8 {
        match self {
            Self::Italian => 0,
            Self::English => 1,
        }
    }

    fn from_u8(v: u8) -> Self {
        if v == 1 {
            Self::English
        } else {
            Self::Italian
        }
    }
}

static ACTIVE_LANGUAGE: AtomicU8 = AtomicU8::new(0);

/// Sets the process-wide UI language (call at startup and whenever settings change).
pub fn set_ui_language(lang: UiLanguage) {
    ACTIVE_LANGUAGE.store(lang.to_u8(), Ordering::Relaxed);
}

/// Returns the process-wide UI language.
pub fn ui_language() -> UiLanguage {
    UiLanguage::from_u8(ACTIVE_LANGUAGE.load(Ordering::Relaxed))
}

/// `true` when the active UI language is English.
pub fn is_english() -> bool {
    ui_language() == UiLanguage::English
}

/// Translates an Italian UI literal using `lookup` (Italian key -> English text) when English
/// is active. Falls back to the Italian original when no translation exists.
pub fn tr_with(italian: &'static str, lookup: fn(&str) -> Option<&'static str>) -> &'static str {
    if is_english() {
        lookup(italian).unwrap_or(italian)
    } else {
        italian
    }
}

/// Picks between two already-formatted variants (for strings with runtime parameters).
pub fn pick<T>(italian: T, english: T) -> T {
    if is_english() {
        english
    } else {
        italian
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(k: &str) -> Option<&'static str> {
        match k {
            "Impostazioni" => Some("Settings"),
            _ => None,
        }
    }

    #[test]
    fn parse_codes_switch_and_fallback() {
        assert_eq!(UiLanguage::parse_str("it"), Some(UiLanguage::Italian));
        assert_eq!(UiLanguage::parse_str("Italian"), Some(UiLanguage::Italian));
        assert_eq!(UiLanguage::parse_str("en-US"), Some(UiLanguage::English));
        assert_eq!(UiLanguage::parse_str("english"), Some(UiLanguage::English));
        assert_eq!(UiLanguage::parse_str("fr"), None);
        assert_eq!(UiLanguage::English.as_code(), "en");

        set_ui_language(UiLanguage::English);
        assert_eq!(tr_with("Impostazioni", table), "Settings");
        assert_eq!(tr_with("Connetti", table), "Connetti");
        assert_eq!(pick("ciao", "hello"), "hello");
        set_ui_language(UiLanguage::Italian);
        assert_eq!(tr_with("Impostazioni", table), "Impostazioni");
        assert_eq!(pick("ciao", "hello"), "ciao");
    }
}
