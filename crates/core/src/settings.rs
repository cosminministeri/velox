use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::Read as _;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::friends::{
    format_user_tag, generate_unique_discriminator, parse_user_tag, sanitize_username,
    validate_username, USER_TAG_DIGITS,
};
use crate::protocol::ChromaMode;

pub const SETTINGS_FILENAME: &str = "settings.json";
pub const MAX_SETTINGS_FILE_BYTES: usize = 32 * 1024;
pub const MAX_AUDIO_EXCLUDE_PROCESS_BYTES: usize = 64;
pub const MAX_DEVICE_NAME_CHARS: usize = 32;
pub const MAX_KVM_TARGET_ID_BYTES: usize = 32;
pub const MAX_CLOUD_SIGNALING_URL_BYTES: usize = 256;
pub const MAX_RELAY_SERVER_BYTES: usize = 256;
pub const MAX_RETIRED_TAGS: usize = 32;
pub const MAX_MUTED_NOTIFICATION_APPS: usize = 64;
pub const MAX_MUTED_NOTIFICATION_APP_BYTES: usize = 64;
pub const MAX_FAVORITE_DEVICES: usize = 64;
pub const MAX_FAVORITE_DEVICE_ID_BYTES: usize = 96;
pub const MIN_HOST_MAX_CLIENTS: u8 = 1;
pub const MAX_HOST_MAX_CLIENTS: u8 = 4;
pub const DEFAULT_HOST_MAX_CLIENTS: u8 = 4;
pub const DEFAULT_CLIENT_TARGET_FPS: u16 = 60;
pub const DEFAULT_KVM_EDGE_RESISTANCE_MS: u16 = 80;
pub const MAX_KVM_EDGE_RESISTANCE_MS: u16 = 500;
pub const DEFAULT_KVM_ARRIVAL_GUARD_MS: u16 = 250;
pub const MAX_KVM_ARRIVAL_GUARD_MS: u16 = 2_000;

fn default_true() -> bool {
    true
}

fn default_host_max_clients() -> u8 {
    DEFAULT_HOST_MAX_CLIENTS
}

fn default_client_target_fps() -> u16 {
    DEFAULT_CLIENT_TARGET_FPS
}

fn default_kvm_edge_resistance_ms() -> u16 {
    DEFAULT_KVM_EDGE_RESISTANCE_MS
}

fn default_kvm_arrival_guard_ms() -> u16 {
    DEFAULT_KVM_ARRIVAL_GUARD_MS
}

const MAX_JSON_DEPTH: usize = 16;
const MIN_HOST_FPS: u8 = 15;
const MAX_HOST_FPS: u8 = 240;
const MIN_HOST_BITRATE_KBPS: u32 = 1_000;
const MAX_HOST_BITRATE_KBPS: u32 = 100_000;
const MAX_DISPLAY_INDEX: u8 = 15;

static TMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ResolutionMode {
    #[default]
    KeepHost,
    MatchClient,
    Fixed1080p,
    Fixed1440p,
}

impl ResolutionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::KeepHost => "keep_host",
            Self::MatchClient => "match_client",
            Self::Fixed1080p => "fixed_1080p",
            Self::Fixed1440p => "fixed_1440p",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "keep_host" | "keephost" => Some(Self::KeepHost),
            "match_client" | "matchclient" => Some(Self::MatchClient),
            "fixed_1080p" | "fixed1080p" | "1080p" => Some(Self::Fixed1080p),
            "fixed_1440p" | "fixed1440p" | "1440p" => Some(Self::Fixed1440p),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum GraphicsEngine {
    #[default]
    DirectX11,
    DirectX12,
}

impl GraphicsEngine {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::DirectX11 => "d3d11",
            Self::DirectX12 => "d3d12",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "d3d11" | "dx11" | "directx11" | "11" => Some(Self::DirectX11),
            "d3d12" | "dx12" | "directx12" | "12" => Some(Self::DirectX12),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum KvmEdge {
    #[default]
    Off,
    Left,
    Right,
    Top,
    Bottom,
}

impl KvmEdge {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Left => "left",
            Self::Right => "right",
            Self::Top => "top",
            Self::Bottom => "bottom",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "disabled" => Some(Self::Off),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "top" => Some(Self::Top),
            "bottom" => Some(Self::Bottom),
            _ => None,
        }
    }

    pub fn label_it(&self) -> &'static str {
        match self {
            Self::Off => "Disattivo",
            Self::Left => "Bordo Sinistro",
            Self::Right => "Bordo Destro",
            Self::Top => "Bordo Superiore",
            Self::Bottom => "Bordo Inferiore",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum UiThemeMode {
    #[default]
    Dark,
    Light,
    System,
}

impl UiThemeMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::System => "system",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "dark" => Some(Self::Dark),
            "light" => Some(Self::Light),
            "system" | "auto" => Some(Self::System),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum UiStyleMode {
    #[default]
    Glass,
    Simple,
}

impl UiStyleMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Glass => "glass",
            Self::Simple => "simple",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "glass" => Some(Self::Glass),
            "simple" | "flat" => Some(Self::Simple),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum UiAccentColor {
    #[default]
    Sky,
    Indigo,
    Emerald,
    Amber,
    Rose,
    Violet,
}

impl UiAccentColor {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Sky => "sky",
            Self::Indigo => "indigo",
            Self::Emerald => "emerald",
            Self::Amber => "amber",
            Self::Rose => "rose",
            Self::Violet => "violet",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "sky" | "blue" => Some(Self::Sky),
            "indigo" => Some(Self::Indigo),
            "emerald" | "green" => Some(Self::Emerald),
            "amber" | "orange" => Some(Self::Amber),
            "rose" | "red" | "pink" => Some(Self::Rose),
            "violet" | "purple" => Some(Self::Violet),
            _ => None,
        }
    }

    pub const fn hex_rgb(&self) -> u32 {
        match self {
            Self::Sky => 0x6E_B5_FF,
            Self::Indigo => 0x81_8C_F8,
            Self::Emerald => 0x34_D3_99,
            Self::Amber => 0xFB_BF_24,
            Self::Rose => 0xFB_71_85,
            Self::Violet => 0xA7_8B_FA,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ShareDisplayMode {
    #[default]
    Mirror,
    Extend,
}

impl ShareDisplayMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Mirror => "mirror",
            Self::Extend => "extend",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "mirror" => Some(Self::Mirror),
            "extend" => Some(Self::Extend),
            _ => None,
        }
    }
}

/// Alias for [`VeloxSettings`] supporting callers referring to `AppSettings`.
pub type AppSettings = VeloxSettings;

/// Persistent shared Host + Client settings stored atomically as JSON (`settings.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VeloxSettings {
    // Host settings
    pub host_fps: u8,
    pub host_max_bitrate_kbps: u32,
    pub host_resolution_mode: ResolutionMode,
    pub host_display_index: u8,
    pub host_audio_enabled: bool,
    pub host_audio_exclude_process: Option<String>,
    pub host_fec_enabled: bool,
    pub auto_start_windows: bool,
    pub start_minimized: bool,
    pub close_to_tray: bool,
    pub host_allow_public_wan: bool,

    // Client settings
    pub client_graphics_engine: GraphicsEngine,
    pub client_windowed_default: bool,
    pub client_vsync: bool,
    pub client_immersive_default: bool,
    pub client_show_overlay_button: bool,
    pub client_show_stats_hud: bool,
    pub client_relative_mouse_default: bool,
    pub client_fec_enabled: bool,

    // Parsec-style globally-unique user tag (`Username#12345`)
    #[serde(default)]
    pub user_name: Option<String>,
    #[serde(default)]
    pub user_tag_code: Option<String>,
    #[serde(default)]
    pub retired_tags: Vec<String>,

    // Human-readable customizable device name & host availability toggle
    #[serde(default)]
    pub device_name: String,
    #[serde(default = "default_true")]
    pub host_accepting_connections: bool,

    // Software KVM edge-crossing configuration
    #[serde(default)]
    pub kvm_edge: KvmEdge,
    #[serde(default)]
    pub kvm_target_velox_id: Option<String>,
    #[serde(default = "default_kvm_edge_resistance_ms")]
    pub kvm_edge_resistance_ms: u16,
    #[serde(default = "default_kvm_arrival_guard_ms")]
    pub kvm_arrival_guard_ms: u16,
    #[serde(default = "default_true")]
    pub kvm_jump_hotkey_enabled: bool,

    // Global Cloud Signaling (zero-knowledge HTTPS directory & rendezvous)
    #[serde(default = "default_true")]
    pub cloud_signaling_enabled: bool,
    #[serde(default)]
    pub cloud_signaling_url: Option<String>,

    // Wave 1 (v0.20.0): Multi-client, Privacy Mode, 4:4:4 Chroma, 120 FPS & E2E UDP Relay
    #[serde(default = "default_host_max_clients")]
    pub host_max_clients: u8,
    #[serde(default)]
    pub host_privacy_mode_default: bool,
    #[serde(default)]
    pub client_chroma_mode: ChromaMode,
    #[serde(default = "default_client_target_fps")]
    pub client_target_fps: u16,
    #[serde(default)]
    pub relay_server: Option<String>,

    // UI language chosen during installation (or in Impostazioni → Lingua).
    #[serde(default)]
    pub ui_language: crate::i18n::UiLanguage,

    // Visual theme, surface style, and accent color preferences.
    #[serde(default)]
    pub ui_theme_mode: UiThemeMode,
    #[serde(default)]
    pub ui_style_mode: UiStyleMode,
    #[serde(default)]
    pub ui_accent_color: UiAccentColor,

    // Fase B intelligence & phone-link preferences.
    #[serde(default = "default_true")]
    pub auto_otp_copy: bool,
    #[serde(default = "default_true")]
    pub call_pause_media: bool,
    #[serde(default = "default_true")]
    pub battery_alerts_enabled: bool,
    #[serde(default)]
    pub follow_phone_dnd: bool,
    #[serde(default)]
    pub notchie_enabled: bool,
    #[serde(default)]
    pub muted_notification_apps: Vec<String>,

    // v0.26.0 Companion V3, Display Share Mode & VeloxDrive preferences.
    #[serde(default)]
    pub share_display_mode: ShareDisplayMode,
    #[serde(default = "default_true")]
    pub pc_to_phone_notifications: bool,
    #[serde(default)]
    pub near_lock_on_phone_disconnect: bool,
    #[serde(default)]
    pub velox_drive_enabled: bool,
    #[serde(default = "default_true")]
    pub velox_drive_auto_sync: bool,
    #[serde(default)]
    pub favorite_device_ids: Vec<String>,
}

