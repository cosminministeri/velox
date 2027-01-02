//! Direct Pure-Rust `ViGEmBus` Kernel IOCTL + dynamic `ViGEmClient.dll` fallback virtual Xbox 360
//! gamepad injection and verified 1-click `ViGEmBus` driver installer for Velox Windows Host.
//!
//! ## Architecture (`v0.26.0`)
//! 1. **Primary Backend — `DirectVigemKernelSession` (Zero-DLL Pure-Rust Kernel IOCTL):**
//!    Modern `ViGEmBus` installations register the kernel bus interface
//!    `GUID_DEVINTERFACE_BUSENUM_VIGEM` (`{96E42B22-F5E9-42F8-B043-ED0F932F014F}`) without placing
//!    `ViGEmClient.dll` in `System32` or `Program Files`. Velox speaks the exact MIT `BusShared.h`
//!    overlapped `DeviceIoControl` protocol directly to `ViGEmBus.sys`, with bounded waits and
//!    mandatory `CancelIoEx` + blocking `GetOverlappedResult` drain before any stack `OVERLAPPED`
//!    buffer is dropped.
//! 2. **Automatic Fallback — `DllVigemSession` (`ViGEmClient.dll`):**
//!    Loads `ViGEmClient.dll` from OS-trusted `System32` / `Program Files` via hardened
//!    `LoadLibraryExW` (anti-DLL hijacking, `OnceLock` process-lifetime mapping).
//! 3. **Immediate Plug-In (`plug_controller` / `unplug_controller`):**
//!    Plugs Virtual Xbox 360 Controller `controller_idx` (`0..4`, `serial_no = 1..=4`) and submits
//!    an initial neutral `GamepadState` immediately when a phone/client enters Gamepad mode so
//!    `joy.cpl`, XInput, Steam, and games recognize `Controller (Xbox 360 For Windows)` before any
//!    button press.
//! 4. **Verified 1-Click Installer (`install_vigem_bus_driver_verified`):**
//!    Downloads `ViGEmBus_1.22.0_x64_x86_arm64.exe` over WinHTTP TLS 1.2+, enforces exact byte size
//!    (`6_278_576` bytes), locks the file `FILE_SHARE_READ`-only against TOCTOU modification,
//!    verifies Windows Authenticode digital signature via `WinVerifyTrust`
//!    (`WINTRUST_ACTION_GENERIC_VERIFY_V2`), executes `/exenoui /qn`, cleans up temp artifacts, and
//!    verifies `is_vigem_available()`.

use std::sync::Arc;

use velox_core::protocol::{GamepadState, MAX_GAMEPAD_CONTROLLERS};

/// Callback invoked when a Windows game/app triggers Xbox 360 force-feedback rumble on a virtual
/// controller (`(controller_idx, large_motor, small_motor)`).
pub type GamepadRumbleCallback = Arc<dyn Fn(u8, u8, u8) + Send + Sync>;

/// Official `ViGEmBus` v1.22.0 multi-arch installer URL (Nefarius Software Solutions e.U.).
pub const VIGEMBUS_INSTALLER_URL: &str =
    "https://github.com/nefarius/ViGEmBus/releases/download/v1.22.0/ViGEmBus_1.22.0_x64_x86_arm64.exe";

/// Exact byte length of `ViGEmBus_1.22.0_x64_x86_arm64.exe`.
pub const VIGEMBUS_INSTALLER_EXACT_BYTES: u64 = 6_278_576;

/// Official verified SHA-256 digest of `ViGEmBus_1.22.0_x64_x86_arm64.exe` (`6_278_576` bytes).
pub const VIGEMBUS_INSTALLER_SHA256_HEX: &str =
    "89220a7865076b342892f98865f3499fb7c4cfd673159e89d352c360fd014c6a";

/// `GUID_DEVINTERFACE_BUSENUM_VIGEM` (`{96E42B22-F5E9-42F8-B043-ED0F932F014F}`).
pub const GUID_DEVINTERFACE_BUSENUM_VIGEM_U128: u128 = 0x96E42B22_F5E9_42F8_B043_ED0F932F014F;

const FILE_DEVICE_BUSENUM: u32 = 0x002A;
const METHOD_BUFFERED: u32 = 0;
const FILE_READ_ACCESS_CTL: u32 = 0x0001;
const FILE_WRITE_ACCESS_CTL: u32 = 0x0002;
const FILE_RW_ACCESS_CTL: u32 = FILE_READ_ACCESS_CTL | FILE_WRITE_ACCESS_CTL;

const IOCTL_VIGEM_BASE: u32 = 0x0801;
const IOCTL_XUSB_BASE: u32 = 0x0A00;

/// Computes a Windows `CTL_CODE(DeviceType, Function, Method, Access)` constant.
pub const fn vigem_ctl_code(device_type: u32, function: u32, method: u32, access: u32) -> u32 {
    (device_type << 16) | (access << 14) | (function << 2) | method
}

/// `IOCTL_VIGEM_PLUGIN_TARGET` (`0x002A_A004`).
pub const IOCTL_VIGEM_PLUGIN_TARGET: u32 = vigem_ctl_code(
    FILE_DEVICE_BUSENUM,
    IOCTL_VIGEM_BASE,
    METHOD_BUFFERED,
    FILE_WRITE_ACCESS_CTL,
);

/// `IOCTL_VIGEM_UNPLUG_TARGET` (`0x002A_A008`).
pub const IOCTL_VIGEM_UNPLUG_TARGET: u32 = vigem_ctl_code(
    FILE_DEVICE_BUSENUM,
    IOCTL_VIGEM_BASE + 1,
    METHOD_BUFFERED,
    FILE_WRITE_ACCESS_CTL,
);

/// `IOCTL_VIGEM_CHECK_VERSION` (`0x002A_A00C`).
pub const IOCTL_VIGEM_CHECK_VERSION: u32 = vigem_ctl_code(
    FILE_DEVICE_BUSENUM,
    IOCTL_VIGEM_BASE + 2,
    METHOD_BUFFERED,
    FILE_WRITE_ACCESS_CTL,
);

/// `IOCTL_VIGEM_WAIT_DEVICE_READY` (`0x002A_A010`).
pub const IOCTL_VIGEM_WAIT_DEVICE_READY: u32 = vigem_ctl_code(
    FILE_DEVICE_BUSENUM,
    IOCTL_VIGEM_BASE + 3,
    METHOD_BUFFERED,
    FILE_WRITE_ACCESS_CTL,
);

/// `IOCTL_XUSB_REQUEST_NOTIFICATION` (`0x002A_E804`).
pub const IOCTL_XUSB_REQUEST_NOTIFICATION: u32 = vigem_ctl_code(
    FILE_DEVICE_BUSENUM,
    IOCTL_XUSB_BASE + 1,
    METHOD_BUFFERED,
    FILE_RW_ACCESS_CTL,
);

/// `IOCTL_XUSB_SUBMIT_REPORT` (`0x002A_A808`).
pub const IOCTL_XUSB_SUBMIT_REPORT: u32 = vigem_ctl_code(
    FILE_DEVICE_BUSENUM,
    IOCTL_XUSB_BASE + 2,
    METHOD_BUFFERED,
    FILE_WRITE_ACCESS_CTL,
);

const _: () = assert!(IOCTL_VIGEM_PLUGIN_TARGET == 0x002A_A004);
const _: () = assert!(IOCTL_VIGEM_UNPLUG_TARGET == 0x002A_A008);
const _: () = assert!(IOCTL_VIGEM_CHECK_VERSION == 0x002A_A00C);
const _: () = assert!(IOCTL_VIGEM_WAIT_DEVICE_READY == 0x002A_A010);
const _: () = assert!(IOCTL_XUSB_REQUEST_NOTIFICATION == 0x002A_E804);
const _: () = assert!(IOCTL_XUSB_SUBMIT_REPORT == 0x002A_A808);

/// `VIGEM_COMMON_VERSION` (`0x0001`).
pub const VIGEM_COMMON_VERSION: u32 = 0x0001;
/// `Xbox360Wired` (`VIGEM_TARGET_TYPE::Xbox360Wired = 0` in `BusShared.h`).
pub const VIGEM_TARGET_TYPE_XBOX360_WIRED: u32 = 0;
/// Microsoft Corp. USB Vendor ID (`0x045E`).
pub const XBOX360_VENDOR_ID: u16 = 0x045E;
/// Xbox 360 Wired Controller USB Product ID (`0x028E`).
pub const XBOX360_PRODUCT_ID: u16 = 0x028E;

/// Exact ABI layout of ViGEm `XUSB_REPORT` (`ViGEm/Common.h`, 12 bytes, align 2).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct XusbReport {
    pub w_buttons: u16,
    pub b_left_trigger: u8,
    pub b_right_trigger: u8,
    pub s_thumb_lx: i16,
    pub s_thumb_ly: i16,
    pub s_thumb_rx: i16,
    pub s_thumb_ry: i16,
}

/// Exact ABI layout of `VIGEM_CHECK_VERSION` (`BusShared.h`, 8 bytes, align 4).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VigemCheckVersion {
    pub size: u32,
    pub version: u32,
}

impl Default for VigemCheckVersion {
    fn default() -> Self {
        Self {
            size: std::mem::size_of::<Self>() as u32,
            version: VIGEM_COMMON_VERSION,
        }
    }
}

/// Exact ABI layout of `VIGEM_PLUGIN_TARGET` (`BusShared.h`, 16 bytes, align 4).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VigemPluginTarget {
    pub size: u32,
    pub serial_no: u32,
    pub target_type: u32,
    pub vendor_id: u16,
    pub product_id: u16,
}

impl VigemPluginTarget {
    pub const fn xbox360(serial_no: u32) -> Self {
        Self {
            size: std::mem::size_of::<Self>() as u32,
            serial_no,
            target_type: VIGEM_TARGET_TYPE_XBOX360_WIRED,
            vendor_id: XBOX360_VENDOR_ID,
            product_id: XBOX360_PRODUCT_ID,
        }
    }
}

/// Exact ABI layout of `VIGEM_UNPLUG_TARGET` (`BusShared.h`, 8 bytes, align 4).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VigemUnplugTarget {
    pub size: u32,
    pub serial_no: u32,
}

impl VigemUnplugTarget {
    pub const fn new(serial_no: u32) -> Self {
        Self {
            size: std::mem::size_of::<Self>() as u32,
            serial_no,
        }
    }
}

/// Exact ABI layout of `VIGEM_WAIT_DEVICE_READY` (`BusShared.h`, 8 bytes, align 4).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VigemWaitDeviceReady {
    pub size: u32,
    pub serial_no: u32,
}

impl VigemWaitDeviceReady {
    pub const fn new(serial_no: u32) -> Self {
        Self {
            size: std::mem::size_of::<Self>() as u32,
            serial_no,
        }
    }
}

/// Exact ABI layout of `XUSB_REQUEST_NOTIFICATION` (`BusShared.h`, 12 bytes, align 4).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XusbRequestNotification {
    pub size: u32,
    pub serial_no: u32,
    pub large_motor: u8,
    pub small_motor: u8,
    pub led_number: u8,
    pub _pad: u8,
}

impl XusbRequestNotification {
    pub const fn new(serial_no: u32) -> Self {
        Self {
            size: std::mem::size_of::<Self>() as u32,
            serial_no,
            large_motor: 0,
            small_motor: 0,
            led_number: 0,
            _pad: 0,
        }
    }
}

/// Exact ABI layout of `XUSB_SUBMIT_REPORT` (`BusShared.h`, 20 bytes, align 4).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XusbSubmitReport {
    pub size: u32,
    pub serial_no: u32,
    pub report: XusbReport,
}

