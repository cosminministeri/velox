use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use thiserror::Error;
use velox_core::abr::QualityProfile;
use velox_core::protocol::{CodecId, DeviceCapabilities, PlatformKind};
use velox_core::stats::SessionStats;
use velox_core::transport::QuicClientSession;

use crate::clipboard::ClipboardSync;
use crate::decode::mf_hw::DecodedFrame;
use crate::input_map::{
    codec_hud_label, format_hud_title_with_grab, quality_profile_from_wparam,
    quality_profile_to_wparam,
};

#[derive(Debug, Error)]
pub enum WindowError {
    #[cfg(windows)]
    #[error("Win32 window call '{op}' failed: {detail}")]
    Win32 { op: &'static str, detail: String },
    #[cfg(not(windows))]
    #[error("native Win32 viewer window is only supported on Windows")]
    UnsupportedPlatform,
}

/// Configuration required to initialize the native Win32 viewer window.
pub struct ViewerWindowConfig {
    pub host_platform: PlatformKind,
    pub capabilities: DeviceCapabilities,
    pub initial_video_width: u16,
    pub initial_video_height: u16,
    pub initial_codec: CodecId,
    pub initial_profile: QualityProfile,
    pub screen_width: i32,
    pub screen_height: i32,
    pub session: Arc<QuicClientSession>,
    pub clipboard: Arc<Mutex<ClipboardSync>>,
}

#[cfg_attr(not(windows), allow(dead_code))]
struct SharedWindowState {
    host_platform: PlatformKind,
    hwnd_raw: AtomicIsize,
    close_requested: AtomicBool,
    system_key_grab_enabled: AtomicBool,
    active_codec: AtomicU8,
    active_profile: AtomicUsize,
    latest_frame: Mutex<Option<DecodedFrame>>,
    latest_title: Mutex<Option<String>>,
    last_video_dims: Mutex<(u32, u32)>,
    last_stats: Mutex<Option<SessionStats>>,
}

/// Thread-safe handle allowing decoder and network tasks to push frames, HUD stats, and
/// shutdown notifications to the native Win32 viewer window.
#[derive(Clone)]
pub struct WindowHandle {
    shared: Arc<SharedWindowState>,
}

impl WindowHandle {
    pub fn new(
        host_platform: PlatformKind,
        initial_width: u16,
        initial_height: u16,
        initial_codec: CodecId,
        initial_profile: QualityProfile,
    ) -> Self {
        Self {
            shared: Arc::new(SharedWindowState {
                host_platform,
                hwnd_raw: AtomicIsize::new(0),
                close_requested: AtomicBool::new(false),
                system_key_grab_enabled: AtomicBool::new(true),
                active_codec: AtomicU8::new(initial_codec as u8),
                active_profile: AtomicUsize::new(quality_profile_to_wparam(initial_profile)),
                latest_frame: Mutex::new(None),
                latest_title: Mutex::new(None),
                last_video_dims: Mutex::new((
                    u32::from(initial_width),
                    u32::from(initial_height),
                )),
                last_stats: Mutex::new(None),
            }),
        }
    }

    /// Updates the active video codec label shown in the viewer HUD titlebar.
    pub fn set_codec(&self, codec: CodecId) {
        let prev = self.shared.active_codec.swap(codec as u8, Ordering::AcqRel);
        if prev != codec as u8 {
            #[cfg(windows)]
            win_impl::post_to_hwnd(
                self.shared.hwnd_raw.load(Ordering::SeqCst),
                win_impl::WM_APP_UPDATE_TITLE,
            );
        }
    }

    /// Publishes the newest decoded NV12 frame (overwriting any unrendered older frame for
    /// minimum latency) and wakes the Win32 UI thread to present.
    pub fn present_frame(&self, frame: DecodedFrame) {
        if let Ok(mut dims) = self.shared.last_video_dims.lock() {
            *dims = (frame.width, frame.height);
        }
        if let Ok(mut slot) = self.shared.latest_frame.lock() {
            *slot = Some(frame);
        }
        #[cfg(windows)]
        win_impl::post_to_hwnd(
            self.shared.hwnd_raw.load(Ordering::SeqCst),
            win_impl::WM_APP_NEW_FRAME,
        );
    }

    /// Updates the live HUD window title from the latest `ClientEvent::Stats`.
    pub fn update_stats(&self, stats: SessionStats) {
        if let Ok(mut slot) = self.shared.last_stats.lock() {
            *slot = Some(stats);
        }
        let (w, h) = self
            .shared
            .last_video_dims
            .lock()
            .map(|g| *g)
            .unwrap_or((0, 0));
        let grab_enabled = self.shared.system_key_grab_enabled.load(Ordering::Acquire);
        let codec = CodecId::try_from(self.shared.active_codec.load(Ordering::Acquire))
            .unwrap_or(CodecId::H264);
        let profile =
            quality_profile_from_wparam(self.shared.active_profile.load(Ordering::Acquire))
                .unwrap_or(QualityProfile::Auto);
        let title = format_hud_title_with_grab(
            self.shared.host_platform,
            (w, h),
            codec_hud_label(codec),
            profile,
            Some(stats),
            grab_enabled,
        );
        if let Ok(mut slot) = self.shared.latest_title.lock() {
            *slot = Some(title);
        }
        #[cfg(windows)]
        win_impl::post_to_hwnd(
            self.shared.hwnd_raw.load(Ordering::SeqCst),
            win_impl::WM_APP_UPDATE_TITLE,
        );
    }

    /// Signals the viewer window to close cleanly (e.g. on remote disconnect or Ctrl+C).
    pub fn request_close(&self) {
        self.shared.close_requested.store(true, Ordering::SeqCst);
        #[cfg(windows)]
        win_impl::post_to_hwnd(
            self.shared.hwnd_raw.load(Ordering::SeqCst),
            win_impl::WM_APP_SHUTDOWN,
        );
    }
}

#[cfg(windows)]
pub fn run_viewer_window(
    config: ViewerWindowConfig,
    handle: WindowHandle,
) -> Result<(), WindowError> {
    win_impl::run_viewer_window_impl(config, handle)
}

#[cfg(not(windows))]
pub fn run_viewer_window(
    _config: ViewerWindowConfig,
    _handle: WindowHandle,
) -> Result<(), WindowError> {
    Err(WindowError::UnsupportedPlatform)
}

#[cfg(windows)]
mod win_impl {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU8, Ordering};
    use std::sync::{Arc, Mutex};

    use velox_core::abr::QualityProfile;
    use velox_core::protocol::{
        CodecId, DeviceCapabilities, InputEvent, MouseButton, PlatformKind, SystemCommand,
        TouchPhase,
    };
    use velox_core::transport::QuicClientSession;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{
        BOOL, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateSolidBrush,
        DeleteDC, DeleteObject, EndPaint, FillRect, GetMonitorInfoW, InvalidateRect,
        MonitorFromWindow, SelectObject, SetStretchBltMode, StretchDIBits, UpdateWindow,
        BITMAPINFO, BITMAPINFOHEADER, BI_RGB, COLORONCOLOR, DIB_RGB_COLORS, HBITMAP, HBRUSH, HDC,
        HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTOPRIMARY, PAINTSTRUCT, SRCCOPY,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_END, VK_F11,
        VK_F4, VK_G, VK_K, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_MENU, VK_Q, VK_RCONTROL, VK_RMENU,
        VK_RSHIFT, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AdjustWindowRectEx, CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow,
        DispatchMessageW, GetClientRect, GetForegroundWindow, GetMessageW, GetWindowLongPtrW,
        GetWindowPlacement, KillTimer, LoadCursorW, LoadIconW, PostMessageW, PostQuitMessage,
        RegisterClassExW, SetTimer, SetWindowLongPtrW, SetWindowPlacement, SetWindowPos,
        SetWindowTextW, SetWindowsHookExW, ShowWindow, TranslateMessage, UnhookWindowsHookEx,
        UnregisterClassW, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, GWLP_USERDATA, GWL_STYLE,
        HC_ACTION, HHOOK, HMENU, HWND_TOP, IDC_ARROW, KBDLLHOOKSTRUCT, LLKHF_ALTDOWN,
        LLKHF_EXTENDED, LLKHF_INJECTED, MSG, SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOOWNERZORDER,
        SWP_NOSIZE, SWP_NOZORDER, SW_SHOW, WA_INACTIVE, WH_KEYBOARD_LL, WINDOWPLACEMENT,
        WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND,
        WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN,
        WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONDOWN,
        WM_RBUTTONUP, WM_SETFOCUS, WM_SIZE, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WM_USER,
        WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSEXW, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
        XBUTTON1, XBUTTON2,
    };

    use super::{SharedWindowState, ViewerWindowConfig, WindowError, WindowHandle};
    use crate::clipboard::ClipboardSync;
    use crate::decode::mf_hw::DecodedFrame;
    use crate::input_map::{
        codec_hud_label, compute_initial_window_size, compute_letterbox_rect, format_hud_title,
        format_hud_title_with_grab, modifier_bit_for_vk, pack_hook_key_wparam,
        quality_profile_from_wparam, quality_profile_to_wparam, resolve_hook_scancode,
        should_intercept_system_key, translate_android_shortcut,
        translate_win32_pointer_for_platform, unpack_hook_key_wparam, PointerEventKind,
        RemoteModifierTracker, SystemKeyDecision, VideoRect, MOD_ALT_MASK, MOD_CTRL_MASK,
        MOD_LALT, MOD_LCTRL, MOD_LSHIFT, MOD_RALT, MOD_RCTRL, MOD_RSHIFT, MOD_SHIFT_MASK,
        VK_1_CODE, VK_2_CODE, VK_3_CODE, VK_END_CODE, VK_G_CODE, VK_Q_CODE,
    };
    use crate::render_d3d11::D3d11VideoRenderer;

