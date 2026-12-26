use velox_core::protocol::{MAX_DISPLAY_NAME_BYTES, MAX_VIDEO_DIMENSION};

/// Desktop coordinates of a display monitor in Windows virtual screen space (physical pixels).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl DisplayRect {
    pub const fn width(&self) -> u32 {
        let diff = self.right.saturating_sub(self.left);
        if diff > 0 {
            diff as u32
        } else {
            0
        }
    }

    pub const fn height(&self) -> u32 {
        let diff = self.bottom.saturating_sub(self.top);
        if diff > 0 {
            diff as u32
        } else {
            0
        }
    }

    pub const fn is_primary(&self) -> bool {
        self.left == 0 && self.top == 0
    }
}

/// Candidate display mode reported by the monitor driver (`EnumDisplaySettingsW`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayModeCandidate {
    pub width: u16,
    pub height: u16,
    pub refresh_hz: u32,
    pub bpp: u32,
}

/// Detailed display descriptor exposing both protocol [`velox_core::protocol::DisplayInfo`]
/// and whether the monitor is backed by a Windows Virtual Display Driver (VDD / IDD).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailedDisplayInfo {
    pub info: velox_core::protocol::DisplayInfo,
    pub is_virtual: bool,
}

const VIRTUAL_DISPLAY_DRIVER_MARKERS: &[&str] = &[
    "iddsampledriver",
    "mttvdd",
    "virtual display driver",
    "parsec virtual display",
    "indirect display",
    "usbmmidd",
    "virtualdisplay",
];

/// Returns `true` when a Windows display adapter/monitor string or hardware ID belongs to a known
/// Virtual Display Driver (IddSampleDriver, MttVDD, Parsec Virtual Display, Indirect Display, etc.).
pub fn is_virtual_display_driver_name(device_string: &str, device_id: &str) -> bool {
    let s_lower = device_string.to_ascii_lowercase();
    let id_lower = device_id.to_ascii_lowercase();
    VIRTUAL_DISPLAY_DRIVER_MARKERS
        .iter()
        .any(|marker| s_lower.contains(marker) || id_lower.contains(marker))
}

const MIN_VALID_RES_W: u16 = 640;
const MIN_VALID_RES_H: u16 = 480;
const MAX_VALID_RES_W: u16 = 7_680;
const MAX_VALID_RES_H: u16 = 4_320;
const MIN_REFRESH_HZ: u32 = 60;
const MIN_COLOR_BPP: u32 = 24;

/// Selects the best hardware-supported display mode (`refresh_hz >= 60`, true-color `bpp >= 24`)
/// matching `(req_width, req_height)` exactly if available, or the closest supported mode
/// otherwise. Rejects absurd dimensions or extreme aspect ratios (`> 4:1`).
pub fn select_best_display_mode(
    candidates: &[DisplayModeCandidate],
    req_width: u16,
    req_height: u16,
    preferred_bpp: u32,
) -> Option<DisplayModeCandidate> {
    select_best_display_mode_with_fps(candidates, req_width, req_height, preferred_bpp, 0)
}

