//! Native Software KVM Edge-Crossing engine ("TwinDesk Killer", Pure Rust + Win32 LL hooks).
//!
//! Allows moving the local mouse cursor past a configured edge of the primary Windows monitor
//! (`Left` / `Right` / `Top` / `Bottom`) to seamlessly control a saved Velox friend's PC
//! (mouse, keyboard, and clipboard) over an encrypted TLS 1.3 pinned QUIC session in `kvm_only`
//! mode (**0% GPU video encoding** on the remote host, `< 1 ms` `tdv2` 13B mouse datagram lane).
//!
//! Guaranteed immediate escape (impossible to get trapped):
//! 1. Move the virtual cursor back past the entry edge on the remote display.
//! 2. Press `Ctrl+Alt+S` at any time (instant toggle).
//! 3. Press `Esc` 3 times within 1 second (Emergency Escape) or on remote disconnect.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use velox_core::file_sync::is_forbidden_sensitive_transfer_path;
use velox_core::friends::{ordered_connect_candidates, FriendEntry};
use velox_core::protocol::{
    AetherKvmEdge, InputEvent, MouseButton, MAX_AETHER_KVM_MONITORS,
};
use velox_core::settings::KvmEdge;

/// Dwell duration at the configured monitor edge before engaging KVM (prevents accidental crosses
/// when touching scrollbars or window borders).
pub const EDGE_DWELL_DURATION: Duration = Duration::from_millis(80);

/// Cooldown after disengaging back to the local monitor before edge-dwell can trigger again.
pub const REENGAGE_COOLDOWN: Duration = Duration::from_millis(250);

/// Sliding window for triple-Escape emergency disengage.
pub const EMERGENCY_ESC_WINDOW: Duration = Duration::from_secs(1);

/// Number of distinct `Esc` key presses inside [`EMERGENCY_ESC_WINDOW`] required to force disengage.
pub const EMERGENCY_ESC_PRESSES: usize = 3;

/// Initial normalized inset (`0..=65535`) when entering the remote display from the opposite edge
/// so 1-2px of hand tremor never bounces back immediately.
pub const REMOTE_ENTRY_INSET_NORM: f64 = 2048.0;

/// Pixel inset when restoring the local cursor after returning from the remote display.
pub const LOCAL_REENTRY_INSET_PX: i32 = 12;

/// Ignore synthetic/pre-anchor jumps during the brief window while `SetCursorPos(anchor)` settles.
const ANCHOR_SETTLE_WINDOW: Duration = Duration::from_millis(25);
const ANCHOR_SETTLE_MAX_DELTA_PX: i32 = 240;

/// Maximum number of files staged or probed in a single KVM Edge File Flick (`16`).
pub const MAX_KVM_FLICK_FILES: usize = 16;

/// Freshness TTL (`30s`) for explicitly staged KVM Edge File Flick items (e.g. dragged from
/// `Notchie` File Shelf) so stale staged entries never fire unexpectedly later.
pub const KVM_STAGED_FLICK_TTL: Duration = Duration::from_secs(30);

struct StagedKvmFlickQueue {
    paths: Vec<PathBuf>,
    staged_at: Option<Instant>,
}

static STAGED_KVM_FLICK: OnceLock<Mutex<StagedKvmFlickQueue>> = OnceLock::new();

fn staged_kvm_flick_mutex() -> &'static Mutex<StagedKvmFlickQueue> {
    STAGED_KVM_FLICK.get_or_init(|| {
        Mutex::new(StagedKvmFlickQueue {
            paths: Vec::new(),
            staged_at: None,
        })
    })
}

fn sanitize_kvm_flick_paths(raw_paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out = Vec::with_capacity(raw_paths.len().min(MAX_KVM_FLICK_FILES));
    let mut seen_lower = HashSet::with_capacity(raw_paths.len().min(MAX_KVM_FLICK_FILES));

    for path in raw_paths {
        if out.len() >= MAX_KVM_FLICK_FILES {
            break;
        }
        let lossy = path.to_string_lossy();
        let trimmed = lossy.trim();
        if trimmed.is_empty() || trimmed.len() > 4_096 || trimmed.contains('\0') {
            continue;
        }
        // Reject UNC/device namespaces (`\\`), traversal (`..`), and NTFS ADS (`:` past drive letter).
        if trimmed.starts_with(r"\\")
            || trimmed.starts_with("//")
            || path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
            || trimmed
                .as_bytes()
                .get(2..)
                .is_some_and(|tail| tail.contains(&b':'))
        {
            continue;
        }
        if is_forbidden_sensitive_transfer_path(&path) {
            continue;
        }
        // Reject symlinks / NTFS junctions whenever the path exists on disk.
        if std::fs::symlink_metadata(&path).is_ok()
            && velox_core::file_sync::ensure_no_reparse_in_path_chain(&path).is_err()
        {
            continue;
        }
        let key = trimmed.to_ascii_lowercase();
        if seen_lower.insert(key) {
            out.push(path);
        }
    }
    out
}

fn queue_kvm_flick_files_at(paths: Vec<PathBuf>, now: Instant) -> usize {
    let sanitized = sanitize_kvm_flick_paths(paths);
    let count = sanitized.len();
    if let Ok(mut guard) = staged_kvm_flick_mutex().lock() {
        guard.paths = sanitized;
        guard.staged_at = if count > 0 { Some(now) } else { None };
    }
    count
}

fn take_kvm_flick_files_at(now: Instant) -> Vec<PathBuf> {
    let Ok(mut guard) = staged_kvm_flick_mutex().lock() else {
        return Vec::new();
    };
    if guard.paths.is_empty() {
        guard.staged_at = None;
        return Vec::new();
    }
    let expired = guard
        .staged_at
        .is_none_or(|t| now.saturating_duration_since(t) > KVM_STAGED_FLICK_TTL);
    guard.staged_at = None;
    let taken = std::mem::take(&mut guard.paths);
    if expired {
        Vec::new()
    } else {
        taken
    }
}

/// Stages validated local files (e.g. from `Notchie` File Shelf drag) to be flicked across the
/// KVM outer screen edge on the next active left-drag crossing within [`KVM_STAGED_FLICK_TTL`].
/// Returns the number of accepted files (`0..=MAX_KVM_FLICK_FILES`).
pub fn queue_kvm_flick_files(paths: Vec<PathBuf>) -> usize {
    queue_kvm_flick_files_at(paths, Instant::now())
}

/// Atomically drains and returns any unexpired staged KVM flick files.
pub fn take_kvm_flick_files() -> Vec<PathBuf> {
    take_kvm_flick_files_at(Instant::now())
}

/// Clears any staged KVM flick files immediately.
pub fn clear_kvm_flick_files() {
    if let Ok(mut guard) = staged_kvm_flick_mutex().lock() {
        guard.paths.clear();
        guard.staged_at = None;
    }
}

/// Returns `true` iff at least one unexpired file is currently staged in the KVM flick queue.
pub fn has_queued_kvm_flick_files() -> bool {
    let now = Instant::now();
    let Ok(guard) = staged_kvm_flick_mutex().lock() else {
        return false;
    };
    !guard.paths.is_empty()
        && guard
            .staged_at
            .is_some_and(|t| now.saturating_duration_since(t) <= KVM_STAGED_FLICK_TTL)
}

/// Captures files being dragged or copied for an active KVM Edge File Flick:
/// 1. Checks if `VK_LBUTTON` is currently physically held down during an active mouse drag across
///    the KVM edge (returns empty immediately when not dragging).
/// 2. Checks the staged flick queue ([`take_kvm_flick_files`], e.g. from `Notchie` File Shelf).
/// 3. Otherwise safely probes the Windows clipboard for `CF_HDROP` using a bounded non-blocking
///    read-only retry (never mutating the clipboard and honoring sensitive-clipboard exclusions).
pub fn capture_dragged_or_clipboard_files_for_flick() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        platform::capture_flick_files_for_edge_cross(platform::is_vk_lbutton_held_now()).0
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Configuration for [`EdgeKvmController`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KvmEdgeConfig {
    pub edge: KvmEdge,
    pub target_friend: FriendEntry,
}

/// Pro crossing-control tuning parameters for [`EdgeKvmController`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KvmTuningConfig {
    /// Dwell duration in milliseconds the cursor must remain pressed against the outer edge
    /// before crossing (`0` = instant crossing).
    pub edge_resistance_ms: u16,
    /// Cooldown in milliseconds after returning from the remote peer during which edge
    /// re-crossing is ignored to prevent accidental bounce-back (`0` = disabled).
    pub arrival_guard_ms: u16,
    /// Enables the `Ctrl+Alt+J` Jump-to-Peer hotkey (with `AltGr` exclusion) to immediately
    /// engage KVM remote control without touching the screen edge.
    pub jump_hotkey_enabled: bool,
}

impl Default for KvmTuningConfig {
    fn default() -> Self {
        Self {
            edge_resistance_ms: 80,
            arrival_guard_ms: 250,
            jump_hotkey_enabled: true,
        }
    }
}

/// Primary monitor bounds in virtual-screen pixels (`left..right`, `top..bottom`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenRect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn width(self) -> i32 {
        (self.right - self.left).max(1)
    }

    pub fn height(self) -> i32 {
        (self.bottom - self.top).max(1)
    }

    pub fn center(self) -> (i32, i32) {
        (
            self.left + self.width() / 2,
            self.top + self.height() / 2,
        )
    }

    pub fn contains_point(self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

/// Maps a local [`KvmEdge`] setting into the wire [`AetherKvmEdge`] enum.
pub const fn kvm_edge_to_aether(edge: KvmEdge) -> Option<AetherKvmEdge> {
    match edge {
        KvmEdge::Off => None,
        KvmEdge::Left => Some(AetherKvmEdge::Left),
        KvmEdge::Right => Some(AetherKvmEdge::Right),
        KvmEdge::Top => Some(AetherKvmEdge::Top),
        KvmEdge::Bottom => Some(AetherKvmEdge::Bottom),
    }
}

/// Multi-monitor-aware outer desktop edge check for `KvmV2`.
///
/// 1. Locates the monitor containing `(cursor_x, cursor_y)` (or the nearest valid monitor).
/// 2. Confirms the cursor is resting on `edge` of that monitor.
/// 3. Checks whether another local monitor is adjacent immediately across `edge` at the cursor's
///    orthogonal coordinate: **if an adjacent local monitor exists, returns `None`** so normal
///    cursor movement across internal monitor bezels never falsely triggers KVM.
/// 4. Otherwise returns `Some((display_index, norm_pos))`, where `norm_pos` (`0..=65535`) is the
///    normalized cursor position along the crossed outer edge of that monitor.
pub fn outer_desktop_edge_cross_allowed(
    monitors: &[ScreenRect],
    cursor_x: i32,
    cursor_y: i32,
    edge: KvmEdge,
) -> Option<(u8, u16)> {
    if edge == KvmEdge::Off || monitors.is_empty() {
        return None;
    }

    let mut matched_idx: Option<usize> = None;
    let mut best_dist_sq: i64 = i64::MAX;

    for (idx, &m) in monitors.iter().enumerate() {
        if m.right <= m.left || m.bottom <= m.top {
            continue;
        }
        if m.contains_point(cursor_x, cursor_y) {
            matched_idx = Some(idx);
            break;
        }
        let clamped_x = cursor_x.clamp(m.left, m.right - 1);
        let clamped_y = cursor_y.clamp(m.top, m.bottom - 1);
        let dx = i64::from(cursor_x) - i64::from(clamped_x);
        let dy = i64::from(cursor_y) - i64::from(clamped_y);
        let dist_sq = dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy));
        if dist_sq < best_dist_sq {
            best_dist_sq = dist_sq;
            matched_idx = Some(idx);
        }
    }

    let mon_idx = matched_idx?;
    let cur = monitors[mon_idx];

    if !KvmEdgeState::is_at_edge(edge, cursor_x, cursor_y, cur) {
        return None;
    }

    let cx = cursor_x.clamp(cur.left, cur.right - 1);
    let cy = cursor_y.clamp(cur.top, cur.bottom - 1);

    let has_adjacent_monitor = monitors.iter().enumerate().any(|(idx, &other)| {
        if idx == mon_idx || other.right <= other.left || other.bottom <= other.top {
            return false;
        }
        match edge {
            KvmEdge::Right => {
                other.right > cur.right
                    && other.left <= cur.right.saturating_add(1)
                    && other.left >= cur.left
                    && cy >= other.top
                    && cy < other.bottom
            }
            KvmEdge::Left => {
                other.left < cur.left
                    && other.right >= cur.left.saturating_sub(1)
                    && other.right <= cur.right
                    && cy >= other.top
                    && cy < other.bottom
            }
            KvmEdge::Bottom => {
                other.bottom > cur.bottom
                    && other.top <= cur.bottom.saturating_add(1)
                    && other.top >= cur.top
                    && cx >= other.left
                    && cx < other.right
            }
            KvmEdge::Top => {
                other.top < cur.top
                    && other.bottom >= cur.top.saturating_sub(1)
                    && other.bottom <= cur.bottom
                    && cx >= other.left
                    && cx < other.right
            }
            KvmEdge::Off => false,
        }
    });

    if has_adjacent_monitor {
        return None;
    }

    let norm_pos = match edge {
        KvmEdge::Left | KvmEdge::Right => {
            let h_span = (cur.height() - 1).max(1) as f64;
            let frac = (((cy - cur.top) as f64) / h_span).clamp(0.0, 1.0);
            (frac * 65_535.0).round().clamp(0.0, 65_535.0) as u16
        }
        KvmEdge::Top | KvmEdge::Bottom => {
            let w_span = (cur.width() - 1).max(1) as f64;
            let frac = (((cx - cur.left) as f64) / w_span).clamp(0.0, 1.0);
            (frac * 65_535.0).round().clamp(0.0, 65_535.0) as u16
        }
        KvmEdge::Off => return None,
    };

    let display_index = u8::try_from(mon_idx)
        .unwrap_or(MAX_AETHER_KVM_MONITORS - 1)
        .min(MAX_AETHER_KVM_MONITORS - 1);
    Some((display_index, norm_pos))
}

/// Resolves the monitor `(display_index, rect)` owning the configured outer desktop `edge`
/// across a multi-monitor topology (so manual engage via `Ctrl+Alt+J` / `Ctrl+Alt+S` always
/// restores the cursor on exit to the true outer desktop edge rather than an internal bezel).
pub fn outer_edge_owner_monitor(
    monitors: &[ScreenRect],
    primary_rect: ScreenRect,
    edge: KvmEdge,
) -> (u8, ScreenRect) {
    if edge == KvmEdge::Off || monitors.is_empty() {
        return (0, primary_rect);
    }

    let mut best: Option<(usize, ScreenRect)> = None;
    for (idx, &m) in monitors.iter().enumerate() {
        if m.right <= m.left || m.bottom <= m.top {
            continue;
        }
        let better = match best {
            None => true,
            Some((_, cur)) => match edge {
                KvmEdge::Right => m.right > cur.right,
                KvmEdge::Left => m.left < cur.left,
                KvmEdge::Top => m.top < cur.top,
                KvmEdge::Bottom => m.bottom > cur.bottom,
                KvmEdge::Off => false,
            },
        };
        if better {
            best = Some((idx, m));
        }
    }

    match best {
        Some((idx, rect)) => {
            let display_index = u8::try_from(idx)
                .unwrap_or(MAX_AETHER_KVM_MONITORS - 1)
                .min(MAX_AETHER_KVM_MONITORS - 1);
            (display_index, rect)
        }
        None => (0, primary_rect),
    }
}

/// Routing decision for a physical keyboard transition (`WM_KEYDOWN`/`WM_SYSKEYDOWN` or
/// `WM_KEYUP`/`WM_SYSKEYUP`) after global hotkey and triple-Esc handling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KvmKeyDecision {
    /// Pass event through to local Windows (`CallNextHookEx`).
    PassLocal,
    /// Swallow event locally without forwarding to remote (e.g. Windows auto-repeat of a key
    /// still physically held from before engaging KVM).
    SwallowIgnore,
    /// Swallow event locally and forward `InputEvent::Key` to the remote PC.
    ForwardRemote,
}

/// Outcome of processing a single mouse move in [`KvmEdgeState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeMoveOutcome {
    /// Cursor remains on the local PC (do not swallow event).
    StayLocal,
    /// Cursor crossed the configured edge after anti-bounce dwell: engage remote KVM!
    Engaged {
        /// Initial normalized remote cursor position (`0..=65535`).
        x_norm: u16,
        y_norm: u16,
        /// Center anchor pixel where the local physical cursor should be parked.
        anchor_x: i32,
        anchor_y: i32,
    },
    /// Already engaged: forward normalized absolute coordinates to the remote PC and swallow locally.
    RemoteMove { x_norm: u16, y_norm: u16 },
    /// Already engaged, no-op movement (e.g. anchor settle / zero delta): swallow locally.
    SwallowNoop,
    /// Remote cursor crossed back past its entry edge: disengage and restore local cursor!
    Disengaged {
        /// Local pixel position just inside the crossed edge.
        restore_x: i32,
        restore_y: i32,
    },
}

/// Reason KVM disengaged back to the local PC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisengageReason {
    ReturnEdge,
    HotkeyToggle,
    EmergencyTripleEsc,
    ConnectionLost,
    Stopped,
}

/// Pure, platform-independent state machine for Software KVM edge-crossing, normalized virtual
/// coordinates, anti-bounce dwell, held-input tracking, and emergency escape.
#[derive(Debug)]
pub struct KvmEdgeState {
    edge: KvmEdge,
    tuning: KvmTuningConfig,
    engaged: bool,
    engaged_at: Option<Instant>,
    edge_dwell_since: Option<Instant>,
    edge_dwell_display: Option<u8>,
    reengage_cooldown_until: Option<Instant>,
    vx: f64,
    vy: f64,
    anchor_x: i32,
    anchor_y: i32,
    active_display_index: u8,
    active_entry_rect: Option<ScreenRect>,
    last_edge_norm_pos: u16,
    esc_down: bool,
    esc_press_times: VecDeque<Instant>,
    locally_held_keys: HashSet<(u16, bool)>,
    pressed_keys: HashSet<(u16, bool)>,
    pressed_buttons: Vec<MouseButton>,
}

impl KvmEdgeState {
    pub fn new(edge: KvmEdge) -> Self {
        Self::new_with_tuning(edge, KvmTuningConfig::default())
    }