impl Default for VeloxSettings {
    fn default() -> Self {
        Self {
            host_fps: 60,
            host_max_bitrate_kbps: 25_000,
            host_resolution_mode: ResolutionMode::KeepHost,
            host_display_index: 0,
            host_audio_enabled: true,
            host_audio_exclude_process: None,
            host_fec_enabled: false,
            auto_start_windows: true,
            start_minimized: false,
            close_to_tray: false,
            host_allow_public_wan: false,
            client_graphics_engine: GraphicsEngine::DirectX11,
            client_windowed_default: true,
            client_vsync: false,
            client_immersive_default: true,
            client_show_overlay_button: true,
            client_show_stats_hud: false,
            client_relative_mouse_default: false,
            client_fec_enabled: false,
            user_name: None,
            user_tag_code: None,
            retired_tags: Vec::new(),
            device_name: String::new(),
            host_accepting_connections: true,
            kvm_edge: KvmEdge::Off,
            kvm_target_velox_id: None,
            kvm_edge_resistance_ms: DEFAULT_KVM_EDGE_RESISTANCE_MS,
            kvm_arrival_guard_ms: DEFAULT_KVM_ARRIVAL_GUARD_MS,
            kvm_jump_hotkey_enabled: true,
            cloud_signaling_enabled: true,
            cloud_signaling_url: None,
            host_max_clients: DEFAULT_HOST_MAX_CLIENTS,
            host_privacy_mode_default: false,
            client_chroma_mode: ChromaMode::Standard420,
            client_target_fps: DEFAULT_CLIENT_TARGET_FPS,
            relay_server: None,
            ui_language: crate::i18n::UiLanguage::Italian,
            ui_theme_mode: UiThemeMode::Dark,
            ui_style_mode: UiStyleMode::Glass,
            ui_accent_color: UiAccentColor::Sky,
            auto_otp_copy: true,
            call_pause_media: true,
            battery_alerts_enabled: true,
            follow_phone_dnd: false,
            notchie_enabled: false,
            muted_notification_apps: Vec::new(),
            share_display_mode: ShareDisplayMode::Mirror,
            pc_to_phone_notifications: true,
            near_lock_on_phone_disconnect: false,
            velox_drive_enabled: false,
            velox_drive_auto_sync: true,
            favorite_device_ids: Vec::new(),
        }
    }
}

/// Returns `true` for control, Unicode Bidi override/isolate, or invisible spoofing characters.
pub(crate) fn is_forbidden_display_char(c: char) -> bool {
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

/// Sanitizes a human-readable device name: removes control/Bidi/invisible chars, collapses
/// consecutive whitespace to single spaces, trims edges, and caps at 32 printable Unicode chars.
pub fn sanitize_device_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_DEVICE_NAME_CHARS * 4));
    let mut char_count = 0usize;
    let mut last_was_space = false;

    for ch in raw.chars() {
        if ch == '\t' || (!is_forbidden_display_char(ch) && ch.is_whitespace()) {
            if !out.is_empty() && !last_was_space {
                if char_count >= MAX_DEVICE_NAME_CHARS {
                    break;
                }
                out.push(' ');
                char_count += 1;
                last_was_space = true;
            }
            continue;
        }
        if is_forbidden_display_char(ch) {
            continue;
        }
        if char_count >= MAX_DEVICE_NAME_CHARS {
            break;
        }
        out.push(ch);
        char_count += 1;
        last_was_space = false;
    }

    while out.ends_with(' ') {
        out.pop();
    }
    out
}

