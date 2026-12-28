use velox_core::abr::QualityProfile;
use velox_core::protocol::{
    AndroidAction, CodecId, InputEvent, MouseButton, PlatformKind, TouchPhase,
};
use velox_core::stats::SessionStats;

use crate::i18n::{pick, tr};

pub const VK_TAB_CODE: u16 = 0x09;
pub const VK_SHIFT_CODE: u16 = 0x10;
pub const VK_CONTROL_CODE: u16 = 0x11;
pub const VK_MENU_CODE: u16 = 0x12;
pub const VK_ESCAPE_CODE: u16 = 0x1B;
pub const VK_END_CODE: u16 = 0x23;
pub const VK_1_CODE: u16 = 0x31;
pub const VK_2_CODE: u16 = 0x32;
pub const VK_3_CODE: u16 = 0x33;
pub const VK_4_CODE: u16 = 0x34;
pub const VK_D_CODE: u16 = 0x44;
pub const VK_F_CODE: u16 = 0x46;
pub const VK_G_CODE: u16 = 0x47;
pub const VK_H_CODE: u16 = 0x48;
pub const VK_I_CODE: u16 = 0x49;
pub const VK_L_CODE: u16 = 0x4C;
pub const VK_M_CODE: u16 = 0x4D;
pub const VK_N_CODE: u16 = 0x4E;
pub const VK_Q_CODE: u16 = 0x51;
pub const VK_R_CODE: u16 = 0x52;
pub const VK_V_CODE: u16 = 0x56;
pub const VK_LWIN_CODE: u16 = 0x5B;
pub const VK_RWIN_CODE: u16 = 0x5C;
pub const VK_F4_CODE: u16 = 0x73;
pub const VK_LSHIFT_CODE: u16 = 0xA0;
pub const VK_RSHIFT_CODE: u16 = 0xA1;
pub const VK_LCONTROL_CODE: u16 = 0xA2;
pub const VK_RCONTROL_CODE: u16 = 0xA3;
pub const VK_LMENU_CODE: u16 = 0xA4;
pub const VK_RMENU_CODE: u16 = 0xA5;

pub const SCANCODE_ESCAPE: u16 = 0x01;
pub const SCANCODE_TAB: u16 = 0x0F;
pub const SCANCODE_CTRL: u16 = 0x1D;
pub const SCANCODE_LSHIFT: u16 = 0x2A;
pub const SCANCODE_RSHIFT: u16 = 0x36;
pub const SCANCODE_ALT: u16 = 0x38;
pub const SCANCODE_F4: u16 = 0x3E;
pub const SCANCODE_LWIN: u16 = 0x5B;
pub const SCANCODE_RWIN: u16 = 0x5C;

pub const REMOTE_MOD_LCTRL: u8 = 1 << 0;
pub const REMOTE_MOD_RCTRL: u8 = 1 << 1;
pub const REMOTE_MOD_LALT: u8 = 1 << 2;
pub const REMOTE_MOD_RALT: u8 = 1 << 3;
pub const REMOTE_MOD_LSHIFT: u8 = 1 << 4;
pub const REMOTE_MOD_RSHIFT: u8 = 1 << 5;
pub const REMOTE_MOD_LWIN: u8 = 1 << 6;
pub const REMOTE_MOD_RWIN: u8 = 1 << 7;

#[cfg_attr(not(windows), allow(dead_code))]
const REMOTE_MODIFIER_TABLE: [(u8, u16, bool); 8] = [
    (REMOTE_MOD_LCTRL, SCANCODE_CTRL, false),
    (REMOTE_MOD_RCTRL, SCANCODE_CTRL, true),
    (REMOTE_MOD_LALT, SCANCODE_ALT, false),
    (REMOTE_MOD_RALT, SCANCODE_ALT, true),
    (REMOTE_MOD_LSHIFT, SCANCODE_LSHIFT, false),
    (REMOTE_MOD_RSHIFT, SCANCODE_RSHIFT, true),
    (REMOTE_MOD_LWIN, SCANCODE_LWIN, true),
    (REMOTE_MOD_RWIN, SCANCODE_RWIN, true),
];

/// Tracks all 8 modifier keys (`L/R Ctrl`, `L/R Alt`, `L/R Shift`, `L/R Win`) currently held down
/// on the remote Windows host so focus loss, `SendCtrlAltDel`, or viewer close (`Ctrl+Alt+Shift+Q`)
/// can reliably emit matching `KEYUP` events and never leave stuck modifiers.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RemoteModifierTracker {
    held_mask: u8,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl RemoteModifierTracker {
    /// Maps a Set-1 `(scan_code, extended)` pair to its bit in the 8-modifier bitmask, or `0`.
    pub const fn bit_for_key(scan_code: u16, extended: bool) -> u8 {
        match (scan_code, extended) {
            (SCANCODE_CTRL, false) => REMOTE_MOD_LCTRL,
            (SCANCODE_CTRL, true) => REMOTE_MOD_RCTRL,
            (SCANCODE_ALT, false) => REMOTE_MOD_LALT,
            (SCANCODE_ALT, true) => REMOTE_MOD_RALT,
            (SCANCODE_LSHIFT, _) => REMOTE_MOD_LSHIFT,
            (SCANCODE_RSHIFT, _) => REMOTE_MOD_RSHIFT,
            (SCANCODE_LWIN, true) => REMOTE_MOD_LWIN,
            (SCANCODE_RWIN, true) => REMOTE_MOD_RWIN,
            _ => 0,
        }
    }

    /// Updates the tracked remote modifier bitmask when a key event is forwarded to Windows.
    pub fn record_key(&mut self, scan_code: u16, extended: bool, pressed: bool) {
        let bit = Self::bit_for_key(scan_code, extended);
        if bit != 0 {
            if pressed {
                self.held_mask |= bit;
            } else {
                self.held_mask &= !bit;
            }
        }
    }

    #[cfg(test)]
    pub const fn held_mask(&self) -> u8 {
        self.held_mask
    }

    /// Drains all held modifiers and returns matching `InputEvent::Key` release (`pressed: false`)
    /// events using canonical Set-1 scancodes.
    pub fn take_release_events(&mut self) -> Vec<InputEvent> {
        let mask = std::mem::take(&mut self.held_mask);
        if mask == 0 {
            return Vec::new();
        }
        let mut events = Vec::with_capacity(mask.count_ones() as usize);
        for &(bit, scan_code, extended) in &REMOTE_MODIFIER_TABLE {
            if (mask & bit) != 0 {
                events.push(InputEvent::Key {
                    scan_code,
                    extended,
                    pressed: false,
                });
            }
        }
        events
    }
}

pub const MOD_LCTRL: u32 = 1 << 0;
pub const MOD_RCTRL: u32 = 1 << 1;
pub const MOD_LALT: u32 = 1 << 2;
pub const MOD_RALT: u32 = 1 << 3;
pub const MOD_LSHIFT: u32 = 1 << 4;
pub const MOD_RSHIFT: u32 = 1 << 5;

pub const MOD_CTRL_MASK: u32 = MOD_LCTRL | MOD_RCTRL;
pub const MOD_ALT_MASK: u32 = MOD_LALT | MOD_RALT;
pub const MOD_SHIFT_MASK: u32 = MOD_LSHIFT | MOD_RSHIFT;

