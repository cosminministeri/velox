use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

/// Configuration for the native Windows system tray icon and right-click context menu.
#[derive(Debug, Clone)]
pub struct TrayConfig {
    pub pairing_uri: String,
    pub pairing_code: String,
    pub shutdown: Arc<AtomicBool>,
}

/// Handle for the background native system tray thread; closes and removes icon cleanly on drop.
pub struct TrayHandle {
    hwnd_raw: Arc<AtomicIsize>,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl TrayHandle {
    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        #[cfg(windows)]
        {
            let raw = self.hwnd_raw.load(Ordering::SeqCst);
            if raw != 0 {
                use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
                use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};

                let hwnd = HWND(raw as *mut core::ffi::c_void);
                // SAFETY: Signals the tray message loop window to destroy and quit cleanly.
                let _ = unsafe { PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
            }
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// Spawns the native Win32 system tray thread (zero WebView). Gracefully no-ops in headless/Session 0.
pub fn start_tray(config: TrayConfig) -> Option<TrayHandle> {
    let hwnd_raw = Arc::new(AtomicIsize::new(0));
    let hwnd_for_thread = Arc::clone(&hwnd_raw);
    let shutdown = Arc::clone(&config.shutdown);

    let thread = std::thread::Builder::new()
        .name("velox-tray".to_owned())
        .spawn(move || {
            #[cfg(windows)]
            platform::run_tray_loop(config, hwnd_for_thread);
            #[cfg(not(windows))]
            {
                let _ = (config, hwnd_for_thread);
            }
        })
        .ok()?;

    Some(TrayHandle {
        hwnd_raw,
        shutdown,
        thread: Some(thread),
    })
}

#[cfg(windows)]
mod platform {
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::Arc;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
        DispatchMessageW, GetCursorPos, GetMessageW, GetWindowLongPtrW, LoadIconW, PostMessageW,
        PostQuitMessage, RegisterClassExW, SetForegroundWindow, SetWindowLongPtrW, TrackPopupMenu,
        TranslateMessage, UnregisterClassW, GWLP_USERDATA, HMENU, HWND_MESSAGE, IDI_APPLICATION,
        MF_SEPARATOR, MF_STRING, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON,
        WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY,
        WM_NULL, WM_RBUTTONUP, WNDCLASSEXW,
    };

    use super::TrayConfig;
    use crate::clipboard::write_clipboard_text;

    const WM_TRAY_ICON: u32 = WM_APP + 1;
    const TRAY_ICON_ID: u32 = 1;
    const CMD_COPY_URI: usize = 1001;
    const CMD_COPY_PIN: usize = 1002;
    const CMD_EXIT: usize = 1003;

    fn encode_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct TrayWindowState {
        config: TrayConfig,
        hwnd_slot: Arc<AtomicIsize>,
    }

    struct NotifyIconGuard(NOTIFYICONDATAW);

    impl Drop for NotifyIconGuard {
        fn drop(&mut self) {
            // SAFETY: Removes tray icon from taskbar cleanly on exit.
            let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &self.0) };
        }
    }

    pub(super) fn run_tray_loop(config: TrayConfig, hwnd_slot: Arc<AtomicIsize>) {
        // SAFETY: Queries current module handle for window class registration.
        let Ok(hmodule) = (unsafe { GetModuleHandleW(PCWSTR::null()) }) else {
            tracing::debug!("GetModuleHandleW failed; skipping tray icon");
            return;
        };
        let hinstance = HINSTANCE::from(hmodule);
        let class_name = encode_wide_null("VeloxHostTrayWindowClass");
        let window_title = encode_wide_null("Velox Host");

        let wnd_class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(tray_wnd_proc),
            hInstance: hinstance,
            lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
            ..WNDCLASSEXW::default()
        };

        // SAFETY: `wnd_class` has valid size, `wnd_proc`, and null-terminated class name.
        let atom = unsafe { RegisterClassExW(&wnd_class) };
        if atom == 0 {
            tracing::debug!("RegisterClassExW returned 0; skipping tray icon");
            return;
        }

