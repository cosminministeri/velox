/// Client display, GPU, and hardware video decoder capabilities discovered at startup.
///
/// On Windows, `primary_width` and `primary_height` report physical pixels of the
/// primary monitor after requesting Per-Monitor V2 DPI awareness (`0` if headless
/// or no display is accessible). On non-Windows hosts, dimensions are `0` and
/// Windows-specific capabilities report unavailable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientCapabilities {
    pub primary_width: i32,
    pub primary_height: i32,
    pub dxgi_adapter_name: Option<String>,
    pub media_foundation_available: bool,
}

impl ClientCapabilities {
    /// Returns `true` when the primary display reports positive physical pixel dimensions.
    pub const fn has_valid_display(&self) -> bool {
        self.primary_width > 0 && self.primary_height > 0
    }
}

/// Requests Per-Monitor V2 DPI awareness once per process so Win32 display metrics
/// and viewer windows operate in physical pixels rather than DPI-virtualized coordinates.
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

#[cfg(any(windows, test))]
fn utf16_nul_terminated_to_string(buf: &[u16]) -> Option<String> {
    let nul_pos = buf.iter().position(|&unit| unit == 0).unwrap_or(buf.len());
    let decoded = String::from_utf16_lossy(&buf[..nul_pos]);
    let trimmed = decoded.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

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
    let load_result = unsafe {
        LoadLibraryExW(
            PCWSTR::from_raw(wide_name.as_ptr()),
            HANDLE::default(),
            LOAD_LIBRARY_SEARCH_SYSTEM32 | LOAD_LIBRARY_AS_DATAFILE,
        )
    };

    match load_result {
        Ok(handle) if !handle.is_invalid() => {
            // SAFETY: `handle` was just returned as a valid module handle by `LoadLibraryExW`.
            if let Err(err) = unsafe { FreeLibrary(handle) } {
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

#[cfg(windows)]
fn probe_primary_dxgi_adapter() -> Option<String> {
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
    };

    // SAFETY: `CreateDXGIFactory1` creates a COM `IDXGIFactory1` object wrapped in an RAII
    // handle that calls `IUnknown::Release` on drop.
    let factory = match unsafe { CreateDXGIFactory1::<IDXGIFactory1>() } {
        Ok(factory) => factory,
        Err(err) => {
            tracing::warn!(
                error = %err,
                "CreateDXGIFactory1 failed while probing primary GPU adapter"
            );
            return None;
        }
    };

    // Iterate adapters preferring the first real hardware GPU over software renderers
    // (e.g. Microsoft Basic Render Driver on RDP/VM setups).
    let mut fallback_software: Option<String> = None;
    for index in 0..32u32 {
        // SAFETY: `factory` is a valid `IDXGIFactory1`; `EnumAdapters1` returns an owned
        // COM `IDXGIAdapter1` wrapper or `DXGI_ERROR_NOT_FOUND` once enumeration finishes.
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else {
            break;
        };
        // SAFETY: `adapter` is a valid `IDXGIAdapter1`; `GetDesc1` writes into a stack struct.
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        let Some(name) = utf16_nul_terminated_to_string(&desc.Description) else {
            continue;
        };
        let is_software = (desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32)) != 0;
        if !is_software {
            return Some(name);
        }
        if fallback_software.is_none() {
            fallback_software = Some(name);
        }
    }

    fallback_software
}

#[cfg(windows)]
pub fn probe_capabilities() -> ClientCapabilities {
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

    let dxgi_adapter_name = probe_primary_dxgi_adapter();
    let media_foundation_available = probe_dll_available("mfplat.dll");

    ClientCapabilities {
        primary_width: raw_width.max(0),
        primary_height: raw_height.max(0),
        dxgi_adapter_name,
        media_foundation_available,
    }
}

#[cfg(not(windows))]
pub fn probe_capabilities() -> ClientCapabilities {
    ClientCapabilities {
        primary_width: 0,
        primary_height: 0,
        dxgi_adapter_name: None,
        media_foundation_available: false,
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
            if let Some(adapter) = &caps.dxgi_adapter_name {
                assert!(!adapter.is_empty());
                assert_eq!(adapter.as_str(), adapter.trim());
            }
        }

        #[cfg(not(windows))]
        {
            assert_eq!(caps.primary_width, 0);
            assert_eq!(caps.primary_height, 0);
            assert!(!caps.has_valid_display());
            assert!(caps.dxgi_adapter_name.is_none());
            assert!(!caps.media_foundation_available);
        }
    }

    #[test]
    fn has_valid_display_rejects_zero_or_negative_dimensions() {
        let valid = ClientCapabilities {
            primary_width: 2560,
            primary_height: 1440,
            dxgi_adapter_name: Some("Test GPU".to_owned()),
            media_foundation_available: true,
        };
        assert!(valid.has_valid_display());

        for (w, h) in [(0, 0), (1920, 0), (0, 1080), (-1, 1080), (1920, -1)] {
            let invalid = ClientCapabilities {
                primary_width: w,
                primary_height: h,
                dxgi_adapter_name: None,
                media_foundation_available: false,
            };
            assert!(!invalid.has_valid_display());
        }
    }

    #[test]
    fn utf16_nul_terminated_to_string_handles_nul_full_empty_and_surrogates() {
        let nul_terminated = [
            u16::from(b' '),
            u16::from(b'G'),
            u16::from(b'P'),
            u16::from(b'U'),
            u16::from(b' '),
            0,
            u16::from(b'X'),
        ];
        assert_eq!(
            utf16_nul_terminated_to_string(&nul_terminated),
            Some("GPU".to_owned())
        );

        let no_nul = [u16::from(b'R'), u16::from(b'T'), u16::from(b'X')];
        assert_eq!(
            utf16_nul_terminated_to_string(&no_nul),
            Some("RTX".to_owned())
        );

        assert_eq!(utf16_nul_terminated_to_string(&[]), None);
        assert_eq!(utf16_nul_terminated_to_string(&[0, u16::from(b'A')]), None);
        assert_eq!(
            utf16_nul_terminated_to_string(&[u16::from(b' '), u16::from(b'\t'), 0]),
            None
        );

        let unpaired_surrogate = [u16::from(b'G'), 0xD800, u16::from(b'P'), 0];
        assert_eq!(
            utf16_nul_terminated_to_string(&unpaired_surrogate),
            Some("G\u{FFFD}P".to_owned())
        );
    }

    #[cfg(windows)]
    #[test]
    fn probe_dll_available_handles_invalid_and_missing_names() {
        assert!(!probe_dll_available(""));
        assert!(!probe_dll_available("bad\0name.dll"));
        assert!(!probe_dll_available(r"..\kernel32.dll"));
        assert!(!probe_dll_available("sub/kernel32.dll"));
        assert!(!probe_dll_available("velox_definitely_missing_12345.dll"));
        assert!(probe_dll_available("kernel32.dll"));
    }
}