fn sanitize_tag_code(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.len() == USER_TAG_DIGITS && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

fn sanitize_retired_tags(raw: &[String]) -> Vec<String> {
    let mut cleaned: Vec<String> = Vec::with_capacity(raw.len().min(MAX_RETIRED_TAGS));
    let mut seen: HashSet<String> = HashSet::new();
    for entry in raw.iter().rev() {
        if let Some((user, code)) = parse_user_tag(entry) {
            let canonical = format_user_tag(&user, &code);
            let lower = canonical.to_ascii_lowercase();
            if seen.insert(lower) {
                cleaned.push(canonical);
                if cleaned.len() >= MAX_RETIRED_TAGS {
                    break;
                }
            }
        }
    }
    cleaned.reverse();
    cleaned
}

/// Sanitizes a muted notification app name: strips control/Bidi/invisible characters,
/// collapses internal whitespace, trims edges, and caps at 64 UTF-8 bytes.
pub fn sanitize_muted_notification_app(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len().min(MAX_MUTED_NOTIFICATION_APP_BYTES));
    let mut last_was_space = false;

    for ch in raw.chars() {
        if ch == '\t' || (!is_forbidden_display_char(ch) && ch.is_whitespace()) {
            if !out.is_empty() && !last_was_space {
                if out.len() + 1 > MAX_MUTED_NOTIFICATION_APP_BYTES {
                    break;
                }
                out.push(' ');
                last_was_space = true;
            }
            continue;
        }
        if is_forbidden_display_char(ch) {
            continue;
        }
        if out.len() + ch.len_utf8() > MAX_MUTED_NOTIFICATION_APP_BYTES {
            break;
        }
        out.push(ch);
        last_was_space = false;
    }

    while out.ends_with(' ') {
        out.pop();
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn sanitize_muted_notification_apps(raw: &[String]) -> Vec<String> {
    let mut cleaned = Vec::with_capacity(raw.len().min(MAX_MUTED_NOTIFICATION_APPS));
    let mut seen: HashSet<String> = HashSet::new();
    for entry in raw {
        if let Some(clean) = sanitize_muted_notification_app(entry) {
            let key = clean.to_lowercase();
            if seen.insert(key) {
                cleaned.push(clean);
                if cleaned.len() >= MAX_MUTED_NOTIFICATION_APPS {
                    break;
                }
            }
        }
    }
    cleaned
}

/// Sanitizes a favorite device identifier (`VLX-...`, `INV-...`, tag, or peer key):
/// strips control/Bidi/invisible characters, collapses internal whitespace, trims edges,
/// and caps at 96 UTF-8 bytes.
pub fn sanitize_favorite_device_id(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len().min(MAX_FAVORITE_DEVICE_ID_BYTES));
    let mut last_was_space = false;

    for ch in raw.chars() {
        if ch == '\t' || (!is_forbidden_display_char(ch) && ch.is_whitespace()) {
            if !out.is_empty() && !last_was_space {
                if out.len() + 1 > MAX_FAVORITE_DEVICE_ID_BYTES {
                    break;
                }
                out.push(' ');
                last_was_space = true;
            }
            continue;
        }
        if is_forbidden_display_char(ch) {
            continue;
        }
        if out.len() + ch.len_utf8() > MAX_FAVORITE_DEVICE_ID_BYTES {
            break;
        }
        out.push(ch);
        last_was_space = false;
    }

    while out.ends_with(' ') {
        out.pop();
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn sanitize_favorite_device_ids(raw: &[String]) -> Vec<String> {
    let mut cleaned = Vec::with_capacity(raw.len().min(MAX_FAVORITE_DEVICES));
    let mut seen: HashSet<String> = HashSet::new();
    for entry in raw {
        if let Some(clean) = sanitize_favorite_device_id(entry) {
            let key = clean.to_lowercase();
            if seen.insert(key) {
                cleaned.push(clean);
                if cleaned.len() >= MAX_FAVORITE_DEVICES {
                    break;
                }
            }
        }
    }
    cleaned
}

/// Validates and sanitizes an optional process name excluded from host loopback audio
/// (max 64 printable ASCII characters; rejects `/`, `\`, `..`, and control characters).
pub fn sanitize_audio_exclude_process(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_AUDIO_EXCLUDE_PROCESS_BYTES {
        return None;
    }
    if trimmed.contains("..") {
        return None;
    }
    if !trimmed
        .bytes()
        .all(|b| (0x20..=0x7E).contains(&b) && b != b'/' && b != b'\\')
    {
        return None;
    }
    Some(trimmed.to_owned())
}

/// Validates and sanitizes an optional target Velox ID for software KVM edge-crossing
/// (ASCII `[A-Za-z0-9-]`, 1..=32 bytes; rejects any control characters even at edges).
pub fn sanitize_kvm_target_velox_id(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    if raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_KVM_TARGET_ID_BYTES {
        return None;
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return None;
    }
    Some(trimmed.to_owned())
}

/// Validates and sanitizes an optional custom Cloud Signaling HTTPS base URL.
/// Accepts only `https://<host>[:port][/path]` (max 256 bytes, strips trailing `/`,
/// normalizes scheme to lowercase `https://`, rejects control/whitespace/`?`/`#`/`@`/`\`).
pub fn sanitize_cloud_signaling_url(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    if raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.len() <= 8 || trimmed.len() > MAX_CLOUD_SIGNALING_URL_BYTES {
        return None;
    }
    let scheme = trimmed.get(..8)?;
    if !scheme.eq_ignore_ascii_case("https://") {
        return None;
    }
    let rest = trimmed.get(8..)?;
    if !is_valid_cloud_url_rest(rest) {
        return None;
    }
    Some(format!("https://{rest}"))
}

fn is_valid_cloud_url_rest(rest: &str) -> bool {
    if rest.is_empty()
        || !rest.bytes().all(|b| {
            (0x21..=0x7E).contains(&b) && !matches!(b, b'?' | b'#' | b'@' | b'\\' | b'"' | b'<' | b'>')
        })
        || rest.contains("..")
    {
        return false;
    }
    let authority = rest.split('/').next().unwrap_or("");
    !authority.is_empty() && !authority.starts_with('.') && !authority.starts_with(':')
}

/// Validates and sanitizes an optional `host:port` E2E UDP relay server endpoint.
/// Accepts IPv4 (`1.2.3.4:47988`), bracketed IPv6 (`[::1]:47988`), or DNS hostname
/// (`relay.example.com:47988`) with non-zero port and zero control/whitespace/URI chars.
pub fn sanitize_relay_server(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    if raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.len() < 3 || trimmed.len() > MAX_RELAY_SERVER_BYTES {
        return None;
    }
    if !trimmed.bytes().all(|b| {
        (0x21..=0x7E).contains(&b) && !matches!(b, b'/' | b'?' | b'#' | b'@' | b'\\' | b'"')
    }) {
        return None;
    }
    if let Ok(sock) = trimmed.parse::<std::net::SocketAddr>() {
        return (sock.port() > 0).then(|| trimmed.to_owned());
    }
    let (host, port_str) = trimmed.rsplit_once(':')?;
    if host.is_empty()
        || host.len() > 253
        || host.starts_with('.')
        || host.ends_with('.')
        || host.starts_with('-')
        || host.ends_with('-')
        || host.contains("..")
        || host.contains(':')
        || host.contains('[')
        || host.contains(']')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        || !host.bytes().any(|b| b.is_ascii_alphanumeric())
    {
        return None;
    }
    let port = port_str.parse::<u16>().ok()?;
    if port == 0 {
        return None;
    }
    Some(format!("{host}:{port}"))
}

/// Normalizes `client_target_fps` to the supported discrete values (`60` or `120`).
pub const fn sanitize_client_target_fps(fps: u16) -> u16 {
    if fps == 120 {
        120
    } else {
        60
    }
}

impl VeloxSettings {
    /// Clamps numeric fields to safe bounds and sanitizes optional string fields in place.
    pub fn sanitize(&mut self) {
        self.host_fps = self.host_fps.clamp(MIN_HOST_FPS, MAX_HOST_FPS);
        self.host_max_bitrate_kbps = self
            .host_max_bitrate_kbps
            .clamp(MIN_HOST_BITRATE_KBPS, MAX_HOST_BITRATE_KBPS);
        self.host_display_index = self.host_display_index.min(MAX_DISPLAY_INDEX);
        self.host_audio_exclude_process =
            sanitize_audio_exclude_process(self.host_audio_exclude_process.as_deref());
        self.user_name = self
            .user_name
            .as_deref()
            .and_then(|u| validate_username(u).ok());
        self.user_tag_code = sanitize_tag_code(self.user_tag_code.as_deref());
        self.retired_tags = sanitize_retired_tags(&self.retired_tags);
        self.device_name = sanitize_device_name(&self.device_name);
        self.kvm_target_velox_id =
            sanitize_kvm_target_velox_id(self.kvm_target_velox_id.as_deref());
        self.kvm_edge_resistance_ms = self.kvm_edge_resistance_ms.min(MAX_KVM_EDGE_RESISTANCE_MS);
        self.kvm_arrival_guard_ms = self.kvm_arrival_guard_ms.min(MAX_KVM_ARRIVAL_GUARD_MS);
        self.cloud_signaling_url =
            sanitize_cloud_signaling_url(self.cloud_signaling_url.as_deref());
        self.host_max_clients = self
            .host_max_clients
            .clamp(MIN_HOST_MAX_CLIENTS, MAX_HOST_MAX_CLIENTS);
        self.client_target_fps = sanitize_client_target_fps(self.client_target_fps);
        self.relay_server = sanitize_relay_server(self.relay_server.as_deref());
        self.muted_notification_apps =
            sanitize_muted_notification_apps(&self.muted_notification_apps);
        self.favorite_device_ids = sanitize_favorite_device_ids(&self.favorite_device_ids);
    }

    /// Returns `true` if `device_id` is marked as a favorite (case-insensitive).
    pub fn is_device_favorite(&self, device_id: &str) -> bool {
        let Some(target) = sanitize_favorite_device_id(device_id) else {
            return false;
        };
        let target_lower = target.to_lowercase();
        self.favorite_device_ids.iter().any(|entry| {
            sanitize_favorite_device_id(entry)
                .is_some_and(|clean| clean.to_lowercase() == target_lower)
        })
    }

    /// Toggles favorite state for `device_id` in `favorite_device_ids`, enforcing sanitization,
    /// case-insensitive deduplication, and the 64-entry cap.
    ///
    /// Returns `true` if the device is now favorited, or `false` if removed (or empty/invalid).
    pub fn toggle_favorite_device(&mut self, device_id: &str) -> bool {
        let Some(clean) = sanitize_favorite_device_id(device_id) else {
            return false;
        };
        self.favorite_device_ids = sanitize_favorite_device_ids(&self.favorite_device_ids);
        let target_lower = clean.to_lowercase();
        let prev_len = self.favorite_device_ids.len();
        self.favorite_device_ids
            .retain(|entry| entry.to_lowercase() != target_lower);
        if self.favorite_device_ids.len() < prev_len {
            return false;
        }
        if self.favorite_device_ids.len() >= MAX_FAVORITE_DEVICES {
            let excess = self.favorite_device_ids.len() + 1 - MAX_FAVORITE_DEVICES;
            self.favorite_device_ids.drain(..excess);
        }
        self.favorite_device_ids.push(clean);
        true
    }

    /// Returns `true` if notifications from `app_name` are currently muted (case-insensitive).
    pub fn is_notification_app_muted(&self, app_name: &str) -> bool {
        let Some(target) = sanitize_muted_notification_app(app_name) else {
            return false;
        };
        let target_lower = target.to_lowercase();
        self.muted_notification_apps.iter().any(|entry| {
            sanitize_muted_notification_app(entry)
                .is_some_and(|clean| clean.to_lowercase() == target_lower)
        })
    }

    /// Toggles mute state for `app_name` in `muted_notification_apps`, enforcing sanitization,
    /// case-insensitive deduplication, and the 64-entry cap.
    ///
    /// Returns `true` if the app is now muted, or `false` if unmuted (or if `app_name` is empty).
    pub fn toggle_muted_notification_app(&mut self, app_name: &str) -> bool {
        let Some(clean) = sanitize_muted_notification_app(app_name) else {
            return false;
        };
        self.muted_notification_apps =
            sanitize_muted_notification_apps(&self.muted_notification_apps);
        let target_lower = clean.to_lowercase();
        let prev_len = self.muted_notification_apps.len();
        self.muted_notification_apps
            .retain(|entry| entry.to_lowercase() != target_lower);
        if self.muted_notification_apps.len() < prev_len {
            return false;
        }
        if self.muted_notification_apps.len() >= MAX_MUTED_NOTIFICATION_APPS {
            let excess = self.muted_notification_apps.len() + 1 - MAX_MUTED_NOTIFICATION_APPS;
            self.muted_notification_apps.drain(..excess);
        }
        self.muted_notification_apps.push(clean);
        true
    }

    /// Returns the effective Cloud Signaling HTTPS base URL, or `None` when disabled.
    /// Uses a validated custom `https://...` URL when present, otherwise falls back to
    /// [`crate::cloud_signaling::DEFAULT_CLOUD_SIGNALING_URL`].
    pub fn effective_cloud_signaling_url(&self) -> Option<&str> {
        if !self.cloud_signaling_enabled {
            return None;
        }
        if let Some(raw) = self.cloud_signaling_url.as_deref() {
            if !raw.chars().any(char::is_control) {
                let trimmed = raw.trim().trim_end_matches('/');
                if trimmed.len() <= MAX_CLOUD_SIGNALING_URL_BYTES
                    && trimmed
                        .strip_prefix("https://")
                        .is_some_and(is_valid_cloud_url_rest)
                {
                    return Some(trimmed);
                }
            }
        }
        Some(crate::cloud_signaling::DEFAULT_CLOUD_SIGNALING_URL)
    }

    /// Returns the effective sanitized device name, falling back to `os_fallback` when
    /// `device_name` is empty, and to `"Velox PC"` if both are empty.
    pub fn effective_device_name(&self, os_fallback: &str) -> String {
        let custom = sanitize_device_name(&self.device_name);
        if !custom.is_empty() {
            return custom;
        }
        let fallback = sanitize_device_name(os_fallback);
        if !fallback.is_empty() {
            return fallback;
        }
        "Velox PC".to_owned()
    }

    pub fn sanitized(mut self) -> Self {
        self.sanitize();
        self
    }

    /// Returns the active Parsec-style user tag (`"Username#12345"`) when both
    /// `user_name` and `user_tag_code` are present and valid.
    pub fn current_user_tag(&self) -> Option<String> {
        let name = self
            .user_name
            .as_deref()
            .and_then(|u| validate_username(u).ok())?;
        let code = sanitize_tag_code(self.user_tag_code.as_deref())?;
        Some(format_user_tag(&name, &code))
    }

    fn push_retired_tag(&mut self, tag: String) {
        let Some((u, c)) = parse_user_tag(&tag) else {
            return;
        };
        let canonical = format_user_tag(&u, &c);
        self.retired_tags
            .retain(|existing| !existing.eq_ignore_ascii_case(&canonical));
        self.retired_tags.push(canonical);
        if self.retired_tags.len() > MAX_RETIRED_TAGS {
            let excess = self.retired_tags.len() - MAX_RETIRED_TAGS;
            self.retired_tags.drain(..excess);
        }
    }

    fn retired_codes(&self) -> Vec<String> {
        self.retired_tags
            .iter()
            .filter_map(|t| parse_user_tag(t).map(|(_, c)| c))
            .collect()
    }

    /// Initializes `user_name` and/or `user_tag_code` if missing or invalid, avoiding
    /// collisions with `avoid_tags` and `retired_tags`. Returns `true` if modified.
    pub fn ensure_user_tag(
        &mut self,
        cert_sha256: &str,
        fallback_username: &str,
        avoid_tags: &[String],
    ) -> bool {
        let mut modified = false;
        let valid_name = match self
            .user_name
            .as_deref()
            .and_then(|u| validate_username(u).ok())
        {
            Some(valid) => {
                if self.user_name.as_deref() != Some(valid.as_str()) {
                    self.user_name = Some(valid.clone());
                    modified = true;
                }
                valid
            }
            None => {
                let fresh = sanitize_username(fallback_username);
                self.user_name = Some(fresh.clone());
                modified = true;
                fresh
            }
        };

        let valid_code = sanitize_tag_code(self.user_tag_code.as_deref());
        match valid_code {
            Some(code) => {
                if self.user_tag_code.as_deref() != Some(code.as_str()) {
                    self.user_tag_code = Some(code);
                    modified = true;
                }
            }
            None => {
                let mut combined_avoid_tags: Vec<String> =
                    Vec::with_capacity(avoid_tags.len() + self.retired_tags.len());
                combined_avoid_tags.extend(avoid_tags.iter().cloned());
                combined_avoid_tags.extend(self.retired_tags.iter().cloned());
                let avoid_codes = self.retired_codes();
                let code = generate_unique_discriminator(
                    cert_sha256,
                    &valid_name,
                    &combined_avoid_tags,
                    &avoid_codes,
                );
                self.user_tag_code = Some(code);
                modified = true;
            }
        }
        modified
    }

    /// Validates and updates the username. Retires the previous `old_name#old_code` into
    /// `retired_tags` (capped at 32) when the username changes, keeping `old_code` ONLY if
    /// `new_username#old_code` does not collide with `avoid_tags`/`retired_tags`; otherwise
    /// generates a brand-new non-repeating 5-digit discriminator.
    pub fn set_username(
        &mut self,
        new_username: &str,
        cert_sha256: &str,
        avoid_tags: &[String],
    ) -> Result<String, String> {
        let validated = validate_username(new_username)?;
        let prev_name = self
            .user_name
            .as_deref()
            .and_then(|u| validate_username(u).ok());
        let prev_code = sanitize_tag_code(self.user_tag_code.as_deref());

        let final_code = match (prev_name, prev_code) {
            (Some(old_name), Some(old_code)) if old_name == validated => old_code,
            (Some(old_name), Some(old_code)) if old_name.eq_ignore_ascii_case(&validated) => {
                let candidate = format_user_tag(&validated, &old_code);
                let collides = avoid_tags
                    .iter()
                    .any(|t| t.trim().eq_ignore_ascii_case(&candidate));
                if collides {
                    self.push_retired_tag(format_user_tag(&old_name, &old_code));
                    let mut combined_avoid_tags = avoid_tags.to_vec();
                    combined_avoid_tags.extend(self.retired_tags.iter().cloned());
                    let avoid_codes = self.retired_codes();
                    generate_unique_discriminator(
                        cert_sha256,
                        &validated,
                        &combined_avoid_tags,
                        &avoid_codes,
                    )
                } else {
                    old_code
                }
            }
            (Some(old_name), Some(old_code)) => {
                self.push_retired_tag(format_user_tag(&old_name, &old_code));
                let candidate = format_user_tag(&validated, &old_code);
                let collides = avoid_tags
                    .iter()
                    .chain(self.retired_tags.iter())
                    .any(|t| t.trim().eq_ignore_ascii_case(&candidate));
                if collides {
                    let mut combined_avoid_tags = avoid_tags.to_vec();
                    combined_avoid_tags.extend(self.retired_tags.iter().cloned());
                    let avoid_codes = self.retired_codes();
                    generate_unique_discriminator(
                        cert_sha256,
                        &validated,
                        &combined_avoid_tags,
                        &avoid_codes,
                    )
                } else {
                    old_code
                }
            }
            _ => {
                let mut combined_avoid_tags = avoid_tags.to_vec();
                combined_avoid_tags.extend(self.retired_tags.iter().cloned());
                let avoid_codes = self.retired_codes();
                generate_unique_discriminator(
                    cert_sha256,
                    &validated,
                    &combined_avoid_tags,
                    &avoid_codes,
                )
            }
        };

        self.user_name = Some(validated.clone());
        self.user_tag_code = Some(final_code.clone());
        Ok(format_user_tag(&validated, &final_code))
    }

    /// Adopts a globally-unique tag assigned by `velox-signaling` after resolving a collision,
    /// retiring the previous local tag into `retired_tags`. Returns `true` if modified.
    pub fn adopt_server_assigned_tag(&mut self, assigned_tag: &str) -> bool {
        let Some((new_name, new_code)) = parse_user_tag(assigned_tag) else {
            return false;
        };
        let new_full = format_user_tag(&new_name, &new_code);
        if let Some(prev_full) = self.current_user_tag() {
            if prev_full == new_full {
                return false;
            }
            if !prev_full.eq_ignore_ascii_case(&new_full) {
                self.push_retired_tag(prev_full);
            }
        }
        self.user_name = Some(new_name);
        self.user_tag_code = Some(new_code);
        true
    }

    /// Loads settings from JSON, falling back to `VeloxSettings::default()` if the file is
    /// missing, exceeds 32 KiB, or contains invalid JSON. Unknown fields are ignored.
    pub fn load(path: &Path) -> Self {
        let Ok(file) = std::fs::File::open(path) else {
            return Self::default();
        };
        if file
            .metadata()
            .is_ok_and(|meta| meta.len() > MAX_SETTINGS_FILE_BYTES as u64)
        {
            tracing::warn!(path = %path.display(), "ignoring oversized settings.json");
            return Self::default();
        }
        let mut raw = Vec::new();
        let mut limited = file.take((MAX_SETTINGS_FILE_BYTES + 1) as u64);
        if limited.read_to_end(&mut raw).is_err() || raw.len() > MAX_SETTINGS_FILE_BYTES {
            tracing::warn!(path = %path.display(), "failed to read settings.json within cap");
            return Self::default();
        }
        let Ok(text) = std::str::from_utf8(&raw) else {
            tracing::warn!(path = %path.display(), "settings.json contains invalid UTF-8");
            return Self::default();
        };
        match parse_settings_json(text) {
            Ok(settings) => settings,
            Err(err) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %err,
                    "ignoring corrupt settings.json"
                );
                Self::default()
            }
        }
    }

    /// Serializes sanitized settings to a human-readable JSON string without external crates.
    pub fn to_json_string(&self) -> String {
        serialize_settings_json(&self.clone().sanitized())
    }

    /// Parses settings from JSON text, ignoring unknown fields and sanitizing all values.
    pub fn from_json_str(input: &str) -> Result<Self, String> {
        parse_settings_json(input)
    }

    /// Atomically writes sanitized settings JSON using a temp file + `sync_all` + rename.
    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        let clean = self.clone().sanitized();
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create settings directory: {e}"))?;
        }
        let json = serialize_settings_json(&clean);
        write_file_atomic(path, json.as_bytes())
            .map_err(|e| format!("failed to save settings atomically: {e}"))
    }
}