        // SAFETY: Creates hidden message-only window (`HWND_MESSAGE`) for tray callbacks.
        let hwnd = match unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR::from_raw(class_name.as_ptr()),
                PCWSTR::from_raw(window_title.as_ptr()),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                HMENU::default(),
                hinstance,
                None,
            )
        } {
            Ok(h) => h,
            Err(err) => {
                tracing::debug!(error = %err, "CreateWindowExW failed (headless/Session 0); skipping tray");
                let _ = unsafe {
                    UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), hinstance)
                };
                return;
            }
        };

        // Keep ownership of `Box<TrayWindowState>` on this thread and clear `GWLP_USERDATA` before drop.
        let state_box = Box::new(TrayWindowState {
            config,
            hwnd_slot: Arc::clone(&hwnd_slot),
        });
        let state_ptr = std::ptr::from_ref(state_box.as_ref()) as isize;
        // SAFETY: `state_box` outlives the entire message loop below; pointer is cleared before drop.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr);
        }
        hwnd_slot.store(hwnd.0 as isize, Ordering::SeqCst);

        // Immediately check shutdown after publishing `hwnd_slot` (`SeqCst`) so we cannot deadlock
        // inside `GetMessageW` if `TrayHandle::stop()` already ran before `hwnd_slot` was visible.
        if state_box.config.shutdown.load(Ordering::SeqCst) {
            if hwnd_slot.swap(0, Ordering::SeqCst) != 0 {
                // SAFETY: `hwnd` has not been destroyed yet; clear user-data and destroy cleanly.
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    let _ = DestroyWindow(hwnd);
                }
            }
            // SAFETY: Window is destroyed; unregister class before dropping `state_box`.
            unsafe {
                let _ = UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), hinstance);
            }
            drop(state_box);
            return;
        }

        // SAFETY: Loads standard application icon for tray indicator.
        let icon = unsafe { LoadIconW(HINSTANCE::default(), IDI_APPLICATION) }.unwrap_or_default();
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: icon,
            ..NOTIFYICONDATAW::default()
        };

        let tooltip = encode_wide_null("Velox Host");
        let copy_len = tooltip.len().min(nid.szTip.len());
        nid.szTip[..copy_len].copy_from_slice(&tooltip[..copy_len]);
        if let Some(last) = nid.szTip.last_mut() {
            *last = 0;
        }

        // SAFETY: Registers tray icon with Shell; if running headless/Session 0, exits gracefully.
        let added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool();
        if !added {
            tracing::debug!("Shell_NotifyIconW(NIM_ADD) failed (headless/Session 0); tray disabled");
            if hwnd_slot.swap(0, Ordering::SeqCst) != 0 {
                // SAFETY: `hwnd` is still live; clear user-data and destroy cleanly.
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    let _ = DestroyWindow(hwnd);
                }
            }
            // SAFETY: Window is destroyed; unregister class before dropping `state_box`.
            unsafe {
                let _ = UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), hinstance);
            }
            drop(state_box);
            return;
        }

        let _icon_guard = NotifyIconGuard(nid);
        tracing::info!("Velox Host system tray active");

        if !state_box.config.shutdown.load(Ordering::SeqCst) {
            let mut msg = MSG::default();
            // SAFETY: Standard Win32 message pump; `.0 > 0` stops cleanly on both WM_QUIT (0) and error (-1).
            while unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 } {
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }

        drop(_icon_guard);
        if hwnd_slot.swap(0, Ordering::SeqCst) != 0 {
            // SAFETY: `WM_DESTROY` did not run (e.g., `GetMessageW` returned -1 or early shutdown);
            // clear user-data pointer and destroy `hwnd` to prevent a window handle leak.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(hwnd);
            }
        }
        // SAFETY: All windows of this class are destroyed; unregister before dropping `state_box`.
        unsafe {
            let _ = UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), hinstance);
        }
        drop(state_box);
    }

    unsafe fn show_context_menu(hwnd: HWND) {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };

        let label_uri = encode_wide_null("Copy Pairing URI");
        let label_pin = encode_wide_null("Copy Pairing PIN");
        let label_exit = encode_wide_null("Exit");

        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_COPY_URI,
            PCWSTR::from_raw(label_uri.as_ptr()),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_COPY_PIN,
            PCWSTR::from_raw(label_pin.as_ptr()),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_EXIT,
            PCWSTR::from_raw(label_exit.as_ptr()),
        );

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_TRAY_ICON => {
                let event = lparam.0 as u32;
                if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
                    show_context_menu(hwnd);
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                let cmd = wparam.0 & 0xFFFF;
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayWindowState;
                if !ptr.is_null() {
                    let state = &*ptr;
                    match cmd {
                        CMD_COPY_URI => {
                            if write_clipboard_text(&state.config.pairing_uri) {
                                tracing::info!("copied pairing URI to clipboard");
                            }
                        }
                        CMD_COPY_PIN => {
                            if write_clipboard_text(&state.config.pairing_code) {
                                tracing::info!("copied pairing PIN to clipboard");
                            }
                        }
                        CMD_EXIT => {
                            tracing::info!("Exit requested from system tray");
                            state.hwnd_slot.store(0, Ordering::SeqCst);
                            state.config.shutdown.store(true, Ordering::SeqCst);
                            let _ = DestroyWindow(hwnd);
                        }
                        _ => {}
                    }
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayWindowState;
                if !ptr.is_null() {
                    let state = &*ptr;
                    state.hwnd_slot.store(0, Ordering::SeqCst);
                }
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}
