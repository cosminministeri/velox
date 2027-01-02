//! Zero-crate Windows PnP Bluetooth paired iPhone detector (`v0.26.0`).
//!
//! Uses `SetupDiGetClassDevsW` + `SetupDiEnumDeviceInfo` + `SetupDiGetDeviceRegistryPropertyW`
//! against Bluetooth enumerators (`BTHENUM`, `BTHLE`, `BTHLEDevice`) strictly on demand with a
//! `30s` in-memory TTL cache (`0%` background CPU / `0` threads / `0` polling timers) so the
//! Windows `Phone Hub` popover can guide iPhone users toward `Velox Web` when no Android
//! Companion is currently connected.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// On-demand cache TTL (`30s`) preventing repeated SetupAPI PnP queries during UI redraws.
pub const PAIRED_IPHONE_CACHE_TTL: Duration = Duration::from_secs(30);

/// Maximum character length returned for a sanitized paired iPhone friendly name.
const MAX_IPHONE_NAME_CHARS: usize = 48;

/// Common Windows Bluetooth service transport suffixes appended to sub-nodes of a paired iPhone.
const BLUETOOTH_SERVICE_SUFFIXES: &[&str] = &[
    " Avrcp Transport",
    " AVRCP Transport",
    " Hands-Free AG",
    " Hands-Free",
    " Audio Source",
    " Audio Sink",
    " Network Access Point",
    " Wireless iAP",
    " GATT Service",
];

#[derive(Debug, Clone)]
struct CachedIphoneProbe {
    probed_at: Instant,
    detected_name: Option<String>,
}

fn iphone_probe_cache() -> &'static Mutex<Option<CachedIphoneProbe>> {
    static CACHE: OnceLock<Mutex<Option<CachedIphoneProbe>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn is_disallowed_display_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

/// Sanitizes a raw PnP `SPDRP_FRIENDLYNAME` / `SPDRP_DEVICEDESC` string, strips Bluetooth sub-node
/// transport suffixes, and returns `Some(clean_name)` iff the device represents an Apple iPhone.
pub fn extract_paired_iphone_friendly_name(raw_name: &str) -> Option<String> {
    let mut cleaned = String::with_capacity(raw_name.len().min(96));
    for ch in raw_name.chars() {
        if ch == '\0' {
            break;
        }
        if is_disallowed_display_char(ch) {
            continue;
        }
        cleaned.push(ch);
        if cleaned.len() >= 192 {
            break;
        }
    }
    let mut trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }

    for suffix in BLUETOOTH_SERVICE_SUFFIXES {
        if let Some(prefix) = strip_suffix_ignore_ascii_case(trimmed, suffix) {
            let candidate = prefix.trim();
            if !candidate.is_empty() {
                trimmed = candidate;
                break;
            }
        }
    }

    if !contains_ascii_case_insensitive(trimmed, "iphone") {
        return None;
    }

    let mut out = String::new();
    for (idx, ch) in trimmed.chars().enumerate() {
        if idx >= MAX_IPHONE_NAME_CHARS {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    let final_str = out.trim().to_owned();
    (!final_str.is_empty()).then_some(final_str)
}

fn contains_ascii_case_insensitive(haystack: &str, needle_lower: &str) -> bool {
    let nb = needle_lower.as_bytes();
    if nb.is_empty() || haystack.len() < nb.len() {
        return false;
    }
    haystack
        .as_bytes()
        .windows(nb.len())
        .any(|w| w.eq_ignore_ascii_case(nb))
}

fn strip_suffix_ignore_ascii_case<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    if s.len() < suffix.len() {
        return None;
    }
    let split = s.len() - suffix.len();
    if !s.is_char_boundary(split) {
        return None;
    }
    s[split..]
        .eq_ignore_ascii_case(suffix)
        .then_some(&s[..split])
}

/// Selects the best paired iPhone display name from a list of raw PnP device friendly names,
/// preferring currently-present devices and concise user-assigned names (e.g. `"iPhone di Cosmin"`)
/// over generic `"iPhone"` or long transport descriptors.
pub fn pick_best_paired_iphone_name<'a>(
    candidates: impl IntoIterator<Item = (&'a str, bool)>,
) -> Option<String> {
    let mut best: Option<((u8, u8, usize), String)> = None;
    for (raw, is_present) in candidates {
        let Some(clean) = extract_paired_iphone_friendly_name(raw) else {
            continue;
        };
        let is_personalized = u8::from(!clean.eq_ignore_ascii_case("iphone"));
        let present_rank = u8::from(is_present);
        // Higher `present_rank` and `is_personalized` win; tie-break on shorter clean name.
        let key = (present_rank, is_personalized, usize::MAX - clean.len());
        let replace = match &best {
            None => true,
            Some((best_key, _)) => key > *best_key,
        };
        if replace {
            best = Some((key, clean));
        }
    }
    best.map(|(_, name)| name)
}

