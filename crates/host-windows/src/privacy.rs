//! Zero-Driver Privacy Mode Curtain for Velox Windows Host.
//!
//! Covers the full multi-monitor virtual desktop (`virtual_screen_rect()`) with an opaque black
//! topmost pass-through Win32 window (`WS_POPUP`, `WS_EX_TOPMOST | WS_EX_TRANSPARENT |
//! WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`) excluded from screen capture via
//! `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` (`0x11`).
//!
//! # Mandatory Failsafes
//! - `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` is invoked **BEFORE** `ShowWindow`.
//!   If it returns `FALSE` / `Err`, the window is destroyed immediately without ever being shown
//!   and `PrivacyCurtain::enable()` returns `Err(...)`, preventing a black screen for the streamer.
//! - Local emergency escape hotkey **`Ctrl+Alt+P`** (`MOD_CONTROL | MOD_ALT | MOD_NOREPEAT`)
//!   immediately disables the curtain physically at the PC.
//! - `WM_DISPLAYCHANGE` and a 1.5s timer re-assert topmost Z-order and virtual desktop bounds.
//! - RAII `Drop` and `disable()` guarantee immediate teardown on client disconnect, kick, error,
//!   or process shutdown.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Win32 `WDA_EXCLUDEFROMCAPTURE` display affinity value (`0x11`, Windows 10 2004+).
pub const WDA_EXCLUDEFROMCAPTURE_FLAG: u32 = 0x0000_0011;

/// Re-assert topmost interval in milliseconds (`1.5s`).
pub const PRIVACY_RETOPMOST_INTERVAL_MS: u32 = 1_500;

/// Callback invoked if the local user physically presses `Ctrl+Alt+P` to escape Privacy Mode.
pub type LocalDisableCallback = Arc<dyn Fn() + Send + Sync>;

/// Computes virtual screen bounds `(x, y, width, height)` with fallback to primary monitor size.
pub const fn compute_virtual_screen_bounds(
    virt_x: i32,
    virt_y: i32,
    virt_w: i32,
    virt_h: i32,
    primary_w: i32,
    primary_h: i32,
) -> (i32, i32, i32, i32) {
    if virt_w > 0 && virt_h > 0 {
        (virt_x, virt_y, virt_w, virt_h)
    } else {
        let w = if primary_w > 0 { primary_w } else { 1920 };
        let h = if primary_h > 0 { primary_h } else { 1080 };
        (0, 0, w, h)
    }
}

/// Active Zero-Driver Privacy Mode Curtain handle. Dropping or calling `disable()` immediately
/// destroys the black curtain window and joins its Win32 message thread.
pub struct PrivacyCurtain {
    active: Arc<AtomicBool>,
    #[cfg(windows)]
    inner: Option<platform::CurtainHandle>,
}

