//! Dynamic ViGEmBus virtual Xbox 360 gamepad injection for Velox Windows Host.
//!
//! Loads `ViGEmClient.dll` dynamically at runtime via hardened `LoadLibraryExW` (searching
//! OS-trusted `System32` via `GetSystemDirectoryW` and `Program Files` via `SHGetKnownFolderPath`,
//! avoiding untrusted DLL hijacking when elevated/SYSTEM) with ZERO static dependency and ZERO
//! crash when ViGEmBus is not installed.
//!
//! Supports up to 4 simultaneous virtual Xbox 360 controllers (`controller_idx` `0..4`),
//! forwards hardware rumble notifications back to the remote client, and guarantees clean RAII
//! unplugging on disconnect or drop.

use std::sync::Arc;

use velox_core::protocol::{GamepadState, MAX_GAMEPAD_CONTROLLERS};

/// Callback invoked when a Windows game/app triggers Xbox 360 force-feedback rumble on a virtual
/// controller (`(controller_idx, large_motor, small_motor)`).
pub type GamepadRumbleCallback = Arc<dyn Fn(u8, u8, u8) + Send + Sync>;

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

const _: () = assert!(std::mem::size_of::<XusbReport>() == 12);
const _: () = assert!(std::mem::align_of::<XusbReport>() == 2);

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

/// Returns `true` iff `ViGEmClient.dll` can be loaded AND connects to the ViGEmBus kernel driver.
/// Never crashes or panics if ViGEmBus is absent.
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

/// Manages up to 4 virtual Xbox 360 controllers via dynamically loaded `ViGEmClient.dll`.
pub struct ViGEmManager {
    rumble_cb: Option<GamepadRumbleCallback>,
    #[cfg(windows)]
    inner: Option<platform::ViGEmSession>,
    #[cfg(windows)]
    unavailable_logged: bool,
}

impl ViGEmManager {
    /// Creates a lazy manager (does not allocate ViGEm targets until the first gamepad packet
    /// arrives; zero overhead when no client uses a gamepad).
    pub fn new(rumble_cb: Option<GamepadRumbleCallback>) -> Self {
        Self {
            rumble_cb,
            #[cfg(windows)]
            inner: None,
            #[cfg(windows)]
            unavailable_logged: false,
        }
    }