/// Decision produced by the low-level keyboard hook for Windows remote sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemKeyDecision {
    /// Let Windows and the regular viewer WndProc process the key normally.
    PassThrough,
    /// Consume locally and forward the key event directly to the remote Windows PC.
    ForwardToRemote,
    /// Local viewer hotkey (`Ctrl+Alt+End`): send `SystemCommand::SendCtrlAltDel`.
    LocalSendCtrlAltDel,
    /// Local viewer hotkey (`Ctrl+Alt+Shift+Q`): close the viewer window cleanly.
    LocalCloseViewer,
    /// Local viewer hotkey (`Ctrl+Alt+Shift+G` or `Ctrl+Shift+I`): toggle immersive system-key grab.
    LocalToggleSystemKeyGrab,
    /// Local viewer hotkey (`Ctrl+Shift+M`): toggle the in-session Overlay Menu.
    LocalToggleOverlay,
    /// Local viewer hotkey (`Ctrl+Shift+F`): open/close the Overlay directly on `File & Progetti (Ag-Sync)`.
    LocalToggleFilesOverlay,
    /// Local viewer hotkey (`Ctrl+Shift+D`): cycle active remote monitor.
    LocalCycleDisplay,
    /// Local viewer hotkey (`Ctrl+Shift+R`): toggle Relative Mouse (3D/FPS Raw Input) ON/OFF.
    LocalToggleRelativeMouse,
    /// Local viewer hotkey (`Ctrl+Alt+1`/`2`/`3`/`4`): switch live ABR quality profile.
    SetQualityProfile(QualityProfile),
}

/// Maps a modifier virtual-key code to its bit in the lock-free hook modifier mask.
#[cfg_attr(not(windows), allow(dead_code))]
pub const fn modifier_bit_for_vk(vk: u16) -> u32 {
    match vk {
        VK_LCONTROL_CODE | VK_CONTROL_CODE => MOD_LCTRL,
        VK_RCONTROL_CODE => MOD_RCTRL,
        VK_LMENU_CODE | VK_MENU_CODE => MOD_LALT,
        VK_RMENU_CODE => MOD_RALT,
        VK_LSHIFT_CODE | VK_SHIFT_CODE => MOD_LSHIFT,
        VK_RSHIFT_CODE => MOD_RSHIFT,
        _ => 0,
    }
}

/// Decides whether `WH_KEYBOARD_LL` should intercept a key event when system-key grab is active
/// on a foreground Windows viewer window.
///
/// Local viewer shortcuts always take precedence so the user is never trapped inside remote grab.
/// `right_alt_down` excludes `AltGr` (`LCtrl + RAlt` on European/US-Intl layouts) from triggering
/// `Ctrl+Alt+1/2/3`.
#[cfg_attr(not(windows), allow(dead_code))]
pub const fn should_intercept_system_key(
    vk: u16,
    ctrl_down: bool,
    alt_down: bool,
    right_alt_down: bool,
    shift_down: bool,
) -> SystemKeyDecision {
    // 1. Local viewer escape-hatch & control hotkeys (always handled locally).
    if ctrl_down && alt_down && shift_down {
        if vk == VK_Q_CODE {
            return SystemKeyDecision::LocalCloseViewer;
        }
        if vk == VK_G_CODE {
            return SystemKeyDecision::LocalToggleSystemKeyGrab;
        }
    }
    if ctrl_down && shift_down && !alt_down {
        match vk {
            VK_M_CODE => return SystemKeyDecision::LocalToggleOverlay,
            VK_F_CODE => return SystemKeyDecision::LocalToggleFilesOverlay,
            VK_D_CODE => return SystemKeyDecision::LocalCycleDisplay,
            VK_R_CODE => return SystemKeyDecision::LocalToggleRelativeMouse,
            VK_I_CODE => return SystemKeyDecision::LocalToggleSystemKeyGrab,
            _ => {}
        }
    }
    if ctrl_down && alt_down && vk == VK_END_CODE {
        return SystemKeyDecision::LocalSendCtrlAltDel;
    }
    if ctrl_down && alt_down && !right_alt_down && !shift_down {
        match vk {
            VK_1_CODE => return SystemKeyDecision::SetQualityProfile(QualityProfile::CellularLow),
            VK_2_CODE => return SystemKeyDecision::SetQualityProfile(QualityProfile::Auto),
            VK_3_CODE => return SystemKeyDecision::SetQualityProfile(QualityProfile::LanUltra),
            VK_4_CODE => return SystemKeyDecision::SetQualityProfile(QualityProfile::Ultra120),
            _ => {}
        }
    }

    // 2. Windows system keys forwarded directly to the remote PC.
    if vk == VK_LWIN_CODE || vk == VK_RWIN_CODE {
        return SystemKeyDecision::ForwardToRemote;
    }
    if alt_down && (vk == VK_TAB_CODE || vk == VK_ESCAPE_CODE || vk == VK_F4_CODE) {
        return SystemKeyDecision::ForwardToRemote;
    }
    if ctrl_down && shift_down && vk == VK_ESCAPE_CODE {
        return SystemKeyDecision::ForwardToRemote;
    }

    SystemKeyDecision::PassThrough
}

/// Resolves the Set-1 hardware `(scan_code, extended)` pair for an intercepted system key,
/// guaranteeing canonical extended scancodes for `VK_LWIN`/`VK_RWIN` and fallbacks if a driver
/// reports `scanCode == 0`.
#[cfg_attr(not(windows), allow(dead_code))]
pub const fn resolve_hook_scancode(
    vk: u16,
    raw_scan_code: u16,
    raw_extended: bool,
) -> (u16, bool) {
    match vk {
        VK_LWIN_CODE => (
            if raw_scan_code != 0 {
                raw_scan_code
            } else {
                SCANCODE_LWIN
            },
            true,
        ),
        VK_RWIN_CODE => (
            if raw_scan_code != 0 {
                raw_scan_code
            } else {
                SCANCODE_RWIN
            },
            true,
        ),
        _ if raw_scan_code != 0 => (raw_scan_code, raw_extended),
        VK_TAB_CODE => (SCANCODE_TAB, false),
        VK_ESCAPE_CODE => (SCANCODE_ESCAPE, false),
        VK_F4_CODE => (SCANCODE_F4, false),
        _ => (0, raw_extended),
    }
}

/// Packs `(scan_code, extended, pressed)` into a lightweight `WPARAM` for `WM_APP_HOOK_KEY`:
/// `scan_code | (extended << 16) | (pressed << 17)`.
#[cfg_attr(not(windows), allow(dead_code))]
pub const fn pack_hook_key_wparam(scan_code: u16, extended: bool, pressed: bool) -> usize {
    (scan_code as usize) | ((extended as usize) << 16) | ((pressed as usize) << 17)
}

/// Unpacks `(scan_code, extended, pressed)` from a `WM_APP_HOOK_KEY` `WPARAM`.
#[cfg_attr(not(windows), allow(dead_code))]
pub const fn unpack_hook_key_wparam(raw: usize) -> (u16, bool, bool) {
    let scan_code = (raw & 0xFFFF) as u16;
    let extended = ((raw >> 16) & 1) != 0;
    let pressed = ((raw >> 17) & 1) != 0;
    (scan_code, extended, pressed)
}

/// Target rectangle inside the viewer client area where the remote video stream is rendered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VideoRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Platform-agnostic pointer action extracted from Win32 mouse messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerEventKind {
    Move { left_button_down: bool },
    Button { button: MouseButton, pressed: bool },
    Wheel { dx: i16, dy: i16 },
}