impl PrivacyCurtain {
    /// Activates the Privacy Mode curtain across all monitors.
    ///
    /// Fails closed (returns `Err`, window is never shown) if `SetWindowDisplayAffinity` with
    /// `WDA_EXCLUDEFROMCAPTURE` (`0x11`) fails.
    pub fn enable(on_local_disable: Option<LocalDisableCallback>) -> Result<Self, String> {
        let active = Arc::new(AtomicBool::new(false));
        #[cfg(windows)]
        {
            let inner = platform::spawn_curtain(Arc::clone(&active), on_local_disable)?;
            Ok(Self {
                active,
                inner: Some(inner),
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (active, on_local_disable);
            Err("Privacy Mode Curtain is only supported on Windows".to_owned())
        }
    }

    /// Returns `true` while the curtain window is currently active (becomes `false` immediately if
    /// dismissed locally via `Ctrl+Alt+P` or programmatically via `disable()`).
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// Unconditionally hides and destroys the curtain window and joins the Win32 worker thread.
    /// Safe and idempotent to call multiple times.
    pub fn disable(&mut self) {
        self.active.store(false, Ordering::Release);
        #[cfg(windows)]
        if let Some(handle) = self.inner.take() {
            handle.stop();
        }
    }
}

impl Drop for PrivacyCurtain {
    fn drop(&mut self) {
        self.disable();
    }
}

#[cfg(windows)]
mod platform {
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::{mpsc, Arc, OnceLock};
    use std::thread::JoinHandle;

    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, EndPaint, FillRect, GetStockObject, BLACK_BRUSH, HBRUSH, PAINTSTRUCT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        GetSystemMetrics, GetWindowLongPtrW, KillTimer, PostMessageW, PostQuitMessage,
        RegisterClassExW, SetLayeredWindowAttributes, SetTimer, SetWindowDisplayAffinity,
        SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, GWLP_USERDATA, HWND_TOPMOST,
        LWA_ALPHA, MSG, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN,
        SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE,
        SW_SHOWNOACTIVATE, WINDOW_DISPLAY_AFFINITY, WM_APP, WM_DISPLAYCHANGE, WM_ERASEBKGND,
        WM_HOTKEY, WM_MOUSEACTIVATE, WM_NCDESTROY, WM_PAINT, WM_TIMER, WNDCLASSEXW,
        WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
        WS_POPUP,
    };

    use super::{
        compute_virtual_screen_bounds, LocalDisableCallback, PRIVACY_RETOPMOST_INTERVAL_MS,
        WDA_EXCLUDEFROMCAPTURE_FLAG,
    };

    const HOTKEY_EMERGENCY_DISABLE_ID: i32 = 0x564C; // 'VL'
    const VK_P: u32 = b'P' as u32;
    const TIMER_RETOPMOST_ID: usize = 1;
    const WM_VELOX_PRIVACY_STOP: u32 = WM_APP + 0x21;
    const MA_NOACTIVATE: isize = 3;

    pub(super) struct CurtainHandle {
        hwnd_raw: Arc<AtomicIsize>,
        stop_requested: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl CurtainHandle {
        pub(super) fn stop(mut self) {
            self.stop_requested.store(true, Ordering::Release);
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                let hwnd = HWND(raw as *mut core::ffi::c_void);
                // SAFETY: `PostMessageW` is thread-safe; harmless if window already closed.
                unsafe {
                    let _ = PostMessageW(hwnd, WM_VELOX_PRIVACY_STOP, WPARAM(0), LPARAM(0));
                }
            }
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }

    struct CurtainWndState {
        active: Arc<AtomicBool>,
        stop_requested: Arc<AtomicBool>,
        hwnd_raw: Arc<AtomicIsize>,
        hotkey_registered: bool,
        on_local_disable: Option<LocalDisableCallback>,
    }

    fn virtual_screen_rect() -> (i32, i32, i32, i32) {
        // SAFETY: Standard Win32 multi-monitor virtual desktop metric queries.
        unsafe {
            compute_virtual_screen_bounds(
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
                GetSystemMetrics(SM_CXSCREEN),
                GetSystemMetrics(SM_CYSCREEN),
            )
        }
    }

    unsafe fn apply_virtual_screen_topmost(hwnd: HWND) {
        let (x, y, w, h) = virtual_screen_rect();
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            w,
            h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }

    pub(super) fn spawn_curtain(
        active: Arc<AtomicBool>,
        on_local_disable: Option<LocalDisableCallback>,
    ) -> Result<CurtainHandle, String> {
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), String>>(1);
        let hwnd_raw = Arc::new(AtomicIsize::new(0));
        let stop_requested = Arc::new(AtomicBool::new(false));
        let thread_hwnd = Arc::clone(&hwnd_raw);
        let thread_stop = Arc::clone(&stop_requested);

        let thread = std::thread::Builder::new()
            .name("velox-privacy-curtain".to_owned())
            .spawn(move || {
                run_curtain_thread(active, thread_stop, thread_hwnd, on_local_disable, init_tx);
            })
            .map_err(|e| {
                crate::i18n::pick(
                    format!("impossibile avviare thread Privacy Mode: {e}"),
                    format!("unable to start Privacy Mode thread: {e}"),
                )
            })?;

        match init_rx.recv() {
            Ok(Ok(())) => Ok(CurtainHandle {
                hwnd_raw,
                stop_requested,
                thread: Some(thread),
            }),
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = thread.join();
                Err(crate::i18n::tr(
                    "inizializzazione Privacy Mode interrotta inaspettatamente",
                )
                .to_owned())
            }
        }
    }

    fn run_curtain_thread(
        active: Arc<AtomicBool>,
        stop_requested: Arc<AtomicBool>,
        hwnd_raw: Arc<AtomicIsize>,
        on_local_disable: Option<LocalDisableCallback>,
        init_tx: mpsc::SyncSender<Result<(), String>>,
    ) {
        // When running inside `VeloxService` (LocalSystem), attach thread to the active console
        // input desktop so the curtain covers the physical monitor and receives `Ctrl+Alt+P`.
        if crate::service::is_running_as_system() {
            let _ = crate::service::sync_thread_to_active_input_desktop();
        }

        static CLASS_REG: OnceLock<bool> = OnceLock::new();
        let Ok(hinst) = (unsafe { GetModuleHandleW(PCWSTR::null()) }) else {
            let _ = init_tx.send(Err(
                crate::i18n::tr("GetModuleHandleW fallito per Privacy Mode").to_owned(),
            ));
            return;
        };

        let registered = *CLASS_REG.get_or_init(|| {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(curtain_wnd_proc),
                hInstance: hinst.into(),
                hbrBackground: HBRUSH(unsafe { GetStockObject(BLACK_BRUSH).0 }),
                lpszClassName: w!("VeloxPrivacyCurtainWnd"),
                ..Default::default()
            };
            unsafe { RegisterClassExW(&wc) != 0 }
        });
        if !registered {
            let _ = init_tx.send(Err(crate::i18n::tr(
                "RegisterClassExW fallito per VeloxPrivacyCurtainWnd",
            )
            .to_owned()));
            return;
        }

