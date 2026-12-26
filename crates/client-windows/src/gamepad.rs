//! Native Windows XInput gamepad passthrough (120 Hz polling + rumble feedback).
//!
//! Dynamically loads `xinput1_4.dll` (falling back to `xinput9_1_0.dll`) via Win32
//! `LoadLibraryExW(..., LOAD_LIBRARY_SEARCH_SYSTEM32)` to prevent DLL search-order hijacking,
//! with strict RAII `FreeLibrary` cleanup on `Drop` so machines without XInput never crash.
//! Polls controller slots `0..4`, emits `GamepadState` datagrams only on state changes, resets
//! held sticks/buttons to neutral immediately upon controller unplug or viewer focus loss to
//! prevent drift, and dispatches `ClientEvent::GamepadRumble` to `XInputSetState` (`u8 * 257`)
//! while zeroing vibration motors `(0, 0)` on focus loss / disconnect / `Drop`.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use velox_core::protocol::{GamepadState, MAX_GAMEPAD_CONTROLLERS};
use velox_core::transport::QuicClientSession;

const MAX_SLOTS: usize = MAX_GAMEPAD_CONTROLLERS as usize;

/// Scales an 8-bit protocol motor intensity (`0..=255`) into an XInput 16-bit motor speed
/// (`0..=65535`, mapping `0 -> 0` and `255 -> 65535` via `u16::from(v) * 257`).
#[inline]
pub const fn rumble_u8_to_u16(value: u8) -> u16 {
    (value as u16) * 257
}

/// Returns the canonical neutral `GamepadState` for controller slot `controller_idx`.
#[inline]
pub const fn neutral_gamepad_state(controller_idx: u8) -> GamepadState {
    GamepadState {
        controller_idx,
        buttons: 0,
        left_trigger: 0,
        right_trigger: 0,
        thumb_lx: 0,
        thumb_ly: 0,
        thumb_rx: 0,
        thumb_ry: 0,
    }
}

/// Pure, platform-independent delta & drift-protection state machine for controller slots `0..4`.
#[derive(Debug, Default)]
pub struct GamepadSlotTracker {
    connected: [bool; MAX_SLOTS],
    last_sent: [Option<GamepadState>; MAX_SLOTS],
}

impl GamepadSlotTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub const fn is_connected(&self, slot: usize) -> bool {
        if slot < MAX_SLOTS {
            self.connected[slot]
        } else {
            false
        }
    }

    /// Processes a single polled controller slot sample.
    ///
    /// Returns `Some(state)` ONLY when a datagram should be transmitted:
    /// - When `focused` is `true` and `sample` is `Some(s)`: transmits when `s` differs from the
    ///   last sent state for this slot.
    /// - When `focused` is `true` and `sample` is `None` (unplugged): if previously connected,
    ///   emits an immediate neutral state if the last transmitted state was non-neutral and resets
    ///   slot tracking.
    /// - When `focused` is `false`: emits an immediate neutral state for any slot whose last
    ///   transmitted state was non-neutral so sticks/triggers never drift while Alt-Tabbed.
    pub fn update_slot(
        &mut self,
        slot: usize,
        focused: bool,
        sample: Option<GamepadState>,
    ) -> Option<GamepadState> {
        if slot >= MAX_SLOTS {
            return None;
        }
        let idx = slot as u8;
        let neutral = neutral_gamepad_state(idx);

        if !focused {
            if let Some(prev) = self.last_sent[slot] {
                if prev != neutral {
                    self.last_sent[slot] = Some(neutral);
                    return Some(neutral);
                }
            }
            return None;
        }

        match sample {
            Some(mut state) => {
                state.controller_idx = idx;
                self.connected[slot] = true;
                if self.last_sent[slot] != Some(state) {
                    self.last_sent[slot] = Some(state);
                    Some(state)
                } else {
                    None
                }
            }
            None => {
                if self.connected[slot] {
                    self.connected[slot] = false;
                    let prev = self.last_sent[slot].take();
                    if prev.is_some_and(|p| p != neutral) {
                        return Some(neutral);
                    }
                }
                None
            }
        }
    }

    /// Emits immediate neutral resets for every slot whose last sent state was non-neutral
    /// (called when the viewer loses window focus).
    pub fn release_all_to_neutral(&mut self) -> Vec<GamepadState> {
        let mut resets = Vec::new();
        for slot in 0..MAX_SLOTS {
            if let Some(neutral) = self.update_slot(slot, false, None) {
                resets.push(neutral);
            }
        }
        resets
    }
}

