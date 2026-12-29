//! Click-through Co-op Laser Pointer overlay on the controlled Windows PC.
//!
//! Renders a crisp, expanding glowing ring (`180×180` premultiplied BGRA layered window)
//! centered on the physical screen coordinates of an incoming `HostEvent::LaserPing`.
//!
//! Performance & safety properties:
//! - **0% CPU when idle:** the Win32 thread blocks inside `GetMessageW` with no active timer and
//!   the window hidden (`SW_HIDE`) whenever no laser ping is active. A `16 ms` animation timer
//!   (`SetTimer`) runs ONLY during the `1.8 s` animation window and is immediately stopped via
//!   `KillTimer` when expired.
//! - **Zero multi-monitor VRAM/GDI bloat:** uses a single reusable `180×180` DIB section
//!   (`~126 KiB`) repositioned to the ping location via `UpdateLayeredWindow` (`ULW_ALPHA`,
//!   `AC_SRC_ALPHA`) instead of allocating a full 4K/multi-monitor layered surface.
//! - **Click-through & non-activating:** `WS_POPUP` with `WS_EX_TOPMOST | WS_EX_TRANSPARENT |
//!   WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` and `MA_NOACTIVATE`.
//! - **Strict RAII:** `LayeredSurface` restores and frees `HBITMAP`/`HDC` on drop; `Drop` on
//!   `LaserOverlayController` posts shutdown and joins the Win32 worker thread cleanly.

use crate::display_mgr::DisplayRect;

/// Side length in physical pixels of the reusable layered laser ring window (`180×180`).
pub const LASER_WINDOW_SIZE: i32 = 180;
/// Total laser ping fade-out duration in milliseconds (`1.8 s`).
pub const LASER_DURATION_MS: u64 = 1_800;
/// Animation tick interval in milliseconds while a ping is active (`~60 FPS`).
#[cfg(windows)]
const LASER_ANIM_INTERVAL_MS: u32 = 16;

/// 8 vibrant co-op laser pointer RGB colors indexed by `color_idx % 8`.
pub const LASER_PALETTE_RGB: [(u8, u8, u8); 8] = [
    (0x22, 0xD3, 0xEE), // 0: Electric Cyan
    (0xF4, 0x3F, 0x5E), // 1: Rose Red
    (0x34, 0xD3, 0x99), // 2: Emerald
    (0xFB, 0xBF, 0x24), // 3: Amber Gold
    (0xA7, 0x8B, 0xFA), // 4: Violet
    (0xF4, 0x72, 0xB6), // 5: Hot Pink
    (0x38, 0xBD, 0xF8), // 6: Sky Blue
    (0xA3, 0xE6, 0x35), // 7: Lime
];

/// Returns the `(r, g, b)` color for `color_idx` (wrapping safely within `0..8`).
pub const fn laser_color_rgb(color_idx: u8) -> (u8, u8, u8) {
    LASER_PALETTE_RGB[(color_idx as usize) % LASER_PALETTE_RGB.len()]
}

/// Returns the Windows virtual desktop bounding rectangle in physical screen pixels, falling back
/// to the primary display (or `1920×1080`) if virtual metrics are unavailable.
pub fn virtual_screen_rect() -> DisplayRect {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN,
            SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
        };
        // SAFETY: Read-only Win32 virtual desktop metric queries.
        let (x, y, w, h) = unsafe {
            crate::privacy::compute_virtual_screen_bounds(
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
                GetSystemMetrics(SM_CXSCREEN),
                GetSystemMetrics(SM_CYSCREEN),
            )
        };
        DisplayRect {
            left: x,
            top: y,
            right: x.saturating_add(w),
            bottom: y.saturating_add(h),
        }
    }
    #[cfg(not(windows))]
    {
        DisplayRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        }
    }
}

/// Maps normalized `(0..=65535)` stream coordinates onto physical screen pixels inside `rect`.
pub fn map_norm_to_screen_point(x_norm: u16, y_norm: u16, rect: DisplayRect) -> (i32, i32) {
    let w = rect.width().max(1);
    let h = rect.height().max(1);
    let dx = ((u64::from(x_norm) * u64::from(w.saturating_sub(1)) + 32_767) / 65_535) as i32;
    let dy = ((u64::from(y_norm) * u64::from(h.saturating_sub(1)) + 32_767) / 65_535) as i32;
    (rect.left.saturating_add(dx), rect.top.saturating_add(dy))
}