/// Computes the centered aspect-ratio-preserving destination rectangle inside `(client_w, client_h)`
/// for a remote stream of dimensions `(video_w, video_h)`.
///
/// Supports both landscape PC streams (e.g. 16:9) and portrait Android phone streams (e.g. 9:20).
pub fn compute_letterbox_rect(
    client_w: i32,
    client_h: i32,
    video_w: u16,
    video_h: u16,
) -> VideoRect {
    if client_w <= 0 || client_h <= 0 {
        return VideoRect::default();
    }
    if video_w == 0 || video_h == 0 {
        return VideoRect {
            x: 0,
            y: 0,
            width: client_w,
            height: client_h,
        };
    }

    let cw = i64::from(client_w);
    let ch = i64::from(client_h);
    let vw = i64::from(video_w);
    let vh = i64::from(video_h);

    if cw * vh > ch * vw {
        // Client area is wider than video -> pillarbox (left/right bars).
        let height = client_h;
        let width = ((ch * vw + vh / 2) / vh).clamp(1, cw) as i32;
        let x = (client_w - width) / 2;
        VideoRect {
            x,
            y: 0,
            width,
            height,
        }
    } else {
        // Client area is taller than or equal to video aspect -> letterbox (top/bottom bars).
        let width = client_w;
        let height = ((cw * vh + vw / 2) / vw).clamp(1, ch) as i32;
        let y = (client_h - height) / 2;
        VideoRect {
            x: 0,
            y,
            width,
            height,
        }
    }
}

/// Maps a client-area pixel point `(px, py)` into normalized `[0..=65535]` remote coordinates
/// clamped inside `rect`. Returns `None` if `rect` has non-positive dimensions.
pub fn map_client_point_to_norm(px: i32, py: i32, rect: VideoRect) -> Option<(u16, u16)> {
    if rect.width <= 0 || rect.height <= 0 {
        return None;
    }

    let x_norm = axis_to_norm(px, rect.x, rect.width);
    let y_norm = axis_to_norm(py, rect.y, rect.height);
    Some((x_norm, y_norm))
}

fn axis_to_norm(coord: i32, origin: i32, extent: i32) -> u16 {
    if extent <= 1 {
        return 0;
    }
    let max_idx = i64::from(extent) - 1;
    let rel = (i64::from(coord) - i64::from(origin)).clamp(0, max_idx);
    ((rel * 65_535 + max_idx / 2) / max_idx) as u16
}

/// Translates a Win32 pointer event into one or more protocol `InputEvent`s tailored for the
/// remote host platform (`PlatformKind::Windows` vs `PlatformKind::Android`).
pub fn translate_win32_pointer_for_platform(
    platform: PlatformKind,
    kind: PointerEventKind,
    px: i32,
    py: i32,
    rect: VideoRect,
) -> Vec<InputEvent> {
    match platform {
        PlatformKind::Windows => match kind {
            PointerEventKind::Move { .. } => map_client_point_to_norm(px, py, rect)
                .map(|(x_norm, y_norm)| vec![InputEvent::MouseMoveAbs { x_norm, y_norm }])
                .unwrap_or_default(),
            PointerEventKind::Button { button, pressed } => {
                let mut events = Vec::with_capacity(2);
                if let Some((x_norm, y_norm)) = map_client_point_to_norm(px, py, rect) {
                    events.push(InputEvent::MouseMoveAbs { x_norm, y_norm });
                }
                events.push(InputEvent::MouseButton { button, pressed });
                events
            }
            PointerEventKind::Wheel { dx, dy } => {
                if dx != 0 || dy != 0 {
                    vec![InputEvent::MouseScroll { dx, dy }]
                } else {
                    Vec::new()
                }
            }
        },
        PlatformKind::Android => match kind {
            PointerEventKind::Move { left_button_down } => {
                if !left_button_down {
                    return Vec::new();
                }
                map_client_point_to_norm(px, py, rect)
                    .map(|(x_norm, y_norm)| {
                        vec![InputEvent::Touch {
                            pointer_id: 0,
                            phase: TouchPhase::Move,
                            x_norm,
                            y_norm,
                        }]
                    })
                    .unwrap_or_default()
            }
            PointerEventKind::Button { button, pressed } => match button {
                MouseButton::Left => map_client_point_to_norm(px, py, rect)
                    .map(|(x_norm, y_norm)| {
                        let phase = if pressed {
                            TouchPhase::Down
                        } else {
                            TouchPhase::Up
                        };
                        vec![InputEvent::Touch {
                            pointer_id: 0,
                            phase,
                            x_norm,
                            y_norm,
                        }]
                    })
                    .unwrap_or_default(),
                MouseButton::Right | MouseButton::Back if !pressed => {
                    vec![InputEvent::AndroidAction {
                        action: AndroidAction::Back,
                    }]
                }
                MouseButton::Middle if !pressed => {
                    vec![InputEvent::AndroidAction {
                        action: AndroidAction::Home,
                    }]
                }
                MouseButton::Forward if !pressed => {
                    vec![InputEvent::AndroidAction {
                        action: AndroidAction::Recents,
                    }]
                }
                _ => Vec::new(),
            },
            PointerEventKind::Wheel { dx, dy } => {
                if dx != 0 || dy != 0 {
                    vec![InputEvent::MouseScroll { dx, dy }]
                } else {
                    Vec::new()
                }
            }
        },
    }
}

/// Maps Win32 virtual-key shortcuts into Android system navigation actions.
pub const fn translate_android_shortcut(vk: u16, alt_down: bool) -> Option<AndroidAction> {
    if vk == VK_ESCAPE_CODE {
        return Some(AndroidAction::Back);
    }
    if alt_down {
        return match vk {
            VK_H_CODE => Some(AndroidAction::Home),
            VK_R_CODE => Some(AndroidAction::Recents),
            VK_N_CODE => Some(AndroidAction::Notifications),
            VK_L_CODE => Some(AndroidAction::LockScreen),
            _ => None,
        };
    }
    None
}

/// Computes an ergonomic initial client window size adapted to either portrait Android or
/// landscape PC remote streams, fitting comfortably within the local monitor bounds.
pub fn compute_initial_window_size(
    screen_w: i32,
    screen_h: i32,
    video_w: u16,
    video_h: u16,
) -> (i32, i32) {
    let max_w = if screen_w > 0 {
        ((i64::from(screen_w) * 78) / 100).max(480) as i32
    } else {
        1280
    };
    let max_h = if screen_h > 0 {
        ((i64::from(screen_h) * 80) / 100).max(480) as i32
    } else {
        720
    };

    if video_w == 0 || video_h == 0 {
        return (max_w.min(1280), max_h.min(720));
    }

    let fit = compute_letterbox_rect(max_w, max_h, video_w, video_h);
    (fit.width.max(320), fit.height.max(240))
}

/// Returns a concise codec badge for the native viewer HUD titlebar.
pub const fn codec_hud_label(codec: CodecId) -> &'static str {
    match codec {
        CodecId::H264 => "H.264",
        CodecId::Hevc => "HEVC",
        CodecId::Av1 => "AV1",
        CodecId::Opus => "OPUS",
    }
}

/// Returns a concise quality profile badge (`4G`, `Auto`, `Balanced`, `Ultra`, `Ultra 120Hz`) for the HUD.
pub const fn quality_profile_hud_label(profile: QualityProfile) -> &'static str {
    match profile {
        QualityProfile::Auto => "Auto",
        QualityProfile::CellularLow => "4G",
        QualityProfile::Balanced => "Balanced",
        QualityProfile::LanUltra => "Ultra",
        QualityProfile::Ultra120 => "Ultra 120Hz",
    }
}

/// Encodes a `QualityProfile` into the `WPARAM` (`0..=4`) payload for `WM_APP_SET_PROFILE`.
pub const fn quality_profile_to_wparam(profile: QualityProfile) -> usize {
    match profile {
        QualityProfile::Auto => 0,
        QualityProfile::CellularLow => 1,
        QualityProfile::Balanced => 2,
        QualityProfile::LanUltra => 3,
        QualityProfile::Ultra120 => 4,
    }
}