/// Lock-free per-slot rumble command mailbox shared between the async event pump and the
/// dedicated XInput OS thread.
///
/// Encoding per `AtomicU32`:
/// - bit 16: `1` = pending update to apply via `XInputSetState`
/// - bits 8..=15: `large_motor` (`u8`)
/// - bits 0..=7: `small_motor` (`u8`)
const RUMBLE_PENDING_BIT: u32 = 1 << 16;

#[inline]
fn encode_rumble_word(large_motor: u8, small_motor: u8) -> u32 {
    RUMBLE_PENDING_BIT | (u32::from(large_motor) << 8) | u32::from(small_motor)
}

#[inline]
fn decode_rumble_word(word: u32) -> Option<(u8, u8)> {
    if (word & RUMBLE_PENDING_BIT) == 0 {
        None
    } else {
        let large = ((word >> 8) & 0xFF) as u8;
        let small = (word & 0xFF) as u8;
        Some((large, small))
    }
}

struct SharedGamepadControl {
    stop: AtomicBool,
    focused: Arc<AtomicBool>,
    rumble_slots: [AtomicU32; MAX_SLOTS],
}

/// Background 120 Hz Windows XInput gamepad passthrough & rumble manager.
pub struct GamepadManager {
    control: Arc<SharedGamepadControl>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl GamepadManager {
    /// Spawns the 120 Hz XInput polling & rumble thread bound to `session` and `window_focused`.
    ///
    /// If `xinput1_4.dll` / `xinput9_1_0.dll` cannot be loaded on the system, the thread logs a
    /// message and exits gracefully without erroring or crashing.
    pub fn spawn(session: Arc<QuicClientSession>, window_focused: Arc<AtomicBool>) -> Self {
        let control = Arc::new(SharedGamepadControl {
            stop: AtomicBool::new(false),
            focused: window_focused,
            rumble_slots: [
                AtomicU32::new(0),
                AtomicU32::new(0),
                AtomicU32::new(0),
                AtomicU32::new(0),
            ],
        });
        let ctrl_thread = Arc::clone(&control);
        let handle = thread::Builder::new()
            .name("velox-xinput-gamepad".to_owned())
            .spawn(move || {
                #[cfg(windows)]
                win_impl::run_xinput_loop(session, ctrl_thread);
                #[cfg(not(windows))]
                {
                    let _ = (session, ctrl_thread);
                }
            });

        match handle {
            Ok(thread) => Self {
                control,
                thread: Mutex::new(Some(thread)),
            },
            Err(err) => {
                tracing::warn!(error = %err, "failed to spawn XInput gamepad thread");
                Self {
                    control,
                    thread: Mutex::new(None),
                }
            }
        }
    }

    /// Enqueues a rumble vibration update from `ClientEvent::GamepadRumble` without blocking.
    /// Out-of-range controller indices (`>= 4`) are silently ignored.
    pub fn apply_rumble(&self, controller_idx: u8, large_motor: u8, small_motor: u8) {
        let slot = usize::from(controller_idx);
        if slot >= MAX_SLOTS {
            return;
        }
        self.control.rumble_slots[slot].store(
            encode_rumble_word(large_motor, small_motor),
            Ordering::Release,
        );
    }

    /// Stops the polling thread cleanly and waits for it to zero all controller motors `(0, 0)`
    /// and unload the XInput DLL via RAII `FreeLibrary`.
    pub fn stop(&self) {
        self.control.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.lock().ok().and_then(|mut g| g.take()) {
            let _ = thread.join();
        }
    }
}

impl Drop for GamepadManager {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(windows)]
mod win_impl {
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration, Instant};