/// Selects the best supported display mode matching `(req_width, req_height)` and honoring
/// `preferred_fps` (e.g. `120` for 120Hz Warp / Virtual Display Driver modes) as well as
/// smartphone ultrawide aspect ratios (`20:9`, e.g. `2400x1080`, `2560x1152`) when exposed.
pub fn select_best_display_mode_with_fps(
    candidates: &[DisplayModeCandidate],
    req_width: u16,
    req_height: u16,
    preferred_bpp: u32,
    preferred_fps: u32,
) -> Option<DisplayModeCandidate> {
    if !(MIN_VALID_RES_W..=MAX_VALID_RES_W).contains(&req_width)
        || !(MIN_VALID_RES_H..=MAX_VALID_RES_H).contains(&req_height)
    {
        return None;
    }

    let rw = u64::from(req_width);
    let rh = u64::from(req_height);
    // Reject absurd aspect ratios (> 4:1 or < 1:4); smartphone 20:9 (~2.22:1) is well within bounds.
    if rw > rh.saturating_mul(4) || rh > rw.saturating_mul(4) {
        return None;
    }

    let eligible: Vec<DisplayModeCandidate> = candidates
        .iter()
        .copied()
        .filter(|m| {
            m.width >= MIN_VALID_RES_W
                && m.height >= MIN_VALID_RES_H
                && m.width <= MAX_VIDEO_DIMENSION
                && m.height <= MAX_VIDEO_DIMENSION
                && m.refresh_hz >= MIN_REFRESH_HZ
                && m.bpp >= MIN_COLOR_BPP
        })
        .collect();
    if eligible.is_empty() {
        return None;
    }

    // Prefer modes matching the monitor's current bit depth when available.
    let target_bpp = preferred_bpp.max(MIN_COLOR_BPP);
    let bpp_pool: Vec<DisplayModeCandidate> = eligible
        .iter()
        .copied()
        .filter(|m| m.bpp == target_bpp)
        .collect();
    let pool = if bpp_pool.is_empty() {
        &eligible
    } else {
        &bpp_pool
    };

    let refresh_rank = |hz: u32| -> (u8, u8, u32) {
        if preferred_fps >= 100 {
            let meets_target = u8::from(hz >= preferred_fps);
            // Exact target (e.g. 120Hz) or integer multiple (240Hz) eliminates frame-pacing judder.
            let exact_or_mult =
                u8::from(hz == preferred_fps || (hz > preferred_fps && hz.is_multiple_of(preferred_fps)));
            (meets_target, exact_or_mult, hz)
        } else {
            (0, 0, hz)
        }
    };

    // 1. Exact resolution match: choose best refresh rate >= 60 Hz (honoring preferred_fps >= 100).
    if let Some(exact) = pool
        .iter()
        .copied()
        .filter(|m| m.width == req_width && m.height == req_height)
        .max_by_key(|m| (refresh_rank(m.refresh_hz), m.bpp))
    {
        return Some(exact);
    }

    // 2. Closest supported mode: if the client requests a smartphone/ultrawide aspect ratio
    //    (e.g. 20:9 like 2400x1080) and a Virtual Display Driver exposes a matching aspect mode
    //    (aspect delta <= 0.06, >= 70% scale), prefer the aspect-matched mode over 16:9 letterbox.
    let req_aspect = f64::from(req_width) / f64::from(req_height);
    let is_ultrawide_or_phone = req_aspect >= 2.0 || req_aspect <= 0.5;
    let is_aspect_matched_phone_mode = |m: DisplayModeCandidate| -> bool {
        if !is_ultrawide_or_phone {
            return false;
        }
        let cand_aspect = f64::from(m.width) / f64::from(m.height);
        let aspect_delta = (cand_aspect - req_aspect).abs();
        let min_w = (u32::from(req_width) * 7) / 10;
        let min_h = (u32::from(req_height) * 7) / 10;
        aspect_delta <= 0.06 && u32::from(m.width) >= min_w && u32::from(m.height) >= min_h
    };

    pool.iter().copied().min_by(|a, b| {
        let phone_a = is_aspect_matched_phone_mode(*a);
        let phone_b = is_aspect_matched_phone_mode(*b);
        let dist_a = u32::from(a.width.abs_diff(req_width))
            + u32::from(a.height.abs_diff(req_height));
        let dist_b = u32::from(b.width.abs_diff(req_width))
            + u32::from(b.height.abs_diff(req_height));
        let aspect_a = ((f64::from(a.width) / f64::from(a.height)) - req_aspect).abs();
        let aspect_b = ((f64::from(b.width) / f64::from(b.height)) - req_aspect).abs();
        // Quantize aspect delta to 0.001 so minor rounding doesn't defeat refresh tie-breaker.
        let aspect_qa = (aspect_a * 1_000.0).round() as u32;
        let aspect_qb = (aspect_b * 1_000.0).round() as u32;

        phone_b
            .cmp(&phone_a)
            .then_with(|| dist_a.cmp(&dist_b))
            .then_with(|| aspect_qa.cmp(&aspect_qb))
            .then_with(|| refresh_rank(b.refresh_hz).cmp(&refresh_rank(a.refresh_hz)))
            .then_with(|| b.bpp.cmp(&a.bpp))
    })
}

fn format_display_name(index: u8, width: u16, height: u16) -> String {
    let mut name = format!("Display {} ({width}x{height})", u16::from(index) + 1);
    if name.len() > MAX_DISPLAY_NAME_BYTES {
        name.truncate(MAX_DISPLAY_NAME_BYTES);
    }
    name
}

