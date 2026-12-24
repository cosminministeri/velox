//! Windows `NT AUTHORITY\SYSTEM` Service supervisor, Secure Desktop switching (UAC / Lock Screen),
//! official `Ctrl+Alt+Del` (`SendSAS`) injection, and Companion Dashboard live-status IPC.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Windows Service Control Manager (SCM) service name.
pub const SERVICE_NAME: &str = "VeloxService";
/// Named kernel event signaled while the `NT AUTHORITY\SYSTEM` interactive host child is alive.
pub const SYSTEM_HOST_ALIVE_EVENT: &str = "Global\\VeloxSystemHostAlive";
/// Named kernel event signaled by `VeloxService` to request graceful shutdown of `--system-host`.
pub const SYSTEM_HOST_STOP_EVENT: &str = "Global\\VeloxSystemHostStop";
/// Marker file placed in `%PROGRAMDATA%\Velox` when installed in Windows Service mode.
pub const SERVICE_MODE_MARKER: &str = "service.mode";

const LIVE_STATUS_FILENAME: &str = "live_status.json";
const MAX_LIVE_STATUS_BYTES: usize = 16 * 1024;
const MAX_JSON_SKIP_DEPTH: usize = 8;

static LIVE_STATUS_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Result of attempting to attach the calling thread to the active Win32 input desktop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopSyncResult {
    /// The thread is already attached to the active input desktop.
    Unchanged,
    /// The thread was switched to a different desktop (e.g. `"Winlogon"` or `"Default"`).
    Switched(String),
    /// The desktop could not be queried or switched (includes Win32 diagnostic details).
    Failed(String),
}

/// Runtime snapshot published by `--system-host` into `live_status.json` for Companion Dashboard mode.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServiceLiveStatus {
    pub pid: u32,
    pub port: u16,
    pub pairing_code: String,
    pub cert_sha256: String,
    pub velox_id: String,
    pub lan_ip: String,
    pub tailscale_ip: Option<String>,
    pub public_endpoint: Option<String>,
    pub upnp_active: bool,
    pub signaling_status: String,
    pub running_as_system: bool,
}

/// RAII guard owning the global `Global\VeloxSystemHostAlive` kernel event handle.
///
/// Closing the last handle automatically removes the named event from the Windows object namespace.
pub struct SystemHostAliveGuard {
    #[cfg(windows)]
    _handle: win::HandleGuard,
    #[cfg(not(windows))]
    _private: (),
}

// SAFETY: Windows kernel Event handles are process-wide (not thread-affine) and may be
// safely closed from any thread when `SystemHostAliveGuard` is dropped.
unsafe impl Send for SystemHostAliveGuard {}
// SAFETY: `SystemHostAliveGuard` exposes no interior mutability; `&SystemHostAliveGuard`
// cannot mutate or close the underlying handle concurrently.
unsafe impl Sync for SystemHostAliveGuard {}