/// Decodes a `WM_APP_SET_PROFILE` `WPARAM` (`0..=4`) back into a `QualityProfile`.
pub const fn quality_profile_from_wparam(raw: usize) -> Option<QualityProfile> {
    match raw {
        0 => Some(QualityProfile::Auto),
        1 => Some(QualityProfile::CellularLow),
        2 => Some(QualityProfile::Balanced),
        3 => Some(QualityProfile::LanUltra),
        4 => Some(QualityProfile::Ultra120),
        _ => None,
    }
}

/// Live telemetry & status flags rendered in the titlebar HUD and in-session Overlay Menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HudTelemetry {
    pub encode_us: u32,
    pub decode_us: u32,
    pub zero_copy: bool,
    pub dx12_active: bool,
    pub fec_active: bool,
    pub chroma_444: bool,
    pub target_120hz: bool,
    pub relative_mouse: bool,
    pub show_stats_hud: bool,
}

impl Default for HudTelemetry {
    fn default() -> Self {
        Self {
            encode_us: 0,
            decode_us: 0,
            zero_copy: false,
            dx12_active: false,
            fec_active: false,
            chroma_444: false,
            target_120hz: false,
            relative_mouse: false,
            show_stats_hud: true,
        }
    }
}

/// Formats the compact Parsec-style telemetry summary shown inside the Overlay Menu:
/// `Enc X.Xms · Dec X.Xms · Net Xms · 60fps · XX.X Mb/s · 120Hz · 4:4:4 · DX12 · ZC · FEC`.
pub fn format_overlay_stats_line(stats: Option<SessionStats>, telemetry: HudTelemetry) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(10);
    if telemetry.encode_us > 0 {
        let enc_ms = f64::from(telemetry.encode_us) / 1000.0;
        parts.push(format!("Enc {enc_ms:.1}ms"));
    }
    if telemetry.decode_us > 0 {
        let dec_ms = f64::from(telemetry.decode_us) / 1000.0;
        parts.push(format!("Dec {dec_ms:.1}ms"));
    }
    if let Some(s) = stats {
        let rtt_ms = if s.rtt_ms.is_finite() && s.rtt_ms > 0.0 {
            s.rtt_ms
        } else {
            0.0
        };
        let fps = if s.fps.is_finite() && s.fps > 0.0 {
            s.fps
        } else {
            0.0
        };
        let mbps = f64::from(s.bitrate_kbps) / 1000.0;
        parts.push(format!("Net {rtt_ms:.0}ms"));
        parts.push(format!("{fps:.0}fps"));
        parts.push(format!("{mbps:.1} Mb/s"));
    } else if parts.is_empty() {
        parts.push(tr("In attesa stream...").to_owned());
    }
    if telemetry.target_120hz {
        parts.push("120Hz".to_owned());
    }
    if telemetry.chroma_444 {
        parts.push("4:4:4".to_owned());
    }
    if telemetry.dx12_active {
        parts.push("DX12".to_owned());
    }
    if telemetry.zero_copy {
        parts.push("ZC".to_owned());
    }
    if telemetry.fec_active {
        parts.push("FEC".to_owned());
    }
    parts.join(" · ")
}

/// Formats the live viewer window title HUD string using the default system-key grab state.
#[cfg(test)]
pub fn format_hud_title(
    platform: PlatformKind,
    video_dims: (u32, u32),
    codec_label: &str,
    profile: QualityProfile,
    stats: Option<SessionStats>,
) -> String {
    format_hud_title_with_grab(
        platform,
        video_dims,
        codec_label,
        profile,
        stats,
        true,
        HudTelemetry::default(),
    )
}