    /// Updates the virtual Xbox 360 controller for `state.controller_idx` (`0..4`), lazily
    /// connecting to ViGEmBus and plugging in that virtual pad on first use.
    pub fn update_state(&mut self, state: GamepadState) -> Result<(), String> {
        if state.controller_idx >= MAX_GAMEPAD_CONTROLLERS {
            return Err(format!(
                "invalid gamepad controller_idx {} (expected 0..4)",
                state.controller_idx
            ));
        }
        #[cfg(windows)]
        {
            if self.inner.is_none() {
                match platform::ViGEmSession::connect(self.rumble_cb.clone()) {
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
            if let Some(ref mut session) = self.inner {
                session.update_pad(state)
            } else {
                Err("ViGEm session unavailable".to_owned())
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (&self.rumble_cb, state);
            Err("ViGEm virtual gamepad is only supported on Windows".to_owned())
        }
    }

    /// Unplugs all active virtual Xbox 360 controllers and disconnects from ViGEmBus.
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
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};

    use velox_core::protocol::{GamepadState, MAX_GAMEPAD_CONTROLLERS};
    use windows::core::{PCSTR, PCWSTR};
    use windows::Win32::Foundation::{FreeLibrary, HANDLE, HMODULE};
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
        LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    use windows::Win32::UI::Shell::{
        FOLDERID_ProgramFiles, SHGetKnownFolderPath, KF_FLAG_DEFAULT,
    };

    use super::{GamepadRumbleCallback, XusbReport};

    const VIGEM_ERROR_NONE: u32 = 0x2000_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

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

    /// Process-lifetime ViGEmClient function table.
    ///
    /// SECURITY & MEMORY SAFETY: Loaded ONCE in `VIGEM_API: OnceLock` and NEVER unloaded via
    /// `FreeLibrary` while the process lives, eliminating code-page UAF if ViGEmBus detached
    /// notification threads wake up after a target/session disconnect.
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
                // SAFETY: `module` was freshly loaded above and no callbacks/threads were created
                // because symbol resolution failed before any ViGEm API call.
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
        // SAFETY: `GetSystemDirectoryW` queries the OS-trusted System32 path (immune to `%SystemRoot%` spoofing).
        let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
        if len > 0 && len < buf.len() {
            Some(PathBuf::from(OsString::from_wide(&buf[..len])))
        } else {
            None
        }
    }

    fn trusted_program_files_dir() -> Option<PathBuf> {
        // SAFETY: Queries Windows Known Folder API directly (immune to `%ProgramFiles%` spoofing).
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
                || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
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

    fn trusted_program_files_candidates(program_files: &Path, exe_path: Option<&Path>) -> Vec<PathBuf> {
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

        // 1. OS-trusted System32 directory via `GetSystemDirectoryW` + `LOAD_LIBRARY_SEARCH_SYSTEM32`.
        if let Some(sys32) = trusted_system32_dir() {
            let sys_dll = sys32.join("ViGEmClient.dll");
            if is_path_within_trusted_root(&sys32, &sys_dll) {
                let wide: Vec<u16> = sys_dll
                    .as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                // SAFETY: Valid NUL-terminated path under System32 restricted to System32 dependency search.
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

        // 2. OS-trusted Program Files (admin-only ACL, verified against reparse/symlink hijacking).
        let exe_path = std::env::current_exe().ok();
        if let Some(pf) = trusted_program_files_dir() {
            for path in trusted_program_files_candidates(&pf, exe_path.as_deref()) {
                let wide: Vec<u16> = path
                    .as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                // SAFETY: Verified absolute path inside Program Files; dependency resolution restricted
                // strictly to the DLL's own directory + System32 (never CWD or user PATH).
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

        // 3. Only when running UNELEVATED (portable non-admin mode): allow DLL colocated next to exe,
        // still using `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32`.
        // NEVER load from user-writable non-ProgramFiles directories when elevated or SYSTEM!
        if !is_privileged {
            if let Some(exe_dir) = exe_path.as_deref().and_then(Path::parent) {
                let portable_dll = exe_dir.join("ViGEmClient.dll");
                if is_path_within_trusted_root(exe_dir, &portable_dll) {
                    let wide: Vec<u16> = portable_dll
                        .as_os_str()
                        .encode_wide()
                        .chain(std::iter::once(0))
                        .collect();
                    // SAFETY: Unelevated portable lookup restricted to DLL load dir + System32.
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

        // 4. Final System32-only bare name fallback (never searches CWD or PATH).
        let name_w: Vec<u16> = "ViGEmClient.dll"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: Valid NUL-terminated DLL name restricted strictly to System32 search order.
        unsafe {
            LoadLibraryExW(
                PCWSTR::from_raw(name_w.as_ptr()),
                None,
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        }
        .map_err(|e| format!("ViGEmClient.dll not found in trusted locations: {e}"))
    }

    pub(super) fn probe_vigem_available() -> bool {
        let Ok(api) = get_vigem_api() else {
            return false;
        };
        // SAFETY: Allocates, tests connection to ViGEmBus kernel driver, and immediately frees.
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
            // Clone `Arc` under lock, drop lock immediately, then invoke callback outside lock.
            // If a detached ViGEm thread fires after `unplug_pad`, lookup simply returns `None`
            // without ever dereferencing freed memory.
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

    pub(super) struct ViGEmSession {
        client: PVigemClient,
        pads: [Option<VirtualX360Pad>; MAX_GAMEPAD_CONTROLLERS as usize],
        rumble_cb: Option<GamepadRumbleCallback>,
        api: &'static VigemApi,
    }

    impl ViGEmSession {
        pub(super) fn connect(rumble_cb: Option<GamepadRumbleCallback>) -> Result<Self, String> {
            let api = get_vigem_api()?;
            // SAFETY: Standard ViGEmClient alloc + connect lifecycle.
            let client = unsafe { (api.vigem_alloc)() };
            if client.is_null() {
                return Err("vigem_alloc returned null".to_owned());
            }
            let rc = unsafe { (api.vigem_connect)(client) };
            if rc != VIGEM_ERROR_NONE {
                unsafe { (api.vigem_free)(client) };
                return Err(format!("vigem_connect failed (0x{rc:08x})"));
            }
            tracing::info!("connected to ViGEmBus virtual gamepad driver");
            Ok(Self {
                client,
                pads: [None, None, None, None],
                rumble_cb,
                api,
            })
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
            // SAFETY: `self.client` and `pad.target` are live valid ViGEm handles.
            let rc = unsafe { (self.api.vigem_target_x360_update)(self.client, pad.target, report) };
            if rc != VIGEM_ERROR_NONE {
                return Err(format!(
                    "vigem_target_x360_update(slot={slot_idx}) failed (0x{rc:08x})"
                ));
            }
            Ok(())
        }

        fn plug_pad(&self, controller_idx: u8) -> Result<VirtualX360Pad, String> {
            // SAFETY: Standard ViGEm X360 target allocation and plug-in sequence.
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
                "plugged virtual Xbox 360 controller via ViGEmBus"
            );
            Ok(VirtualX360Pad {
                target,
                rumble_token,
            })
        }

        fn unplug_pad(&self, pad: VirtualX360Pad) {
            // Remove token BEFORE unregistering notification so any late callback on a detached
            // ViGEm thread immediately sees `None` without ever touching freed memory.
            if let Some(token) = pad.rumble_token {
                unregister_rumble_slot(token);
                if let Some(unreg_fn) = self.api.vigem_target_x360_unregister_notification {
                    // SAFETY: `pad.target` is still live prior to `vigem_target_remove`.
                    unsafe { unreg_fn(pad.target) };
                }
            }
            // SAFETY: Unplugs and frees the virtual target; `VigemApi` remains mapped for process lifetime.
            unsafe {
                let _ = (self.api.vigem_target_remove)(self.client, pad.target);
                (self.api.vigem_target_free)(pad.target);
            }
        }
    }

    impl Drop for ViGEmSession {
        fn drop(&mut self) {
            for idx in 0..self.pads.len() {
                if let Some(pad) = self.pads[idx].take() {
                    self.unplug_pad(pad);
                }
            }
            if !self.client.is_null() {
                // SAFETY: All targets are removed/freed; disconnect and free ViGEm client.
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
    fn manager_rejects_invalid_index_and_survives_missing_driver() {
        let _avail = is_vigem_available();
        let mut mgr = ViGEmManager::new(None);
        let invalid = GamepadState {
            controller_idx: 4,
            ..GamepadState::default()
        };
        assert!(mgr.update_state(invalid).is_err());
        // Updating a valid slot must never panic whether or not ViGEmBus is installed.
        let _ = mgr.update_state(GamepadState::default());
        mgr.release_all();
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

        // Live token delivers rumble safely.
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

        // After unregister, a late detached ViGEm callback is a completely safe no-op (zero UAF).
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

        // Panicking callback must be contained inside catch_unwind before FFI boundary.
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