/// Computes the top-left `(x, y)` corner for centering a `size × size` overlay window on
/// `(screen_x, screen_y)`.
pub const fn centered_window_origin(screen_x: i32, screen_y: i32, size: i32) -> (i32, i32) {
    let half = size / 2;
    (screen_x.saturating_sub(half), screen_y.saturating_sub(half))
}

/// Rasterizes one frame of the expanding, pulsing co-op laser ring into `bgra_premul`
/// (`size * size * 4` bytes, top-down 32bpp **premultiplied** BGRA for `UpdateLayeredWindow` +
/// `AC_SRC_ALPHA`).
///
/// `progress` is clamped to `0.0..=1.0` (`elapsed / LASER_DURATION_MS`).
pub fn render_laser_ring_bgra_premul(
    bgra_premul: &mut [u8],
    size: i32,
    progress: f32,
    rgb: (u8, u8, u8),
) {
    if size <= 0 {
        return;
    }
    let side = size as usize;
    let expected = match side.checked_mul(side).and_then(|v| v.checked_mul(4)) {
        Some(n) if bgra_premul.len() >= n => n,
        _ => return,
    };

    let p = progress.clamp(0.0, 1.0);
    if p >= 1.0 {
        bgra_premul[..expected].fill(0);
        return;
    }

    // Smooth fade-in over first 8% and cubic-like fade-out toward 1.8s.
    let fade_in = (p / 0.08).min(1.0);
    let fade_out = (1.0 - p).powf(1.45);
    let envelope = (fade_in * fade_out).clamp(0.0, 1.0);

    // Ease-out expanding primary ring + secondary inner ripple + bright center core.
    let inv = 1.0 - p;
    let ease_out = 1.0 - inv * inv * inv;
    let half = (side as f32) * 0.5;
    let max_ring_r = (half - 16.0).max(16.0);
    let r_outer = 12.0 + ease_out * (max_ring_r - 12.0);
    let r_inner = 7.0 + (p * 1.15).min(1.0) * (max_ring_r * 0.52);
    let dot_r = 5.5 + 1.8 * (p * std::f32::consts::TAU * 2.5).sin().abs();

    let (cr, cg, cb) = (f32::from(rgb.0), f32::from(rgb.1), f32::from(rgb.2));
    let cx = half - 0.5;
    let cy = half - 0.5;

    for y in 0..side {
        let dy = (y as f32) - cy;
        let row_off = y * side * 4;
        for x in 0..side {
            let dx = (x as f32) - cx;
            let dist = (dx * dx + dy * dy).sqrt();

            // Primary expanding ring: sharp core + soft radial glow.
            let d_outer = (dist - r_outer).abs();
            let ring_core = (-((d_outer / 2.6).powi(2))).exp();
            let ring_glow = (-((d_outer / 9.5).powi(2))).exp() * 0.42;

            // Trailing inner ripple.
            let d_inner = (dist - r_inner).abs();
            let inner_ring = (-((d_inner / 2.2).powi(2))).exp() * 0.65 * (1.0 - p * 0.5);

            // Center glowing dot with subtle white-hot center.
            let dot_alpha = if dist <= dot_r {
                1.0
            } else {
                (-(((dist - dot_r) / 4.2).powi(2))).exp() * 0.75
            } * (1.0 - p * 0.45);
            let white_boost = if dist <= dot_r * 0.65 {
                0.65 * (1.0 - dist / (dot_r * 0.65))
            } else {
                0.0
            } + ring_core * 0.32;

            let raw_alpha = (ring_core + ring_glow + inner_ring + dot_alpha).min(1.0) * envelope;
            let off = row_off + x * 4;
            if raw_alpha <= 0.002 {
                bgra_premul[off] = 0;
                bgra_premul[off + 1] = 0;
                bgra_premul[off + 2] = 0;
                bgra_premul[off + 3] = 0;
                continue;
            }

            let wb = white_boost.clamp(0.0, 0.85);
            let r_s = (cr + (255.0 - cr) * wb).clamp(0.0, 255.0);
            let g_s = (cg + (255.0 - cg) * wb).clamp(0.0, 255.0);
            let b_s = (cb + (255.0 - cb) * wb).clamp(0.0, 255.0);

            let a_u8 = (raw_alpha * 255.0).round().clamp(0.0, 255.0) as u8;
            // Premultiply channels strictly against integer `a_u8` so `B, G, R <= A` always holds.
            let pm_b = ((b_s.round() as u16) * u16::from(a_u8) + 127) / 255;
            let pm_g = ((g_s.round() as u16) * u16::from(a_u8) + 127) / 255;
            let pm_r = ((r_s.round() as u16) * u16::from(a_u8) + 127) / 255;

            bgra_premul[off] = pm_b.min(u16::from(a_u8)) as u8;
            bgra_premul[off + 1] = pm_g.min(u16::from(a_u8)) as u8;
            bgra_premul[off + 2] = pm_r.min(u16::from(a_u8)) as u8;
            bgra_premul[off + 3] = a_u8;
        }
    }
}