fn write_and_sync_tmp(tmp_path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;

    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    let mut file = opts.open(tmp_path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

pub(crate) fn write_file_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let pid = std::process::id();
    let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = match path.file_name().and_then(|n| n.to_str()) {
        Some(name) => format!("{name}.{pid}.{seq}.tmp"),
        None => format!("velox_settings.{pid}.{seq}.tmp"),
    };
    let tmp_path = path.with_file_name(tmp_name);

    if let Err(err) = write_and_sync_tmp(&tmp_path, bytes) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

// --- Zero-dependency safe JSON serializer & RFC 8259 parser ---

pub(crate) fn push_json_escaped(out: &mut String, input: &str) {
    out.push('"');
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn serialize_settings_json(s: &VeloxSettings) -> String {
    let mut out = String::with_capacity(512);
    out.push_str("{\n");
    let _ = writeln!(&mut out, "  \"version\": 1,");
    let _ = writeln!(&mut out, "  \"host_fps\": {},", s.host_fps);
    let _ = writeln!(
        &mut out,
        "  \"host_max_bitrate_kbps\": {},",
        s.host_max_bitrate_kbps
    );
    out.push_str("  \"host_resolution_mode\": ");
    push_json_escaped(&mut out, s.host_resolution_mode.as_str());
    out.push_str(",\n");
    let _ = writeln!(
        &mut out,
        "  \"host_display_index\": {},",
        s.host_display_index
    );
    let _ = writeln!(
        &mut out,
        "  \"host_audio_enabled\": {},",
        s.host_audio_enabled
    );
    out.push_str("  \"host_audio_exclude_process\": ");
    match s.host_audio_exclude_process.as_deref() {
        Some(proc_name) => push_json_escaped(&mut out, proc_name),
        None => out.push_str("null"),
    }
    out.push_str(",\n");
    let _ = writeln!(&mut out, "  \"host_fec_enabled\": {},", s.host_fec_enabled);
    let _ = writeln!(
        &mut out,
        "  \"auto_start_windows\": {},",
        s.auto_start_windows
    );
    let _ = writeln!(&mut out, "  \"start_minimized\": {},", s.start_minimized);
    let _ = writeln!(&mut out, "  \"close_to_tray\": {},", s.close_to_tray);
    let _ = writeln!(
        &mut out,
        "  \"host_allow_public_wan\": {},",
        s.host_allow_public_wan
    );
    out.push_str("  \"client_graphics_engine\": ");
    push_json_escaped(&mut out, s.client_graphics_engine.as_str());
    out.push_str(",\n");
    out.push_str("  \"ui_language\": ");
    push_json_escaped(&mut out, s.ui_language.as_code());
    out.push_str(",\n");
    let _ = writeln!(
        &mut out,
        "  \"client_windowed_default\": {},",
        s.client_windowed_default
    );
    let _ = writeln!(&mut out, "  \"client_vsync\": {},", s.client_vsync);
    let _ = writeln!(
        &mut out,
        "  \"client_immersive_default\": {},",
        s.client_immersive_default
    );
    let _ = writeln!(
        &mut out,
        "  \"client_show_overlay_button\": {},",
        s.client_show_overlay_button
    );
    let _ = writeln!(
        &mut out,
        "  \"client_show_stats_hud\": {},",
        s.client_show_stats_hud
    );
    let _ = writeln!(
        &mut out,
        "  \"client_relative_mouse_default\": {},",
        s.client_relative_mouse_default
    );
    let _ = writeln!(
        &mut out,
        "  \"client_fec_enabled\": {},",
        s.client_fec_enabled
    );
    out.push_str("  \"user_name\": ");
    match s.user_name.as_deref() {
        Some(name) => push_json_escaped(&mut out, name),
        None => out.push_str("null"),
    }
    out.push_str(",\n");
    out.push_str("  \"user_tag_code\": ");
    match s.user_tag_code.as_deref() {
        Some(code) => push_json_escaped(&mut out, code),
        None => out.push_str("null"),
    }
    out.push_str(",\n");
    out.push_str("  \"retired_tags\": [");
    for (idx, tag) in s.retired_tags.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        push_json_escaped(&mut out, tag);
    }
    out.push_str("],\n");
    out.push_str("  \"device_name\": ");
    push_json_escaped(&mut out, &s.device_name);
    out.push_str(",\n");
    let _ = writeln!(
        &mut out,
        "  \"host_accepting_connections\": {},",
        s.host_accepting_connections
    );
    out.push_str("  \"kvm_edge\": ");
    push_json_escaped(&mut out, s.kvm_edge.as_str());
    out.push_str(",\n");
    out.push_str("  \"kvm_target_velox_id\": ");
    match s.kvm_target_velox_id.as_deref() {
        Some(target_id) => push_json_escaped(&mut out, target_id),
        None => out.push_str("null"),
    }
    out.push_str(",\n");
    let _ = writeln!(
        &mut out,
        "  \"kvm_edge_resistance_ms\": {},",
        s.kvm_edge_resistance_ms
    );
    let _ = writeln!(
        &mut out,
        "  \"kvm_arrival_guard_ms\": {},",
        s.kvm_arrival_guard_ms
    );
    let _ = writeln!(
        &mut out,
        "  \"kvm_jump_hotkey_enabled\": {},",
        s.kvm_jump_hotkey_enabled
    );
    let _ = writeln!(
        &mut out,
        "  \"cloud_signaling_enabled\": {},",
        s.cloud_signaling_enabled
    );
    out.push_str("  \"cloud_signaling_url\": ");
    match s.cloud_signaling_url.as_deref() {
        Some(url) => push_json_escaped(&mut out, url),
        None => out.push_str("null"),
    }
    out.push_str(",\n");
    let _ = writeln!(&mut out, "  \"host_max_clients\": {},", s.host_max_clients);
    let _ = writeln!(
        &mut out,
        "  \"host_privacy_mode_default\": {},",
        s.host_privacy_mode_default
    );
    out.push_str("  \"client_chroma_mode\": ");
    push_json_escaped(&mut out, s.client_chroma_mode.as_str());
    out.push_str(",\n");
    let _ = writeln!(
        &mut out,
        "  \"client_target_fps\": {},",
        s.client_target_fps
    );
    out.push_str("  \"relay_server\": ");
    match s.relay_server.as_deref() {
        Some(relay) => push_json_escaped(&mut out, relay),
        None => out.push_str("null"),
    }
    out.push_str(",\n");
    out.push_str("  \"ui_theme_mode\": ");
    push_json_escaped(&mut out, s.ui_theme_mode.as_str());
    out.push_str(",\n");
    out.push_str("  \"ui_style_mode\": ");
    push_json_escaped(&mut out, s.ui_style_mode.as_str());
    out.push_str(",\n");
    out.push_str("  \"ui_accent_color\": ");
    push_json_escaped(&mut out, s.ui_accent_color.as_str());
    out.push_str(",\n");
    let _ = writeln!(&mut out, "  \"auto_otp_copy\": {},", s.auto_otp_copy);
    let _ = writeln!(&mut out, "  \"call_pause_media\": {},", s.call_pause_media);
    let _ = writeln!(
        &mut out,
        "  \"battery_alerts_enabled\": {},",
        s.battery_alerts_enabled
    );
    let _ = writeln!(&mut out, "  \"follow_phone_dnd\": {},", s.follow_phone_dnd);
    let _ = writeln!(&mut out, "  \"notchie_enabled\": {},", s.notchie_enabled);
    out.push_str("  \"muted_notification_apps\": [");
    for (idx, app) in s.muted_notification_apps.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        push_json_escaped(&mut out, app);
    }
    out.push_str("],\n");
    out.push_str("  \"share_display_mode\": ");
    push_json_escaped(&mut out, s.share_display_mode.as_str());
    out.push_str(",\n");
    let _ = writeln!(
        &mut out,
        "  \"pc_to_phone_notifications\": {},",
        s.pc_to_phone_notifications
    );
    let _ = writeln!(
        &mut out,
        "  \"near_lock_on_phone_disconnect\": {},",
        s.near_lock_on_phone_disconnect
    );
    let _ = writeln!(
        &mut out,
        "  \"velox_drive_enabled\": {},",
        s.velox_drive_enabled
    );
    let _ = writeln!(
        &mut out,
        "  \"velox_drive_auto_sync\": {},",
        s.velox_drive_auto_sync
    );
    out.push_str("  \"favorite_device_ids\": [");
    for (idx, fav_id) in s.favorite_device_ids.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        push_json_escaped(&mut out, fav_id);
    }
    out.push_str("]\n");
    out.push_str("}\n");
    out
}