impl XusbSubmitReport {
    pub const fn new(serial_no: u32, report: XusbReport) -> Self {
        Self {
            size: std::mem::size_of::<Self>() as u32,
            serial_no,
            report,
        }
    }
}

const _: () = assert!(std::mem::size_of::<XusbReport>() == 12);
const _: () = assert!(std::mem::align_of::<XusbReport>() == 2);
const _: () = assert!(std::mem::size_of::<VigemCheckVersion>() == 8);
const _: () = assert!(std::mem::align_of::<VigemCheckVersion>() == 4);
const _: () = assert!(std::mem::size_of::<VigemPluginTarget>() == 16);
const _: () = assert!(std::mem::align_of::<VigemPluginTarget>() == 4);
const _: () = assert!(std::mem::size_of::<VigemUnplugTarget>() == 8);
const _: () = assert!(std::mem::align_of::<VigemUnplugTarget>() == 4);
const _: () = assert!(std::mem::size_of::<VigemWaitDeviceReady>() == 8);
const _: () = assert!(std::mem::align_of::<VigemWaitDeviceReady>() == 4);
const _: () = assert!(std::mem::size_of::<XusbRequestNotification>() == 12);
const _: () = assert!(std::mem::align_of::<XusbRequestNotification>() == 4);
const _: () = assert!(std::mem::size_of::<XusbSubmitReport>() == 20);
const _: () = assert!(std::mem::align_of::<XusbSubmitReport>() == 4);

impl From<GamepadState> for XusbReport {
    fn from(s: GamepadState) -> Self {
        Self {
            w_buttons: s.buttons,
            b_left_trigger: s.left_trigger,
            b_right_trigger: s.right_trigger,
            s_thumb_lx: s.thumb_lx,
            s_thumb_ly: s.thumb_ly,
            s_thumb_rx: s.thumb_rx,
            s_thumb_ry: s.thumb_ry,
        }
    }
}