    pub const WM_APP_NEW_FRAME: u32 = WM_USER + 1;
    pub const WM_APP_UPDATE_TITLE: u32 = WM_USER + 2;
    pub const WM_APP_SHUTDOWN: u32 = WM_USER + 3;
    const WM_APP_HOOK_KEY: u32 = WM_USER + 4;
    const WM_APP_SEND_CTRL_ALT_DEL: u32 = WM_USER + 5;
    const WM_APP_TOGGLE_GRAB: u32 = WM_USER + 6;
    const WM_APP_SET_PROFILE: u32 = WM_USER + 7;

    const SHORTCUT_BIT_CAD: u8 = 1 << 0;
    const SHORTCUT_BIT_CLOSE: u8 = 1 << 1;
    const SHORTCUT_BIT_GRAB: u8 = 1 << 2;
    const SHORTCUT_BIT_PROFILE_1: u8 = 1 << 3;
    const SHORTCUT_BIT_PROFILE_2: u8 = 1 << 4;
    const SHORTCUT_BIT_PROFILE_3: u8 = 1 << 5;

    const TIMER_CLIPBOARD_ID: usize = 1;
    const TIMER_CLIPBOARD_MS: u32 = 350;

    /// Dark Velox slate background `#0B111E` encoded as Win32 `COLORREF` (`0x00BBGGRR`).
    const BG_COLORREF: COLORREF = COLORREF(0x001E_110B);

    /// Lock-free state accessed by `low_level_keyboard_proc` (zero mutexes inside hook callback).
    static ACTIVE_GRAB_HWND: AtomicIsize = AtomicIsize::new(0);
    static ACTIVE_GRAB_ENABLED: AtomicBool = AtomicBool::new(false);
    static GRAB_MODIFIERS: AtomicU32 = AtomicU32::new(0);
    static HOOK_SHORTCUT_HELD: AtomicU8 = AtomicU8::new(0);

    pub fn post_to_hwnd(raw: isize, msg: u32) {
        if raw == 0 {
            return;
        }
        let hwnd = HWND(raw as *mut c_void);
        // SAFETY: `PostMessageW` is thread-safe for posting custom notifications to the UI HWND.
        let _ = unsafe { PostMessageW(hwnd, msg, WPARAM(0), LPARAM(0)) };
    }

    fn to_wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn extract_lparam_point(lparam: LPARAM) -> (i32, i32) {
        let x = i32::from((lparam.0 & 0xFFFF) as u16 as i16);
        let y = i32::from(((lparam.0 >> 16) & 0xFFFF) as u16 as i16);
        (x, y)
    }

    fn key_down(vk: u16) -> bool {
        // SAFETY: `GetKeyState` queries the synchronous key state on the message thread.
        unsafe { GetKeyState(i32::from(vk)) < 0 }
    }

    fn async_key_down(vk: u16) -> bool {
        // SAFETY: `GetAsyncKeyState` is a side-effect-free query of current physical key state.
        unsafe { GetAsyncKeyState(i32::from(vk)) < 0 }
    }

    fn sample_async_modifiers() -> u32 {
        let mut mask = 0u32;
        if async_key_down(VK_LCONTROL.0) {
            mask |= MOD_LCTRL;
        }
        if async_key_down(VK_RCONTROL.0) {
            mask |= MOD_RCTRL;
        }
        if async_key_down(VK_LMENU.0) {
            mask |= MOD_LALT;
        }
        if async_key_down(VK_RMENU.0) {
            mask |= MOD_RALT;
        }
        if async_key_down(VK_LSHIFT.0) {
            mask |= MOD_LSHIFT;
        }
        if async_key_down(VK_RSHIFT.0) {
            mask |= MOD_RSHIFT;
        }
        mask
    }

    fn clear_grab_globals_if_owner(hwnd_raw: isize) {
        if hwnd_raw == 0 {
            return;
        }
        if ACTIVE_GRAB_HWND
            .compare_exchange(hwnd_raw, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            ACTIVE_GRAB_ENABLED.store(false, Ordering::Release);
            GRAB_MODIFIERS.store(0, Ordering::Release);
            HOOK_SHORTCUT_HELD.store(0, Ordering::Release);
        }
    }

    /// RAII guard for a thread-scoped `WH_KEYBOARD_LL` hook ensuring zero leaked hooks even on
    /// focus loss, early exit, or in-process viewer teardown.
    struct KeyboardHookGuard {
        hhook: HHOOK,
        hwnd_raw: isize,
    }