/// Formats the live viewer window title HUD string with live telemetry (`Enc`/`Dec`/`Net`),
/// active codec & quality profile (`4G`, `Auto`, `Balanced`, `Ultra`), status tags
/// (`ZC`, `FEC`, `RelMouse`), Windows system-key grab indicator (`[Keys: Remote]` / `[Keys: Local]`),
/// and quick shortcut hints. When `telemetry.show_stats_hud == false`, returns a clean minimal title.
pub fn format_hud_title_with_grab(
    platform: PlatformKind,
    video_dims: (u32, u32),
    codec_label: &str,
    profile: QualityProfile,
    stats: Option<SessionStats>,
    system_key_grab: bool,
    telemetry: HudTelemetry,
) -> String {
    let base_name = match platform {
        PlatformKind::Windows => "Velox",
        PlatformKind::Android => "Velox [Android]",
    };
    if !telemetry.show_stats_hud {
        return base_name.to_owned();
    }

    let mut parts: Vec<String> = Vec::with_capacity(14);
    parts.push(base_name.to_owned());

    let (width, height) = video_dims;
    if width > 0 && height > 0 {
        parts.push(format!("{width}x{height}"));
    }

    let codec_trimmed = codec_label.trim();
    if !codec_trimmed.is_empty() {
        parts.push(codec_trimmed.to_owned());
    }

    parts.push(quality_profile_hud_label(profile).to_owned());

    if telemetry.encode_us > 0 {
        let enc_ms = f64::from(telemetry.encode_us) / 1000.0;
        parts.push(format!("Enc {enc_ms:.1}ms"));
    }
    if telemetry.decode_us > 0 {
        let dec_ms = f64::from(telemetry.decode_us) / 1000.0;
        parts.push(format!("Dec {dec_ms:.1}ms"));
    }

    match stats {
        Some(s) => {
            let fps = if s.fps.is_finite() && s.fps > 0.0 {
                s.fps
            } else {
                0.0
            };
            let rtt_ms = if s.rtt_ms.is_finite() && s.rtt_ms > 0.0 {
                s.rtt_ms
            } else {
                0.0
            };
            let loss = if s.packet_loss_pct.is_finite() && s.packet_loss_pct > 0.0 {
                s.packet_loss_pct
            } else {
                0.0
            };
            let mbps = f64::from(s.bitrate_kbps) / 1000.0;
            parts.push(format!("Net {rtt_ms:.0}ms"));
            parts.push(format!("{fps:.0} fps"));
            parts.push(format!("{mbps:.1} Mb/s"));
            if loss >= 0.1 {
                parts.push(pick(format!("{loss:.1}% persi"), format!("{loss:.1}% loss")));
            }
        }
        None => parts.push(tr("In attesa stream...").to_owned()),
    }

    if telemetry.chroma_444 {
        parts.push("4:4:4".to_owned());
    }
    if telemetry.dx12_active {
        parts.push("DX12".to_owned());
    }
    if telemetry.zero_copy {
        parts.push("ZC".to_owned());
    }
    if telemetry.fec_active {
        parts.push("FEC".to_owned());
    }
    if telemetry.relative_mouse {
        parts.push("RelMouse".to_owned());
    }

    match platform {
        PlatformKind::Windows if system_key_grab => {
            parts.push(tr("[Tasti: Remoto]").to_owned());
            parts.push("Ctrl+Shift+M=Menu".to_owned());
        }
        PlatformKind::Windows => {
            parts.push(tr("[Tasti: Locale]").to_owned());
            parts.push(tr("Ctrl+Shift+I=Immersivo").to_owned());
        }
        PlatformKind::Android => {}
    }

    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letterbox_handles_landscape_pc_and_portrait_android_screens() {
        // Exact 16:9 fit.
        assert_eq!(
            compute_letterbox_rect(1920, 1080, 2560, 1440),
            VideoRect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            }
        );

        // Portrait Android 9:20 (1080x2400) inside landscape 1600x900 desktop window -> centered pillarbox.
        let android_rect = compute_letterbox_rect(1600, 900, 1080, 2400);
        assert_eq!(android_rect.y, 0);
        assert_eq!(android_rect.height, 900);
        assert_eq!(android_rect.width, 405);
        assert_eq!(android_rect.x, (1600 - 405) / 2);

        // Landscape 16:9 PC inside narrow 800x900 window -> centered letterbox.
        let pc_tall = compute_letterbox_rect(800, 900, 1920, 1080);
        assert_eq!(pc_tall.x, 0);
        assert_eq!(pc_tall.width, 800);
        assert_eq!(pc_tall.height, 450);
        assert_eq!(pc_tall.y, (900 - 450) / 2);

        // Degenerate inputs.
        assert_eq!(compute_letterbox_rect(0, 1080, 1920, 1080), VideoRect::default());
        assert_eq!(compute_letterbox_rect(1920, -10, 1920, 1080), VideoRect::default());
        assert_eq!(
            compute_letterbox_rect(1280, 720, 0, 0),
            VideoRect {
                x: 0,
                y: 0,
                width: 1280,
                height: 720,
            }
        );
    }

    #[test]
    fn client_point_mapping_clamps_boundaries_and_rejects_empty_rect() {
        assert_eq!(map_client_point_to_norm(10, 10, VideoRect::default()), None);

        let rect = VideoRect {
            x: 100,
            y: 50,
            width: 401,
            height: 201,
        };
        // Exact corners and center.
        assert_eq!(map_client_point_to_norm(100, 50, rect), Some((0, 0)));
        assert_eq!(map_client_point_to_norm(500, 250, rect), Some((65_535, 65_535)));
        assert_eq!(map_client_point_to_norm(300, 150, rect), Some((32_768, 32_768)));

        // Out-of-bounds points clamp smoothly to edge coordinates (0 or 65535).
        assert_eq!(map_client_point_to_norm(-50, -20, rect), Some((0, 0)));
        assert_eq!(map_client_point_to_norm(9999, 9999, rect), Some((65_535, 65_535)));

        // 1x1 viewport never divides by zero.
        let tiny = VideoRect {
            x: 10,
            y: 20,
            width: 1,
            height: 1,
        };
        assert_eq!(map_client_point_to_norm(10, 20, tiny), Some((0, 0)));
    }

    #[test]
    fn pointer_translation_matches_windows_and_android_contracts() {
        let rect = VideoRect {
            x: 200,
            y: 0,
            width: 401,
            height: 801,
        };

        // Windows host receives absolute mouse moves, buttons, and wheel.
        assert_eq!(
            translate_win32_pointer_for_platform(
                PlatformKind::Windows,
                PointerEventKind::Move {
                    left_button_down: false
                },
                400,
                400,
                rect,
            ),
            vec![InputEvent::MouseMoveAbs {
                x_norm: 32_768,
                y_norm: 32_768,
            }]
        );
        assert_eq!(
            translate_win32_pointer_for_platform(
                PlatformKind::Windows,
                PointerEventKind::Button {
                    button: MouseButton::Right,
                    pressed: true,
                },
                200,
                0,
                rect,
            ),
            vec![
                InputEvent::MouseMoveAbs {
                    x_norm: 0,
                    y_norm: 0,
                },
                InputEvent::MouseButton {
                    button: MouseButton::Right,
                    pressed: true,
                },
            ]
        );
        assert_eq!(
            translate_win32_pointer_for_platform(
                PlatformKind::Windows,
                PointerEventKind::Wheel { dx: 0, dy: 120 },
                0,
                0,
                rect,
            ),
            vec![InputEvent::MouseScroll { dx: 0, dy: 120 }]
        );

        // Android host ignores unpressed hover, maps left press/drag/release to Touch,
        // right release to Back, middle release to Home, and wheel to MouseScroll.
        assert!(translate_win32_pointer_for_platform(
            PlatformKind::Android,
            PointerEventKind::Move {
                left_button_down: false
            },
            400,
            400,
            rect,
        )
        .is_empty());

        assert_eq!(
            translate_win32_pointer_for_platform(
                PlatformKind::Android,
                PointerEventKind::Button {
                    button: MouseButton::Left,
                    pressed: true,
                },
                200,
                0,
                rect,
            ),
            vec![InputEvent::Touch {
                pointer_id: 0,
                phase: TouchPhase::Down,
                x_norm: 0,
                y_norm: 0,
            }]
        );
        assert_eq!(
            translate_win32_pointer_for_platform(
                PlatformKind::Android,
                PointerEventKind::Move {
                    left_button_down: true
                },
                400,
                400,
                rect,
            ),
            vec![InputEvent::Touch {
                pointer_id: 0,
                phase: TouchPhase::Move,
                x_norm: 32_768,
                y_norm: 32_768,
            }]
        );
        assert_eq!(
            translate_win32_pointer_for_platform(
                PlatformKind::Android,
                PointerEventKind::Button {
                    button: MouseButton::Left,
                    pressed: false,
                },
                600,
                800,
                rect,
            ),
            vec![InputEvent::Touch {
                pointer_id: 0,
                phase: TouchPhase::Up,
                x_norm: 65_535,
                y_norm: 65_535,
            }]
        );

        assert!(translate_win32_pointer_for_platform(
            PlatformKind::Android,
            PointerEventKind::Button {
                button: MouseButton::Right,
                pressed: true,
            },
            400,
            400,
            rect,
        )
        .is_empty());
        assert_eq!(
            translate_win32_pointer_for_platform(
                PlatformKind::Android,
                PointerEventKind::Button {
                    button: MouseButton::Right,
                    pressed: false,
                },
                400,
                400,
                rect,
            ),
            vec![InputEvent::AndroidAction {
                action: AndroidAction::Back,
            }]
        );
        assert_eq!(
            translate_win32_pointer_for_platform(
                PlatformKind::Android,
                PointerEventKind::Button {
                    button: MouseButton::Middle,
                    pressed: false,
                },
                400,
                400,
                rect,
            ),
            vec![InputEvent::AndroidAction {
                action: AndroidAction::Home,
            }]
        );
        assert_eq!(
            translate_win32_pointer_for_platform(
                PlatformKind::Android,
                PointerEventKind::Wheel { dx: 0, dy: -120 },
                400,
                400,
                rect,
            ),
            vec![InputEvent::MouseScroll { dx: 0, dy: -120 }]
        );
    }

    #[test]
    fn android_keyboard_shortcuts_map_expected_actions() {
        assert_eq!(
            translate_android_shortcut(VK_ESCAPE_CODE, false),
            Some(AndroidAction::Back)
        );
        assert_eq!(
            translate_android_shortcut(VK_ESCAPE_CODE, true),
            Some(AndroidAction::Back)
        );
        assert_eq!(
            translate_android_shortcut(VK_H_CODE, true),
            Some(AndroidAction::Home)
        );
        assert_eq!(
            translate_android_shortcut(VK_R_CODE, true),
            Some(AndroidAction::Recents)
        );
        assert_eq!(
            translate_android_shortcut(VK_N_CODE, true),
            Some(AndroidAction::Notifications)
        );
        assert_eq!(
            translate_android_shortcut(VK_L_CODE, true),
            Some(AndroidAction::LockScreen)
        );

        assert_eq!(translate_android_shortcut(VK_H_CODE, false), None);
        assert_eq!(translate_android_shortcut(VK_R_CODE, false), None);
        assert_eq!(translate_android_shortcut(VK_N_CODE, false), None);
        assert_eq!(translate_android_shortcut(VK_L_CODE, false), None);
        assert_eq!(translate_android_shortcut(0x41, true), None);
    }

    #[test]
    fn initial_window_size_and_hud_title_adapt_to_platform() {
        use crate::i18n::TestLanguageGuard;
        use velox_core::i18n::UiLanguage;

        let (pw, ph) = compute_initial_window_size(2560, 1440, 1080, 2400);
        assert!(ph > pw, "Android portrait stream should produce portrait window ({pw}x{ph})");
        assert!(ph <= 1440 && pw >= 320);

        let (lw, lh) = compute_initial_window_size(2560, 1440, 2560, 1440);
        assert!(lw > lh, "PC landscape stream should produce landscape window ({lw}x{lh})");

        {
            let _en = TestLanguageGuard::set(UiLanguage::English);
            let windows_live = format_hud_title_with_grab(
                PlatformKind::Windows,
                (2560, 1440),
                codec_hud_label(CodecId::Hevc),
                QualityProfile::LanUltra,
                Some(SessionStats {
                    rtt_ms: 7.0,
                    fps: 60.0,
                    bitrate_kbps: 24_500,
                    packet_loss_pct: 0.0,
                }),
                true,
                HudTelemetry {
                    encode_us: 3_800,
                    decode_us: 900,
                    zero_copy: true,
                    dx12_active: false,
                    fec_active: true,
                    chroma_444: false,
                    target_120hz: false,
                    relative_mouse: true,
                    show_stats_hud: true,
                },
            );
            assert_eq!(
                windows_live,
                "Velox · 2560x1440 · HEVC · Ultra · Enc 3.8ms · Dec 0.9ms · Net 7ms · 60 fps · 24.5 Mb/s · ZC · FEC · RelMouse · [Keys: Remote] · Ctrl+Shift+M=Menu"
            );

            let hidden_hud = format_hud_title_with_grab(
                PlatformKind::Windows,
                (2560, 1440),
                codec_hud_label(CodecId::Hevc),
                QualityProfile::LanUltra,
                Some(SessionStats {
                    rtt_ms: 4.0,
                    fps: 60.0,
                    bitrate_kbps: 24_500,
                    packet_loss_pct: 0.0,
                }),
                true,
                HudTelemetry {
                    show_stats_hud: false,
                    ..HudTelemetry::default()
                },
            );
            assert_eq!(hidden_hud, "Velox");

            let overlay_stats = format_overlay_stats_line(
                Some(SessionStats {
                    rtt_ms: 5.0,
                    fps: 60.0,
                    bitrate_kbps: 25_000,
                    packet_loss_pct: 0.0,
                }),
                HudTelemetry {
                    encode_us: 3_600,
                    decode_us: 800,
                    zero_copy: true,
                    dx12_active: false,
                    fec_active: true,
                    chroma_444: false,
                    target_120hz: false,
                    relative_mouse: false,
                    show_stats_hud: true,
                },
            );
            assert_eq!(
                overlay_stats,
                "Enc 3.6ms · Dec 0.8ms · Net 5ms · 60fps · 25.0 Mb/s · ZC · FEC"
            );
            assert_eq!(
                format_overlay_stats_line(None, HudTelemetry::default()),
                "Waiting for stream..."
            );

            let android_title = format_hud_title(
                PlatformKind::Android,
                (1080, 2400),
                codec_hud_label(CodecId::H264),
                QualityProfile::Auto,
                Some(SessionStats {
                    rtt_ms: 9.0,
                    fps: 59.8,
                    bitrate_kbps: 12_500,
                    packet_loss_pct: 0.2,
                }),
            );
            assert_eq!(
                android_title,
                "Velox [Android] · 1080x2400 · H.264 · Auto · Net 9ms · 60 fps · 12.5 Mb/s · 0.2% loss"
            );

            let initial_title = format_hud_title(
                PlatformKind::Windows,
                (2560, 1440),
                codec_hud_label(CodecId::Hevc),
                QualityProfile::CellularLow,
                None,
            );
            assert_eq!(
                initial_title,
                "Velox · 2560x1440 · HEVC · 4G · Waiting for stream... · [Keys: Remote] · Ctrl+Shift+M=Menu"
            );

            let local_title = format_hud_title_with_grab(
                PlatformKind::Windows,
                (1920, 1080),
                codec_hud_label(CodecId::H264),
                QualityProfile::Balanced,
                None,
                false,
                HudTelemetry::default(),
            );
            assert_eq!(
                local_title,
                "Velox · 1920x1080 · H.264 · Balanced · Waiting for stream... · [Keys: Local] · Ctrl+Shift+I=Immersive"
            );

            // Edge cases: non-finite / negative stats and missing dims/codec do not emit NaN or empty separators.
            let sanitized = format_hud_title_with_grab(
                PlatformKind::Android,
                (0, 0),
                "   ",
                QualityProfile::Auto,
                Some(SessionStats {
                    rtt_ms: -5.0,
                    fps: f32::NAN,
                    bitrate_kbps: 0,
                    packet_loss_pct: f32::INFINITY,
                }),
                false,
                HudTelemetry::default(),
            );
            assert_eq!(sanitized, "Velox [Android] · Auto · Net 0ms · 0 fps · 0.0 Mb/s");
        }

        {
            let _it = TestLanguageGuard::set(UiLanguage::Italian);
            assert_eq!(
                format_overlay_stats_line(None, HudTelemetry::default()),
                "In attesa stream..."
            );
            let it_remote = format_hud_title(
                PlatformKind::Windows,
                (2560, 1440),
                codec_hud_label(CodecId::Hevc),
                QualityProfile::CellularLow,
                None,
            );
            assert_eq!(
                it_remote,
                "Velox · 2560x1440 · HEVC · 4G · In attesa stream... · [Tasti: Remoto] · Ctrl+Shift+M=Menu"
            );
            let it_local = format_hud_title_with_grab(
                PlatformKind::Windows,
                (1920, 1080),
                codec_hud_label(CodecId::H264),
                QualityProfile::Balanced,
                Some(SessionStats {
                    rtt_ms: 9.0,
                    fps: 59.8,
                    bitrate_kbps: 12_500,
                    packet_loss_pct: 0.2,
                }),
                false,
                HudTelemetry::default(),
            );
            assert_eq!(
                it_local,
                "Velox · 1920x1080 · H.264 · Balanced · Net 9ms · 60 fps · 12.5 Mb/s · 0.2% persi · [Tasti: Locale] · Ctrl+Shift+I=Immersivo"
            );
        }
    }

    #[test]
    fn quality_profile_hotkeys_and_wparam_roundtrip() {
        // Ctrl+LeftAlt+1 -> 4G (CellularLow), 2 -> Auto, 3 -> Ultra (LanUltra), 4 -> Ultra120.
        assert_eq!(
            should_intercept_system_key(VK_1_CODE, true, true, false, false),
            SystemKeyDecision::SetQualityProfile(QualityProfile::CellularLow)
        );
        assert_eq!(
            should_intercept_system_key(VK_2_CODE, true, true, false, false),
            SystemKeyDecision::SetQualityProfile(QualityProfile::Auto)
        );
        assert_eq!(
            should_intercept_system_key(VK_3_CODE, true, true, false, false),
            SystemKeyDecision::SetQualityProfile(QualityProfile::LanUltra)
        );
        assert_eq!(
            should_intercept_system_key(VK_4_CODE, true, true, false, false),
            SystemKeyDecision::SetQualityProfile(QualityProfile::Ultra120)
        );

        // AltGr (LCtrl + RAlt) MUST pass through so European/US-Intl layouts never hijack 1/2/3/4.
        for vk in [VK_1_CODE, VK_2_CODE, VK_3_CODE, VK_4_CODE] {
            assert_eq!(
                should_intercept_system_key(vk, true, true, true, false),
                SystemKeyDecision::PassThrough
            );
        }

        // With Shift, or without both Ctrl and Alt, digits pass through normally.
        for vk in [VK_1_CODE, VK_2_CODE, VK_3_CODE, VK_4_CODE] {
            assert_eq!(
                should_intercept_system_key(vk, true, true, false, true),
                SystemKeyDecision::PassThrough
            );
            assert_eq!(
                should_intercept_system_key(vk, true, false, false, false),
                SystemKeyDecision::PassThrough
            );
            assert_eq!(
                should_intercept_system_key(vk, false, true, false, false),
                SystemKeyDecision::PassThrough
            );
            assert_eq!(
                should_intercept_system_key(vk, false, false, false, false),
                SystemKeyDecision::PassThrough
            );
        }

        // WM_APP_SET_PROFILE WPARAM (0..=4) roundtrip & out-of-range guard.
        for profile in [
            QualityProfile::Auto,
            QualityProfile::CellularLow,
            QualityProfile::Balanced,
            QualityProfile::LanUltra,
            QualityProfile::Ultra120,
        ] {
            let encoded = quality_profile_to_wparam(profile);
            assert!(encoded <= 4);
            assert_eq!(quality_profile_from_wparam(encoded), Some(profile));
        }
        assert_eq!(quality_profile_from_wparam(5), None);
        assert_eq!(quality_profile_from_wparam(usize::MAX), None);

        assert_eq!(quality_profile_hud_label(QualityProfile::CellularLow), "4G");
        assert_eq!(quality_profile_hud_label(QualityProfile::Auto), "Auto");
        assert_eq!(quality_profile_hud_label(QualityProfile::Balanced), "Balanced");
        assert_eq!(quality_profile_hud_label(QualityProfile::LanUltra), "Ultra");
        assert_eq!(quality_profile_hud_label(QualityProfile::Ultra120), "Ultra 120Hz");
        assert_eq!(codec_hud_label(CodecId::H264), "H.264");
        assert_eq!(codec_hud_label(CodecId::Hevc), "HEVC");
        assert_eq!(codec_hud_label(CodecId::Av1), "AV1");
    }

    #[test]
    fn system_key_hook_decision_handles_win_shortcuts_and_local_hotkeys() {
        // Left/Right Win keys always forward to remote Windows PC.
        assert_eq!(
            should_intercept_system_key(VK_LWIN_CODE, false, false, false, false),
            SystemKeyDecision::ForwardToRemote
        );
        assert_eq!(
            should_intercept_system_key(VK_RWIN_CODE, false, false, false, false),
            SystemKeyDecision::ForwardToRemote
        );
        assert_eq!(
            should_intercept_system_key(VK_LWIN_CODE, true, false, false, false),
            SystemKeyDecision::ForwardToRemote
        );

        // Alt+Tab, Alt+Shift+Tab, Alt+Esc, Alt+F4 forward to remote PC.
        assert_eq!(
            should_intercept_system_key(VK_TAB_CODE, false, true, false, false),
            SystemKeyDecision::ForwardToRemote
        );
        assert_eq!(
            should_intercept_system_key(VK_TAB_CODE, false, true, false, true),
            SystemKeyDecision::ForwardToRemote
        );
        assert_eq!(
            should_intercept_system_key(VK_ESCAPE_CODE, false, true, false, false),
            SystemKeyDecision::ForwardToRemote
        );
        assert_eq!(
            should_intercept_system_key(VK_F4_CODE, false, true, false, false),
            SystemKeyDecision::ForwardToRemote
        );

        // Ctrl+Shift+Esc opens remote Task Manager.
        assert_eq!(
            should_intercept_system_key(VK_ESCAPE_CODE, true, false, false, true),
            SystemKeyDecision::ForwardToRemote
        );

        // Local viewer hotkeys: Ctrl+Alt+End -> CAD, Ctrl+Alt+Shift+Q -> Close,
        // Ctrl+Alt+Shift+G / Ctrl+Shift+I -> Toggle Grab, Ctrl+Shift+M -> Overlay,
        // Ctrl+Shift+D -> Cycle Display, Ctrl+Shift+R -> Relative Mouse.
        assert_eq!(
            should_intercept_system_key(VK_END_CODE, true, true, false, false),
            SystemKeyDecision::LocalSendCtrlAltDel
        );
        assert_eq!(
            should_intercept_system_key(VK_END_CODE, true, true, false, true),
            SystemKeyDecision::LocalSendCtrlAltDel
        );
        assert_eq!(
            should_intercept_system_key(VK_Q_CODE, true, true, false, true),
            SystemKeyDecision::LocalCloseViewer
        );
        assert_eq!(
            should_intercept_system_key(VK_G_CODE, true, true, false, true),
            SystemKeyDecision::LocalToggleSystemKeyGrab
        );
        assert_eq!(
            should_intercept_system_key(VK_M_CODE, true, false, false, true),
            SystemKeyDecision::LocalToggleOverlay
        );
        assert_eq!(
            should_intercept_system_key(VK_F_CODE, true, false, false, true),
            SystemKeyDecision::LocalToggleFilesOverlay
        );
        assert_eq!(
            should_intercept_system_key(VK_D_CODE, true, false, false, true),
            SystemKeyDecision::LocalCycleDisplay
        );
        assert_eq!(
            should_intercept_system_key(VK_R_CODE, true, false, false, true),
            SystemKeyDecision::LocalToggleRelativeMouse
        );
        assert_eq!(
            should_intercept_system_key(VK_I_CODE, true, false, false, true),
            SystemKeyDecision::LocalToggleSystemKeyGrab
        );
        // Ctrl+Alt+Shift+M/F/D/R/I should NOT match the Ctrl+Shift-only shortcuts.
        for vk in [VK_M_CODE, VK_F_CODE, VK_D_CODE, VK_R_CODE, VK_I_CODE] {
            assert_eq!(
                should_intercept_system_key(vk, true, true, false, true),
                SystemKeyDecision::PassThrough
            );
            assert_eq!(
                should_intercept_system_key(vk, true, false, false, false),
                SystemKeyDecision::PassThrough
            );
            assert_eq!(
                should_intercept_system_key(vk, false, false, false, true),
                SystemKeyDecision::PassThrough
            );
        }

        // Non-system keys & plain Tab/Esc/F4/Q/G/End pass through normally.
        assert_eq!(
            should_intercept_system_key(VK_TAB_CODE, false, false, false, false),
            SystemKeyDecision::PassThrough
        );
        assert_eq!(
            should_intercept_system_key(VK_ESCAPE_CODE, false, false, false, false),
            SystemKeyDecision::PassThrough
        );
        assert_eq!(
            should_intercept_system_key(VK_F4_CODE, false, false, false, false),
            SystemKeyDecision::PassThrough
        );
        assert_eq!(
            should_intercept_system_key(VK_Q_CODE, true, true, false, false),
            SystemKeyDecision::PassThrough
        );
        assert_eq!(
            should_intercept_system_key(VK_G_CODE, true, true, false, false),
            SystemKeyDecision::PassThrough
        );
        assert_eq!(
            should_intercept_system_key(VK_END_CODE, true, false, false, false),
            SystemKeyDecision::PassThrough
        );
        assert_eq!(
            should_intercept_system_key(0x41, false, false, false, false),
            SystemKeyDecision::PassThrough
        );
    }

    #[test]
    fn hook_scancode_and_wparam_packing_roundtrip() {
        assert_eq!(
            resolve_hook_scancode(VK_LWIN_CODE, 0, false),
            (SCANCODE_LWIN, true)
        );
        assert_eq!(
            resolve_hook_scancode(VK_RWIN_CODE, 0x5C, false),
            (SCANCODE_RWIN, true)
        );
        assert_eq!(
            resolve_hook_scancode(VK_TAB_CODE, 0, false),
            (SCANCODE_TAB, false)
        );
        assert_eq!(
            resolve_hook_scancode(VK_ESCAPE_CODE, 0, false),
            (SCANCODE_ESCAPE, false)
        );
        assert_eq!(
            resolve_hook_scancode(VK_F4_CODE, 0, false),
            (SCANCODE_F4, false)
        );

        for (scan, ext, pressed) in [
            (SCANCODE_LWIN, true, true),
            (SCANCODE_LWIN, true, false),
            (SCANCODE_RWIN, true, true),
            (SCANCODE_TAB, false, true),
            (SCANCODE_F4, false, false),
        ] {
            let packed = pack_hook_key_wparam(scan, ext, pressed);
            assert_eq!(unpack_hook_key_wparam(packed), (scan, ext, pressed));
        }

        assert_eq!(modifier_bit_for_vk(VK_LCONTROL_CODE), MOD_LCTRL);
        assert_eq!(modifier_bit_for_vk(VK_RCONTROL_CODE), MOD_RCTRL);
        assert_eq!(modifier_bit_for_vk(VK_LMENU_CODE), MOD_LALT);
        assert_eq!(modifier_bit_for_vk(VK_RMENU_CODE), MOD_RALT);
        assert_eq!(modifier_bit_for_vk(VK_LSHIFT_CODE), MOD_LSHIFT);
        assert_eq!(modifier_bit_for_vk(VK_RSHIFT_CODE), MOD_RSHIFT);
        assert_eq!(modifier_bit_for_vk(0x41), 0);
    }

    #[test]
    fn remote_modifier_tracker_tracks_all_eight_modifiers_and_drains_clean_releases() {
        let mut tracker = RemoteModifierTracker::default();
        assert_eq!(tracker.held_mask(), 0);
        assert!(tracker.take_release_events().is_empty());

        // Non-modifier keys are ignored.
        tracker.record_key(0x1E, false, true); // 'A'
        assert_eq!(tracker.held_mask(), 0);

        // Simulate Ctrl+Alt+Shift+Q exit flow: LCtrl + LAlt + LShift pressed before WM_CLOSE.
        tracker.record_key(SCANCODE_CTRL, false, true);
        tracker.record_key(SCANCODE_ALT, false, true);
        tracker.record_key(SCANCODE_LSHIFT, false, true);
        assert_eq!(
            tracker.held_mask(),
            REMOTE_MOD_LCTRL | REMOTE_MOD_LALT | REMOTE_MOD_LSHIFT
        );

        let releases = tracker.take_release_events();
        assert_eq!(tracker.held_mask(), 0);
        assert_eq!(
            releases,
            vec![
                InputEvent::Key {
                    scan_code: SCANCODE_CTRL,
                    extended: false,
                    pressed: false,
                },
                InputEvent::Key {
                    scan_code: SCANCODE_ALT,
                    extended: false,
                    pressed: false,
                },
                InputEvent::Key {
                    scan_code: SCANCODE_LSHIFT,
                    extended: false,
                    pressed: false,
                },
            ]
        );
        // Second drain is a no-op.
        assert!(tracker.take_release_events().is_empty());

        // Press all 8 modifiers (including RShift reported with extended=false by Win32 WM_KEYDOWN).
        tracker.record_key(SCANCODE_CTRL, false, true);
        tracker.record_key(SCANCODE_CTRL, true, true);
        tracker.record_key(SCANCODE_ALT, false, true);
        tracker.record_key(SCANCODE_ALT, true, true);
        tracker.record_key(SCANCODE_LSHIFT, false, true);
        tracker.record_key(SCANCODE_RSHIFT, false, true);
        tracker.record_key(SCANCODE_LWIN, true, true);
        tracker.record_key(SCANCODE_RWIN, true, true);
        assert_eq!(tracker.held_mask(), 0xFF);

        // Releasing RCtrl + RWin individually clears only those bits.
        tracker.record_key(SCANCODE_CTRL, true, false);
        tracker.record_key(SCANCODE_RWIN, true, false);
        assert_eq!(
            tracker.held_mask(),
            !(REMOTE_MOD_RCTRL | REMOTE_MOD_RWIN)
        );

        let remaining = tracker.take_release_events();
        assert_eq!(tracker.held_mask(), 0);
        assert_eq!(remaining.len(), 6);
        assert!(remaining.contains(&InputEvent::Key {
            scan_code: SCANCODE_RSHIFT,
            extended: true,
            pressed: false,
        }));
        assert!(remaining.contains(&InputEvent::Key {
            scan_code: SCANCODE_LWIN,
            extended: true,
            pressed: false,
        }));
        assert!(remaining.contains(&InputEvent::Key {
            scan_code: SCANCODE_ALT,
            extended: true,
            pressed: false,
        }));
    }

    #[test]
    fn hud_and_overlay_report_dx12_badge_only_when_active() {
        let stats = Some(SessionStats {
            fps: 60.0,
            rtt_ms: 2.1,
            bitrate_kbps: 15_000,
            packet_loss_pct: 0.0,
        });
        let t11 = HudTelemetry {
            dx12_active: false,
            ..HudTelemetry::default()
        };
        let t12 = HudTelemetry {
            dx12_active: true,
            ..HudTelemetry::default()
        };

        let title_11 = format_hud_title_with_grab(
            PlatformKind::Windows,
            (1920, 1080),
            "HEVC",
            QualityProfile::Auto,
            stats,
            true,
            t11,
        );
        let title_12 = format_hud_title_with_grab(
            PlatformKind::Windows,
            (1920, 1080),
            "HEVC",
            QualityProfile::Auto,
            stats,
            true,
            t12,
        );
        assert!(!title_11.contains("DX12"));
        assert!(title_12.contains("DX12"));

        let ov_11 = format_overlay_stats_line(stats, t11);
        let ov_12 = format_overlay_stats_line(stats, t12);
        assert!(!ov_11.contains("DX12"));
        assert!(ov_12.contains("DX12"));
    }

    #[test]
    fn hud_and_overlay_report_av1_120hz_and_chroma_444_badges() {
        let stats = Some(SessionStats {
            fps: 120.0,
            rtt_ms: 1.8,
            bitrate_kbps: 50_000,
            packet_loss_pct: 0.0,
        });
        let tel = HudTelemetry {
            encode_us: 2_100,
            decode_us: 700,
            zero_copy: true,
            dx12_active: true,
            fec_active: false,
            chroma_444: true,
            target_120hz: true,
            relative_mouse: false,
            show_stats_hud: true,
        };
        let title = format_hud_title_with_grab(
            PlatformKind::Windows,
            (2560, 1440),
            codec_hud_label(CodecId::Av1),
            QualityProfile::Ultra120,
            stats,
            true,
            tel,
        );
        assert!(title.contains("AV1"));
        assert!(title.contains("Ultra 120Hz"));
        assert!(title.contains("4:4:4"));
        assert!(title.contains("DX12"));

        let ov = format_overlay_stats_line(stats, tel);
        assert!(ov.contains("120Hz"));
        assert!(ov.contains("4:4:4"));
        assert!(ov.contains("DX12"));
    }
}