#[cfg(windows)]
mod platform {
    use windows::core::PCWSTR;
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, DXGI_ADAPTER_FLAG_SOFTWARE,
        DXGI_ERROR_NOT_FOUND,
    };
    use windows::Win32::Graphics::Gdi::{
        ChangeDisplaySettingsExW, EnumDisplayDevicesW, EnumDisplaySettingsW, CDS_FULLSCREEN,
        CDS_TYPE, DEVMODEW, DISP_CHANGE_SUCCESSFUL, DISPLAY_DEVICEW, DM_BITSPERPEL,
        DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS,
        ENUM_DISPLAY_SETTINGS_MODE,
    };

    use super::{
        format_display_name, is_virtual_display_driver_name, select_best_display_mode_with_fps,
        DetailedDisplayInfo, DisplayModeCandidate, DisplayRect,
    };
    use velox_core::protocol::{DisplayInfo, MAX_DISPLAYS, MAX_VIDEO_DIMENSION};

    // DISPLAY_DEVICE_ATTACHED_TO_DESKTOP / DISPLAY_DEVICE_PRIMARY_DEVICE from WinGDI.h.
    const DISPLAY_DEVICE_ATTACHED_TO_DESKTOP: u32 = 0x0000_0001;
    const DISPLAY_DEVICE_PRIMARY_DEVICE: u32 = 0x0000_0004;
    const MAX_ENUM_MODES: u32 = 4_096;

    pub(crate) struct EnumeratedDisplay {
        pub index: u8,
        pub info: DisplayInfo,
        pub is_virtual: bool,
        pub rect: DisplayRect,
        pub device_name: [u16; 32],
        pub adapter: Option<IDXGIAdapter1>,
        pub output: Option<IDXGIOutput>,
    }

    fn utf16_z_to_string(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    fn is_gdi_display_virtual(device_name: &[u16; 32]) -> bool {
        let target_name = utf16_z_to_string(device_name);
        for dev_idx in 0..64u32 {
            let mut dd = DISPLAY_DEVICEW {
                cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            // SAFETY: Valid `DISPLAY_DEVICEW` with exact `cb` size.
            if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), dev_idx, &mut dd, 0) }.as_bool() {
                break;
            }
            if !utf16_z_to_string(&dd.DeviceName).eq_ignore_ascii_case(&target_name) {
                continue;
            }
            if is_virtual_display_driver_name(
                &utf16_z_to_string(&dd.DeviceString),
                &utf16_z_to_string(&dd.DeviceID),
            ) {
                return true;
            }
            // Check attached monitor entry as well (IDD/VDD drivers often identify themselves here).
            for mon_idx in 0..4u32 {
                let mut mon = DISPLAY_DEVICEW {
                    cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
                    ..Default::default()
                };
                if !unsafe {
                    EnumDisplayDevicesW(
                        PCWSTR::from_raw(device_name.as_ptr()),
                        mon_idx,
                        &mut mon,
                        0,
                    )
                }
                .as_bool()
                {
                    break;
                }
                if is_virtual_display_driver_name(
                    &utf16_z_to_string(&mon.DeviceString),
                    &utf16_z_to_string(&mon.DeviceID),
                ) {
                    return true;
                }
            }
            break;
        }
        false
    }

    /// Scans Windows display devices (including inactive/indirect adapters) to detect whether a
    /// Virtual Display Driver (`IddSampleDriver`, `MttVDD`, `Parsec Virtual Display`,
    /// `Virtual Display Driver`, `Indirect Display`) is installed on this host.
    pub fn has_virtual_display_driver() -> bool {
        for dev_idx in 0..64u32 {
            let mut dd = DISPLAY_DEVICEW {
                cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            // SAFETY: Valid `DISPLAY_DEVICEW` with exact `cb` size.
            if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), dev_idx, &mut dd, 0) }.as_bool() {
                break;
            }
            if is_virtual_display_driver_name(
                &utf16_z_to_string(&dd.DeviceString),
                &utf16_z_to_string(&dd.DeviceID),
            ) {
                return true;
            }
            let mut dev_name = dd.DeviceName;
            dev_name[31] = 0;
            for mon_idx in 0..4u32 {
                let mut mon = DISPLAY_DEVICEW {
                    cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
                    ..Default::default()
                };
                if !unsafe {
                    EnumDisplayDevicesW(PCWSTR::from_raw(dev_name.as_ptr()), mon_idx, &mut mon, 0)
                }
                .as_bool()
                {
                    break;
                }
                if is_virtual_display_driver_name(
                    &utf16_z_to_string(&mon.DeviceString),
                    &utf16_z_to_string(&mon.DeviceID),
                ) {
                    return true;
                }
            }
        }
        false
    }

    fn query_current_devmode(device_name: &[u16; 32]) -> Option<DEVMODEW> {
        let mut dm = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        // SAFETY: `device_name` is a NUL-terminated UTF-16 GDI display name and `dm.dmSize` is exact.
        let ok = unsafe {
            EnumDisplaySettingsW(
                PCWSTR::from_raw(device_name.as_ptr()),
                ENUM_CURRENT_SETTINGS,
                &mut dm,
            )
        };
        ok.as_bool().then_some(dm)
    }

    fn enumerate_via_dxgi() -> Vec<EnumeratedDisplay> {
        let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
            return Vec::new();
        };

        struct RawOut {
            is_primary: bool,
            adapter_idx: u32,
            output_idx: u32,
            width: u16,
            height: u16,
            rect: DisplayRect,
            device_name: [u16; 32],
            adapter: IDXGIAdapter1,
            output: IDXGIOutput,
        }

        let mut raw = Vec::new();
        let mut adapter_idx = 0u32;
        loop {
            // SAFETY: Standard DXGI adapter enumeration loop.
            let adapter = match unsafe { factory.EnumAdapters1(adapter_idx) } {
                Ok(a) => a,
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(_) => break,
            };
            let is_software = unsafe { adapter.GetDesc1() }
                .map(|d| (d.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32)) != 0)
                .unwrap_or(false);
            if !is_software {
                let mut output_idx = 0u32;
                loop {
                    // SAFETY: Standard DXGI output enumeration on live hardware adapter.
                    let output = match unsafe { adapter.EnumOutputs(output_idx) } {
                        Ok(o) => o,
                        Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                        Err(_) => break,
                    };
                    if let Ok(desc) = unsafe { output.GetDesc() } {
                        let r = desc.DesktopCoordinates;
                        let rect = DisplayRect {
                            left: r.left,
                            top: r.top,
                            right: r.right,
                            bottom: r.bottom,
                        };
                        if desc.AttachedToDesktop.as_bool()
                            && rect.width() > 0
                            && rect.height() > 0
                        {
                            let mut dev_name = desc.DeviceName;
                            dev_name[31] = 0;

                            // Prefer physical pixel dimensions from `EnumDisplaySettingsW`.
                            let (phys_w, phys_h) = query_current_devmode(&dev_name)
                                .filter(|dm| dm.dmPelsWidth > 0 && dm.dmPelsHeight > 0)
                                .map(|dm| (dm.dmPelsWidth, dm.dmPelsHeight))
                                .unwrap_or((rect.width(), rect.height()));
                            let width =
                                u16::try_from(phys_w.min(u32::from(MAX_VIDEO_DIMENSION)))
                                    .unwrap_or(MAX_VIDEO_DIMENSION)
                                    .max(1);
                            let height =
                                u16::try_from(phys_h.min(u32::from(MAX_VIDEO_DIMENSION)))
                                    .unwrap_or(MAX_VIDEO_DIMENSION)
                                    .max(1);
                            let is_primary = rect.is_primary();

                            raw.push(RawOut {
                                is_primary,
                                adapter_idx,
                                output_idx,
                                width,
                                height,
                                rect,
                                device_name: dev_name,
                                adapter: adapter.clone(),
                                output,
                            });
                        }
                    }
                    output_idx = output_idx.saturating_add(1);
                }
            }
            adapter_idx = adapter_idx.saturating_add(1);
        }

        // Always keep the primary display at index 0 for deterministic single-source ordering.
        raw.sort_by_key(|item| (!item.is_primary, item.adapter_idx, item.output_idx));
        raw.truncate(MAX_DISPLAYS);

        raw.into_iter()
            .enumerate()
            .map(|(idx, item)| {
                let index = idx as u8;
                let info = DisplayInfo {
                    index,
                    name: format_display_name(index, item.width, item.height),
                    width: item.width,
                    height: item.height,
                    is_primary: item.is_primary,
                };
                let is_virtual = is_gdi_display_virtual(&item.device_name);
                EnumeratedDisplay {
                    index,
                    info,
                    is_virtual,
                    rect: item.rect,
                    device_name: item.device_name,
                    adapter: Some(item.adapter),
                    output: Some(item.output),
                }
            })
            .collect()
    }

    fn enumerate_via_gdi_fallback() -> Vec<EnumeratedDisplay> {
        struct RawGdi {
            is_primary: bool,
            dev_idx: u32,
            width: u16,
            height: u16,
            rect: DisplayRect,
            device_name: [u16; 32],
        }

        let mut raw = Vec::new();
        for dev_idx in 0..64u32 {
            let mut dd = DISPLAY_DEVICEW {
                cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            // SAFETY: Valid `DISPLAY_DEVICEW` with exact `cb` size.
            if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), dev_idx, &mut dd, 0) }.as_bool() {
                break;
            }
            if (dd.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP) == 0 {
                continue;
            }
            let mut dev_name = dd.DeviceName;
            dev_name[31] = 0;
            let Some(dm) = query_current_devmode(&dev_name) else {
                continue;
            };
            if dm.dmPelsWidth == 0 || dm.dmPelsHeight == 0 {
                continue;
            }
            // SAFETY: Active union variant for display devices is `Anonymous2` (`dmPosition`).
            let pos = unsafe { dm.Anonymous1.Anonymous2.dmPosition };
            let rect = DisplayRect {
                left: pos.x,
                top: pos.y,
                right: pos.x.saturating_add(dm.dmPelsWidth as i32),
                bottom: pos.y.saturating_add(dm.dmPelsHeight as i32),
            };
            let is_primary = (dd.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE) != 0
                || rect.is_primary();
            let width = u16::try_from(dm.dmPelsWidth.min(u32::from(MAX_VIDEO_DIMENSION)))
                .unwrap_or(MAX_VIDEO_DIMENSION)
                .max(1);
            let height = u16::try_from(dm.dmPelsHeight.min(u32::from(MAX_VIDEO_DIMENSION)))
                .unwrap_or(MAX_VIDEO_DIMENSION)
                .max(1);
            raw.push(RawGdi {
                is_primary,
                dev_idx,
                width,
                height,
                rect,
                device_name: dev_name,
            });
        }

        raw.sort_by_key(|item| (!item.is_primary, item.dev_idx));
        raw.truncate(MAX_DISPLAYS);

        raw.into_iter()
            .enumerate()
            .map(|(idx, item)| {
                let index = idx as u8;
                let info = DisplayInfo {
                    index,
                    name: format_display_name(index, item.width, item.height),
                    width: item.width,
                    height: item.height,
                    is_primary: item.is_primary,
                };
                let is_virtual = is_gdi_display_virtual(&item.device_name);
                EnumeratedDisplay {
                    index,
                    info,
                    is_virtual,
                    rect: item.rect,
                    device_name: item.device_name,
                    adapter: None,
                    output: None,
                }
            })
            .collect()
    }

    pub(crate) fn enumerate_displays_internal() -> Vec<EnumeratedDisplay> {
        let via_dxgi = enumerate_via_dxgi();
        if !via_dxgi.is_empty() {
            via_dxgi
        } else {
            enumerate_via_gdi_fallback()
        }
    }

    pub fn enumerate_displays() -> Vec<DisplayInfo> {
        enumerate_displays_internal()
            .into_iter()
            .map(|d| d.info)
            .collect()
    }

    pub fn enumerate_displays_detailed() -> Vec<DetailedDisplayInfo> {
        enumerate_displays_internal()
            .into_iter()
            .map(|d| DetailedDisplayInfo {
                info: d.info,
                is_virtual: d.is_virtual,
            })
            .collect()
    }

    pub fn display_rect_for_index(display_index: u8) -> Option<DisplayRect> {
        enumerate_displays_internal()
            .into_iter()
            .find(|d| d.index == display_index)
            .map(|d| d.rect)
    }

    pub(crate) fn resolve_dxgi_output(
        display_index: u8,
    ) -> Option<(IDXGIAdapter1, IDXGIOutput, DisplayRect)> {
        let entry = enumerate_displays_internal()
            .into_iter()
            .find(|d| d.index == display_index)?;
        Some((entry.adapter?, entry.output?, entry.rect))
    }

    /// RAII guard that temporarily switches a monitor's resolution using `CDS_FULLSCREEN`
    /// and unconditionally restores the original `DEVMODEW` in `restore()` / `Drop`.
    pub struct DisplayResolutionGuard {
        device_name: [u16; 32],
        original_mode: DEVMODEW,
        applied_width: u16,
        applied_height: u16,
        needs_restore: bool,
    }

    impl DisplayResolutionGuard {
        /// Applies a driver-verified display mode (`>= 60 Hz`) matching `(req_width, req_height)`
        /// on `display_index`, or returns an error without touching the display if no valid
        /// supported mode exists.
        pub fn apply_resolution(
            display_index: u8,
            req_width: u16,
            req_height: u16,
        ) -> Result<Self, String> {
            Self::apply_resolution_with_fps(display_index, req_width, req_height, 0)
        }

        /// Applies a driver-verified display mode matching `(req_width, req_height)` while
        /// preferring `preferred_fps` (e.g. `120` Hz on 120 FPS Warp / Virtual Display Drivers).
        pub fn apply_resolution_with_fps(
            display_index: u8,
            req_width: u16,
            req_height: u16,
            preferred_fps: u32,
        ) -> Result<Self, String> {
            let displays = enumerate_displays_internal();
            let target = displays
                .into_iter()
                .find(|d| d.index == display_index)
                .ok_or_else(|| format!("display index {display_index} not found"))?;

            let original_mode = query_current_devmode(&target.device_name).ok_or_else(|| {
                format!("EnumDisplaySettingsW(ENUM_CURRENT_SETTINGS) failed for display {display_index}")
            })?;

            let orig_w = u16::try_from(original_mode.dmPelsWidth).unwrap_or(0);
            let orig_h = u16::try_from(original_mode.dmPelsHeight).unwrap_or(0);
            let orig_hz = original_mode.dmDisplayFrequency;

            if orig_w == req_width
                && orig_h == req_height
                && (preferred_fps < 100 || orig_hz >= preferred_fps)
            {
                return Ok(Self {
                    device_name: target.device_name,
                    original_mode,
                    applied_width: orig_w,
                    applied_height: orig_h,
                    needs_restore: false,
                });
            }

            let mut candidates = Vec::new();
            let mut mode_records: Vec<(DisplayModeCandidate, DEVMODEW)> = Vec::new();
            for mode_num in 0..MAX_ENUM_MODES {
                let mut dm = DEVMODEW {
                    dmSize: std::mem::size_of::<DEVMODEW>() as u16,
                    ..Default::default()
                };
                // SAFETY: Valid NUL-terminated UTF-16 display name and initialized `DEVMODEW`.
                let ok = unsafe {
                    EnumDisplaySettingsW(
                        PCWSTR::from_raw(target.device_name.as_ptr()),
                        ENUM_DISPLAY_SETTINGS_MODE(mode_num),
                        &mut dm,
                    )
                };
                if !ok.as_bool() {
                    break;
                }
                let Ok(w) = u16::try_from(dm.dmPelsWidth) else {
                    continue;
                };
                let Ok(h) = u16::try_from(dm.dmPelsHeight) else {
                    continue;
                };
                let cand = DisplayModeCandidate {
                    width: w,
                    height: h,
                    refresh_hz: dm.dmDisplayFrequency,
                    bpp: dm.dmBitsPerPel,
                };
                candidates.push(cand);
                mode_records.push((cand, dm));
            }

            let chosen = select_best_display_mode_with_fps(
                &candidates,
                req_width,
                req_height,
                original_mode.dmBitsPerPel,
                preferred_fps,
            )
            .ok_or_else(|| {
                format!(
                    "no supported >=60Hz display mode matches {req_width}x{req_height} on display {display_index}"
                )
            })?;

            // If the best supported mode is already active, avoid an unnecessary mode flicker.
            if chosen.width == orig_w
                && chosen.height == orig_h
                && chosen.refresh_hz == orig_hz
            {
                return Ok(Self {
                    device_name: target.device_name,
                    original_mode,
                    applied_width: orig_w,
                    applied_height: orig_h,
                    needs_restore: false,
                });
            }

            let (_, mut chosen_dm) = mode_records
                .into_iter()
                .find(|(c, _)| *c == chosen)
                .ok_or_else(|| "selected display mode disappeared from table".to_owned())?;
            chosen_dm.dmFields |=
                DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY | DM_BITSPERPEL;

            // SAFETY: Applies a driver-enumerated temporary mode via `CDS_FULLSCREEN` (never
            // persisted to registry) so a crash or disconnect never leaves a permanent change.
            let res = unsafe {
                ChangeDisplaySettingsExW(
                    PCWSTR::from_raw(target.device_name.as_ptr()),
                    Some(&chosen_dm),
                    None,
                    CDS_FULLSCREEN,
                    None,
                )
            };
            if res != DISP_CHANGE_SUCCESSFUL {
                return Err(format!(
                    "ChangeDisplaySettingsExW({}x{}@{}Hz) failed with status {}",
                    chosen.width, chosen.height, chosen.refresh_hz, res.0
                ));
            }

            tracing::info!(
                display_index,
                from = %format!("{orig_w}x{orig_h}@{}Hz", original_mode.dmDisplayFrequency),
                to = %format!("{}x{}@{}Hz", chosen.width, chosen.height, chosen.refresh_hz),
                "temporarily adapted host display resolution (CDS_FULLSCREEN)"
            );

            Ok(Self {
                device_name: target.device_name,
                original_mode,
                applied_width: chosen.width,
                applied_height: chosen.height,
                needs_restore: true,
            })
        }

        pub const fn applied_dimensions(&self) -> (u16, u16) {
            (self.applied_width, self.applied_height)
        }

        #[allow(dead_code)]
        pub const fn did_change(&self) -> bool {
            self.needs_restore
        }

        /// Restores the original display mode. Safe and idempotent to call multiple times.
        pub fn restore(&mut self) {
            if !self.needs_restore {
                return;
            }
            self.needs_restore = false;

            // SAFETY: Restores the exact `DEVMODEW` captured prior to `CDS_FULLSCREEN`.
            let res = unsafe {
                ChangeDisplaySettingsExW(
                    PCWSTR::from_raw(self.device_name.as_ptr()),
                    Some(&self.original_mode),
                    None,
                    CDS_TYPE(0),
                    None,
                )
            };
            if res != DISP_CHANGE_SUCCESSFUL {
                // SAFETY: Fallback resets display to registry-stored defaults if exact DEVMODE rejected.
                let fallback = unsafe {
                    ChangeDisplaySettingsExW(
                        PCWSTR::from_raw(self.device_name.as_ptr()),
                        None,
                        None,
                        CDS_TYPE(0),
                        None,
                    )
                };
                if fallback != DISP_CHANGE_SUCCESSFUL {
                    tracing::warn!(
                        primary_status = res.0,
                        fallback_status = fallback.0,
                        "failed to restore original host display resolution"
                    );
                    return;
                }
            }
            tracing::info!(
                restored = %format!(
                    "{}x{}@{}Hz",
                    self.original_mode.dmPelsWidth,
                    self.original_mode.dmPelsHeight,
                    self.original_mode.dmDisplayFrequency
                ),
                "restored original host display resolution"
            );
        }

        #[cfg(test)]
        pub(super) fn new_noop_for_test(width: u16, height: u16) -> Self {
            Self {
                device_name: [0u16; 32],
                original_mode: DEVMODEW::default(),
                applied_width: width,
                applied_height: height,
                needs_restore: false,
            }
        }
    }

    impl Drop for DisplayResolutionGuard {
        fn drop(&mut self) {
            self.restore();
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use velox_core::protocol::DisplayInfo;

    use super::{DetailedDisplayInfo, DisplayRect};

    pub fn enumerate_displays() -> Vec<DisplayInfo> {
        Vec::new()
    }

    pub fn enumerate_displays_detailed() -> Vec<DetailedDisplayInfo> {
        Vec::new()
    }

    pub fn has_virtual_display_driver() -> bool {
        false
    }

    pub fn display_rect_for_index(_display_index: u8) -> Option<DisplayRect> {
        None
    }

    pub struct DisplayResolutionGuard {
        applied_width: u16,
        applied_height: u16,
        needs_restore: bool,
    }

    impl DisplayResolutionGuard {
        pub fn apply_resolution(
            _display_index: u8,
            _req_width: u16,
            _req_height: u16,
        ) -> Result<Self, String> {
            Err("display resolution switching is only supported on Windows".to_owned())
        }

        pub fn apply_resolution_with_fps(
            _display_index: u8,
            _req_width: u16,
            _req_height: u16,
            _preferred_fps: u32,
        ) -> Result<Self, String> {
            Err("display resolution switching is only supported on Windows".to_owned())
        }

        pub const fn applied_dimensions(&self) -> (u16, u16) {
            (self.applied_width, self.applied_height)
        }

        #[allow(dead_code)]
        pub const fn did_change(&self) -> bool {
            self.needs_restore
        }

        pub fn restore(&mut self) {
            self.needs_restore = false;
        }

        #[cfg(test)]
        pub(super) fn new_noop_for_test(width: u16, height: u16) -> Self {
            Self {
                applied_width: width,
                applied_height: height,
                needs_restore: false,
            }
        }
    }

    impl Drop for DisplayResolutionGuard {
        fn drop(&mut self) {
            self.restore();
        }
    }
}

pub use platform::{
    display_rect_for_index, enumerate_displays, enumerate_displays_detailed,
    has_virtual_display_driver, DisplayResolutionGuard,
};
#[cfg(windows)]
pub(crate) use platform::resolve_dxgi_output;

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_modes() -> Vec<DisplayModeCandidate> {
        vec![
            DisplayModeCandidate {
                width: 1280,
                height: 720,
                refresh_hz: 60,
                bpp: 32,
            },
            DisplayModeCandidate {
                width: 1920,
                height: 1080,
                refresh_hz: 30,
                bpp: 32,
            },
            DisplayModeCandidate {
                width: 1920,
                height: 1080,
                refresh_hz: 60,
                bpp: 32,
            },
            DisplayModeCandidate {
                width: 1920,
                height: 1080,
                refresh_hz: 144,
                bpp: 32,
            },
            DisplayModeCandidate {
                width: 1920,
                height: 1080,
                refresh_hz: 144,
                bpp: 16,
            },
            DisplayModeCandidate {
                width: 2560,
                height: 1440,
                refresh_hz: 60,
                bpp: 32,
            },
            DisplayModeCandidate {
                width: 2560,
                height: 1440,
                refresh_hz: 165,
                bpp: 32,
            },
        ]
    }

    #[test]
    fn select_best_mode_picks_exact_highest_refresh_at_or_above_60hz() {
        let modes = sample_modes();
        let chosen = select_best_display_mode(&modes, 1920, 1080, 32).expect("exact 1080p");
        assert_eq!(chosen.width, 1920);
        assert_eq!(chosen.height, 1080);
        assert_eq!(chosen.refresh_hz, 144);
        assert_eq!(chosen.bpp, 32);

        let chosen_1440 = select_best_display_mode(&modes, 2560, 1440, 32).expect("exact 1440p");
        assert_eq!(chosen_1440.refresh_hz, 165);
    }

    #[test]
    fn select_best_mode_chooses_closest_supported_for_nonstandard_client_resolution() {
        let modes = sample_modes();
        // Android phone aspect (2400x1080) should match closest 1920x1080@144Hz.
        let chosen = select_best_display_mode(&modes, 2400, 1080, 32).expect("closest 1080p");
        assert_eq!((chosen.width, chosen.height), (1920, 1080));
        assert_eq!(chosen.refresh_hz, 144);
    }

    #[test]
    fn select_best_mode_rejects_absurd_dimensions_and_sub_60hz_only_tables() {
        let modes = sample_modes();
        for &(w, h) in &[
            (0u16, 0u16),
            (320, 240),
            (639, 480),
            (640, 479),
            (10_000, 5_000),
            (3840, 480), // > 4:1 absurd strip
            (640, 3000), // < 1:4 absurd strip
        ] {
            assert_eq!(
                select_best_display_mode(&modes, w, h, 32),
                None,
                "expected rejection for {w}x{h}"
            );
        }

        let low_hz_only = vec![
            DisplayModeCandidate {
                width: 1920,
                height: 1080,
                refresh_hz: 30,
                bpp: 32,
            },
            DisplayModeCandidate {
                width: 1920,
                height: 1080,
                refresh_hz: 59,
                bpp: 32,
            },
        ];
        assert_eq!(select_best_display_mode(&low_hz_only, 1920, 1080, 32), None);
    }

    #[test]
    fn resolution_guard_restore_is_idempotent() {
        let mut guard = DisplayResolutionGuard::new_noop_for_test(2560, 1440);
        assert_eq!(guard.applied_dimensions(), (2560, 1440));
        assert!(!guard.did_change());
        guard.restore();
        guard.restore();
        drop(guard);
    }

    #[test]
    fn detects_virtual_display_driver_markers_and_matches_120hz_smartphone_20_9() {
        assert!(is_virtual_display_driver_name("IddSampleDriver Device", ""));
        assert!(is_virtual_display_driver_name("MttVDD Virtual Monitor", ""));
        assert!(is_virtual_display_driver_name("Virtual Display Driver", ""));
        assert!(is_virtual_display_driver_name("Parsec Virtual Display Adapter", ""));
        assert!(is_virtual_display_driver_name("", "ROOT\\DISPLAY\\Indirect Display"));
        assert!(!is_virtual_display_driver_name("NVIDIA GeForce RTX 3090", "PCI\\VEN_10DE"));

        let vdd_modes = vec![
            DisplayModeCandidate {
                width: 1920,
                height: 1080,
                refresh_hz: 60,
                bpp: 32,
            },
            DisplayModeCandidate {
                width: 1920,
                height: 1080,
                refresh_hz: 120,
                bpp: 32,
            },
            DisplayModeCandidate {
                width: 1920,
                height: 1080,
                refresh_hz: 144,
                bpp: 32,
            },
            DisplayModeCandidate {
                width: 2400,
                height: 1080,
                refresh_hz: 60,
                bpp: 32,
            },
            DisplayModeCandidate {
                width: 2400,
                height: 1080,
                refresh_hz: 120,
                bpp: 32,
            },
            DisplayModeCandidate {
                width: 2560,
                height: 1152,
                refresh_hz: 120,
                bpp: 32,
            },
        ];

        // Exact 20:9 smartphone @ 120Hz.
        let phone = select_best_display_mode_with_fps(&vdd_modes, 2400, 1080, 32, 120)
            .expect("20:9 120Hz mode");
        assert_eq!((phone.width, phone.height, phone.refresh_hz), (2400, 1080, 120));

        // Exact 120Hz preferred over 144Hz when target_fps == 120 (zero judder pacing).
        let exact_120 = select_best_display_mode_with_fps(&vdd_modes, 1920, 1080, 32, 120)
            .expect("1080p 120Hz");
        assert_eq!(exact_120.refresh_hz, 120);

        // Close 20:9 request (2340x1053) picks 20:9 mode (2400x1080) over 16:9 1920x1080.
        let near_phone = select_best_display_mode_with_fps(&vdd_modes, 2340, 1053, 32, 120)
            .expect("near 20:9 mode");
        assert_eq!((near_phone.width, near_phone.height), (2400, 1080));
    }

    #[cfg(windows)]
    #[test]
    fn enumerate_displays_returns_valid_protocol_entries() {
        let displays = enumerate_displays();
        assert!(displays.len() <= velox_core::protocol::MAX_DISPLAYS);
        for (idx, disp) in displays.iter().enumerate() {
            assert_eq!(usize::from(disp.index), idx);
            disp.validate().expect("enumerated DisplayInfo must pass protocol validate()");
        }
        let detailed = enumerate_displays_detailed();
        assert_eq!(detailed.len(), displays.len());
        let _has_vdd = has_virtual_display_driver();
    }
}