    impl KeyboardHookGuard {
        fn install(hwnd: HWND, hinstance: HINSTANCE) -> Option<Self> {
            let raw = hwnd.0 as isize;
            if raw == 0 {
                return None;
            }
            let init_mods = sample_async_modifiers();
            // If the user just re-enabled grab via Ctrl+Alt+Shift+G and is still holding G,
            // pre-mark the shortcut bit so key-repeat does not immediately toggle grab off again.
            let init_held = if (init_mods & MOD_CTRL_MASK) != 0
                && (init_mods & MOD_ALT_MASK) != 0
                && (init_mods & MOD_SHIFT_MASK) != 0
                && async_key_down(VK_G.0)
            {
                SHORTCUT_BIT_GRAB
            } else {
                0
            };
            GRAB_MODIFIERS.store(init_mods, Ordering::Release);
            HOOK_SHORTCUT_HELD.store(init_held, Ordering::Release);
            ACTIVE_GRAB_HWND.store(raw, Ordering::Release);
            ACTIVE_GRAB_ENABLED.store(true, Ordering::Release);

            // SAFETY: Installed on the UI thread that actively pumps `GetMessageW`; always
            // removed by `UnhookWindowsHookEx` in `Drop`.
            match unsafe {
                SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), hinstance, 0)
            } {
                Ok(hhook) if !hhook.is_invalid() => Some(Self {
                    hhook,
                    hwnd_raw: raw,
                }),
                Ok(_) => {
                    clear_grab_globals_if_owner(raw);
                    tracing::warn!("SetWindowsHookExW(WH_KEYBOARD_LL) returned invalid handle");
                    None
                }
                Err(err) => {
                    clear_grab_globals_if_owner(raw);
                    tracing::warn!(
                        error = %err,
                        "failed to install WH_KEYBOARD_LL system-key hook"
                    );
                    None
                }
            }
        }
    }

    impl Drop for KeyboardHookGuard {
        fn drop(&mut self) {
            clear_grab_globals_if_owner(self.hwnd_raw);
            if !self.hhook.is_invalid() {
                // SAFETY: `self.hhook` was returned by `SetWindowsHookExW` on this thread.
                let _ = unsafe { UnhookWindowsHookEx(self.hhook) };
                self.hhook = HHOOK::default();
            }
        }
    }

    /// Stack RAII guard guaranteeing `ACTIVE_GRAB_*` globals never point to a destroyed HWND.
    struct ActiveHwndCleanupGuard(isize);

    impl Drop for ActiveHwndCleanupGuard {
        fn drop(&mut self) {
            clear_grab_globals_if_owner(self.0);
        }
    }

    unsafe extern "system" fn low_level_keyboard_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code != HC_ACTION as i32 || lparam.0 == 0 {
            return unsafe { CallNextHookEx(HHOOK::default(), code, wparam, lparam) };
        }

        // SAFETY: For `HC_ACTION`, Windows guarantees `lparam` points to a valid `KBDLLHOOKSTRUCT`.
        let kbd = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };

        // Never intercept synthetic/injected events (avoids feedback loops on localhost sessions).
        if (kbd.flags.0 & LLKHF_INJECTED.0) != 0 {
            return unsafe { CallNextHookEx(HHOOK::default(), code, wparam, lparam) };
        }

        let msg = wparam.0 as u32;
        let pressed = match msg {
            WM_KEYDOWN | WM_SYSKEYDOWN => true,
            WM_KEYUP | WM_SYSKEYUP => false,
            _ => return unsafe { CallNextHookEx(HHOOK::default(), code, wparam, lparam) },
        };

        let vk = (kbd.vkCode & 0xFFFF) as u16;
        let mod_bit = modifier_bit_for_vk(vk);
        if mod_bit != 0 {
            if pressed {
                GRAB_MODIFIERS.fetch_or(mod_bit, Ordering::AcqRel);
            } else {
                GRAB_MODIFIERS.fetch_and(!mod_bit, Ordering::AcqRel);
            }
        }

        if !ACTIVE_GRAB_ENABLED.load(Ordering::Acquire) {
            return unsafe { CallNextHookEx(HHOOK::default(), code, wparam, lparam) };
        }
        let target_raw = ACTIVE_GRAB_HWND.load(Ordering::Acquire);
        if target_raw == 0 {
            return unsafe { CallNextHookEx(HHOOK::default(), code, wparam, lparam) };
        }

        // SAFETY: `GetForegroundWindow` is a fast lock-free user32 query verifying foreground focus.
        if unsafe { GetForegroundWindow() }.0 as isize != target_raw {
            return unsafe { CallNextHookEx(HHOOK::default(), code, wparam, lparam) };
        }

        // Swallow key-up of a previously triggered local viewer hotkey even if modifiers were released first.
        if !pressed {
            let shortcut_bit = match vk {
                VK_END_CODE => SHORTCUT_BIT_CAD,
                VK_Q_CODE => SHORTCUT_BIT_CLOSE,
                VK_G_CODE => SHORTCUT_BIT_GRAB,
                VK_1_CODE => SHORTCUT_BIT_PROFILE_1,
                VK_2_CODE => SHORTCUT_BIT_PROFILE_2,
                VK_3_CODE => SHORTCUT_BIT_PROFILE_3,
                _ => 0,
            };
            if shortcut_bit != 0
                && (HOOK_SHORTCUT_HELD.fetch_and(!shortcut_bit, Ordering::AcqRel) & shortcut_bit)
                    != 0
            {
                return LRESULT(1);
            }
        }

        let mods = GRAB_MODIFIERS.load(Ordering::Acquire);
        let ctrl_down = (mods & MOD_CTRL_MASK) != 0;
        let alt_down = (mods & MOD_ALT_MASK) != 0 || (kbd.flags.0 & LLKHF_ALTDOWN.0) != 0;
        let right_alt_down = (mods & MOD_RALT) != 0;
        let shift_down = (mods & MOD_SHIFT_MASK) != 0;
        let target_hwnd = HWND(target_raw as *mut c_void);

        match should_intercept_system_key(vk, ctrl_down, alt_down, right_alt_down, shift_down) {
            SystemKeyDecision::PassThrough => unsafe {
                CallNextHookEx(HHOOK::default(), code, wparam, lparam)
            },
            SystemKeyDecision::ForwardToRemote => {
                let raw_scan = (kbd.scanCode & 0xFFFF) as u16;
                let raw_ext = (kbd.flags.0 & LLKHF_EXTENDED.0) != 0;
                let (scan_code, extended) = resolve_hook_scancode(vk, raw_scan, raw_ext);
                let packed = pack_hook_key_wparam(scan_code, extended, pressed);
                // SAFETY: `PostMessageW` is non-blocking and safe from `WH_KEYBOARD_LL`.
                let _ = unsafe {
                    PostMessageW(
                        target_hwnd,
                        WM_APP_HOOK_KEY,
                        WPARAM(packed),
                        LPARAM(vk as isize),
                    )
                };
                LRESULT(1)
            }
            SystemKeyDecision::LocalSendCtrlAltDel => {
                if pressed
                    && (HOOK_SHORTCUT_HELD.fetch_or(SHORTCUT_BIT_CAD, Ordering::AcqRel)
                        & SHORTCUT_BIT_CAD)
                        == 0
                {
                    let _ = unsafe {
                        PostMessageW(target_hwnd, WM_APP_SEND_CTRL_ALT_DEL, WPARAM(0), LPARAM(0))
                    };
                }
                LRESULT(1)
            }
            SystemKeyDecision::LocalCloseViewer => {
                if pressed
                    && (HOOK_SHORTCUT_HELD.fetch_or(SHORTCUT_BIT_CLOSE, Ordering::AcqRel)
                        & SHORTCUT_BIT_CLOSE)
                        == 0
                {
                    let _ =
                        unsafe { PostMessageW(target_hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
                }
                LRESULT(1)
            }
            SystemKeyDecision::LocalToggleSystemKeyGrab => {
                if pressed
                    && (HOOK_SHORTCUT_HELD.fetch_or(SHORTCUT_BIT_GRAB, Ordering::AcqRel)
                        & SHORTCUT_BIT_GRAB)
                        == 0
                {
                    let _ = unsafe {
                        PostMessageW(target_hwnd, WM_APP_TOGGLE_GRAB, WPARAM(0), LPARAM(0))
                    };
                }
                LRESULT(1)
            }
            SystemKeyDecision::SetQualityProfile(profile) => {
                let shortcut_bit = match vk {
                    VK_1_CODE => SHORTCUT_BIT_PROFILE_1,
                    VK_2_CODE => SHORTCUT_BIT_PROFILE_2,
                    VK_3_CODE => SHORTCUT_BIT_PROFILE_3,
                    _ => 0,
                };
                if pressed
                    && (shortcut_bit == 0
                        || (HOOK_SHORTCUT_HELD.fetch_or(shortcut_bit, Ordering::AcqRel)
                            & shortcut_bit)
                            == 0)
                {
                    let _ = unsafe {
                        PostMessageW(
                            target_hwnd,
                            WM_APP_SET_PROFILE,
                            WPARAM(quality_profile_to_wparam(profile)),
                            LPARAM(0),
                        )
                    };
                }
                LRESULT(1)
            }
        }
    }

    struct Backbuffer {
        bg_brush: HBRUSH,
        mem_dc: HDC,
        bitmap: HBITMAP,
        old_bitmap: HGDIOBJ,
        width: i32,
        height: i32,
    }

    impl Backbuffer {
        fn new() -> Self {
            // SAFETY: Creates a solid brush for the `#0B111E` letterbox background.
            let bg_brush = unsafe { CreateSolidBrush(BG_COLORREF) };
            Self {
                bg_brush,
                mem_dc: HDC::default(),
                bitmap: HBITMAP::default(),
                old_bitmap: HGDIOBJ::default(),
                width: 0,
                height: 0,
            }
        }

        fn destroy_surface(&mut self) {
            if !self.mem_dc.is_invalid() {
                if !self.old_bitmap.is_invalid() {
                    // SAFETY: Restores original bitmap before deleting our offscreen HBITMAP.
                    let _ = unsafe { SelectObject(self.mem_dc, self.old_bitmap) };
                    self.old_bitmap = HGDIOBJ::default();
                }
                if !self.bitmap.is_invalid() {
                    // SAFETY: Deletes the offscreen HBITMAP.
                    let _ = unsafe { DeleteObject(HGDIOBJ::from(self.bitmap)) };
                    self.bitmap = HBITMAP::default();
                }
                // SAFETY: Deletes the memory DC.
                let _ = unsafe { DeleteDC(self.mem_dc) };
                self.mem_dc = HDC::default();
            }
            self.width = 0;
            self.height = 0;
        }

        fn destroy_all(&mut self) {
            self.destroy_surface();
            if !self.bg_brush.is_invalid() {
                // SAFETY: Deletes the solid background brush.
                let _ = unsafe { DeleteObject(HGDIOBJ::from(self.bg_brush)) };
                self.bg_brush = HBRUSH::default();
            }
        }

        fn ensure_size(&mut self, paint_dc: HDC, width: i32, height: i32) -> bool {
            if width <= 0 || height <= 0 {
                return false;
            }
            if !self.mem_dc.is_invalid() && self.width == width && self.height == height {
                return true;
            }

            self.destroy_surface();

            // SAFETY: Creates a compatible memory DC and bitmap for flicker-free presentation.
            let mem_dc = unsafe { CreateCompatibleDC(paint_dc) };
            if mem_dc.is_invalid() {
                return false;
            }
            let bitmap = unsafe { CreateCompatibleBitmap(paint_dc, width, height) };
            if bitmap.is_invalid() {
                let _ = unsafe { DeleteDC(mem_dc) };
                return false;
            }
            let old_bitmap = unsafe { SelectObject(mem_dc, HGDIOBJ::from(bitmap)) };
            self.mem_dc = mem_dc;
            self.bitmap = bitmap;
            self.old_bitmap = old_bitmap;
            self.width = width;
            self.height = height;
            true
        }

        fn paint(
            &mut self,
            paint_dc: HDC,
            client_rect: &RECT,
            frame: Option<&DecodedFrame>,
            video_rect: VideoRect,
        ) {
            let client_w = client_rect.right - client_rect.left;
            let client_h = client_rect.bottom - client_rect.top;
            if client_w <= 0 || client_h <= 0 {
                return;
            }

            let target_dc = if self.ensure_size(paint_dc, client_w, client_h) {
                self.mem_dc
            } else {
                paint_dc
            };

            if !self.bg_brush.is_invalid() {
                // SAFETY: Fills client bounds with `#0B111E` before drawing the video frame.
                unsafe { FillRect(target_dc, client_rect, self.bg_brush) };
            }

            if let Some(frame) = frame {
                let expected_bytes = (frame.width as usize)
                    .saturating_mul(frame.height as usize)
                    .saturating_mul(4);
                if let (Ok(fw), Ok(fh)) = (i32::try_from(frame.width), i32::try_from(frame.height))
                {
                    if fw > 0 && fh > 0 && video_rect.width > 0 && video_rect.height > 0 {
                        if let Ok(bgra) = frame.to_bgra() {
                            if bgra.len() >= expected_bytes {
                                let bmi = BITMAPINFO {
                                    bmiHeader: BITMAPINFOHEADER {
                                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                                        biWidth: fw,
                                        // Negative height specifies a top-down DIB matching `to_bgra`.
                                        biHeight: -fh,
                                        biPlanes: 1,
                                        biBitCount: 32,
                                        biCompression: BI_RGB.0,
                                        biSizeImage: 0,
                                        biXPelsPerMeter: 0,
                                        biYPelsPerMeter: 0,
                                        biClrUsed: 0,
                                        biClrImportant: 0,
                                    },
                                    bmiColors: [Default::default()],
                                };

                                // SAFETY: `bgra` holds at least `width * height * 4` bytes and `bmi`
                                // describes the exact top-down 32bpp BGRA layout. `COLORONCOLOR`
                                // avoids GDI's ultra-slow software `HALFTONE` filter on fallback.
                                unsafe {
                                    SetStretchBltMode(target_dc, COLORONCOLOR);
                                    StretchDIBits(
                                        target_dc,
                                        video_rect.x,
                                        video_rect.y,
                                        video_rect.width,
                                        video_rect.height,
                                        0,
                                        0,
                                        fw,
                                        fh,
                                        Some(bgra.as_ptr().cast()),
                                        &bmi,
                                        DIB_RGB_COLORS,
                                        SRCCOPY,
                                    );
                                }
                            }
                        }
                    }
                }
            }

            if target_dc == self.mem_dc {
                // SAFETY: Atomic blit from offscreen backbuffer to the window paint DC.
                let _ = unsafe {
                    BitBlt(
                        paint_dc,
                        0,
                        0,
                        client_w,
                        client_h,
                        self.mem_dc,
                        0,
                        0,
                        SRCCOPY,
                    )
                };
            }
        }
    }

    impl Drop for Backbuffer {
        fn drop(&mut self) {
            self.destroy_all();
        }
    }

    struct WindowState {
        host_platform: PlatformKind,
        capabilities: DeviceCapabilities,
        session: Arc<QuicClientSession>,
        clipboard: Arc<Mutex<ClipboardSync>>,
        shared: Arc<SharedWindowState>,
        hinstance: HINSTANCE,
        current_frame: Option<Arc<DecodedFrame>>,
        video_w: u16,
        video_h: u16,
        client_w: i32,
        client_h: i32,
        video_rect: VideoRect,
        left_button_down: bool,
        pending_high_surrogate: Option<u16>,
        is_fullscreen: bool,
        saved_style: WINDOW_STYLE,
        saved_placement: WINDOWPLACEMENT,
        system_key_grab_enabled: bool,
        has_focus: bool,
        keyboard_hook: Option<KeyboardHookGuard>,
        held_modifiers: RemoteModifierTracker,
        d3d11: Option<D3d11VideoRenderer>,
        d3d11_in_use: bool,
        d3d11_retry_after: Option<std::time::Instant>,
        d3d11_retry_attempts: u8,
        backbuffer: Option<Backbuffer>,
    }

    enum KeyAction {
        Handled,
        ToggleFullscreen,
        SendCtrlAltDel,
        CloseViewer,
        ToggleSystemKeyGrab,
        SetQualityProfile(QualityProfile),
        PassToDefWindowProc,
    }

    enum HookSyncAction {
        Noop,
        Install(HINSTANCE),
        Uninstall(Option<KeyboardHookGuard>),
    }

    /// Emits `KEYUP` events for every modifier currently held down on the remote Windows host,
    /// clears `state.held_modifiers`, and resets `GRAB_MODIFIERS`.
    /// Returns the number of modifier release events queued.
    fn release_held_modifiers(state: &mut WindowState) -> usize {
        GRAB_MODIFIERS.store(0, Ordering::Release);
        let releases = state.held_modifiers.take_release_events();
        let count = releases.len();
        if state.host_platform == PlatformKind::Windows {
            for ev in releases {
                let _ = state.session.send_input(ev);
            }
        }
        count
    }

    /// Synchronizes the `WH_KEYBOARD_LL` hook lifecycle with focus and `system_key_grab_enabled`
    /// without holding any `RefCell<WindowState>` borrow across Win32 API calls.
    fn sync_keyboard_hook(hwnd: HWND) {
        let action = with_state_mut(hwnd, |state| {
            let should_grab = state.host_platform == PlatformKind::Windows
                && state.system_key_grab_enabled
                && state.has_focus;
            if should_grab {
                if state.keyboard_hook.is_none() {
                    HookSyncAction::Install(state.hinstance)
                } else {
                    HookSyncAction::Noop
                }
            } else {
                let guard = state.keyboard_hook.take();
                let _ = release_held_modifiers(state);
                if guard.is_some() {
                    HookSyncAction::Uninstall(guard)
                } else {
                    HookSyncAction::Noop
                }
            }
        })
        .unwrap_or(HookSyncAction::Noop);

        match action {
            HookSyncAction::Noop => {}
            HookSyncAction::Install(hinstance) => {
                if let Some(guard) = KeyboardHookGuard::install(hwnd, hinstance) {
                    let mut guard_slot = Some(guard);
                    let _ = with_state_mut(hwnd, |state| {
                        let still_valid = state.host_platform == PlatformKind::Windows
                            && state.system_key_grab_enabled
                            && state.has_focus
                            && state.keyboard_hook.is_none();
                        if still_valid {
                            state.keyboard_hook = guard_slot.take();
                        }
                    });
                    // Drop outside any `RefCell<WindowState>` borrow if state changed or vanished.
                    drop(guard_slot);
                }
            }
            HookSyncAction::Uninstall(guard) => {
                drop(guard);
                clear_grab_globals_if_owner(hwnd.0 as isize);
            }
        }
    }

    /// Formats the current viewer HUD title directly from live UI-thread state so instant
    /// profile/grab switches and async stats ticks can never stomp on each other.
    fn format_title_from_state(state: &WindowState) -> String {
        let stats = state.shared.last_stats.lock().ok().and_then(|g| *g);
        let codec = CodecId::try_from(state.shared.active_codec.load(Ordering::Acquire))
            .unwrap_or(CodecId::H264);
        let profile =
            quality_profile_from_wparam(state.shared.active_profile.load(Ordering::Acquire))
                .unwrap_or(QualityProfile::Auto);
        format_hud_title_with_grab(
            state.host_platform,
            (u32::from(state.video_w), u32::from(state.video_h)),
            codec_hud_label(codec),
            profile,
            stats,
            state.system_key_grab_enabled,
        )
    }

    /// Toggles Windows system-key grab (`Ctrl+Alt+Shift+G`), updates the hook immediately, and
    /// refreshes the HUD window title (`[Keys: Remote]` / `[Keys: Local]`).
    fn toggle_system_key_grab(hwnd: HWND) {
        let updated = with_state_mut(hwnd, |state| {
            if state.host_platform != PlatformKind::Windows {
                return None;
            }
            state.system_key_grab_enabled = !state.system_key_grab_enabled;
            let enabled = state.system_key_grab_enabled;
            state
                .shared
                .system_key_grab_enabled
                .store(enabled, Ordering::Release);
            if let Ok(mut pending) = state.shared.latest_title.lock() {
                *pending = None;
            }
            let title = format_title_from_state(state);
            Some((enabled, title))
        })
        .flatten();

        if let Some((enabled, title)) = updated {
            tracing::info!(
                system_key_grab_enabled = enabled,
                "toggled Windows system-key grab mode via Ctrl+Alt+Shift+G"
            );
            sync_keyboard_hook(hwnd);
            let wide = to_wide_nul(&title);
            let _ = unsafe { SetWindowTextW(hwnd, PCWSTR::from_raw(wide.as_ptr())) };
        }
    }

    /// Applies a live quality profile switch (`Ctrl+Alt+1`/`2`/`3` or `WM_APP_SET_PROFILE`),
    /// releases remote modifiers held prior to the local hotkey (without touching `GRAB_MODIFIERS`),
    /// and immediately updates the HUD titlebar without holding `RefCell<WindowState>` across
    /// Win32 API calls.
    fn apply_quality_profile(hwnd: HWND, profile: QualityProfile) {
        let updated = with_state_mut(hwnd, |state| {
            // Drain any Ctrl/Alt already forwarded to the remote PC before 1/2/3 was intercepted
            // so releasing Alt locally does not trigger an orphan menu-bar focus on the host.
            let releases = state.held_modifiers.take_release_events();
            if !releases.is_empty() {
                state.send_events(releases);
            }
            match state.session.set_quality_profile(profile) {
                Ok(target_kbps) => {
                    state
                        .shared
                        .active_profile
                        .store(quality_profile_to_wparam(profile), Ordering::Release);
                    if let Ok(mut pending) = state.shared.latest_title.lock() {
                        *pending = None;
                    }
                    let title = format_title_from_state(state);
                    Some((target_kbps, title))
                }
                Err(err) => {
                    tracing::warn!(
                        profile = ?profile,
                        error = %err,
                        "failed to switch live quality profile"
                    );
                    None
                }
            }
        })
        .flatten();

        if let Some((target_kbps, title)) = updated {
            tracing::info!(
                profile = ?profile,
                target_kbps,
                "switched live quality profile"
            );
            let wide = to_wide_nul(&title);
            let _ = unsafe { SetWindowTextW(hwnd, PCWSTR::from_raw(wide.as_ptr())) };
        }
    }

    /// Borrows `WindowState` immutably from `GWLP_USERDATA` for the duration of `f`.
    /// Never holds a borrow across caller Win32 API calls and never panics on re-entrancy.
    #[inline]
    fn with_state<R>(hwnd: HWND, f: impl FnOnce(&WindowState) -> R) -> Option<R> {
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut RefCell<WindowState>;
        if ptr.is_null() {
            return None;
        }
        // SAFETY: `ptr` points to the heap-allocated `RefCell<WindowState>` stored in
        // `GWLP_USERDATA` on the UI thread; the borrow ends before returning.
        let cell: &RefCell<WindowState> = unsafe { &*ptr };
        cell.try_borrow().ok().map(|guard| f(&guard))
    }

    /// Borrows `WindowState` mutably from `GWLP_USERDATA` for the duration of `f`.
    /// Never holds a borrow across caller Win32 API calls and never panics on re-entrancy.
    #[inline]
    fn with_state_mut<R>(hwnd: HWND, f: impl FnOnce(&mut WindowState) -> R) -> Option<R> {
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut RefCell<WindowState>;
        if ptr.is_null() {
            return None;
        }
        // SAFETY: `ptr` points to the heap-allocated `RefCell<WindowState>` stored in
        // `GWLP_USERDATA` on the UI thread; the borrow ends before returning.
        let cell: &RefCell<WindowState> = unsafe { &*ptr };
        cell.try_borrow_mut().ok().map(|mut guard| f(&mut guard))
    }

    const D3D11_MAX_RECOVERY_RETRIES: u8 = 5;
    const D3D11_RETRY_BACKOFF: std::time::Duration = std::time::Duration::from_secs(1);

    enum D3d11Acquire {
        InUse,
        Unavailable,
        Ready {
            renderer: Option<D3d11VideoRenderer>,
            frame: Option<Arc<DecodedFrame>>,
            video_rect: VideoRect,
            cw: i32,
            ch: i32,
        },
    }

    /// Presents the current frame via D3D11 without holding a `RefCell<WindowState>` borrow
    /// across DXGI/D3D11 calls. Returns `true` if D3D11 handled presentation (or is actively
    /// presenting / minimized), or `false` if the caller should paint with the GDI fallback.
    fn present_with_d3d11(hwnd: HWND) -> bool {
        let acquired = with_state_mut(hwnd, |state| {
            // Re-entrant WM_PAINT/WM_SIZE while ResizeBuffers/Present/CreateSwapChain is on the
            // stack: never fall through to illegal GDI BitBlt over a FLIP_DISCARD SwapChain.
            if state.d3d11_in_use {
                return D3d11Acquire::InUse;
            }
            if let Some(renderer) = state.d3d11.take() {
                state.d3d11_in_use = true;
                return D3d11Acquire::Ready {
                    renderer: Some(renderer),
                    frame: state.current_frame.clone(),
                    video_rect: state.video_rect,
                    cw: state.client_w,
                    ch: state.client_h,
                };
            }
            // Retry D3D11 recovery after transient GPU TDR or display hot-plug backoff.
            if state.client_w > 0
                && state.client_h > 0
                && state.d3d11_retry_attempts < D3D11_MAX_RECOVERY_RETRIES
                && state
                    .d3d11_retry_after
                    .is_some_and(|at| std::time::Instant::now() >= at)
            {
                state.d3d11_in_use = true;
                state.d3d11_retry_after = None;
                state.d3d11_retry_attempts = state.d3d11_retry_attempts.saturating_add(1);
                return D3d11Acquire::Ready {
                    renderer: None,
                    frame: state.current_frame.clone(),
                    video_rect: state.video_rect,
                    cw: state.client_w,
                    ch: state.client_h,
                };
            }
            D3d11Acquire::Unavailable
        })
        .unwrap_or(D3d11Acquire::Unavailable);

        let (renderer_opt, frame, video_rect, cw, ch) = match acquired {
            D3d11Acquire::InUse => return true,
            D3d11Acquire::Unavailable => return false,
            D3d11Acquire::Ready {
                renderer,
                frame,
                video_rect,
                cw,
                ch,
            } => (renderer, frame, video_rect, cw, ch),
        };

        if cw <= 0 || ch <= 0 {
            let _ = with_state_mut(hwnd, |state| {
                if state.d3d11.is_none() {
                    state.d3d11 = renderer_opt;
                }
                state.d3d11_in_use = false;
            });
            return true;
        }

        if let Some(mut renderer) = renderer_opt {
            match renderer.render(frame.as_deref(), video_rect, cw as u32, ch as u32) {
                Ok(()) => {
                    let _ = with_state_mut(hwnd, |state| {
                        if state.d3d11.is_none() {
                            state.d3d11 = Some(renderer);
                        }
                        state.d3d11_retry_attempts = 0;
                        state.d3d11_retry_after = None;
                        state.d3d11_in_use = false;
                    });
                    return true;
                }
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "D3D11 presentation failed; attempting device recovery"
                    );
                    drop(renderer);
                }
            }
        }

        // Do not recreate if `WM_DESTROY` detached state while rendering.
        if with_state(hwnd, |_| ()).is_none() {
            return true;
        }

        match D3d11VideoRenderer::new(hwnd, cw as u32, ch as u32) {
            Ok(mut recovered) => {
                match recovered.render(frame.as_deref(), video_rect, cw as u32, ch as u32) {
                    Ok(()) => {
                        tracing::info!("D3D11 video renderer recovered cleanly");
                        let _ = with_state_mut(hwnd, |state| {
                            if state.d3d11.is_none() {
                                state.d3d11 = Some(recovered);
                            }
                            state.d3d11_retry_attempts = 0;
                            state.d3d11_retry_after = None;
                            state.d3d11_in_use = false;
                        });
                        true
                    }
                    Err(retry_err) => {
                        drop(recovered);
                        tracing::warn!(
                            error = %retry_err,
                            "D3D11 post-recovery render failed; using temporary GDI fallback"
                        );
                        let _ = with_state_mut(hwnd, |state| {
                            if state.d3d11_retry_attempts < D3D11_MAX_RECOVERY_RETRIES {
                                state.d3d11_retry_after =
                                    Some(std::time::Instant::now() + D3D11_RETRY_BACKOFF);
                            }
                            state.d3d11_in_use = false;
                        });
                        false
                    }
                }
            }
            Err(recreate_err) => {
                tracing::warn!(
                    error = %recreate_err,
                    "D3D11 recovery failed; using temporary GDI fallback"
                );
                let _ = with_state_mut(hwnd, |state| {
                    if state.d3d11_retry_attempts < D3D11_MAX_RECOVERY_RETRIES {
                        state.d3d11_retry_after =
                            Some(std::time::Instant::now() + D3D11_RETRY_BACKOFF);
                    }
                    state.d3d11_in_use = false;
                });
                false
            }
        }
    }

    /// Toggles borderless fullscreen without holding any `RefCell<WindowState>` borrow across
    /// Win32 API calls (`GetWindowPlacement`, `SetWindowLongPtrW`, `SetWindowPlacement`,
    /// `SetWindowPos`) that can synchronously re-enter `viewer_wnd_proc`.
    fn toggle_fullscreen(hwnd: HWND) {
        let Some(is_fullscreen) = with_state(hwnd, |state| state.is_fullscreen) else {
            return;
        };

        if !is_fullscreen {
            let mut placement = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            if unsafe { GetWindowPlacement(hwnd, &mut placement) }.is_err() {
                return;
            }
            let style = WINDOW_STYLE(unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32);
            let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY) };
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if unsafe { GetMonitorInfoW(monitor, &mut mi) }.0 == 0 {
                return;
            }

            let committed = with_state_mut(hwnd, |state| {
                if state.is_fullscreen {
                    return false;
                }
                state.saved_placement = placement;
                state.saved_style = style;
                state.is_fullscreen = true;
                true
            })
            .unwrap_or(false);
            if !committed {
                return;
            }

            let borderless = (style & !WS_OVERLAPPEDWINDOW) | WS_POPUP | WS_VISIBLE;
            unsafe {
                SetWindowLongPtrW(hwnd, GWL_STYLE, borderless.0 as isize);
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOP,
                    mi.rcMonitor.left,
                    mi.rcMonitor.top,
                    mi.rcMonitor.right - mi.rcMonitor.left,
                    mi.rcMonitor.bottom - mi.rcMonitor.top,
                    SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
                );
            }
        } else {
            let Some((saved_style, saved_placement)) = with_state_mut(hwnd, |state| {
                if !state.is_fullscreen {
                    return None;
                }
                state.is_fullscreen = false;
                Some((state.saved_style, state.saved_placement))
            })
            .flatten() else {
                return;
            };

            unsafe {
                SetWindowLongPtrW(hwnd, GWL_STYLE, saved_style.0 as isize);
                let _ = SetWindowPlacement(hwnd, &saved_placement);
                let _ = SetWindowPos(
                    hwnd,
                    HWND::default(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE
                        | SWP_NOSIZE
                        | SWP_NOZORDER
                        | SWP_NOOWNERZORDER
                        | SWP_FRAMECHANGED,
                );
            }
        }
    }

    #[derive(Clone, Copy)]
    struct KeyModifiers {
        ctrl: bool,
        alt: bool,
        right_alt: bool,
        shift: bool,
    }

    impl WindowState {
        fn recompute_video_rect(&mut self) {
            self.video_rect = compute_letterbox_rect(
                self.client_w,
                self.client_h,
                self.video_w,
                self.video_h,
            );
        }

        fn send_events(&self, events: Vec<InputEvent>) {
            for ev in events {
                let _ = self.session.send_input(ev);
            }
        }

        fn handle_key(
            &mut self,
            wparam: WPARAM,
            lparam: LPARAM,
            pressed: bool,
            mods: KeyModifiers,
        ) -> KeyAction {
            let vk = (wparam.0 & 0xFFFF) as u16;
            let scan_code = ((lparam.0 >> 16) & 0xFF) as u16;
            let extended = ((lparam.0 >> 24) & 1) != 0;
            let is_repeat = ((lparam.0 >> 30) & 1) != 0;
            let ctrl_down = mods.ctrl;
            let alt_down = mods.alt;
            let right_alt_down = mods.right_alt;
            let shift_down = mods.shift;

            // Local viewer hotkeys (also work when system-key grab is disabled or on Android).
            if ctrl_down && alt_down && shift_down && vk == VK_Q.0 {
                return if pressed && !is_repeat {
                    KeyAction::CloseViewer
                } else {
                    KeyAction::Handled
                };
            }
            if self.host_platform == PlatformKind::Windows
                && ctrl_down
                && alt_down
                && shift_down
                && vk == VK_G.0
            {
                return if pressed && !is_repeat {
                    KeyAction::ToggleSystemKeyGrab
                } else {
                    KeyAction::Handled
                };
            }
            if self.host_platform == PlatformKind::Windows && ctrl_down && alt_down && vk == VK_END.0
            {
                return if pressed && !is_repeat {
                    KeyAction::SendCtrlAltDel
                } else {
                    KeyAction::Handled
                };
            }
            if ctrl_down && alt_down && !right_alt_down && !shift_down {
                let target_profile = match vk {
                    VK_1_CODE => Some(QualityProfile::CellularLow),
                    VK_2_CODE => Some(QualityProfile::Auto),
                    VK_3_CODE => Some(QualityProfile::LanUltra),
                    _ => None,
                };
                if let Some(profile) = target_profile {
                    return if pressed && !is_repeat {
                        KeyAction::SetQualityProfile(profile)
                    } else {
                        KeyAction::Handled
                    };
                }
            }

            // Allow standard local Alt+F4 window close only when remote system-key grab is off.
            if vk == VK_F4.0
                && alt_down
                && !(self.host_platform == PlatformKind::Windows && self.system_key_grab_enabled)
            {
                return KeyAction::PassToDefWindowProc;
            }

            // Existing local viewer hotkeys (F11 fullscreen, Ctrl+Alt+K keyframe IDR).
            if pressed && !is_repeat && vk == VK_F11.0 {
                return KeyAction::ToggleFullscreen;
            }
            if pressed && !is_repeat && vk == VK_K.0 && ctrl_down && alt_down {
                tracing::info!("manual keyframe requested via Ctrl+Alt+K");
                let _ = self.session.request_keyframe();
                return KeyAction::Handled;
            }

            match self.host_platform {
                PlatformKind::Windows => {
                    self.held_modifiers.record_key(scan_code, extended, pressed);
                    let _ = self.session.send_input(InputEvent::Key {
                        scan_code,
                        extended,
                        pressed,
                    });
                    KeyAction::Handled
                }
                PlatformKind::Android => {
                    if let Some(action) = translate_android_shortcut(vk, alt_down) {
                        if pressed && !is_repeat {
                            let _ = self
                                .session
                                .send_input(InputEvent::AndroidAction { action });
                        }
                        return KeyAction::Handled;
                    }
                    // Forward non-shortcut key events as well so Android hosts that support
                    // physical keycodes (Enter, Backspace, arrows, etc.) receive them.
                    let _ = self.session.send_input(InputEvent::Key {
                        scan_code,
                        extended,
                        pressed,
                    });
                    KeyAction::Handled
                }
            }
        }

        fn handle_char(&mut self, wparam: WPARAM) {
            if self.host_platform != PlatformKind::Android {
                return;
            }
            let code_unit = (wparam.0 & 0xFFFF) as u16;
            if (0xD800..=0xDBFF).contains(&code_unit) {
                self.pending_high_surrogate = Some(code_unit);
                return;
            }
            let ch = if (0xDC00..=0xDFFF).contains(&code_unit) {
                let Some(hi) = self.pending_high_surrogate.take() else {
                    return;
                };
                match char::decode_utf16([hi, code_unit]).next() {
                    Some(Ok(c)) => c,
                    _ => return,
                }
            } else {
                self.pending_high_surrogate = None;
                let Some(c) = char::from_u32(u32::from(code_unit)) else {
                    return;
                };
                c
            };

            if ch.is_control() {
                return;
            }
            let _ = self.session.send_input(InputEvent::TextInput {
                text: ch.to_string(),
            });
        }
    }

    unsafe extern "system" fn viewer_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let state_ptr =
            unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut RefCell<WindowState>;
        if state_ptr.is_null() {
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }

        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_SIZE => {
                let mut rc = RECT::default();
                if unsafe { GetClientRect(hwnd, &mut rc) }.is_ok() {
                    let cw = rc.right - rc.left;
                    let ch = rc.bottom - rc.top;
                    let _ = with_state_mut(hwnd, |state| {
                        state.client_w = cw;
                        state.client_h = ch;
                        state.recompute_video_rect();
                    });
                    if cw > 0 && ch > 0 && !present_with_d3d11(hwnd) {
                        let _ = unsafe { InvalidateRect(hwnd, None, BOOL(0)) };
                    }
                }
                LRESULT(0)
            }
            WM_APP_NEW_FRAME => {
                let (has_frame, refreshed_title) = with_state_mut(hwnd, |state| {
                    let next_frame = state
                        .shared
                        .latest_frame
                        .lock()
                        .ok()
                        .and_then(|mut slot| slot.take());
                    if let Some(frame) = next_frame {
                        let new_w = frame.width.min(u32::from(u16::MAX)) as u16;
                        let new_h = frame.height.min(u32::from(u16::MAX)) as u16;
                        let dims_changed = new_w != state.video_w || new_h != state.video_h;
                        state.video_w = new_w;
                        state.video_h = new_h;
                        state.current_frame = Some(Arc::new(frame));
                        state.recompute_video_rect();
                        let title = if dims_changed {
                            Some(format_title_from_state(state))
                        } else {
                            None
                        };
                        (true, title)
                    } else {
                        (false, None)
                    }
                })
                .unwrap_or((false, None));

                if let Some(title) = refreshed_title {
                    let wide = to_wide_nul(&title);
                    let _ = unsafe { SetWindowTextW(hwnd, PCWSTR::from_raw(wide.as_ptr())) };
                }

                // Present immediately via D3D11 (zero InvalidateRect -> WM_PAINT delay);
                // only fall back to GDI invalidation when D3D11 is unavailable.
                if has_frame && !present_with_d3d11(hwnd) {
                    let _ = unsafe { InvalidateRect(hwnd, None, BOOL(0)) };
                }
                LRESULT(0)
            }
            WM_APP_UPDATE_TITLE => {
                let next_title = with_state(hwnd, |state| {
                    if let Ok(mut g) = state.shared.latest_title.lock() {
                        let _ = g.take();
                    }
                    format_title_from_state(state)
                });
                if let Some(title) = next_title {
                    let wide = to_wide_nul(&title);
                    let _ = unsafe { SetWindowTextW(hwnd, PCWSTR::from_raw(wide.as_ptr())) };
                }
                LRESULT(0)
            }
            WM_APP_SHUTDOWN => {
                let _ = with_state_mut(hwnd, |state| {
                    state.has_focus = false;
                    let _ = release_held_modifiers(state);
                });
                sync_keyboard_hook(hwnd);
                let _ = unsafe { DestroyWindow(hwnd) };
                LRESULT(0)
            }
            WM_APP_HOOK_KEY => {
                let (scan_code, extended, pressed) = unpack_hook_key_wparam(wparam.0);
                let _ = with_state_mut(hwnd, |state| {
                    if state.host_platform != PlatformKind::Windows || scan_code == 0 {
                        return;
                    }
                    state.held_modifiers.record_key(scan_code, extended, pressed);
                    let _ = state.session.send_input(InputEvent::Key {
                        scan_code,
                        extended,
                        pressed,
                    });
                });
                LRESULT(0)
            }
            WM_APP_SEND_CTRL_ALT_DEL => {
                let _ = with_state_mut(hwnd, |state| {
                    if state.host_platform == PlatformKind::Windows {
                        // Release held modifiers (Ctrl+Alt from Ctrl+Alt+End) BEFORE SAS so the
                        // remote Windows desktop never wakes with stuck modifiers.
                        let _ = release_held_modifiers(state);
                        tracing::info!(
                            "sending Ctrl+Alt+Del (SAS) to remote Windows host via Ctrl+Alt+End"
                        );
                        let _ = state.session.send_input(InputEvent::SystemCommand {
                            command: SystemCommand::SendCtrlAltDel,
                        });
                    }
                });
                LRESULT(0)
            }
            WM_APP_TOGGLE_GRAB => {
                toggle_system_key_grab(hwnd);
                LRESULT(0)
            }
            WM_APP_SET_PROFILE => {
                if let Some(profile) = quality_profile_from_wparam(wparam.0) {
                    apply_quality_profile(hwnd, profile);
                } else {
                    tracing::debug!(
                        wparam = wparam.0,
                        "ignoring WM_APP_SET_PROFILE with out-of-range profile index"
                    );
                }
                LRESULT(0)
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let paint_dc = unsafe { BeginPaint(hwnd, &mut ps) };
                if !paint_dc.is_invalid() {
                    let mut rc = RECT::default();
                    if unsafe { GetClientRect(hwnd, &mut rc) }.is_ok() {
                        let cw = rc.right - rc.left;
                        let ch = rc.bottom - rc.top;
                        let _ = with_state_mut(hwnd, |state| {
                            state.client_w = cw;
                            state.client_h = ch;
                            state.recompute_video_rect();
                        });
                        if !present_with_d3d11(hwnd) {
                            let paint_ctx = with_state_mut(hwnd, |state| {
                                (
                                    state.backbuffer.take(),
                                    state.current_frame.clone(),
                                    state.video_rect,
                                )
                            });
                            if let Some((Some(mut backbuffer), frame, video_rect)) = paint_ctx {
                                backbuffer.paint(paint_dc, &rc, frame.as_deref(), video_rect);
                                let _unrestored = with_state_mut(hwnd, |state| {
                                    if state.backbuffer.is_none() {
                                        state.backbuffer = Some(backbuffer);
                                        None
                                    } else {
                                        Some(backbuffer)
                                    }
                                });
                            }
                        }
                    }
                    let _ = unsafe { EndPaint(hwnd, &ps) };
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let (px, py) = extract_lparam_point(lparam);
                let _ = with_state(hwnd, |state| {
                    let events = translate_win32_pointer_for_platform(
                        state.host_platform,
                        PointerEventKind::Move {
                            left_button_down: state.left_button_down,
                        },
                        px,
                        py,
                        state.video_rect,
                    );
                    state.send_events(events);
                });
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let (px, py) = extract_lparam_point(lparam);
                let _ = with_state_mut(hwnd, |state| {
                    state.left_button_down = true;
                });
                let _ = unsafe { SetCapture(hwnd) };
                let _ = with_state(hwnd, |state| {
                    let events = translate_win32_pointer_for_platform(
                        state.host_platform,
                        PointerEventKind::Button {
                            button: MouseButton::Left,
                            pressed: true,
                        },
                        px,
                        py,
                        state.video_rect,
                    );
                    state.send_events(events);
                });
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (px, py) = extract_lparam_point(lparam);
                let was_down = with_state_mut(hwnd, |state| {
                    let prev = state.left_button_down;
                    state.left_button_down = false;
                    prev
                })
                .unwrap_or(false);
                if was_down {
                    let _ = unsafe { ReleaseCapture() };
                }
                let _ = with_state(hwnd, |state| {
                    let events = translate_win32_pointer_for_platform(
                        state.host_platform,
                        PointerEventKind::Button {
                            button: MouseButton::Left,
                            pressed: false,
                        },
                        px,
                        py,
                        state.video_rect,
                    );
                    state.send_events(events);
                });
                LRESULT(0)
            }
            WM_RBUTTONDOWN | WM_RBUTTONUP => {
                let (px, py) = extract_lparam_point(lparam);
                let pressed = msg == WM_RBUTTONDOWN;
                let _ = with_state(hwnd, |state| {
                    let events = translate_win32_pointer_for_platform(
                        state.host_platform,
                        PointerEventKind::Button {
                            button: MouseButton::Right,
                            pressed,
                        },
                        px,
                        py,
                        state.video_rect,
                    );
                    state.send_events(events);
                });
                LRESULT(0)
            }
            WM_MBUTTONDOWN | WM_MBUTTONUP => {
                let (px, py) = extract_lparam_point(lparam);
                let pressed = msg == WM_MBUTTONDOWN;
                let _ = with_state(hwnd, |state| {
                    let events = translate_win32_pointer_for_platform(
                        state.host_platform,
                        PointerEventKind::Button {
                            button: MouseButton::Middle,
                            pressed,
                        },
                        px,
                        py,
                        state.video_rect,
                    );
                    state.send_events(events);
                });
                LRESULT(0)
            }
            WM_XBUTTONDOWN | WM_XBUTTONUP => {
                let (px, py) = extract_lparam_point(lparam);
                let pressed = msg == WM_XBUTTONDOWN;
                let xbtn = ((wparam.0 >> 16) & 0xFFFF) as u16;
                let button = if xbtn == XBUTTON1 {
                    Some(MouseButton::Back)
                } else if xbtn == XBUTTON2 {
                    Some(MouseButton::Forward)
                } else {
                    None
                };
                if let Some(button) = button {
                    let _ = with_state(hwnd, |state| {
                        let events = translate_win32_pointer_for_platform(
                            state.host_platform,
                            PointerEventKind::Button { button, pressed },
                            px,
                            py,
                            state.video_rect,
                        );
                        state.send_events(events);
                    });
                }
                LRESULT(1)
            }
            WM_MOUSEWHEEL => {
                let dy = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
                let _ = with_state(hwnd, |state| {
                    let events = translate_win32_pointer_for_platform(
                        state.host_platform,
                        PointerEventKind::Wheel { dx: 0, dy },
                        0,
                        0,
                        state.video_rect,
                    );
                    state.send_events(events);
                });
                LRESULT(0)
            }
            WM_MOUSEHWHEEL => {
                let dx = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
                let _ = with_state(hwnd, |state| {
                    let events = translate_win32_pointer_for_platform(
                        state.host_platform,
                        PointerEventKind::Wheel { dx, dy: 0 },
                        0,
                        0,
                        state.video_rect,
                    );
                    state.send_events(events);
                });
                LRESULT(0)
            }
            WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
                let pressed = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
                let mods = KeyModifiers {
                    ctrl: key_down(VK_CONTROL.0),
                    alt: key_down(VK_MENU.0),
                    right_alt: key_down(VK_RMENU.0),
                    shift: key_down(VK_SHIFT.0),
                };
                let action = with_state_mut(hwnd, |state| {
                    state.handle_key(wparam, lparam, pressed, mods)
                })
                .unwrap_or(KeyAction::PassToDefWindowProc);

                match action {
                    KeyAction::Handled => LRESULT(0),
                    KeyAction::ToggleFullscreen => {
                        toggle_fullscreen(hwnd);
                        LRESULT(0)
                    }
                    KeyAction::SendCtrlAltDel => {
                        let _ = unsafe {
                            PostMessageW(hwnd, WM_APP_SEND_CTRL_ALT_DEL, WPARAM(0), LPARAM(0))
                        };
                        LRESULT(0)
                    }
                    KeyAction::CloseViewer => {
                        let _ = unsafe { PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
                        LRESULT(0)
                    }
                    KeyAction::ToggleSystemKeyGrab => {
                        toggle_system_key_grab(hwnd);
                        LRESULT(0)
                    }
                    KeyAction::SetQualityProfile(profile) => {
                        let _ = unsafe {
                            PostMessageW(
                                hwnd,
                                WM_APP_SET_PROFILE,
                                WPARAM(quality_profile_to_wparam(profile)),
                                LPARAM(0),
                            )
                        };
                        LRESULT(0)
                    }
                    KeyAction::PassToDefWindowProc => unsafe {
                        DefWindowProcW(hwnd, msg, wparam, lparam)
                    },
                }
            }
            WM_CHAR => {
                let _ = with_state_mut(hwnd, |state| state.handle_char(wparam));
                LRESULT(0)
            }
            WM_ACTIVATE => {
                let active_state = (wparam.0 & 0xFFFF) as u32;
                let minimized = ((wparam.0 >> 16) & 0xFFFF) != 0;
                let is_active = active_state != WA_INACTIVE && !minimized;
                let _ = with_state_mut(hwnd, |state| {
                    state.has_focus = is_active;
                    if !is_active {
                        let _ = release_held_modifiers(state);
                    }
                });
                sync_keyboard_hook(hwnd);
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_SETFOCUS => {
                let _ = with_state_mut(hwnd, |state| {
                    state.has_focus = true;
                });
                sync_keyboard_hook(hwnd);
                LRESULT(0)
            }
            WM_KILLFOCUS => {
                let cancel_ctx = with_state_mut(hwnd, |state| {
                    state.has_focus = false;
                    let _ = release_held_modifiers(state);
                    if state.left_button_down {
                        state.left_button_down = false;
                        Some((state.host_platform, Arc::clone(&state.session)))
                    } else {
                        None
                    }
                })
                .flatten();
                sync_keyboard_hook(hwnd);
                if let Some((host_platform, session)) = cancel_ctx {
                    let _ = unsafe { ReleaseCapture() };
                    match host_platform {
                        PlatformKind::Windows => {
                            let _ = session.send_input(InputEvent::MouseButton {
                                button: MouseButton::Left,
                                pressed: false,
                            });
                        }
                        PlatformKind::Android => {
                            let _ = session.send_input(InputEvent::Touch {
                                pointer_id: 0,
                                phase: TouchPhase::Cancel,
                                x_norm: 0,
                                y_norm: 0,
                            });
                        }
                    }
                }
                LRESULT(0)
            }
            WM_TIMER => {
                if wparam.0 == TIMER_CLIPBOARD_ID {
                    let clip_ctx = with_state(hwnd, |state| {
                        if state.capabilities.supports_clipboard {
                            Some((Arc::clone(&state.clipboard), Arc::clone(&state.session)))
                        } else {
                            None
                        }
                    })
                    .flatten();
                    if let Some((clipboard, session)) = clip_ctx {
                        let outbound = clipboard
                            .lock()
                            .ok()
                            .and_then(|mut c| c.poll_local_change());
                        if let Some(payload) = outbound {
                            let _ = session.send_clipboard(payload);
                        }
                    }
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let released_count = with_state_mut(hwnd, |state| {
                    state.has_focus = false;
                    release_held_modifiers(state)
                })
                .unwrap_or(0);
                sync_keyboard_hook(hwnd);
                if released_count > 0 {
                    // Allow the async QUIC Input writer to flush modifier KEYUP frames before
                    // teardown (e.g. closing via `Ctrl+Alt+Shift+Q`).
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                let _ = unsafe { DestroyWindow(hwnd) };
                LRESULT(0)
            }
            WM_DESTROY => {
                clear_grab_globals_if_owner(hwnd.0 as isize);
                // Detach `GWLP_USERDATA` before calling any Win32 API or dropping the boxed
                // `RefCell<WindowState>` so re-entrant messages cannot observe a dangling pointer.
                let owned_ptr = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) }
                    as *mut RefCell<WindowState>;
                if !owned_ptr.is_null() {
                    // SAFETY: `owned_ptr` is still live on the UI thread until reclaimed below.
                    if let Ok(state) = unsafe { &*owned_ptr }.try_borrow() {
                        state.shared.hwnd_raw.store(0, Ordering::SeqCst);
                    }
                }
                let _ = unsafe { KillTimer(hwnd, TIMER_CLIPBOARD_ID) };
                if !owned_ptr.is_null() {
                    // SAFETY: Extract and destroy keyboard hook, D3D11 swapchain, and GDI
                    // backbuffer cleanly via `try_borrow_mut()` before `Box::from_raw`.
                    let resources = unsafe { &*owned_ptr }
                        .try_borrow_mut()
                        .ok()
                        .map(|mut state| {
                            (
                                state.keyboard_hook.take(),
                                state.d3d11.take(),
                                state.backbuffer.take(),
                            )
                        });
                    if let Some((hook, d3d11, bb)) = resources {
                        drop(hook);
                        drop(d3d11);
                        if let Some(mut bb) = bb {
                            bb.destroy_all();
                        }
                    }
                    // SAFETY: `owned_ptr` was allocated via `Box::into_raw(Box::new(RefCell::new(..)))`
                    // in `run_viewer_window_impl` and detached from `GWLP_USERDATA` above.
                    drop(unsafe { Box::from_raw(owned_ptr) });
                }
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    pub fn run_viewer_window_impl(
        config: ViewerWindowConfig,
        handle: WindowHandle,
    ) -> Result<(), WindowError> {
        let hmodule = unsafe { GetModuleHandleW(PCWSTR::null()) }.map_err(|err| {
            WindowError::Win32 {
                op: "GetModuleHandleW",
                detail: err.to_string(),
            }
        })?;
        let hinstance = HINSTANCE::from(hmodule);

        static VIEWER_CLASS_SEQ: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(1);
        let class_seq = VIEWER_CLASS_SEQ.fetch_add(1, Ordering::Relaxed);
        let class_name = to_wide_nul(&format!("VeloxNativeViewerWindowClass_{class_seq}"));
        let cursor = unsafe { LoadCursorW(HINSTANCE::default(), IDC_ARROW) }.unwrap_or_default();
        let app_icon = unsafe { LoadIconW(hinstance, PCWSTR(std::ptr::without_provenance(1))) }
            .unwrap_or_default();

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(viewer_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: app_icon,
            hCursor: cursor,
            hbrBackground: HBRUSH::default(),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
            hIconSm: app_icon,
        };

        let atom = unsafe { RegisterClassExW(&wc) };
        if atom == 0 {
            return Err(WindowError::Win32 {
                op: "RegisterClassExW",
                detail: windows::core::Error::from_win32().to_string(),
            });
        }

        let (client_w, client_h) = compute_initial_window_size(
            config.screen_width,
            config.screen_height,
            config.initial_video_width,
            config.initial_video_height,
        );
        let style = WS_OVERLAPPEDWINDOW;
        let ex_style = WINDOW_EX_STYLE(0);
        let mut outer_rect = RECT {
            left: 0,
            top: 0,
            right: client_w,
            bottom: client_h,
        };
        let _ = unsafe { AdjustWindowRectEx(&mut outer_rect, style, BOOL(0), ex_style) };
        let win_w = (outer_rect.right - outer_rect.left).max(320);
        let win_h = (outer_rect.bottom - outer_rect.top).max(240);

        let initial_title = format_hud_title(
            config.host_platform,
            (
                u32::from(config.initial_video_width),
                u32::from(config.initial_video_height),
            ),
            codec_hud_label(config.initial_codec),
            config.initial_profile,
            None,
        );
        let title_wide = to_wide_nul(&initial_title);

        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                PCWSTR::from_raw(class_name.as_ptr()),
                PCWSTR::from_raw(title_wide.as_ptr()),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                win_w,
                win_h,
                HWND::default(),
                HMENU::default(),
                hinstance,
                None,
            )
        };

        let hwnd = match hwnd {
            Ok(h) if !h.is_invalid() => h,
            Ok(_) => {
                let _ = unsafe {
                    UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), hinstance)
                };
                return Err(WindowError::Win32 {
                    op: "CreateWindowExW",
                    detail: "invalid HWND".to_owned(),
                });
            }
            Err(err) => {
                let _ = unsafe {
                    UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), hinstance)
                };
                return Err(WindowError::Win32 {
                    op: "CreateWindowExW",
                    detail: err.to_string(),
                });
            }
        };

        let _hwnd_cleanup_guard = ActiveHwndCleanupGuard(hwnd.0 as isize);

        let mut actual_rc = RECT::default();
        let (init_cw, init_ch) = if unsafe { GetClientRect(hwnd, &mut actual_rc) }.is_ok() {
            (
                actual_rc.right - actual_rc.left,
                actual_rc.bottom - actual_rc.top,
            )
        } else {
            (client_w, client_h)
        };

        let initial_rect = compute_letterbox_rect(
            init_cw,
            init_ch,
            config.initial_video_width,
            config.initial_video_height,
        );

        let d3d11 = match D3d11VideoRenderer::new(
            hwnd,
            init_cw.max(1) as u32,
            init_ch.max(1) as u32,
        ) {
            Ok(renderer) => {
                tracing::info!(
                    width = init_cw.max(1),
                    height = init_ch.max(1),
                    "D3D11 hardware NV12 video renderer initialized"
                );
                Some(renderer)
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "D3D11 video renderer unavailable; falling back to GDI COLORONCOLOR"
                );
                None
            }
        };

        let state_ptr = Box::into_raw(Box::new(RefCell::new(WindowState {
            host_platform: config.host_platform,
            capabilities: config.capabilities,
            session: config.session,
            clipboard: config.clipboard,
            shared: Arc::clone(&handle.shared),
            hinstance,
            current_frame: None,
            video_w: config.initial_video_width,
            video_h: config.initial_video_height,
            client_w: init_cw,
            client_h: init_ch,
            video_rect: initial_rect,
            left_button_down: false,
            pending_high_surrogate: None,
            is_fullscreen: false,
            saved_style: style,
            saved_placement: WINDOWPLACEMENT::default(),
            system_key_grab_enabled: true,
            has_focus: false,
            keyboard_hook: None,
            held_modifiers: RemoteModifierTracker::default(),
            d3d11,
            d3d11_in_use: false,
            d3d11_retry_after: None,
            d3d11_retry_attempts: 0,
            backbuffer: Some(Backbuffer::new()),
        })));

        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize) };

        handle
            .shared
            .hwnd_raw
            .store(hwnd.0 as isize, Ordering::SeqCst);

        if config.capabilities.supports_clipboard {
            let _ = unsafe { SetTimer(hwnd, TIMER_CLIPBOARD_ID, TIMER_CLIPBOARD_MS, None) };
        }

        let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
        let _ = unsafe { UpdateWindow(hwnd) };
        if unsafe { GetForegroundWindow() } == hwnd {
            let _ = with_state_mut(hwnd, |state| {
                state.has_focus = true;
            });
            sync_keyboard_hook(hwnd);
        }

        // Catch up on any frames, stats, or shutdown events that arrived before HWND attachment.
        let live_hwnd = handle.shared.hwnd_raw.load(Ordering::SeqCst);
        if handle.shared.close_requested.load(Ordering::SeqCst) {
            post_to_hwnd(live_hwnd, WM_APP_SHUTDOWN);
        } else {
            if handle
                .shared
                .latest_frame
                .lock()
                .ok()
                .is_some_and(|g| g.is_some())
            {
                post_to_hwnd(live_hwnd, WM_APP_NEW_FRAME);
            }
            if handle
                .shared
                .latest_title
                .lock()
                .ok()
                .is_some_and(|g| g.is_some())
            {
                post_to_hwnd(live_hwnd, WM_APP_UPDATE_TITLE);
            }
        }

        let mut msg = MSG::default();
        loop {
            // SAFETY: Pumps messages for the viewer window until `WM_QUIT` (`0`) or error (`-1`).
            let status = unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0) };
            if status.0 <= 0 {
                break;
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        if handle.shared.hwnd_raw.swap(0, Ordering::SeqCst) != 0 {
            clear_grab_globals_if_owner(hwnd.0 as isize);
            // `GetMessageW` exited before `WM_DESTROY` ran: stop timer, detach `GWLP_USERDATA`,
            // reclaim the boxed `RefCell<WindowState>`, and destroy the window cleanly.
            let _ = unsafe { KillTimer(hwnd, TIMER_CLIPBOARD_ID) };
            let leftover_ptr = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) }
                as *mut RefCell<WindowState>;
            if !leftover_ptr.is_null() {
                // SAFETY: `leftover_ptr` was detached from `GWLP_USERDATA` on the UI thread;
                // drop keyboard hook, D3D11 swapchain, and GDI backbuffer before `DestroyWindow`.
                let resources = unsafe { &*leftover_ptr }
                    .try_borrow_mut()
                    .ok()
                    .map(|mut state| {
                        (
                            state.keyboard_hook.take(),
                            state.d3d11.take(),
                            state.backbuffer.take(),
                        )
                    });
                if let Some((hook, d3d11, bb)) = resources {
                    drop(hook);
                    drop(d3d11);
                    if let Some(mut bb) = bb {
                        bb.destroy_all();
                    }
                }
                drop(unsafe { Box::from_raw(leftover_ptr) });
            }
            let _ = unsafe { DestroyWindow(hwnd) };
        }
        let _ = unsafe { UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), hinstance) };
        Ok(())
    }
}
