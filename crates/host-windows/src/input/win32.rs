use crate::display_mgr::DisplayRect;

/// Maximum UTF-16 code units injected from a single `TextInput` message so a large payload
/// cannot block or flood the Win32 input queue.
pub const MAX_TEXT_INPUT_UNITS: usize = 512;

/// Maps normalized `(0..=65535)` monitor coordinates onto Windows virtual-desktop normalized
/// `(0..=65535)` coordinates for `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`.
pub fn map_norm_to_virtual_desktop(
    x_norm: u16,
    y_norm: u16,
    monitor: DisplayRect,
    virtual_screen: DisplayRect,
) -> (i32, i32) {
    let mon_w = monitor.width();
    let mon_h = monitor.height();
    let v_w = virtual_screen.width();
    let v_h = virtual_screen.height();
    if mon_w == 0 || mon_h == 0 || v_w <= 1 || v_h <= 1 {
        return (i32::from(x_norm), i32::from(y_norm));
    }

    let px = f64::from(monitor.left)
        + (f64::from(x_norm) / 65_535.0) * f64::from(mon_w.saturating_sub(1));
    let py = f64::from(monitor.top)
        + (f64::from(y_norm) / 65_535.0) * f64::from(mon_h.saturating_sub(1));

    let vx = ((px - f64::from(virtual_screen.left)) * 65_535.0
        / f64::from(v_w.saturating_sub(1)))
    .round()
    .clamp(0.0, 65_535.0) as i32;
    let vy = ((py - f64::from(virtual_screen.top)) * 65_535.0
        / f64::from(v_h.saturating_sub(1)))
    .round()
    .clamp(0.0, 65_535.0) as i32;
    (vx, vy)
}