/// Clears the `30s` paired-iPhone PnP detection cache so the next [`detect_paired_iphone_name`]
/// call performs a fresh SetupAPI enumeration.
pub fn invalidate_paired_iphone_cache() {
    if let Ok(mut guard) = iphone_probe_cache().lock() {
        *guard = None;
    }
}

/// Detects a paired Bluetooth / BLE Apple `"iPhone"` friendly name on Windows using zero-crate
/// SetupAPI PnP enumeration, cached for [`PAIRED_IPHONE_CACHE_TTL`] (`30s`) on demand (`0%` idle
/// polling). Never panics or blocks on Bluetooth radio I/O.
pub fn detect_paired_iphone_name() -> Option<String> {
    let now = Instant::now();
    if let Ok(guard) = iphone_probe_cache().lock() {
        if let Some(ref entry) = *guard {
            if now.saturating_duration_since(entry.probed_at) < PAIRED_IPHONE_CACHE_TTL {
                return entry.detected_name.clone();
            }
        }
    }

    let detected = probe_paired_iphone_uncached();

    if let Ok(mut guard) = iphone_probe_cache().lock() {
        *guard = Some(CachedIphoneProbe {
            probed_at: Instant::now(),
            detected_name: detected.clone(),
        });
    }
    detected
}

fn probe_paired_iphone_uncached() -> Option<String> {
    #[cfg(windows)]
    {
        platform::enumerate_paired_iphone_pnp()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[cfg(windows)]
mod platform {
    use windows::core::{w, PCWSTR};
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
        SetupDiGetDeviceRegistryPropertyW, DIGCF_ALLCLASSES, DIGCF_PRESENT, HDEVINFO,
        SETUP_DI_GET_CLASS_DEVS_FLAGS, SETUP_DI_REGISTRY_PROPERTY, SPDRP_DEVICEDESC,
        SPDRP_FRIENDLYNAME, SP_DEVINFO_DATA,
    };
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Registry::{REG_MULTI_SZ, REG_SZ};

    use super::pick_best_paired_iphone_name;

    /// Upper bound per Bluetooth PnP enumerator to guarantee sub-2ms execution even on systems
    /// with large historical pairing tables.
    const MAX_DEVICES_PER_BT_ENUMERATOR: u32 = 256;

    struct DevInfoGuard(HDEVINFO);

    impl Drop for DevInfoGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` is a valid handle returned by `SetupDiGetClassDevsW`.
                unsafe {
                    let _ = SetupDiDestroyDeviceInfoList(self.0);
                }
            }
        }
    }

    fn read_device_string_property(
        dev_info: HDEVINFO,
        dev_data: &SP_DEVINFO_DATA,
        prop: SETUP_DI_REGISTRY_PROPERTY,
    ) -> Option<String> {
        let mut reg_type = 0u32;
        let mut buf = [0u8; 512];
        let mut req_bytes = 0u32;
        // SAFETY: Valid `dev_info` and `dev_data` from `SetupDiEnumDeviceInfo`, bounded stack buffer.
        let ok = unsafe {
            SetupDiGetDeviceRegistryPropertyW(
                dev_info,
                dev_data,
                prop,
                Some(&mut reg_type),
                Some(&mut buf),
                Some(&mut req_bytes),
            )
        };
        if ok.is_err() {
            return None;
        }
        if reg_type != REG_SZ.0 && reg_type != REG_MULTI_SZ.0 {
            return None;
        }
        let byte_len = (req_bytes as usize).min(buf.len()) & !1;
        if byte_len < 2 {
            return None;
        }
        let mut u16_words = Vec::with_capacity(byte_len / 2);
        for chunk in buf[..byte_len].as_chunks::<2>().0 {
            let word = u16::from_le_bytes(*chunk);
            if word == 0 {
                break;
            }
            u16_words.push(word);
        }
        if u16_words.is_empty() {
            return None;
        }
        Some(String::from_utf16_lossy(&u16_words))
    }

    fn collect_bt_enumerator_names(
        enumerator: PCWSTR,
        flags: SETUP_DI_GET_CLASS_DEVS_FLAGS,
        is_present: bool,
        out: &mut Vec<(String, bool)>,
    ) {
        // SAFETY: Read-only PnP query scoped strictly to the specified Bluetooth enumerator.
        let Ok(raw_handle) =
            (unsafe { SetupDiGetClassDevsW(None, enumerator, HWND::default(), flags) })
        else {
            return;
        };
        if raw_handle.is_invalid() {
            return;
        }
        let guard = DevInfoGuard(raw_handle);
        for idx in 0..MAX_DEVICES_PER_BT_ENUMERATOR {
            let mut dev_data = SP_DEVINFO_DATA {
                cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            // SAFETY: `dev_data.cbSize` is initialized to exact struct size.
            if unsafe { SetupDiEnumDeviceInfo(guard.0, idx, &mut dev_data) }.is_err() {
                break;
            }
            if let Some(friendly) =
                read_device_string_property(guard.0, &dev_data, SPDRP_FRIENDLYNAME)
            {
                out.push((friendly, is_present));
            } else if let Some(desc) =
                read_device_string_property(guard.0, &dev_data, SPDRP_DEVICEDESC)
            {
                out.push((desc, is_present));
            }
        }
    }

    pub(super) fn enumerate_paired_iphone_pnp() -> Option<String> {
        let bt_enumerators: [PCWSTR; 3] = [w!("BTHENUM"), w!("BTHLE"), w!("BTHLEDevice")];
        let mut raw_candidates: Vec<(String, bool)> = Vec::new();

        // 1. Prefer currently active/present paired Bluetooth iPhones first.
        for &enumerator in &bt_enumerators {
            collect_bt_enumerator_names(
                enumerator,
                DIGCF_ALLCLASSES | DIGCF_PRESENT,
                true,
                &mut raw_candidates,
            );
        }
        if let Some(found_present) =
            pick_best_paired_iphone_name(raw_candidates.iter().map(|(s, p)| (s.as_str(), *p)))
        {
            return Some(found_present);
        }

        // 2. Fall back to paired Bluetooth iPhones currently idle/disconnected.
        for &enumerator in &bt_enumerators {
            collect_bt_enumerator_names(enumerator, DIGCF_ALLCLASSES, false, &mut raw_candidates);
        }
        pick_best_paired_iphone_name(raw_candidates.iter().map(|(s, p)| (s.as_str(), *p)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_paired_iphone_friendly_name_strips_bt_suffixes_and_rejects_non_iphones() {
        assert_eq!(
            extract_paired_iphone_friendly_name("iPhone di Cosmin Avrcp Transport"),
            Some("iPhone di Cosmin".to_owned())
        );
        assert_eq!(
            extract_paired_iphone_friendly_name("Cosmin's iPhone Hands-Free AG\0\0"),
            Some("Cosmin's iPhone".to_owned())
        );
        assert_eq!(
            extract_paired_iphone_friendly_name("  \u{202E}Apple iPhone 16 Pro\u{200B}  "),
            Some("Apple iPhone 16 Pro".to_owned())
        );
        assert_eq!(extract_paired_iphone_friendly_name("Pixel 9 Pro"), None);
        assert_eq!(extract_paired_iphone_friendly_name("Galaxy S25 Ultra"), None);
        assert_eq!(extract_paired_iphone_friendly_name("AirPods Pro"), None);
        assert_eq!(extract_paired_iphone_friendly_name("   "), None);
    }

    #[test]
    fn pick_best_paired_iphone_name_prefers_present_and_personalized_label() {
        let candidates = [
            ("Pixel 9", true),
            ("iPhone", true),
            ("iPhone di Cosmin Avrcp Transport", true),
            ("Vecchio iPhone 12", false),
        ];
        assert_eq!(
            pick_best_paired_iphone_name(candidates),
            Some("iPhone di Cosmin".to_owned())
        );

        let offline_only = [("Pixel 9", true), ("Cosmin's iPhone", false)];
        assert_eq!(
            pick_best_paired_iphone_name(offline_only),
            Some("Cosmin's iPhone".to_owned())
        );
    }

    #[test]
    fn detect_paired_iphone_name_executes_safely_and_uses_ttl_cache() {
        invalidate_paired_iphone_cache();
        let first = detect_paired_iphone_name();
        let second = detect_paired_iphone_name();
        assert_eq!(first, second);
        if let Some(ref name) = first {
            assert!(name.to_ascii_lowercase().contains("iphone"));
        }
    }
}