    pub fn new_with_tuning(edge: KvmEdge, tuning: KvmTuningConfig) -> Self {
        Self {
            edge,
            tuning,
            engaged: false,
            engaged_at: None,
            edge_dwell_since: None,
            edge_dwell_display: None,
            reengage_cooldown_until: None,
            vx: 32_768.0,
            vy: 32_768.0,
            anchor_x: 0,
            anchor_y: 0,
            active_display_index: 0,
            active_entry_rect: None,
            last_edge_norm_pos: 32_768,
            esc_down: false,
            esc_press_times: VecDeque::with_capacity(EMERGENCY_ESC_PRESSES + 1),
            locally_held_keys: HashSet::new(),
            pressed_keys: HashSet::new(),
            pressed_buttons: Vec::new(),
        }
    }

    pub fn tuning(&self) -> KvmTuningConfig {
        self.tuning
    }

    pub fn edge_resistance(&self) -> Duration {
        Duration::from_millis(u64::from(self.tuning.edge_resistance_ms))
    }

    pub fn arrival_guard(&self) -> Duration {
        Duration::from_millis(u64::from(self.tuning.arrival_guard_ms))
    }

    fn arm_arrival_guard(&mut self, now: Instant) {
        let guard = self.arrival_guard();
        self.reengage_cooldown_until = if guard.is_zero() {
            None
        } else {
            Some(now + guard)
        };
    }

    pub fn edge(&self) -> KvmEdge {
        self.edge
    }

    pub fn is_engaged(&self) -> bool {
        self.engaged
    }

    pub fn active_display_index(&self) -> u8 {
        self.active_display_index
    }

    pub fn last_edge_norm_pos(&self) -> u16 {
        self.last_edge_norm_pos
    }

    pub fn active_entry_rect(&self) -> Option<ScreenRect> {
        self.active_entry_rect
    }

    pub fn virtual_norm(&self) -> (u16, u16) {
        (
            self.vx.round().clamp(0.0, 65_535.0) as u16,
            self.vy.round().clamp(0.0, 65_535.0) as u16,
        )
    }

    pub fn is_at_edge(edge: KvmEdge, x: i32, y: i32, rect: ScreenRect) -> bool {
        match edge {
            KvmEdge::Off => false,
            KvmEdge::Left => x <= rect.left,
            KvmEdge::Right => x >= rect.right - 1,
            KvmEdge::Top => y <= rect.top,
            KvmEdge::Bottom => y >= rect.bottom - 1,
        }
    }

    fn entry_virtual_coords(edge: KvmEdge, x: i32, y: i32, rect: ScreenRect) -> (f64, f64) {
        let w_span = (rect.width() - 1).max(1) as f64;
        let h_span = (rect.height() - 1).max(1) as f64;
        let frac_x = (((x - rect.left) as f64) / w_span).clamp(0.0, 1.0) * 65_535.0;
        let frac_y = (((y - rect.top) as f64) / h_span).clamp(0.0, 1.0) * 65_535.0;
        match edge {
            KvmEdge::Right => (REMOTE_ENTRY_INSET_NORM, frac_y),
            KvmEdge::Left => (65_535.0 - REMOTE_ENTRY_INSET_NORM, frac_y),
            KvmEdge::Bottom => (frac_x, REMOTE_ENTRY_INSET_NORM),
            KvmEdge::Top => (frac_x, 65_535.0 - REMOTE_ENTRY_INSET_NORM),
            KvmEdge::Off => (32_768.0, 32_768.0),
        }
    }

    fn local_restore_point(&self, rect: ScreenRect) -> (i32, i32) {
        let w_span = (rect.width() - 1).max(1) as f64;
        let h_span = (rect.height() - 1).max(1) as f64;
        let mapped_x = rect.left + ((self.vx.clamp(0.0, 65_535.0) / 65_535.0) * w_span).round() as i32;
        let mapped_y = rect.top + ((self.vy.clamp(0.0, 65_535.0) / 65_535.0) * h_span).round() as i32;
        let max_x = rect.right - 1;
        let max_y = rect.bottom - 1;
        let inset_x = LOCAL_REENTRY_INSET_PX.min((rect.width() / 2).max(1));
        let inset_y = LOCAL_REENTRY_INSET_PX.min((rect.height() / 2).max(1));

        match self.edge {
            KvmEdge::Right => ((max_x - inset_x).max(rect.left), mapped_y.clamp(rect.top, max_y)),
            KvmEdge::Left => ((rect.left + inset_x).min(max_x), mapped_y.clamp(rect.top, max_y)),
            KvmEdge::Bottom => (mapped_x.clamp(rect.left, max_x), (max_y - inset_y).max(rect.top)),
            KvmEdge::Top => (mapped_x.clamp(rect.left, max_x), (rect.top + inset_y).min(max_y)),
            KvmEdge::Off => rect.center(),
        }
    }

    /// Processes a raw `WM_MOUSEMOVE` pointer position `(x, y)` using `outer_rect` (virtual
    /// multi-monitor bounds) for edge detection & cursor restoration and `primary_rect` for the
    /// centered anchor & delta scaling.
    ///
    /// Calls `park_cursor(anchor_x, anchor_y)` **BEFORE** transitioning to `engaged = true`:
    /// if parking fails (e.g. UIPI elevated window or secure desktop), KVM does NOT engage and
    /// does NOT swallow local input.
    pub fn on_mouse_move_multi<F>(
        &mut self,
        x: i32,
        y: i32,
        outer_rect: ScreenRect,
        primary_rect: ScreenRect,
        now: Instant,
        park_cursor: F,
    ) -> EdgeMoveOutcome
    where
        F: FnOnce(i32, i32) -> bool,
    {
        if self.edge == KvmEdge::Off {
            return EdgeMoveOutcome::StayLocal;
        }

        if !self.engaged {
            if self
                .reengage_cooldown_until
                .is_some_and(|until| now < until)
            {
                self.edge_dwell_since = None;
                self.edge_dwell_display = None;
                return EdgeMoveOutcome::StayLocal;
            }
            if Self::is_at_edge(self.edge, x, y, outer_rect) {
                let resistance = self.edge_resistance();
                let ready = if resistance.is_zero() {
                    true
                } else {
                    match self.edge_dwell_since {
                        None => {
                            self.edge_dwell_since = Some(now);
                            false
                        }
                        Some(since) => now.saturating_duration_since(since) >= resistance,
                    }
                };
                if !ready {
                    return EdgeMoveOutcome::StayLocal;
                }
                let (ax, ay) = primary_rect.center();
                if !park_cursor(ax, ay) {
                    self.edge_dwell_since = None;
                    self.reengage_cooldown_until = Some(now + REENGAGE_COOLDOWN);
                    return EdgeMoveOutcome::StayLocal;
                }
                let (vx, vy) = Self::entry_virtual_coords(self.edge, x, y, outer_rect);
                self.engaged = true;
                self.engaged_at = Some(now);
                self.edge_dwell_since = None;
                self.vx = vx;
                self.vy = vy;
                self.anchor_x = ax;
                self.anchor_y = ay;
                self.esc_press_times.clear();
                let (x_norm, y_norm) = self.virtual_norm();
                return EdgeMoveOutcome::Engaged {
                    x_norm,
                    y_norm,
                    anchor_x: ax,
                    anchor_y: ay,
                };
            } else {
                self.edge_dwell_since = None;
                self.edge_dwell_display = None;
                return EdgeMoveOutcome::StayLocal;
            }
        }

        // Engaged: compute unclamped delta relative to the centered anchor point.
        let dx = x - self.anchor_x;
        let dy = y - self.anchor_y;
        if dx == 0 && dy == 0 {
            return EdgeMoveOutcome::SwallowNoop;
        }
        // Absorb any stale pre-anchor move delivered right after `SetCursorPos(anchor)` on crossing.
        if self
            .engaged_at
            .is_some_and(|t| now.saturating_duration_since(t) < ANCHOR_SETTLE_WINDOW)
            && (dx.abs() > ANCHOR_SETTLE_MAX_DELTA_PX || dy.abs() > ANCHOR_SETTLE_MAX_DELTA_PX)
        {
            return EdgeMoveOutcome::SwallowNoop;
        }

        let step_x = (dx as f64) * (65_535.0 / (primary_rect.width() as f64));
        let step_y = (dy as f64) * (65_535.0 / (primary_rect.height() as f64));
        let next_vx = self.vx + step_x;
        let next_vy = self.vy + step_y;

        let crossed_back = match self.edge {
            KvmEdge::Right => next_vx <= 0.0,
            KvmEdge::Left => next_vx >= 65_535.0,
            KvmEdge::Bottom => next_vy <= 0.0,
            KvmEdge::Top => next_vy >= 65_535.0,
            KvmEdge::Off => true,
        };

        if crossed_back {
            self.vx = next_vx.clamp(0.0, 65_535.0);
            self.vy = next_vy.clamp(0.0, 65_535.0);
            let (restore_x, restore_y) = self.local_restore_point(outer_rect);
            self.engaged = false;
            self.engaged_at = None;
            self.active_entry_rect = None;
            self.edge_dwell_since = None;
            self.edge_dwell_display = None;
            self.arm_arrival_guard(now);
            self.esc_press_times.clear();
            return EdgeMoveOutcome::Disengaged {
                restore_x,
                restore_y,
            };
        }

        self.vx = next_vx.clamp(0.0, 65_535.0);
        self.vy = next_vy.clamp(0.0, 65_535.0);
        let (x_norm, y_norm) = self.virtual_norm();
        EdgeMoveOutcome::RemoteMove { x_norm, y_norm }
    }

    /// Multi-monitor-aware mouse move handler using [`outer_desktop_edge_cross_allowed`] so
    /// internal bezels between adjacent local monitors never trigger KVM, while true outer edges
    /// engage cleanly with exact per-monitor `display_index` and `norm_pos` (`0..=65535`).
    pub fn on_mouse_move_monitors<F>(
        &mut self,
        x: i32,
        y: i32,
        monitors: &[ScreenRect],
        primary_rect: ScreenRect,
        now: Instant,
        park_cursor: F,
    ) -> EdgeMoveOutcome
    where
        F: FnOnce(i32, i32) -> bool,
    {
        if self.edge == KvmEdge::Off {
            return EdgeMoveOutcome::StayLocal;
        }
        if monitors.is_empty() {
            return self.on_mouse_move_multi(x, y, primary_rect, primary_rect, now, park_cursor);
        }

        if !self.engaged {
            if self
                .reengage_cooldown_until
                .is_some_and(|until| now < until)
            {
                self.edge_dwell_since = None;
                self.edge_dwell_display = None;
                return EdgeMoveOutcome::StayLocal;
            }
            if let Some((display_index, norm_pos)) =
                outer_desktop_edge_cross_allowed(monitors, x, y, self.edge)
            {
                let resistance = self.edge_resistance();
                let ready = if resistance.is_zero() {
                    true
                } else if self.edge_dwell_display != Some(display_index) {
                    self.edge_dwell_since = Some(now);
                    self.edge_dwell_display = Some(display_index);
                    false
                } else {
                    match self.edge_dwell_since {
                        None => {
                            self.edge_dwell_since = Some(now);
                            self.edge_dwell_display = Some(display_index);
                            false
                        }
                        Some(since) => now.saturating_duration_since(since) >= resistance,
                    }
                };
                if !ready {
                    return EdgeMoveOutcome::StayLocal;
                }
                let (ax, ay) = primary_rect.center();
                if !park_cursor(ax, ay) {
                    self.edge_dwell_since = None;
                    self.edge_dwell_display = None;
                    self.reengage_cooldown_until = Some(now + REENGAGE_COOLDOWN);
                    return EdgeMoveOutcome::StayLocal;
                }
                let (vx, vy) = match self.edge {
                    KvmEdge::Right => (REMOTE_ENTRY_INSET_NORM, f64::from(norm_pos)),
                    KvmEdge::Left => {
                        (65_535.0 - REMOTE_ENTRY_INSET_NORM, f64::from(norm_pos))
                    }
                    KvmEdge::Bottom => (f64::from(norm_pos), REMOTE_ENTRY_INSET_NORM),
                    KvmEdge::Top => {
                        (f64::from(norm_pos), 65_535.0 - REMOTE_ENTRY_INSET_NORM)
                    }
                    KvmEdge::Off => (32_768.0, 32_768.0),
                };
                self.engaged = true;
                self.engaged_at = Some(now);
                self.edge_dwell_since = None;
                self.edge_dwell_display = None;
                self.vx = vx;
                self.vy = vy;
                self.anchor_x = ax;
                self.anchor_y = ay;
                self.active_display_index = display_index;
                self.active_entry_rect = monitors.get(usize::from(display_index)).copied();
                self.last_edge_norm_pos = norm_pos;
                self.esc_press_times.clear();
                let (x_norm, y_norm) = self.virtual_norm();
                return EdgeMoveOutcome::Engaged {
                    x_norm,
                    y_norm,
                    anchor_x: ax,
                    anchor_y: ay,
                };
            } else {
                self.edge_dwell_since = None;
                self.edge_dwell_display = None;
                return EdgeMoveOutcome::StayLocal;
            }
        }

        let restore_rect = self.active_entry_rect.unwrap_or(primary_rect);
        let outcome =
            self.on_mouse_move_multi(x, y, restore_rect, primary_rect, now, park_cursor);
        let (x_norm, y_norm) = self.virtual_norm();
        self.last_edge_norm_pos = match self.edge {
            KvmEdge::Left | KvmEdge::Right => y_norm,
            KvmEdge::Top | KvmEdge::Bottom => x_norm,
            KvmEdge::Off => 32_768,
        };
        outcome
    }

    /// Processes a raw `WM_MOUSEMOVE` pointer position `(x, y)` on a single monitor rect.
    pub fn on_mouse_move(
        &mut self,
        x: i32,
        y: i32,
        rect: ScreenRect,
        now: Instant,
    ) -> EdgeMoveOutcome {
        self.on_mouse_move_multi(x, y, rect, rect, now, |_, _| true)
    }

    /// Manually engages KVM (e.g. via `Ctrl+Alt+S` toggle) centered on the remote monitor,
    /// calling `park_cursor(anchor_x, anchor_y)` **BEFORE** confirming `engaged = true`.
    ///
    /// Uses `monitors` to resolve the monitor owning the configured outer desktop edge so exiting
    /// KVM always restores the local cursor to that outer edge (never an internal primary bezel).
    pub fn try_engage_manual<F>(
        &mut self,
        monitors: &[ScreenRect],
        primary_rect: ScreenRect,
        now: Instant,
        park_cursor: F,
    ) -> Option<(u16, u16, i32, i32)>
    where
        F: FnOnce(i32, i32) -> bool,
    {
        let (ax, ay) = primary_rect.center();
        if !park_cursor(ax, ay) {
            return None;
        }
        let (owner_display_index, owner_rect) =
            outer_edge_owner_monitor(monitors, primary_rect, self.edge);
        self.engaged = true;
        self.engaged_at = Some(now);
        self.edge_dwell_since = None;
        self.edge_dwell_display = None;
        self.vx = 32_768.0;
        self.vy = 32_768.0;
        self.anchor_x = ax;
        self.anchor_y = ay;
        self.active_display_index = owner_display_index;
        self.active_entry_rect = Some(owner_rect);
        self.last_edge_norm_pos = 32_768;
        self.esc_press_times.clear();
        let (x_norm, y_norm) = self.virtual_norm();
        Some((x_norm, y_norm, ax, ay))
    }

    /// Manually engages KVM (infallible helper for unit tests).
    pub fn engage_manual(&mut self, rect: ScreenRect, now: Instant) -> (u16, u16, i32, i32) {
        self.try_engage_manual(&[rect], rect, now, |_, _| true)
            .unwrap_or_else(|| {
                let (ax, ay) = rect.center();
                (32_768, 32_768, ax, ay)
            })
    }

    /// Immediately engages remote KVM via the Jump-to-Peer hotkey (`Ctrl+Alt+J`) without
    /// touching a screen edge (and bypassing arrival guard), when `jump_hotkey_enabled` is true.
    pub fn try_jump_hotkey_engage<F>(
        &mut self,
        modifiers: &KvmModifierState,
        vk: u16,
        monitors: &[ScreenRect],
        primary_rect: ScreenRect,
        now: Instant,
        park_cursor: F,
    ) -> Option<(u16, u16, i32, i32)>
    where
        F: FnOnce(i32, i32) -> bool,
    {
        if self.engaged || self.edge == KvmEdge::Off {
            return None;
        }
        if !modifiers.is_jump_to_peer_hotkey(vk, self.tuning.jump_hotkey_enabled) {
            return None;
        }
        self.try_engage_manual(monitors, primary_rect, now, park_cursor)
    }

    /// Forces immediate disengagement (hotkey toggle, triple-Esc, disconnect, or stop),
    /// returning `(restore_x, restore_y)` and all synthetic release events for held inputs.
    pub fn force_disengage(
        &mut self,
        rect: ScreenRect,
        now: Instant,
    ) -> ((i32, i32), Vec<InputEvent>) {
        let restore = if self.engaged {
            let restore_rect = self.active_entry_rect.unwrap_or(rect);
            self.local_restore_point(restore_rect)
        } else {
            rect.center()
        };
        self.engaged = false;
        self.engaged_at = None;
        self.active_entry_rect = None;
        self.edge_dwell_since = None;
        self.edge_dwell_display = None;
        self.arm_arrival_guard(now);
        self.esc_press_times.clear();
        let releases = self.drain_release_events();
        (restore, releases)
    }