#[cfg(windows)]
mod platform {
    use std::cell::Cell;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    use velox_core::protocol::{InputEvent, MouseButton, SystemCommand, TouchPhase};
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
        MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN,
        MOUSEEVENTF_XUP, MOUSEINPUT, MOUSE_EVENT_FLAGS, VIRTUAL_KEY,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetSystemMetrics, GetWindowThreadProcessId, SM_CXVIRTUALSCREEN,
        SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, XBUTTON1, XBUTTON2,
    };

    use super::{map_norm_to_virtual_desktop, DisplayRect, MAX_TEXT_INPUT_UNITS};

    const SEND_BATCH_SIZE: usize = 64;
    const UIPI_WARN_COOLDOWN_MS: u64 = 3_000;
    const SYSTEM_DESKTOP_SYNC_INTERVAL: Duration = Duration::from_millis(250);
    const SCANCODE_BACKSPACE: u16 = 0x000E;
    const SCANCODE_TAB: u16 = 0x000F;
    const SCANCODE_ENTER: u16 = 0x001C;

    thread_local! {
        static LAST_DESKTOP_SYNC: Cell<Option<Instant>> = const { Cell::new(None) };
    }

    fn sync_input_desktop_if_system(force: bool) {
        if !crate::service::is_running_as_system() {
            return;
        }
        let now = Instant::now();
        let should_sync = force
            || LAST_DESKTOP_SYNC.with(|cell| {
                cell.get()
                    .is_none_or(|prev| now.saturating_duration_since(prev) >= SYSTEM_DESKTOP_SYNC_INTERVAL)
            });
        if !should_sync {
            return;
        }
        LAST_DESKTOP_SYNC.with(|cell| cell.set(Some(now)));
        match crate::service::sync_thread_to_active_input_desktop() {
            crate::service::DesktopSyncResult::Switched(desktop) => {
                tracing::info!(
                    desktop = %desktop,
                    "input thread switched to active Windows desktop (UAC / Lock Screen)"
                );
            }
            crate::service::DesktopSyncResult::Failed(err) => {
                tracing::debug!(error = %err, "input thread desktop sync failed transiently");
            }
            crate::service::DesktopSyncResult::Unchanged => {}
        }
    }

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
        if is_current_process_elevated() || crate::service::is_running_as_system() {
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

    fn query_virtual_screen_rect() -> Option<DisplayRect> {
        // SAFETY: Read-only Win32 virtual desktop bounds query.
        unsafe {
            let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            if width <= 1 || height <= 1 {
                return None;
            }
            Some(DisplayRect {
                left,
                top,
                right: left.saturating_add(width),
                bottom: top.saturating_add(height),
            })
        }
    }

    fn absolute_mouse_input(
        x_norm: u16,
        y_norm: u16,
        target_monitor: Option<DisplayRect>,
    ) -> INPUT {
        if let Some(mon) = target_monitor.filter(|m| !m.is_primary()) {
            if let Some(vscreen) = query_virtual_screen_rect() {
                let (vx, vy) = map_norm_to_virtual_desktop(x_norm, y_norm, mon, vscreen);
                return mouse_input(
                    vx,
                    vy,
                    0,
                    MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                );
            }
        }
        mouse_input(
            i32::from(x_norm),
            i32::from(y_norm),
            0,
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
        )
    }

    /// Translates a protocol `InputEvent` into Win32 `INPUT` structs without injecting them.
    #[allow(dead_code)]
    pub fn build_inputs(event: &InputEvent) -> Vec<INPUT> {
        build_inputs_for_display(event, None)
    }

    /// Translates a protocol `InputEvent` into Win32 `INPUT` structs targeting `target_monitor`
    /// for absolute pointer coordinates while preserving raw `MOUSEEVENTF_MOVE` relative deltas.
    pub fn build_inputs_for_display(
        event: &InputEvent,
        target_monitor: Option<DisplayRect>,
    ) -> Vec<INPUT> {
        let mut out = Vec::new();
        match event {
            InputEvent::MouseMoveAbs { x_norm, y_norm } => {
                out.push(absolute_mouse_input(*x_norm, *y_norm, target_monitor));
            }
            InputEvent::MouseMoveRel { dx, dy } => {
                // Pure relative mouse delta (`MOUSEEVENTF_MOVE` WITHOUT `MOUSEEVENTF_ABSOLUTE`)
                // for FPS/3D Raw Input and Secure Desktop compatibility.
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
                let mut chars = text.chars().peekable();
                while let Some(ch) = chars.next() {
                    let control_scancode = match ch {
                        '\r' => {
                            if chars.peek() == Some(&'\n') {
                                let _ = chars.next();
                            }
                            Some(SCANCODE_ENTER)
                        }
                        '\n' => Some(SCANCODE_ENTER),
                        '\t' => Some(SCANCODE_TAB),
                        '\u{0008}' => Some(SCANCODE_BACKSPACE),
                        _ => None,
                    };
                    if let Some(scan_code) = control_scancode {
                        if units_emitted + 1 > MAX_TEXT_INPUT_UNITS {
                            break;
                        }
                        out.push(key_input(scan_code, KEYEVENTF_SCANCODE));
                        out.push(key_input(scan_code, KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP));
                        units_emitted += 1;
                        continue;
                    }
                    if ch.is_control() {
                        continue;
                    }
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
                let abs_move = absolute_mouse_input(*x_norm, *y_norm, target_monitor);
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
            InputEvent::AndroidAction { .. } | InputEvent::SystemCommand { .. } => {}
        }
        out
    }

    fn is_unicode_surrogate_pair_boundary(inputs: &[INPUT], split_at: usize) -> bool {
        if split_at < 2 || split_at + 2 > inputs.len() {
            return false;
        }
        let prev_down = &inputs[split_at - 2];
        let prev_up = &inputs[split_at - 1];
        let next_down = &inputs[split_at];
        let next_up = &inputs[split_at + 1];
        if prev_down.r#type != INPUT_KEYBOARD
            || prev_up.r#type != INPUT_KEYBOARD
            || next_down.r#type != INPUT_KEYBOARD
            || next_up.r#type != INPUT_KEYBOARD
        {
            return false;
        }
        // SAFETY: All four entries were verified to have `r#type == INPUT_KEYBOARD`, so the
        // `Anonymous.ki` union variant is active.
        unsafe {
            let pd = prev_down.Anonymous.ki;
            let pu = prev_up.Anonymous.ki;
            let nd = next_down.Anonymous.ki;
            let nu = next_up.Anonymous.ki;
            let is_high = (0xD800..=0xDBFF).contains(&pd.wScan)
                && pu.wScan == pd.wScan
                && pd.dwFlags == KEYEVENTF_UNICODE
                && pu.dwFlags == (KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
            let is_low = (0xDC00..=0xDFFF).contains(&nd.wScan)
                && nu.wScan == nd.wScan
                && nd.dwFlags == KEYEVENTF_UNICODE
                && nu.dwFlags == (KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
            is_high && is_low
        }
    }

    /// Splits a Win32 `INPUT` slice into `SendInput` batches up to `SEND_BATCH_SIZE` without
    /// ever severing a UTF-16 `KEYEVENTF_UNICODE` surrogate pair across two calls.
    pub fn split_send_input_batches(inputs: &[INPUT]) -> Vec<&[INPUT]> {
        let mut batches = Vec::new();
        let mut start = 0usize;
        while start < inputs.len() {
            let mut end = (start + SEND_BATCH_SIZE).min(inputs.len());
            if end < inputs.len()
                && end - start > 2
                && is_unicode_surrogate_pair_boundary(inputs, end)
            {
                end -= 2;
            }
            batches.push(&inputs[start..end]);
            start = end;
        }
        batches
    }

    /// Builds Win32 `INPUT` key-up events for all 8 standard keyboard modifier keys so a
    /// client disconnect can never leave Ctrl/Alt/Shift/Win stuck down on the host.
    pub fn build_release_all_modifiers_inputs() -> Vec<INPUT> {
        const MODIFIER_SCANCODES: [(u16, bool); 8] = [
            (0x001D, false), // LCTRL
            (0x001D, true),  // RCTRL
            (0x0038, false), // LALT
            (0x0038, true),  // RALT
            (0x002A, false), // LSHIFT
            (0x0036, true),  // RSHIFT
            (0x005B, true),  // LWIN
            (0x005C, true),  // RWIN
        ];
        MODIFIER_SCANCODES
            .iter()
            .map(|&(scan, extended)| {
                let mut flags = KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP;
                if extended {
                    flags |= KEYEVENTF_EXTENDEDKEY;
                }
                key_input(scan, flags)
            })
            .collect()
    }

    /// Releases all keyboard modifiers on the active Windows desktop (called on client disconnect).
    pub fn release_all_modifiers() {
        let inputs = build_release_all_modifiers_inputs();
        if inputs.is_empty() {
            return;
        }
        sync_input_desktop_if_system(false);
        let cb_size = std::mem::size_of::<INPUT>() as i32;
        let is_system = crate::service::is_running_as_system();
        // SAFETY: `inputs` is a valid slice of initialized `INPUT` structs with exact `cb_size`.
        let mut sent = unsafe { SendInput(&inputs, cb_size) };
        if sent == 0 && is_system {
            sync_input_desktop_if_system(true);
            // SAFETY: Retrying the same valid `inputs` after attaching to the active input desktop.
            sent = unsafe { SendInput(&inputs, cb_size) };
        }
        if sent == 0 {
            tracing::debug!("release_all_modifiers SendInput returned 0");
        }
    }

    /// Injects a validated protocol `InputEvent` into the active Windows desktop via `SendInput`,
    /// handling `SystemCommand::SendCtrlAltDel` via `sas.dll!SendSAS` and syncing to Secure Desktop
    /// (`Winlogon`) automatically when running as `NT AUTHORITY\SYSTEM`.
    #[allow(dead_code)]
    pub fn inject_input(event: &InputEvent) {
        inject_input_on_display(event, None);
    }

    /// Injects a validated protocol `InputEvent`, mapping absolute pointer events onto
    /// `target_monitor` when viewing a secondary display.
    pub fn inject_input_on_display(event: &InputEvent, target_monitor: Option<DisplayRect>) {
        if let InputEvent::SystemCommand { command } = event {
            match command {
                SystemCommand::SendCtrlAltDel => {
                    if let Err(err) = crate::service::inject_ctrl_alt_del_sas() {
                        tracing::warn!(
                            error = %err,
                            "SendCtrlAltDel (SendSAS) failed; requires NT AUTHORITY\\SYSTEM service mode"
                        );
                    } else {
                        tracing::info!(
                            "injected Ctrl+Alt+Del Secure Attention Sequence via SendSAS"
                        );
                    }
                }
            }
            return;
        }

        let inputs = build_inputs_for_display(event, target_monitor);
        if inputs.is_empty() {
            return;
        }
        sync_input_desktop_if_system(false);
        maybe_warn_uipi_block(event);
        let cb_size = std::mem::size_of::<INPUT>() as i32;
        let is_system = crate::service::is_running_as_system();
        for chunk in split_send_input_batches(&inputs) {
            // SAFETY: `chunk` is a valid slice of initialized `INPUT` structs with exact `cb_size`.
            let mut sent = unsafe { SendInput(chunk, cb_size) };
            if sent == 0 && is_system {
                sync_input_desktop_if_system(true);
                // SAFETY: Retrying the same valid `chunk` after attaching to the active input desktop.
                sent = unsafe { SendInput(chunk, cb_size) };
            }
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

    use crate::display_mgr::DisplayRect;

    pub fn is_current_process_elevated() -> bool {
        false
    }

    #[allow(dead_code)]
    pub fn inject_input(_event: &InputEvent) {}

    pub fn inject_input_on_display(_event: &InputEvent, _target_monitor: Option<DisplayRect>) {}

    pub fn release_all_modifiers() {}
}

#[allow(unused_imports)]
pub use platform::inject_input;
pub use platform::{inject_input_on_display, is_current_process_elevated, release_all_modifiers};

#[cfg(all(test, windows))]
mod tests {
    use velox_core::protocol::{AndroidAction, InputEvent, MouseButton, SystemCommand, TouchPhase};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT_KEYBOARD, INPUT_MOUSE, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE,
        KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
        MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
        MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN,
        MOUSEEVENTF_XUP,
    };
    use windows::Win32::UI::WindowsAndMessaging::{XBUTTON1, XBUTTON2};

    use super::platform::{
        build_inputs, build_release_all_modifiers_inputs, split_send_input_batches,
    };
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
    fn text_input_maps_control_whitespace_to_scancodes_and_preserves_italian_and_emoji() {
        let mixed = build_inputs(&InputEvent::TextInput {
            text: "a\r\nb\nc\td\u{0008}\r".to_owned(),
        });
        // 9 logical taps: 'a', CRLF->Enter, 'b', LF->Enter, 'c', Tab, 'd', Backspace, CR->Enter.
        assert_eq!(mixed.len(), 18);

        let pairs = mixed.as_chunks::<2>().0;
        let expected = [
            (u16::from(b'a'), KEYEVENTF_UNICODE),
            (0x001C, KEYEVENTF_SCANCODE),
            (u16::from(b'b'), KEYEVENTF_UNICODE),
            (0x001C, KEYEVENTF_SCANCODE),
            (u16::from(b'c'), KEYEVENTF_UNICODE),
            (0x000F, KEYEVENTF_SCANCODE),
            (u16::from(b'd'), KEYEVENTF_UNICODE),
            (0x000E, KEYEVENTF_SCANCODE),
            (0x001C, KEYEVENTF_SCANCODE),
        ];
        for (pair, (expected_scan, expected_down_flags)) in pairs.iter().zip(expected.iter()) {
            assert_eq!(pair[0].r#type, INPUT_KEYBOARD);
            assert_eq!(pair[1].r#type, INPUT_KEYBOARD);
            unsafe {
                assert_eq!(pair[0].Anonymous.ki.wScan, *expected_scan);
                assert_eq!(pair[0].Anonymous.ki.dwFlags, *expected_down_flags);
                assert_eq!(pair[1].Anonymous.ki.wScan, *expected_scan);
                assert_eq!(
                    pair[1].Anonymous.ki.dwFlags,
                    *expected_down_flags | KEYEVENTF_KEYUP
                );
            }
        }

        // Italian accented sentence must round-trip cleanly via KEYEVENTF_UNICODE.
        let italian_src = "perché è così";
        let italian = build_inputs(&InputEvent::TextInput {
            text: italian_src.to_owned(),
        });
        assert_eq!(italian.len(), italian_src.encode_utf16().count() * 2);
        let italian_units: Vec<u16> = italian
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| unsafe {
                assert_eq!(pair[0].Anonymous.ki.dwFlags, KEYEVENTF_UNICODE);
                assert_eq!(
                    pair[1].Anonymous.ki.dwFlags,
                    KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
                );
                pair[0].Anonymous.ki.wScan
            })
            .collect();
        assert_eq!(
            String::from_utf16(&italian_units).expect("valid UTF-16 Italian text"),
            italian_src
        );

        // Surrogate-pair emoji must round-trip intact via KEYEVENTF_UNICODE.
        let emoji_src = "ciao 🇮🇹🚀";
        let emoji = build_inputs(&InputEvent::TextInput {
            text: emoji_src.to_owned(),
        });
        assert_eq!(emoji.len(), emoji_src.encode_utf16().count() * 2);
        let emoji_units: Vec<u16> = emoji
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| unsafe {
                assert_eq!(pair[0].Anonymous.ki.dwFlags, KEYEVENTF_UNICODE);
                assert_eq!(
                    pair[1].Anonymous.ki.dwFlags,
                    KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
                );
                pair[0].Anonymous.ki.wScan
            })
            .collect();
        assert_eq!(
            String::from_utf16(&emoji_units).expect("valid UTF-16 emoji text"),
            emoji_src
        );
    }

    #[test]
    fn send_input_batches_never_split_utf16_surrogate_pair() {
        // 31 ASCII chars (62 INPUT) + "🚀" (4 INPUT) = 66 INPUT.
        // Batch 1 must shorten from 64 to 62 so all 4 events of "🚀" remain in Batch 2.
        let mut payload = "a".repeat(31);
        payload.push('🚀');

        let inputs = build_inputs(&InputEvent::TextInput { text: payload });
        assert_eq!(inputs.len(), 66);

        let batches = split_send_input_batches(&inputs);
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0].len(), 62);
        assert_eq!(batches[1].len(), 4);

        let batch1_units: Vec<u16> = batches[1]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| unsafe {
                assert_eq!(pair[0].Anonymous.ki.dwFlags, KEYEVENTF_UNICODE);
                assert_eq!(
                    pair[1].Anonymous.ki.dwFlags,
                    KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
                );
                pair[0].Anonymous.ki.wScan
            })
            .collect();
        assert_eq!(
            String::from_utf16(&batch1_units).expect("surrogate pair must remain intact in batch 2"),
            "🚀"
        );
    }

    #[test]
    fn elevation_probe_is_deterministic_and_safe() {
        let first = super::is_current_process_elevated();
        let second = super::is_current_process_elevated();
        assert_eq!(first, second);
    }

    #[test]
    fn system_command_send_ctrl_alt_del_produces_no_send_input_events() {
        let built = build_inputs(&InputEvent::SystemCommand {
            command: SystemCommand::SendCtrlAltDel,
        });
        assert!(
            built.is_empty(),
            "SendCtrlAltDel must be dispatched via SendSAS instead of SendInput"
        );
    }

    #[test]
    fn build_release_all_modifiers_inputs_emits_all_eight_modifier_keyups() {
        let inputs = build_release_all_modifiers_inputs();
        let expected: [(u16, bool); 8] = [
            (0x001D, false),
            (0x001D, true),
            (0x0038, false),
            (0x0038, true),
            (0x002A, false),
            (0x0036, true),
            (0x005B, true),
            (0x005C, true),
        ];
        assert_eq!(inputs.len(), expected.len());
        for (inp, &(scan, extended)) in inputs.iter().zip(expected.iter()) {
            assert_eq!(inp.r#type, INPUT_KEYBOARD);
            let mut flags = KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP;
            if extended {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            unsafe {
                assert_eq!(inp.Anonymous.ki.wScan, scan);
                assert_eq!(inp.Anonymous.ki.dwFlags, flags);
            }
        }
    }

    #[test]
    fn relative_mouse_uses_pure_move_without_absolute_and_virtual_desktop_maps_secondary() {
        let rel_min = build_inputs(&InputEvent::MouseMoveRel {
            dx: i16::MIN,
            dy: i16::MAX,
        });
        assert_eq!(rel_min.len(), 1);
        assert_eq!(rel_min[0].r#type, INPUT_MOUSE);
        unsafe {
            assert_eq!(rel_min[0].Anonymous.mi.dx, i32::from(i16::MIN));
            assert_eq!(rel_min[0].Anonymous.mi.dy, i32::from(i16::MAX));
            assert_eq!(rel_min[0].Anonymous.mi.dwFlags, MOUSEEVENTF_MOVE);
            assert_eq!(rel_min[0].Anonymous.mi.dwFlags.0 & MOUSEEVENTF_ABSOLUTE.0, 0);
        }

        // Dual monitor: primary [0..2560, 0..1440], secondary [2560..4480, 0..1080].
        let vscreen = super::DisplayRect {
            left: 0,
            top: 0,
            right: 4480,
            bottom: 1440,
        };
        let secondary = super::DisplayRect {
            left: 2560,
            top: 0,
            right: 4480,
            bottom: 1080,
        };
        let (tl_x, tl_y) = super::map_norm_to_virtual_desktop(0, 0, secondary, vscreen);
        assert!(tl_x > 37_000 && tl_x < 38_000, "expected ~37449, got {tl_x}");
        assert_eq!(tl_y, 0);
        let (br_x, br_y) = super::map_norm_to_virtual_desktop(65_535, 65_535, secondary, vscreen);
        assert_eq!(br_x, 65_535);
        assert!(br_y > 49_000 && br_y < 49_500, "expected ~49140, got {br_y}");
    }
}
