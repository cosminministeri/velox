/// Maximum UTF-16 code units injected from a single `TextInput` message so a large payload
/// cannot block or flood the Win32 input queue.
pub const MAX_TEXT_INPUT_UNITS: usize = 512;

#[cfg(windows)]
mod platform {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::OnceLock;
    use std::time::Instant;

    use velox_core::protocol::{InputEvent, MouseButton, TouchPhase};
    use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, HANDLE};
    use windows::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
        KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE,
        MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
        MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
        MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
        MOUSE_EVENT_FLAGS, VIRTUAL_KEY,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId, XBUTTON1, XBUTTON2,
    };

    use super::MAX_TEXT_INPUT_UNITS;

    const SEND_BATCH_SIZE: usize = 64;
    const UIPI_WARN_COOLDOWN_MS: u64 = 3_000;

    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` is an owned Win32 kernel handle opened by OpenProcess/OpenProcessToken.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    fn query_token_elevated(process_handle: HANDLE) -> Option<bool> {
        let mut raw_token = HANDLE::default();
        // SAFETY: `process_handle` is valid for the duration of the call; `raw_token` is initialized on success.
        unsafe { OpenProcessToken(process_handle, TOKEN_QUERY, &mut raw_token) }.ok()?;
        let token = OwnedHandle(raw_token);
        let mut elevation = TOKEN_ELEVATION::default();
        let mut ret_len = 0u32;
        // SAFETY: `elevation` has exact size `size_of::<TOKEN_ELEVATION>()` matching `TokenElevation`.
        unsafe {
            GetTokenInformation(
                token.0,
                TokenElevation,
                Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret_len,
            )
        }
        .ok()?;
        Some(elevation.TokenIsElevated != 0)
    }

    /// Returns true if the current `velox-host` process has an elevated (Administrator) token.
    pub fn is_current_process_elevated() -> bool {
        static ELEVATED: OnceLock<bool> = OnceLock::new();
        *ELEVATED.get_or_init(|| {
            // SAFETY: `GetCurrentProcess` returns a pseudo-handle that must not be closed.
            let current = unsafe { GetCurrentProcess() };
            query_token_elevated(current).unwrap_or(false)
        })
    }

    /// Returns true if the currently focused Windows foreground window belongs to an elevated process.
    fn is_foreground_window_elevated() -> bool {
        // SAFETY: `GetForegroundWindow` is a side-effect-free Win32 query.
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        // SAFETY: `hwnd` is checked non-null and `pid` is a valid out-pointer.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid == 0 {
            return false;
        }
        // SAFETY: `PROCESS_QUERY_LIMITED_INFORMATION` is read-only and closes via `OwnedHandle`.
        match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
            Ok(raw_proc) => {
                let proc_handle = OwnedHandle(raw_proc);
                query_token_elevated(proc_handle.0).unwrap_or(false)
            }
            Err(err) => err.code() == ERROR_ACCESS_DENIED.to_hresult(),
        }
    }

    fn maybe_warn_uipi_block(event: &InputEvent) {
        if is_current_process_elevated() {
            return;
        }
        // Only probe on discrete actions (clicks, keys, touch) to keep high-rate mouse moves zero-overhead.
        let is_discrete = matches!(
            event,
            InputEvent::MouseButton { pressed: true, .. }
                | InputEvent::Key { pressed: true, .. }
                | InputEvent::TextInput { .. }
                | InputEvent::Touch {
                    phase: TouchPhase::Down,
                    ..
                }
        );
        if !is_discrete {
            return;
        }
        static EPOCH: OnceLock<Instant> = OnceLock::new();
        static LAST_WARN_MS: AtomicU64 = AtomicU64::new(0);
        let now_ms = EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64;
        let prev = LAST_WARN_MS.load(Ordering::Relaxed);
        if prev != 0 && now_ms.saturating_sub(prev) < UIPI_WARN_COOLDOWN_MS {
            return;
        }
        if is_foreground_window_elevated()
            && LAST_WARN_MS
                .compare_exchange(prev, now_ms.max(1), Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            tracing::warn!(
                "Windows UIPI is blocking remote input because the active foreground window is running as Administrator while velox-host is not elevated; run scripts/install-host-elevated.ps1 or launch velox-host as Administrator"
            );
        }
    }

    #[inline]
    fn mouse_input(dx: i32, dy: i32, mouse_data: u32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: mouse_data,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    #[inline]
    fn key_input(scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: scan,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    /// Translates a protocol `InputEvent` into Win32 `INPUT` structs without injecting them.
    pub fn build_inputs(event: &InputEvent) -> Vec<INPUT> {
        let mut out = Vec::new();
        match event {
            InputEvent::MouseMoveAbs { x_norm, y_norm } => {
                out.push(mouse_input(
                    i32::from(*x_norm),
                    i32::from(*y_norm),
                    0,
                    MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
                ));
            }
            InputEvent::MouseMoveRel { dx, dy } => {
                out.push(mouse_input(
                    i32::from(*dx),
                    i32::from(*dy),
                    0,
                    MOUSEEVENTF_MOVE,
                ));
            }
            InputEvent::MouseButton { button, pressed } => {
                let (flags, data) = match (button, *pressed) {
                    (MouseButton::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
                    (MouseButton::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
                    (MouseButton::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
                    (MouseButton::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
                    (MouseButton::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
                    (MouseButton::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                    (MouseButton::Back, true) => (MOUSEEVENTF_XDOWN, u32::from(XBUTTON1)),
                    (MouseButton::Back, false) => (MOUSEEVENTF_XUP, u32::from(XBUTTON1)),
                    (MouseButton::Forward, true) => (MOUSEEVENTF_XDOWN, u32::from(XBUTTON2)),
                    (MouseButton::Forward, false) => (MOUSEEVENTF_XUP, u32::from(XBUTTON2)),
                };
                out.push(mouse_input(0, 0, data, flags));
            }
            InputEvent::MouseScroll { dx, dy } => {
                if *dy != 0 {
                    out.push(mouse_input(
                        0,
                        0,
                        i32::from(*dy) as u32,
                        MOUSEEVENTF_WHEEL,
                    ));
                }
                if *dx != 0 {
                    out.push(mouse_input(
                        0,
                        0,
                        i32::from(*dx) as u32,
                        MOUSEEVENTF_HWHEEL,
                    ));
                }
            }
            InputEvent::Key {
                scan_code,
                extended,
                pressed,
            } => {
                let mut flags = KEYEVENTF_SCANCODE;
                if *extended {
                    flags |= KEYEVENTF_EXTENDEDKEY;
                }
                if !*pressed {
                    flags |= KEYEVENTF_KEYUP;
                }
                out.push(key_input(*scan_code, flags));
            }
            InputEvent::TextInput { text } => {
                let mut units_emitted = 0usize;
                let mut utf16_buf = [0u16; 2];
                for ch in text.chars() {
                    let needed = ch.len_utf16();
                    if units_emitted + needed > MAX_TEXT_INPUT_UNITS {
                        break;
                    }
                    for unit in ch.encode_utf16(&mut utf16_buf) {
                        let code_unit = *unit;
                        out.push(key_input(code_unit, KEYEVENTF_UNICODE));
                        out.push(key_input(code_unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                    }
                    units_emitted += needed;
                }
            }
            InputEvent::Touch {
                pointer_id,
                phase,
                x_norm,
                y_norm,
            } => {
                // Map primary touch pointer cleanly to primary-monitor absolute cursor + left button.
                if *pointer_id != 0 {
                    return out;
                }
                let abs_move = mouse_input(
                    i32::from(*x_norm),
                    i32::from(*y_norm),
                    0,
                    MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
                );
                match phase {
                    TouchPhase::Down => {
                        out.push(abs_move);
                        out.push(mouse_input(0, 0, 0, MOUSEEVENTF_LEFTDOWN));
                    }
                    TouchPhase::Move => {
                        out.push(abs_move);
                    }
                    TouchPhase::Up | TouchPhase::Cancel => {
                        out.push(abs_move);
                        out.push(mouse_input(0, 0, 0, MOUSEEVENTF_LEFTUP));
                    }
                }
            }
            InputEvent::AndroidAction { .. } => {}
        }
        out
    }

    /// Injects a validated protocol `InputEvent` into the active Windows desktop via `SendInput`.
    pub fn inject_input(event: &InputEvent) {
        let inputs = build_inputs(event);
        if inputs.is_empty() {
            return;
        }
        maybe_warn_uipi_block(event);
        let cb_size = std::mem::size_of::<INPUT>() as i32;
        for chunk in inputs.chunks(SEND_BATCH_SIZE) {
            // SAFETY: `chunk` is a valid slice of initialized `INPUT` structs with exact `cb_size`.
            let sent = unsafe { SendInput(chunk, cb_size) };
            if sent == 0 {
                tracing::warn!(
                    batch_len = chunk.len(),
                    "SendInput returned 0 (UIPI or secure desktop blocked input injection)"
                );
            }
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use velox_core::protocol::InputEvent;

    pub fn is_current_process_elevated() -> bool {
        false
    }

    pub fn inject_input(_event: &InputEvent) {}
}

pub use platform::{inject_input, is_current_process_elevated};

#[cfg(all(test, windows))]
mod tests {
    use velox_core::protocol::{AndroidAction, InputEvent, MouseButton, TouchPhase};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT_KEYBOARD, INPUT_MOUSE, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE,
        KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
        MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
        MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN,
        MOUSEEVENTF_XUP,
    };
    use windows::Win32::UI::WindowsAndMessaging::{XBUTTON1, XBUTTON2};

    use super::platform::build_inputs;
    use super::MAX_TEXT_INPUT_UNITS;

    #[test]
    fn builds_mouse_move_buttons_and_scroll_inputs() {
        let abs = build_inputs(&InputEvent::MouseMoveAbs {
            x_norm: 32_768,
            y_norm: 16_384,
        });
        assert_eq!(abs.len(), 1);
        assert_eq!(abs[0].r#type, INPUT_MOUSE);
        unsafe {
            assert_eq!(abs[0].Anonymous.mi.dx, 32_768);
            assert_eq!(abs[0].Anonymous.mi.dy, 16_384);
            assert_eq!(
                abs[0].Anonymous.mi.dwFlags,
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE
            );
        }

        let rel = build_inputs(&InputEvent::MouseMoveRel { dx: -12, dy: 7 });
        assert_eq!(rel.len(), 1);
        unsafe {
            assert_eq!(rel[0].Anonymous.mi.dx, -12);
            assert_eq!(rel[0].Anonymous.mi.dy, 7);
            assert_eq!(rel[0].Anonymous.mi.dwFlags, MOUSEEVENTF_MOVE);
        }

        let cases = [
            (MouseButton::Left, true, MOUSEEVENTF_LEFTDOWN, 0u32),
            (MouseButton::Left, false, MOUSEEVENTF_LEFTUP, 0u32),
            (MouseButton::Right, true, MOUSEEVENTF_RIGHTDOWN, 0u32),
            (MouseButton::Right, false, MOUSEEVENTF_RIGHTUP, 0u32),
            (MouseButton::Middle, true, MOUSEEVENTF_MIDDLEDOWN, 0u32),
            (MouseButton::Middle, false, MOUSEEVENTF_MIDDLEUP, 0u32),
            (
                MouseButton::Back,
                true,
                MOUSEEVENTF_XDOWN,
                u32::from(XBUTTON1),
            ),
            (
                MouseButton::Back,
                false,
                MOUSEEVENTF_XUP,
                u32::from(XBUTTON1),
            ),
            (
                MouseButton::Forward,
                true,
                MOUSEEVENTF_XDOWN,
                u32::from(XBUTTON2),
            ),
            (
                MouseButton::Forward,
                false,
                MOUSEEVENTF_XUP,
                u32::from(XBUTTON2),
            ),
        ];
        for (button, pressed, expected_flags, expected_data) in cases {
            let built = build_inputs(&InputEvent::MouseButton { button, pressed });
            assert_eq!(built.len(), 1);
            assert_eq!(built[0].r#type, INPUT_MOUSE);
            unsafe {
                assert_eq!(built[0].Anonymous.mi.dwFlags, expected_flags);
                assert_eq!(built[0].Anonymous.mi.mouseData, expected_data);
            }
        }

        let scroll = build_inputs(&InputEvent::MouseScroll { dx: 120, dy: -120 });
        assert_eq!(scroll.len(), 2);
        unsafe {
            assert_eq!(scroll[0].Anonymous.mi.dwFlags, MOUSEEVENTF_WHEEL);
            assert_eq!(scroll[0].Anonymous.mi.mouseData as i32, -120);
            assert_eq!(scroll[1].Anonymous.mi.dwFlags, MOUSEEVENTF_HWHEEL);
            assert_eq!(scroll[1].Anonymous.mi.mouseData as i32, 120);
        }
    }

    #[test]
    fn builds_keyboard_unicode_touch_and_android_action_inputs() {
        let key_down = build_inputs(&InputEvent::Key {
            scan_code: 0x001C,
            extended: true,
            pressed: true,
        });
        assert_eq!(key_down.len(), 1);
        assert_eq!(key_down[0].r#type, INPUT_KEYBOARD);
        unsafe {
            assert_eq!(key_down[0].Anonymous.ki.wScan, 0x001C);
            assert_eq!(
                key_down[0].Anonymous.ki.dwFlags,
                KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY
            );
        }

        let key_up = build_inputs(&InputEvent::Key {
            scan_code: 0x001E,
            extended: false,
            pressed: false,
        });
        unsafe {
            assert_eq!(
                key_up[0].Anonymous.ki.dwFlags,
                KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP
            );
        }

        // Unicode text including BMP + surrogate pair emoji ("A🌍" -> 3 UTF-16 units -> 6 events).
        let text = build_inputs(&InputEvent::TextInput {
            text: "A🌍".to_owned(),
        });
        assert_eq!(text.len(), 6);
        unsafe {
            assert_eq!(text[0].Anonymous.ki.wScan, u16::from(b'A'));
            assert_eq!(text[0].Anonymous.ki.dwFlags, KEYEVENTF_UNICODE);
            assert_eq!(
                text[1].Anonymous.ki.dwFlags,
                KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
            );
        }

        // Oversized text is capped cleanly to `MAX_TEXT_INPUT_UNITS * 2` events.
        let huge = build_inputs(&InputEvent::TextInput {
            text: "x".repeat(MAX_TEXT_INPUT_UNITS + 100),
        });
        assert_eq!(huge.len(), MAX_TEXT_INPUT_UNITS * 2);

        // Touch primary pointer translates to primary-monitor abs move + left down/up.
        let touch_down = build_inputs(&InputEvent::Touch {
            pointer_id: 0,
            phase: TouchPhase::Down,
            x_norm: 1000,
            y_norm: 2000,
        });
        assert_eq!(touch_down.len(), 2);
        unsafe {
            assert_eq!(touch_down[0].Anonymous.mi.dx, 1000);
            assert_eq!(touch_down[0].Anonymous.mi.dy, 2000);
            assert_eq!(
                touch_down[0].Anonymous.mi.dwFlags,
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE
            );
            assert_eq!(touch_down[1].Anonymous.mi.dwFlags, MOUSEEVENTF_LEFTDOWN);
        }

        let touch_move = build_inputs(&InputEvent::Touch {
            pointer_id: 0,
            phase: TouchPhase::Move,
            x_norm: 1500,
            y_norm: 2500,
        });
        assert_eq!(touch_move.len(), 1);
        unsafe {
            assert_eq!(
                touch_move[0].Anonymous.mi.dwFlags,
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE
            );
        }

        let touch_up = build_inputs(&InputEvent::Touch {
            pointer_id: 0,
            phase: TouchPhase::Up,
            x_norm: 1500,
            y_norm: 2500,
        });
        assert_eq!(touch_up.len(), 2);
        unsafe {
            assert_eq!(
                touch_up[0].Anonymous.mi.dwFlags,
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE
            );
            assert_eq!(touch_up[1].Anonymous.mi.dwFlags, MOUSEEVENTF_LEFTUP);
        }

        // Secondary pointer and AndroidAction produce no Win32 events.
        assert!(build_inputs(&InputEvent::Touch {
            pointer_id: 1,
            phase: TouchPhase::Down,
            x_norm: 0,
            y_norm: 0,
        })
        .is_empty());
        assert!(build_inputs(&InputEvent::AndroidAction {
            action: AndroidAction::Back,
        })
        .is_empty());
    }

    #[test]
    fn text_input_preserves_surrogate_pair_boundary() {
        // 511 ASCII chars + 2-unit emoji exceeds 512 units: emoji must NOT be split in half.
        let mut boundary_split = "a".repeat(MAX_TEXT_INPUT_UNITS - 1);
        boundary_split.push('🌍');
        boundary_split.push('z');

        let built_split = build_inputs(&InputEvent::TextInput {
            text: boundary_split,
        });
        assert_eq!(built_split.len(), (MAX_TEXT_INPUT_UNITS - 1) * 2);

        let units_split: Vec<u16> = built_split
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| unsafe { pair[0].Anonymous.ki.wScan })
            .collect();
        let decoded_split = String::from_utf16(&units_split)
            .expect("truncated UTF-16 sequence must not contain a lone surrogate");
        assert_eq!(decoded_split, "a".repeat(MAX_TEXT_INPUT_UNITS - 1));

        // 510 ASCII chars + 2-unit emoji fits exactly in 512 units; trailing char stops cleanly.
        let mut boundary_fit = "a".repeat(MAX_TEXT_INPUT_UNITS - 2);
        boundary_fit.push('🌍');
        boundary_fit.push('z');

        let built_fit = build_inputs(&InputEvent::TextInput { text: boundary_fit });
        assert_eq!(built_fit.len(), MAX_TEXT_INPUT_UNITS * 2);

        let units_fit: Vec<u16> = built_fit
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| unsafe { pair[0].Anonymous.ki.wScan })
            .collect();
        let decoded_fit =
            String::from_utf16(&units_fit).expect("exact-fit surrogate pair must decode cleanly");
        let mut expected_fit = "a".repeat(MAX_TEXT_INPUT_UNITS - 2);
        expected_fit.push('🌍');
        assert_eq!(decoded_fit, expected_fit);
    }

    #[test]
    fn elevation_probe_is_deterministic_and_safe() {
        let first = super::is_current_process_elevated();
        let second = super::is_current_process_elevated();
        assert_eq!(first, second);
    }
}
