/// Host display and encoder capabilities discovered at startup.
///
/// On Windows, `primary_width` and `primary_height` report physical pixels of the
/// primary monitor after requesting Per-Monitor V2 DPI awareness (`0` if headless
/// or no display is accessible). On non-Windows hosts, dimensions are `0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostCapabilities {
    pub primary_width: i32,
    pub primary_height: i32,
    pub nvenc_dll_available: bool,
}

impl HostCapabilities {
    /// Returns `true` when the primary display reports positive physical pixel dimensions.
    pub const fn has_valid_display(&self) -> bool {
        self.primary_width > 0 && self.primary_height > 0
    }
}

/// Requests Per-Monitor V2 DPI awareness once per process so Win32 display metrics
/// report physical pixels rather than DPI-virtualized coordinates.
#[cfg(windows)]
pub fn init_dpi_awareness() {
    use std::sync::Once;
    use windows::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };

    static DPI_INIT: Once = Once::new();
    DPI_INIT.call_once(|| {
        // SAFETY: `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2` is a predefined Win32
        // pseudo-handle constant accepted by `SetProcessDpiAwarenessContext`.
        // Errors (such as `ERROR_ACCESS_DENIED` when awareness is already configured
        // via manifest or parent host) are non-fatal and logged at debug level.
        if let Err(err) =
            unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
        {
            tracing::debug!(
                error = %err,
                "SetProcessDpiAwarenessContext skipped (already configured or unsupported)"
            );
        }
    });
}

#[cfg(not(windows))]
pub fn init_dpi_awareness() {}

#[cfg(windows)]
fn probe_dll_available(dll_name: &str) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{FreeLibrary, HANDLE};
    use windows::Win32::System::LibraryLoader::{
        LoadLibraryExW, LOAD_LIBRARY_AS_DATAFILE, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };

    if dll_name.is_empty() || dll_name.contains(['\0', '\\', '/', ':']) {
        return false;
    }

    let wide_name: Vec<u16> = dll_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: `wide_name` is a valid, null-terminated UTF-16 buffer that remains live for
    // the entire `LoadLibraryExW` call. `LOAD_LIBRARY_SEARCH_SYSTEM32` prevents DLL search
    // order hijacking (CWE-427) and `LOAD_LIBRARY_AS_DATAFILE` maps the image read-only
    // without executing `DllMain` or resolving imports. Any valid `HMODULE` returned is
    // immediately released with `FreeLibrary` to prevent handle leaks.
    unsafe {
        match LoadLibraryExW(
            PCWSTR::from_raw(wide_name.as_ptr()),
            HANDLE::default(),
            LOAD_LIBRARY_SEARCH_SYSTEM32 | LOAD_LIBRARY_AS_DATAFILE,
        ) {
            Ok(handle) if !handle.is_invalid() => {
                if let Err(err) = FreeLibrary(handle) {
                    tracing::warn!(
                        dll = dll_name,
                        error = %err,
                        "FreeLibrary failed after DLL probe"
                    );
                }
                true
            }
            _ => false,
        }
    }
}

#[cfg(windows)]
pub fn probe_capabilities() -> HostCapabilities {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    init_dpi_awareness();

    // SAFETY: `GetSystemMetrics` is a pure read-only Win32 query taking integer metric IDs.
    let (raw_width, raw_height) = unsafe {
        (
            GetSystemMetrics(SM_CXSCREEN),
            GetSystemMetrics(SM_CYSCREEN),
        )
    };
    if raw_width <= 0 || raw_height <= 0 {
        tracing::warn!(
            primary_width = raw_width,
            primary_height = raw_height,
            "primary display reported non-positive dimensions (headless or inaccessible session)"
        );
    }
    let nvenc_dll_available = probe_dll_available("nvEncodeAPI64.dll");

    HostCapabilities {
        primary_width: raw_width.max(0),
        primary_height: raw_height.max(0),
        nvenc_dll_available,
    }
}

#[cfg(not(windows))]
pub fn probe_capabilities() -> HostCapabilities {
    HostCapabilities {
        primary_width: 0,
        primary_height: 0,
        nvenc_dll_available: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_capabilities_executes_safely() {
        let caps = probe_capabilities();

        #[cfg(windows)]
        {
            assert!(caps.primary_width >= 0);
            assert!(caps.primary_height >= 0);
            assert_eq!(
                caps.has_valid_display(),
                caps.primary_width > 0 && caps.primary_height > 0
            );
        }

        #[cfg(not(windows))]
        {
            assert_eq!(caps.primary_width, 0);
            assert_eq!(caps.primary_height, 0);
            assert!(!caps.has_valid_display());
            assert!(!caps.nvenc_dll_available);
        }
    }

    #[test]
    fn has_valid_display_rejects_zero_or_negative_dimensions() {
        let valid = HostCapabilities {
            primary_width: 1920,
            primary_height: 1080,
            nvenc_dll_available: false,
        };
        assert!(valid.has_valid_display());

        for (w, h) in [(0, 0), (1920, 0), (0, 1080), (-1, 1080)] {
            let invalid = HostCapabilities {
                primary_width: w,
                primary_height: h,
                nvenc_dll_available: false,
            };
            assert!(!invalid.has_valid_display());
        }
    }

    #[cfg(windows)]
    #[test]
    fn probe_dll_available_handles_invalid_and_missing_names() {
        assert!(!probe_dll_available(""));
        assert!(!probe_dll_available("bad\0name.dll"));
        assert!(!probe_dll_available(r"..\kernel32.dll"));
        assert!(!probe_dll_available("sub/kernel32.dll"));
        assert!(!probe_dll_available("C:kernel32.dll"));
        assert!(!probe_dll_available("kernel32.dll:stream"));
        assert!(!probe_dll_available("velox_definitely_missing_12345.dll"));
        assert!(probe_dll_available("kernel32.dll"));
    }
}