    use velox_core::protocol::GamepadState;
    use velox_core::transport::QuicClientSession;
    use windows::core::{PCSTR, PCWSTR};
    use windows::Win32::Foundation::{FreeLibrary, HANDLE, HMODULE};
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };

    use super::{
        decode_rumble_word, rumble_u8_to_u16, GamepadSlotTracker, SharedGamepadControl, MAX_SLOTS,
        RUMBLE_PENDING_BIT,
    };

    const ERROR_SUCCESS_U32: u32 = 0;
    /// 120 Hz active polling period (`1_000_000 / 120 = 8_333 us`).
    const POLL_INTERVAL: Duration = Duration::from_micros(8_333);
    /// Re-probe disconnected slots every 15 ticks (~125 ms) to avoid XInput disconnected-slot
    /// overhead while still detecting newly plugged controllers almost instantaneously.
    const DISCONNECTED_PROBE_STRIDE: u64 = 15;

    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default)]
    struct XInputGamepad {
        w_buttons: u16,
        b_left_trigger: u8,
        b_right_trigger: u8,
        s_thumb_lx: i16,
        s_thumb_ly: i16,
        s_thumb_rx: i16,
        s_thumb_ry: i16,
    }

    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default)]
    struct XInputState {
        dw_packet_number: u32,
        gamepad: XInputGamepad,
    }

    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default)]
    struct XInputVibration {
        w_left_motor_speed: u16,
        w_right_motor_speed: u16,
    }

    type XInputGetStateFn = unsafe extern "system" fn(u32, *mut XInputState) -> u32;
    type XInputSetStateFn = unsafe extern "system" fn(u32, *const XInputVibration) -> u32;

    /// RAII wrapper around a dynamically loaded Win32 `HMODULE` guaranteeing `FreeLibrary` on drop.
    struct ModuleGuard(HMODULE);

    impl Drop for ModuleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` was returned by `LoadLibraryExW` and is owned exclusively by this guard.
                let _ = unsafe { FreeLibrary(self.0) };
                self.0 = HMODULE::default();
            }
        }
    }

    struct XInputLibrary {
        _module: ModuleGuard,
        dll_name: &'static str,
        get_state: XInputGetStateFn,
        set_state: XInputSetStateFn,
    }

    impl XInputLibrary {
        fn load() -> Option<Self> {
            for dll_name in ["xinput1_4.dll", "xinput9_1_0.dll"] {
                let wide: Vec<u16> = dll_name.encode_utf16().chain(std::iter::once(0)).collect();
                // SAFETY: `wide` is a NUL-terminated UTF-16 DLL name; `LOAD_LIBRARY_SEARCH_SYSTEM32`
                // restricts resolution strictly to `%SystemRoot%\System32` (anti-DLL hijacking).
                let Ok(module) = (unsafe {
                    LoadLibraryExW(
                        PCWSTR(wide.as_ptr()),
                        HANDLE::default(),
                        LOAD_LIBRARY_SEARCH_SYSTEM32,
                    )
                }) else {
                    continue;
                };
                if module.is_invalid() {
                    continue;
                }
                let guard = ModuleGuard(module);

                // SAFETY: `guard.0` is a valid loaded XInput DLL; export names are NUL-terminated ASCII.
                let get_raw =
                    unsafe { GetProcAddress(guard.0, PCSTR::from_raw(c"XInputGetState".as_ptr().cast())) };
                let set_raw =
                    unsafe { GetProcAddress(guard.0, PCSTR::from_raw(c"XInputSetState".as_ptr().cast())) };

                let (Some(get_fn), Some(set_fn)) = (get_raw, set_raw) else {
                    // `guard` drops here and calls `FreeLibrary`.
                    continue;
                };

                // SAFETY: `XInputGetState` and `XInputSetState` follow the documented Win32
                // `stdcall`/`system` ABI signatures across `xinput1_4.dll` and `xinput9_1_0.dll`.
                let get_state: XInputGetStateFn = unsafe { std::mem::transmute(get_fn) };
                let set_state: XInputSetStateFn = unsafe { std::mem::transmute(set_fn) };

                return Some(Self {
                    _module: guard,
                    dll_name,
                    get_state,
                    set_state,
                });
            }
            None
        }

        fn poll_slot(&self, slot: u8) -> Option<GamepadState> {
            let mut raw = XInputState::default();
            // SAFETY: `self.get_state` points to `XInputGetState` in the live loaded DLL and
            // `raw` is a properly aligned `XInputState` output struct.
            let code = unsafe { (self.get_state)(u32::from(slot), &mut raw) };
            if code != ERROR_SUCCESS_U32 {
                return None;
            }
            let gp = raw.gamepad;
            Some(GamepadState {
                controller_idx: slot,
                buttons: gp.w_buttons,
                left_trigger: gp.b_left_trigger,
                right_trigger: gp.b_right_trigger,
                thumb_lx: gp.s_thumb_lx,
                thumb_ly: gp.s_thumb_ly,
                thumb_rx: gp.s_thumb_rx,
                thumb_ry: gp.s_thumb_ry,
            })
        }

        fn set_rumble(&self, slot: u8, large_motor: u8, small_motor: u8) {
            let vib = XInputVibration {
                w_left_motor_speed: rumble_u8_to_u16(large_motor),
                w_right_motor_speed: rumble_u8_to_u16(small_motor),
            };
            // SAFETY: `self.set_state` points to `XInputSetState` in the live loaded DLL and
            // `vib` is a valid `XInputVibration` descriptor.
            let _ = unsafe { (self.set_state)(u32::from(slot), &vib) };
        }
    }

    pub fn run_xinput_loop(session: Arc<QuicClientSession>, control: Arc<SharedGamepadControl>) {
        let Some(xinput) = XInputLibrary::load() else {
            tracing::info!(
                "XInput DLL (xinput1_4.dll / xinput9_1_0.dll) not found; gamepad passthrough disabled"
            );
            return;
        };

        tracing::info!(
            dll = xinput.dll_name,
            hz = 120,
            slots = MAX_SLOTS,
            "XInput gamepad passthrough initialized"
        );

        let mut tracker = GamepadSlotTracker::new();
        let mut rumble_active = [false; MAX_SLOTS];
        let mut ever_touched = [false; MAX_SLOTS];
        let mut tick: u64 = 0;

        while !control.stop.load(Ordering::Acquire) {
            let tick_start = Instant::now();
            let focused = control.focused.load(Ordering::Acquire);

            if !focused {
                // Immediately release any non-neutral sticks/triggers/buttons to prevent drift.
                for neutral in tracker.release_all_to_neutral() {
                    let _ = session.send_gamepad_state(neutral);
                }
                // Stop active vibration motors while window is unfocused.
                for slot in 0..MAX_SLOTS {
                    if rumble_active[slot] {
                        xinput.set_rumble(slot as u8, 0, 0);
                        rumble_active[slot] = false;
                    }
                    // Clear stale pending rumble commands queued while unfocused.
                    control.rumble_slots[slot].fetch_and(!RUMBLE_PENDING_BIT, Ordering::AcqRel);
                }
            } else {
                // 1. Poll controller slots 0..4 and transmit delta-compressed state updates.
                for (slot, touched) in ever_touched.iter_mut().enumerate() {
                    let should_probe =
                        tracker.is_connected(slot) || tick.is_multiple_of(DISCONNECTED_PROBE_STRIDE);
                    if !should_probe {
                        continue;
                    }
                    let sample = xinput.poll_slot(slot as u8);
                    if sample.is_some() {
                        *touched = true;
                    }
                    if let Some(state) = tracker.update_slot(slot, true, sample) {
                        if let Err(err) = session.send_gamepad_state(state) {
                            tracing::debug!(
                                slot,
                                error = %err,
                                "failed to send gamepad state datagram"
                            );
                        }
                    }
                }

                // 2. Apply any pending rumble feedback from `ClientEvent::GamepadRumble`.
                for slot in 0..MAX_SLOTS {
                    let word = control.rumble_slots[slot]
                        .fetch_and(!RUMBLE_PENDING_BIT, Ordering::AcqRel);
                    if let Some((large, small)) = decode_rumble_word(word) {
                        xinput.set_rumble(slot as u8, large, small);
                        ever_touched[slot] = true;
                        rumble_active[slot] = large != 0 || small != 0;
                    }
                }
            }

            tick = tick.wrapping_add(1);
            if let Some(remaining) = POLL_INTERVAL.checked_sub(tick_start.elapsed()) {
                if !remaining.is_zero() {
                    thread::sleep(remaining);
                }
            }
        }

        // Guarantee every active or touched controller stops vibrating `(0, 0)` on disconnect/drop
        // BEFORE `xinput` drops and calls `FreeLibrary`.
        for slot in 0..MAX_SLOTS {
            if rumble_active[slot] || ever_touched[slot] {
                xinput.set_rumble(slot as u8, 0, 0);
            }
        }
        // Best-effort neutral reset for any held slots if transport is still open.
        for neutral in tracker.release_all_to_neutral() {
            let _ = session.send_gamepad_state(neutral);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rumble_scaling_maps_u8_endpoints_and_midpoint_accurately() {
        assert_eq!(rumble_u8_to_u16(0), 0);
        assert_eq!(rumble_u8_to_u16(1), 257);
        assert_eq!(rumble_u8_to_u16(128), 32_896);
        assert_eq!(rumble_u8_to_u16(255), u16::MAX);
    }

    #[test]
    fn rumble_mailbox_word_roundtrip_and_pending_bit() {
        assert_eq!(decode_rumble_word(0), None);
        let word = encode_rumble_word(220, 95);
        assert_eq!(decode_rumble_word(word), Some((220, 95)));
        assert_eq!(decode_rumble_word(word & !RUMBLE_PENDING_BIT), None);
        assert_eq!(decode_rumble_word(encode_rumble_word(0, 0)), Some((0, 0)));
    }

    #[test]
    fn tracker_sends_only_on_change_and_resets_neutral_on_unplug_and_focus_loss() {
        let mut tracker = GamepadSlotTracker::new();

        // Disconnected slot emits nothing.
        assert_eq!(tracker.update_slot(0, true, None), None);
        assert!(!tracker.is_connected(0));

        // First active sample emits immediately.
        let held = GamepadState {
            controller_idx: 0,
            buttons: 0x1000, // A button
            left_trigger: 120,
            right_trigger: 0,
            thumb_lx: 20_000,
            thumb_ly: -15_000,
            thumb_rx: 0,
            thumb_ry: 0,
        };
        assert_eq!(tracker.update_slot(0, true, Some(held)), Some(held));
        assert!(tracker.is_connected(0));

        // Identical sample produces zero duplicate datagrams.
        assert_eq!(tracker.update_slot(0, true, Some(held)), None);

        // Focus loss immediately emits neutral reset once (preventing drift).
        let resets = tracker.release_all_to_neutral();
        assert_eq!(resets, vec![neutral_gamepad_state(0)]);
        // Subsequent unfocused ticks emit nothing.
        assert!(tracker.release_all_to_neutral().is_empty());

        // Regaining focus while stick is still held re-emits the held state immediately.
        assert_eq!(tracker.update_slot(0, true, Some(held)), Some(held));

        // Sudden controller unplug emits immediate neutral reset and clears connection flag.
        assert_eq!(
            tracker.update_slot(0, true, None),
            Some(neutral_gamepad_state(0))
        );
        assert!(!tracker.is_connected(0));
        // Further disconnected polls emit nothing.
        assert_eq!(tracker.update_slot(0, true, None), None);

        // Out-of-range slot is ignored safely.
        assert_eq!(tracker.update_slot(4, true, Some(held)), None);
    }
}