enum JsonValue {
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

struct JsonParser<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            input,
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            if matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, String> {
        if depth > MAX_JSON_DEPTH {
            return Err("JSON nesting depth exceeded".to_owned());
        }
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(depth + 1),
            Some(b'[') => self.parse_array(depth + 1),
            Some(b'"') => self.parse_string().map(JsonValue::Str),
            Some(b't') => self.expect_literal(b"true", JsonValue::Bool(true)),
            Some(b'f') => self.expect_literal(b"false", JsonValue::Bool(false)),
            Some(b'n') => self.expect_literal(b"null", JsonValue::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            Some(other) => Err(format!("unexpected JSON token byte 0x{other:02x}")),
            None => Err("unexpected end of JSON input".to_owned()),
        }
    }

    fn expect_literal(&mut self, lit: &[u8], val: JsonValue) -> Result<JsonValue, String> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err("invalid JSON literal".to_owned())
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.pos += 1; // '{'
        let mut fields = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(fields));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err("expected string key in JSON object".to_owned());
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err("expected ':' after JSON object key".to_owned());
            }
            self.pos += 1;
            let val = self.parse_value(depth)?;
            fields.push((key, val));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(fields));
                }
                _ => return Err("expected ',' or '}' in JSON object".to_owned()),
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            let val = self.parse_value(depth)?;
            items.push(val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => return Err("expected ',' or ']' in JSON array".to_owned()),
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let slice = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| "truncated \\uXXXX escape".to_owned())?;
        let s = std::str::from_utf8(slice).map_err(|_| "invalid \\uXXXX escape".to_owned())?;
        let val =
            u16::from_str_radix(s, 16).map_err(|_| "invalid hex in \\uXXXX escape".to_owned())?;
        self.pos += 4;
        Ok(val)
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.pos += 1; // '"'
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self
                    .bytes
                    .get(self.pos)
                    .ok_or_else(|| "unterminated JSON escape".to_owned())?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{08}'),
                    b'f' => out.push('\u{0C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                return Err("unpaired high surrogate in JSON string".to_owned());
                            }
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err("invalid low surrogate in JSON string".to_owned());
                            }
                            let cp = 0x10000
                                + ((u32::from(code) - 0xD800) << 10)
                                + (u32::from(low) - 0xDC00);
                            let ch = char::from_u32(cp)
                                .ok_or_else(|| "invalid Unicode scalar value".to_owned())?;
                            out.push(ch);
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            return Err("unpaired low surrogate in JSON string".to_owned());
                        } else {
                            let ch = char::from_u32(u32::from(code))
                                .ok_or_else(|| "invalid Unicode code point".to_owned())?;
                            out.push(ch);
                        }
                    }
                    _ => return Err("unsupported JSON escape sequence".to_owned()),
                }
            } else if b < 0x20 {
                return Err("unescaped control character in JSON string".to_owned());
            } else if b < 0x80 {
                out.push(b as char);
                self.pos += 1;
            } else {
                let ch = self.input[self.pos..]
                    .chars()
                    .next()
                    .ok_or_else(|| "unexpected EOF in JSON string".to_owned())?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("unterminated JSON string".to_owned())
    }

    fn parse_number(&mut self) -> Result<JsonValue, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let digits_start = self.pos;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.pos == digits_start {
            return Err("invalid JSON number".to_owned());
        }
        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if self.peek().is_some_and(|b| b == b'e' || b == b'E') {
            is_float = true;
            self.pos += 1;
            if self.peek().is_some_and(|b| b == b'+' || b == b'-') {
                self.pos += 1;
            }
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        let raw = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid JSON number utf8".to_owned())?;
        if is_float {
            let f = raw
                .parse::<f64>()
                .map_err(|_| "invalid JSON float".to_owned())?;
            if !f.is_finite() {
                return Err("non-finite JSON float".to_owned());
            }
            Ok(JsonValue::Int(f as i64))
        } else {
            let n = raw
                .parse::<i64>()
                .map_err(|_| "JSON integer out of range".to_owned())?;
            Ok(JsonValue::Int(n))
        }
    }
}