/// Thread-safe, non-blocking controller for the host-side Co-op Laser Pointer overlay.
///
/// Spawns its Win32 layered-window thread lazily on the first `trigger()` call and consumes
/// 0% CPU whenever no laser ping is active. Dropping cleanly shuts down the window and thread.
pub struct LaserOverlayController {
    #[cfg(windows)]
    inner: platform::ControllerInner,
    #[cfg(not(windows))]
    _private: (),
}

impl Default for LaserOverlayController {
    fn default() -> Self {
        Self::new()
    }
}

impl LaserOverlayController {
    pub fn new() -> Self {
        #[cfg(windows)]
        {
            Self {
                inner: platform::ControllerInner::new(),
            }
        }
        #[cfg(not(windows))]
        {
            Self { _private: () }
        }
    }

    /// Triggers a pulsing laser pointer ping centered on physical screen coordinates
    /// `(screen_x, screen_y)` using color slot `color_idx % 8`. Never blocks the caller.
    pub fn trigger(&self, screen_x: i32, screen_y: i32, color_idx: u8) {
        #[cfg(windows)]
        self.inner.trigger(screen_x, screen_y, color_idx);
        #[cfg(not(windows))]
        let _ = (screen_x, screen_y, color_idx);
    }

    /// Explicitly hides/destroys the overlay window and joins its worker thread. Idempotent.
    pub fn shutdown(&mut self) {
        #[cfg(windows)]
        self.inner.shutdown();
    }
}