/// Returns `true` if the current process token belongs to `NT AUTHORITY\SYSTEM` (`S-1-5-18`).
pub fn is_running_as_system() -> bool {
    #[cfg(windows)]
    {
        win::is_running_as_system()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Returns the shared `%PROGRAMDATA%\Velox` configuration directory when running as `SYSTEM`
/// or when Windows Service mode is active (`service.mode` marker present).
pub fn shared_service_config_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        win::shared_service_config_dir()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Returns `true` if `Global\VeloxSystemHostAlive` currently exists in the global object namespace.
pub fn is_system_host_running() -> bool {
    #[cfg(windows)]
    {
        win::is_system_host_running()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Creates the `Global\VeloxSystemHostAlive` kernel event with an SDDL allowing `SYNCHRONIZE`
/// checks from standard Authenticated Users while restricting full control to SYSTEM and Admins.
pub fn create_system_host_alive_guard() -> Option<SystemHostAliveGuard> {
    #[cfg(windows)]
    {
        win::create_system_host_alive_guard().map(|handle| SystemHostAliveGuard { _handle: handle })
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Non-blocking poll (0ms wait) on `Global\VeloxSystemHostStop`.
///
/// Returns `true` when `VeloxService` has signaled graceful shutdown for `--system-host`.
pub fn poll_system_host_stop_event() -> bool {
    #[cfg(windows)]
    {
        win::poll_system_host_stop_event()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Ensures the calling thread is attached to whichever desktop currently receives user input
/// (such as `"Default"`, `"Winlogon"` on UAC / Lock Screen, or `"Screen-saver"`).
pub fn sync_thread_to_active_input_desktop() -> DesktopSyncResult {
    #[cfg(windows)]
    {
        win::sync_thread_to_active_input_desktop()
    }
    #[cfg(not(windows))]
    {
        DesktopSyncResult::Failed("input desktop switching is only supported on Windows".to_owned())
    }
}

/// Injects an official Windows Secure Attention Sequence (`Ctrl+Alt+Del`) via `sas.dll!SendSAS(FALSE)`.
pub fn inject_ctrl_alt_del_sas() -> Result<(), String> {
    #[cfg(windows)]
    {
        win::inject_ctrl_alt_del_sas()
    }
    #[cfg(not(windows))]
    {
        Err("SendSAS is only supported on Windows".to_owned())
    }
}

/// Locks a sensitive file's NTFS DACL (with inheritance disabled) exclusively to
/// `NT AUTHORITY\SYSTEM` and `BUILTIN\Administrators` (`D:P(A;;GA;;;SY)(A;;GA;;;BA)`).
pub fn restrict_file_to_system_and_admins(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::restrict_file_to_system_and_admins(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(())
    }
}

/// Applies a protected NTFS DACL granting Full Control to `SYSTEM` and `Administrators` and
/// read-only (`GR`) access to `Authenticated Users` (`D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;AU)`),
/// allowing non-elevated Companion Dashboard sessions to read non-secret status/cert files.
pub fn allow_authenticated_users_read(path: &Path) {
    #[cfg(windows)]
    {
        win::allow_authenticated_users_read(path);
    }
    #[cfg(not(windows))]
    {
        let _ = path;
    }
}

/// Returns `true` if `VeloxService` is registered with the local Windows Service Control Manager.
pub fn is_velox_service_installed() -> bool {
    #[cfg(windows)]
    {
        win::is_velox_service_installed()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Stops `VeloxService` via the Win32 Service Control Manager and waits up to `timeout` for
/// `SERVICE_STOPPED`.
///
/// Returns `Ok(true)` if the service existed and is now stopped, or `Ok(false)` if `VeloxService`
/// is not installed.
pub fn stop_velox_service(timeout: Duration) -> Result<bool, String> {
    #[cfg(windows)]
    {
        win::stop_velox_service(timeout)
    }
    #[cfg(not(windows))]
    {
        let _ = timeout;
        Ok(false)
    }
}

/// Starts `VeloxService` via the Win32 Service Control Manager and waits up to `timeout` for
/// `SERVICE_RUNNING`.
pub fn start_velox_service(timeout: Duration) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::start_velox_service(timeout)
    }
    #[cfg(not(windows))]
    {
        let _ = timeout;
        Err("Windows Service control is only supported on Windows".to_owned())
    }
}

/// Filters CLI arguments forwarded by `VeloxService` to its interactive `--system-host` child.
///
/// Only strictly validated host runtime flags are preserved:
/// `--port`, `--codec`, `--fps`, `--bitrate-kbps`, and `--no-audio`.
pub fn filter_safe_service_args(args: &[OsString]) -> Vec<OsString> {
    let mut filtered = Vec::new();
    let mut idx = 0usize;

    while idx < args.len() {
        let Some(token) = args[idx].to_str() else {
            idx += 1;
            continue;
        };

        if token == "--no-audio" {
            if !filtered.iter().any(|a| a == "--no-audio") {
                filtered.push(OsString::from("--no-audio"));
            }
            idx += 1;
            continue;
        }

        let (flag, inline_value) = match token.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (token, None),
        };

        let next_value = || -> Option<&str> {
            if let Some(v) = inline_value {
                Some(v)
            } else {
                args.get(idx + 1).and_then(|v| v.to_str())
            }
        };

        match flag {
            "--port" => {
                if let Some(val) = next_value().and_then(|v| v.parse::<u16>().ok()) {
                    if val > 0 {
                        upsert_flag_pair(&mut filtered, "--port", &val.to_string());
                    }
                    idx += if inline_value.is_some() { 1 } else { 2 };
                } else {
                    idx += 1;
                }
            }
            "--codec" => {
                if let Some(val) = next_value() {
                    let lower = val.to_ascii_lowercase();
                    if lower == "h264" || lower == "hevc" {
                        upsert_flag_pair(&mut filtered, "--codec", &lower);
                        idx += if inline_value.is_some() { 1 } else { 2 };
                    } else {
                        // Avoid swallowing a following `--flag` token when `--codec` had no value.
                        idx += if inline_value.is_some() || val.starts_with("--") {
                            1
                        } else {
                            2
                        };
                    }
                } else {
                    idx += 1;
                }
            }
            "--fps" => {
                if let Some(val) = next_value().and_then(|v| v.parse::<u32>().ok()) {
                    if (1..=240).contains(&val) {
                        upsert_flag_pair(&mut filtered, "--fps", &val.to_string());
                    }
                    idx += if inline_value.is_some() { 1 } else { 2 };
                } else {
                    idx += 1;
                }
            }
            "--bitrate-kbps" => {
                if let Some(val) = next_value().and_then(|v| v.parse::<u32>().ok()) {
                    if (500..=150_000).contains(&val) {
                        upsert_flag_pair(&mut filtered, "--bitrate-kbps", &val.to_string());
                    }
                    idx += if inline_value.is_some() { 1 } else { 2 };
                } else {
                    idx += 1;
                }
            }
            _ => {
                idx += 1;
            }
        }
    }

    filtered
}

fn upsert_flag_pair(out: &mut Vec<OsString>, flag: &str, value: &str) {
    if let Some(pos) = out.iter().position(|item| item == flag) {
        if pos + 1 < out.len() {
            out[pos + 1] = OsString::from(value);
            return;
        }
    }
    out.push(OsString::from(flag));
    out.push(OsString::from(value));
}

/// Atomically writes `live_status.json` inside `config_dir` using a unique temp file + rename.
pub fn write_live_status(config_dir: &Path, status: &ServiceLiveStatus) {
    if let Err(err) = std::fs::create_dir_all(config_dir) {
        tracing::warn!(
            dir = %config_dir.display(),
            error = %err,
            "failed to create directory for live_status.json"
        );
        return;
    }

    // In shared service mode, never expose the live one-time pairing PIN in the world-readable
    // `live_status.json`: store it separately in `live_pin.secret` (SYSTEM + Administrators only)
    // so non-elevated local processes cannot read the PIN to connect to the privileged service.
    #[cfg(windows)]
    let split_secret_pin = (win::is_running_as_system() || win::is_running_as_admin())
        && shared_service_config_dir().is_some_and(|shared| shared == config_dir);
    #[cfg(not(windows))]
    let split_secret_pin = false;

    let public_status = if split_secret_pin {
        let mut scrubbed = status.clone();
        scrubbed.pairing_code.clear();
        scrubbed
    } else {
        status.clone()
    };

    if split_secret_pin {
        let pin_target = config_dir.join("live_pin.secret");
        let pin_seq = LIVE_STATUS_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let pin_tmp = config_dir.join(format!(
            "live_pin.secret.tmp.{}.{pin_seq}",
            std::process::id()
        ));
        if std::fs::write(&pin_tmp, status.pairing_code.as_bytes()).is_ok() {
            let _ = restrict_file_to_system_and_admins(&pin_tmp);
            if std::fs::rename(&pin_tmp, &pin_target).is_err() {
                let _ = std::fs::remove_file(&pin_tmp);
            } else {
                let _ = restrict_file_to_system_and_admins(&pin_target);
            }
        }
    }

    let payload = serialize_live_status_json(&public_status);
    let target = config_dir.join(LIVE_STATUS_FILENAME);
    let seq = LIVE_STATUS_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = config_dir.join(format!(
        "{LIVE_STATUS_FILENAME}.tmp.{}.{seq}",
        std::process::id()
    ));

    if let Err(err) = std::fs::write(&tmp, payload.as_bytes()) {
        tracing::warn!(
            path = %tmp.display(),
            error = %err,
            "failed to write temporary live_status.json"
        );
        let _ = std::fs::remove_file(&tmp);
        return;
    }

    // Apply read-only Authenticated Users DACL on the staged file *before* atomic rename so
    // non-elevated Companion Dashboard polls never observe a transient Access Denied window.
    // Guard on SYSTEM/Admin so unprivileged dev/test callers do not strip their own write/delete rights.
    #[cfg(windows)]
    if win::is_running_as_system() || win::is_running_as_admin() {
        allow_authenticated_users_read(&tmp);
    }

    let mut renamed = false;
    for attempt in 0..3 {
        match std::fs::rename(&tmp, &target) {
            Ok(()) => {
                renamed = true;
                break;
            }
            Err(err) if attempt < 2 => {
                tracing::debug!(
                    attempt = attempt + 1,
                    error = %err,
                    "retrying atomic rename for live_status.json"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                tracing::warn!(
                    path = %target.display(),
                    error = %err,
                    "failed to atomically replace live_status.json"
                );
            }
        }
    }

    if !renamed {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Safely reads and parses `live_status.json` from `config_dir` (capped at 16 KiB, zero dependencies).
pub fn read_live_status(config_dir: &Path) -> Option<ServiceLiveStatus> {
    let path = config_dir.join(LIVE_STATUS_FILENAME);
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity(1024);
    file.take((MAX_LIVE_STATUS_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > MAX_LIVE_STATUS_BYTES {
        return None;
    }
    let text = String::from_utf8(buf).ok()?;
    let mut parsed = parse_live_status_json(&text)?;
    if parsed.pairing_code.is_empty() {
        let pin_path = config_dir.join("live_pin.secret");
        if let Ok(pin_file) = std::fs::File::open(pin_path) {
            let mut pin_buf = Vec::with_capacity(64);
            if pin_file.take(65).read_to_end(&mut pin_buf).is_ok() && pin_buf.len() <= 64 {
                if let Ok(pin_str) = String::from_utf8(pin_buf) {
                    let trimmed = pin_str.trim();
                    if !trimmed.is_empty() && !trimmed.chars().any(char::is_control) {
                        parsed.pairing_code = trimmed.to_owned();
                    }
                }
            }
        }
    }
    Some(parsed)
}

/// Entry point for `Velox.exe --service`: connects to the Windows Service Control Manager (SCM)
/// and supervises the interactive Session-1 `NT AUTHORITY\SYSTEM` `--system-host` child process.
pub fn run_windows_service_dispatcher(forwarded_args: Vec<OsString>) -> ExitCode {
    #[cfg(windows)]
    {
        win::run_windows_service_dispatcher(forwarded_args)
    }
    #[cfg(not(windows))]
    {
        let _ = forwarded_args;
        ExitCode::FAILURE
    }
}

fn serialize_live_status_json(status: &ServiceLiveStatus) -> String {
    let mut out = String::with_capacity(512);
    out.push('{');
    push_json_key(&mut out, "pid", true);
    out.push_str(&status.pid.to_string());

    push_json_key(&mut out, "port", false);
    out.push_str(&status.port.to_string());

    push_json_key(&mut out, "pairing_code", false);
    push_json_str(&mut out, &status.pairing_code);

    push_json_key(&mut out, "cert_sha256", false);
    push_json_str(&mut out, &status.cert_sha256);

    push_json_key(&mut out, "velox_id", false);
    push_json_str(&mut out, &status.velox_id);

    push_json_key(&mut out, "lan_ip", false);
    push_json_str(&mut out, &status.lan_ip);

    push_json_key(&mut out, "tailscale_ip", false);
    push_json_opt_str(&mut out, status.tailscale_ip.as_deref());

    push_json_key(&mut out, "public_endpoint", false);
    push_json_opt_str(&mut out, status.public_endpoint.as_deref());

    push_json_key(&mut out, "upnp_active", false);
    out.push_str(if status.upnp_active { "true" } else { "false" });

    push_json_key(&mut out, "signaling_status", false);
    push_json_str(&mut out, &status.signaling_status);

    push_json_key(&mut out, "running_as_system", false);
    out.push_str(if status.running_as_system {
        "true"
    } else {
        "false"
    });

    out.push('}');
    out
}

fn push_json_key(out: &mut String, key: &str, first: bool) {
    if !first {
        out.push(',');
    }
    push_json_str(out, key);
    out.push(':');
}

fn push_json_opt_str(out: &mut String, value: Option<&str>) {
    match value {
        Some(s) => push_json_str(out, s),
        None => out.push_str("null"),
    }
}

fn push_json_str(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn parse_live_status_json(input: &str) -> Option<ServiceLiveStatus> {
    let mut parser = JsonParser::new(input);
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();

    let mut status = ServiceLiveStatus::default();
    let mut has_pid = false;
    let mut has_port = false;

    if parser.peek_byte() == Some(b'}') {
        return None;
    }

    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();

        match key.as_str() {
            "pid" => {
                let n = parser.parse_u64()?;
                status.pid = u32::try_from(n).ok()?;
                has_pid = true;
            }
            "port" => {
                let n = parser.parse_u64()?;
                status.port = u16::try_from(n).ok()?;
                has_port = true;
            }
            "pairing_code" => status.pairing_code = parser.parse_string()?,
            "cert_sha256" => status.cert_sha256 = parser.parse_string()?,
            "velox_id" => status.velox_id = parser.parse_string()?,
            "lan_ip" => status.lan_ip = parser.parse_string()?,
            "tailscale_ip" => status.tailscale_ip = parser.parse_opt_string()?,
            "public_endpoint" => status.public_endpoint = parser.parse_opt_string()?,
            "upnp_active" => status.upnp_active = parser.parse_bool()?,
            "signaling_status" => status.signaling_status = parser.parse_string()?,
            "running_as_system" => status.running_as_system = parser.parse_bool()?,
            _ => parser.skip_value(0)?,
        }

        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => {
                parser.pos += 1;
            }
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }

    parser.skip_ws();
    if parser.pos != parser.bytes.len() || !has_pid || !has_port {
        return None;
    }

    Some(status)
}

struct JsonParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn peek_byte(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek_byte() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Option<()> {
        if self.peek_byte() == Some(expected) {
            self.pos += 1;
            Some(())
        } else {
            None
        }
    }

    fn parse_opt_string(&mut self) -> Option<Option<String>> {
        if self.consume_literal(b"null") {
            Some(None)
        } else {
            self.parse_string().map(Some)
        }
    }

    fn parse_bool(&mut self) -> Option<bool> {
        if self.consume_literal(b"true") {
            Some(true)
        } else if self.consume_literal(b"false") {
            Some(false)
        } else {
            None
        }
    }

    fn consume_literal(&mut self, lit: &[u8]) -> bool {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            true
        } else {
            false
        }
    }

    fn parse_u64(&mut self) -> Option<u64> {
        let start = self.pos;
        while let Some(b) = self.peek_byte() {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return None;
        }
        self.src[start..self.pos].parse::<u64>().ok()
    }

    fn parse_string(&mut self) -> Option<String> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            match b {
                b'"' => {
                    self.pos += 1;
                    return Some(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let esc = *self.bytes.get(self.pos)?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex_u16()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                if !self.consume_literal(b"\\u") {
                                    return None;
                                }
                                let low = self.parse_hex_u16()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return None;
                                }
                                let cp = 0x10000
                                    + (((u32::from(code) - 0xD800) << 10)
                                        | (u32::from(low) - 0xDC00));
                                out.push(char::from_u32(cp)?);
                            } else {
                                out.push(char::from_u32(u32::from(code))?);
                            }
                        }
                        _ => return None,
                    }
                }
                0x00..=0x1F => return None,
                _ => {
                    let ch = self.src[self.pos..].chars().next()?;
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
        None
    }

    fn parse_hex_u16(&mut self) -> Option<u16> {
        if self.pos + 4 > self.bytes.len() {
            return None;
        }
        let hex = &self.src[self.pos..self.pos + 4];
        self.pos += 4;
        u16::from_str_radix(hex, 16).ok()
    }

    fn skip_value(&mut self, depth: usize) -> Option<()> {
        if depth > MAX_JSON_SKIP_DEPTH {
            return None;
        }
        self.skip_ws();
        match self.peek_byte()? {
            b'"' => {
                let _ = self.parse_string()?;
                Some(())
            }
            b'{' => {
                self.pos += 1;
                self.skip_ws();
                if self.peek_byte() == Some(b'}') {
                    self.pos += 1;
                    return Some(());
                }
                loop {
                    self.skip_ws();
                    let _ = self.parse_string()?;
                    self.skip_ws();
                    self.expect_byte(b':')?;
                    self.skip_value(depth + 1)?;
                    self.skip_ws();
                    match self.peek_byte()? {
                        b',' => self.pos += 1,
                        b'}' => {
                            self.pos += 1;
                            return Some(());
                        }
                        _ => return None,
                    }
                }
            }
            b'[' => {
                self.pos += 1;
                self.skip_ws();
                if self.peek_byte() == Some(b']') {
                    self.pos += 1;
                    return Some(());
                }
                loop {
                    self.skip_value(depth + 1)?;
                    self.skip_ws();
                    match self.peek_byte()? {
                        b',' => self.pos += 1,
                        b']' => {
                            self.pos += 1;
                            return Some(());
                        }
                        _ => return None,
                    }
                }
            }
            b't' => self.consume_literal(b"true").then_some(()),
            b'f' => self.consume_literal(b"false").then_some(()),
            b'n' => self.consume_literal(b"null").then_some(()),
            b'-' | b'0'..=b'9' => {
                let start = self.pos;
                if self.peek_byte() == Some(b'-') {
                    self.pos += 1;
                }
                let digits_start = self.pos;
                while matches!(self.peek_byte(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
                if self.pos == digits_start {
                    return None;
                }
                if self.peek_byte() == Some(b'.') {
                    self.pos += 1;
                    let frac_start = self.pos;
                    while matches!(self.peek_byte(), Some(b'0'..=b'9')) {
                        self.pos += 1;
                    }
                    if self.pos == frac_start {
                        return None;
                    }
                }
                if matches!(self.peek_byte(), Some(b'e' | b'E')) {
                    self.pos += 1;
                    if matches!(self.peek_byte(), Some(b'+' | b'-')) {
                        self.pos += 1;
                    }
                    let exp_start = self.pos;
                    while matches!(self.peek_byte(), Some(b'0'..=b'9')) {
                        self.pos += 1;
                    }
                    if self.pos == exp_start {
                        return None;
                    }
                }
                (self.pos > start).then_some(())
            }
            _ => None,
        }
    }
}

#[cfg(windows)]
mod win {
    use super::{
        filter_safe_service_args, DesktopSyncResult, SERVICE_MODE_MARKER, SERVICE_NAME,
        SYSTEM_HOST_ALIVE_EVENT, SYSTEM_HOST_STOP_EVENT,
    };
    use std::cell::RefCell;
    use std::ffi::{c_void, OsStr, OsString};
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};
    use windows::core::{PCSTR, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{
        CloseHandle, FreeLibrary, GetLastError, LocalFree, ERROR_ACCESS_DENIED,
        ERROR_ALREADY_EXISTS, ERROR_CALL_NOT_IMPLEMENTED, ERROR_INSUFFICIENT_BUFFER,
        ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_NOT_ACTIVE,
        FALSE, HANDLE, HLOCAL, HMODULE, NO_ERROR, WAIT_OBJECT_0, WIN32_ERROR,
    };
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SetNamedSecurityInfoW,
        SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows::Win32::Security::{
        CheckTokenMembership, CreateWellKnownSid, DuplicateTokenEx, GetSecurityDescriptorDacl,
        SetTokenInformation, SecurityIdentification, TokenPrimary, TokenSessionId,
        WinBuiltinAdministratorsSid, WinLocalSystemSid, ACL, DACL_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
        SECURITY_MAX_SID_SIZE, TOKEN_ACCESS_MASK, TOKEN_ALL_ACCESS, WELL_KNOWN_SID_TYPE,
    };
    use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
    use windows::Win32::System::Services::{
        CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
        RegisterServiceCtrlHandlerExW, SetServiceStatus, StartServiceCtrlDispatcherW,
        StartServiceW, SC_HANDLE, SC_MANAGER_CONNECT, SERVICE_ACCEPT_SESSIONCHANGE,
        SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_CONTROL_INTERROGATE,
        SERVICE_CONTROL_SESSIONCHANGE, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP,
        SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START, SERVICE_START_PENDING,
        SERVICE_STATUS, SERVICE_STATUS_CURRENT_STATE, SERVICE_STATUS_HANDLE, SERVICE_STOP,
        SERVICE_STOPPED, SERVICE_STOP_PENDING, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
    };
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop,
        SetThreadDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, DESKTOP_CREATEMENU,
        DESKTOP_CREATEWINDOW, DESKTOP_ENUMERATE, DESKTOP_HOOKCONTROL, DESKTOP_JOURNALPLAYBACK,
        DESKTOP_JOURNALRECORD, DESKTOP_READOBJECTS, DESKTOP_SWITCHDESKTOP, DESKTOP_WRITEOBJECTS,
        HDESK, UOI_NAME,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, CreateProcessAsUserW, GetCurrentProcess, GetCurrentThreadId,
        GetExitCodeProcess, OpenEventW, OpenProcessToken, ResetEvent, SetEvent, TerminateProcess,
        WaitForSingleObject, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION,
        STARTUPINFOW, SYNCHRONIZATION_SYNCHRONIZE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{WTS_CONSOLE_CONNECT, WTS_CONSOLE_DISCONNECT};

    /// Full Control for SYSTEM (`SY`) and Built-in Administrators (`BA`),
    /// `SYNCHRONIZE` (`0x00100000`) read-only probe access for Authenticated Users (`AU`).
    const SYSTEM_HOST_ALIVE_SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100000;;;AU)";
    /// Full Control exclusively for SYSTEM (`SY`) and Built-in Administrators (`BA`).
    const SYSTEM_HOST_STOP_SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)";
    /// Protected DACL (`D:P`) granting Full Control ONLY to SYSTEM and Administrators (for secrets).
    const FILE_SYSTEM_AND_ADMINS_ONLY_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)";
    /// Protected DACL (`D:P`) granting Full Control to SYSTEM and Administrators, and Read-Only (`GR`)
    /// to Authenticated Users (for non-secret IPC/cert files like `live_status.json` and `host_cert.der`).
    const FILE_AUTHENTICATED_USERS_READ_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;AU)";
    const SCM_POLL_INTERVAL: Duration = Duration::from_millis(150);

    const TOKEN_MAXIMUM_ALLOWED: TOKEN_ACCESS_MASK = TOKEN_ACCESS_MASK(0x0200_0000);
    const DESKTOP_MAXIMUM_ALLOWED: DESKTOP_ACCESS_FLAGS = DESKTOP_ACCESS_FLAGS(0x0200_0000);
    const DESKTOP_SWITCH_RIGHTS: DESKTOP_ACCESS_FLAGS = DESKTOP_ACCESS_FLAGS(
        DESKTOP_READOBJECTS.0
            | DESKTOP_WRITEOBJECTS.0
            | DESKTOP_SWITCHDESKTOP.0
            | DESKTOP_CREATEMENU.0
            | DESKTOP_CREATEWINDOW.0
            | DESKTOP_ENUMERATE.0
            | DESKTOP_HOOKCONTROL.0
            | DESKTOP_JOURNALPLAYBACK.0
            | DESKTOP_JOURNALRECORD.0,
    );

    const NO_ACTIVE_CONSOLE_SESSION: u32 = 0xFFFF_FFFF;
    const SUPERVISOR_POLL_MS: u32 = 500;
    const CHILD_GRACEFUL_STOP_TIMEOUT_MS: u32 = 3_000;
    const CHILD_RESPAWN_BACKOFF: Duration = Duration::from_secs(2);
    const CHILD_HEALTHY_UPTIME_THRESHOLD: Duration = Duration::from_secs(5);

    /// RAII wrapper around a Win32 kernel `HANDLE`.
    pub(super) struct HandleGuard(HANDLE);

    impl HandleGuard {
        fn new(handle: HANDLE) -> Option<Self> {
            (!handle.is_invalid()).then_some(Self(handle))
        }

        fn raw(&self) -> HANDLE {
            self.0
        }
    }

    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `HandleGuard` exclusively owns this valid kernel handle.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    /// RAII wrapper around a `LocalAlloc`-allocated `PSECURITY_DESCRIPTOR` from SDDL conversion.
    struct SecurityDescriptorGuard(PSECURITY_DESCRIPTOR);

    impl SecurityDescriptorGuard {
        fn from_sddl(sddl: &str) -> Result<Self, String> {
            let wide = to_wide_null(sddl);
            let mut sd = PSECURITY_DESCRIPTOR::default();
            // SAFETY: `wide` is null-terminated UTF-16 and `sd` is valid out storage.
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    PCWSTR::from_raw(wide.as_ptr()),
                    SDDL_REVISION_1,
                    &mut sd,
                    None,
                )
            }
            .map_err(|e| format!("ConvertStringSecurityDescriptorToSecurityDescriptorW failed: {e}"))?;
            if sd.0.is_null() {
                return Err("SDDL conversion returned null security descriptor".to_owned());
            }
            Ok(Self(sd))
        }

        fn as_security_attributes(&self) -> SECURITY_ATTRIBUTES {
            SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: self.0.0,
                bInheritHandle: FALSE,
            }
        }

        fn raw(&self) -> PSECURITY_DESCRIPTOR {
            self.0
        }
    }

    impl Drop for SecurityDescriptorGuard {
        fn drop(&mut self) {
            if !self.0.0.is_null() {
                // SAFETY: `ConvertStringSecurityDescriptorToSecurityDescriptorW` allocates via `LocalAlloc`.
                unsafe {
                    let _ = LocalFree(HLOCAL(self.0.0));
                }
            }
        }
    }

    /// RAII wrapper around an environment block allocated by `CreateEnvironmentBlock`.
    struct EnvironmentBlockGuard(*mut c_void);

    impl EnvironmentBlockGuard {
        fn create_for_token(token: HANDLE) -> Result<Self, String> {
            let mut env: *mut c_void = std::ptr::null_mut();
            // SAFETY: `token` is a valid primary token and `env` receives the allocated block.
            unsafe { CreateEnvironmentBlock(&mut env, token, false) }
                .map_err(|e| format!("CreateEnvironmentBlock failed: {e}"))?;
            if env.is_null() {
                return Err("CreateEnvironmentBlock returned null pointer".to_owned());
            }
            Ok(Self(env))
        }

        fn as_ptr(&self) -> *const c_void {
            self.0.cast_const()
        }
    }

    impl Drop for EnvironmentBlockGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by `CreateEnvironmentBlock`.
                unsafe {
                    let _ = DestroyEnvironmentBlock(self.0);
                }
            }
        }
    }

    /// RAII wrapper around a dynamically loaded Win32 `HMODULE`.
    struct LibraryGuard(HMODULE);

    impl Drop for LibraryGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `LibraryGuard` owns the reference obtained from `LoadLibraryExW`.
                unsafe {
                    let _ = FreeLibrary(self.0);
                }
            }
        }
    }

    /// RAII wrapper around a Win32 Service Control Manager / Service `SC_HANDLE`.
    struct ScHandleGuard(SC_HANDLE);

    impl ScHandleGuard {
        fn raw(&self) -> SC_HANDLE {
            self.0
        }
    }

    impl Drop for ScHandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `ScHandleGuard` exclusively owns this valid `SC_HANDLE`.
                unsafe {
                    let _ = CloseServiceHandle(self.0);
                }
            }
        }
    }

    /// RAII wrapper around an owned `HDESK` handle obtained via `OpenInputDesktop`.
    struct DesktopGuard(HDESK);

    impl DesktopGuard {
        fn raw(&self) -> HDESK {
            self.0
        }

        fn into_raw(mut self) -> HDESK {
            let raw = self.0;
            self.0 = HDESK::default();
            raw
        }
    }

    impl Drop for DesktopGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `DesktopGuard` owns a handle opened via `OpenInputDesktop`.
                // Note: Per MSDN, `CloseDesktop` returns `ERROR_BUSY` if the desktop is still
                // assigned to any thread; ignoring that error on thread-exit TLS drop is safe
                // because Windows automatically releases thread desktop bindings on exit.
                unsafe {
                    let _ = CloseDesktop(self.0);
                }
            }
        }
    }

    thread_local! {
        /// Tracks the `HDESK` handle previously opened by `sync_thread_to_active_input_desktop`
        /// and currently assigned to this thread via `SetThreadDesktop`.
        ///
        /// Per MSDN, `CloseDesktop` cannot close a handle while the thread is still bound to it,
        /// and handles returned by `GetThreadDesktop` must NOT be closed unless owned by us.
        /// Replacing this slot *after* a successful `SetThreadDesktop(new_desk)` guarantees the
        /// previous owned handle is detached before `CloseDesktop` runs, preventing handle leaks.
        static OWNED_THREAD_DESKTOP: RefCell<Option<DesktopGuard>> = const { RefCell::new(None) };
    }

    #[derive(Clone, Copy)]
    struct SendHandle(HANDLE);
    // SAFETY: Kernel event handles are process-wide and safe to signal across threads
    // while synchronized by `SERVICE_RUNTIME`.
    unsafe impl Send for SendHandle {}

    #[derive(Clone, Copy)]
    struct SendServiceStatusHandle(SERVICE_STATUS_HANDLE);
    // SAFETY: `SERVICE_STATUS_HANDLE` is an opaque SCM token safe to pass to `SetServiceStatus`
    // from the SCM control handler thread while synchronized by `SERVICE_RUNTIME`.
    unsafe impl Send for SendServiceStatusHandle {}

    #[derive(Default)]
    struct ServiceRuntimeHandles {
        status_handle: Option<SendServiceStatusHandle>,
        wake_event: Option<SendHandle>,
    }

    static FORWARDED_ARGS: OnceLock<Mutex<Vec<OsString>>> = OnceLock::new();
    static SERVICE_RUNTIME: OnceLock<Mutex<ServiceRuntimeHandles>> = OnceLock::new();
    static SERVICE_STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
    static SESSION_CHANGED_FLAG: AtomicBool = AtomicBool::new(false);

    struct ChildHostProcess {
        process: HandleGuard,
        pid: u32,
        session_id: u32,
        spawned_at: Instant,
    }

    pub(super) fn is_running_as_system() -> bool {
        is_member_of_well_known_sid(WinLocalSystemSid)
    }

    pub(super) fn is_running_as_admin() -> bool {
        is_member_of_well_known_sid(WinBuiltinAdministratorsSid)
    }

    fn is_member_of_well_known_sid(sid_type: WELL_KNOWN_SID_TYPE) -> bool {
        // 4-byte aligned stack buffer large enough for any Windows SID (`SECURITY_MAX_SID_SIZE` = 68).
        let mut sid_buf = [0u32; (SECURITY_MAX_SID_SIZE as usize).div_ceil(4)];
        let mut sid_len = std::mem::size_of_val(&sid_buf) as u32;
        let sid = PSID(sid_buf.as_mut_ptr().cast());

        // SAFETY: `sid_buf` is valid writable memory of size `sid_len` bytes.
        if unsafe { CreateWellKnownSid(sid_type, PSID::default(), sid, &mut sid_len) }.is_err() {
            return false;
        }

        let mut is_member = FALSE;
        // SAFETY: `HANDLE::default()` (NULL) checks the calling thread/process effective token.
        if unsafe { CheckTokenMembership(HANDLE::default(), sid, &mut is_member) }.is_err() {
            return false;
        }
        is_member.as_bool()
    }

    pub(super) fn shared_service_config_dir() -> Option<PathBuf> {
        let base = std::env::var_os("PROGRAMDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        let dir = base.join("Velox");
        if is_running_as_system() || dir.join(SERVICE_MODE_MARKER).is_file() {
            Some(dir)
        } else {
            None
        }
    }

    pub(super) fn is_system_host_running() -> bool {
        let name = to_wide_null(SYSTEM_HOST_ALIVE_EVENT);
        // SAFETY: `name` is null-terminated UTF-16.
        match unsafe {
            OpenEventW(
                SYNCHRONIZATION_SYNCHRONIZE,
                false,
                PCWSTR::from_raw(name.as_ptr()),
            )
        } {
            Ok(handle) => {
                let _guard = HandleGuard::new(handle);
                true
            }
            Err(_) => false,
        }
    }

    pub(super) fn create_system_host_alive_guard() -> Option<HandleGuard> {
        let sd = match SecurityDescriptorGuard::from_sddl(SYSTEM_HOST_ALIVE_SDDL) {
            Ok(sd) => sd,
            Err(err) => {
                tracing::warn!(error = %err, "failed to create SDDL for VeloxSystemHostAlive");
                return None;
            }
        };
        let sa = sd.as_security_attributes();
        let name = to_wide_null(SYSTEM_HOST_ALIVE_EVENT);

        // SAFETY: `sa` points to `sd` which outlives `CreateEventW`; `name` is null-terminated UTF-16.
        let handle = match unsafe {
            CreateEventW(Some(&sa), true, true, PCWSTR::from_raw(name.as_ptr()))
        } {
            Ok(handle) => handle,
            Err(err) => {
                tracing::warn!(error = %err, "CreateEventW(VeloxSystemHostAlive) failed");
                return None;
            }
        };

        // SAFETY: `GetLastError` reads thread-local last error set by `CreateEventW`.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            tracing::debug!("Global\\VeloxSystemHostAlive already existed during handoff");
        }

        HandleGuard::new(handle)
    }

    pub(super) fn poll_system_host_stop_event() -> bool {
        let name = to_wide_null(SYSTEM_HOST_STOP_EVENT);
        // SAFETY: `name` is null-terminated UTF-16.
        let Ok(handle) = (unsafe {
            OpenEventW(
                SYNCHRONIZATION_SYNCHRONIZE,
                false,
                PCWSTR::from_raw(name.as_ptr()),
            )
        }) else {
            return false;
        };
        let Some(guard) = HandleGuard::new(handle) else {
            return false;
        };
        // SAFETY: `guard.raw()` is a valid event handle opened with `SYNCHRONIZATION_SYNCHRONIZE`.
        unsafe { WaitForSingleObject(guard.raw(), 0) == WAIT_OBJECT_0 }
    }

    pub(super) fn sync_thread_to_active_input_desktop() -> DesktopSyncResult {
        // SAFETY: Opens a new handle to the active input desktop (Default, Winlogon, etc.).
        let input_desk = match unsafe {
            OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_SWITCH_RIGHTS)
        }
        .or_else(|_| unsafe {
            OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_MAXIMUM_ALLOWED)
        }) {
            Ok(desk) => DesktopGuard(desk),
            Err(err) => {
                return DesktopSyncResult::Failed(format!("OpenInputDesktop failed: {err}"));
            }
        };

        let input_name = match query_desktop_name(input_desk.raw()) {
            Ok(name) => name,
            Err(err) => return DesktopSyncResult::Failed(err),
        };

        // SAFETY: `GetThreadDesktop` returns a borrowed handle owned by the system (must NOT be closed).
        let current_desk = match unsafe { GetThreadDesktop(GetCurrentThreadId()) } {
            Ok(desk) => desk,
            Err(err) => {
                return DesktopSyncResult::Failed(format!("GetThreadDesktop failed: {err}"));
            }
        };

        if let Ok(current_name) = query_desktop_name(current_desk) {
            if current_name.eq_ignore_ascii_case(&input_name) {
                return DesktopSyncResult::Unchanged;
            }
        }

        // SAFETY: `input_desk.raw()` is a valid `HDESK` opened via `OpenInputDesktop`.
        if let Err(err) = unsafe { SetThreadDesktop(input_desk.raw()) } {
            return DesktopSyncResult::Failed(format!(
                "SetThreadDesktop({input_name}) failed: {err}"
            ));
        }

        // Transfer ownership to TLS so the previously owned desktop (now detached from this thread)
        // is immediately closed via `CloseDesktop`, avoiding handle leaks across UAC/Lock cycles.
        let adopted = DesktopGuard(input_desk.into_raw());
        OWNED_THREAD_DESKTOP.with(|slot| {
            *slot.borrow_mut() = Some(adopted);
        });

        DesktopSyncResult::Switched(input_name)
    }

    fn query_desktop_name(hdesk: HDESK) -> Result<String, String> {
        let mut stack_buf = [0u16; 256];
        let mut needed_bytes = 0u32;
        let cap_bytes = std::mem::size_of_val(&stack_buf) as u32;

        // SAFETY: `HANDLE(hdesk.0)` is a valid desktop object handle and `stack_buf` is valid writable memory.
        let res = unsafe {
            GetUserObjectInformationW(
                HANDLE(hdesk.0),
                UOI_NAME,
                Some(stack_buf.as_mut_ptr().cast()),
                cap_bytes,
                Some(&mut needed_bytes),
            )
        };

        match res {
            Ok(()) => Ok(decode_utf16_bytes(&stack_buf, needed_bytes)),
            Err(err) => {
                // SAFETY: Check if a larger buffer was requested.
                if unsafe { GetLastError() } == ERROR_INSUFFICIENT_BUFFER
                    && needed_bytes > 0
                    && needed_bytes <= 4096
                {
                    let mut heap_buf = vec![0u16; (needed_bytes as usize).div_ceil(2)];
                    let mut actual_bytes = 0u32;
                    unsafe {
                        GetUserObjectInformationW(
                            HANDLE(hdesk.0),
                            UOI_NAME,
                            Some(heap_buf.as_mut_ptr().cast()),
                            (heap_buf.len() * 2) as u32,
                            Some(&mut actual_bytes),
                        )
                    }
                    .map_err(|e| format!("GetUserObjectInformationW(UOI_NAME) retry failed: {e}"))?;
                    Ok(decode_utf16_bytes(&heap_buf, actual_bytes))
                } else {
                    Err(format!("GetUserObjectInformationW(UOI_NAME) failed: {err}"))
                }
            }
        }
    }

    fn decode_utf16_bytes(buf: &[u16], byte_len: u32) -> String {
        let unit_count = (byte_len as usize / 2).min(buf.len());
        let slice = &buf[..unit_count];
        let trimmed_len = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
        String::from_utf16_lossy(&slice[..trimmed_len])
    }

    pub(super) fn inject_ctrl_alt_del_sas() -> Result<(), String> {
        let dll = to_wide_null("sas.dll");
        // SAFETY: Loads `sas.dll` exclusively from `%SystemRoot%\System32` (prevents DLL hijacking).
        let module = unsafe {
            LoadLibraryExW(
                PCWSTR::from_raw(dll.as_ptr()),
                HANDLE::default(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        }
        .map_err(|e| format!("LoadLibraryExW(sas.dll) failed: {e}"))?;
        let guard = LibraryGuard(module);

        // SAFETY: `guard.0` is a valid loaded `HMODULE` and `c"SendSAS"` is null-terminated ASCII.
        let proc = unsafe { GetProcAddress(guard.0, PCSTR::from_raw(c"SendSAS".as_ptr().cast())) }
            .ok_or_else(|| "GetProcAddress(SendSAS) returned null".to_owned())?;

        type SendSasFn = unsafe extern "system" fn(i32);
        // SAFETY: `sas.dll!SendSAS` has signature `VOID WINAPI SendSAS(BOOL AsUser)` (`i32`, `0` = `FALSE`).
        let send_sas: SendSasFn =
            unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, SendSasFn>(proc) };
        // SAFETY: Invokes Windows Secure Attention Sequence as a service (`AsUser = FALSE`).
        unsafe { send_sas(0) };
        Ok(())
    }

    pub(super) fn restrict_file_to_system_and_admins(path: &Path) -> Result<(), String> {
        apply_protected_file_dacl(path, FILE_SYSTEM_AND_ADMINS_ONLY_SDDL)
    }

    pub(super) fn allow_authenticated_users_read(path: &Path) {
        if let Err(err) = apply_protected_file_dacl(path, FILE_AUTHENTICATED_USERS_READ_SDDL) {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "failed to apply Authenticated Users read-only DACL"
            );
        }
    }

    fn apply_protected_file_dacl(path: &Path, sddl: &str) -> Result<(), String> {
        let sd = SecurityDescriptorGuard::from_sddl(sddl)?;
        let mut dacl_present = FALSE;
        let mut dacl_ptr: *mut ACL = std::ptr::null_mut();
        let mut dacl_defaulted = FALSE;

        // SAFETY: `sd.raw()` is a valid security descriptor owned by `sd` for the duration of this call.
        unsafe {
            GetSecurityDescriptorDacl(
                sd.raw(),
                &mut dacl_present,
                &mut dacl_ptr,
                &mut dacl_defaulted,
            )
        }
        .map_err(|e| format!("GetSecurityDescriptorDacl failed: {e}"))?;

        if !dacl_present.as_bool() || dacl_ptr.is_null() {
            return Err("SDDL did not produce a non-null DACL".to_owned());
        }

        let path_wide = to_wide_null_os(path.as_os_str());
        // SAFETY: `path_wide` is null-terminated UTF-16 and `dacl_ptr` remains valid while `sd` is alive.
        let win32_err = unsafe {
            SetNamedSecurityInfoW(
                PCWSTR::from_raw(path_wide.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                PSID::default(),
                PSID::default(),
                Some(dacl_ptr.cast_const()),
                None,
            )
        };
        win32_err
            .ok()
            .map_err(|e| format!("SetNamedSecurityInfoW({}) failed: {e}", path.display()))
    }

    pub(super) fn is_velox_service_installed() -> bool {
        // SAFETY: Connects to local SCM with minimal `SC_MANAGER_CONNECT` rights.
        let Ok(scm_raw) = (unsafe {
            OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT)
        }) else {
            return false;
        };
        let scm = ScHandleGuard(scm_raw);
        let svc_name = to_wide_null(SERVICE_NAME);

        // SAFETY: `scm` is valid and `svc_name` is null-terminated UTF-16.
        match unsafe {
            OpenServiceW(
                scm.raw(),
                PCWSTR::from_raw(svc_name.as_ptr()),
                SERVICE_QUERY_STATUS,
            )
        } {
            Ok(svc_raw) => {
                let _svc = ScHandleGuard(svc_raw);
                true
            }
            Err(err) => WIN32_ERROR::from_error(&err) == Some(ERROR_ACCESS_DENIED),
        }
    }

    pub(super) fn stop_velox_service(timeout: Duration) -> Result<bool, String> {
        // SAFETY: Connects to local SCM with `SC_MANAGER_CONNECT`.
        let scm = ScHandleGuard(
            unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
                .map_err(|e| format!("OpenSCManagerW failed: {e}"))?,
        );
        let svc_name = to_wide_null(SERVICE_NAME);

        // SAFETY: `scm` is valid and `svc_name` is null-terminated UTF-16.
        let svc = match unsafe {
            OpenServiceW(
                scm.raw(),
                PCWSTR::from_raw(svc_name.as_ptr()),
                SERVICE_STOP | SERVICE_QUERY_STATUS,
            )
        } {
            Ok(h) => ScHandleGuard(h),
            Err(err) if WIN32_ERROR::from_error(&err) == Some(ERROR_SERVICE_DOES_NOT_EXIST) => {
                return Ok(false);
            }
            Err(err) => {
                return Err(format!("OpenServiceW({SERVICE_NAME}) failed: {err}"));
            }
        };

        let mut status = SERVICE_STATUS::default();
        // SAFETY: `svc` is a valid handle opened with `SERVICE_QUERY_STATUS`.
        unsafe { QueryServiceStatus(svc.raw(), &mut status) }
            .map_err(|e| format!("QueryServiceStatus({SERVICE_NAME}) failed: {e}"))?;
        if status.dwCurrentState == SERVICE_STOPPED {
            return Ok(true);
        }

        if status.dwCurrentState != SERVICE_STOP_PENDING {
            // SAFETY: `svc` is opened with `SERVICE_STOP`.
            match unsafe { ControlService(svc.raw(), SERVICE_CONTROL_STOP, &mut status) } {
                Ok(()) => {
                    if status.dwCurrentState == SERVICE_STOPPED {
                        return Ok(true);
                    }
                }
                Err(err) if WIN32_ERROR::from_error(&err) == Some(ERROR_SERVICE_NOT_ACTIVE) => {
                    return Ok(true);
                }
                Err(err) => {
                    return Err(format!(
                        "ControlService({SERVICE_NAME}, STOP) failed: {err}"
                    ));
                }
            }
        }

        let deadline = Instant::now() + timeout;
        loop {
            // SAFETY: `svc` is a valid handle opened with `SERVICE_QUERY_STATUS`.
            unsafe { QueryServiceStatus(svc.raw(), &mut status) }
                .map_err(|e| format!("QueryServiceStatus({SERVICE_NAME}) failed: {e}"))?;
            if status.dwCurrentState == SERVICE_STOPPED {
                return Ok(true);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!(
                    "timed out waiting for {SERVICE_NAME} to stop after {}ms",
                    timeout.as_millis()
                ));
            }
            std::thread::sleep(SCM_POLL_INTERVAL.min(remaining));
        }
    }

    pub(super) fn start_velox_service(timeout: Duration) -> Result<(), String> {
        // SAFETY: Connects to local SCM with `SC_MANAGER_CONNECT`.
        let scm = ScHandleGuard(
            unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
                .map_err(|e| format!("OpenSCManagerW failed: {e}"))?,
        );
        let svc_name = to_wide_null(SERVICE_NAME);

        // SAFETY: `scm` is valid and `svc_name` is null-terminated UTF-16.
        let svc = ScHandleGuard(
            unsafe {
                OpenServiceW(
                    scm.raw(),
                    PCWSTR::from_raw(svc_name.as_ptr()),
                    SERVICE_START | SERVICE_QUERY_STATUS,
                )
            }
            .map_err(|e| format!("OpenServiceW({SERVICE_NAME}) failed: {e}"))?,
        );

        let mut status = SERVICE_STATUS::default();
        // SAFETY: `svc` is a valid handle opened with `SERVICE_QUERY_STATUS`.
        unsafe { QueryServiceStatus(svc.raw(), &mut status) }
            .map_err(|e| format!("QueryServiceStatus({SERVICE_NAME}) failed: {e}"))?;
        if status.dwCurrentState == SERVICE_RUNNING {
            return Ok(());
        }

        if status.dwCurrentState != SERVICE_START_PENDING {
            // SAFETY: `svc` is opened with `SERVICE_START`; `None` passes 0 start arguments.
            match unsafe { StartServiceW(svc.raw(), None) } {
                Ok(()) => {}
                Err(err)
                    if WIN32_ERROR::from_error(&err) == Some(ERROR_SERVICE_ALREADY_RUNNING) =>
                {
                    return Ok(());
                }
                Err(err) => {
                    return Err(format!("StartServiceW({SERVICE_NAME}) failed: {err}"));
                }
            }
        }

        let deadline = Instant::now() + timeout;
        loop {
            // SAFETY: `svc` is a valid handle opened with `SERVICE_QUERY_STATUS`.
            unsafe { QueryServiceStatus(svc.raw(), &mut status) }
                .map_err(|e| format!("QueryServiceStatus({SERVICE_NAME}) failed: {e}"))?;
            if status.dwCurrentState == SERVICE_RUNNING {
                return Ok(());
            }
            if status.dwCurrentState == SERVICE_STOPPED {
                return Err(format!(
                    "{SERVICE_NAME} stopped unexpectedly while starting (win32_exit={})",
                    status.dwWin32ExitCode
                ));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!(
                    "timed out waiting for {SERVICE_NAME} to reach RUNNING after {}ms",
                    timeout.as_millis()
                ));
            }
            std::thread::sleep(SCM_POLL_INTERVAL.min(remaining));
        }
    }

    pub(super) fn run_windows_service_dispatcher(forwarded_args: Vec<OsString>) -> ExitCode {
        let safe_args = filter_safe_service_args(&forwarded_args);
        let store = FORWARDED_ARGS.get_or_init(|| Mutex::new(Vec::new()));
        if let Ok(mut guard) = store.lock() {
            *guard = safe_args;
        }
        SERVICE_STOP_REQUESTED.store(false, Ordering::SeqCst);
        SESSION_CHANGED_FLAG.store(false, Ordering::SeqCst);

        let mut svc_name_wide = to_wide_null(SERVICE_NAME);
        let table = [
            SERVICE_TABLE_ENTRYW {
                lpServiceName: PWSTR::from_raw(svc_name_wide.as_mut_ptr()),
                lpServiceProc: Some(service_main),
            },
            SERVICE_TABLE_ENTRYW::default(),
        ];

        // SAFETY: `table` is null-terminated and lives until `StartServiceCtrlDispatcherW` returns.
        match unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                tracing::error!(
                    error = %err,
                    "StartServiceCtrlDispatcherW failed (Velox --service must be launched by Windows SCM)"
                );
                ExitCode::FAILURE
            }
        }
    }

    unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
        let _ = std::panic::catch_unwind(service_main_impl);
    }

    fn service_main_impl() {
        let svc_name = to_wide_null(SERVICE_NAME);
        // SAFETY: Registers our SCM control handler for `VeloxService`.
        let status_handle = match unsafe {
            RegisterServiceCtrlHandlerExW(
                PCWSTR::from_raw(svc_name.as_ptr()),
                Some(service_ctrl_handler_ex),
                None,
            )
        } {
            Ok(h) => h,
            Err(err) => {
                tracing::error!(error = %err, "RegisterServiceCtrlHandlerExW failed");
                return;
            }
        };

        report_service_status(status_handle, SERVICE_START_PENDING, 0, NO_ERROR.0, 1, 5_000);

        // Auto-reset unnamed event to wake the supervisor loop immediately on SCM notifications.
        let wake_event = match unsafe { CreateEventW(None, false, false, PCWSTR::null()) }
            .ok()
            .and_then(HandleGuard::new)
        {
            Some(ev) => ev,
            None => {
                tracing::error!("CreateEventW(wake_event) failed");
                report_service_status(status_handle, SERVICE_STOPPED, 0, 1, 0, 0);
                return;
            }
        };

        let stop_event = match create_system_host_stop_event() {
            Ok(ev) => ev,
            Err(err) => {
                tracing::error!(error = %err, "failed to create Global\\VeloxSystemHostStop");
                report_service_status(status_handle, SERVICE_STOPPED, 0, 1, 0, 0);
                return;
            }
        };

        let runtime_lock = SERVICE_RUNTIME.get_or_init(|| Mutex::new(ServiceRuntimeHandles::default()));
        if let Ok(mut rt) = runtime_lock.lock() {
            rt.status_handle = Some(SendServiceStatusHandle(status_handle));
            rt.wake_event = Some(SendHandle(wake_event.raw()));
        }

        let accepted_controls =
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN | SERVICE_ACCEPT_SESSIONCHANGE;
        report_service_status(
            status_handle,
            SERVICE_RUNNING,
            accepted_controls,
            NO_ERROR.0,
            0,
            0,
        );

        let forwarded_args = FORWARDED_ARGS
            .get()
            .and_then(|m| m.lock().ok().map(|g| g.clone()))
            .unwrap_or_default();

        tracing::info!(
            service = SERVICE_NAME,
            args = ?forwarded_args,
            "VeloxService entered RUNNING state"
        );

        let mut child: Option<ChildHostProcess> = None;
        let mut last_spawn_attempt: Option<Instant> = None;

        while !SERVICE_STOP_REQUESTED.load(Ordering::SeqCst) {
            if let Some(active_child) = child.as_ref() {
                // SAFETY: `active_child.process` is a valid process handle.
                if unsafe { WaitForSingleObject(active_child.process.raw(), 0) == WAIT_OBJECT_0 } {
                    let mut exit_code = 0u32;
                    let _ = unsafe { GetExitCodeProcess(active_child.process.raw(), &mut exit_code) };
                    let uptime = active_child.spawned_at.elapsed();
                    tracing::warn!(
                        pid = active_child.pid,
                        session_id = active_child.session_id,
                        exit_code,
                        uptime_ms = uptime.as_millis() as u64,
                        "interactive --system-host child exited"
                    );
                    if uptime < CHILD_HEALTHY_UPTIME_THRESHOLD {
                        // Enforce anti-spinloop backoff after rapid crashes.
                        last_spawn_attempt = Some(Instant::now());
                    }
                    child = None;
                }
            }

            let _ = SESSION_CHANGED_FLAG.swap(false, Ordering::SeqCst);
            // SAFETY: Returns the active physical console session ID or `0xFFFFFFFF`.
            let console_session = unsafe { WTSGetActiveConsoleSessionId() };

            if console_session == NO_ACTIVE_CONSOLE_SESSION {
                if let Some(old_child) = child.take() {
                    tracing::info!(
                        pid = old_child.pid,
                        session_id = old_child.session_id,
                        "no active console session; stopping --system-host"
                    );
                    stop_child_gracefully(old_child, &stop_event);
                }
            } else {
                match child.take() {
                    Some(active) if active.session_id == console_session => {
                        child = Some(active);
                    }
                    Some(old_child) => {
                        tracing::info!(
                            pid = old_child.pid,
                            old_session = old_child.session_id,
                            new_session = console_session,
                            "active console session changed; migrating --system-host"
                        );
                        stop_child_gracefully(old_child, &stop_event);
                    }
                    None => {}
                }

                if child.is_none() {
                    let backoff_elapsed = match last_spawn_attempt {
                        None => true,
                        Some(prev) => prev.elapsed() >= CHILD_RESPAWN_BACKOFF,
                    };
                    if backoff_elapsed {
                        // SAFETY: Reset stop event so the freshly spawned child does not observe a stale signal.
                        let _ = unsafe { ResetEvent(stop_event.raw()) };
                        last_spawn_attempt = Some(Instant::now());

                        match spawn_system_host_in_session(console_session, &forwarded_args) {
                            Ok(spawned) => {
                                tracing::info!(
                                    pid = spawned.pid,
                                    session_id = spawned.session_id,
                                    "spawned interactive --system-host as NT AUTHORITY\\SYSTEM"
                                );
                                child = Some(spawned);
                            }
                            Err(err) => {
                                tracing::error!(
                                    session_id = console_session,
                                    error = %err,
                                    "failed to spawn --system-host in console session"
                                );
                            }
                        }
                    }
                }
            }

            if SERVICE_STOP_REQUESTED.load(Ordering::SeqCst) {
                break;
            }

            // SAFETY: `wake_event` is valid for the entire supervisor loop.
            let _ = unsafe { WaitForSingleObject(wake_event.raw(), SUPERVISOR_POLL_MS) };
        }

        if let Some(active_child) = child.take() {
            tracing::info!(
                pid = active_child.pid,
                "stopping --system-host child during VeloxService shutdown"
            );
            stop_child_gracefully(active_child, &stop_event);
        }

        // Clear shared handles BEFORE dropping `wake_event` so `service_ctrl_handler_ex`
        // can never observe a closed handle.
        if let Ok(mut rt) = runtime_lock.lock() {
            rt.wake_event = None;
            rt.status_handle = None;
            report_service_status(status_handle, SERVICE_STOPPED, 0, NO_ERROR.0, 0, 0);
        } else {
            report_service_status(status_handle, SERVICE_STOPPED, 0, NO_ERROR.0, 0, 0);
        }
    }

    unsafe extern "system" fn service_ctrl_handler_ex(
        control: u32,
        event_type: u32,
        _event_data: *mut c_void,
        _context: *mut c_void,
    ) -> u32 {
        std::panic::catch_unwind(|| service_ctrl_handler_impl(control, event_type))
            .unwrap_or(NO_ERROR.0)
    }

    fn service_ctrl_handler_impl(control: u32, event_type: u32) -> u32 {
        match control {
            SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
                SERVICE_STOP_REQUESTED.store(true, Ordering::SeqCst);
                if let Some(rt) = SERVICE_RUNTIME.get().and_then(|lock| lock.lock().ok()) {
                    if let Some(status_handle) = rt.status_handle {
                        report_service_status(
                            status_handle.0,
                            SERVICE_STOP_PENDING,
                            0,
                            NO_ERROR.0,
                            1,
                            5_000,
                        );
                    }
                    if let Some(wake_event) = rt.wake_event {
                        // SAFETY: `wake_event` is protected by `SERVICE_RUNTIME` and cleared
                        // before `wake_event`'s `HandleGuard` drops in `service_main_impl`.
                        let _ = unsafe { SetEvent(wake_event.0) };
                    }
                }
                NO_ERROR.0
            }
            SERVICE_CONTROL_SESSIONCHANGE => {
                if event_type == WTS_CONSOLE_CONNECT || event_type == WTS_CONSOLE_DISCONNECT {
                    SESSION_CHANGED_FLAG.store(true, Ordering::SeqCst);
                    if let Some(rt) = SERVICE_RUNTIME.get().and_then(|lock| lock.lock().ok()) {
                        if let Some(wake_event) = rt.wake_event {
                            // SAFETY: Protected by `SERVICE_RUNTIME` until cleared prior to drop.
                            let _ = unsafe { SetEvent(wake_event.0) };
                        }
                    }
                }
                NO_ERROR.0
            }
            SERVICE_CONTROL_INTERROGATE => NO_ERROR.0,
            _ => ERROR_CALL_NOT_IMPLEMENTED.0,
        }
    }

    fn report_service_status(
        handle: SERVICE_STATUS_HANDLE,
        state: SERVICE_STATUS_CURRENT_STATE,
        controls_accepted: u32,
        win32_exit_code: u32,
        check_point: u32,
        wait_hint: u32,
    ) {
        let status = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: controls_accepted,
            dwWin32ExitCode: win32_exit_code,
            dwServiceSpecificExitCode: 0,
            dwCheckPoint: check_point,
            dwWaitHint: wait_hint,
        };
        // SAFETY: `handle` was obtained from `RegisterServiceCtrlHandlerExW` and `status` is valid.
        let _ = unsafe { SetServiceStatus(handle, &status) };
    }

    fn create_system_host_stop_event() -> Result<HandleGuard, String> {
        let sd = SecurityDescriptorGuard::from_sddl(SYSTEM_HOST_STOP_SDDL)?;
        let sa = sd.as_security_attributes();
        let name = to_wide_null(SYSTEM_HOST_STOP_EVENT);

        // SAFETY: `sa` points to `sd` which outlives `CreateEventW`; `name` is null-terminated UTF-16.
        let handle = unsafe {
            CreateEventW(Some(&sa), true, false, PCWSTR::from_raw(name.as_ptr()))
        }
        .map_err(|e| format!("CreateEventW(VeloxSystemHostStop) failed: {e}"))?;
        let guard = HandleGuard::new(handle)
            .ok_or_else(|| "CreateEventW(VeloxSystemHostStop) returned invalid handle".to_owned())?;
        // Ensure clean unsignaled state even if a handle already existed.
        let _ = unsafe { ResetEvent(guard.raw()) };
        Ok(guard)
    }

    fn stop_child_gracefully(child: ChildHostProcess, stop_event: &HandleGuard) {
        // SAFETY: Both `stop_event` and `child.process` are valid RAII-owned handles.
        let _ = unsafe { SetEvent(stop_event.raw()) };
        let wait = unsafe {
            WaitForSingleObject(child.process.raw(), CHILD_GRACEFUL_STOP_TIMEOUT_MS)
        };
        if wait != WAIT_OBJECT_0 {
            tracing::warn!(
                pid = child.pid,
                timeout_ms = CHILD_GRACEFUL_STOP_TIMEOUT_MS,
                "interactive --system-host did not stop cleanly; invoking TerminateProcess fallback"
            );
            let _ = unsafe { TerminateProcess(child.process.raw(), 1) };
            let _ = unsafe { WaitForSingleObject(child.process.raw(), 1_000) };
        }
        let _ = unsafe { ResetEvent(stop_event.raw()) };
    }

    fn spawn_system_host_in_session(
        session_id: u32,
        forwarded_args: &[OsString],
    ) -> Result<ChildHostProcess, String> {
        let exe_path = std::env::current_exe()
            .map_err(|e| format!("std::env::current_exe failed: {e}"))?;

        let mut my_token_raw = HANDLE::default();
        // SAFETY: Opens the current SYSTEM service process token.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut my_token_raw) }
            .map_err(|e| format!("OpenProcessToken failed: {e}"))?;
        let my_token = HandleGuard::new(my_token_raw)
            .ok_or_else(|| "OpenProcessToken returned invalid handle".to_owned())?;

        let mut dup_token_raw = HANDLE::default();
        // SAFETY: Duplicates the SYSTEM token into a primary token suitable for `CreateProcessAsUserW`.
        unsafe {
            DuplicateTokenEx(
                my_token.raw(),
                TOKEN_MAXIMUM_ALLOWED,
                None,
                SecurityIdentification,
                TokenPrimary,
                &mut dup_token_raw,
            )
        }
        .map_err(|e| format!("DuplicateTokenEx failed: {e}"))?;
        let dup_token = HandleGuard::new(dup_token_raw)
            .ok_or_else(|| "DuplicateTokenEx returned invalid handle".to_owned())?;

        // SAFETY: Retargets the duplicated SYSTEM token to the active interactive console session.
        unsafe {
            SetTokenInformation(
                dup_token.raw(),
                TokenSessionId,
                (&session_id as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
        }
        .map_err(|e| format!("SetTokenInformation(TokenSessionId={session_id}) failed: {e}"))?;

        let env_block = match EnvironmentBlockGuard::create_for_token(dup_token.raw()) {
            Ok(block) => Some(block),
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "CreateEnvironmentBlock failed; spawning with inherited environment"
                );
                None
            }
        };

        let mut child_args = Vec::with_capacity(1 + forwarded_args.len());
        child_args.push(OsString::from("--system-host"));
        child_args.extend(forwarded_args.iter().cloned());

        let exe_wide = to_wide_null_os(exe_path.as_os_str());
        let mut cmd_wide = build_windows_command_line(&exe_path, &child_args);
        let mut desktop_wide = to_wide_null("winsta0\\default");
        let work_dir_wide = exe_path.parent().map(|p| to_wide_null_os(p.as_os_str()));
        let work_dir_pcwstr = work_dir_wide
            .as_ref()
            .map_or(PCWSTR::null(), |w| PCWSTR::from_raw(w.as_ptr()));

        let creation_flags = if env_block.is_some() {
            CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT
        } else {
            CREATE_NO_WINDOW
        };
        let env_ptr = env_block.as_ref().map(EnvironmentBlockGuard::as_ptr);

        let startup = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR::from_raw(desktop_wide.as_mut_ptr()),
            ..Default::default()
        };
        let mut proc_info = PROCESS_INFORMATION::default();

        // SAFETY: All wide buffers, `startup`, `env_block`, and `dup_token` remain alive
        // throughout the `CreateProcessAsUserW` call.
        unsafe {
            CreateProcessAsUserW(
                dup_token.raw(),
                PCWSTR::from_raw(exe_wide.as_ptr()),
                PWSTR::from_raw(cmd_wide.as_mut_ptr()),
                None,
                None,
                false,
                creation_flags,
                env_ptr,
                work_dir_pcwstr,
                &startup,
                &mut proc_info,
            )
        }
        .map_err(|e| format!("CreateProcessAsUserW failed: {e}"))?;

        // Close the primary thread handle immediately via RAII; retain only the process handle.
        let _thread_guard = HandleGuard::new(proc_info.hThread);
        let process_guard = HandleGuard::new(proc_info.hProcess)
            .ok_or_else(|| "CreateProcessAsUserW returned invalid process handle".to_owned())?;

        Ok(ChildHostProcess {
            process: process_guard,
            pid: proc_info.dwProcessId,
            session_id,
            spawned_at: Instant::now(),
        })
    }

    pub(super) fn build_windows_command_line(exe: &Path, args: &[OsString]) -> Vec<u16> {
        let mut cmd = Vec::with_capacity(128);
        append_quoted_windows_arg(&mut cmd, exe.as_os_str(), true);
        for arg in args {
            cmd.push(b' ' as u16);
            append_quoted_windows_arg(&mut cmd, arg.as_os_str(), false);
        }
        cmd.push(0);
        cmd
    }

    fn append_quoted_windows_arg(out: &mut Vec<u16>, arg: &OsStr, force_quote: bool) {
        let units: Vec<u16> = arg.encode_wide().collect();
        let needs_quotes = force_quote
            || units.is_empty()
            || units
                .iter()
                .any(|&u| u == b' ' as u16 || u == b'\t' as u16 || u == b'"' as u16);

        if !needs_quotes {
            out.extend_from_slice(&units);
            return;
        }

        out.push(b'"' as u16);
        let mut backslashes = 0usize;
        for &u in &units {
            if u == b'\\' as u16 {
                backslashes += 1;
            } else if u == b'"' as u16 {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push(b'\\' as u16);
                }
                out.push(b'"' as u16);
                backslashes = 0;
            } else {
                for _ in 0..backslashes {
                    out.push(b'\\' as u16);
                }
                backslashes = 0;
                out.push(u);
            }
        }
        for _ in 0..(backslashes * 2) {
            out.push(b'\\' as u16);
        }
        out.push(b'"' as u16);
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn to_wide_null_os(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_status_json_roundtrip_with_escapes_and_options() {
        let original = ServiceLiveStatus {
            pid: 4242,
            port: 47984,
            pairing_code: "5599".to_owned(),
            cert_sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                .to_owned(),
            velox_id: "VELOX-ABCD-1234".to_owned(),
            lan_ip: "192.168.1.50".to_owned(),
            tailscale_ip: Some("100.64.12.34".to_owned()),
            public_endpoint: Some("203.0.113.10:47984".to_owned()),
            upnp_active: true,
            signaling_status: "Connected \"peer\" \\ line1\nline2".to_owned(),
            running_as_system: true,
        };

        let json = serialize_live_status_json(&original);
        let parsed = parse_live_status_json(&json).expect("serialized status must parse");
        assert_eq!(parsed, original);
    }

    #[test]
    fn live_status_json_roundtrip_with_null_optionals_and_unknown_fields() {
        let raw = r#"{
            "pid": 100,
            "port": 47984,
            "pairing_code": "1234-5678",
            "cert_sha256": "deadbeef",
            "velox_id": "VELOX-TEST",
            "lan_ip": "10.0.0.5",
            "tailscale_ip": null,
            "public_endpoint": null,
            "upnp_active": false,
            "signaling_status": "idle",
            "running_as_system": false,
            "future_extra": {"nested": [1, true, "ok"], "flag": null}
        }"#;

        let parsed = parse_live_status_json(raw).expect("valid JSON with extra fields must parse");
        assert_eq!(parsed.pid, 100);
        assert_eq!(parsed.port, 47984);
        assert_eq!(parsed.tailscale_ip, None);
        assert_eq!(parsed.public_endpoint, None);
        assert!(!parsed.upnp_active);
        assert!(!parsed.running_as_system);
    }

    #[test]
    fn live_status_disk_write_and_read_atomic() {
        let dir = std::env::temp_dir().join(format!(
            "velox-service-live-status-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);

        let status = ServiceLiveStatus {
            pid: 9876,
            port: 47984,
            pairing_code: "5599".to_owned(),
            cert_sha256: "abcd".to_owned(),
            velox_id: "VLX-1".to_owned(),
            lan_ip: "192.168.1.2".to_owned(),
            tailscale_ip: None,
            public_endpoint: Some("198.51.100.7:47984".to_owned()),
            upnp_active: false,
            signaling_status: "ready".to_owned(),
            running_as_system: false,
        };

        write_live_status(&dir, &status);
        let read_back = read_live_status(&dir).expect("live_status.json should be readable");
        assert_eq!(read_back, status);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_status_rejects_oversized_or_corrupt_files() {
        let dir = std::env::temp_dir().join(format!(
            "velox-service-live-status-oversize-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp test dir");

        let oversized = " ".repeat(MAX_LIVE_STATUS_BYTES + 128);
        std::fs::write(dir.join(LIVE_STATUS_FILENAME), oversized).expect("write oversized");
        assert!(read_live_status(&dir).is_none());

        std::fs::write(dir.join(LIVE_STATUS_FILENAME), r#"{"pid": 1, "port": 99999}"#)
            .expect("write invalid port");
        assert!(read_live_status(&dir).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn filter_safe_service_args_keeps_only_validated_allowlist() {
        let input: Vec<OsString> = [
            "--service",
            "--system-host",
            "--port",
            "47984",
            "--codec",
            "HEVC",
            "--fps=120",
            "--bitrate-kbps",
            "20000",
            "--no-audio",
            "--no-audio",
            "--apply-update",
            "C:\\evil.exe",
            "--viewer",
            "--unknown",
            "value",
        ]
        .into_iter()
        .map(OsString::from)
        .collect();

        let filtered = filter_safe_service_args(&input);
        let expected: Vec<OsString> = [
            "--port",
            "47984",
            "--codec",
            "hevc",
            "--fps",
            "120",
            "--bitrate-kbps",
            "20000",
            "--no-audio",
        ]
        .into_iter()
        .map(OsString::from)
        .collect();
        assert_eq!(filtered, expected);
    }

    #[test]
    fn filter_safe_service_args_drops_out_of_range_values() {
        let input: Vec<OsString> = [
            "--port",
            "0",
            "--codec",
            "av1",
            "--fps",
            "999",
            "--bitrate-kbps",
            "100",
        ]
        .into_iter()
        .map(OsString::from)
        .collect();

        assert!(filter_safe_service_args(&input).is_empty());

        // Missing value before another valid flag must not swallow the next flag.
        let missing_codec_val: Vec<OsString> = ["--codec", "--fps", "60"]
            .into_iter()
            .map(OsString::from)
            .collect();
        assert_eq!(
            filter_safe_service_args(&missing_codec_val),
            vec![OsString::from("--fps"), OsString::from("60")]
        );
    }

    #[test]
    fn system_privilege_and_event_probes_execute_safely() {
        // Must never panic or leak handles regardless of whether running as user, Admin, or SYSTEM.
        let _as_system = is_running_as_system();
        let _running = is_system_host_running();
        let _stop = poll_system_host_stop_event();
        let _shared = shared_service_config_dir();
        let _installed = is_velox_service_installed();
    }

    #[cfg(windows)]
    #[test]
    fn restrict_file_returns_error_for_nonexistent_path() {
        let missing = std::env::temp_dir().join(format!(
            "velox-nonexistent-acl-target-{}.der",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&missing);
        assert!(restrict_file_to_system_and_admins(&missing).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_command_line_quotes_paths_with_spaces() {
        let wide = win::build_windows_command_line(
            Path::new(r"C:\Program Files\Velox\Velox.exe"),
            &[
                OsString::from("--system-host"),
                OsString::from("--port"),
                OsString::from("47984"),
            ],
        );
        assert_eq!(wide.last(), Some(&0));
        let rendered = String::from_utf16_lossy(&wide[..wide.len() - 1]);
        assert_eq!(
            rendered,
            "\"C:\\Program Files\\Velox\\Velox.exe\" --system-host --port 47984"
        );
    }
}