    /// Tracks `Esc` key transitions; returns `true` when 3 distinct presses occur within 1 second.
    pub fn record_esc_key(&mut self, pressed: bool, now: Instant) -> bool {
        if !pressed {
            self.esc_down = false;
            return false;
        }
        if self.esc_down {
            // Ignore keyboard auto-repeat while Esc is held down.
            return false;
        }
        self.esc_down = true;
        while self
            .esc_press_times
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) > EMERGENCY_ESC_WINDOW)
        {
            self.esc_press_times.pop_front();
        }
        self.esc_press_times.push_back(now);
        if self.esc_press_times.len() >= EMERGENCY_ESC_PRESSES {
            self.esc_press_times.clear();
            true
        } else {
            false
        }
    }

    pub fn is_locally_held_key(&self, scan_code: u16, extended: bool) -> bool {
        self.locally_held_keys.contains(&(scan_code, extended))
    }

    /// Seeds `locally_held_keys` with Ctrl/Alt modifiers already physically held at hook startup
    /// so an immediate engage before those keys are lifted cannot leak auto-repeats into
    /// `pressed_keys` or swallow their physical `KEYUP`.
    pub fn seed_locally_held_modifiers(&mut self, modifiers: &KvmModifierState) {
        if modifiers.lctrl_down {
            self.locally_held_keys.insert((0x1D, false));
        }
        if modifiers.rctrl_down {
            self.locally_held_keys.insert((0x1D, true));
        }
        if modifiers.lalt_down {
            self.locally_held_keys.insert((0x38, false));
        }
        if modifiers.ralt_down {
            self.locally_held_keys.insert((0x38, true));
        }
    }

    /// Routes a physical keyboard transition while keeping `locally_held_keys` and `pressed_keys`
    /// strictly separated:
    /// - When `!engaged`: tracks physical local presses/releases in `locally_held_keys` and passes
    ///   events through to local Windows (`PassLocal`).
    /// - When `engaged`: if a key is still in `locally_held_keys` (e.g. `Ctrl`/`Alt` held across
    ///   `Ctrl+Alt+J` / `Ctrl+Alt+S` or a key held across an edge crossing), Windows auto-repeat
    ///   `KEYDOWN` is ignored (`SwallowIgnore`, NEVER added to `pressed_keys`), and the physical
    ///   `KEYUP` removes it from `locally_held_keys` and returns `PassLocal` (`CallNextHookEx`) so
    ///   local Windows always receives the release cleanly.
    pub fn process_key_event(
        &mut self,
        scan_code: u16,
        extended: bool,
        pressed: bool,
    ) -> KvmKeyDecision {
        if !self.engaged {
            if scan_code != 0 {
                if pressed {
                    self.locally_held_keys.insert((scan_code, extended));
                } else {
                    self.locally_held_keys.remove(&(scan_code, extended));
                }
            }
            return KvmKeyDecision::PassLocal;
        }

        if scan_code == 0 {
            return KvmKeyDecision::SwallowIgnore;
        }

        if self.locally_held_keys.contains(&(scan_code, extended)) {
            if pressed {
                return KvmKeyDecision::SwallowIgnore;
            }
            self.locally_held_keys.remove(&(scan_code, extended));
            return KvmKeyDecision::PassLocal;
        }

        // Safety net for a key pressed locally before the hook started: never swallow an orphan
        // key-up that was never pressed remotely.
        if !pressed && !self.is_remote_key_pressed(scan_code, extended) {
            return KvmKeyDecision::PassLocal;
        }

        self.track_remote_key(scan_code, extended, pressed);
        KvmKeyDecision::ForwardRemote
    }

    pub fn is_remote_key_pressed(&self, scan_code: u16, extended: bool) -> bool {
        self.pressed_keys.contains(&(scan_code, extended))
    }

    pub fn track_remote_key(&mut self, scan_code: u16, extended: bool, pressed: bool) {
        if pressed {
            self.pressed_keys.insert((scan_code, extended));
        } else {
            self.pressed_keys.remove(&(scan_code, extended));
        }
    }

    pub fn is_remote_button_pressed(&self, button: MouseButton) -> bool {
        self.pressed_buttons.contains(&button)
    }

    pub fn track_remote_button(&mut self, button: MouseButton, pressed: bool) {
        if pressed {
            if !self.pressed_buttons.contains(&button) {
                self.pressed_buttons.push(button);
            }
        } else {
            self.pressed_buttons.retain(|b| *b != button);
        }
    }

    /// Drains all currently held remote keys and mouse buttons into synthetic key-up / button-up
    /// events so no modifier or mouse button can ever get stuck on the remote PC.
    pub fn drain_release_events(&mut self) -> Vec<InputEvent> {
        let mut out = Vec::with_capacity(self.pressed_keys.len() + self.pressed_buttons.len());
        for button in self.pressed_buttons.drain(..) {
            out.push(InputEvent::MouseButton {
                button,
                pressed: false,
            });
        }
        for (scan_code, extended) in self.pressed_keys.drain() {
            out.push(InputEvent::Key {
                scan_code,
                extended,
                pressed: false,
            });
        }
        out
    }
}

/// Tracks physical Left/Right Ctrl and Alt states directly from `WH_KEYBOARD_LL` events
/// BEFORE any event is swallowed, so `Ctrl+Alt+S` works reliably even while KVM is engaged
/// (when `GetAsyncKeyState()` stops reflecting swallowed modifiers) and excludes `AltGr`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct KvmModifierState {
    pub lctrl_down: bool,
    pub rctrl_down: bool,
    pub lalt_down: bool,
    pub ralt_down: bool,
}

impl KvmModifierState {
    pub const VK_CONTROL: u16 = 0x11;
    pub const VK_MENU: u16 = 0x12;
    pub const VK_LCONTROL: u16 = 0xA2;
    pub const VK_RCONTROL: u16 = 0xA3;
    pub const VK_LMENU: u16 = 0xA4;
    pub const VK_RMENU: u16 = 0xA5;
    pub const VK_J: u16 = b'J' as u16;

    pub fn on_key(&mut self, vk: u16, extended: bool, pressed: bool) {
        match vk {
            Self::VK_LCONTROL => self.lctrl_down = pressed,
            Self::VK_RCONTROL => self.rctrl_down = pressed,
            Self::VK_LMENU => self.lalt_down = pressed,
            Self::VK_RMENU => self.ralt_down = pressed,
            Self::VK_CONTROL => {
                if extended {
                    self.rctrl_down = pressed;
                } else {
                    self.lctrl_down = pressed;
                }
            }
            Self::VK_MENU => {
                if extended {
                    self.ralt_down = pressed;
                } else {
                    self.lalt_down = pressed;
                }
            }
            _ => {}
        }
    }

    /// Returns `true` when `Ctrl+Alt` is held for the `Ctrl+Alt+S` / `Ctrl+Alt+J` shortcuts,
    /// explicitly ignoring European/Italian `AltGr` (which emits synthetic `VK_LCONTROL` +
    /// extended `VK_RMENU`).
    pub fn is_ctrl_alt_hotkey_held(&self) -> bool {
        (self.lctrl_down && self.lalt_down && !self.ralt_down)
            || (self.rctrl_down && (self.lalt_down || self.ralt_down))
    }

    /// Returns `true` when the `Ctrl+Alt+J` Jump-to-Peer hotkey matches (with `AltGr` excluded).
    pub fn is_jump_to_peer_hotkey(&self, vk: u16, jump_hotkey_enabled: bool) -> bool {
        jump_hotkey_enabled && vk == Self::VK_J && self.is_ctrl_alt_hotkey_held()
    }
}

/// Packs normalized cursor coordinates `(x_norm, y_norm)` into a single atomic `u32` slot.
#[inline]
pub const fn pack_mouse_abs(x_norm: u16, y_norm: u16) -> u32 {
    ((x_norm as u32) << 16) | (y_norm as u32)
}

/// Unpacks normalized cursor coordinates `(x_norm, y_norm)` from a coalesced `u32` slot.
#[inline]
pub const fn unpack_mouse_abs(packed: u32) -> (u16, u16) {
    ((packed >> 16) as u16, (packed & 0xFFFF) as u16)
}

/// Formats a UTF-8 safe KVM client name (`<= 60` bytes, never panics on non-ASCII hostnames).
pub fn format_kvm_client_name(host: &str) -> String {
    let trimmed = host.trim();
    let effective = if trimmed.is_empty() {
        "Windows-PC"
    } else {
        trimmed
    };
    let mut label = format!("{effective} (KVM)");
    while label.len() > 60 {
        label.pop();
    }
    label
}

/// Orders friend endpoints for Software KVM: LAN first, then Tailscale, then Public.
pub fn ordered_kvm_candidate_addrs(friend: &FriendEntry) -> Vec<(String, String)> {
    let mut candidates = ordered_connect_candidates(friend);
    candidates.sort_by_key(|(label, _)| match label.as_str() {
        "LAN" => 0u8,
        "Tailscale" => 1u8,
        _ => 2u8,
    });
    candidates
}

/// Callback invoked whenever KVM status changes (connected, engaged, disengaged, or error).
pub type KvmStatusCallback = Arc<dyn Fn(String, bool) + Send + Sync>;