impl Drop for LaserOverlayController {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(windows)]
mod platform {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::{mpsc, Arc, Mutex, OnceLock};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
        AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP,
        HDC, HGDIOBJ,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        GetWindowLongPtrW, KillTimer, PostMessageW, PostQuitMessage, RegisterClassExW, SetTimer,
        SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
        UpdateLayeredWindow, GWLP_USERDATA, HWND_TOPMOST, MSG, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, ULW_ALPHA, WDA_EXCLUDEFROMCAPTURE, WM_APP,
        WM_MOUSEACTIVATE, WM_NCDESTROY, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    };

    use super::{
        centered_window_origin, laser_color_rgb, render_laser_ring_bgra_premul,
        LASER_ANIM_INTERVAL_MS, LASER_DURATION_MS, LASER_WINDOW_SIZE,
    };

    const LASER_CHANNEL_CAP: usize = 32;
    const TIMER_LASER_ANIM_ID: usize = 1;
    const WM_VELOX_LASER_WAKE: u32 = WM_APP + 0x31;
    const WM_VELOX_LASER_STOP: u32 = WM_APP + 0x32;
    const MA_NOACTIVATE: isize = 3;

    #[derive(Debug, Clone, Copy)]
    enum LaserCommand {
        Ping {
            screen_x: i32,
            screen_y: i32,
            color_idx: u8,
        },
        Stop,
    }

    #[derive(Debug, Clone, Copy)]
    struct ActivePing {
        screen_x: i32,
        screen_y: i32,
        color_idx: u8,
        started_at: Instant,
    }

    pub(super) struct ControllerInner {
        tx: mpsc::SyncSender<LaserCommand>,
        rx_slot: Mutex<Option<mpsc::Receiver<LaserCommand>>>,
        thread: Mutex<Option<JoinHandle<()>>>,
        hwnd_raw: Arc<AtomicIsize>,
        stop_flag: Arc<AtomicBool>,
    }

    impl ControllerInner {
        pub(super) fn new() -> Self {
            let (tx, rx) = mpsc::sync_channel::<LaserCommand>(LASER_CHANNEL_CAP);
            Self {
                tx,
                rx_slot: Mutex::new(Some(rx)),
                thread: Mutex::new(None),
                hwnd_raw: Arc::new(AtomicIsize::new(0)),
                stop_flag: Arc::new(AtomicBool::new(false)),
            }
        }

        pub(super) fn trigger(&self, screen_x: i32, screen_y: i32, color_idx: u8) {
            if self.stop_flag.load(Ordering::Acquire) {
                return;
            }
            let _ = self.tx.try_send(LaserCommand::Ping {
                screen_x,
                screen_y,
                color_idx: color_idx % 8,
            });

            self.ensure_thread_started();

            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                let hwnd = HWND(raw as *mut c_void);
                // SAFETY: `PostMessageW` is thread-safe and harmless if the window already closed.
                unsafe {
                    let _ = PostMessageW(hwnd, WM_VELOX_LASER_WAKE, WPARAM(0), LPARAM(0));
                }
            }
        }

        fn ensure_thread_started(&self) {
            let rx_opt = self.rx_slot.lock().ok().and_then(|mut g| g.take());
            let Some(rx) = rx_opt else {
                return;
            };
            if self.stop_flag.load(Ordering::Acquire) {
                return;
            }
            let hwnd_raw = Arc::clone(&self.hwnd_raw);
            let stop_flag = Arc::clone(&self.stop_flag);
            match std::thread::Builder::new()
                .name("velox-laser-overlay".to_owned())
                .spawn(move || run_laser_thread(rx, hwnd_raw, stop_flag))
            {
                Ok(handle) => {
                    if let Ok(mut guard) = self.thread.lock() {
                        *guard = Some(handle);
                    }
                }
                Err(err) => {
                    tracing::debug!(error = %err, "failed to spawn velox-laser-overlay thread");
                }
            }
        }

        pub(super) fn shutdown(&mut self) {
            self.stop_flag.store(true, Ordering::Release);
            let _ = self.tx.try_send(LaserCommand::Stop);
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                let hwnd = HWND(raw as *mut c_void);
                // SAFETY: `PostMessageW` is thread-safe; wakes `GetMessageW` to destroy the window.
                unsafe {
                    let _ = PostMessageW(hwnd, WM_VELOX_LASER_STOP, WPARAM(0), LPARAM(0));
                }
            }
            let handle_opt = self.thread.lock().ok().and_then(|mut g| g.take());
            if let Some(handle) = handle_opt {
                let _ = handle.join();
            }
        }
    }

    /// RAII-managed 32bpp premultiplied BGRA DIB section + memory DC for `UpdateLayeredWindow`.
    struct LayeredSurface {
        mem_dc: HDC,
        bmp: HBITMAP,
        old_bmp: HGDIOBJ,
        bits_ptr: *mut u8,
        byte_len: usize,
        size: i32,
    }

    impl LayeredSurface {
        fn new(size: i32) -> Option<Self> {
            if size <= 0 {
                return None;
            }
            let side = size as usize;
            let byte_len = side.checked_mul(side)?.checked_mul(4)?;

            // SAFETY: Creates a memory DC and top-down 32bpp DIB section owned by `LayeredSurface`.
            unsafe {
                let mem_dc = CreateCompatibleDC(HDC::default());
                if mem_dc.is_invalid() {
                    return None;
                }
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: size,
                        biHeight: -size, // top-down DIB
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut raw_bits: *mut c_void = std::ptr::null_mut();
                let Ok(bmp) = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut raw_bits, None, 0)
                else {
                    let _ = DeleteDC(mem_dc);
                    return None;
                };
                if bmp.is_invalid() || raw_bits.is_null() {
                    if !bmp.is_invalid() {
                        let _ = DeleteObject(bmp);
                    }
                    let _ = DeleteDC(mem_dc);
                    return None;
                }
                let old_bmp = SelectObject(mem_dc, bmp);
                Some(Self {
                    mem_dc,
                    bmp,
                    old_bmp,
                    bits_ptr: raw_bits.cast::<u8>(),
                    byte_len,
                    size,
                })
            }
        }

        fn pixels_mut(&mut self) -> &mut [u8] {
            // SAFETY: `bits_ptr` points to a valid `byte_len`-byte DIB section owned by `self`
            // until `DeleteObject(self.bmp)` in `Drop`.
            unsafe { std::slice::from_raw_parts_mut(self.bits_ptr, self.byte_len) }
        }
    }

    impl Drop for LayeredSurface {
        fn drop(&mut self) {
            // SAFETY: Restores previous GDI bitmap before deleting DIB and DC (zero handle leaks).
            unsafe {
                if !self.mem_dc.is_invalid() {
                    if !self.old_bmp.is_invalid() {
                        let _ = SelectObject(self.mem_dc, self.old_bmp);
                    }
                    if !self.bmp.is_invalid() {
                        let _ = DeleteObject(self.bmp);
                    }
                    let _ = DeleteDC(self.mem_dc);
                }
            }
        }
    }

    type ResyncSlot = Rc<RefCell<Option<(mpsc::Receiver<LaserCommand>, Option<ActivePing>)>>>;

    struct LaserWndState {
        rx: Option<mpsc::Receiver<LaserCommand>>,
        hwnd_raw: Arc<AtomicIsize>,
        stop_flag: Arc<AtomicBool>,
        surface: LayeredSurface,
        active_ping: Option<ActivePing>,
        pending_resync_ping: Option<ActivePing>,
        resync_slot: ResyncSlot,
        timer_active: bool,
        visible: bool,
    }

    impl LaserWndState {
        unsafe fn stop_animation_and_hide(&mut self, hwnd: HWND) {
            if self.timer_active {
                let _ = KillTimer(hwnd, TIMER_LASER_ANIM_ID);
                self.timer_active = false;
            }
            self.active_ping = None;
            if self.visible {
                let _ = ShowWindow(hwnd, SW_HIDE);
                self.visible = false;
            }
        }

        unsafe fn render_and_present(&mut self, hwnd: HWND) {
            let Some(ping) = self.active_ping else {
                self.stop_animation_and_hide(hwnd);
                return;
            };
            let elapsed = ping.started_at.elapsed();
            let duration = Duration::from_millis(LASER_DURATION_MS);
            if elapsed >= duration {
                self.stop_animation_and_hide(hwnd);
                return;
            }

            let progress = (elapsed.as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0);
            let rgb = laser_color_rgb(ping.color_idx);
            let side = self.surface.size;
            render_laser_ring_bgra_premul(self.surface.pixels_mut(), side, progress, rgb);

            let (origin_x, origin_y) = centered_window_origin(ping.screen_x, ping.screen_y, side);
            let pt_dst = POINT {
                x: origin_x,
                y: origin_y,
            };
            let pt_src = POINT { x: 0, y: 0 };
            let wnd_size = SIZE { cx: side, cy: side };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };

            let _ = UpdateLayeredWindow(
                hwnd,
                HDC::default(),
                Some(std::ptr::from_ref(&pt_dst)),
                Some(std::ptr::from_ref(&wnd_size)),
                self.surface.mem_dc,
                Some(std::ptr::from_ref(&pt_src)),
                COLORREF(0),
                Some(std::ptr::from_ref(&blend)),
                ULW_ALPHA,
            );

            if !self.visible {
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );
                self.visible = true;
            }

            if !self.timer_active {
                let _ = SetTimer(hwnd, TIMER_LASER_ANIM_ID, LASER_ANIM_INTERVAL_MS, None);
                self.timer_active = true;
            }
        }

        unsafe fn drain_commands(&mut self, hwnd: HWND) -> bool {
            let mut should_stop = self.stop_flag.load(Ordering::Acquire);
            let mut latest_ping: Option<ActivePing> = None;

            let Some(rx) = self.rx.as_ref() else {
                self.stop_animation_and_hide(hwnd);
                return true;
            };
            loop {
                match rx.try_recv() {
                    Ok(LaserCommand::Ping {
                        screen_x,
                        screen_y,
                        color_idx,
                    }) => {
                        latest_ping = Some(ActivePing {
                            screen_x,
                            screen_y,
                            color_idx,
                            started_at: Instant::now(),
                        });
                    }
                    Ok(LaserCommand::Stop) | Err(mpsc::TryRecvError::Disconnected) => {
                        should_stop = true;
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }

            if should_stop {
                self.stop_animation_and_hide(hwnd);
                return true;
            }

            if let Some(ping) = latest_ping {
                // `SetThreadDesktop` fails unconditionally with `ERROR_BUSY` while this thread
                // still owns an `HWND`. When running as `SYSTEM` across a UAC / Lock Screen
                // desktop switch, hand `rx` + `ping` back to the outer loop, destroy `hwnd` so
                // the thread owns 0 windows, switch desktops cleanly, and recreate `hwnd`.
                if crate::service::is_running_as_system()
                    && !crate::service::is_thread_on_active_input_desktop()
                {
                    self.pending_resync_ping = Some(ping);
                    self.stop_animation_and_hide(hwnd);
                    return true;
                }
                self.active_ping = Some(ping);
                // Re-assert topmost Z-order on every fresh ping above borderless/fullscreen apps.
                self.visible = false;
                self.render_and_present(hwnd);
            }
            false
        }
    }

    fn run_laser_thread(
        rx: mpsc::Receiver<LaserCommand>,
        hwnd_raw: Arc<AtomicIsize>,
        stop_flag: Arc<AtomicBool>,
    ) {
        if stop_flag.load(Ordering::Acquire) {
            return;
        }

        static CLASS_REG: OnceLock<bool> = OnceLock::new();
        let Ok(hinst) = (unsafe { GetModuleHandleW(PCWSTR::null()) }) else {
            return;
        };

        let registered = *CLASS_REG.get_or_init(|| {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(laser_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: w!("VeloxLaserOverlayWnd"),
                ..Default::default()
            };
            // SAFETY: Valid `WNDCLASSEXW` registered once per process.
            unsafe { RegisterClassExW(&wc) != 0 }
        });
        if !registered {
            return;
        }

        let ex_style = WS_EX_TOPMOST
            | WS_EX_TRANSPARENT
            | WS_EX_LAYERED
            | WS_EX_TOOLWINDOW
            | WS_EX_NOACTIVATE;

        let mut current_rx = rx;
        let mut initial_ping: Option<ActivePing> = None;

        // Outer desktop lifecycle loop: guarantees 0 `HWND`s are owned by this thread whenever
        // `sync_thread_to_active_input_desktop()` switches between `Default` and `Winlogon`.
        loop {
            if stop_flag.load(Ordering::Acquire) {
                break;
            }
            if crate::service::is_running_as_system() {
                let _ = crate::service::sync_thread_to_active_input_desktop();
            }

            let Some(surface) = LayeredSurface::new(LASER_WINDOW_SIZE) else {
                break;
            };

            // Created hidden (no WS_VISIBLE) until a ping arrives.
            let Ok(hwnd) = (unsafe {
                CreateWindowExW(
                    ex_style,
                    w!("VeloxLaserOverlayWnd"),
                    w!("Velox Laser Overlay"),
                    WS_POPUP,
                    0,
                    0,
                    LASER_WINDOW_SIZE,
                    LASER_WINDOW_SIZE,
                    HWND::default(),
                    None,
                    hinst,
                    None,
                )
            }) else {
                break;
            };

            // Exclude from DXGI screen capture (best-effort) so viewers render only their own 0ms
            // local LaserPing ring without a delayed duplicate baked into the video stream.
            unsafe {
                let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            }

            let resync_slot: ResyncSlot = Rc::new(RefCell::new(None));
            let state = Box::new(LaserWndState {
                rx: Some(current_rx),
                hwnd_raw: Arc::clone(&hwnd_raw),
                stop_flag: Arc::clone(&stop_flag),
                surface,
                active_ping: initial_ping.take(),
                pending_resync_ping: None,
                resync_slot: Rc::clone(&resync_slot),
                timer_active: false,
                visible: false,
            });
            let state_ptr = Box::into_raw(state);

            // SAFETY: `state_ptr` is owned by `hwnd` until `WM_NCDESTROY` reclaims it via `Box::from_raw`.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
            }
            hwnd_raw.store(hwnd.0 as isize, Ordering::Release);

            // Guard against shutdown racing with window creation before `hwnd_raw` became visible.
            if stop_flag.load(Ordering::Acquire) {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            } else {
                // Render any pending resync ping immediately and drain any queued pings in `rx`.
                unsafe {
                    if let Some(st) = state_ptr.as_mut() {
                        if st.active_ping.is_some() {
                            st.render_and_present(hwnd);
                        }
                    }
                    let _ = PostMessageW(hwnd, WM_VELOX_LASER_WAKE, WPARAM(0), LPARAM(0));
                }
            }

            let mut msg = MSG::default();
            // Blocks in kernel with 0% CPU whenever no ping animation timer is active.
            while unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0) }.as_bool() {
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }

            hwnd_raw.store(0, Ordering::Release);

            let recovered = resync_slot.borrow_mut().take();
            match recovered {
                Some((recovered_rx, pending)) if !stop_flag.load(Ordering::Acquire) => {
                    current_rx = recovered_rx;
                    initial_ping = pending;
                }
                _ => break,
            }
        }
    }

    unsafe extern "system" fn laser_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut LaserWndState;
            match msg {
                WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE),
                WM_VELOX_LASER_WAKE => {
                    if !ptr.is_null() {
                        let st = &mut *ptr;
                        if st.drain_commands(hwnd) {
                            let _ = DestroyWindow(hwnd);
                        }
                    }
                    LRESULT(0)
                }
                WM_VELOX_LASER_STOP => {
                    if !ptr.is_null() {
                        (*ptr).stop_animation_and_hide(hwnd);
                    }
                    let _ = DestroyWindow(hwnd);
                    LRESULT(0)
                }
                WM_TIMER => {
                    if wparam.0 == TIMER_LASER_ANIM_ID && !ptr.is_null() {
                        let st = &mut *ptr;
                        if st.stop_flag.load(Ordering::Acquire) {
                            st.stop_animation_and_hide(hwnd);
                            let _ = DestroyWindow(hwnd);
                        } else {
                            st.render_and_present(hwnd);
                        }
                    }
                    LRESULT(0)
                }
                WM_NCDESTROY => {
                    if !ptr.is_null() {
                        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                        let mut boxed = Box::from_raw(ptr);
                        boxed.stop_animation_and_hide(hwnd);
                        boxed.hwnd_raw.store(0, Ordering::Release);
                        if let (Some(pending), Some(recovered_rx)) =
                            (boxed.pending_resync_ping.take(), boxed.rx.take())
                        {
                            *boxed.resync_slot.borrow_mut() = Some((recovered_rx, Some(pending)));
                        }
                        drop(boxed);
                    }
                    PostQuitMessage(0);
                    LRESULT(0)
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }))
        .unwrap_or_else(|_| DefWindowProcW(hwnd, msg, wparam, lparam))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_norm_to_screen_point_and_centering_handle_multi_monitor_offsets() {
        let secondary = DisplayRect {
            left: -1920,
            top: 120,
            right: 0,
            bottom: 1200,
        };
        assert_eq!(map_norm_to_screen_point(0, 0, secondary), (-1920, 120));
        assert_eq!(
            map_norm_to_screen_point(65_535, 65_535, secondary),
            (-1, 1199)
        );
        let (mid_x, mid_y) = map_norm_to_screen_point(32_768, 32_768, secondary);
        assert!((-962..=-958).contains(&mid_x));
        assert!((658..=662).contains(&mid_y));

        assert_eq!(centered_window_origin(500, 400, LASER_WINDOW_SIZE), (410, 310));
    }

    #[test]
    fn render_laser_ring_produces_valid_premultiplied_bgra_and_fades_to_zero() {
        let side = LASER_WINDOW_SIZE;
        let mut buf = vec![0u8; (side as usize) * (side as usize) * 4];
        render_laser_ring_bgra_premul(&mut buf, side, 0.25, laser_color_rgb(0));

        let mut max_alpha = 0u8;
        for &[b, g, r, a] in buf.as_chunks::<4>().0 {
            // Premultiplied BGRA invariant required by `UpdateLayeredWindow(AC_SRC_ALPHA)`.
            assert!(
                b <= a && g <= a && r <= a,
                "non-premultiplied pixel: {:?}",
                [b, g, r, a]
            );
            max_alpha = max_alpha.max(a);
        }
        assert!(max_alpha > 150, "expected bright visible laser ring at t=0.25");

        // At progress == 1.0, entire surface must be completely transparent (0).
        render_laser_ring_bgra_premul(&mut buf, side, 1.0, laser_color_rgb(1));
        assert!(buf.iter().all(|&v| v == 0));

        // Color index wraps cleanly across 8-color palette.
        assert_eq!(laser_color_rgb(0), laser_color_rgb(8));
        assert_ne!(laser_color_rgb(0), laser_color_rgb(1));
    }
}