/// Returns `true` iff EITHER the `ViGEmBus` kernel driver can be opened directly via IOCTL
/// (`DirectVigemKernelSession::probe_available()`) OR `ViGEmClient.dll` connects to `ViGEmBus`.
/// Never crashes or panics if `ViGEmBus` is absent.
pub fn is_vigem_available() -> bool {
    #[cfg(windows)]
    {
        platform::probe_vigem_available()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Verified 1-click `ViGEmBus` v1.22.0 kernel driver installer:
/// 1. Returns `Ok(())` immediately if [`is_vigem_available`] is already `true`.
/// 2. Downloads `ViGEmBus_1.22.0_x64_x86_arm64.exe` over WinHTTP TLS 1.2+ enforcing exact size
///    [`VIGEMBUS_INSTALLER_EXACT_BYTES`] (`6_278_576` bytes) into a secure unique anti-reparse
///    temporary directory.
/// 3. Locks the binary read-only (`FILE_SHARE_READ`) and verifies its Windows Authenticode
///    digital signature via `WinVerifyTrust` (`WINTRUST_ACTION_GENERIC_VERIFY_V2`, offline-safe
///    `WTD_REVOCATION_CHECK_NONE`, `WTD_UI_NONE` -> must return `0`).
/// 4. Runs `/exenoui /qn` silently (waiting up to `45s`), deletes temporary installer files, and
///    confirms [`is_vigem_available`].
pub fn install_vigem_bus_driver_verified() -> Result<(), String> {
    #[cfg(windows)]
    {
        platform::install_vigem_bus_driver_verified_win32()
    }
    #[cfg(not(windows))]
    {
        Err("ViGEmBus driver installer is only supported on Windows".to_owned())
    }
}

/// Manages up to 4 virtual Xbox 360 controllers via direct `ViGEmBus` kernel IOCTL (primary)
/// or dynamically loaded `ViGEmClient.dll` (automatic fallback).
pub struct ViGEmManager {
    rumble_cb: Option<GamepadRumbleCallback>,
    #[cfg(windows)]
    inner: Option<platform::ViGEmBackend>,
    #[cfg(windows)]
    unavailable_logged: bool,
}

impl ViGEmManager {
    /// Creates a lazy manager (zero kernel handles or threads until a controller is plugged in or
    /// updated).
    pub fn new(rumble_cb: Option<GamepadRumbleCallback>) -> Self {
        Self {
            rumble_cb,
            #[cfg(windows)]
            inner: None,
            #[cfg(windows)]
            unavailable_logged: false,
        }
    }

    #[cfg(windows)]
    fn ensure_connected(&mut self) -> Result<&mut platform::ViGEmBackend, String> {
        if self.inner.is_none() {
            match platform::ViGEmBackend::connect(self.rumble_cb.clone()) {
                Ok(session) => {
                    self.unavailable_logged = false;
                    self.inner = Some(session);
                }
                Err(err) => {
                    if !self.unavailable_logged {
                        tracing::info!(
                            error = %err,
                            "ViGEmBus virtual gamepad unavailable (optional driver not installed)"
                        );
                        self.unavailable_logged = true;
                    }
                    return Err(err);
                }
            }
        }
        self.inner
            .as_mut()
            .ok_or_else(|| "ViGEm session unavailable".to_owned())
    }

    /// Immediately connects to `ViGEmBus`, plugs in Virtual Xbox 360 Controller `controller_idx`
    /// (`0..4`), and submits an initial neutral [`GamepadState`] (all buttons/axes `0`) so Windows
    /// (`joy.cpl`, XInput, Steam, games) detects `Controller (Xbox 360 For Windows)` immediately
    /// upon entering Gamepad mode before any button press.
    pub fn plug_controller(&mut self, controller_idx: u8) -> Result<(), String> {
        if controller_idx >= MAX_GAMEPAD_CONTROLLERS {
            return Err(format!(
                "invalid gamepad controller_idx {controller_idx} (expected 0..4)"
            ));
        }
        let neutral = GamepadState {
            controller_idx,
            ..GamepadState::default()
        };
        self.update_state(neutral)
    }

    /// Cleanly unplugs a single virtual Xbox 360 controller (`0..4`) when exiting Gamepad mode
    /// while keeping other controllers and the Companion session alive.
    pub fn unplug_controller(&mut self, controller_idx: u8) {
        if controller_idx >= MAX_GAMEPAD_CONTROLLERS {
            return;
        }
        #[cfg(windows)]
        if let Some(ref mut backend) = self.inner {
            backend.unplug_controller(controller_idx);
        }
    }

    /// Returns `true` iff Virtual Xbox 360 Controller `controller_idx` (`0..4`) is currently
    /// plugged into `ViGEmBus`.
    pub fn is_controller_plugged(&self, controller_idx: u8) -> bool {
        if controller_idx >= MAX_GAMEPAD_CONTROLLERS {
            return false;
        }
        #[cfg(windows)]
        {
            self.inner
                .as_ref()
                .is_some_and(|b| b.is_controller_plugged(controller_idx))
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    /// Updates the virtual Xbox 360 controller for `state.controller_idx` (`0..4`), lazily
    /// connecting to `ViGEmBus` and plugging in that virtual pad on first use.
    pub fn update_state(&mut self, state: GamepadState) -> Result<(), String> {
        if state.controller_idx >= MAX_GAMEPAD_CONTROLLERS {
            return Err(format!(
                "invalid gamepad controller_idx {} (expected 0..4)",
                state.controller_idx
            ));
        }
        #[cfg(windows)]
        {
            let backend = self.ensure_connected()?;
            backend.update_pad(state)
        }
        #[cfg(not(windows))]
        {
            let _ = (&self.rumble_cb, state);
            Err("ViGEm virtual gamepad is only supported on Windows".to_owned())
        }
    }

    /// Unplugs all active virtual Xbox 360 controllers and disconnects from `ViGEmBus`.
    /// Safe to call repeatedly (e.g. whenever `connected_client_count() == 0`).
    pub fn release_all(&mut self) {
        #[cfg(windows)]
        {
            self.inner = None;
            self.unavailable_logged = false;
        }
    }
}

impl Drop for ViGEmManager {
    fn drop(&mut self) {
        self.release_all();
    }
}

#[cfg(windows)]
mod platform {
    use std::collections::HashMap;
    use std::ffi::{c_void, OsString};
    use std::io::Write as _;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::FromRawHandle;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use sha2::{Digest, Sha256};
    use velox_core::protocol::{GamepadState, MAX_GAMEPAD_CONTROLLERS};
    use velox_core::security::constant_time_eq;
    use windows::core::{w, GUID, PCSTR, PCWSTR, PWSTR};
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
        SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO,
        SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
    };
    use windows::Win32::Foundation::{
        CloseHandle, FreeLibrary, ERROR_INVALID_FUNCTION, ERROR_IO_PENDING, GENERIC_READ,
        GENERIC_WRITE, HANDLE, HMODULE, HWND, WAIT_OBJECT_0,
    };
    use windows::Win32::Networking::WinHttp::{
        WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
        WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_FLAG_SECURE,
        WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3,
        WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
        WINHTTP_OPTION_SECURE_PROTOCOLS, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION,
        WINHTTP_QUERY_STATUS_CODE,
    };
    use windows::Win32::Security::WinTrust::{
        WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
        WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE,
        WTD_REVOCATION_CHECK_NONE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE,
        WTD_STATEACTION_VERIFY, WTD_UI_NONE,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateDirectoryW, CreateFileW, GetFileAttributesW, ReadFile, SetFilePointerEx, CREATE_NEW,
        FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_BEGIN,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, INVALID_FILE_ATTRIBUTES, OPEN_EXISTING,
    };
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::System::IO::{
        CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED,
    };
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
        LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    use windows::Win32::System::Threading::{
        CreateEventW, CreateProcessW, GetExitCodeProcess, ResetEvent, SetEvent, TerminateProcess,
        WaitForMultipleObjects, WaitForSingleObject, CREATE_NO_WINDOW, INFINITE,
        PROCESS_INFORMATION, STARTUPINFOW,
    };
    use windows::Win32::UI::Shell::{
        FOLDERID_ProgramFiles, SHGetKnownFolderPath, ShellExecuteExW, KF_FLAG_DEFAULT,
        SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

    use super::{
        GamepadRumbleCallback, VigemCheckVersion, VigemPluginTarget, VigemUnplugTarget,
        VigemWaitDeviceReady, XusbReport, XusbRequestNotification, XusbSubmitReport,
        GUID_DEVINTERFACE_BUSENUM_VIGEM_U128, IOCTL_VIGEM_CHECK_VERSION,
        IOCTL_VIGEM_PLUGIN_TARGET, IOCTL_VIGEM_UNPLUG_TARGET, IOCTL_VIGEM_WAIT_DEVICE_READY,
        IOCTL_XUSB_REQUEST_NOTIFICATION, IOCTL_XUSB_SUBMIT_REPORT,
        VIGEMBUS_INSTALLER_EXACT_BYTES, VIGEMBUS_INSTALLER_SHA256_HEX, VIGEMBUS_INSTALLER_URL,
    };

    pub(super) const GUID_DEVINTERFACE_BUSENUM_VIGEM: GUID =
        GUID::from_u128(GUID_DEVINTERFACE_BUSENUM_VIGEM_U128);

    const IOCTL_CONTROL_TIMEOUT_MS: u32 = 2_000;
    const IOCTL_SUBMIT_REPORT_TIMEOUT_MS: u32 = 50;
    const INSTALLER_EXEC_TIMEOUT_MS: u32 = 45_000;
    const INSTALLER_UAC_EXEC_TIMEOUT_MS: u32 = 120_000;
    const MAX_HTTPS_REDIRECTS: usize = 5;
    const VIGEM_ERROR_NONE: u32 = 0x2000_0000;

    // -------------------------------------------------------------------------
    // RAII Kernel Handle Wrappers (100% leak-free on all exit paths)
    // -------------------------------------------------------------------------

    struct DevInfoGuard(HDEVINFO);

    impl Drop for DevInfoGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` was returned by `SetupDiGetClassDevsW`.
                unsafe {
                    let _ = SetupDiDestroyDeviceInfoList(self.0);
                }
            }
        }
    }

    pub(super) struct KernelHandle(HANDLE);

    // SAFETY: Win32 kernel file/device/event handles are process-wide kernel objects safe to share
    // across threads when each overlapped I/O operation uses its own `OVERLAPPED` + event handle.
    unsafe impl Send for KernelHandle {}
    unsafe impl Sync for KernelHandle {}

    impl KernelHandle {
        fn new(h: HANDLE) -> Result<Self, String> {
            if h.is_invalid() || h.0.is_null() {
                Err("invalid Win32 kernel handle".to_owned())
            } else {
                Ok(Self(h))
            }
        }

        fn raw(&self) -> HANDLE {
            self.0
        }
    }

    impl Drop for KernelHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() && !self.0.0.is_null() {
                // SAFETY: Owned live Win32 `HANDLE`.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    fn create_manual_reset_event() -> Result<KernelHandle, String> {
        // SAFETY: Anonymous manual-reset unsignaled event.
        let h = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
            .map_err(|e| format!("CreateEventW failed: {e}"))?;
        KernelHandle::new(h)
    }

    /// Executes an overlapped `DeviceIoControl` with bounded timeout (`timeout_ms`).
    ///
    /// ## CRITICAL MEMORY SAFETY INVARIANT
    /// Because `device` is opened with `FILE_FLAG_OVERLAPPED`, if `DeviceIoControl` returns
    /// `ERROR_IO_PENDING` and `WaitForSingleObject` times out (or errors), we MUST call
    /// `CancelIoEx` **followed unconditionally by blocking `GetOverlappedResult(..., true)`**
    /// before returning so the kernel I/O Manager NEVER writes completion status into a popped
    /// stack `OVERLAPPED` frame!
    #[allow(clippy::too_many_arguments)]
    fn device_io_control_overlapped(
        device: HANDLE,
        event: HANDLE,
        ioctl_code: u32,
        in_ptr: Option<*const c_void>,
        in_len: u32,
        out_ptr: Option<*mut c_void>,
        out_len: u32,
        timeout_ms: u32,
    ) -> Result<u32, String> {
        // SAFETY: Resets manual-reset event prior to issuing overlapped IRP.
        unsafe {
            ResetEvent(event).map_err(|e| format!("ResetEvent failed: {e}"))?;
        }
        let mut overlapped = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        let mut transferred = 0u32;

        // SAFETY: `overlapped` and caller-owned in/out buffers remain pinned on this stack frame
        // until the IRP completes or is cancelled AND drained via blocking `GetOverlappedResult`.
        let res = unsafe {
            DeviceIoControl(
                device,
                ioctl_code,
                in_ptr,
                in_len,
                out_ptr,
                out_len,
                None,
                Some(&mut overlapped),
            )
        };

        match res {
            Ok(()) => {
                // Fast synchronous completion: read exact transferred byte count.
                unsafe {
                    GetOverlappedResult(device, &overlapped, &mut transferred, false)
                        .map_err(|e| format!("IOCTL 0x{ioctl_code:08x} GetOverlappedResult: {e}"))?;
                }
                Ok(transferred)
            }
            Err(err) if err.code() == ERROR_IO_PENDING.to_hresult() => {
                let wait = unsafe { WaitForSingleObject(event, timeout_ms) };
                if wait != WAIT_OBJECT_0 {
                    // Timeout or wait failure: cancel IRP and block until kernel finishes writing
                    // `OVERLAPPED` BEFORE dropping stack buffers!
                    unsafe {
                        let _ = CancelIoEx(device, Some(&overlapped));
                        let _ = GetOverlappedResult(device, &overlapped, &mut transferred, true);
                    }
                    return Err(format!(
                        "IOCTL 0x{ioctl_code:08x} timed out after {timeout_ms}ms (wait=0x{:08x})",
                        wait.0
                    ));
                }
                unsafe {
                    GetOverlappedResult(device, &overlapped, &mut transferred, false)
                        .map_err(|e| format!("IOCTL 0x{ioctl_code:08x} failed: {e}"))?;
                }
                Ok(transferred)
            }
            Err(err) => Err(format!("IOCTL 0x{ioctl_code:08x} failed: {err}")),
        }
    }

    fn encode_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Enumerates `GUID_DEVINTERFACE_BUSENUM_VIGEM` via SetupAPI and returns its Win32 device
    /// path (`\\?\root#system#0000#{96e42b22-f5e9-42f8-b043-ed0f932f014f}`) as NUL-terminated UTF-16.
    pub(super) fn find_vigem_bus_device_path() -> Result<Vec<u16>, String> {
        // SAFETY: Queries live present `ViGEmBus` device interfaces; freed by `DevInfoGuard`.
        let dev_info = unsafe {
            SetupDiGetClassDevsW(
                Some(&GUID_DEVINTERFACE_BUSENUM_VIGEM),
                PCWSTR::null(),
                HWND::default(),
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            )
        }
        .map_err(|e| format!("SetupDiGetClassDevsW(ViGEmBus) failed: {e}"))?;
        let _guard = DevInfoGuard(dev_info);

        let mut if_data = SP_DEVICE_INTERFACE_DATA {
            cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: Valid `dev_info` and initialized `SP_DEVICE_INTERFACE_DATA`.
        unsafe {
            SetupDiEnumDeviceInterfaces(
                dev_info,
                None,
                &GUID_DEVINTERFACE_BUSENUM_VIGEM,
                0,
                &mut if_data,
            )
        }
        .map_err(|e| format!("ViGEmBus interface not present: {e}"))?;

        let mut required_bytes = 0u32;
        let _ = unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                dev_info,
                &if_data,
                None,
                0,
                Some(&mut required_bytes),
                None,
            )
        };
        let min_bytes = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
        if required_bytes < min_bytes || required_bytes > 8_192 {
            return Err(format!(
                "unexpected SetupDiGetDeviceInterfaceDetailW size {required_bytes}"
            ));
        }

        // Allocate 8-byte aligned storage for `SP_DEVICE_INTERFACE_DETAIL_DATA_W` + variable UTF-16 tail.
        let word_len = (required_bytes as usize).div_ceil(8);
        let mut backing = vec![0u64; word_len];
        let detail_ptr = backing.as_mut_ptr().cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
        // SAFETY: `backing` is >= `required_bytes` and properly aligned; `cbSize` must equal the
        // fixed struct size (`8` on 64-bit Windows, `6` on 32-bit Windows).
        unsafe {
            (*detail_ptr).cbSize = min_bytes;
            SetupDiGetDeviceInterfaceDetailW(
                dev_info,
                &if_data,
                Some(detail_ptr),
                required_bytes,
                None,
                None,
            )
            .map_err(|e| format!("SetupDiGetDeviceInterfaceDetailW(ViGEmBus) failed: {e}"))?;

            let path_start = std::ptr::addr_of!((*detail_ptr).DevicePath).cast::<u16>();
            let path_offset = (path_start as usize).saturating_sub(detail_ptr as usize);
            let max_u16 = (required_bytes as usize).saturating_sub(path_offset) / 2;
            if max_u16 == 0 {
                return Err("empty ViGEmBus device interface path".to_owned());
            }
            let raw_slice = std::slice::from_raw_parts(path_start, max_u16);
            let nul_pos = raw_slice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(raw_slice.len());
            if nul_pos == 0 {
                return Err("blank ViGEmBus device interface path".to_owned());
            }
            let mut out = Vec::with_capacity(nul_pos + 1);
            out.extend_from_slice(&raw_slice[..nul_pos]);
            out.push(0);
            Ok(out)
        }
    }

    fn open_vigem_bus_handle() -> Result<Arc<KernelHandle>, String> {
        let path_w = find_vigem_bus_device_path()?;
        // SAFETY: Opens kernel device interface symlink with `FILE_FLAG_OVERLAPPED` matching
        // official `ViGEmClient` (`vigem_connect`).
        let handle = unsafe {
            CreateFileW(
                PCWSTR::from_raw(path_w.as_ptr()),
                (GENERIC_READ | GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED,
                None,
            )
        }
        .map_err(|e| format!("CreateFileW(ViGEmBus) failed: {e}"))?;
        Ok(Arc::new(KernelHandle::new(handle)?))
    }

    // -------------------------------------------------------------------------
    // Primary Pure-Rust Direct Kernel IOCTL Session (`DirectVigemKernelSession`)
    // -------------------------------------------------------------------------

    struct DirectKernelPad {
        serial_no: u32,
        io_event: KernelHandle,
        rumble_stop_event: Option<Arc<KernelHandle>>,
        rumble_thread: Option<JoinHandle<()>>,
    }

    pub(super) struct DirectVigemKernelSession {
        bus_handle: Arc<KernelHandle>,
        ctrl_event: KernelHandle,
        pads: [Option<DirectKernelPad>; MAX_GAMEPAD_CONTROLLERS as usize],
        rumble_cb: Option<GamepadRumbleCallback>,
    }

    impl DirectVigemKernelSession {
        pub(super) fn probe_available() -> bool {
            let Ok(bus) = open_vigem_bus_handle() else {
                return false;
            };
            let Ok(ev) = create_manual_reset_event() else {
                return false;
            };
            let check = VigemCheckVersion::default();
            device_io_control_overlapped(
                bus.raw(),
                ev.raw(),
                IOCTL_VIGEM_CHECK_VERSION,
                Some((&check as *const VigemCheckVersion).cast()),
                check.size,
                None,
                0,
                IOCTL_CONTROL_TIMEOUT_MS,
            )
            .is_ok()
        }

        pub(super) fn connect(rumble_cb: Option<GamepadRumbleCallback>) -> Result<Self, String> {
            let bus_handle = open_vigem_bus_handle()?;
            let ctrl_event = create_manual_reset_event()?;
            let check = VigemCheckVersion::default();
            device_io_control_overlapped(
                bus_handle.raw(),
                ctrl_event.raw(),
                IOCTL_VIGEM_CHECK_VERSION,
                Some((&check as *const VigemCheckVersion).cast()),
                check.size,
                None,
                0,
                IOCTL_CONTROL_TIMEOUT_MS,
            )?;
            tracing::info!("connected directly to ViGEmBus kernel driver via pure-Rust IOCTL");
            Ok(Self {
                bus_handle,
                ctrl_event,
                pads: [None, None, None, None],
                rumble_cb,
            })
        }

        pub(super) fn is_controller_plugged(&self, controller_idx: u8) -> bool {
            self.pads
                .get(usize::from(controller_idx))
                .is_some_and(Option::is_some)
        }

        pub(super) fn update_pad(&mut self, state: GamepadState) -> Result<(), String> {
            let slot_idx = usize::from(state.controller_idx);
            if slot_idx >= self.pads.len() {
                return Err("controller index out of range".to_owned());
            }
            if self.pads[slot_idx].is_none() {
                let pad = self.plug_pad(state.controller_idx)?;
                self.pads[slot_idx] = Some(pad);
            }
            let Some(ref pad) = self.pads[slot_idx] else {
                return Err("virtual controller slot unavailable".to_owned());
            };
            let submit = XusbSubmitReport::new(pad.serial_no, XusbReport::from(state));
            device_io_control_overlapped(
                self.bus_handle.raw(),
                pad.io_event.raw(),
                IOCTL_XUSB_SUBMIT_REPORT,
                Some((&submit as *const XusbSubmitReport).cast()),
                submit.size,
                None,
                0,
                IOCTL_SUBMIT_REPORT_TIMEOUT_MS,
            )?;
            Ok(())
        }

        fn plug_pad(&self, controller_idx: u8) -> Result<DirectKernelPad, String> {
            let serial_no = u32::from(controller_idx) + 1; // 1..=4 in ViGEmBus
            let io_event = create_manual_reset_event()?;

            let plugin = VigemPluginTarget::xbox360(serial_no);
            device_io_control_overlapped(
                self.bus_handle.raw(),
                self.ctrl_event.raw(),
                IOCTL_VIGEM_PLUGIN_TARGET,
                Some((&plugin as *const VigemPluginTarget).cast()),
                plugin.size,
                None,
                0,
                IOCTL_CONTROL_TIMEOUT_MS,
            )?;

            // Wait until the child Xbox 360 PDO is ready in Windows PnP before submitting the
            // initial neutral report (tolerate `ERROR_INVALID_FUNCTION` on legacy ViGEmBus < 1.17).
            let ready = VigemWaitDeviceReady::new(serial_no);
            if let Err(err) = device_io_control_overlapped(
                self.bus_handle.raw(),
                self.ctrl_event.raw(),
                IOCTL_VIGEM_WAIT_DEVICE_READY,
                Some((&ready as *const VigemWaitDeviceReady).cast()),
                ready.size,
                None,
                0,
                IOCTL_CONTROL_TIMEOUT_MS,
            ) {
                let invalid_fn_hex = format!("0x{:08x}", ERROR_INVALID_FUNCTION.to_hresult().0 as u32);
                if !err.to_ascii_lowercase().contains(&invalid_fn_hex) {
                    tracing::debug!(
                        controller_idx,
                        serial_no,
                        error = %err,
                        "IOCTL_VIGEM_WAIT_DEVICE_READY returned non-fatal error"
                    );
                }
            }

            let mut rumble_stop_event: Option<Arc<KernelHandle>> = None;
            let mut rumble_thread: Option<JoinHandle<()>> = None;

            if let Some(cb) = self.rumble_cb.clone() {
                if let Ok(stop_ev) = create_manual_reset_event() {
                    let stop_ev = Arc::new(stop_ev);
                    let stop_for_thread = Arc::clone(&stop_ev);
                    let bus_for_thread = Arc::clone(&self.bus_handle);
                    if let Ok(jh) = std::thread::Builder::new()
                        .name(format!("velox-vigem-rumble-{controller_idx}"))
                        .spawn(move || {
                            run_direct_rumble_listener(
                                bus_for_thread,
                                stop_for_thread,
                                controller_idx,
                                serial_no,
                                cb,
                            );
                        })
                    {
                        rumble_stop_event = Some(stop_ev);
                        rumble_thread = Some(jh);
                    }
                }
            }

            tracing::info!(
                controller_idx,
                serial_no,
                rumble_listener = rumble_thread.is_some(),
                "plugged virtual Xbox 360 controller via direct ViGEmBus kernel IOCTL"
            );

            Ok(DirectKernelPad {
                serial_no,
                io_event,
                rumble_stop_event,
                rumble_thread,
            })
        }

        pub(super) fn unplug_controller(&mut self, controller_idx: u8) {
            let slot_idx = usize::from(controller_idx);
            if slot_idx < self.pads.len() {
                if let Some(pad) = self.pads[slot_idx].take() {
                    self.unplug_pad(pad);
                }
            }
        }

        fn unplug_pad(&self, mut pad: DirectKernelPad) {
            // 1. Signal rumble thread to cancel & drain its pending overlapped IRP immediately.
            if let Some(ref stop_ev) = pad.rumble_stop_event {
                unsafe {
                    let _ = SetEvent(stop_ev.raw());
                }
            }
            // 2. Unplug target in ViGEmBus kernel (also completes/aborts pending target IRPs).
            let unplug = VigemUnplugTarget::new(pad.serial_no);
            let _ = device_io_control_overlapped(
                self.bus_handle.raw(),
                self.ctrl_event.raw(),
                IOCTL_VIGEM_UNPLUG_TARGET,
                Some((&unplug as *const VigemUnplugTarget).cast()),
                unplug.size,
                None,
                0,
                IOCTL_CONTROL_TIMEOUT_MS,
            );
            // 3. Join rumble listener thread cleanly after IRP drain.
            if let Some(jh) = pad.rumble_thread.take() {
                let _ = jh.join();
            }
        }
    }

    impl Drop for DirectVigemKernelSession {
        fn drop(&mut self) {
            for idx in 0..self.pads.len() {
                if let Some(pad) = self.pads[idx].take() {
                    self.unplug_pad(pad);
                }
            }
        }
    }

    /// Background force-feedback rumble listener for a single direct-IOCTL virtual Xbox 360 pad.
    /// Waits on `[overlapped_event, stop_event]` with `0%` CPU when idle and guarantees
    /// `CancelIoEx` + blocking `GetOverlappedResult` drain before stack buffers drop!
    fn run_direct_rumble_listener(
        bus_handle: Arc<KernelHandle>,
        stop_event: Arc<KernelHandle>,
        controller_idx: u8,
        serial_no: u32,
        cb: GamepadRumbleCallback,
    ) {
        let Ok(io_event) = create_manual_reset_event() else {
            return;
        };

        loop {
            // Check if stop was already signaled before issuing the next notification IRP.
            if unsafe { WaitForSingleObject(stop_event.raw(), 0) } == WAIT_OBJECT_0 {
                break;
            }
            if unsafe { ResetEvent(io_event.raw()) }.is_err() {
                break;
            }

            let mut notif = XusbRequestNotification::new(serial_no);
            let mut overlapped = OVERLAPPED {
                hEvent: io_event.raw(),
                ..Default::default()
            };
            let mut transferred = 0u32;

            // SAFETY: `IOCTL_XUSB_REQUEST_NOTIFICATION` (`METHOD_BUFFERED`, RW) reads `(Size, SerialNo)`
            // from `notif` and writes `(LargeMotor, SmallMotor, LedNumber)` back into `notif` upon
            // game rumble. `notif` and `overlapped` stay alive on this stack frame until completed
            // or cancelled + drained below.
            let res = unsafe {
                DeviceIoControl(
                    bus_handle.raw(),
                    IOCTL_XUSB_REQUEST_NOTIFICATION,
                    Some((&notif as *const XusbRequestNotification).cast()),
                    notif.size,
                    Some((&mut notif as *mut XusbRequestNotification).cast()),
                    notif.size,
                    None,
                    Some(&mut overlapped),
                )
            };

            match res {
                Ok(()) => {
                    if unsafe {
                        GetOverlappedResult(bus_handle.raw(), &overlapped, &mut transferred, false)
                    }
                    .is_err()
                    {
                        break;
                    }
                }
                Err(err) if err.code() == ERROR_IO_PENDING.to_hresult() => {
                    let handles = [io_event.raw(), stop_event.raw()];
                    let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
                    if wait == WAIT_OBJECT_0 {
                        if unsafe {
                            GetOverlappedResult(
                                bus_handle.raw(),
                                &overlapped,
                                &mut transferred,
                                false,
                            )
                        }
                        .is_err()
                        {
                            break;
                        }
                    } else {
                        // `stop_event` signaled (or wait error): cancel pending IRP and block until
                        // kernel completes cancellation BEFORE `notif` & `overlapped` leave scope!
                        unsafe {
                            let _ = CancelIoEx(bus_handle.raw(), Some(&overlapped));
                            let _ = GetOverlappedResult(
                                bus_handle.raw(),
                                &overlapped,
                                &mut transferred,
                                true,
                            );
                        }
                        break;
                    }
                }
                Err(_) => break,
            }

            let large = notif.large_motor;
            let small = notif.small_motor;
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                cb(controller_idx, large, small);
            }));
        }
    }

    // -------------------------------------------------------------------------
    // Unified Backend Enum (Direct Kernel IOCTL Primary -> ViGEmClient.dll Fallback)
    // -------------------------------------------------------------------------

    pub(super) enum ViGEmBackend {
        DirectKernel(DirectVigemKernelSession),
        DllFallback(DllVigemSession),
    }

    impl ViGEmBackend {
        pub(super) fn connect(rumble_cb: Option<GamepadRumbleCallback>) -> Result<Self, String> {
            match DirectVigemKernelSession::connect(rumble_cb.clone()) {
                Ok(direct) => Ok(Self::DirectKernel(direct)),
                Err(direct_err) => match DllVigemSession::connect(rumble_cb) {
                    Ok(dll) => Ok(Self::DllFallback(dll)),
                    Err(dll_err) => Err(format!(
                        "ViGEmBus unavailable (kernel IOCTL: {direct_err}; DLL fallback: {dll_err})"
                    )),
                },
            }
        }

        pub(super) fn update_pad(&mut self, state: GamepadState) -> Result<(), String> {
            match self {
                Self::DirectKernel(s) => s.update_pad(state),
                Self::DllFallback(s) => s.update_pad(state),
            }
        }

        pub(super) fn unplug_controller(&mut self, controller_idx: u8) {
            match self {
                Self::DirectKernel(s) => s.unplug_controller(controller_idx),
                Self::DllFallback(s) => s.unplug_controller(controller_idx),
            }
        }

        pub(super) fn is_controller_plugged(&self, controller_idx: u8) -> bool {
            match self {
                Self::DirectKernel(s) => s.is_controller_plugged(controller_idx),
                Self::DllFallback(s) => s.is_controller_plugged(controller_idx),
            }
        }
    }

    pub(super) fn probe_vigem_available() -> bool {
        DirectVigemKernelSession::probe_available() || probe_vigem_dll_available()
    }

    // -------------------------------------------------------------------------
    // Verified 1-Click ViGEmBus v1.22.0 Driver Installer (WinHTTP TLS 1.2+ & WinVerifyTrust)
    // -------------------------------------------------------------------------

    static INSTALLER_TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

    struct TempInstallerDirGuard {
        dir_path: PathBuf,
        exe_path: PathBuf,
    }

    impl Drop for TempInstallerDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.exe_path);
            let _ = std::fs::remove_dir(&self.dir_path);
        }
    }

    struct ParsedHttpsUrl {
        host: String,
        port: u16,
        path_and_query: String,
    }

    fn parse_strict_https_url(url: &str) -> Result<ParsedHttpsUrl, String> {
        let rest = url
            .trim()
            .strip_prefix("https://")
            .ok_or_else(|| "refusing non-HTTPS ViGEmBus download URL".to_owned())?;
        let (authority, path_part) = match rest.find('/') {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, "/"),
        };
        if authority.is_empty()
            || authority.contains('@')
            || authority
                .bytes()
                .any(|b| b <= 0x20 || b == 0x7F || matches!(b, b'\\' | b'\r' | b'\n'))
        {
            return Err("invalid HTTPS authority in download URL".to_owned());
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) if !h.is_empty() && !h.contains(':') => {
                let parsed_port = p
                    .parse::<u16>()
                    .map_err(|_| "invalid HTTPS port".to_owned())?;
                (h.to_owned(), parsed_port)
            }
            _ => (authority.to_owned(), 443),
        };
        if host.is_empty() {
            return Err("empty HTTPS host".to_owned());
        }
        Ok(ParsedHttpsUrl {
            host,
            port,
            path_and_query: path_part.to_owned(),
        })
    }

    fn download_https_exact_bytes<F>(
        initial_url: &str,
        expected_exact_bytes: u64,
        mut sink: F,
    ) -> Result<(), String>
    where
        F: FnMut(&[u8]) -> Result<(), String>,
    {
        struct WinHttpGuard(*mut c_void);
        impl Drop for WinHttpGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe {
                        let _ = WinHttpCloseHandle(self.0);
                    }
                }
            }
        }

        let ua_w = encode_wide_null("Velox-DriverInstaller/0.26.0");
        let mut raw_session = unsafe {
            WinHttpOpen(
                PCWSTR::from_raw(ua_w.as_ptr()),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        };
        if raw_session.is_null() {
            raw_session = unsafe {
                WinHttpOpen(
                    PCWSTR::from_raw(ua_w.as_ptr()),
                    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    0,
                )
            };
        }
        if raw_session.is_null() {
            return Err("WinHttpOpen failed".to_owned());
        }
        let session = WinHttpGuard(raw_session);

        let _ = unsafe { WinHttpSetTimeouts(session.0, 6_000, 10_000, 10_000, 30_000) };

        let tls12_13 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
        if unsafe {
            WinHttpSetOption(
                Some(session.0.cast_const()),
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                Some(&tls12_13.to_ne_bytes()),
            )
        }
        .is_err()
        {
            let tls12 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
            unsafe {
                WinHttpSetOption(
                    Some(session.0.cast_const()),
                    WINHTTP_OPTION_SECURE_PROTOCOLS,
                    Some(&tls12.to_ne_bytes()),
                )
                .map_err(|e| format!("failed to enforce TLS 1.2+ on WinHTTP: {e}"))?;
            }
        }

        let verb_w = encode_wide_null("GET");
        let mut current_url = initial_url.to_owned();

        for _hop in 0..=MAX_HTTPS_REDIRECTS {
            let parsed = parse_strict_https_url(&current_url)?;
            let host_w = encode_wide_null(&parsed.host);
            let raw_conn = unsafe {
                WinHttpConnect(
                    session.0,
                    PCWSTR::from_raw(host_w.as_ptr()),
                    parsed.port,
                    0,
                )
            };
            if raw_conn.is_null() {
                return Err("WinHttpConnect failed".to_owned());
            }
            let conn = WinHttpGuard(raw_conn);

            let path_w = encode_wide_null(&parsed.path_and_query);
            let raw_req = unsafe {
                WinHttpOpenRequest(
                    conn.0,
                    PCWSTR::from_raw(verb_w.as_ptr()),
                    PCWSTR::from_raw(path_w.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    std::ptr::null(),
                    WINHTTP_FLAG_SECURE,
                )
            };
            if raw_req.is_null() {
                return Err("WinHttpOpenRequest failed".to_owned());
            }
            let req = WinHttpGuard(raw_req);

            let redir_never = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
            let _ = unsafe {
                WinHttpSetOption(
                    Some(req.0.cast_const()),
                    WINHTTP_OPTION_REDIRECT_POLICY,
                    Some(&redir_never.to_ne_bytes()),
                )
            };

            let accept_w = encode_wide_null("Accept: application/octet-stream\r\n");
            let _ = unsafe {
                WinHttpAddRequestHeaders(
                    req.0,
                    &accept_w[..accept_w.len() - 1],
                    WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
                )
            };

            unsafe {
                WinHttpSendRequest(req.0, None, None, 0, 0, 0)
                    .map_err(|e| format!("WinHttpSendRequest failed: {e}"))?;
                WinHttpReceiveResponse(req.0, std::ptr::null_mut())
                    .map_err(|e| format!("WinHttpReceiveResponse failed: {e}"))?;
            }

            let mut status_code = 0u32;
            let mut status_len = std::mem::size_of::<u32>() as u32;
            unsafe {
                WinHttpQueryHeaders(
                    req.0,
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    PCWSTR::null(),
                    Some((&mut status_code as *mut u32).cast()),
                    &mut status_len,
                    std::ptr::null_mut(),
                )
                .map_err(|e| format!("WinHttpQueryHeaders(status) failed: {e}"))?;
            }

            if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
                let mut loc_bytes = 0u32;
                let _ = unsafe {
                    WinHttpQueryHeaders(
                        req.0,
                        WINHTTP_QUERY_LOCATION,
                        PCWSTR::null(),
                        None,
                        &mut loc_bytes,
                        std::ptr::null_mut(),
                    )
                };
                if loc_bytes == 0 || loc_bytes > 8_192 {
                    return Err("invalid HTTPS redirect Location header".to_owned());
                }
                let mut loc_buf = vec![0u16; (loc_bytes as usize / 2) + 2];
                unsafe {
                    WinHttpQueryHeaders(
                        req.0,
                        WINHTTP_QUERY_LOCATION,
                        PCWSTR::null(),
                        Some(loc_buf.as_mut_ptr().cast()),
                        &mut loc_bytes,
                        std::ptr::null_mut(),
                    )
                    .map_err(|e| format!("WinHttpQueryHeaders(Location) failed: {e}"))?;
                }
                let u16_len = (loc_bytes as usize / 2).min(loc_buf.len());
                let nul = loc_buf[..u16_len]
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(u16_len);
                let loc = String::from_utf16_lossy(&loc_buf[..nul]).trim().to_owned();
                if !loc.starts_with("https://") {
                    return Err("blocked non-HTTPS redirect during ViGEmBus download".to_owned());
                }
                current_url = loc;
                continue;
            }

            if status_code != 200 {
                return Err(format!(
                    "ViGEmBus download returned HTTP status {status_code}"
                ));
            }

            let mut total_read = 0u64;
            let mut chunk = vec![0u8; 64 * 1024];
            loop {
                let mut avail = 0u32;
                unsafe {
                    WinHttpQueryDataAvailable(req.0, &mut avail)
                        .map_err(|e| format!("WinHttpQueryDataAvailable failed: {e}"))?;
                }
                if avail == 0 {
                    break;
                }
                let to_read = (avail as usize).min(chunk.len());
                let mut read_now = 0u32;
                unsafe {
                    WinHttpReadData(
                        req.0,
                        chunk.as_mut_ptr().cast(),
                        to_read as u32,
                        &mut read_now,
                    )
                    .map_err(|e| format!("WinHttpReadData failed: {e}"))?;
                }
                if read_now == 0 {
                    break;
                }
                total_read = total_read.saturating_add(u64::from(read_now));
                if total_read > expected_exact_bytes {
                    return Err(format!(
                        "ViGEmBus installer exceeded expected size ({total_read} > {expected_exact_bytes} bytes)"
                    ));
                }
                sink(&chunk[..read_now as usize])?;
            }

            if total_read != expected_exact_bytes {
                return Err(format!(
                    "ViGEmBus installer size mismatch: got {total_read} bytes, expected {expected_exact_bytes}"
                ));
            }
            return Ok(());
        }

        Err("too many HTTPS redirects downloading ViGEmBus installer".to_owned())
    }

    /// Verifies the embedded Windows Authenticode digital signature of `exe_path` using
    /// `WinVerifyTrust` (`WINTRUST_ACTION_GENERIC_VERIFY_V2`, offline-safe `WTD_REVOCATION_CHECK_NONE`,
    /// `WTD_UI_NONE`). Always closes `WTD_STATEACTION_CLOSE` on exit to prevent state leaks.
    pub(super) fn verify_authenticode_signature(
        exe_path: &Path,
        locked_file_handle: HANDLE,
    ) -> Result<(), String> {
        let path_w: Vec<u16> = exe_path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let mut file_info = WINTRUST_FILE_INFO {
            cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
            pcwszFilePath: PCWSTR::from_raw(path_w.as_ptr()),
            hFile: locked_file_handle,
            pgKnownSubject: std::ptr::null_mut(),
        };

        let mut trust_data = WINTRUST_DATA {
            cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
            pPolicyCallbackData: std::ptr::null_mut(),
            pSIPClientData: std::ptr::null_mut(),
            dwUIChoice: WTD_UI_NONE,
            fdwRevocationChecks: WTD_REVOKE_NONE,
            dwUnionChoice: WTD_CHOICE_FILE,
            Anonymous: WINTRUST_DATA_0 {
                pFile: &mut file_info,
            },
            dwStateAction: WTD_STATEACTION_VERIFY,
            hWVTStateData: HANDLE::default(),
            pwszURLReference: PWSTR::null(),
            dwProvFlags: WTD_REVOCATION_CHECK_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL,
            dwUIContext: Default::default(),
            pSignatureSettings: std::ptr::null_mut(),
        };

        let mut action_guid = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        // SAFETY: `trust_data` and `file_info` are valid initialized WinTrust structures; state
        // handle is unconditionally released via `WTD_STATEACTION_CLOSE` immediately below.
        let status = unsafe {
            WinVerifyTrust(
                HWND::default(),
                &mut action_guid,
                (&mut trust_data as *mut WINTRUST_DATA).cast(),
            )
        };
        trust_data.dwStateAction = WTD_STATEACTION_CLOSE;
        unsafe {
            let _ = WinVerifyTrust(
                HWND::default(),
                &mut action_guid,
                (&mut trust_data as *mut WINTRUST_DATA).cast(),
            );
        }

        if status != 0 {
            return Err(format!(
                "Authenticode WinVerifyTrust signature check failed (0x{:08x})",
                status as u32
            ));
        }
        Ok(())
    }

    pub(super) fn encode_hex_lower_32(digest: &[u8]) -> [u8; 64] {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = [0u8; 64];
        for (i, &b) in digest.iter().take(32).enumerate() {
            out[i * 2] = HEX[(b >> 4) as usize];
            out[i * 2 + 1] = HEX[(b & 0x0F) as usize];
        }
        out
    }

    /// Reads the entire installer directly from `locked_file_handle` (`FILE_SHARE_READ`, blocking
    /// all writers/renamers/deleters) starting at offset `0`, enforces exact byte length
    /// [`VIGEMBUS_INSTALLER_EXACT_BYTES`] (`6_278_576`), computes SHA-256 on those locked bytes,
    /// and compares against [`VIGEMBUS_INSTALLER_SHA256_HEX`] in constant time before rewinding to `0`.
    pub(super) fn verify_locked_handle_size_and_sha256(
        locked_file_handle: HANDLE,
        expected_exact_bytes: u64,
        expected_sha256_hex: &str,
    ) -> Result<(), String> {
        if expected_sha256_hex.len() != 64 {
            return Err("invalid pinned SHA-256 hex length".to_owned());
        }
        // SAFETY: `locked_file_handle` is a valid synchronous `GENERIC_READ` file handle.
        unsafe {
            SetFilePointerEx(locked_file_handle, 0, None, FILE_BEGIN)
                .map_err(|e| format!("SetFilePointerEx(0) failed: {e}"))?;
        }

        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut total_read = 0u64;

        loop {
            let mut read_now = 0u32;
            // SAFETY: Synchronous `ReadFile` into `buf` from `locked_file_handle`.
            unsafe {
                ReadFile(
                    locked_file_handle,
                    Some(buf.as_mut_slice()),
                    Some(&mut read_now),
                    None,
                )
                .map_err(|e| format!("ReadFile(read-lock verify) failed: {e}"))?;
            }
            if read_now == 0 {
                break;
            }
            total_read = total_read.saturating_add(u64::from(read_now));
            if total_read > expected_exact_bytes {
                return Err(format!(
                    "locked installer size exceeded expected {expected_exact_bytes} bytes"
                ));
            }
            hasher.update(&buf[..read_now as usize]);
        }

        if total_read != expected_exact_bytes {
            return Err(format!(
                "locked installer byte length mismatch: got {total_read}, expected {expected_exact_bytes}"
            ));
        }

        let digest = hasher.finalize();
        let computed_hex = encode_hex_lower_32(digest.as_slice());
        if !constant_time_eq(&computed_hex, expected_sha256_hex.as_bytes()) {
            return Err(
                "ViGEmBus installer SHA-256 digest mismatch against pinned official release"
                    .to_owned(),
            );
        }

        // Rewind to offset 0 before `WinVerifyTrust` inspects `hFile`.
        unsafe {
            SetFilePointerEx(locked_file_handle, 0, None, FILE_BEGIN)
                .map_err(|e| format!("SetFilePointerEx(rewind) failed: {e}"))?;
        }
        Ok(())
    }

    fn create_secure_temp_installer_dir() -> Result<TempInstallerDirGuard, String> {
        let staging_base = crate::service::prepare_driver_staging_dir()?;
        velox_core::file_sync::ensure_no_reparse_in_path_chain(&staging_base)
            .map_err(|e| format!("unsafe driver-staging directory chain: {e}"))?;

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64;
        let seq = INSTALLER_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let dir_name = format!("velox-vigem-{pid}-{nanos:016x}-{seq}");
        let dir_path = staging_base.join(dir_name);
        let dir_w: Vec<u16> = dir_path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        // SAFETY: `CreateDirectoryW` fails if `dir_path` already exists, defeating pre-created
        // directory / junction race attacks in `driver-staging`.
        unsafe {
            CreateDirectoryW(PCWSTR::from_raw(dir_w.as_ptr()), None)
                .map_err(|e| format!("CreateDirectoryW(driver-staging) failed: {e}"))?;
        }
        let attrs = unsafe { GetFileAttributesW(PCWSTR::from_raw(dir_w.as_ptr())) };
        if attrs == INVALID_FILE_ATTRIBUTES || (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
            let _ = std::fs::remove_dir(&dir_path);
            return Err(
                "created driver-staging subdirectory has unexpected attributes or reparse point"
                    .to_owned(),
            );
        }

        let exe_path = dir_path.join("ViGEmBus_1.22.0_x64_x86_arm64.exe");
        Ok(TempInstallerDirGuard { dir_path, exe_path })
    }

    pub(super) fn install_vigem_bus_driver_verified_win32() -> Result<(), String> {
        if probe_vigem_available() {
            return Ok(());
        }

        let temp_guard = create_secure_temp_installer_dir()?;
        let exe_w: Vec<u16> = temp_guard
            .exe_path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        // 1. Create installer exclusively (`CREATE_NEW`, `FILE_SHARE_NONE`, anti-reparse) and stream
        //    exact `6_278_576` bytes over TLS 1.2+.
        {
            let write_handle = unsafe {
                CreateFileW(
                    PCWSTR::from_raw(exe_w.as_ptr()),
                    (GENERIC_READ | GENERIC_WRITE).0,
                    FILE_SHARE_NONE,
                    None,
                    CREATE_NEW,
                    FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                    None,
                )
            }
            .map_err(|e| format!("CreateFileW(installer) failed: {e}"))?;
            // SAFETY: `write_handle` is newly created and owned exclusively by `file`.
            let mut file = unsafe { std::fs::File::from_raw_handle(write_handle.0) };
            download_https_exact_bytes(
                VIGEMBUS_INSTALLER_URL,
                VIGEMBUS_INSTALLER_EXACT_BYTES,
                |chunk| {
                    file.write_all(chunk)
                        .map_err(|e| format!("failed writing ViGEmBus installer: {e}"))
                },
            )?;
            file.flush()
                .and_then(|()| file.sync_all())
                .map_err(|e| format!("failed flushing ViGEmBus installer: {e}"))?;
        }

        // 2. Re-open with `FILE_SHARE_READ` ONLY (blocks all concurrent writes/renames/deletes!)
        //    and keep this read-lock alive across SHA-256 verification, `WinVerifyTrust`, and the
        //    entire installer process lifetime!
        let read_lock = KernelHandle::new(
            unsafe {
                CreateFileW(
                    PCWSTR::from_raw(exe_w.as_ptr()),
                    GENERIC_READ.0,
                    FILE_SHARE_READ,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                    None,
                )
            }
            .map_err(|e| format!("CreateFileW(read-lock) failed: {e}"))?,
        )?;

        // Zero-TOCTOU handle verification: verify exact byte count and pinned SHA-256 in constant
        // time directly from `read_lock` BEFORE `WinVerifyTrust` and process launch.
        verify_locked_handle_size_and_sha256(
            read_lock.raw(),
            VIGEMBUS_INSTALLER_EXACT_BYTES,
            VIGEMBUS_INSTALLER_SHA256_HEX,
        )?;

        verify_authenticode_signature(&temp_guard.exe_path, read_lock.raw())?;

        // 3. Execute verified installer silently (`/exenoui /qn`) while holding `read_lock`:
        //    - Privileged (`SYSTEM` or elevated Admin): direct `CreateProcessW` (`45s` timeout).
        //    - Non-elevated user / Portable mode: UAC prompt via `ShellExecuteExW` (`lpVerb = "runas"`,
        //      `SEE_MASK_NOCLOSEPROCESS`, `SW_HIDE`, `120s` timeout).
        let is_privileged =
            crate::service::is_running_as_system() || crate::service::is_running_as_admin();
        let (proc_handle, _thread_handle, wait_timeout_ms) = if is_privileged {
            let cmd_str = format!("\"{}\" /exenoui /qn", temp_guard.exe_path.display());
            let mut cmd_w: Vec<u16> = cmd_str.encode_utf16().chain(std::iter::once(0)).collect();
            let si = STARTUPINFOW {
                cb: std::mem::size_of::<STARTUPINFOW>() as u32,
                ..Default::default()
            };
            let mut pi = PROCESS_INFORMATION::default();

            // SAFETY: `lpApplicationName` pins the exact verified path while `read_lock` prevents any
            // file mutation on disk across process execution.
            unsafe {
                CreateProcessW(
                    PCWSTR::from_raw(exe_w.as_ptr()),
                    PWSTR::from_raw(cmd_w.as_mut_ptr()),
                    None,
                    None,
                    false,
                    CREATE_NO_WINDOW,
                    None,
                    PCWSTR::null(),
                    &si,
                    &mut pi,
                )
                .map_err(|e| format!("failed to launch ViGEmBus installer: {e}"))?;
            }
            let ph = KernelHandle::new(pi.hProcess)?;
            let th = KernelHandle::new(pi.hThread)?;
            (ph, Some(th), INSTALLER_EXEC_TIMEOUT_MS)
        } else {
            let mut sei = SHELLEXECUTEINFOW {
                cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_NOCLOSEPROCESS,
                hwnd: HWND::default(),
                lpVerb: w!("runas"),
                lpFile: PCWSTR::from_raw(exe_w.as_ptr()),
                lpParameters: w!("/exenoui /qn"),
                lpDirectory: PCWSTR::null(),
                nShow: SW_HIDE.0,
                ..Default::default()
            };
            // SAFETY: `sei` points to valid NUL-terminated UTF-16 strings while `read_lock` holds
            // an exclusive write/rename/delete deny lock on `exe_path`.
            unsafe {
                ShellExecuteExW(&mut sei)
                    .map_err(|e| format!("UAC elevation cancelled or failed for ViGEmBus installer: {e}"))?;
            }
            let ph = KernelHandle::new(sei.hProcess).map_err(|_| {
                "ShellExecuteExW(runas) did not return a valid installer process handle".to_owned()
            })?;
            (ph, None, INSTALLER_UAC_EXEC_TIMEOUT_MS)
        };

        let wait = unsafe { WaitForSingleObject(proc_handle.raw(), wait_timeout_ms) };
        if wait != WAIT_OBJECT_0 {
            unsafe {
                let _ = TerminateProcess(proc_handle.raw(), 1);
            }
            return Err(format!(
                "ViGEmBus installer timed out after {}s",
                wait_timeout_ms / 1_000
            ));
        }

        let mut exit_code = 1u32;
        unsafe {
            GetExitCodeProcess(proc_handle.raw(), &mut exit_code)
                .map_err(|e| format!("GetExitCodeProcess failed: {e}"))?;
        }
        // Release read-lock and delete temporary installer ONLY after installer process finishes.
        drop(proc_handle);
        drop(read_lock);
        drop(temp_guard);

        // `0` = ERROR_SUCCESS, `3010` = ERROR_SUCCESS_REBOOT_REQUIRED.
        if exit_code != 0 && exit_code != 3010 {
            return Err(format!(
                "ViGEmBus installer exited with code {exit_code} (administrator rights may be required)"
            ));
        }

        // Allow up to 3s for PnP manager to publish `GUID_DEVINTERFACE_BUSENUM_VIGEM`.
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if probe_vigem_available() {
                tracing::info!(exit_code, "ViGEmBus v1.22.0 installed and verified active");
                return Ok(());
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(150));
        }

        Err("ViGEmBus installer finished, but ViGEmBus device interface is not yet active (a reboot may be required)".to_owned())
    }

    // -------------------------------------------------------------------------
    // Fallback `ViGEmClient.dll` Dynamic Loader (`DllVigemSession`)
    // -------------------------------------------------------------------------

    type PVigemClient = *mut c_void;
    type PVigemTarget = *mut c_void;
    type EvtVigemX360Notification = unsafe extern "system" fn(
        client: PVigemClient,
        target: PVigemTarget,
        large_motor: u8,
        small_motor: u8,
        led_number: u8,
        user_data: *mut c_void,
    );

    type FnVigemAlloc = unsafe extern "C" fn() -> PVigemClient;
    type FnVigemFree = unsafe extern "C" fn(vigem: PVigemClient);
    type FnVigemConnect = unsafe extern "C" fn(vigem: PVigemClient) -> u32;
    type FnVigemDisconnect = unsafe extern "C" fn(vigem: PVigemClient);
    type FnVigemTargetX360Alloc = unsafe extern "C" fn() -> PVigemTarget;
    type FnVigemTargetFree = unsafe extern "C" fn(target: PVigemTarget);
    type FnVigemTargetAdd = unsafe extern "C" fn(vigem: PVigemClient, target: PVigemTarget) -> u32;
    type FnVigemTargetRemove =
        unsafe extern "C" fn(vigem: PVigemClient, target: PVigemTarget) -> u32;
    type FnVigemTargetX360Update =
        unsafe extern "C" fn(vigem: PVigemClient, target: PVigemTarget, report: XusbReport) -> u32;
    type FnVigemTargetX360RegisterNotification = unsafe extern "C" fn(
        vigem: PVigemClient,
        target: PVigemTarget,
        notification: EvtVigemX360Notification,
        user_data: *mut c_void,
    ) -> u32;
    type FnVigemTargetX360UnregisterNotification = unsafe extern "C" fn(target: PVigemTarget);

    /// Process-lifetime ViGEmClient function table (`OnceLock`, never unloaded via `FreeLibrary`
    /// after successful init so detached notification callbacks can never hit unmapped code pages).
    struct VigemApi {
        vigem_alloc: FnVigemAlloc,
        vigem_free: FnVigemFree,
        vigem_connect: FnVigemConnect,
        vigem_disconnect: FnVigemDisconnect,
        vigem_target_x360_alloc: FnVigemTargetX360Alloc,
        vigem_target_free: FnVigemTargetFree,
        vigem_target_add: FnVigemTargetAdd,
        vigem_target_remove: FnVigemTargetRemove,
        vigem_target_x360_update: FnVigemTargetX360Update,
        vigem_target_x360_register_notification: Option<FnVigemTargetX360RegisterNotification>,
        vigem_target_x360_unregister_notification: Option<FnVigemTargetX360UnregisterNotification>,
    }

    static VIGEM_API: OnceLock<Result<VigemApi, String>> = OnceLock::new();

    fn get_vigem_api() -> Result<&'static VigemApi, String> {
        VIGEM_API
            .get_or_init(VigemApi::load)
            .as_ref()
            .map_err(Clone::clone)
    }

    impl VigemApi {
        fn load() -> Result<Self, String> {
            let module = load_vigem_dll()?;
            let init = (|| -> Result<Self, String> {
                unsafe {
                    Ok(Self {
                        vigem_alloc: resolve_sym(module, c"vigem_alloc")?,
                        vigem_free: resolve_sym(module, c"vigem_free")?,
                        vigem_connect: resolve_sym(module, c"vigem_connect")?,
                        vigem_disconnect: resolve_sym(module, c"vigem_disconnect")?,
                        vigem_target_x360_alloc: resolve_sym(module, c"vigem_target_x360_alloc")?,
                        vigem_target_free: resolve_sym(module, c"vigem_target_free")?,
                        vigem_target_add: resolve_sym(module, c"vigem_target_add")?,
                        vigem_target_remove: resolve_sym(module, c"vigem_target_remove")?,
                        vigem_target_x360_update: resolve_sym(
                            module,
                            c"vigem_target_x360_update",
                        )?,
                        vigem_target_x360_register_notification: resolve_sym(
                            module,
                            c"vigem_target_x360_register_notification",
                        )
                        .ok(),
                        vigem_target_x360_unregister_notification: resolve_sym(
                            module,
                            c"vigem_target_x360_unregister_notification",
                        )
                        .ok(),
                    })
                }
            })();
            if init.is_err() {
                unsafe {
                    let _ = FreeLibrary(module);
                }
            }
            init
        }
    }

    unsafe fn resolve_sym<T: Copy>(module: HMODULE, name: &std::ffi::CStr) -> Result<T, String> {
        let Some(proc) = GetProcAddress(module, PCSTR::from_raw(name.as_ptr().cast::<u8>())) else {
            return Err(format!(
                "missing symbol {} in ViGEmClient.dll",
                name.to_string_lossy()
            ));
        };
        Ok(std::mem::transmute_copy(&proc))
    }

    fn trusted_system32_dir() -> Option<PathBuf> {
        let mut buf = [0u16; 320];
        let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
        if len > 0 && len < buf.len() {
            Some(PathBuf::from(OsString::from_wide(&buf[..len])))
        } else {
            None
        }
    }

    fn trusted_program_files_dir() -> Option<PathBuf> {
        unsafe {
            let pwstr =
                SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, HANDLE::default())
                    .ok()?;
            let text = pwstr.to_string().ok();
            CoTaskMemFree(Some(pwstr.0.cast()));
            text.filter(|s| !s.is_empty()).map(PathBuf::from)
        }
    }

    fn has_reparse_point_in_subtree(root: &Path, candidate: &Path) -> bool {
        let mut cur = Some(candidate);
        while let Some(p) = cur {
            let Ok(meta) = std::fs::symlink_metadata(p) else {
                return true;
            };
            if meta.file_type().is_symlink()
                || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
            {
                return true;
            }
            if p == root {
                break;
            }
            cur = p.parent();
        }
        false
    }

    pub(super) fn is_path_within_trusted_root(root: &Path, candidate: &Path) -> bool {
        if !candidate.is_file() || has_reparse_point_in_subtree(root, candidate) {
            return false;
        }
        let Ok(canon_root) = std::fs::canonicalize(root) else {
            return false;
        };
        let Ok(canon_cand) = std::fs::canonicalize(candidate) else {
            return false;
        };
        canon_cand.starts_with(&canon_root)
    }

    fn trusted_program_files_candidates(
        program_files: &Path,
        exe_path: Option<&Path>,
    ) -> Vec<PathBuf> {
        let mut paths = Vec::with_capacity(4);
        if let Some(exe_dir) = exe_path.and_then(Path::parent) {
            let alongside = exe_dir.join("ViGEmClient.dll");
            if is_path_within_trusted_root(program_files, &alongside) {
                paths.push(alongside);
            }
        }
        let nefarius = program_files.join("Nefarius Software Solutions");
        for cand in [
            nefarius.join("ViGEmClient").join("ViGEmClient.dll"),
            nefarius
                .join("ViGEmClient")
                .join("x64")
                .join("ViGEmClient.dll"),
            nefarius.join("ViGEm Bus Driver").join("ViGEmClient.dll"),
        ] {
            if is_path_within_trusted_root(program_files, &cand) {
                paths.push(cand);
            }
        }
        paths
    }

    fn load_vigem_dll() -> Result<HMODULE, String> {
        let is_privileged = crate::service::is_running_as_system_or_uncertain()
            || crate::input::win32::is_current_process_elevated();

        if let Some(sys32) = trusted_system32_dir() {
            let sys_dll = sys32.join("ViGEmClient.dll");
            if is_path_within_trusted_root(&sys32, &sys_dll) {
                let wide: Vec<u16> = sys_dll
                    .as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                if let Ok(module) = unsafe {
                    LoadLibraryExW(
                        PCWSTR::from_raw(wide.as_ptr()),
                        None,
                        LOAD_LIBRARY_SEARCH_SYSTEM32,
                    )
                } {
                    if !module.is_invalid() {
                        return Ok(module);
                    }
                }
            }
        }

        let exe_path = std::env::current_exe().ok();
        if let Some(pf) = trusted_program_files_dir() {
            for path in trusted_program_files_candidates(&pf, exe_path.as_deref()) {
                let wide: Vec<u16> = path
                    .as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                if let Ok(module) = unsafe {
                    LoadLibraryExW(
                        PCWSTR::from_raw(wide.as_ptr()),
                        None,
                        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
                    )
                } {
                    if !module.is_invalid() {
                        return Ok(module);
                    }
                }
            }
        }

        if !is_privileged {
            if let Some(exe_dir) = exe_path.as_deref().and_then(Path::parent) {
                let portable_dll = exe_dir.join("ViGEmClient.dll");
                if is_path_within_trusted_root(exe_dir, &portable_dll) {
                    let wide: Vec<u16> = portable_dll
                        .as_os_str()
                        .encode_wide()
                        .chain(std::iter::once(0))
                        .collect();
                    if let Ok(module) = unsafe {
                        LoadLibraryExW(
                            PCWSTR::from_raw(wide.as_ptr()),
                            None,
                            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
                        )
                    } {
                        if !module.is_invalid() {
                            return Ok(module);
                        }
                    }
                }
            }
        }

        let name_w = encode_wide_null("ViGEmClient.dll");
        unsafe {
            LoadLibraryExW(
                PCWSTR::from_raw(name_w.as_ptr()),
                None,
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        }
        .map_err(|e| format!("ViGEmClient.dll not found in trusted locations: {e}"))
    }

    fn probe_vigem_dll_available() -> bool {
        let Ok(api) = get_vigem_api() else {
            return false;
        };
        unsafe {
            let client = (api.vigem_alloc)();
            if client.is_null() {
                return false;
            }
            let err = (api.vigem_connect)(client);
            let ok = err == VIGEM_ERROR_NONE;
            if ok {
                (api.vigem_disconnect)(client);
            }
            (api.vigem_free)(client);
            ok
        }
    }

    struct RumbleSlot {
        controller_idx: u8,
        cb: GamepadRumbleCallback,
    }

    static RUMBLE_SLOTS: OnceLock<Mutex<HashMap<usize, RumbleSlot>>> = OnceLock::new();
    static NEXT_RUMBLE_TOKEN: AtomicUsize = AtomicUsize::new(1);

    fn rumble_slots() -> &'static Mutex<HashMap<usize, RumbleSlot>> {
        RUMBLE_SLOTS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    pub(super) fn register_rumble_slot(controller_idx: u8, cb: GamepadRumbleCallback) -> usize {
        loop {
            let token = NEXT_RUMBLE_TOKEN.fetch_add(1, Ordering::Relaxed);
            if token == 0 {
                continue;
            }
            if let Ok(mut map) = rumble_slots().lock() {
                if let std::collections::hash_map::Entry::Vacant(slot) = map.entry(token) {
                    slot.insert(RumbleSlot { controller_idx, cb });
                    return token;
                }
            } else {
                return 0;
            }
        }
    }

    pub(super) fn unregister_rumble_slot(token: usize) {
        if token == 0 {
            return;
        }
        if let Ok(mut map) = rumble_slots().lock() {
            map.remove(&token);
        }
    }

    pub(super) unsafe extern "system" fn vigem_x360_rumble_trampoline(
        _client: PVigemClient,
        _target: PVigemTarget,
        large_motor: u8,
        small_motor: u8,
        _led_number: u8,
        user_data: *mut c_void,
    ) {
        let token = user_data as usize;
        if token == 0 {
            return;
        }
        let _ = std::panic::catch_unwind(|| {
            let entry = rumble_slots()
                .lock()
                .ok()
                .and_then(|map| map.get(&token).map(|s| (s.controller_idx, Arc::clone(&s.cb))));
            if let Some((controller_idx, cb)) = entry {
                cb(controller_idx, large_motor, small_motor);
            }
        });
    }

    struct VirtualX360Pad {
        target: PVigemTarget,
        rumble_token: Option<usize>,
    }

    pub(super) struct DllVigemSession {
        client: PVigemClient,
        pads: [Option<VirtualX360Pad>; MAX_GAMEPAD_CONTROLLERS as usize],
        rumble_cb: Option<GamepadRumbleCallback>,
        api: &'static VigemApi,
    }

    impl DllVigemSession {
        pub(super) fn connect(rumble_cb: Option<GamepadRumbleCallback>) -> Result<Self, String> {
            let api = get_vigem_api()?;
            let client = unsafe { (api.vigem_alloc)() };
            if client.is_null() {
                return Err("vigem_alloc returned null".to_owned());
            }
            let rc = unsafe { (api.vigem_connect)(client) };
            if rc != VIGEM_ERROR_NONE {
                unsafe { (api.vigem_free)(client) };
                return Err(format!("vigem_connect failed (0x{rc:08x})"));
            }
            tracing::info!("connected to ViGEmBus virtual gamepad driver via ViGEmClient.dll");
            Ok(Self {
                client,
                pads: [None, None, None, None],
                rumble_cb,
                api,
            })
        }

        pub(super) fn is_controller_plugged(&self, controller_idx: u8) -> bool {
            self.pads
                .get(usize::from(controller_idx))
                .is_some_and(Option::is_some)
        }

        pub(super) fn update_pad(&mut self, state: GamepadState) -> Result<(), String> {
            let slot_idx = usize::from(state.controller_idx);
            if slot_idx >= self.pads.len() {
                return Err("controller index out of range".to_owned());
            }

            if self.pads[slot_idx].is_none() {
                let pad = self.plug_pad(state.controller_idx)?;
                self.pads[slot_idx] = Some(pad);
            }

            let Some(ref pad) = self.pads[slot_idx] else {
                return Err("virtual controller slot unavailable".to_owned());
            };
            let report = XusbReport::from(state);
            let rc = unsafe { (self.api.vigem_target_x360_update)(self.client, pad.target, report) };
            if rc != VIGEM_ERROR_NONE {
                return Err(format!(
                    "vigem_target_x360_update(slot={slot_idx}) failed (0x{rc:08x})"
                ));
            }
            Ok(())
        }

        pub(super) fn unplug_controller(&mut self, controller_idx: u8) {
            let slot_idx = usize::from(controller_idx);
            if slot_idx < self.pads.len() {
                if let Some(pad) = self.pads[slot_idx].take() {
                    self.unplug_pad(pad);
                }
            }
        }

        fn plug_pad(&self, controller_idx: u8) -> Result<VirtualX360Pad, String> {
            let target = unsafe { (self.api.vigem_target_x360_alloc)() };
            if target.is_null() {
                return Err("vigem_target_x360_alloc returned null".to_owned());
            }
            let rc = unsafe { (self.api.vigem_target_add)(self.client, target) };
            if rc != VIGEM_ERROR_NONE {
                unsafe { (self.api.vigem_target_free)(target) };
                return Err(format!(
                    "vigem_target_add(slot={controller_idx}) failed (0x{rc:08x})"
                ));
            }

            let mut rumble_token: Option<usize> = None;
            if let (Some(cb), Some(reg_fn), Some(_unreg_fn)) = (
                self.rumble_cb.clone(),
                self.api.vigem_target_x360_register_notification,
                self.api.vigem_target_x360_unregister_notification,
            ) {
                let token = register_rumble_slot(controller_idx, cb);
                if token != 0 {
                    let reg_rc = unsafe {
                        reg_fn(
                            self.client,
                            target,
                            vigem_x360_rumble_trampoline,
                            token as *mut c_void,
                        )
                    };
                    if reg_rc == VIGEM_ERROR_NONE {
                        rumble_token = Some(token);
                    } else {
                        unregister_rumble_slot(token);
                        tracing::debug!(
                            slot = controller_idx,
                            code = format_args!("0x{reg_rc:08x}"),
                            "vigem_target_x360_register_notification failed; continuing without rumble"
                        );
                    }
                }
            }

            tracing::info!(
                controller_idx,
                rumble_registered = rumble_token.is_some(),
                "plugged virtual Xbox 360 controller via ViGEmClient.dll"
            );
            Ok(VirtualX360Pad {
                target,
                rumble_token,
            })
        }

        fn unplug_pad(&self, pad: VirtualX360Pad) {
            if let Some(token) = pad.rumble_token {
                unregister_rumble_slot(token);
                if let Some(unreg_fn) = self.api.vigem_target_x360_unregister_notification {
                    unsafe { unreg_fn(pad.target) };
                }
            }
            unsafe {
                let _ = (self.api.vigem_target_remove)(self.client, pad.target);
                (self.api.vigem_target_free)(pad.target);
            }
        }
    }

    impl Drop for DllVigemSession {
        fn drop(&mut self) {
            for idx in 0..self.pads.len() {
                if let Some(pad) = self.pads[idx].take() {
                    self.unplug_pad(pad);
                }
            }
            if !self.client.is_null() {
                unsafe {
                    (self.api.vigem_disconnect)(self.client);
                    (self.api.vigem_free)(self.client);
                }
                self.client = std::ptr::null_mut();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vigem_kernel_ioctl_codes_and_abi_struct_layouts_match_bus_shared_h() {
        assert_eq!(IOCTL_VIGEM_PLUGIN_TARGET, 0x002A_A004);
        assert_eq!(IOCTL_VIGEM_UNPLUG_TARGET, 0x002A_A008);
        assert_eq!(IOCTL_VIGEM_CHECK_VERSION, 0x002A_A00C);
        assert_eq!(IOCTL_VIGEM_WAIT_DEVICE_READY, 0x002A_A010);
        assert_eq!(IOCTL_XUSB_REQUEST_NOTIFICATION, 0x002A_E804);
        assert_eq!(IOCTL_XUSB_SUBMIT_REPORT, 0x002A_A808);

        assert_eq!(std::mem::size_of::<XusbReport>(), 12);
        assert_eq!(std::mem::align_of::<XusbReport>(), 2);

        let check = VigemCheckVersion::default();
        assert_eq!(std::mem::size_of::<VigemCheckVersion>(), 8);
        assert_eq!(std::mem::align_of::<VigemCheckVersion>(), 4);
        assert_eq!(check.size, 8);
        assert_eq!(check.version, 0x0001);

        let plug = VigemPluginTarget::xbox360(1);
        assert_eq!(std::mem::size_of::<VigemPluginTarget>(), 16);
        assert_eq!(std::mem::align_of::<VigemPluginTarget>(), 4);
        assert_eq!(plug.size, 16);
        assert_eq!(plug.serial_no, 1);
        assert_eq!(plug.target_type, 0);
        assert_eq!(plug.vendor_id, 0x045E);
        assert_eq!(plug.product_id, 0x028E);

        let unplug = VigemUnplugTarget::new(4);
        assert_eq!(std::mem::size_of::<VigemUnplugTarget>(), 8);
        assert_eq!(std::mem::align_of::<VigemUnplugTarget>(), 4);
        assert_eq!(unplug.size, 8);
        assert_eq!(unplug.serial_no, 4);

        let ready = VigemWaitDeviceReady::new(2);
        assert_eq!(std::mem::size_of::<VigemWaitDeviceReady>(), 8);
        assert_eq!(std::mem::align_of::<VigemWaitDeviceReady>(), 4);
        assert_eq!(ready.size, 8);
        assert_eq!(ready.serial_no, 2);

        let notif = XusbRequestNotification::new(3);
        assert_eq!(std::mem::size_of::<XusbRequestNotification>(), 12);
        assert_eq!(std::mem::align_of::<XusbRequestNotification>(), 4);
        assert_eq!(notif.size, 12);
        assert_eq!(notif.serial_no, 3);

        let submit = XusbSubmitReport::new(1, XusbReport::default());
        assert_eq!(std::mem::size_of::<XusbSubmitReport>(), 20);
        assert_eq!(std::mem::align_of::<XusbSubmitReport>(), 4);
        assert_eq!(submit.size, 20);
        assert_eq!(submit.serial_no, 1);
    }

    #[test]
    fn xusb_report_matches_gamepad_state_and_abi_size() {
        let state = GamepadState {
            controller_idx: 2,
            buttons: 0x1001,
            left_trigger: 128,
            right_trigger: 255,
            thumb_lx: -12345,
            thumb_ly: 23456,
            thumb_rx: 32767,
            thumb_ry: -32768,
        };
        let report = XusbReport::from(state);
        assert_eq!(report.w_buttons, 0x1001);
        assert_eq!(report.b_left_trigger, 128);
        assert_eq!(report.b_right_trigger, 255);
        assert_eq!(report.s_thumb_lx, -12345);
        assert_eq!(report.s_thumb_ly, 23456);
        assert_eq!(report.s_thumb_rx, 32767);
        assert_eq!(report.s_thumb_ry, -32768);
    }

    #[test]
    fn manager_rejects_invalid_index_and_probes_safely_on_host() {
        let avail = is_vigem_available();
        let mut mgr = ViGEmManager::new(None);
        assert!(!mgr.is_controller_plugged(0));
        assert!(!mgr.is_controller_plugged(4));
        assert!(mgr.plug_controller(4).is_err());

        let invalid = GamepadState {
            controller_idx: 4,
            ..GamepadState::default()
        };
        assert!(mgr.update_state(invalid).is_err());

        if avail {
            // Live ViGEmBus present on this machine: verify immediate plug, state check, and clean unplug!
            if mgr.plug_controller(0).is_ok() {
                assert!(mgr.is_controller_plugged(0));
                mgr.unplug_controller(0);
                assert!(!mgr.is_controller_plugged(0));
            }
        } else {
            let _ = mgr.plug_controller(0);
            mgr.unplug_controller(0);
        }
        mgr.release_all();
    }

    #[cfg(windows)]
    #[test]
    fn direct_vigem_probe_and_authenticode_verifier_execute_safely() {
        // Non-destructive kernel interface probe must never panic.
        let _direct_ok = platform::DirectVigemKernelSession::probe_available();
        assert_eq!(
            platform::GUID_DEVINTERFACE_BUSENUM_VIGEM,
            windows::core::GUID::from_u128(0x96E42B22_F5E9_42F8_B043_ED0F932F014F)
        );

        // Verify `WinVerifyTrust` rejects an unsigned temporary file cleanly (non-zero status).
        let unsigned_path =
            std::env::temp_dir().join(format!("velox_wintrust_test_{}.bin", std::process::id()));
        std::fs::write(&unsigned_path, b"MZ-unsigned-test-payload").unwrap();
        let res =
            platform::verify_authenticode_signature(&unsigned_path, windows::Win32::Foundation::HANDLE::default());
        assert!(res.is_err(), "unsigned binary must fail WinVerifyTrust");

        // Verify Zero-TOCTOU locked-handle SHA-256 + exact byte length checker.
        assert_eq!(VIGEMBUS_INSTALLER_EXACT_BYTES, 6_278_576);
        assert_eq!(
            VIGEMBUS_INSTALLER_SHA256_HEX,
            "89220a7865076b342892f98865f3499fb7c4cfd673159e89d352c360fd014c6a"
        );
        {
            use sha2::{Digest, Sha256};
            use std::os::windows::io::AsRawHandle;
            // Verify NIST FIPS 180-4 SHA-256("abc") hex encoding matches byte-for-byte.
            let nist_abc = Sha256::digest(b"abc");
            assert_eq!(
                std::str::from_utf8(&platform::encode_hex_lower_32(nist_abc.as_slice())).unwrap(),
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            );

            let f = std::fs::File::open(&unsigned_path).unwrap();
            let raw_h = windows::Win32::Foundation::HANDLE(f.as_raw_handle());
            // Mismatched size rejected:
            assert!(platform::verify_locked_handle_size_and_sha256(
                raw_h,
                VIGEMBUS_INSTALLER_EXACT_BYTES,
                VIGEMBUS_INSTALLER_SHA256_HEX,
            )
            .is_err());
            // Exact size (`24` bytes) but mismatched SHA-256 rejected:
            assert!(platform::verify_locked_handle_size_and_sha256(
                raw_h,
                24,
                VIGEMBUS_INSTALLER_SHA256_HEX,
            )
            .is_err());
            // Exact size (`24` bytes) and matching SHA-256 of `b"MZ-unsigned-test-payload"` accepted:
            let real_digest = Sha256::digest(b"MZ-unsigned-test-payload");
            let ok_hex = platform::encode_hex_lower_32(real_digest.as_slice());
            let ok_sha = std::str::from_utf8(&ok_hex).unwrap();
            assert!(platform::verify_locked_handle_size_and_sha256(raw_h, 24, ok_sha).is_ok());
        }
        let _ = std::fs::remove_file(&unsigned_path);
    }

    #[cfg(windows)]
    #[test]
    fn rumble_trampoline_token_registry_prevents_uaf_and_contains_panics() {
        use std::ffi::c_void;
        use std::sync::Mutex;

        let events: Arc<Mutex<Vec<(u8, u8, u8)>>> = Arc::new(Mutex::new(Vec::new()));
        let events_clone = Arc::clone(&events);
        let token = platform::register_rumble_slot(
            1,
            Arc::new(move |idx, large, small| {
                events_clone.lock().unwrap().push((idx, large, small));
            }),
        );
        assert_ne!(token, 0);

        unsafe {
            platform::vigem_x360_rumble_trampoline(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                200,
                100,
                0,
                token as *mut c_void,
            );
        }
        assert_eq!(*events.lock().unwrap(), vec![(1, 200, 100)]);

        platform::unregister_rumble_slot(token);
        unsafe {
            platform::vigem_x360_rumble_trampoline(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                255,
                255,
                0,
                token as *mut c_void,
            );
        }
        assert_eq!(*events.lock().unwrap(), vec![(1, 200, 100)]);

        let panic_token = platform::register_rumble_slot(
            0,
            Arc::new(|_, _, _| panic!("simulated rumble callback panic")),
        );
        unsafe {
            platform::vigem_x360_rumble_trampoline(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                10,
                20,
                0,
                panic_token as *mut c_void,
            );
        }
        platform::unregister_rumble_slot(panic_token);
    }
}