        let (x, y, w, h) = virtual_screen_rect();
        // Window is created HIDDEN (no WS_VISIBLE) until `SetWindowDisplayAffinity` succeeds!
        let ex_style = WS_EX_TOPMOST
            | WS_EX_TRANSPARENT
            | WS_EX_LAYERED
            | WS_EX_TOOLWINDOW
            | WS_EX_NOACTIVATE;
        let hwnd = match unsafe {
            CreateWindowExW(
                ex_style,
                w!("VeloxPrivacyCurtainWnd"),
                w!("Velox Privacy Curtain"),
                WS_POPUP,
                x,
                y,
                w,
                h,
                HWND::default(),
                None,
                hinst,
                None,
            )
        } {
            Ok(h) => h,
            Err(err) => {
                let _ = init_tx.send(Err(crate::i18n::pick(
                    format!("CreateWindowExW Privacy Mode fallito: {err}"),
                    format!("Privacy Mode CreateWindowExW failed: {err}"),
                )));
                return;
            }
        };

        // Opaque black layered window (`alpha = 255`) while remaining 100% click-through via WS_EX_TRANSPARENT.
        if let Err(err) = unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA) } {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            let _ = init_tx.send(Err(crate::i18n::pick(
                format!("SetLayeredWindowAttributes Privacy Mode fallito: {err}"),
                format!("Privacy Mode SetLayeredWindowAttributes failed: {err}"),
            )));
            return;
        }

        // MANDATORY FAILSAFE: Exclude the curtain from DXGI/GDI screen capture BEFORE showing it!
        // If Windows rejects `WDA_EXCLUDEFROMCAPTURE` (0x11), destroy immediately without showing
        // so the remote streamer NEVER gets a black screen.
        if let Err(err) = unsafe {
            SetWindowDisplayAffinity(hwnd, WINDOW_DISPLAY_AFFINITY(WDA_EXCLUDEFROMCAPTURE_FLAG))
        } {
            tracing::warn!(
                error = %err,
                "SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) failed; aborting Privacy Mode before ShowWindow"
            );
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            let _ = init_tx.send(Err(crate::i18n::pick(
                format!(
                    "Privacy Mode non supportato da questa versione di Windows (SetWindowDisplayAffinity 0x11 fallito: {err})"
                ),
                format!(
                    "Privacy Mode is not supported on this version of Windows (SetWindowDisplayAffinity 0x11 failed: {err})"
                ),
            )));
            return;
        }

        // Register local emergency escape hotkey: Ctrl+Alt+P.
        let hotkey_registered = unsafe {
            RegisterHotKey(
                hwnd,
                HOTKEY_EMERGENCY_DISABLE_ID,
                MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                VK_P,
            )
        }
        .is_ok();
        if !hotkey_registered {
            tracing::warn!(
                "RegisterHotKey(Ctrl+Alt+P) unavailable (already bound by another app); Privacy Mode will still disable on disconnect/kick"
            );
        }

        let state = Box::new(CurtainWndState {
            active: Arc::clone(&active),
            stop_requested,
            hwnd_raw: Arc::clone(&hwnd_raw),
            hotkey_registered,
            on_local_disable,
        });
        let state_ptr = Box::into_raw(state);
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
            let _ = SetTimer(hwnd, TIMER_RETOPMOST_ID, PRIVACY_RETOPMOST_INTERVAL_MS, None);
            apply_virtual_screen_topmost(hwnd);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }

        hwnd_raw.store(hwnd.0 as isize, Ordering::Release);
        active.store(true, Ordering::Release);
        tracing::info!(
            x,
            y,
            width = w,
            height = h,
            hotkey_ctrl_alt_p = hotkey_registered,
            "Zero-Driver Privacy Mode Curtain enabled (WDA_EXCLUDEFROMCAPTURE active)"
        );

        let _ = init_tx.send(Ok(()));

        // Standard Win32 message loop for WM_HOTKEY, WM_DISPLAYCHANGE, WM_TIMER, WM_VELOX_PRIVACY_STOP.
        let mut msg = MSG::default();
        loop {
            let ret = unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0) };
            if ret.0 <= 0 {
                break;
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        active.store(false, Ordering::Release);
        hwnd_raw.store(0, Ordering::Release);
        tracing::info!("Zero-Driver Privacy Mode Curtain disabled");
    }

    pub(super) fn invoke_local_disable_safe(cb: LocalDisableCallback) {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || cb())).is_err() {
            tracing::error!("Privacy Mode on_local_disable callback panicked; contained before FFI boundary");
        }
    }

    unsafe extern "system" fn curtain_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut CurtainWndState;
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE),
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let rc: RECT = ps.rcPaint;
                let brush = HBRUSH(GetStockObject(BLACK_BRUSH).0);
                let _ = FillRect(hdc, &rc, brush);
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_DISPLAYCHANGE => {
                // Re-assert WDA_EXCLUDEFROMCAPTURE across display/DWM changes; if it ever fails,
                // immediately tear down the curtain so the remote stream can never go black, and
                // notify `on_local_disable` so host state stays synchronized.
                if SetWindowDisplayAffinity(
                    hwnd,
                    WINDOW_DISPLAY_AFFINITY(WDA_EXCLUDEFROMCAPTURE_FLAG),
                )
                .is_err()
                {
                    tracing::warn!(
                        "SetWindowDisplayAffinity failed after WM_DISPLAYCHANGE; disabling Privacy Mode curtain"
                    );
                    let cb = if !ptr.is_null() {
                        let st = &*ptr;
                        st.active.store(false, Ordering::Release);
                        st.on_local_disable.clone()
                    } else {
                        None
                    };
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    let _ = DestroyWindow(hwnd);
                    if let Some(cb) = cb {
                        invoke_local_disable_safe(cb);
                    }
                    return LRESULT(0);
                }
                apply_virtual_screen_topmost(hwnd);
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == TIMER_RETOPMOST_ID => {
                if !ptr.is_null() && (*ptr).stop_requested.load(Ordering::Acquire) {
                    (*ptr).active.store(false, Ordering::Release);
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    let _ = DestroyWindow(hwnd);
                    return LRESULT(0);
                }
                apply_virtual_screen_topmost(hwnd);
                LRESULT(0)
            }
            WM_HOTKEY if wparam.0 as i32 == HOTKEY_EMERGENCY_DISABLE_ID => {
                tracing::info!("local emergency hotkey Ctrl+Alt+P pressed; disabling Privacy Mode");
                let cb = if !ptr.is_null() {
                    let st = &*ptr;
                    st.active.store(false, Ordering::Release);
                    st.on_local_disable.clone()
                } else {
                    None
                };
                let _ = ShowWindow(hwnd, SW_HIDE);
                let _ = DestroyWindow(hwnd);
                if let Some(cb) = cb {
                    invoke_local_disable_safe(cb);
                }
                LRESULT(0)
            }
            WM_VELOX_PRIVACY_STOP => {
                if !ptr.is_null() {
                    (*ptr).active.store(false, Ordering::Release);
                }
                let _ = ShowWindow(hwnd, SW_HIDE);
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_NCDESTROY => {
                let _ = KillTimer(hwnd, TIMER_RETOPMOST_ID);
                if !ptr.is_null() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    let st = Box::from_raw(ptr);
                    st.active.store(false, Ordering::Release);
                    st.hwnd_raw.store(0, Ordering::Release);
                    if st.hotkey_registered {
                        let _ = UnregisterHotKey(hwnd, HOTKEY_EMERGENCY_DISABLE_ID);
                    }
                    drop(st);
                }
                PostQuitMessage(0);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_screen_bounds_covers_negative_multi_monitor_origins_and_falls_back() {
        assert_eq!(
            compute_virtual_screen_bounds(-1920, -200, 4480, 1640, 2560, 1440),
            (-1920, -200, 4480, 1640)
        );
        assert_eq!(
            compute_virtual_screen_bounds(0, 0, 0, 0, 2560, 1440),
            (0, 0, 2560, 1440)
        );
        assert_eq!(
            compute_virtual_screen_bounds(0, 0, -1, 0, 0, 0),
            (0, 0, 1920, 1080)
        );
        assert_eq!(WDA_EXCLUDEFROMCAPTURE_FLAG, 0x11);
        assert_eq!(PRIVACY_RETOPMOST_INTERVAL_MS, 1500);
    }

    #[cfg(windows)]
    #[test]
    fn invoke_local_disable_safe_contains_panicking_callback() {
        let called = Arc::new(AtomicBool::new(false));
        let called_clone = Arc::clone(&called);
        platform::invoke_local_disable_safe(Arc::new(move || {
            called_clone.store(true, Ordering::Release);
            panic!("simulated callback panic");
        }));
        assert!(called.load(Ordering::Acquire));
    }
}