fn parse_settings_json(input: &str) -> Result<VeloxSettings, String> {
    let mut parser = JsonParser::new(input);
    let root = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err("trailing characters after JSON root".to_owned());
    }
    let JsonValue::Object(fields) = root else {
        return Err("settings root must be a JSON object".to_owned());
    };

    let mut out = VeloxSettings::default();
    for (key, val) in fields {
        match (key.as_str(), val) {
            ("host_fps", JsonValue::Int(n)) => {
                out.host_fps = n.clamp(i64::from(MIN_HOST_FPS), i64::from(MAX_HOST_FPS)) as u8;
            }
            ("host_max_bitrate_kbps", JsonValue::Int(n)) => {
                out.host_max_bitrate_kbps = n.clamp(
                    i64::from(MIN_HOST_BITRATE_KBPS),
                    i64::from(MAX_HOST_BITRATE_KBPS),
                ) as u32;
            }
            ("host_resolution_mode", JsonValue::Str(s)) => {
                if let Some(mode) = ResolutionMode::parse_str(&s) {
                    out.host_resolution_mode = mode;
                }
            }
            ("host_display_index", JsonValue::Int(n)) => {
                out.host_display_index = n.clamp(0, i64::from(MAX_DISPLAY_INDEX)) as u8;
            }
            ("host_audio_enabled", JsonValue::Bool(b)) => out.host_audio_enabled = b,
            ("host_audio_exclude_process", JsonValue::Str(s)) => {
                out.host_audio_exclude_process = Some(s);
            }
            ("host_audio_exclude_process", JsonValue::Null) => {
                out.host_audio_exclude_process = None;
            }
            ("host_fec_enabled", JsonValue::Bool(b)) => out.host_fec_enabled = b,
            ("auto_start_windows", JsonValue::Bool(b)) => out.auto_start_windows = b,
            ("start_minimized", JsonValue::Bool(b)) => out.start_minimized = b,
            ("close_to_tray", JsonValue::Bool(b)) => out.close_to_tray = b,
            ("host_allow_public_wan", JsonValue::Bool(b)) => out.host_allow_public_wan = b,
            ("client_graphics_engine", JsonValue::Str(s)) => {
                if let Some(engine) = GraphicsEngine::parse_str(&s) {
                    out.client_graphics_engine = engine;
                }
            }
            ("ui_language", JsonValue::Str(s)) => {
                if let Some(lang) = crate::i18n::UiLanguage::parse_str(&s) {
                    out.ui_language = lang;
                }
            }
            ("client_windowed_default", JsonValue::Bool(b)) => out.client_windowed_default = b,
            ("client_vsync", JsonValue::Bool(b)) => out.client_vsync = b,
            ("client_immersive_default", JsonValue::Bool(b)) => out.client_immersive_default = b,
            ("client_show_overlay_button", JsonValue::Bool(b)) => {
                out.client_show_overlay_button = b;
            }
            ("client_show_stats_hud", JsonValue::Bool(b)) => out.client_show_stats_hud = b,
            ("client_relative_mouse_default", JsonValue::Bool(b)) => {
                out.client_relative_mouse_default = b;
            }
            ("client_fec_enabled", JsonValue::Bool(b)) => out.client_fec_enabled = b,
            ("user_name", JsonValue::Str(s)) => out.user_name = Some(s),
            ("user_name", JsonValue::Null) => out.user_name = None,
            ("user_tag_code", JsonValue::Str(s)) => out.user_tag_code = Some(s),
            ("user_tag_code", JsonValue::Null) => out.user_tag_code = None,
            ("retired_tags", JsonValue::Array(items)) => {
                out.retired_tags = items
                    .into_iter()
                    .filter_map(|v| match v {
                        JsonValue::Str(s) => Some(s),
                        _ => None,
                    })
                    .collect();
            }
            ("device_name", JsonValue::Str(s)) => out.device_name = s,
            ("device_name", JsonValue::Null) => out.device_name.clear(),
            ("host_accepting_connections", JsonValue::Bool(b)) => {
                out.host_accepting_connections = b;
            }
            ("kvm_edge", JsonValue::Str(s)) => {
                if let Some(edge) = KvmEdge::parse_str(&s) {
                    out.kvm_edge = edge;
                }
            }
            ("kvm_target_velox_id", JsonValue::Str(s)) => {
                out.kvm_target_velox_id = Some(s);
            }
            ("kvm_target_velox_id", JsonValue::Null) => {
                out.kvm_target_velox_id = None;
            }
            ("kvm_edge_resistance_ms", JsonValue::Int(n)) => {
                out.kvm_edge_resistance_ms =
                    n.clamp(0, i64::from(MAX_KVM_EDGE_RESISTANCE_MS)) as u16;
            }
            ("kvm_arrival_guard_ms", JsonValue::Int(n)) => {
                out.kvm_arrival_guard_ms =
                    n.clamp(0, i64::from(MAX_KVM_ARRIVAL_GUARD_MS)) as u16;
            }
            ("kvm_jump_hotkey_enabled", JsonValue::Bool(b)) => {
                out.kvm_jump_hotkey_enabled = b;
            }
            ("cloud_signaling_enabled", JsonValue::Bool(b)) => {
                out.cloud_signaling_enabled = b;
            }
            ("cloud_signaling_url", JsonValue::Str(s)) => {
                out.cloud_signaling_url = Some(s);
            }
            ("cloud_signaling_url", JsonValue::Null) => {
                out.cloud_signaling_url = None;
            }
            ("host_max_clients", JsonValue::Int(n)) => {
                out.host_max_clients = n.clamp(
                    i64::from(MIN_HOST_MAX_CLIENTS),
                    i64::from(MAX_HOST_MAX_CLIENTS),
                ) as u8;
            }
            ("host_privacy_mode_default", JsonValue::Bool(b)) => {
                out.host_privacy_mode_default = b;
            }
            ("client_chroma_mode", JsonValue::Str(s)) => {
                if let Some(mode) = ChromaMode::parse_str(&s) {
                    out.client_chroma_mode = mode;
                }
            }
            ("client_target_fps", JsonValue::Int(n)) => {
                let raw = n.clamp(0, i64::from(u16::MAX)) as u16;
                out.client_target_fps = sanitize_client_target_fps(raw);
            }
            ("relay_server", JsonValue::Str(s)) => {
                out.relay_server = Some(s);
            }
            ("relay_server", JsonValue::Null) => {
                out.relay_server = None;
            }
            ("ui_theme_mode", JsonValue::Str(s)) => {
                if let Some(mode) = UiThemeMode::parse_str(&s) {
                    out.ui_theme_mode = mode;
                }
            }
            ("ui_style_mode", JsonValue::Str(s)) => {
                if let Some(style) = UiStyleMode::parse_str(&s) {
                    out.ui_style_mode = style;
                }
            }
            ("ui_accent_color", JsonValue::Str(s)) => {
                if let Some(accent) = UiAccentColor::parse_str(&s) {
                    out.ui_accent_color = accent;
                }
            }
            ("auto_otp_copy", JsonValue::Bool(b)) => out.auto_otp_copy = b,
            ("call_pause_media", JsonValue::Bool(b)) => out.call_pause_media = b,
            ("battery_alerts_enabled", JsonValue::Bool(b)) => out.battery_alerts_enabled = b,
            ("follow_phone_dnd", JsonValue::Bool(b)) => out.follow_phone_dnd = b,
            ("notchie_enabled", JsonValue::Bool(b)) => out.notchie_enabled = b,
            ("muted_notification_apps", JsonValue::Array(items)) => {
                out.muted_notification_apps = items
                    .into_iter()
                    .filter_map(|v| match v {
                        JsonValue::Str(s) => Some(s),
                        _ => None,
                    })
                    .collect();
            }
            ("share_display_mode", JsonValue::Str(s)) => {
                if let Some(mode) = ShareDisplayMode::parse_str(&s) {
                    out.share_display_mode = mode;
                }
            }
            ("pc_to_phone_notifications", JsonValue::Bool(b)) => {
                out.pc_to_phone_notifications = b;
            }
            ("near_lock_on_phone_disconnect", JsonValue::Bool(b)) => {
                out.near_lock_on_phone_disconnect = b;
            }
            ("velox_drive_enabled", JsonValue::Bool(b)) => {
                out.velox_drive_enabled = b;
            }
            ("velox_drive_auto_sync", JsonValue::Bool(b)) => {
                out.velox_drive_auto_sync = b;
            }
            ("favorite_device_ids", JsonValue::Array(items)) => {
                out.favorite_device_ids = items
                    .into_iter()
                    .filter_map(|v| match v {
                        JsonValue::Str(s) => Some(s),
                        _ => None,
                    })
                    .collect();
            }
            // Ignore unknown fields (including `"version"`) and mismatched types gracefully.
            _ => {}
        }
    }

    Ok(out.sanitized())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_settings_path(tag: &str) -> std::path::PathBuf {
        let pid = std::process::id();
        let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("velox_settings_test_{tag}_{pid}_{seq}.json"))
    }

    #[test]
    fn defaults_enforce_windowed_client_and_expected_values() {
        let def = VeloxSettings::default();
        assert_eq!(def.client_graphics_engine, GraphicsEngine::DirectX11);
        assert!(def.client_windowed_default);
        assert!(!def.close_to_tray);
        assert!(!def.host_allow_public_wan);
        assert!(!def.client_vsync);
        assert!(def.client_immersive_default);
        assert!(def.client_show_overlay_button);
        assert!(!def.client_show_stats_hud);
        assert!(!def.client_relative_mouse_default);
        assert!(!def.client_fec_enabled);
        assert!(def.device_name.is_empty());
        assert!(def.host_accepting_connections);
        assert_eq!(def.kvm_edge, KvmEdge::Off);
        assert_eq!(def.kvm_target_velox_id, None);
        assert_eq!(def.kvm_edge_resistance_ms, DEFAULT_KVM_EDGE_RESISTANCE_MS);
        assert_eq!(def.kvm_arrival_guard_ms, DEFAULT_KVM_ARRIVAL_GUARD_MS);
        assert!(def.kvm_jump_hotkey_enabled);
        assert!(!def.notchie_enabled);
        assert!(def.cloud_signaling_enabled);
        assert_eq!(def.cloud_signaling_url, None);
        assert_eq!(
            def.effective_cloud_signaling_url(),
            Some(crate::cloud_signaling::DEFAULT_CLOUD_SIGNALING_URL)
        );
        assert_eq!(def.host_fps, 60);
        assert_eq!(def.host_max_bitrate_kbps, 25_000);
        assert_eq!(def.host_resolution_mode, ResolutionMode::KeepHost);
        assert_eq!(def.host_display_index, 0);
        assert!(def.host_audio_enabled);
        assert_eq!(def.host_audio_exclude_process, None);
        assert!(!def.host_fec_enabled);
        assert!(def.auto_start_windows);
        assert!(!def.start_minimized);
    }

    #[test]
    fn save_atomic_and_load_full_roundtrip() {
        let path = temp_settings_path("roundtrip");
        let custom = VeloxSettings {
            host_fps: 144,
            host_max_bitrate_kbps: 50_000,
            host_resolution_mode: ResolutionMode::MatchClient,
            host_display_index: 2,
            host_audio_enabled: false,
            host_audio_exclude_process: Some("discord.exe".to_owned()),
            host_fec_enabled: true,
            auto_start_windows: false,
            start_minimized: true,
            close_to_tray: true,
            host_allow_public_wan: true,
            client_graphics_engine: GraphicsEngine::DirectX12,
            client_windowed_default: false,
            client_vsync: true,
            client_immersive_default: false,
            client_show_overlay_button: false,
            client_show_stats_hud: true,
            client_relative_mouse_default: true,
            client_fec_enabled: true,
            user_name: Some("Alice_PC".to_owned()),
            user_tag_code: Some("12345".to_owned()),
            retired_tags: vec!["OldName#11111".to_owned(), "PrevUser#22222".to_owned()],
            device_name: "PC-Fisso-Casa".to_owned(),
            host_accepting_connections: false,
            kvm_edge: KvmEdge::Right,
            kvm_target_velox_id: Some("VLX-A1B2-C3D4".to_owned()),
            kvm_edge_resistance_ms: 120,
            kvm_arrival_guard_ms: 400,
            kvm_jump_hotkey_enabled: false,
            cloud_signaling_enabled: false,
            cloud_signaling_url: Some("https://sig.custom.example".to_owned()),
            host_max_clients: 3,
            host_privacy_mode_default: true,
            client_chroma_mode: ChromaMode::Sharp444,
            client_target_fps: 120,
            relay_server: Some("relay.velox.example:47988".to_owned()),
            ui_language: crate::i18n::UiLanguage::English,
            ui_theme_mode: UiThemeMode::Light,
            ui_style_mode: UiStyleMode::Simple,
            ui_accent_color: UiAccentColor::Emerald,
            auto_otp_copy: false,
            call_pause_media: false,
            battery_alerts_enabled: false,
            follow_phone_dnd: true,
            notchie_enabled: true,
            muted_notification_apps: vec!["Instagram".to_owned(), "TikTok".to_owned()],
            share_display_mode: ShareDisplayMode::Extend,
            pc_to_phone_notifications: false,
            near_lock_on_phone_disconnect: true,
            velox_drive_enabled: true,
            velox_drive_auto_sync: false,
            favorite_device_ids: vec!["VLX-A1B2-C3D4".to_owned(), "INV-7777".to_owned()],
        };
        custom.save_atomic(&path).expect("save_atomic");
        let loaded = VeloxSettings::load(&path);
        assert_eq!(loaded, custom);
        let json_roundtrip = VeloxSettings::from_json_str(&custom.to_json_string())
            .expect("from_json_str roundtrip");
        assert_eq!(json_roundtrip, custom);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn kvm_edge_labels_parsing_and_target_id_sanitization() {
        let cases = [
            (KvmEdge::Off, "off", "Disattivo"),
            (KvmEdge::Left, "left", "Bordo Sinistro"),
            (KvmEdge::Right, "right", "Bordo Destro"),
            (KvmEdge::Top, "top", "Bordo Superiore"),
            (KvmEdge::Bottom, "bottom", "Bordo Inferiore"),
        ];
        for (edge, wire, label) in cases {
            assert_eq!(edge.as_str(), wire);
            assert_eq!(KvmEdge::parse_str(wire), Some(edge));
            assert_eq!(KvmEdge::parse_str(&wire.to_ascii_uppercase()), Some(edge));
            assert_eq!(edge.label_it(), label);
        }
        assert_eq!(KvmEdge::parse_str("diagonal"), None);

        assert_eq!(
            sanitize_kvm_target_velox_id(Some("  VLX-1234-ABCD  ")).as_deref(),
            Some("VLX-1234-ABCD")
        );
        for bad in [
            "",
            "   ",
            "VLX_1234",
            "VLX 1234",
            "VLX/1234",
            "VLX-1234\n",
            "VLX-1234\0",
            &"A".repeat(MAX_KVM_TARGET_ID_BYTES + 1),
        ] {
            assert_eq!(
                sanitize_kvm_target_velox_id(Some(bad)),
                None,
                "expected rejection for {bad:?}"
            );
        }

        let parsed = VeloxSettings::from_json_str(
            r#"{"kvm_edge":"top","kvm_target_velox_id":"BAD ID!","host_fps":60}"#,
        )
        .expect("parse invalid kvm id gracefully");
        assert_eq!(parsed.kvm_edge, KvmEdge::Top);
        assert_eq!(parsed.kvm_target_velox_id, None);
    }

    #[test]
    fn device_name_sanitization_and_effective_fallback() {
        assert_eq!(sanitize_device_name("  PC   Fisso\tCasa  "), "PC Fisso Casa");
        assert_eq!(
            sanitize_device_name("\u{202E}Admin\u{202C}\x00\u{200B}PC\n"),
            "AdminPC"
        );
        assert_eq!(sanitize_device_name("   \t\r\n  "), "");
        assert_eq!(sanitize_device_name(&"A".repeat(50)), "A".repeat(32));
        // Trailing space at char 32 must be trimmed cleanly.
        let edge = format!("{} B", "a".repeat(31));
        assert_eq!(sanitize_device_name(&edge), "a".repeat(31));

        let mut s = VeloxSettings::default();
        assert_eq!(s.effective_device_name("DESKTOP-ABC123"), "DESKTOP-ABC123");
        assert_eq!(s.effective_device_name("   "), "Velox PC");
        s.device_name = "  PC Fisso Casa  ".to_owned();
        assert_eq!(s.effective_device_name("DESKTOP-ABC123"), "PC Fisso Casa");

        // Legacy settings.json without device_name / host_accepting_connections preserves
        // explicit client_show_stats_hud: true while inheriting new defaults safely.
        let legacy_path = temp_settings_path("legacy_v016");
        std::fs::write(
            &legacy_path,
            r#"{"version":1,"host_fps":120,"client_show_stats_hud":true}"#,
        )
        .expect("write legacy");
        let legacy = VeloxSettings::load(&legacy_path);
        assert_eq!(legacy.host_fps, 120);
        assert!(legacy.client_show_stats_hud);
        assert!(legacy.device_name.is_empty());
        assert!(legacy.host_accepting_connections);
        let _ = std::fs::remove_file(&legacy_path);
    }

    #[test]
    fn ignores_unknown_fields_and_clamps_out_of_range_values() {
        let path = temp_settings_path("unknown_fields");
        let json = r#"{
            "version": 99,
            "future_feature_flag": true,
            "future_nested": { "a": [1, 2, "three"], "b": null },
            "host_fps": 999,
            "host_max_bitrate_kbps": 500,
            "host_resolution_mode": "fixed_1440p",
            "host_display_index": 42,
            "host_audio_exclude_process": "  TeamSpeak.exe  ",
            "client_vsync": true
        }"#;
        std::fs::write(&path, json).expect("write json");
        let loaded = VeloxSettings::load(&path);
        assert_eq!(loaded.host_fps, 240);
        assert_eq!(loaded.host_max_bitrate_kbps, 1_000);
        assert_eq!(loaded.host_resolution_mode, ResolutionMode::Fixed1440p);
        assert_eq!(loaded.host_display_index, 15);
        assert_eq!(
            loaded.host_audio_exclude_process.as_deref(),
            Some("TeamSpeak.exe")
        );
        assert!(loaded.client_vsync);
        // Unspecified fields keep their defaults (notably client_windowed_default == true).
        assert!(loaded.client_windowed_default);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn audio_exclude_process_sanitization_rejects_unsafe_inputs() {
        assert_eq!(
            sanitize_audio_exclude_process(Some("discord.exe")).as_deref(),
            Some("discord.exe")
        );
        assert_eq!(
            sanitize_audio_exclude_process(Some("  Voice Chat.exe  ")).as_deref(),
            Some("Voice Chat.exe")
        );
        for bad in [
            "",
            "   ",
            "../discord.exe",
            "foo/bar.exe",
            "C:\\Windows\\discord.exe",
            "disc..exe",
            "disc\0ord.exe",
            "disc\nord.exe",
            "café.exe",
            &"a".repeat(MAX_AUDIO_EXCLUDE_PROCESS_BYTES + 1),
        ] {
            assert_eq!(
                sanitize_audio_exclude_process(Some(bad)),
                None,
                "expected rejection for {bad:?}"
            );
        }
    }

    #[test]
    fn corrupt_missing_or_oversized_file_falls_back_to_default() {
        let missing = temp_settings_path("missing");
        assert_eq!(VeloxSettings::load(&missing), VeloxSettings::default());

        let corrupt = temp_settings_path("corrupt");
        std::fs::write(&corrupt, "{ invalid json").expect("write corrupt");
        assert_eq!(VeloxSettings::load(&corrupt), VeloxSettings::default());
        let _ = std::fs::remove_file(&corrupt);

        let oversized = temp_settings_path("oversized");
        let huge = format!("{{\"host_fps\": 120, \"pad\": \"{}\"}}", "x".repeat(MAX_SETTINGS_FILE_BYTES + 64));
        std::fs::write(&oversized, huge).expect("write oversized");
        assert_eq!(VeloxSettings::load(&oversized), VeloxSettings::default());
        let _ = std::fs::remove_file(&oversized);
    }

    #[test]
    fn user_tag_lifecycle_ensure_rename_collision_retire_and_server_adopt() {
        let fp = "a1b2c3d4".to_owned() + &"9".repeat(56);
        let mut s = VeloxSettings::default();
        assert_eq!(s.current_user_tag(), None);

        // Initial ensure creates valid username + 5-digit code.
        assert!(s.ensure_user_tag(&fp, "  __My PC!  ", &[]));
        assert_eq!(s.user_name.as_deref(), Some("MyPC"));
        let initial_code = s.user_tag_code.clone().expect("code");
        assert_eq!(initial_code.len(), USER_TAG_DIGITS);
        assert_eq!(
            s.current_user_tag(),
            Some(format!("MyPC#{initial_code}"))
        );

        // Second ensure is idempotent (no modification).
        assert!(!s.ensure_user_tag(&fp, "Ignored", &[]));

        // Rename to non-colliding username retires old tag and keeps existing 5-digit code.
        let renamed = s
            .set_username("Alice", &fp, &[])
            .expect("rename succeeds");
        assert_eq!(renamed, format!("Alice#{initial_code}"));
        assert_eq!(s.retired_tags, vec![format!("MyPC#{initial_code}")]);

        // Rename when new_username#old_code collides in avoid_tags MUST pick a brand-new code.
        let colliding = format!("Alpha#{initial_code}");
        let rerolled = s
            .set_username("Alpha", &fp, &[colliding])
            .expect("rename with collision succeeds");
        let (_, new_code) = parse_user_tag(&rerolled).expect("valid tag");
        assert_ne!(new_code, initial_code);
        assert!(s
            .retired_tags
            .iter()
            .any(|t| t == &format!("Alice#{initial_code}")));

        // Adopting server-assigned tag retires previous tag and switches to server tag.
        assert!(s.adopt_server_assigned_tag("Alpha#99887"));
        assert_eq!(s.current_user_tag().as_deref(), Some("Alpha#99887"));
        assert!(s.retired_tags.contains(&rerolled));
        assert!(!s.adopt_server_assigned_tag("Alpha#99887"));
        assert!(!s.adopt_server_assigned_tag("invalid"));

        // Retired tags cap at MAX_RETIRED_TAGS (32).
        for idx in 0..40u32 {
            assert!(s.adopt_server_assigned_tag(&format!("UserA#{idx:05}")));
        }
        assert_eq!(s.retired_tags.len(), MAX_RETIRED_TAGS);
    }

    #[test]
    fn cloud_signaling_settings_validation_fallback_and_legacy_compat() {
        let mut s = VeloxSettings::default();
        assert_eq!(
            s.effective_cloud_signaling_url(),
            Some(crate::cloud_signaling::DEFAULT_CLOUD_SIGNALING_URL)
        );

        // Disabled -> None regardless of custom URL.
        s.cloud_signaling_url = Some("https://sig.velox.example/".to_owned());
        s.cloud_signaling_enabled = false;
        assert_eq!(s.effective_cloud_signaling_url(), None);

        // Enabled with valid custom HTTPS URL -> trims trailing slash.
        s.cloud_signaling_enabled = true;
        assert_eq!(
            s.effective_cloud_signaling_url(),
            Some("https://sig.velox.example")
        );

        // Uppercase HTTPS normalized by sanitize().
        s.cloud_signaling_url = Some("  HTTPS://My-Relay.Example:8443/v1/  ".to_owned());
        s.sanitize();
        assert_eq!(
            s.cloud_signaling_url.as_deref(),
            Some("https://My-Relay.Example:8443/v1")
        );
        assert_eq!(
            s.effective_cloud_signaling_url(),
            Some("https://My-Relay.Example:8443/v1")
        );

        // Rejects insecure/malformed URLs and falls back to DEFAULT_CLOUD_SIGNALING_URL.
        for bad in [
            "http://velox-signaling.vercel.app",
            "https://",
            "https://user@evil.example",
            "https://evil.example?a=1",
            "https://evil.example#frag",
            "https://evil.example/a/../b",
            "https://evil.example\n",
            "ftp://evil.example",
        ] {
            assert_eq!(
                sanitize_cloud_signaling_url(Some(bad)),
                None,
                "expected rejection for {bad:?}"
            );
            s.cloud_signaling_url = Some(bad.to_owned());
            assert_eq!(
                s.effective_cloud_signaling_url(),
                Some(crate::cloud_signaling::DEFAULT_CLOUD_SIGNALING_URL)
            );
        }

        // Legacy settings JSON without cloud_signaling_* defaults cleanly.
        let legacy = VeloxSettings::from_json_str(r#"{"version":1,"host_fps":90}"#)
            .expect("parse legacy");
        assert!(legacy.cloud_signaling_enabled);
        assert_eq!(legacy.cloud_signaling_url, None);
        assert_eq!(
            legacy.effective_cloud_signaling_url(),
            Some(crate::cloud_signaling::DEFAULT_CLOUD_SIGNALING_URL)
        );
        assert_eq!(legacy.host_max_clients, 4);
        assert!(!legacy.host_privacy_mode_default);
        assert_eq!(legacy.client_chroma_mode, ChromaMode::Standard420);
        assert_eq!(legacy.client_target_fps, 60);
        assert_eq!(legacy.relay_server, None);
    }

    #[test]
    fn v020_settings_validation_clamping_and_relay_sanitization() {
        let parsed = VeloxSettings::from_json_str(
            r#"{
                "host_max_clients": 99,
                "host_privacy_mode_default": true,
                "client_chroma_mode": "4:4:4",
                "client_target_fps": 120,
                "relay_server": "  relay.velox.net:47988  "
            }"#,
        )
        .expect("parse v020 settings");
        assert_eq!(parsed.host_max_clients, 4);
        assert!(parsed.host_privacy_mode_default);
        assert_eq!(parsed.client_chroma_mode, ChromaMode::Sharp444);
        assert_eq!(parsed.client_target_fps, 120);
        assert_eq!(parsed.relay_server.as_deref(), Some("relay.velox.net:47988"));

        let clamped_low = VeloxSettings::from_json_str(
            r#"{"host_max_clients": 0, "client_target_fps": 90}"#,
        )
        .expect("parse clamped settings");
        assert_eq!(clamped_low.host_max_clients, 1);
        assert_eq!(clamped_low.client_target_fps, 60);

        // Valid IPv4, IPv6, hostname relay endpoints
        for ok in [
            "127.0.0.1:47988",
            "[::1]:47988",
            "relay-eu1.velox.app:47988",
        ] {
            assert_eq!(sanitize_relay_server(Some(ok)).as_deref(), Some(ok));
        }
        // Invalid relay endpoints rejected cleanly
        for bad in [
            "",
            "relay.velox.app",
            "relay.velox.app:0",
            "relay.velox.app:99999",
            "relay.velox.app:47988\n",
            "https://relay.velox.app:47988",
            "user@relay.velox.app:47988",
            "bad host:47988",
            "..evil.com:47988",
        ] {
            assert_eq!(
                sanitize_relay_server(Some(bad)),
                None,
                "expected rejection for relay_server {bad:?}"
            );
        }
    }

    #[test]
    fn ui_theme_style_and_accent_settings_roundtrip_and_backward_compat() {
        for (mode, wire) in [
            (UiThemeMode::Dark, "dark"),
            (UiThemeMode::Light, "light"),
            (UiThemeMode::System, "system"),
        ] {
            assert_eq!(mode.as_str(), wire);
            assert_eq!(UiThemeMode::parse_str(wire), Some(mode));
            assert_eq!(
                UiThemeMode::parse_str(&format!("  {} ", wire.to_ascii_uppercase())),
                Some(mode)
            );
        }
        assert_eq!(UiThemeMode::parse_str("unknown"), None);

        for (style, wire) in [
            (UiStyleMode::Glass, "glass"),
            (UiStyleMode::Simple, "simple"),
        ] {
            assert_eq!(style.as_str(), wire);
            assert_eq!(UiStyleMode::parse_str(wire), Some(style));
        }
        assert_eq!(UiStyleMode::parse_str("neon"), None);

        for (accent, wire, expected_rgb) in [
            (UiAccentColor::Sky, "sky", 0x6E_B5_FF),
            (UiAccentColor::Indigo, "indigo", 0x81_8C_F8),
            (UiAccentColor::Emerald, "emerald", 0x34_D3_99),
            (UiAccentColor::Amber, "amber", 0xFB_BF_24),
            (UiAccentColor::Rose, "rose", 0xFB_71_85),
            (UiAccentColor::Violet, "violet", 0xA7_8B_FA),
        ] {
            assert_eq!(accent.as_str(), wire);
            assert_eq!(UiAccentColor::parse_str(wire), Some(accent));
            assert_eq!(accent.hex_rgb(), expected_rgb);
        }
        assert_eq!(UiAccentColor::parse_str("magenta"), None);

        // Older settings.json without theme/style/accent fields keeps defaults.
        let legacy = VeloxSettings::from_json_str(
            r#"{"version":1,"host_fps":60,"ui_language":"en"}"#,
        )
        .expect("parse legacy settings without visual theme fields");
        assert_eq!(legacy.ui_theme_mode, UiThemeMode::Dark);
        assert_eq!(legacy.ui_style_mode, UiStyleMode::Glass);
        assert_eq!(legacy.ui_accent_color, UiAccentColor::Sky);

        // Invalid enum values in JSON fall back cleanly to defaults.
        let invalid = VeloxSettings::from_json_str(
            r#"{"ui_theme_mode":"sepia","ui_style_mode":"3d","ui_accent_color":"chartreuse"}"#,
        )
        .expect("parse invalid visual fields gracefully");
        assert_eq!(invalid.ui_theme_mode, UiThemeMode::Dark);
        assert_eq!(invalid.ui_style_mode, UiStyleMode::Glass);
        assert_eq!(invalid.ui_accent_color, UiAccentColor::Sky);

        // Roundtrip with custom visual preferences.
        let custom = VeloxSettings {
            ui_theme_mode: UiThemeMode::System,
            ui_style_mode: UiStyleMode::Simple,
            ui_accent_color: UiAccentColor::Violet,
            ..VeloxSettings::default()
        };
        let encoded = custom.to_json_string();
        assert!(encoded.contains("\"ui_theme_mode\": \"system\""));
        assert!(encoded.contains("\"ui_style_mode\": \"simple\""));
        assert!(encoded.contains("\"ui_accent_color\": \"violet\""));
        let decoded = VeloxSettings::from_json_str(&encoded).expect("roundtrip visual settings");
        assert_eq!(decoded, custom);
    }

    #[test]
    fn fase_b_settings_roundtrip_legacy_compat_and_muted_apps() {
        let def = VeloxSettings::default();
        assert!(def.auto_otp_copy);
        assert!(def.call_pause_media);
        assert!(def.battery_alerts_enabled);
        assert!(!def.follow_phone_dnd);
        assert!(def.muted_notification_apps.is_empty());

        // Legacy settings JSON without Fase B fields preserves expected defaults.
        let legacy = VeloxSettings::from_json_str(
            r#"{"version":1,"host_fps":60,"ui_theme_mode":"dark"}"#,
        )
        .expect("parse legacy JSON without Fase B fields");
        assert!(legacy.auto_otp_copy);
        assert!(legacy.call_pause_media);
        assert!(legacy.battery_alerts_enabled);
        assert!(!legacy.follow_phone_dnd);
        assert!(legacy.muted_notification_apps.is_empty());

        // Sanitization: trims, strips Bidi/control chars, caps 64 bytes per entry, dedups case-insensitively, caps 64 entries.
        let mut s = VeloxSettings {
            auto_otp_copy: false,
            call_pause_media: false,
            battery_alerts_enabled: false,
            follow_phone_dnd: true,
            muted_notification_apps: vec![
                "  WhatsApp\u{202E}\n ".to_owned(),
                "whatsapp".to_owned(),
                "   ".to_owned(),
                "A".repeat(80),
            ],
            ..VeloxSettings::default()
        };
        let encoded = s.to_json_string();
        let decoded = VeloxSettings::from_json_str(&encoded).expect("roundtrip Fase B settings");
        assert!(!decoded.auto_otp_copy);
        assert!(!decoded.call_pause_media);
        assert!(!decoded.battery_alerts_enabled);
        assert!(decoded.follow_phone_dnd);
        assert_eq!(
            decoded.muted_notification_apps,
            vec!["WhatsApp".to_owned(), "A".repeat(MAX_MUTED_NOTIFICATION_APP_BYTES)]
        );
        assert!(decoded.is_notification_app_muted("whatsapp"));
        assert!(decoded.is_notification_app_muted("  WHATSAPP  "));
        assert!(!decoded.is_notification_app_muted("Telegram"));
        assert!(!decoded.is_notification_app_muted("   "));

        // Toggle mute/unmute & 64-entry cap.
        s.sanitize();
        assert!(s.toggle_muted_notification_app("Telegram"));
        assert!(s.is_notification_app_muted("telegram"));
        assert!(!s.toggle_muted_notification_app("TELEGRAM"));
        assert!(!s.is_notification_app_muted("Telegram"));
        assert!(!s.toggle_muted_notification_app("   "));

        s.muted_notification_apps.clear();
        for idx in 0..70usize {
            assert!(s.toggle_muted_notification_app(&format!("App{idx}")));
        }
        assert_eq!(s.muted_notification_apps.len(), MAX_MUTED_NOTIFICATION_APPS);
        assert!(s.is_notification_app_muted("App69"));
        assert!(!s.is_notification_app_muted("App0"));
    }

    #[test]
    fn kvm_tuning_and_notchie_settings_roundtrip_clamping_and_legacy_defaults() {
        let def = VeloxSettings::default();
        assert_eq!(def.kvm_edge_resistance_ms, DEFAULT_KVM_EDGE_RESISTANCE_MS);
        assert_eq!(def.kvm_edge_resistance_ms, 80);
        assert_eq!(def.kvm_arrival_guard_ms, DEFAULT_KVM_ARRIVAL_GUARD_MS);
        assert_eq!(def.kvm_arrival_guard_ms, 250);
        assert!(def.kvm_jump_hotkey_enabled);
        assert!(!def.notchie_enabled);

        // Legacy settings.json without the 4 new fields keeps exact defaults.
        let legacy = VeloxSettings::from_json_str(
            r#"{"version":1,"host_fps":60,"kvm_edge":"right","follow_phone_dnd":true}"#,
        )
        .expect("parse legacy JSON without KVM tuning / notchie fields");
        assert_eq!(legacy.kvm_edge, KvmEdge::Right);
        assert!(legacy.follow_phone_dnd);
        assert_eq!(legacy.kvm_edge_resistance_ms, 80);
        assert_eq!(legacy.kvm_arrival_guard_ms, 250);
        assert!(legacy.kvm_jump_hotkey_enabled);
        assert!(!legacy.notchie_enabled);

        // Roundtrip with valid custom boundary values (0 and max).
        let custom = VeloxSettings {
            kvm_edge_resistance_ms: 0,
            kvm_arrival_guard_ms: 2_000,
            kvm_jump_hotkey_enabled: false,
            notchie_enabled: true,
            ..VeloxSettings::default()
        };
        let encoded = custom.to_json_string();
        assert!(encoded.contains("\"kvm_edge_resistance_ms\": 0"));
        assert!(encoded.contains("\"kvm_arrival_guard_ms\": 2000"));
        assert!(encoded.contains("\"kvm_jump_hotkey_enabled\": false"));
        assert!(encoded.contains("\"notchie_enabled\": true"));
        let decoded = VeloxSettings::from_json_str(&encoded).expect("roundtrip custom KVM/notchie");
        assert_eq!(decoded, custom);

        // Direct sanitize() clamps out-of-range u16 values.
        let mut over = VeloxSettings {
            kvm_edge_resistance_ms: u16::MAX,
            kvm_arrival_guard_ms: 9_999,
            ..VeloxSettings::default()
        };
        over.sanitize();
        assert_eq!(over.kvm_edge_resistance_ms, MAX_KVM_EDGE_RESISTANCE_MS);
        assert_eq!(over.kvm_arrival_guard_ms, MAX_KVM_ARRIVAL_GUARD_MS);

        // JSON parser clamps negative & huge integers safely without wraparound, and ignores bad types.
        let clamped_low = VeloxSettings::from_json_str(
            r#"{"kvm_edge_resistance_ms":-50,"kvm_arrival_guard_ms":-1}"#,
        )
        .expect("parse negative KVM durations");
        assert_eq!(clamped_low.kvm_edge_resistance_ms, 0);
        assert_eq!(clamped_low.kvm_arrival_guard_ms, 0);

        let clamped_high = VeloxSettings::from_json_str(
            r#"{"kvm_edge_resistance_ms":999999,"kvm_arrival_guard_ms":999999}"#,
        )
        .expect("parse oversized KVM durations");
        assert_eq!(clamped_high.kvm_edge_resistance_ms, 500);
        assert_eq!(clamped_high.kvm_arrival_guard_ms, 2_000);

        let wrong_types = VeloxSettings::from_json_str(
            r#"{"kvm_edge_resistance_ms":"fast","kvm_arrival_guard_ms":true,"kvm_jump_hotkey_enabled":1,"notchie_enabled":"yes"}"#,
        )
        .expect("ignore wrong JSON field types");
        assert_eq!(wrong_types.kvm_edge_resistance_ms, 80);
        assert_eq!(wrong_types.kvm_arrival_guard_ms, 250);
        assert!(wrong_types.kvm_jump_hotkey_enabled);
        assert!(!wrong_types.notchie_enabled);
    }

    #[test]
    fn v026_companion_and_velox_drive_settings_legacy_defaults_and_roundtrip() {
        let def = AppSettings::default();
        assert_eq!(def.share_display_mode, ShareDisplayMode::Mirror);
        assert!(def.pc_to_phone_notifications);
        assert!(!def.near_lock_on_phone_disconnect);
        assert!(!def.velox_drive_enabled);
        assert!(def.velox_drive_auto_sync);

        // Legacy v0.25.0 settings.json without any v0.26.0 fields deserializes cleanly with defaults.
        let legacy_json = r#"{
            "version": 1,
            "host_fps": 60,
            "host_max_bitrate_kbps": 25000,
            "notchie_enabled": true
        }"#;
        let legacy = AppSettings::from_json_str(legacy_json)
            .expect("parse legacy settings.json without v0.26.0 fields");
        assert!(legacy.notchie_enabled);
        assert_eq!(legacy.share_display_mode, ShareDisplayMode::Mirror);
        assert!(legacy.pc_to_phone_notifications);
        assert!(!legacy.near_lock_on_phone_disconnect);
        assert!(!legacy.velox_drive_enabled);
        assert!(legacy.velox_drive_auto_sync);

        // Custom v0.26.0 values round-trip via JSON and postcard/serde.
        let custom = AppSettings {
            share_display_mode: ShareDisplayMode::Extend,
            pc_to_phone_notifications: false,
            near_lock_on_phone_disconnect: true,
            velox_drive_enabled: true,
            velox_drive_auto_sync: false,
            favorite_device_ids: vec!["VLX-ABCD-1234".to_owned(), "INV-9988".to_owned()],
            ..AppSettings::default()
        };
        let encoded = custom.to_json_string();
        assert!(encoded.contains("\"share_display_mode\": \"extend\""));
        assert!(encoded.contains("\"pc_to_phone_notifications\": false"));
        assert!(encoded.contains("\"near_lock_on_phone_disconnect\": true"));
        assert!(encoded.contains("\"velox_drive_enabled\": true"));
        assert!(encoded.contains("\"velox_drive_auto_sync\": false"));
        assert!(encoded.contains("\"favorite_device_ids\": [\"VLX-ABCD-1234\", \"INV-9988\"]"));

        let mut decoded =
            AppSettings::from_json_str(&encoded).expect("roundtrip v0.26.0 settings");
        assert_eq!(decoded, custom);
        assert!(decoded.is_device_favorite("vlx-abcd-1234"));
        assert!(!decoded.toggle_favorite_device("VLX-ABCD-1234"));
        assert!(!decoded.is_device_favorite("VLX-ABCD-1234"));
        assert!(decoded.toggle_favorite_device("VLX-NEW-5555"));
        assert!(decoded.is_device_favorite("vlx-new-5555"));
        decoded.favorite_device_ids = custom.favorite_device_ids.clone();

        let serde_bytes = postcard::to_allocvec(&custom).expect("serde serialize AppSettings");
        let serde_decoded: AppSettings =
            postcard::from_bytes(&serde_bytes).expect("serde deserialize AppSettings");
        assert_eq!(serde_decoded, custom);

        // Invalid enum string or mismatched types fall back safely to defaults.
        let invalid = AppSettings::from_json_str(
            r#"{"share_display_mode":"triple_head","pc_to_phone_notifications":"no","velox_drive_enabled":123}"#,
        )
        .expect("ignore invalid v0.26.0 JSON field types");
        assert_eq!(invalid.share_display_mode, ShareDisplayMode::Mirror);
        assert!(invalid.pc_to_phone_notifications);
        assert!(!invalid.velox_drive_enabled);
    }
}
