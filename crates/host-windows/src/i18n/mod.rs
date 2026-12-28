//! Host Windows UI translations (Italian literal key -> English text).
//!
//! Each UI module owns its own table file under `i18n/` so parallel edits never collide;
//! [`tr`] checks them all. Use [`tr`] for static literals and `velox_core::i18n::pick` /
//! [`is_english`] for strings with runtime parameters.

mod dashboard_table;
mod misc_table;
mod tray_table;

#[allow(unused_imports)]
pub(crate) use velox_core::i18n::{is_english, pick, set_ui_language, ui_language, UiLanguage};

fn lookup(italian: &str) -> Option<&'static str> {
    dashboard_table::lookup(italian)
        .or_else(|| tray_table::lookup(italian))
        .or_else(|| misc_table::lookup(italian))
}

/// Translates an Italian UI literal into the active UI language.
pub(crate) fn tr(italian: &'static str) -> &'static str {
    velox_core::i18n::tr_with(italian, lookup)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_have_no_empty_or_identical_entries() {
        for probe in [
            "Impostazioni",
            "Connetti",
            "Rete locale (LAN)",
            "Rete privata Tailscale",
            "Rete esterna (WAN)",
            "Richiesta di connessione Velox",
            "Velox — Installazione Servizio",
            "KVM arrestato.",
            "SHA-256 obbligatorio per l'installer Velox-Setup.exe",
            "codice di accesso non trovato o scaduto",
        ] {
            if let Some(en) = lookup(probe) {
                assert!(!en.trim().is_empty(), "empty translation for '{probe}'");
                assert_ne!(en, probe, "identical translation for '{probe}'");
            }
        }
    }
}