#[cfg(windows)]
mod platform {
    use std::cell::RefCell;
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{mpsc as std_mpsc, Arc};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use tokio::sync::{mpsc as tokio_mpsc, Notify};
    use velox_core::abr::QualityProfile;
    use velox_core::audio::clipboard_hash;
    use velox_core::file_sync::{
        generate_transfer_id, scan_paths_for_transfer_with_filter, send_push_stream,
        send_push_stream_legacy, FileSyncError,
    };
    use velox_core::protocol::{
        AetherKvmAction, AetherKvmControl, ClipboardPayload, CodecId, ControlMessage, InputEvent,
        MouseButton, PlatformKind, AETHER_CONTROL_SCHEMA_VERSION, MAX_AETHER_KVM_MONITORS,
        MAX_CLIPBOARD_BYTES,
    };
    use velox_core::settings::KvmEdge;
    use velox_core::transport::{ClientEvent, QuicClientSession};
    use velox_core::PROTOCOL_VERSION;
    use windows::Win32::Foundation::{BOOL, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
    };
    use windows::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    };
    use windows::Win32::System::Ole::CF_HDROP;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON, VK_LCONTROL, VK_LMENU, VK_RCONTROL, VK_RMENU,
    };
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, GetSystemMetrics, PeekMessageW,
        PostQuitMessage, PostThreadMessageW, SetCursorPos, SetWindowsHookExW, TranslateMessage,
        UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED,
        MONITORINFOF_PRIMARY, MSLLHOOKSTRUCT, MSG, PM_NOREMOVE, SM_CXSCREEN, SM_CXVIRTUALSCREEN,
        SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WH_KEYBOARD_LL,
        WH_MOUSE_LL, WM_APP, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN,
        WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN,
        WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_USER, WM_XBUTTONDOWN, WM_XBUTTONUP, XBUTTON1,
        XBUTTON2,
    };

    use super::{
        format_kvm_client_name, kvm_edge_to_aether, ordered_kvm_candidate_addrs, pack_mouse_abs,
        unpack_mouse_abs, DisengageReason, EdgeMoveOutcome, KvmEdgeConfig, KvmEdgeState,
        KvmKeyDecision, KvmModifierState, KvmStatusCallback, KvmTuningConfig, ScreenRect,
    };

    const LLMHF_INJECTED: u32 = 0x0000_0001;
    const WM_KVM_FORCE_DISENGAGE: u32 = WM_APP + 10;
    const KVM_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
    const POST_THREAD_MSG_RETRIES: usize = 10;
    const POST_THREAD_MSG_RETRY_DELAY: Duration = Duration::from_millis(10);
    const MONITOR_TOPOLOGY_REFRESH_INTERVAL: Duration = Duration::from_secs(1);

    /// Discrete KVM commands sent on an unbounded channel so `Disengage { release_events }`,
    /// `Key`, `MouseButton`, and `MouseScroll` can NEVER be dropped by 1000Hz–8000Hz mouse moves.
    enum KvmNetCmd {
        EngageAndSyncClipboard {
            initial_move: InputEvent,
            display_index: u8,
            norm_pos: u16,
            local_monitor_count: u8,
            manual: bool,
            drag_lbutton_held: bool,
        },
        Input(InputEvent),
        Disengage {
            release_events: Vec<InputEvent>,
            reason: DisengageReason,
            display_index: u8,
            norm_pos: u16,
            local_monitor_count: u8,
        },
    }

    pub(super) fn is_vk_lbutton_held_now() -> bool {
        // SAFETY: `GetAsyncKeyState` is a lock-free user32 key-state query safe in any context.
        (unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) } as u16 & 0x8000) != 0
    }

    /// Read-only bounded non-blocking `CF_HDROP` clipboard probe (at most 3 tries × 4ms = 8ms,
    /// NEVER mutates clipboard contents, and honors password-manager/sensitive exclusions).
    fn probe_clipboard_hdrop_files_nonblocking() -> Vec< std::path::PathBuf > {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;

        let fmt = u32::from(CF_HDROP.0);
        if unsafe { IsClipboardFormatAvailable(fmt) }.is_err() {
            return Vec::new();
        }
        if crate::clipboard::is_local_clipboard_sensitive_now() {
            return Vec::new();
        }

        struct ClipboardReadGuard;
        impl Drop for ClipboardReadGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = CloseClipboard();
                }
            }
        }

        let mut opened = false;
        for attempt in 0..3 {
            if unsafe { OpenClipboard(HWND::default()) }.is_ok() {
                opened = true;
                break;
            }
            if attempt < 2 {
                std::thread::sleep(Duration::from_millis(4));
            }
        }
        if !opened {
            return Vec::new();
        }
        let _guard = ClipboardReadGuard;

        let Ok(handle) = (unsafe { GetClipboardData(fmt) }) else {
            return Vec::new();
        };
        let hdrop = HDROP(handle.0);
        let count = unsafe { DragQueryFileW(hdrop, 0xFFFF_FFFF, None) };
        if count == 0 {
            return Vec::new();
        }
        let capped = (count as usize).min(super::MAX_KVM_FLICK_FILES);
        let mut raw_paths = Vec::with_capacity(capped);
        for idx in 0..capped {
            let char_len = unsafe { DragQueryFileW(hdrop, idx as u32, None) } as usize;
            if char_len == 0 || char_len > 32_768 {
                continue;
            }
            let mut buf = vec![0u16; char_len + 1];
            let copied = unsafe { DragQueryFileW(hdrop, idx as u32, Some(&mut buf)) } as usize;
            if copied > 0 && copied <= char_len {
                let path = std::path::PathBuf::from(OsString::from_wide(&buf[..copied]));
                if !path.as_os_str().is_empty() {
                    raw_paths.push(path);
                }
            }
        }
        super::sanitize_kvm_flick_paths(raw_paths)
    }

    /// Returns `(validated_paths, came_from_staged_queue)` when `lbutton_held` is `true`.
    pub(super) fn capture_flick_files_for_edge_cross(
        lbutton_held: bool,
    ) -> (Vec<std::path::PathBuf>, bool) {
        if !lbutton_held {
            return (Vec::new(), false);
        }
        let staged = super::take_kvm_flick_files();
        if !staged.is_empty() {
            return (staged, true);
        }
        (probe_clipboard_hdrop_files_nonblocking(), false)
    }

    /// Lock-free coalescing slot for high-frequency absolute mouse moves (1000Hz–8000Hz).
    struct CoalescedMouseSlot {
        latest_mouse_abs: Arc<AtomicU32>,
        mouse_dirty: Arc<AtomicBool>,
        mouse_notify: Arc<Notify>,
    }

    impl CoalescedMouseSlot {
        fn new() -> Self {
            Self {
                latest_mouse_abs: Arc::new(AtomicU32::new(pack_mouse_abs(32_768, 32_768))),
                mouse_dirty: Arc::new(AtomicBool::new(false)),
                mouse_notify: Arc::new(Notify::new()),
            }
        }

        fn publish(&self, x_norm: u16, y_norm: u16) {
            self.latest_mouse_abs
                .store(pack_mouse_abs(x_norm, y_norm), Ordering::Release);
            if !self.mouse_dirty.swap(true, Ordering::AcqRel) {
                self.mouse_notify.notify_one();
            }
        }

        fn take_if_dirty(&self) -> Option<(u16, u16)> {
            if self.mouse_dirty.swap(false, Ordering::AcqRel) {
                Some(unpack_mouse_abs(
                    self.latest_mouse_abs.load(Ordering::Acquire),
                ))
            } else {
                None
            }
        }

        fn clear(&self) {
            self.mouse_dirty.store(false, Ordering::Release);
        }
    }

    struct HookRuntime {
        state: KvmEdgeState,
        modifiers: KvmModifierState,
        monitors: Vec<ScreenRect>,
        monitors_refreshed_at: Instant,
        engaged_flag: Arc<AtomicBool>,
        stop_requested: Arc<AtomicBool>,
        force_disengage_requested: Arc<AtomicBool>,
        mouse_slot: Arc<CoalescedMouseSlot>,
        net_tx: tokio_mpsc::UnboundedSender<KvmNetCmd>,
        s_hotkey_down: bool,
        j_hotkey_down: bool,
    }

    thread_local! {
        static HOOK_RUNTIME: RefCell<Option<HookRuntime>> = const { RefCell::new(None) };
    }

    unsafe extern "system" fn enum_monitor_cb(
        hmon: HMONITOR,
        _hdc: HDC,
        _lprc: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if lparam.0 == 0 {
                return BOOL(0);
            }
            let list = &mut *(lparam.0 as *mut Vec<(bool, ScreenRect)>);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                let r = mi.rcMonitor;
                if r.right > r.left && r.bottom > r.top {
                    let is_primary = (mi.dwFlags & MONITORINFOF_PRIMARY) != 0;
                    list.push((
                        is_primary,
                        ScreenRect::new(r.left, r.top, r.right, r.bottom),
                    ));
                }
            }
            BOOL(1)
        }))
        .unwrap_or(BOOL(0))
    }

    fn enumerate_monitor_rects() -> Vec<ScreenRect> {
        let mut raw: Vec<(bool, ScreenRect)> = Vec::with_capacity(4);
        // SAFETY: `raw` outlives `EnumDisplayMonitors`, which invokes `enum_monitor_cb`
        // synchronously on this thread with a valid mutable pointer via `LPARAM`.
        let _ = unsafe {
            EnumDisplayMonitors(
                HDC::default(),
                None,
                Some(enum_monitor_cb),
                LPARAM(&mut raw as *mut Vec<(bool, ScreenRect)> as isize),
            )
        };
        if raw.is_empty() {
            return vec![primary_monitor_rect()];
        }
        // Keep primary monitor at index 0 to match `display_mgr::enumerate_displays()` ordering.
        raw.sort_by_key(|(is_primary, _)| !*is_primary);
        raw.truncate(usize::from(MAX_AETHER_KVM_MONITORS));
        raw.into_iter().map(|(_, rect)| rect).collect()
    }

    fn local_monitor_count_u8(monitors: &[ScreenRect]) -> u8 {
        u8::try_from(monitors.len())
            .unwrap_or(1)
            .clamp(1, MAX_AETHER_KVM_MONITORS)
    }

    fn primary_monitor_rect() -> ScreenRect {
        // SAFETY: Standard Win32 metric queries with no pointer arguments.
        let w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1);
        let h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(1);
        ScreenRect::new(0, 0, w, h)
    }

    fn virtual_screen_rect() -> ScreenRect {
        // SAFETY: Standard Win32 multi-monitor virtual-screen metric queries.
        let left = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
        let top = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
        let w = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
        let h = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };
        if w > 0 && h > 0 {
            ScreenRect::new(left, top, left + w, top + h)
        } else {
            primary_monitor_rect()
        }
    }

    fn initial_modifier_state() -> KvmModifierState {
        // SAFETY: Pure key state queries used only once at hook startup before swallowing anything.
        unsafe {
            KvmModifierState {
                lctrl_down: GetAsyncKeyState(i32::from(VK_LCONTROL.0)) < 0,
                rctrl_down: GetAsyncKeyState(i32::from(VK_RCONTROL.0)) < 0,
                lalt_down: GetAsyncKeyState(i32::from(VK_LMENU.0)) < 0,
                ralt_down: GetAsyncKeyState(i32::from(VK_RMENU.0)) < 0,
            }
        }
    }

    fn local_kvm_client_name() -> String {
        let host = std::env::var("COMPUTERNAME").unwrap_or_default();
        format_kvm_client_name(&host)
    }

    fn park_cursor_checked(x: i32, y: i32) -> bool {
        // SAFETY: `SetCursorPos` takes value coordinates and returns `Err` if blocked by UIPI
        // or the secure desktop.
        unsafe { SetCursorPos(x, y) }.is_ok()
    }

    fn disengage_runtime(rt: &mut HookRuntime, reason: DisengageReason, now: Instant) {
        rt.force_disengage_requested.store(false, Ordering::Release);
        if !rt.state.is_engaged() {
            return;
        }
        let restore_rect = rt
            .state
            .active_entry_rect()
            .unwrap_or_else(virtual_screen_rect);
        let display_index = rt.state.active_display_index();
        let norm_pos = rt.state.last_edge_norm_pos();
        let local_monitor_count = local_monitor_count_u8(&rt.monitors);
        let ((rx, ry), releases) = rt.state.force_disengage(restore_rect, now);
        rt.engaged_flag.store(false, Ordering::Release);
        rt.mouse_slot.clear();
        // SAFETY: Restores the local physical cursor just inside the crossed outer edge.
        unsafe {
            let _ = SetCursorPos(rx, ry);
        }
        let _ = rt.net_tx.send(KvmNetCmd::Disengage {
            release_events: releases,
            reason,
            display_index,
            norm_pos,
            local_monitor_count,
        });
    }

    fn check_pending_control_flags(rt: &mut HookRuntime, now: Instant) -> bool {
        if rt.stop_requested.load(Ordering::Acquire) {
            disengage_runtime(rt, DisengageReason::Stopped, now);
            // SAFETY: Ensures this hook thread's `GetMessageW` loop exits promptly even if
            // `PostThreadMessageW` raced with teardown.
            unsafe { PostQuitMessage(0) };
            return true;
        }
        if rt.force_disengage_requested.swap(false, Ordering::AcqRel) {
            disengage_runtime(rt, DisengageReason::ConnectionLost, now);
        }
        false
    }

    unsafe extern "system" fn low_level_mouse_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code < 0 || lparam.0 == 0 {
            return CallNextHookEx(HHOOK::default(), code, wparam, lparam);
        }

        let swallow = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let ms = *(lparam.0 as *const MSLLHOOKSTRUCT);
            if (ms.flags & LLMHF_INJECTED) != 0 {
                return false;
            }

            let msg = wparam.0 as u32;
            HOOK_RUNTIME.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return false;
                };
                let Some(rt) = guard.as_mut() else {
                    return false;
                };

                let now = Instant::now();
                if check_pending_control_flags(rt, now) {
                    return false;
                }

                if !rt.state.is_engaged()
                    && now.saturating_duration_since(rt.monitors_refreshed_at)
                        >= MONITOR_TOPOLOGY_REFRESH_INTERVAL
                {
                    rt.monitors = enumerate_monitor_rects();
                    rt.monitors_refreshed_at = now;
                }
                let primary_rect = primary_monitor_rect();

                match msg {
                    WM_MOUSEMOVE => match rt.state.on_mouse_move_monitors(
                        ms.pt.x,
                        ms.pt.y,
                        &rt.monitors,
                        primary_rect,
                        now,
                        park_cursor_checked,
                    ) {
                        EdgeMoveOutcome::StayLocal => false,
                        EdgeMoveOutcome::Engaged {
                            x_norm, y_norm, ..
                        } => {
                            let display_index = rt.state.active_display_index();
                            let norm_pos = rt.state.last_edge_norm_pos();
                            let local_monitor_count = local_monitor_count_u8(&rt.monitors);
                            let drag_lbutton_held = is_vk_lbutton_held_now();
                            rt.engaged_flag.store(true, Ordering::Release);
                            rt.mouse_slot.clear();
                            let _ = rt.net_tx.send(KvmNetCmd::EngageAndSyncClipboard {
                                initial_move: InputEvent::MouseMoveAbs { x_norm, y_norm },
                                display_index,
                                norm_pos,
                                local_monitor_count,
                                manual: false,
                                drag_lbutton_held,
                            });
                            true
                        }
                        EdgeMoveOutcome::RemoteMove { x_norm, y_norm } => {
                            rt.mouse_slot.publish(x_norm, y_norm);
                            true
                        }
                        EdgeMoveOutcome::SwallowNoop => true,
                        EdgeMoveOutcome::Disengaged {
                            restore_x,
                            restore_y,
                        } => {
                            let display_index = rt.state.active_display_index();
                            let norm_pos = rt.state.last_edge_norm_pos();
                            let local_monitor_count = local_monitor_count_u8(&rt.monitors);
                            let releases = rt.state.drain_release_events();
                            rt.engaged_flag.store(false, Ordering::Release);
                            rt.mouse_slot.clear();
                            let _ = SetCursorPos(restore_x, restore_y);
                            let _ = rt.net_tx.send(KvmNetCmd::Disengage {
                                release_events: releases,
                                reason: DisengageReason::ReturnEdge,
                                display_index,
                                norm_pos,
                                local_monitor_count,
                            });
                            true
                        }
                    },
                    WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP
                    | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_XBUTTONDOWN | WM_XBUTTONUP => {
                        if !rt.state.is_engaged() {
                            return false;
                        }
                        let (button, pressed) = match msg {
                            WM_LBUTTONDOWN => (MouseButton::Left, true),
                            WM_LBUTTONUP => (MouseButton::Left, false),
                            WM_RBUTTONDOWN => (MouseButton::Right, true),
                            WM_RBUTTONUP => (MouseButton::Right, false),
                            WM_MBUTTONDOWN => (MouseButton::Middle, true),
                            WM_MBUTTONUP => (MouseButton::Middle, false),
                            WM_XBUTTONDOWN | WM_XBUTTONUP => {
                                let xbtn = ((ms.mouseData >> 16) & 0xFFFF) as u16;
                                let btn = if xbtn == XBUTTON1 {
                                    MouseButton::Back
                                } else if xbtn == XBUTTON2 {
                                    MouseButton::Forward
                                } else {
                                    return true;
                                };
                                (btn, msg == WM_XBUTTONDOWN)
                            }
                            _ => return true,
                        };
                        // Never swallow a button-up that was originally pressed locally before crossing
                        // so local Windows never ends up with a stuck mouse button.
                        if !pressed && !rt.state.is_remote_button_pressed(button) {
                            return false;
                        }
                        rt.state.track_remote_button(button, pressed);
                        let _ = rt
                            .net_tx
                            .send(KvmNetCmd::Input(InputEvent::MouseButton { button, pressed }));
                        true
                    }
                    WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                        if !rt.state.is_engaged() {
                            return false;
                        }
                        let wheel_delta = ((ms.mouseData >> 16) & 0xFFFF) as i16;
                        let (dx, dy) = if msg == WM_MOUSEWHEEL {
                            (0i16, wheel_delta)
                        } else {
                            (wheel_delta, 0i16)
                        };
                        let _ = rt
                            .net_tx
                            .send(KvmNetCmd::Input(InputEvent::MouseScroll { dx, dy }));
                        true
                    }
                    _ => rt.state.is_engaged(),
                }
            })
        }))
        .unwrap_or(false);

        if swallow {
            LRESULT(1)
        } else {
            CallNextHookEx(HHOOK::default(), code, wparam, lparam)
        }
    }

    unsafe extern "system" fn low_level_keyboard_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code < 0 || lparam.0 == 0 {
            return CallNextHookEx(HHOOK::default(), code, wparam, lparam);
        }

        let swallow = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let kb = *(lparam.0 as *const KBDLLHOOKSTRUCT);
            if (kb.flags.0 & LLKHF_INJECTED.0) != 0 {
                return false;
            }

            let msg = wparam.0 as u32;
            let pressed = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
            let released = matches!(msg, WM_KEYUP | WM_SYSKEYUP);
            if !pressed && !released {
                return false;
            }

            let vk = kb.vkCode as u16;
            let scan_code = (kb.scanCode & 0xFF) as u16;
            let extended = (kb.flags.0 & LLKHF_EXTENDED.0) != 0;

            HOOK_RUNTIME.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return false;
                };
                let Some(rt) = guard.as_mut() else {
                    return false;
                };

                // Always track real physical Ctrl/Alt transitions BEFORE any swallow or early return.
                rt.modifiers.on_key(vk, extended, pressed);

                let now = Instant::now();
                if check_pending_control_flags(rt, now) {
                    return false;
                }

                if !rt.state.is_engaged()
                    && now.saturating_duration_since(rt.monitors_refreshed_at)
                        >= MONITOR_TOPOLOGY_REFRESH_INTERVAL
                {
                    rt.monitors = enumerate_monitor_rects();
                    rt.monitors_refreshed_at = now;
                }

                // Instant global toggle shortcut: `Ctrl+Alt+S` (works even while engaged; ignores AltGr).
                if vk == b'S' as u16 {
                    if pressed && (rt.modifiers.is_ctrl_alt_hotkey_held() || rt.s_hotkey_down) {
                        if !rt.s_hotkey_down {
                            if rt.state.is_engaged() {
                                rt.s_hotkey_down = true;
                                disengage_runtime(rt, DisengageReason::HotkeyToggle, now);
                            } else {
                                let primary_rect = primary_monitor_rect();
                                let Some((x_norm, y_norm, _, _)) = rt.state.try_engage_manual(
                                    &rt.monitors,
                                    primary_rect,
                                    now,
                                    park_cursor_checked,
                                ) else {
                                    // `SetCursorPos` failed (UIPI/secure desktop): stay local & do not swallow.
                                    return false;
                                };
                                rt.s_hotkey_down = true;
                                rt.engaged_flag.store(true, Ordering::Release);
                                rt.mouse_slot.clear();
                                let local_monitor_count = local_monitor_count_u8(&rt.monitors);
                                let _ = rt.net_tx.send(KvmNetCmd::EngageAndSyncClipboard {
                                    initial_move: InputEvent::MouseMoveAbs { x_norm, y_norm },
                                    display_index: rt.state.active_display_index(),
                                    norm_pos: rt.state.last_edge_norm_pos(),
                                    local_monitor_count,
                                    manual: true,
                                    drag_lbutton_held: false,
                                });
                            }
                        }
                        return true;
                    } else if released && rt.s_hotkey_down {
                        rt.s_hotkey_down = false;
                        return true;
                    }
                }

                // Jump-to-Peer hotkey: `Ctrl+Alt+J` (when enabled; excludes AltGr) immediately
                // engages remote KVM without touching any screen edge.
                if vk == KvmModifierState::VK_J {
                    if pressed && rt.j_hotkey_down {
                        return true;
                    }
                    if released && rt.j_hotkey_down {
                        rt.j_hotkey_down = false;
                        return true;
                    }
                    if pressed && !rt.state.is_engaged() {
                        let primary_rect = primary_monitor_rect();
                        if let Some((x_norm, y_norm, _, _)) = rt.state.try_jump_hotkey_engage(
                            &rt.modifiers,
                            vk,
                            &rt.monitors,
                            primary_rect,
                            now,
                            park_cursor_checked,
                        ) {
                            rt.j_hotkey_down = true;
                            rt.engaged_flag.store(true, Ordering::Release);
                            rt.mouse_slot.clear();
                            let local_monitor_count = local_monitor_count_u8(&rt.monitors);
                            let _ = rt.net_tx.send(KvmNetCmd::EngageAndSyncClipboard {
                                initial_move: InputEvent::MouseMoveAbs { x_norm, y_norm },
                                display_index: rt.state.active_display_index(),
                                norm_pos: rt.state.last_edge_norm_pos(),
                                local_monitor_count,
                                manual: true,
                                drag_lbutton_held: false,
                            });
                            return true;
                        }
                    }
                }

                if !rt.state.is_engaged() {
                    if vk == VK_ESCAPE.0 {
                        let _ = rt.state.record_esc_key(pressed, now);
                    }
                    let _ = rt.state.process_key_event(scan_code, extended, pressed);
                    return false;
                }

                // Emergency Escape: 3x `Esc` within 1s ALWAYS disengages immediately!
                if vk == VK_ESCAPE.0 && rt.state.record_esc_key(pressed, now) {
                    disengage_runtime(rt, DisengageReason::EmergencyTripleEsc, now);
                    return true;
                }

                match rt.state.process_key_event(scan_code, extended, pressed) {
                    KvmKeyDecision::PassLocal => false,
                    KvmKeyDecision::SwallowIgnore => true,
                    KvmKeyDecision::ForwardRemote => {
                        let _ = rt.net_tx.send(KvmNetCmd::Input(InputEvent::Key {
                            scan_code,
                            extended,
                            pressed,
                        }));
                        true
                    }
                }
            })
        }))
        .unwrap_or(false);

        if swallow {
            LRESULT(1)
        } else {
            CallNextHookEx(HHOOK::default(), code, wparam, lparam)
        }
    }

    async fn connect_kvm_session(
        friend: &velox_core::friends::FriendEntry,
    ) -> Result<(QuicClientSession, tokio_mpsc::Receiver<ClientEvent>), String> {
        let candidates = ordered_kvm_candidate_addrs(friend);
        if candidates.is_empty() {
            return Err(crate::i18n::pick(
                format!(
                    "Nessun indirizzo disponibile per {} (apri Velox su entrambi i dispositivi).",
                    friend.name
                ),
                format!(
                    "No address available for {} (open Velox on both devices).",
                    friend.name
                ),
            ));
        }

        let hello = ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Windows,
            client_name: local_kvm_client_name(),
            preferred_codec: CodecId::H264,
            max_width: 1280,
            max_height: 720,
            max_fps: 30,
            pairing_code: Some(friend.friend_secret.clone()),
        };

        let mut last_err = crate::i18n::tr("connessione non riuscita").to_owned();
        for (label, raw_addr) in candidates {
            let resolved_addrs: Vec<SocketAddr> = match raw_addr.parse::<SocketAddr>() {
                Ok(sa) => vec![sa],
                Err(_) => match tokio::net::lookup_host(&raw_addr).await {
                    Ok(iter) => iter.collect(),
                    Err(err) => {
                        last_err = format!("{label}: {err}");
                        continue;
                    }
                },
            };

            for addr in resolved_addrs {
                match QuicClientSession::connect_with_options(
                    None,
                    addr,
                    Some(&friend.cert_sha256),
                    hello.clone(),
                    QualityProfile::Balanced,
                    KVM_CONNECT_TIMEOUT,
                )
                .await
                {
                    Ok((session, events)) => {
                        // Switch remote host to KVM-only mode immediately: 0% GPU video capture/encode!
                        if let Err(err) = session.set_kvm_only_mode(true) {
                            tracing::warn!(error = %err, "KVM set_kvm_only_mode(true) failed");
                        }
                        // Keep remote PC audio playing locally on the remote PC speakers.
                        let _ = session.set_audio_mute(true);
                        return Ok((session, events));
                    }
                    Err(err) => {
                        last_err = format!("{label} ({addr}): {err}");
                    }
                }
            }
        }

        Err(crate::i18n::pick(
            format!("KVM impossibile collegarsi a {}: {last_err}", friend.name),
            format!("KVM unable to connect to {}: {last_err}", friend.name),
        ))
    }

    fn post_thread_message_with_retry(tid: u32, msg: u32) -> bool {
        if tid == 0 {
            return false;
        }
        for attempt in 0..POST_THREAD_MSG_RETRIES {
            // SAFETY: Posts a thread message (`WM_QUIT` or `WM_KVM_FORCE_DISENGAGE`) to our
            // dedicated hook thread whose message queue was pre-created via `PeekMessageW`.
            if unsafe { PostThreadMessageW(tid, msg, WPARAM(0), LPARAM(0)) }.is_ok() {
                return true;
            }
            if attempt + 1 < POST_THREAD_MSG_RETRIES {
                std::thread::sleep(POST_THREAD_MSG_RETRY_DELAY);
            }
        }
        false
    }

    fn post_force_disengage_to_hook(hook_tid: &AtomicU32, force_disengage_requested: &AtomicBool) {
        force_disengage_requested.store(true, Ordering::Release);
        let tid = hook_tid.load(Ordering::Acquire);
        let _ = post_thread_message_with_retry(tid, WM_KVM_FORCE_DISENGAGE);
    }

    #[allow(clippy::too_many_arguments)]
    fn run_kvm_network_thread(
        config: KvmEdgeConfig,
        mut rx: tokio_mpsc::UnboundedReceiver<KvmNetCmd>,
        mouse_slot: Arc<CoalescedMouseSlot>,
        engaged_flag: Arc<AtomicBool>,
        hook_tid: Arc<AtomicU32>,
        force_disengage_requested: Arc<AtomicBool>,
        shutdown_flag: Arc<AtomicBool>,
        shutdown_notify: Arc<Notify>,
        status_cb: KvmStatusCallback,
    ) {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            status_cb(
                crate::i18n::tr("KVM: impossibile inizializzare runtime di rete.").to_owned(),
                true,
            );
            post_force_disengage_to_hook(&hook_tid, &force_disengage_requested);
            return;
        };

        rt.block_on(async move {
            let mut session: Option<Arc<QuicClientSession>> = None;
            let mut event_rx: Option<tokio_mpsc::Receiver<ClientEvent>> = None;
            let mut last_sent_clip_hash: Option<u64> = None;
            let mut last_remote_clip_hash: Option<u64> = None;
            let mut last_flicked_clip_hash: Option<u64> = None;
            let mut remote_monitor_count: u8 = 0;
            let mut last_engaged_display: Option<u8> = None;

            loop {
                if shutdown_flag.load(Ordering::Acquire) {
                    break;
                }
                tokio::select! {
                    biased;
                    _ = shutdown_notify.notified() => {
                        break;
                    }
                    maybe_cmd = rx.recv() => {
                        let Some(cmd) = maybe_cmd else {
                            break;
                        };
                        match cmd {
                            KvmNetCmd::EngageAndSyncClipboard {
                                initial_move,
                                display_index,
                                norm_pos,
                                local_monitor_count,
                                manual,
                                drag_lbutton_held,
                            } => {
                                if session.is_none() {
                                    remote_monitor_count = 0;
                                    last_engaged_display = None;
                                    status_cb(
                                        crate::i18n::pick(
                                            format!(
                                                "KVM: connessione a {}...",
                                                config.target_friend.name
                                            ),
                                            format!(
                                                "KVM: connecting to {}...",
                                                config.target_friend.name
                                            ),
                                        ),
                                        false,
                                    );
                                    let connect_res = tokio::select! {
                                        biased;
                                        _ = shutdown_notify.notified() => break,
                                        res = connect_kvm_session(&config.target_friend) => res,
                                    };
                                    match connect_res {
                                        Ok((new_sess, new_ev_rx)) => {
                                            let sync_mc = local_monitor_count
                                                .clamp(1, MAX_AETHER_KVM_MONITORS);
                                            let _ = new_sess
                                                .send_kvm_v2(AetherKvmControl {
                                                    schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                                                    action: AetherKvmAction::TopologySync,
                                                    edge: None,
                                                    display_index: 0,
                                                    norm_pos: 0,
                                                    monitor_count: sync_mc,
                                                })
                                                .await;
                                            session = Some(Arc::new(new_sess));
                                            event_rx = Some(new_ev_rx);
                                            status_cb(
                                                crate::i18n::pick(
                                                    format!(
                                                        "KVM attivo su {} (Esc×3 o Ctrl+Alt+S per uscire)",
                                                        config.target_friend.name
                                                    ),
                                                    format!(
                                                        "KVM active on {} (Esc×3 or Ctrl+Alt+S to exit)",
                                                        config.target_friend.name
                                                    ),
                                                ),
                                                false,
                                            );
                                        }
                                        Err(err) => {
                                            tracing::warn!(error = %err, "Edge KVM connect failed");
                                            status_cb(err, true);
                                            post_force_disengage_to_hook(&hook_tid, &force_disengage_requested);
                                            continue;
                                        }
                                    }
                                } else {
                                    status_cb(
                                        crate::i18n::pick(
                                            format!(
                                                "KVM attivo su {} (Esc×3 o Ctrl+Alt+S per uscire)",
                                                config.target_friend.name
                                            ),
                                            format!(
                                                "KVM active on {} (Esc×3 or Ctrl+Alt+S to exit)",
                                                config.target_friend.name
                                            ),
                                        ),
                                        false,
                                    );
                                }

                                if let Some(ref sess) = session {
                                    let effective_mc = if remote_monitor_count > 0 {
                                        remote_monitor_count.clamp(1, MAX_AETHER_KVM_MONITORS)
                                    } else {
                                        local_monitor_count.clamp(1, MAX_AETHER_KVM_MONITORS)
                                    };
                                    let target_disp =
                                        display_index.min(effective_mc.saturating_sub(1));
                                    let kvm_action = if manual
                                        || last_engaged_display
                                            .is_some_and(|prev| prev != target_disp)
                                    {
                                        AetherKvmAction::WarpCursor
                                    } else {
                                        AetherKvmAction::EdgeEnter
                                    };
                                    last_engaged_display = Some(target_disp);
                                    let _ = sess
                                        .send_kvm_v2(AetherKvmControl {
                                            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                                            action: kvm_action,
                                            edge: kvm_edge_to_aether(config.edge),
                                            display_index: target_disp,
                                            norm_pos,
                                            monitor_count: effective_mc,
                                        })
                                        .await;

                                    // Prefer the freshest coalesced cursor position if the user
                                    // already moved the mouse while the session was connecting.
                                    let first_move = match mouse_slot.take_if_dirty() {
                                        Some((x_norm, y_norm)) => {
                                            InputEvent::MouseMoveAbs { x_norm, y_norm }
                                        }
                                        None => initial_move,
                                    };
                                    if sess.send_input(first_move).is_err() {
                                        if let Some(old) = session.take() {
                                            old.disconnect("kvm send failed");
                                        }
                                        event_rx = None;
                                        status_cb(
                                            crate::i18n::pick(
                                                format!(
                                                    "KVM disconnesso da {}.",
                                                    config.target_friend.name
                                                ),
                                                format!(
                                                    "KVM disconnected from {}.",
                                                    config.target_friend.name
                                                ),
                                            ),
                                            true,
                                        );
                                        post_force_disengage_to_hook(&hook_tid, &force_disengage_requested);
                                        continue;
                                    }
                                    // Atomically read local clipboard text (zero TOCTOU privacy gate).
                                    if let Some(text) =
                                        crate::clipboard::read_privacy_safe_clipboard_text()
                                            .filter(|t| !t.is_empty() && t.len() <= MAX_CLIPBOARD_BYTES)
                                    {
                                        let hash = clipboard_hash(&text);
                                        if last_sent_clip_hash != Some(hash)
                                            && last_remote_clip_hash != Some(hash)
                                            && sess
                                                .send_clipboard(ClipboardPayload::Text {
                                                    hash,
                                                    content: text,
                                                })
                                                .is_ok()
                                        {
                                            last_sent_clip_hash = Some(hash);
                                        }
                                    }

                                    // KVM Edge File Flick: if user crossed the edge while holding
                                    // `VK_LBUTTON`, probe staged Notchie File Shelf items or
                                    // clipboard `CF_HDROP` and push asynchronously (`0ms` mouse stall).
                                    if drag_lbutton_held {
                                        let (flick_paths, from_staged) =
                                            capture_flick_files_for_edge_cross(true);
                                        if !flick_paths.is_empty() {
                                            let flick_hash =
                                                crate::clipboard::hash_clipboard_file_paths(
                                                    &flick_paths,
                                                );
                                            let should_flick = from_staged
                                                || last_flicked_clip_hash != Some(flick_hash);
                                            if should_flick {
                                                if !from_staged {
                                                    last_flicked_clip_hash = Some(flick_hash);
                                                }
                                                let sess_for_flick = Arc::clone(sess);
                                                let status_for_flick = Arc::clone(&status_cb);
                                                let peer_name = config.target_friend.name.clone();
                                                tokio::spawn(async move {
                                                    let scan_res = tokio::task::spawn_blocking(
                                                        move || {
                                                            scan_paths_for_transfer_with_filter(
                                                                &flick_paths,
                                                                true,
                                                                None,
                                                            )
                                                        },
                                                    )
                                                    .await;
                                                    let Ok(Ok(bundle)) = scan_res else {
                                                        return;
                                                    };
                                                    const MAX_KVM_FLICK_AUTO_PUSH_BYTES: u64 =
                                                        256 * 1024 * 1024;
                                                    if bundle.files.is_empty()
                                                        || bundle.total_bytes
                                                            > MAX_KVM_FLICK_AUTO_PUSH_BYTES
                                                        || bundle.files.len()
                                                            > super::MAX_KVM_FLICK_FILES
                                                    {
                                                        return;
                                                    }
                                                    let Ok((send, recv)) = sess_for_flick
                                                        .open_file_transfer_stream()
                                                        .await
                                                    else {
                                                        return;
                                                    };
                                                    let tid = generate_transfer_id();
                                                    let push_res = match send_push_stream(
                                                        send,
                                                        recv,
                                                        tid,
                                                        &bundle,
                                                        true,
                                                        true,
                                                        None,
                                                        None,
                                                    )
                                                    .await
                                                    {
                                                        Err(
                                                            FileSyncError::ResumeHandshakeUnsupported,
                                                        ) => {
                                                            let Ok((s2, r2)) = sess_for_flick
                                                                .open_file_transfer_stream()
                                                                .await
                                                            else {
                                                                return;
                                                            };
                                                            send_push_stream_legacy(
                                                                s2,
                                                                r2,
                                                                tid,
                                                                &bundle,
                                                                true,
                                                                true,
                                                                None,
                                                                None,
                                                                None,
                                                            )
                                                            .await
                                                        }
                                                        other => other,
                                                    };
                                                    if let Ok(ack) = push_res {
                                                        if ack.ok {
                                                            status_for_flick(
                                                                crate::i18n::pick(
                                                                    format!(
                                                                        "KVM File Flick: {} inviato a {} (pronto per Ctrl+V)",
                                                                        bundle.root_name, peer_name
                                                                    ),
                                                                    format!(
                                                                        "KVM File Flick: {} sent to {} (ready for Ctrl+V)",
                                                                        bundle.root_name, peer_name
                                                                    ),
                                                                ),
                                                                false,
                                                            );
                                                        }
                                                    }
                                                });
                                            }
                                        }
                                    }
                                }
                            }
                            KvmNetCmd::Input(ev) => {
                                if let Some(ref sess) = session {
                                    // Flush latest coalesced cursor coordinates before any click or
                                    // wheel event so the action always hits the exact cursor point.
                                    if matches!(
                                        ev,
                                        InputEvent::MouseButton { .. } | InputEvent::MouseScroll { .. }
                                    ) {
                                        if let Some((x_norm, y_norm)) = mouse_slot.take_if_dirty() {
                                            let _ = sess.send_input(InputEvent::MouseMoveAbs {
                                                x_norm,
                                                y_norm,
                                            });
                                        }
                                    }
                                    if sess.send_input(ev).is_err() {
                                        if let Some(old) = session.take() {
                                            old.disconnect("kvm input channel closed");
                                        }
                                        event_rx = None;
                                        status_cb(
                                            crate::i18n::pick(
                                                format!(
                                                    "KVM: connessione persa con {}.",
                                                    config.target_friend.name
                                                ),
                                                format!(
                                                    "KVM: connection lost with {}.",
                                                    config.target_friend.name
                                                ),
                                            ),
                                            true,
                                        );
                                        post_force_disengage_to_hook(&hook_tid, &force_disengage_requested);
                                    }
                                }
                            }
                            KvmNetCmd::Disengage {
                                release_events,
                                reason,
                                display_index,
                                norm_pos,
                                local_monitor_count,
                            } => {
                                if !engaged_flag.load(Ordering::Acquire) {
                                    mouse_slot.clear();
                                }
                                if let Some(ref sess) = session {
                                    for ev in release_events {
                                        let _ = sess.send_input(ev);
                                    }
                                    if !matches!(reason, DisengageReason::ConnectionLost) {
                                        let effective_mc = if remote_monitor_count > 0 {
                                            remote_monitor_count.clamp(1, MAX_AETHER_KVM_MONITORS)
                                        } else {
                                            local_monitor_count.clamp(1, MAX_AETHER_KVM_MONITORS)
                                        };
                                        let target_disp =
                                            display_index.min(effective_mc.saturating_sub(1));
                                        let _ = sess
                                            .send_kvm_v2(AetherKvmControl {
                                                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                                                action: AetherKvmAction::EdgeExit,
                                                edge: kvm_edge_to_aether(config.edge),
                                                display_index: target_disp,
                                                norm_pos,
                                                monitor_count: effective_mc,
                                            })
                                            .await;
                                    }
                                }
                                let msg = match reason {
                                    DisengageReason::ReturnEdge => {
                                        let edge_lbl = crate::i18n::tr(config.edge.label_it());
                                        crate::i18n::pick(
                                            format!(
                                                "KVM pronto ({edge_lbl} → {})",
                                                config.target_friend.name
                                            ),
                                            format!(
                                                "KVM ready ({edge_lbl} → {})",
                                                config.target_friend.name
                                            ),
                                        )
                                    }
                                    DisengageReason::HotkeyToggle => crate::i18n::tr(
                                        "KVM disattivato (Ctrl+Alt+S) · cursore locale",
                                    )
                                    .to_owned(),
                                    DisengageReason::EmergencyTripleEsc => crate::i18n::tr(
                                        "KVM uscita di emergenza (Esc×3) · cursore locale",
                                    )
                                    .to_owned(),
                                    DisengageReason::ConnectionLost => crate::i18n::pick(
                                        format!(
                                            "KVM disconnesso da {}.",
                                            config.target_friend.name
                                        ),
                                        format!(
                                            "KVM disconnected from {}.",
                                            config.target_friend.name
                                        ),
                                    ),
                                    DisengageReason::Stopped => {
                                        crate::i18n::tr("KVM arrestato.").to_owned()
                                    }
                                };
                                status_cb(msg, matches!(reason, DisengageReason::ConnectionLost));
                            }
                        }
                    }
                    _ = async {
                        if session.is_some() {
                            mouse_slot.mouse_notify.notified().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => {
                        if let Some((x_norm, y_norm)) = mouse_slot.take_if_dirty() {
                            if let Some(ref sess) = session {
                                if sess
                                    .send_input(InputEvent::MouseMoveAbs { x_norm, y_norm })
                                    .is_err()
                                {
                                    if let Some(old) = session.take() {
                                        old.disconnect("kvm mouse send failed");
                                    }
                                    event_rx = None;
                                    status_cb(
                                        crate::i18n::pick(
                                            format!(
                                                "KVM: connessione persa con {}.",
                                                config.target_friend.name
                                            ),
                                            format!(
                                                "KVM: connection lost with {}.",
                                                config.target_friend.name
                                            ),
                                        ),
                                        true,
                                    );
                                    post_force_disengage_to_hook(&hook_tid, &force_disengage_requested);
                                }
                            }
                        }
                    }
                    maybe_ev = async {
                        match event_rx.as_mut() {
                            Some(rx_ev) => rx_ev.recv().await,
                            None => std::future::pending::<Option<ClientEvent>>().await,
                        }
                    } => {
                        match maybe_ev {
                            Some(ClientEvent::KvmV2(ctrl)) => {
                                if ctrl.monitor_count > 0 {
                                    remote_monitor_count =
                                        ctrl.monitor_count.clamp(1, MAX_AETHER_KVM_MONITORS);
                                }
                            }
                            Some(ClientEvent::ClipboardReceived(ClipboardPayload::Text { hash: _, content })) => {
                                if !content.is_empty() && content.len() <= MAX_CLIPBOARD_BYTES {
                                    // Always compute & store our own verified hash (never trust peer's hash).
                                    last_remote_clip_hash = Some(clipboard_hash(&content));
                                    let _ = crate::clipboard::write_clipboard_text(&content);
                                }
                            }
                            Some(ClientEvent::Disconnected { reason }) => {
                                tracing::info!(reason = %reason, "Edge KVM remote session disconnected");
                                if let Some(old) = session.take() {
                                    old.disconnect("remote disconnected");
                                }
                                event_rx = None;
                                status_cb(
                                    crate::i18n::pick(
                                        format!(
                                            "KVM disconnesso da {}.",
                                            config.target_friend.name
                                        ),
                                        format!(
                                            "KVM disconnected from {}.",
                                            config.target_friend.name
                                        ),
                                    ),
                                    true,
                                );
                                post_force_disengage_to_hook(&hook_tid, &force_disengage_requested);
                            }
                            None => {
                                if let Some(old) = session.take() {
                                    old.disconnect("event channel ended");
                                }
                                event_rx = None;
                                post_force_disengage_to_hook(&hook_tid, &force_disengage_requested);
                            }
                            Some(_) => {}
                        }
                    }
                }
            }

            if let Some(old) = session.take() {
                old.disconnect("kvm controller stopped");
            }
        });
    }

    struct HookGuard {
        mouse: HHOOK,
        keyboard: HHOOK,
    }

    impl Drop for HookGuard {
        fn drop(&mut self) {
            if !self.mouse.is_invalid() && !self.mouse.0.is_null() {
                // SAFETY: Unhooks the `WH_MOUSE_LL` handle installed on this exact thread.
                unsafe {
                    let _ = UnhookWindowsHookEx(self.mouse);
                }
            }
            if !self.keyboard.is_invalid() && !self.keyboard.0.is_null() {
                // SAFETY: Unhooks the `WH_KEYBOARD_LL` handle installed on this exact thread.
                unsafe {
                    let _ = UnhookWindowsHookEx(self.keyboard);
                }
            }
            HOOK_RUNTIME.with(|cell| {
                let _ = cell.borrow_mut().take();
            });
        }
    }

    /// Active Software KVM Edge-Crossing controller with deterministic teardown on `stop()`/`Drop`.
    pub struct EdgeKvmController {
        config: KvmEdgeConfig,
        tuning: KvmTuningConfig,
        engaged: Arc<AtomicBool>,
        stopped: AtomicBool,
        hook_tid: Arc<AtomicU32>,
        stop_requested: Arc<AtomicBool>,
        shutdown_flag: Arc<AtomicBool>,
        shutdown_notify: Arc<Notify>,
        hook_thread: Option<JoinHandle<()>>,
        net_thread: Option<JoinHandle<()>>,
    }

    impl EdgeKvmController {
        pub fn start<F>(config: KvmEdgeConfig, status_cb: F) -> Result<Self, String>
        where
            F: Fn(String, bool) + Send + Sync + 'static,
        {
            Self::start_with_tuning(config, KvmTuningConfig::default(), status_cb)
        }

        pub fn start_with_tuning<F>(
            config: KvmEdgeConfig,
            tuning: KvmTuningConfig,
            status_cb: F,
        ) -> Result<Self, String>
        where
            F: Fn(String, bool) + Send + Sync + 'static,
        {
            if config.edge == KvmEdge::Off {
                return Err(crate::i18n::tr("Bordo KVM disattivo.").to_owned());
            }
            config.target_friend.validate().map_err(|e| {
                crate::i18n::pick(
                    format!("Dispositivo KVM non valido: {e}"),
                    format!("Invalid KVM device: {e}"),
                )
            })?;

            let engaged = Arc::new(AtomicBool::new(false));
            let hook_tid = Arc::new(AtomicU32::new(0));
            let stop_requested = Arc::new(AtomicBool::new(false));
            let force_disengage_requested = Arc::new(AtomicBool::new(false));
            let mouse_slot = Arc::new(CoalescedMouseSlot::new());
            let shutdown_flag = Arc::new(AtomicBool::new(false));
            let shutdown_notify = Arc::new(Notify::new());
            let (net_tx, net_rx) = tokio_mpsc::unbounded_channel::<KvmNetCmd>();
            let status_cb: KvmStatusCallback = Arc::new(status_cb);

            let net_config = config.clone();
            let net_mouse_slot = Arc::clone(&mouse_slot);
            let net_engaged = Arc::clone(&engaged);
            let net_hook_tid = Arc::clone(&hook_tid);
            let net_force_disengage = Arc::clone(&force_disengage_requested);
            let net_shutdown_flag = Arc::clone(&shutdown_flag);
            let net_shutdown_notify = Arc::clone(&shutdown_notify);
            let net_status_cb = Arc::clone(&status_cb);
            let net_thread = std::thread::Builder::new()
                .name("velox-kvm-net".to_owned())
                .spawn(move || {
                    run_kvm_network_thread(
                        net_config,
                        net_rx,
                        net_mouse_slot,
                        net_engaged,
                        net_hook_tid,
                        net_force_disengage,
                        net_shutdown_flag,
                        net_shutdown_notify,
                        net_status_cb,
                    );
                })
                .map_err(|e| {
                    crate::i18n::pick(
                        format!("Impossibile avviare thread rete KVM: {e}"),
                        format!("Unable to start KVM network thread: {e}"),
                    )
                })?;

            let (ready_tx, ready_rx) = std_mpsc::sync_channel::<Result<u32, String>>(1);
            let hook_edge = config.edge;
            let hook_tuning = tuning;
            let hook_engaged = Arc::clone(&engaged);
            let hook_stop_requested = Arc::clone(&stop_requested);
            let hook_force_disengage = Arc::clone(&force_disengage_requested);
            let hook_mouse_slot = Arc::clone(&mouse_slot);
            let hook_net_tx = net_tx.clone();
            let hook_tid_slot = Arc::clone(&hook_tid);

            let hook_thread = match std::thread::Builder::new()
                .name("velox-kvm-hook".to_owned())
                .spawn(move || {
                    // SAFETY: `GetCurrentThreadId` has no preconditions.
                    let tid = unsafe { GetCurrentThreadId() };
                    let initial_mods = initial_modifier_state();
                    let mut initial_state = KvmEdgeState::new_with_tuning(hook_edge, hook_tuning);
                    initial_state.seed_locally_held_modifiers(&initial_mods);
                    HOOK_RUNTIME.with(|cell| {
                        *cell.borrow_mut() = Some(HookRuntime {
                            state: initial_state,
                            modifiers: initial_mods,
                            monitors: enumerate_monitor_rects(),
                            monitors_refreshed_at: Instant::now(),
                            engaged_flag: Arc::clone(&hook_engaged),
                            stop_requested: Arc::clone(&hook_stop_requested),
                            force_disengage_requested: Arc::clone(&hook_force_disengage),
                            mouse_slot: Arc::clone(&hook_mouse_slot),
                            net_tx: hook_net_tx.clone(),
                            s_hotkey_down: false,
                            j_hotkey_down: false,
                        });
                    });

                    // SAFETY: Installs global low-level mouse & keyboard hooks processed by this
                    // thread's message loop and guaranteed unhooked by `HookGuard::drop`.
                    let mouse_hook = match unsafe {
                        SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse_proc), HINSTANCE::default(), 0)
                    } {
                        Ok(h) => h,
                        Err(e) => {
                            HOOK_RUNTIME.with(|cell| {
                                let _ = cell.borrow_mut().take();
                            });
                            let _ = ready_tx.send(Err(format!("SetWindowsHookExW(WH_MOUSE_LL) failed: {e}")));
                            return;
                        }
                    };
                    let keyboard_hook = match unsafe {
                        SetWindowsHookExW(
                            WH_KEYBOARD_LL,
                            Some(low_level_keyboard_proc),
                            HINSTANCE::default(),
                            0,
                        )
                    } {
                        Ok(h) => h,
                        Err(e) => {
                            unsafe {
                                let _ = UnhookWindowsHookEx(mouse_hook);
                            }
                            HOOK_RUNTIME.with(|cell| {
                                let _ = cell.borrow_mut().take();
                            });
                            let _ = ready_tx.send(Err(format!(
                                "SetWindowsHookExW(WH_KEYBOARD_LL) failed: {e}"
                            )));
                            return;
                        }
                    };

                    let _hook_guard = HookGuard {
                        mouse: mouse_hook,
                        keyboard: keyboard_hook,
                    };

                    // Force Windows to create this thread's message queue BEFORE publishing
                    // `hook_tid_slot` and signaling `ready_tx`, guaranteeing `PostThreadMessageW`
                    // from `stop()` or `post_force_disengage_to_hook()` can never deadlock.
                    let mut msg = MSG::default();
                    // SAFETY: Standard queue-creation idiom documented by Win32 `PostThreadMessageW`.
                    let _ = unsafe { PeekMessageW(&mut msg, HWND::default(), WM_USER, WM_USER, PM_NOREMOVE) };

                    hook_tid_slot.store(tid, Ordering::Release);
                    let _ = ready_tx.send(Ok(tid));

                    // SAFETY: Standard Win32 message loop for the thread owning LL hooks.
                    while !hook_stop_requested.load(Ordering::Acquire)
                        && unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 }
                    {
                        if hook_stop_requested.load(Ordering::Acquire) {
                            break;
                        }
                        // Always drain `hook_force_disengage` unconditionally (avoid `||` short-circuit
                        // leaving the flag armed after handling `WM_KVM_FORCE_DISENGAGE`).
                        let force_flag = hook_force_disengage.swap(false, Ordering::AcqRel);
                        if msg.message == WM_KVM_FORCE_DISENGAGE || force_flag {
                            let now = Instant::now();
                            HOOK_RUNTIME.with(|cell| {
                                if let Ok(mut guard) = cell.try_borrow_mut() {
                                    if let Some(rt) = guard.as_mut() {
                                        disengage_runtime(rt, DisengageReason::ConnectionLost, now);
                                    }
                                }
                            });
                            if msg.message == WM_KVM_FORCE_DISENGAGE {
                                continue;
                            }
                        }
                        unsafe {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }

                    // Ensure local state releases cleanly on exit.
                    HOOK_RUNTIME.with(|cell| {
                        if let Ok(mut guard) = cell.try_borrow_mut() {
                            if let Some(rt) = guard.as_mut() {
                                disengage_runtime(rt, DisengageReason::Stopped, Instant::now());
                            }
                        }
                    });
                    hook_tid_slot.store(0, Ordering::Release);
                }) {
                Ok(h) => h,
                Err(e) => {
                    shutdown_flag.store(true, Ordering::Release);
                    shutdown_notify.notify_one();
                    let _ = net_thread.join();
                    return Err(crate::i18n::pick(
                        format!("Impossibile avviare thread hook KVM: {e}"),
                        format!("Unable to start KVM hook thread: {e}"),
                    ));
                }
            };

            drop(net_tx);

            match ready_rx.recv_timeout(Duration::from_secs(3)) {
                Ok(Ok(_tid)) => {
                    let edge_lbl = crate::i18n::tr(config.edge.label_it());
                    status_cb(
                        crate::i18n::pick(
                            format!("KVM pronto: {edge_lbl} → {}", config.target_friend.name),
                            format!("KVM ready: {edge_lbl} → {}", config.target_friend.name),
                        ),
                        false,
                    );
                    Ok(Self {
                        config,
                        tuning,
                        engaged,
                        stopped: AtomicBool::new(false),
                        hook_tid,
                        stop_requested,
                        shutdown_flag,
                        shutdown_notify,
                        hook_thread: Some(hook_thread),
                        net_thread: Some(net_thread),
                    })
                }
                Ok(Err(err)) => {
                    shutdown_flag.store(true, Ordering::Release);
                    shutdown_notify.notify_one();
                    let _ = hook_thread.join();
                    let _ = net_thread.join();
                    Err(err)
                }
                Err(_) => {
                    stop_requested.store(true, Ordering::Release);
                    let tid = hook_tid.swap(0, Ordering::AcqRel);
                    let _ = post_thread_message_with_retry(tid, WM_QUIT);
                    shutdown_flag.store(true, Ordering::Release);
                    shutdown_notify.notify_one();
                    let _ = hook_thread.join();
                    let _ = net_thread.join();
                    Err(crate::i18n::tr("Timeout avvio hook KVM.").to_owned())
                }
            }
        }

        pub fn config(&self) -> &KvmEdgeConfig {
            &self.config
        }

        pub fn tuning(&self) -> KvmTuningConfig {
            self.tuning
        }

        pub fn is_engaged(&self) -> bool {
            self.engaged.load(Ordering::Acquire)
        }

        /// Deterministic teardown: sets `stop_requested`, posts `WM_QUIT` (with retry) to the
        /// LL hook thread (which runs `HookGuard` to unhook `WH_MOUSE_LL` + `WH_KEYBOARD_LL`),
        /// shuts down the QUIC session, and joins both threads. Safe to call multiple times.
        pub fn stop(&mut self) {
            if self.stopped.swap(true, Ordering::AcqRel) {
                return;
            }
            self.stop_requested.store(true, Ordering::Release);
            let tid = self.hook_tid.swap(0, Ordering::AcqRel);
            let _ = post_thread_message_with_retry(tid, WM_QUIT);
            if let Some(handle) = self.hook_thread.take() {
                let _ = handle.join();
            }
            self.shutdown_flag.store(true, Ordering::Release);
            self.shutdown_notify.notify_one();
            if let Some(handle) = self.net_thread.take() {
                let _ = handle.join();
            }
            self.engaged.store(false, Ordering::Release);
        }
    }

    impl Drop for EdgeKvmController {
        fn drop(&mut self) {
            self.stop();
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::{KvmEdgeConfig, KvmTuningConfig};

    pub struct EdgeKvmController {
        config: KvmEdgeConfig,
        tuning: KvmTuningConfig,
    }

    impl EdgeKvmController {
        pub fn start<F>(config: KvmEdgeConfig, status_cb: F) -> Result<Self, String>
        where
            F: Fn(String, bool) + Send + Sync + 'static,
        {
            Self::start_with_tuning(config, KvmTuningConfig::default(), status_cb)
        }

        pub fn start_with_tuning<F>(
            _config: KvmEdgeConfig,
            _tuning: KvmTuningConfig,
            _status_cb: F,
        ) -> Result<Self, String>
        where
            F: Fn(String, bool) + Send + Sync + 'static,
        {
            Err("Software KVM edge-crossing is only supported on Windows".to_owned())
        }

        pub fn config(&self) -> &KvmEdgeConfig {
            &self.config
        }

        pub fn tuning(&self) -> KvmTuningConfig {
            self.tuning
        }

        pub fn is_engaged(&self) -> bool {
            false
        }

        pub fn stop(&mut self) {}
    }

    impl Drop for EdgeKvmController {
        fn drop(&mut self) {
            self.stop();
        }
    }
}

pub use platform::EdgeKvmController;

#[cfg(test)]
mod tests {
    use super::*;
    use velox_core::friends::FriendAccess;

    fn rect_1080p() -> ScreenRect {
        ScreenRect::new(0, 0, 1920, 1080)
    }

    #[test]
    fn edge_hit_detection_covers_all_four_edges_and_off() {
        let r = rect_1080p();
        assert!(!KvmEdgeState::is_at_edge(KvmEdge::Off, 0, 500, r));
        assert!(!KvmEdgeState::is_at_edge(KvmEdge::Off, 1919, 500, r));

        assert!(KvmEdgeState::is_at_edge(KvmEdge::Left, 0, 540, r));
        assert!(KvmEdgeState::is_at_edge(KvmEdge::Left, -5, 540, r));
        assert!(!KvmEdgeState::is_at_edge(KvmEdge::Left, 1, 540, r));

        assert!(KvmEdgeState::is_at_edge(KvmEdge::Right, 1919, 540, r));
        assert!(KvmEdgeState::is_at_edge(KvmEdge::Right, 1920, 540, r));
        assert!(!KvmEdgeState::is_at_edge(KvmEdge::Right, 1918, 540, r));

        assert!(KvmEdgeState::is_at_edge(KvmEdge::Top, 960, 0, r));
        assert!(!KvmEdgeState::is_at_edge(KvmEdge::Top, 960, 1, r));

        assert!(KvmEdgeState::is_at_edge(KvmEdge::Bottom, 960, 1079, r));
        assert!(!KvmEdgeState::is_at_edge(KvmEdge::Bottom, 960, 1078, r));
    }

    #[test]
    fn anti_bounce_dwell_prevents_accidental_cross_and_engages_after_80ms() {
        let r = rect_1080p();
        let mut st = KvmEdgeState::new(KvmEdge::Right);
        let t0 = Instant::now();

        // First touch at right edge starts the 80ms dwell timer.
        assert_eq!(st.on_mouse_move(1919, 540, r, t0), EdgeMoveOutcome::StayLocal);
        assert!(!st.is_engaged());

        // Still under 80ms -> must stay local.
        assert_eq!(
            st.on_mouse_move(1919, 540, r, t0 + Duration::from_millis(50)),
            EdgeMoveOutcome::StayLocal
        );
        assert!(!st.is_engaged());

        // Moving away resets the dwell timer completely.
        assert_eq!(
            st.on_mouse_move(1800, 540, r, t0 + Duration::from_millis(60)),
            EdgeMoveOutcome::StayLocal
        );
        let t1 = t0 + Duration::from_millis(70);
        assert_eq!(st.on_mouse_move(1919, 540, r, t1), EdgeMoveOutcome::StayLocal);
        assert_eq!(
            st.on_mouse_move(1919, 540, r, t1 + Duration::from_millis(79)),
            EdgeMoveOutcome::StayLocal
        );

        // At >= 80ms continuous dwell -> engages and enters opposite (left) side!
        let engaged = st.on_mouse_move(1919, 540, r, t1 + EDGE_DWELL_DURATION);
        match engaged {
            EdgeMoveOutcome::Engaged {
                x_norm,
                y_norm,
                anchor_x,
                anchor_y,
            } => {
                assert_eq!(x_norm, REMOTE_ENTRY_INSET_NORM as u16);
                assert!((i32::from(y_norm) - 32_768).abs() < 100);
                assert_eq!((anchor_x, anchor_y), (960, 540));
            }
            other => panic!("expected Engaged, got {other:?}"),
        }
        assert!(st.is_engaged());
    }

    #[test]
    fn normalized_virtual_coords_and_return_edge_work_for_all_four_edges() {
        let r = rect_1080p();
        let t0 = Instant::now();

        // 1. Right edge -> enters remote Left (2048), moving further right advances vx,
        //    moving left past 0 disengages back inside local Right edge.
        let mut st_r = KvmEdgeState::new(KvmEdge::Right);
        st_r.on_mouse_move(1919, 540, r, t0);
        let t_eng = t0 + EDGE_DWELL_DURATION;
        let EdgeMoveOutcome::Engaged { anchor_x, anchor_y, .. } =
            st_r.on_mouse_move(1919, 540, r, t_eng)
        else {
            panic!("expected right-edge engage");
        };
        let t_move = t_eng + Duration::from_millis(40);
        let EdgeMoveOutcome::RemoteMove { x_norm, .. } =
            st_r.on_mouse_move(anchor_x + 100, anchor_y, r, t_move)
        else {
            panic!("expected remote move right");
        };
        assert!(x_norm > REMOTE_ENTRY_INSET_NORM as u16);

        // Pull back far left past vx <= 0 -> disengages with cursor restored just inside right edge.
        let EdgeMoveOutcome::Disengaged { restore_x, restore_y } =
            st_r.on_mouse_move(anchor_x - 300, anchor_y, r, t_move + Duration::from_millis(10))
        else {
            panic!("expected right-edge disengage");
        };
        assert!(!st_r.is_engaged());
        assert_eq!(restore_x, 1919 - LOCAL_REENTRY_INSET_PX);
        assert!((restore_y - 540).abs() <= 2);

        // Post-disengage cooldown blocks instant re-trigger at the edge.
        assert_eq!(
            st_r.on_mouse_move(1919, 540, r, t_move + Duration::from_millis(100)),
            EdgeMoveOutcome::StayLocal
        );

        // 2. Left edge -> enters remote Right (63487), moving right past 65535 disengages.
        let mut st_l = KvmEdgeState::new(KvmEdge::Left);
        st_l.on_mouse_move(0, 270, r, t0);
        let EdgeMoveOutcome::Engaged { x_norm, anchor_x, anchor_y, .. } =
            st_l.on_mouse_move(0, 270, r, t_eng)
        else {
            panic!("expected left-edge engage");
        };
        assert_eq!(x_norm, (65_535.0 - REMOTE_ENTRY_INSET_NORM) as u16);
        let EdgeMoveOutcome::Disengaged { restore_x, .. } =
            st_l.on_mouse_move(anchor_x + 120, anchor_y, r, t_move)
        else {
            panic!("expected left-edge disengage");
        };
        assert_eq!(restore_x, LOCAL_REENTRY_INSET_PX);

        // 3. Top edge -> enters remote Bottom, moving down past 65535 disengages.
        let mut st_t = KvmEdgeState::new(KvmEdge::Top);
        st_t.on_mouse_move(960, 0, r, t0);
        let EdgeMoveOutcome::Engaged { y_norm, anchor_x, anchor_y, .. } =
            st_t.on_mouse_move(960, 0, r, t_eng)
        else {
            panic!("expected top-edge engage");
        };
        assert_eq!(y_norm, (65_535.0 - REMOTE_ENTRY_INSET_NORM) as u16);
        let EdgeMoveOutcome::Disengaged { restore_y, .. } =
            st_t.on_mouse_move(anchor_x, anchor_y + 100, r, t_move)
        else {
            panic!("expected top-edge disengage");
        };
        assert_eq!(restore_y, LOCAL_REENTRY_INSET_PX);

        // 4. Bottom edge -> enters remote Top, moving up past 0 disengages.
        let mut st_b = KvmEdgeState::new(KvmEdge::Bottom);
        st_b.on_mouse_move(960, 1079, r, t0);
        let EdgeMoveOutcome::Engaged { y_norm, anchor_x, anchor_y, .. } =
            st_b.on_mouse_move(960, 1079, r, t_eng)
        else {
            panic!("expected bottom-edge engage");
        };
        assert_eq!(y_norm, REMOTE_ENTRY_INSET_NORM as u16);
        let EdgeMoveOutcome::Disengaged { restore_y, .. } =
            st_b.on_mouse_move(anchor_x, anchor_y - 100, r, t_move)
        else {
            panic!("expected bottom-edge disengage");
        };
        assert_eq!(restore_y, 1079 - LOCAL_REENTRY_INSET_PX);
    }

    #[test]
    fn emergency_triple_esc_and_held_input_release_are_guaranteed() {
        let r = rect_1080p();
        let mut st = KvmEdgeState::new(KvmEdge::Right);
        let t0 = Instant::now();
        st.engage_manual(r, t0);
        assert!(st.is_engaged());

        // Track held Shift key + Left mouse button.
        assert!(!st.is_remote_key_pressed(0x2A, false));
        assert!(!st.is_remote_button_pressed(MouseButton::Left));
        st.track_remote_key(0x2A, false, true);
        st.track_remote_button(MouseButton::Left, true);
        assert!(st.is_remote_key_pressed(0x2A, false));
        assert!(st.is_remote_button_pressed(MouseButton::Left));

        // Holding Esc down (auto-repeat without key-up) must NOT false-trigger.
        assert!(!st.record_esc_key(true, t0));
        assert!(!st.record_esc_key(true, t0 + Duration::from_millis(50)));
        assert!(!st.record_esc_key(true, t0 + Duration::from_millis(100)));
        assert!(!st.record_esc_key(false, t0 + Duration::from_millis(120)));

        // Press #2 and #3 within 1 second -> triggers emergency escape!
        assert!(!st.record_esc_key(true, t0 + Duration::from_millis(250)));
        assert!(!st.record_esc_key(false, t0 + Duration::from_millis(300)));
        assert!(st.record_esc_key(true, t0 + Duration::from_millis(500)));

        let ((rx, ry), releases) = st.force_disengage(r, t0 + Duration::from_millis(500));
        assert!(!st.is_engaged());
        assert_eq!(rx, 1919 - LOCAL_REENTRY_INSET_PX);
        assert!((ry - 540).abs() <= 2);
        assert_eq!(releases.len(), 2);
        assert!(releases.contains(&InputEvent::MouseButton {
            button: MouseButton::Left,
            pressed: false,
        }));
        assert!(releases.contains(&InputEvent::Key {
            scan_code: 0x2A,
            extended: false,
            pressed: false,
        }));

        // Slow presses spread > 1s apart must NOT trigger emergency escape.
        let t_slow = t0 + Duration::from_secs(5);
        assert!(!st.record_esc_key(false, t_slow));
        assert!(!st.record_esc_key(true, t_slow));
        assert!(!st.record_esc_key(false, t_slow + Duration::from_millis(50)));
        assert!(!st.record_esc_key(true, t_slow + Duration::from_millis(600)));
        assert!(!st.record_esc_key(false, t_slow + Duration::from_millis(650)));
        assert!(!st.record_esc_key(true, t_slow + Duration::from_millis(1200)));
    }

    #[test]
    fn ordered_kvm_candidates_prioritize_lan_then_tailscale_then_public() {
        let friend = FriendEntry {
            velox_id: "VLX-0123-4567".to_owned(),
            user_tag: None,
            name: "WorkPC".to_owned(),
            cert_sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                .to_owned(),
            friend_secret: "ABCD-EFGH-IJKL-MNOP".to_owned(),
            access: FriendAccess::Unattended,
            os: "windows".to_owned(),
            port: 47984,
            lan_ip: Some("192.168.1.42".to_owned()),
            public_endpoint: Some("203.0.113.10:47984".to_owned()),
            tailscale_ip: Some("100.70.10.20".to_owned()),
            signaling_server: None,
            mac_address: None,
            inbox_pubkey: None,
        };
        let ordered = ordered_kvm_candidate_addrs(&friend);
        assert_eq!(ordered.len(), 3);
        assert_eq!(ordered[0].0, "LAN");
        assert_eq!(ordered[1].0, "Tailscale");
        assert_eq!(ordered[2].0, "Pubblico");
    }

    #[test]
    fn modifier_tracker_supports_ctrl_alt_s_and_excludes_italian_altgr() {
        let mut m = KvmModifierState::default();
        assert!(!m.is_ctrl_alt_hotkey_held());

        // Italian AltGr: synthetic VK_LCONTROL + extended VK_RMENU -> MUST NOT trigger Ctrl+Alt+S!
        m.on_key(KvmModifierState::VK_LCONTROL, false, true);
        m.on_key(KvmModifierState::VK_RMENU, true, true);
        assert!(!m.is_ctrl_alt_hotkey_held());
        m.on_key(KvmModifierState::VK_LCONTROL, false, false);
        m.on_key(KvmModifierState::VK_RMENU, true, false);
        assert!(!m.is_ctrl_alt_hotkey_held());

        // Real LCtrl + LAlt -> triggers Ctrl+Alt+S (even while engaged/swallowed).
        m.on_key(KvmModifierState::VK_LCONTROL, false, true);
        m.on_key(KvmModifierState::VK_LMENU, false, true);
        assert!(m.is_ctrl_alt_hotkey_held());
        m.on_key(KvmModifierState::VK_LMENU, false, false);
        assert!(!m.is_ctrl_alt_hotkey_held());
        m.on_key(KvmModifierState::VK_LCONTROL, false, false);

        // RCtrl + LAlt and RCtrl + RAlt both trigger cleanly.
        m.on_key(KvmModifierState::VK_RCONTROL, true, true);
        m.on_key(KvmModifierState::VK_LMENU, false, true);
        assert!(m.is_ctrl_alt_hotkey_held());
        m.on_key(KvmModifierState::VK_LMENU, false, false);
        m.on_key(KvmModifierState::VK_RMENU, true, true);
        assert!(m.is_ctrl_alt_hotkey_held());
        m.on_key(KvmModifierState::VK_RCONTROL, true, false);
        assert!(!m.is_ctrl_alt_hotkey_held());
    }

    #[test]
    fn multi_monitor_outer_edges_prevent_false_crossings_and_verify_set_cursor_pos() {
        let primary = ScreenRect::new(0, 0, 1920, 1080);
        // Monitor 2 on the right (1920..3840).
        let virtual_desktop = ScreenRect::new(0, 0, 3840, 1080);
        let mut st = KvmEdgeState::new(KvmEdge::Right);
        let t0 = Instant::now();

        // Moving to x=1919 (bezel between Monitor 1 & Monitor 2) MUST NEVER trigger KVM!
        assert_eq!(
            st.on_mouse_move_multi(1919, 540, virtual_desktop, primary, t0, |_, _| true),
            EdgeMoveOutcome::StayLocal
        );
        assert_eq!(
            st.on_mouse_move_multi(
                1919,
                540,
                virtual_desktop,
                primary,
                t0 + EDGE_DWELL_DURATION,
                |_, _| true
            ),
            EdgeMoveOutcome::StayLocal
        );
        assert!(!st.is_engaged());

        // Outer right edge (x=3839) with failing `SetCursorPos` (UIPI/secure desktop):
        // MUST stay unengaged and not swallow events!
        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(
            st.on_mouse_move_multi(3839, 540, virtual_desktop, primary, t1, |_, _| false),
            EdgeMoveOutcome::StayLocal
        );
        assert_eq!(
            st.on_mouse_move_multi(
                3839,
                540,
                virtual_desktop,
                primary,
                t1 + EDGE_DWELL_DURATION,
                |_, _| false
            ),
            EdgeMoveOutcome::StayLocal
        );
        assert!(!st.is_engaged());

        // Manual engage also refuses to engage if `SetCursorPos` fails.
        assert!(st
            .try_engage_manual(&[primary], primary, t1 + Duration::from_secs(1), |_, _| false)
            .is_none());
        assert!(!st.is_engaged());

        // After cooldown, outer right edge with successful `SetCursorPos` engages with anchor
        // strictly at primary monitor center (960, 540), NOT the bezel (1920, 540)!
        let t2 = t1 + Duration::from_secs(2);
        let mut parked_at = None;
        assert_eq!(
            st.on_mouse_move_multi(3839, 540, virtual_desktop, primary, t2, |_, _| true),
            EdgeMoveOutcome::StayLocal
        );
        let outcome = st.on_mouse_move_multi(
            3839,
            540,
            virtual_desktop,
            primary,
            t2 + EDGE_DWELL_DURATION,
            |ax, ay| {
                parked_at = Some((ax, ay));
                true
            },
        );
        match outcome {
            EdgeMoveOutcome::Engaged {
                anchor_x, anchor_y, ..
            } => {
                assert_eq!((anchor_x, anchor_y), (960, 540));
                assert_eq!(parked_at, Some((960, 540)));
            }
            other => panic!("expected Engaged, got {other:?}"),
        }
        assert!(st.is_engaged());
    }

    #[test]
    fn coalesced_mouse_packing_and_utf8_safe_client_name_truncation() {
        for &(x, y) in &[(0u16, 0u16), (65_535, 65_535), (12_345, 54_321), (32_768, 1)] {
            assert_eq!(unpack_mouse_abs(pack_mouse_abs(x, y)), (x, y));
        }

        // Long non-ASCII COMPUTERNAME (multi-byte UTF-8) must truncate cleanly without panicking.
        let non_ascii_host = "PC-Ufficio-ÈÈÈÈÈÈÈÈÈÈÈÈÈÈÈÈÈÈÈÈÈÈÈÈÈÈÈÈÈÈÈÈ-🖥️🚀";
        let label = format_kvm_client_name(non_ascii_host);
        assert!(label.len() <= 60);
        assert!(std::str::from_utf8(label.as_bytes()).is_ok());
        assert_eq!(format_kvm_client_name("   "), "Windows-PC (KVM)");
    }

    #[test]
    fn outer_desktop_edge_dual_monitor_horizontal_vertical_and_offset() {
        // 1. Dual-monitor horizontal: Monitor 0 (0..1920, 0..1080) + Monitor 1 (1920..3840, 0..1080).
        let horiz = [
            ScreenRect::new(0, 0, 1920, 1080),
            ScreenRect::new(1920, 0, 3840, 1080),
        ];
        // Internal bezel between Mon 0 & Mon 1 MUST return None on both sides!
        assert_eq!(
            outer_desktop_edge_cross_allowed(&horiz, 1919, 540, KvmEdge::Right),
            None
        );
        assert_eq!(
            outer_desktop_edge_cross_allowed(&horiz, 1920, 540, KvmEdge::Left),
            None
        );
        // Interior pixels MUST return None.
        assert_eq!(
            outer_desktop_edge_cross_allowed(&horiz, 500, 540, KvmEdge::Right),
            None
        );
        // True outer right edge on Monitor 1 -> Some((1, norm_y)).
        let (idx_r, norm_r) =
            outer_desktop_edge_cross_allowed(&horiz, 3839, 540, KvmEdge::Right)
                .expect("outer right on monitor 1");
        assert_eq!(idx_r, 1);
        assert!((i32::from(norm_r) - 32_768).abs() < 100);
        // Exact top/bottom corners along outer right -> 0 and 65535.
        assert_eq!(
            outer_desktop_edge_cross_allowed(&horiz, 3839, 0, KvmEdge::Right),
            Some((1, 0))
        );
        assert_eq!(
            outer_desktop_edge_cross_allowed(&horiz, 3839, 1079, KvmEdge::Right),
            Some((1, 65_535))
        );
        // True outer left edge on Monitor 0 -> Some((0, norm_y)).
        assert_eq!(
            outer_desktop_edge_cross_allowed(&horiz, 0, 0, KvmEdge::Left),
            Some((0, 0))
        );
        assert_eq!(
            outer_desktop_edge_cross_allowed(&horiz, 0, 1079, KvmEdge::Left),
            Some((0, 65_535))
        );
        // Top/Bottom outer edges work on BOTH monitors with per-monitor norm_x!
        let (idx_top1, norm_top1) =
            outer_desktop_edge_cross_allowed(&horiz, 2880, 0, KvmEdge::Top)
                .expect("outer top on monitor 1");
        assert_eq!(idx_top1, 1);
        assert!((i32::from(norm_top1) - 32_768).abs() < 100);

        // 2. Dual-monitor vertical: Monitor 0 (0..1920, 0..1080), Monitor 1 above (0..1920, -1080..0).
        let vert = [
            ScreenRect::new(0, 0, 1920, 1080),
            ScreenRect::new(0, -1080, 1920, 0),
        ];
        // Internal horizontal bezel MUST return None!
        assert_eq!(
            outer_desktop_edge_cross_allowed(&vert, 960, 0, KvmEdge::Top),
            None
        );
        assert_eq!(
            outer_desktop_edge_cross_allowed(&vert, 960, -1, KvmEdge::Bottom),
            None
        );
        // Outer top on Monitor 1 -> Some((1, norm_x)).
        let (idx_vt, norm_vt) =
            outer_desktop_edge_cross_allowed(&vert, 960, -1080, KvmEdge::Top)
                .expect("outer top on upper monitor");
        assert_eq!(idx_vt, 1);
        assert!((i32::from(norm_vt) - 32_768).abs() < 100);
        // Outer bottom on Monitor 0 -> Some((0, norm_x)).
        assert_eq!(
            outer_desktop_edge_cross_allowed(&vert, 0, 1079, KvmEdge::Bottom),
            Some((0, 0))
        );
        assert_eq!(
            outer_desktop_edge_cross_allowed(&vert, 1919, 1079, KvmEdge::Bottom),
            Some((0, 65_535))
        );

        // 3. Offset monitors: Monitor 0 (0..1920, 0..1080), Monitor 1 (1920..3840, 400..1480).
        let offset = [
            ScreenRect::new(0, 0, 1920, 1080),
            ScreenRect::new(1920, 400, 3840, 1480),
        ];
        // Shared bezel band y=400..1079 MUST NOT trigger KVM!
        assert_eq!(
            outer_desktop_edge_cross_allowed(&offset, 1919, 600, KvmEdge::Right),
            None
        );
        assert_eq!(
            outer_desktop_edge_cross_allowed(&offset, 1920, 600, KvmEdge::Left),
            None
        );
        // Non-overlapping outer segment on Mon 0 right (y=100 < 400) IS a real outer edge.
        let (idx_off0, norm_off0) =
            outer_desktop_edge_cross_allowed(&offset, 1919, 100, KvmEdge::Right)
                .expect("exposed outer right on monitor 0");
        assert_eq!(idx_off0, 0);
        assert!(norm_off0 < 10_000);
        // Outer right edge on offset Monitor 1 computes norm_pos strictly relative to Monitor 1's 400..1480 span!
        assert_eq!(
            outer_desktop_edge_cross_allowed(&offset, 3839, 400, KvmEdge::Right),
            Some((1, 0))
        );
        assert_eq!(
            outer_desktop_edge_cross_allowed(&offset, 3839, 1479, KvmEdge::Right),
            Some((1, 65_535))
        );
        let (idx_off1_mid, norm_off1_mid) =
            outer_desktop_edge_cross_allowed(&offset, 3839, 940, KvmEdge::Right)
                .expect("mid right on offset monitor 1");
        assert_eq!(idx_off1_mid, 1);
        assert!((i32::from(norm_off1_mid) - 32_768).abs() < 100);

        // Full KvmEdgeState::on_mouse_move_monitors flow on offset topology:
        // internal bezel stays local; outer edge on Monitor 1 engages and restores onto Monitor 1!
        let mut st = KvmEdgeState::new(KvmEdge::Right);
        let t0 = Instant::now();
        assert_eq!(
            st.on_mouse_move_monitors(1919, 600, &offset, offset[0], t0, |_, _| true),
            EdgeMoveOutcome::StayLocal
        );
        assert_eq!(
            st.on_mouse_move_monitors(
                1919,
                600,
                &offset,
                offset[0],
                t0 + EDGE_DWELL_DURATION,
                |_, _| true
            ),
            EdgeMoveOutcome::StayLocal
        );
        assert!(!st.is_engaged());

        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(
            st.on_mouse_move_monitors(3839, 940, &offset, offset[0], t1, |_, _| true),
            EdgeMoveOutcome::StayLocal
        );
        let EdgeMoveOutcome::Engaged {
            anchor_x, anchor_y, ..
        } = st.on_mouse_move_monitors(
            3839,
            940,
            &offset,
            offset[0],
            t1 + EDGE_DWELL_DURATION,
            |_, _| true,
        )
        else {
            panic!("expected monitor 1 outer-edge engage");
        };
        assert_eq!(st.active_display_index(), 1);
        assert!((i32::from(st.last_edge_norm_pos()) - 32_768).abs() < 100);

        let EdgeMoveOutcome::Disengaged {
            restore_x,
            restore_y,
        } = st.on_mouse_move_monitors(
            anchor_x - 300,
            anchor_y,
            &offset,
            offset[0],
            t1 + EDGE_DWELL_DURATION + Duration::from_millis(40),
            |_, _| true,
        )
        else {
            panic!("expected disengage back onto monitor 1");
        };
        assert_eq!(restore_x, 3839 - LOCAL_REENTRY_INSET_PX);
        assert!((restore_y - 940).abs() <= 2);
    }

    #[test]
    fn tuning_edge_resistance_zero_is_instant_and_custom_delay_is_enforced() {
        let r = rect_1080p();
        let monitors = [r];
        let t0 = Instant::now();

        // Default tuning matches 80ms / 250ms / jump enabled.
        let def = KvmTuningConfig::default();
        assert_eq!(def.edge_resistance_ms, 80);
        assert_eq!(def.arrival_guard_ms, 250);
        assert!(def.jump_hotkey_enabled);

        // 0ms edge resistance crosses INSTANTLY on the very first touch (single + multi monitor).
        let instant_tuning = KvmTuningConfig {
            edge_resistance_ms: 0,
            arrival_guard_ms: 250,
            jump_hotkey_enabled: true,
        };
        let mut st_instant = KvmEdgeState::new_with_tuning(KvmEdge::Right, instant_tuning);
        assert_eq!(st_instant.tuning(), instant_tuning);
        assert!(matches!(
            st_instant.on_mouse_move(1919, 540, r, t0),
            EdgeMoveOutcome::Engaged { .. }
        ));
        assert!(st_instant.is_engaged());

        let mut st_instant_mon = KvmEdgeState::new_with_tuning(KvmEdge::Left, instant_tuning);
        assert!(matches!(
            st_instant_mon.on_mouse_move_monitors(0, 540, &monitors, r, t0, |_, _| true),
            EdgeMoveOutcome::Engaged { .. }
        ));
        assert!(st_instant_mon.is_engaged());

        // Custom 180ms edge resistance must NOT cross at 179ms, and MUST cross at 180ms.
        let slow_tuning = KvmTuningConfig {
            edge_resistance_ms: 180,
            arrival_guard_ms: 250,
            jump_hotkey_enabled: true,
        };
        let mut st_slow = KvmEdgeState::new_with_tuning(KvmEdge::Right, slow_tuning);
        assert_eq!(
            st_slow.on_mouse_move_monitors(1919, 540, &monitors, r, t0, |_, _| true),
            EdgeMoveOutcome::StayLocal
        );
        assert_eq!(
            st_slow.on_mouse_move_monitors(
                1919,
                540,
                &monitors,
                r,
                t0 + Duration::from_millis(179),
                |_, _| true
            ),
            EdgeMoveOutcome::StayLocal
        );
        assert!(!st_slow.is_engaged());
        assert!(matches!(
            st_slow.on_mouse_move_monitors(
                1919,
                540,
                &monitors,
                r,
                t0 + Duration::from_millis(180),
                |_, _| true
            ),
            EdgeMoveOutcome::Engaged { .. }
        ));
        assert!(st_slow.is_engaged());
    }

    #[test]
    fn tuning_arrival_guard_blocks_bounce_back_for_exact_duration() {
        let r = rect_1080p();
        let monitors = [r];
        let t0 = Instant::now();

        // 0ms edge resistance + 400ms arrival guard isolates arrival guard precisely.
        let tuning = KvmTuningConfig {
            edge_resistance_ms: 0,
            arrival_guard_ms: 400,
            jump_hotkey_enabled: true,
        };
        let mut st = KvmEdgeState::new_with_tuning(KvmEdge::Right, tuning);
        let EdgeMoveOutcome::Engaged {
            anchor_x, anchor_y, ..
        } = st.on_mouse_move_monitors(1919, 540, &monitors, r, t0, |_, _| true)
        else {
            panic!("expected instant engage");
        };

        // Return from remote peer across entry edge at t_ret.
        let t_ret = t0 + Duration::from_millis(50);
        assert!(matches!(
            st.on_mouse_move_monitors(anchor_x - 300, anchor_y, &monitors, r, t_ret, |_, _| true),
            EdgeMoveOutcome::Disengaged { .. }
        ));
        assert!(!st.is_engaged());

        // Inside arrival guard (399ms) -> MUST ignore edge re-crossing (no bounce-back!).
        assert_eq!(
            st.on_mouse_move_monitors(
                1919,
                540,
                &monitors,
                r,
                t_ret + Duration::from_millis(100),
                |_, _| true
            ),
            EdgeMoveOutcome::StayLocal
        );
        assert_eq!(
            st.on_mouse_move_monitors(
                1919,
                540,
                &monitors,
                r,
                t_ret + Duration::from_millis(399),
                |_, _| true
            ),
            EdgeMoveOutcome::StayLocal
        );
        assert!(!st.is_engaged());

        // At exact arrival guard expiry (400ms) -> re-crossing is allowed again!
        assert!(matches!(
            st.on_mouse_move_monitors(
                1919,
                540,
                &monitors,
                r,
                t_ret + Duration::from_millis(400),
                |_, _| true
            ),
            EdgeMoveOutcome::Engaged { .. }
        ));
        assert!(st.is_engaged());

        // Arrival guard 0ms allows immediate re-crossing after force_disengage.
        let mut st_zero = KvmEdgeState::new_with_tuning(
            KvmEdge::Right,
            KvmTuningConfig {
                edge_resistance_ms: 0,
                arrival_guard_ms: 0,
                jump_hotkey_enabled: true,
            },
        );
        st_zero.engage_manual(r, t0);
        let _ = st_zero.force_disengage(r, t0 + Duration::from_millis(10));
        assert!(matches!(
            st_zero.on_mouse_move(1919, 540, r, t0 + Duration::from_millis(10)),
            EdgeMoveOutcome::Engaged { .. }
        ));
    }

    #[test]
    fn jump_hotkey_ctrl_alt_j_engages_without_edge_and_excludes_altgr() {
        let r = rect_1080p();
        let monitors = [r];
        let t0 = Instant::now();
        let mut mods = KvmModifierState::default();

        // Italian AltGr (LCtrl + extended RAlt) + J MUST NOT trigger Jump-to-Peer!
        mods.on_key(KvmModifierState::VK_LCONTROL, false, true);
        mods.on_key(KvmModifierState::VK_RMENU, true, true);
        assert!(!mods.is_jump_to_peer_hotkey(KvmModifierState::VK_J, true));
        let mut st = KvmEdgeState::new_with_tuning(KvmEdge::Right, KvmTuningConfig::default());
        assert!(st
            .try_jump_hotkey_engage(&mods, KvmModifierState::VK_J, &monitors, r, t0, |_, _| true)
            .is_none());
        assert!(!st.is_engaged());
        mods.on_key(KvmModifierState::VK_RMENU, true, false);

        // Real LCtrl + LAlt + J engages immediately without touching any screen edge!
        mods.on_key(KvmModifierState::VK_LMENU, false, true);
        assert!(mods.is_jump_to_peer_hotkey(KvmModifierState::VK_J, true));
        assert!(!mods.is_jump_to_peer_hotkey(KvmModifierState::VK_J, false));
        assert!(!mods.is_jump_to_peer_hotkey(b'K' as u16, true));

        // Disabled via tuning -> must NOT engage.
        let mut st_disabled = KvmEdgeState::new_with_tuning(
            KvmEdge::Right,
            KvmTuningConfig {
                jump_hotkey_enabled: false,
                ..KvmTuningConfig::default()
            },
        );
        assert!(st_disabled
            .try_jump_hotkey_engage(&mods, KvmModifierState::VK_J, &monitors, r, t0, |_, _| true)
            .is_none());
        assert!(!st_disabled.is_engaged());

        // If SetCursorPos fails (UIPI/secure desktop), must NOT engage.
        assert!(st
            .try_jump_hotkey_engage(&mods, KvmModifierState::VK_J, &monitors, r, t0, |_, _| false)
            .is_none());
        assert!(!st.is_engaged());

        // Successful Ctrl+Alt+J engages centered on remote peer and parks cursor at primary center.
        let jumped =
            st.try_jump_hotkey_engage(&mods, KvmModifierState::VK_J, &monitors, r, t0, |_, _| true);
        assert_eq!(jumped, Some((32_768, 32_768, 960, 540)));
        assert!(st.is_engaged());

        // Calling again while already engaged returns None (no double-engage).
        assert!(st
            .try_jump_hotkey_engage(
                &mods,
                KvmModifierState::VK_J,
                &monitors,
                r,
                t0 + Duration::from_millis(50),
                |_, _| true
            )
            .is_none());

        // Disengage (arming arrival guard) -> Ctrl+Alt+J can still jump immediately bypassing arrival guard!
        let t_dis = t0 + Duration::from_millis(100);
        let _ = st.force_disengage(r, t_dis);
        assert!(!st.is_engaged());
        let jumped_again = st.try_jump_hotkey_engage(
            &mods,
            KvmModifierState::VK_J,
            &monitors,
            r,
            t_dis + Duration::from_millis(20),
            |_, _| true,
        );
        assert_eq!(jumped_again, Some((32_768, 32_768, 960, 540)));
        assert!(st.is_engaged());
    }

    #[test]
    fn held_ctrl_alt_j_auto_repeat_never_leaks_to_pressed_keys_or_swallows_keyup() {
        const SC_LCTRL: u16 = 0x1D;
        const SC_LALT: u16 = 0x38;
        const SC_C: u16 = 0x2E;

        let r = rect_1080p();
        let monitors = [r];
        let t0 = Instant::now();
        let mut mods = KvmModifierState::default();
        let mut st = KvmEdgeState::new_with_tuning(KvmEdge::Right, KvmTuningConfig::default());

        // 1. Disengaged: user physically holds LCtrl + LAlt -> tracked in locally_held_keys & passed locally.
        mods.on_key(KvmModifierState::VK_LCONTROL, false, true);
        assert_eq!(
            st.process_key_event(SC_LCTRL, false, true),
            KvmKeyDecision::PassLocal
        );
        mods.on_key(KvmModifierState::VK_LMENU, false, true);
        assert_eq!(
            st.process_key_event(SC_LALT, false, true),
            KvmKeyDecision::PassLocal
        );
        assert!(st.is_locally_held_key(SC_LCTRL, false));
        assert!(st.is_locally_held_key(SC_LALT, false));

        // 2. User presses J -> Ctrl+Alt+J engages KVM immediately!
        assert!(st
            .try_jump_hotkey_engage(&mods, KvmModifierState::VK_J, &monitors, r, t0, |_, _| true)
            .is_some());
        assert!(st.is_engaged());

        // 3. User keeps fingers on Ctrl+Alt for ~300ms -> Windows fires repeated KEYDOWN events.
        //    Auto-repeats MUST be swallowed/ignored and MUST NEVER leak into remote `pressed_keys`!
        for _ in 0..8 {
            assert_eq!(
                st.process_key_event(SC_LCTRL, false, true),
                KvmKeyDecision::SwallowIgnore
            );
            assert_eq!(
                st.process_key_event(SC_LALT, false, true),
                KvmKeyDecision::SwallowIgnore
            );
            assert!(!st.is_remote_key_pressed(SC_LCTRL, false));
            assert!(!st.is_remote_key_pressed(SC_LALT, false));
        }

        // 4. User physically lifts LAlt and LCtrl -> MUST NOT be swallowed (`PassLocal` / CallNextHookEx)
        //    so local Windows receives both key-ups cleanly, and `locally_held_keys` clears them!
        mods.on_key(KvmModifierState::VK_LMENU, false, false);
        assert_eq!(
            st.process_key_event(SC_LALT, false, false),
            KvmKeyDecision::PassLocal
        );
        mods.on_key(KvmModifierState::VK_LCONTROL, false, false);
        assert_eq!(
            st.process_key_event(SC_LCTRL, false, false),
            KvmKeyDecision::PassLocal
        );
        assert!(!st.is_locally_held_key(SC_LALT, false));
        assert!(!st.is_locally_held_key(SC_LCTRL, false));
        assert!(!st.is_remote_key_pressed(SC_LALT, false));
        assert!(!st.is_remote_key_pressed(SC_LCTRL, false));

        // 5. Fresh Ctrl+C pressed while engaged MUST forward cleanly to the remote PC.
        assert_eq!(
            st.process_key_event(SC_LCTRL, false, true),
            KvmKeyDecision::ForwardRemote
        );
        assert!(st.is_remote_key_pressed(SC_LCTRL, false));
        assert_eq!(
            st.process_key_event(SC_C, false, true),
            KvmKeyDecision::ForwardRemote
        );
        assert_eq!(
            st.process_key_event(SC_C, false, false),
            KvmKeyDecision::ForwardRemote
        );
        assert_eq!(
            st.process_key_event(SC_LCTRL, false, false),
            KvmKeyDecision::ForwardRemote
        );
        assert!(!st.is_remote_key_pressed(SC_LCTRL, false));

        // 6. Disengaging while another key is locally held preserves tracking so release still works.
        let _ = st.force_disengage(r, t0 + Duration::from_millis(400));
        assert_eq!(
            st.process_key_event(SC_LCTRL, false, true),
            KvmKeyDecision::PassLocal
        );
        assert!(st.is_locally_held_key(SC_LCTRL, false));
        assert_eq!(
            st.process_key_event(SC_LCTRL, false, false),
            KvmKeyDecision::PassLocal
        );
        assert!(!st.is_locally_held_key(SC_LCTRL, false));
    }

    #[test]
    fn jump_hotkey_multi_monitor_restores_cursor_to_outer_desktop_edge() {
        let primary = ScreenRect::new(0, 0, 1920, 1080);
        // Monitor 1 to the right and vertically offset (1920..3840, 400..1480).
        let right_mon = ScreenRect::new(1920, 400, 3840, 1480);
        // Monitor 2 to the left (-2560..0, 0..1440).
        let left_mon = ScreenRect::new(-2560, 0, 0, 1440);
        // Monitor 3 above primary (0..1920, -1080..0).
        let top_mon = ScreenRect::new(0, -1080, 1920, 0);
        let monitors = [primary, right_mon, left_mon, top_mon];

        let t0 = Instant::now();
        let mut mods = KvmModifierState::default();
        mods.on_key(KvmModifierState::VK_LCONTROL, false, true);
        mods.on_key(KvmModifierState::VK_LMENU, false, true);

        // 1. KvmEdge::Right -> Ctrl+Alt+J owns Monitor 1 (outer right 3840), NOT primary bezel 1920!
        let mut st_r = KvmEdgeState::new_with_tuning(KvmEdge::Right, KvmTuningConfig::default());
        let jumped = st_r.try_jump_hotkey_engage(
            &mods,
            KvmModifierState::VK_J,
            &monitors,
            primary,
            t0,
            |_, _| true,
        );
        assert_eq!(jumped, Some((32_768, 32_768, 960, 540)));
        assert_eq!(st_r.active_display_index(), 1);
        assert_eq!(st_r.active_entry_rect(), Some(right_mon));

        // Force disengage (Ctrl+Alt+S / Esc×3) restores strictly inside Monitor 1's outer right edge!
        let ((rx, ry), _) = st_r.force_disengage(primary, t0 + Duration::from_millis(50));
        assert_eq!(rx, 3839 - LOCAL_REENTRY_INSET_PX);
        assert!((ry - 940).abs() <= 2);
        assert!(right_mon.contains_point(rx, ry));

        // Return-edge disengage via mouse move also restores onto Monitor 1's outer right edge!
        let t1 = t0 + Duration::from_millis(100);
        assert!(st_r
            .try_jump_hotkey_engage(
                &mods,
                KvmModifierState::VK_J,
                &monitors,
                primary,
                t1,
                |_, _| true
            )
            .is_some());
        let EdgeMoveOutcome::Disengaged {
            restore_x,
            restore_y,
        } = st_r.on_mouse_move_monitors(
            960 - 1500,
            540,
            &monitors,
            primary,
            t1 + Duration::from_millis(40),
            |_, _| true,
        )
        else {
            panic!("expected return-edge disengage");
        };
        assert_eq!(restore_x, 3839 - LOCAL_REENTRY_INSET_PX);
        assert!((restore_y - 940).abs() <= 2);

        // 2. KvmEdge::Left -> owns Monitor 2 (-2560..0), NOT primary bezel 0!
        let mut st_l = KvmEdgeState::new_with_tuning(KvmEdge::Left, KvmTuningConfig::default());
        assert!(st_l
            .try_jump_hotkey_engage(
                &mods,
                KvmModifierState::VK_J,
                &monitors,
                primary,
                t0,
                |_, _| true
            )
            .is_some());
        assert_eq!(st_l.active_display_index(), 2);
        let ((lx, ly), _) = st_l.force_disengage(primary, t0 + Duration::from_millis(50));
        assert_eq!(lx, -2560 + LOCAL_REENTRY_INSET_PX);
        assert!((ly - 720).abs() <= 2);
        assert!(left_mon.contains_point(lx, ly));

        // 3. KvmEdge::Top -> owns Monitor 3 (top = -1080), NOT primary top bezel 0!
        let mut st_t = KvmEdgeState::new_with_tuning(KvmEdge::Top, KvmTuningConfig::default());
        assert!(st_t
            .try_engage_manual(&monitors, primary, t0, |_, _| true)
            .is_some());
        assert_eq!(st_t.active_display_index(), 3);
        let ((tx, ty), _) = st_t.force_disengage(primary, t0 + Duration::from_millis(50));
        assert!((tx - 960).abs() <= 2);
        assert_eq!(ty, -1080 + LOCAL_REENTRY_INSET_PX);
        assert!(top_mon.contains_point(tx, ty));

        // 4. KvmEdge::Bottom -> owns Monitor 1 (bottom = 1480 > 1440 > 1080)!
        let mut st_b = KvmEdgeState::new_with_tuning(KvmEdge::Bottom, KvmTuningConfig::default());
        assert!(st_b
            .try_jump_hotkey_engage(
                &mods,
                KvmModifierState::VK_J,
                &monitors,
                primary,
                t0,
                |_, _| true
            )
            .is_some());
        assert_eq!(st_b.active_display_index(), 1);
        let ((bx, by), _) = st_b.force_disengage(primary, t0 + Duration::from_millis(50));
        assert!((bx - 2880).abs() <= 2);
        assert_eq!(by, 1479 - LOCAL_REENTRY_INSET_PX);
        assert!(right_mon.contains_point(bx, by));
    }

    #[test]
    fn staged_kvm_flick_queue_enforces_dedup_caps_ttl_security_and_drain_lifecycle() {
        clear_kvm_flick_files();
        assert!(!has_queued_kvm_flick_files());
        assert!(take_kvm_flick_files().is_empty());

        // 1. Forbidden sensitive files (.aws/credentials, .ssh/id_rsa, ProgramData/Velox),
        //    UNC/ADS/traversal paths, and NUL/empty paths are filtered out; duplicates collapse.
        let t0 = Instant::now();
        let accepted = queue_kvm_flick_files_at(
            vec![
                PathBuf::from(r"C:\Users\Alice\Documents\Report.pdf"),
                PathBuf::from(r"c:\users\alice\documents\report.pdf"), // duplicate (case-insensitive)
                PathBuf::from(r"C:\Users\Alice\.aws\credentials"),     // forbidden sensitive
                PathBuf::from(r"C:\Users\Alice\.ssh\id_rsa"),          // forbidden sensitive
                PathBuf::from(r"C:\ProgramData\Velox\settings.json"),  // forbidden sensitive
                PathBuf::from(r"\\evil-smb\share\leak.txt"),           // UNC blocked
                PathBuf::from(r"C:\Users\Alice\file.txt:ads"),         // NTFS ADS blocked
                PathBuf::from(r"C:\Users\Alice\..\Bob\secret.txt"),    // ParentDir traversal blocked
                PathBuf::from(""),                                     // empty
                PathBuf::from("C:\\bad\0path.txt"),                    // NUL byte
                PathBuf::from(r"C:\Users\Alice\Pictures\Slide.png"),
            ],
            t0,
        );
        assert_eq!(accepted, 2);
        assert!(has_queued_kvm_flick_files());

        // 2. Taking within TTL drains once and empties the queue.
        let taken = take_kvm_flick_files_at(t0 + Duration::from_secs(5));
        assert_eq!(
            taken,
            vec![
                PathBuf::from(r"C:\Users\Alice\Documents\Report.pdf"),
                PathBuf::from(r"C:\Users\Alice\Pictures\Slide.png"),
            ]
        );
        assert!(take_kvm_flick_files_at(t0 + Duration::from_secs(5)).is_empty());

        // 3. Cap enforcement (`MAX_KVM_FLICK_FILES == 16`) and TTL expiration (`> 30s`).
        let many: Vec<PathBuf> = (0..24)
            .map(|i| PathBuf::from(format!(r"C:\Users\Alice\Drop\item_{i}.zip")))
            .collect();
        assert_eq!(queue_kvm_flick_files_at(many, t0), MAX_KVM_FLICK_FILES);
        let expired = take_kvm_flick_files_at(t0 + KVM_STAGED_FLICK_TTL + Duration::from_millis(1));
        assert!(expired.is_empty(), "expired staged flick queue must return empty");

        // 4. `capture_dragged_or_clipboard_files_for_flick` never drains or panics when idle.
        #[cfg(windows)]
        {
            let _ = queue_kvm_flick_files_at(
                vec![PathBuf::from(r"C:\Users\Alice\Desktop\demo.txt")],
                Instant::now(),
            );
            let (no_drag, from_staged) = platform::capture_flick_files_for_edge_cross(false);
            assert!(no_drag.is_empty());
            assert!(!from_staged);
            // Queue remains intact because `lbutton_held == false`, and drains when `true`!
            let (dragged, from_staged_drag) = platform::capture_flick_files_for_edge_cross(true);
            assert_eq!(dragged, vec![PathBuf::from(r"C:\Users\Alice\Desktop\demo.txt")]);
            assert!(from_staged_drag);
        }
        clear_kvm_flick_files();
    }
}
