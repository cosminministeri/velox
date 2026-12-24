mod audio;
mod capture;
mod clipboard;
mod discovery;
mod encode;
mod input;
mod probe;
mod tray;
mod updater;

use std::ffi::OsString;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use thiserror::Error;
use tokio::sync::mpsc;
use tracing_subscriber::EnvFilter;
use velox_core::packetizer::{packetize_frame, FrameReassembler, PacketizerError};
use velox_core::protocol::{
    CodecId, DeviceCapabilities, MediaKind, PlatformKind,
};
use velox_core::security::HostIdentity;
use velox_core::transport::{
    normalize_persistent_access_key, HostEvent, HostSessionConfig, QuicHostServer,
};
use velox_core::{CORE_VERSION, DEFAULT_PORT, MAX_DATAGRAM_PAYLOAD, PROTOCOL_VERSION};

use crate::audio::wasapi::{start_wasapi_loopback, AudioPacket};
use crate::capture::dxgi::{compute_target_stream_dims, DxgiCapturer, Nv12CaptureOutcome};
use crate::clipboard::ClipboardSyncTracker;
use crate::discovery::{start_discovery_responder, DiscoveryConfig};
use crate::encode::mf_hw::{
    align_even_dimensions, detect_annexb_keyframe, MfHardwareEncoder,
};
use crate::input::win32::{inject_input, is_current_process_elevated};
use crate::probe::{init_dpi_awareness, probe_capabilities};
use crate::tray::{activate_existing_dashboard, start_tray, TrayConfig};

const SELF_TEST_FRAME_LEN: usize = 4096;
const SELF_TEST_FRAME_ID: u32 = 1;
const SELF_TEST_TIMESTAMP_US: u32 = 16_667;

const DEFAULT_FPS: u8 = 60;
const DEFAULT_BITRATE_KBPS: u32 = 15_000;
const MIN_BITRATE_KBPS: u32 = 300;
const MAX_BITRATE_KBPS: u32 = 150_000;
const ENCODE_TEST_FRAMES: usize = 3;
const DXGI_CAPTURE_TIMEOUT_MS: u32 = 8;
const DROP_KEYFRAME_COOLDOWN: Duration = Duration::from_millis(300);

const USAGE: &str = "\
velox-host - Velox native Windows remote desktop host

USAGE:
    velox-host [OPTIONS]

OPTIONS:
    --check                 Run host capability probe and packetizer self-test
    --encode-test           Run live DXGI + Media Foundation H.264 encode smoke test
    --serve                 Start native QUIC streaming host server
      --port <u16>          UDP port to bind (default: 47984)
      --codec <h264|hevc>   Default video codec (default: h264)
      --fps <u8>            Target capture FPS, 1..=240 (default: 60)
      --bitrate-kbps <u32>  Initial video bitrate in kbps (default: 15000)
      --no-pairing          Disable pairing PIN validation on Hello
      --no-tray             Disable Windows system tray icon
      --no-audio            Disable WASAPI loopback Opus audio streaming
    -h, --help              Print this help message and exit";

#[derive(Debug, Clone, PartialEq, Eq)]
struct ServeOptions {
    port: u16,
    codec: CodecId,
    fps: u8,
    bitrate_kbps: u32,
    require_pairing: bool,
    enable_tray: bool,
    enable_audio: bool,
    show_dashboard_on_start: bool,
}

impl Default for ServeOptions {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            codec: CodecId::H264,
            fps: DEFAULT_FPS,
            bitrate_kbps: DEFAULT_BITRATE_KBPS,
            require_pairing: true,
            enable_tray: true,
            enable_audio: true,
            show_dashboard_on_start: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RunMode {
    Default,
    Check,
    Help,
    EncodeTest,
    Serve(ServeOptions),
}

impl RunMode {
    const fn as_str(&self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Check => "check",
            Self::Help => "help",
            Self::EncodeTest => "encode-test",
            Self::Serve(_) => "serve",
        }
    }
}

#[derive(Debug, Error)]
enum HostError {
    #[error("unknown CLI argument: {0} (supported: --check, --encode-test, --serve, -h, --help)")]
    UnknownArgument(String),
    #[error("invalid CLI option value for {flag}: {detail}")]
    InvalidOptionValue { flag: &'static str, detail: String },
    #[error("packetizer self-test failed: {0}")]
    Packetizer(#[from] PacketizerError),
    #[error("packetizer self-test failed: {0}")]
    SelfTestMismatch(&'static str),
    #[error("encode smoke test failed: {0}")]
    EncodeTest(String),
    #[error("host runtime failed: {0}")]
    Runtime(String),
}

fn init_tracing() {
    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .try_init();
}

fn print_usage() {
    println!("{USAGE}");
}

fn next_utf8_value<I>(iter: &mut I, flag: &'static str) -> Result<String, HostError>
where
    I: Iterator<Item = OsString>,
{
    let raw = iter.next().ok_or_else(|| HostError::InvalidOptionValue {
        flag,
        detail: "missing value".to_owned(),
    })?;
    raw.into_string()
        .map_err(|bad| HostError::InvalidOptionValue {
            flag,
            detail: format!("non-UTF-8 value: {}", bad.to_string_lossy()),
        })
}

fn parse_serve_args<I>(mut iter: I) -> Result<ServeOptions, HostError>
where
    I: Iterator<Item = OsString>,
{
    let mut opts = ServeOptions::default();

    while let Some(arg) = iter.next() {
        let Some(flag) = arg.to_str() else {
            return Err(HostError::UnknownArgument(
                arg.to_string_lossy().into_owned(),
            ));
        };

        match flag {
            "--port" => {
                let raw = next_utf8_value(&mut iter, "--port")?;
                let port = raw.parse::<u16>().map_err(|_| HostError::InvalidOptionValue {
                    flag: "--port",
                    detail: format!("expected 1..=65535, got '{raw}'"),
                })?;
                if port == 0 {
                    return Err(HostError::InvalidOptionValue {
                        flag: "--port",
                        detail: "port must be > 0".to_owned(),
                    });
                }
                opts.port = port;
            }
            "--codec" => {
                let raw = next_utf8_value(&mut iter, "--codec")?;
                opts.codec = match raw.to_ascii_lowercase().as_str() {
                    "h264" | "avc" => CodecId::H264,
                    "hevc" | "h265" => CodecId::Hevc,
                    _ => {
                        return Err(HostError::InvalidOptionValue {
                            flag: "--codec",
                            detail: format!("expected 'h264' or 'hevc', got '{raw}'"),
                        });
                    }
                };
            }
            "--fps" => {
                let raw = next_utf8_value(&mut iter, "--fps")?;
                let fps = raw.parse::<u8>().map_err(|_| HostError::InvalidOptionValue {
                    flag: "--fps",
                    detail: format!("expected 1..=240, got '{raw}'"),
                })?;
                if !(1..=240).contains(&fps) {
                    return Err(HostError::InvalidOptionValue {
                        flag: "--fps",
                        detail: format!("expected 1..=240, got '{fps}'"),
                    });
                }
                opts.fps = fps;
            }
            "--bitrate-kbps" => {
                let raw = next_utf8_value(&mut iter, "--bitrate-kbps")?;
                let kbps = raw
                    .parse::<u32>()
                    .map_err(|_| HostError::InvalidOptionValue {
                        flag: "--bitrate-kbps",
                        detail: format!("expected integer kbps, got '{raw}'"),
                    })?;
                if !(MIN_BITRATE_KBPS..=MAX_BITRATE_KBPS).contains(&kbps) {
                    return Err(HostError::InvalidOptionValue {
                        flag: "--bitrate-kbps",
                        detail: format!(
                            "expected {MIN_BITRATE_KBPS}..={MAX_BITRATE_KBPS}, got '{kbps}'"
                        ),
                    });
                }
                opts.bitrate_kbps = kbps;
            }
            "--no-pairing" => opts.require_pairing = false,
            "--no-tray" => opts.enable_tray = false,
            "--no-audio" => opts.enable_audio = false,
            "--gui" => opts.show_dashboard_on_start = true,
            "--minimized" => opts.show_dashboard_on_start = false,
            "--cleanup-staged" => {
                if iter.next().is_none() {
                    return Err(HostError::InvalidOptionValue {
                        flag: "--cleanup-staged",
                        detail: "missing value".to_owned(),
                    });
                }
            }
            other => return Err(HostError::UnknownArgument(other.to_owned())),
        }
    }

    Ok(opts)
}

fn parse_args<I, S>(args: I) -> Result<RunMode, HostError>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut iter = args.into_iter().skip(1).map(Into::into);
    match iter.next() {
        None => Ok(RunMode::Default),
        Some(arg) => match arg.to_str() {
            Some("--check") => match iter.next() {
                None => Ok(RunMode::Check),
                Some(extra) => Err(HostError::UnknownArgument(
                    extra.to_string_lossy().into_owned(),
                )),
            },
            Some("-h" | "--help") => match iter.next() {
                None => Ok(RunMode::Help),
                Some(extra) => Err(HostError::UnknownArgument(
                    extra.to_string_lossy().into_owned(),
                )),
            },
            Some("--encode-test") => match iter.next() {
                None => Ok(RunMode::EncodeTest),
                Some(extra) => Err(HostError::UnknownArgument(
                    extra.to_string_lossy().into_owned(),
                )),
            },
            Some("--serve") => Ok(RunMode::Serve(parse_serve_args(iter)?)),
            _ => Err(HostError::UnknownArgument(
                arg.to_string_lossy().into_owned(),
            )),
        },
    }
}

fn verify_packetizer_roundtrip() -> Result<usize, HostError> {
    let payload: Vec<u8> = (0..SELF_TEST_FRAME_LEN)
        .map(|idx| ((idx.wrapping_mul(29) ^ 0x5A) & 0xFF) as u8)
        .collect();

    let datagrams = packetize_frame(
        SELF_TEST_FRAME_ID,
        SELF_TEST_TIMESTAMP_US,
        MediaKind::Video,
        CodecId::H264,
        true,
        &payload,
    )?;

    let expected_fragments = SELF_TEST_FRAME_LEN.div_ceil(MAX_DATAGRAM_PAYLOAD);
    if datagrams.len() != expected_fragments {
        return Err(HostError::SelfTestMismatch("unexpected fragment count"));
    }

    let mut reassembler = FrameReassembler::default();
    let mut assembled = None;
    // Feed datagrams in reverse order so out-of-order reassembly is verified on the host.
    for datagram in datagrams.iter().rev() {
        if let Some(frame) = reassembler.push_datagram(datagram)? {
            if assembled.is_some() {
                return Err(HostError::SelfTestMismatch(
                    "reassembler emitted duplicate frames",
                ));
            }
            assembled = Some(frame);
        }
    }

    let frame = assembled.ok_or(HostError::SelfTestMismatch(
        "reassembler did not produce a complete frame",
    ))?;

    if frame.frame_id != SELF_TEST_FRAME_ID
        || frame.timestamp_us != SELF_TEST_TIMESTAMP_US
        || frame.media != MediaKind::Video
        || frame.codec != CodecId::H264
        || !frame.is_keyframe
        || frame.payload != payload
    {
        return Err(HostError::SelfTestMismatch(
            "reassembled frame metadata or payload mismatch",
        ));
    }

    if reassembler.pending_count() != 0 || reassembler.buffered_bytes() != 0 {
        return Err(HostError::SelfTestMismatch(
            "reassembler left pending frames or buffered bytes after completion",
        ));
    }

    Ok(datagrams.len())
}

fn build_synthetic_bgra(width: u32, height: u32, frame_idx: usize) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut buf = vec![0u8; w * h * 4];
    let shift = (frame_idx * 37) as u8;
    for y in 0..h {
        let g = ((y * 255) / h.max(1)) as u8;
        let row = &mut buf[y * w * 4..(y + 1) * w * 4];
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let r = (((x * 255) / w.max(1)) as u8).wrapping_add(shift);
            let b = shift.wrapping_mul(3);
            px[0] = b;
            px[1] = g;
            px[2] = r;
            px[3] = 255;
        }
    }
    buf
}

fn run_encode_test() -> Result<(), HostError> {
    init_dpi_awareness();
    let _timer_guard = HighResTimerGuard::activate();

    let mut capturer = match DxgiCapturer::new() {
        Ok(c) => Some(c),
        Err(err) => {
            tracing::warn!(
                error = %err,
                "DXGI capture unavailable; falling back to synthetic BGRA test frames"
            );
            None
        }
    };

    let mut nv12_frames: Vec<(u32, u32, Vec<u8>, f64)> = Vec::with_capacity(ENCODE_TEST_FRAMES);
    let mut used_gpu_vp = false;
    let mut capture_source = "synthetic";

    if let Some(ref mut cap) = capturer {
        let mut scratch = Vec::new();
        for attempt in 0..6 {
            if nv12_frames.len() >= ENCODE_TEST_FRAMES {
                break;
            }
            let t0 = Instant::now();
            match cap.capture_frame_nv12(250, 1920, 1080, &mut scratch) {
                Ok(Nv12CaptureOutcome::Frame {
                    width,
                    height,
                    used_gpu_vp: gpu_vp,
                }) => {
                    let cap_ms = t0.elapsed().as_secs_f64() * 1_000.0;
                    capture_source = if gpu_vp { "dxgi-gpu-nv12" } else { "dxgi-cpu-nv12" };
                    used_gpu_vp = gpu_vp;
                    if nv12_frames.is_empty()
                        || (width, height) == (nv12_frames[0].0, nv12_frames[0].1)
                    {
                        nv12_frames.push((width, height, scratch.clone(), cap_ms));
                    }
                }
                Ok(Nv12CaptureOutcome::Timeout) => {
                    // On an idle desktop after the first real DXGI frame, reuse it cleanly.
                    if let Some((w, h, data, _)) = nv12_frames.last().cloned() {
                        nv12_frames.push((w, h, data, 0.0));
                    } else if attempt == 5 {
                        tracing::warn!("DXGI timed out before first frame; using synthetic fallback");
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, "DXGI NV12 frame capture failed; using synthetic fallback");
                    break;
                }
            }
        }
    }

    let mut packets = Vec::new();
    let (encoder_codec, backend, dim_w, dim_h, input_frames);

    if !nv12_frames.is_empty() {
        let (first_w, first_h, _, _) = nv12_frames[0];
        let (enc_w, enc_h) = align_even_dimensions(first_w, first_h)
            .map_err(|e| HostError::EncodeTest(e.to_string()))?;

        let mut encoder = MfHardwareEncoder::new(CodecId::H264, enc_w, enc_h, 60, 8_000)
            .map_err(|e| HostError::EncodeTest(e.to_string()))?;
        backend = if encoder.is_hardware() {
            "hardware"
        } else {
            "software"
        };

        for (idx, (w, h, nv12, cap_ms)) in nv12_frames.iter().enumerate() {
            let ts_100ns = (idx as i64) * 166_667;
            let enc_t0 = Instant::now();
            let produced = encoder
                .encode_nv12(nv12, *w, *h, ts_100ns, idx == 0)
                .map_err(|e| HostError::EncodeTest(e.to_string()))?;
            let enc_ms = enc_t0.elapsed().as_secs_f64() * 1_000.0;
            tracing::info!(
                frame = idx,
                capture_ms = format_args!("{cap_ms:.2}"),
                encode_ms = format_args!("{enc_ms:.2}"),
                total_ms = format_args!("{:.2}", cap_ms + enc_ms),
                used_gpu_vp,
                packets = produced.len(),
                "encode-test frame timing"
            );
            packets.extend(produced);
        }
        let flushed = encoder
            .flush()
            .map_err(|e| HostError::EncodeTest(e.to_string()))?;
        packets.extend(flushed);

        encoder_codec = encoder.codec();
        (dim_w, dim_h) = encoder.dimensions();
        input_frames = nv12_frames.len();
    } else {
        capture_source = "synthetic";
        let w = 1280u32;
        let h = 720u32;
        let stride = (w as usize) * 4;
        let mut encoder = MfHardwareEncoder::new(CodecId::H264, w, h, 60, 8_000)
            .map_err(|e| HostError::EncodeTest(e.to_string()))?;
        backend = if encoder.is_hardware() {
            "hardware"
        } else {
            "software"
        };

        for idx in 0..ENCODE_TEST_FRAMES {
            let bgra = build_synthetic_bgra(w, h, idx);
            let ts_100ns = (idx as i64) * 166_667;
            let enc_t0 = Instant::now();
            let produced = encoder
                .encode_bgra(&bgra, w, h, stride, ts_100ns, idx == 0)
                .map_err(|e| HostError::EncodeTest(e.to_string()))?;
            let enc_ms = enc_t0.elapsed().as_secs_f64() * 1_000.0;
            tracing::info!(
                frame = idx,
                encode_ms = format_args!("{enc_ms:.2}"),
                packets = produced.len(),
                "encode-test synthetic frame timing"
            );
            packets.extend(produced);
        }
        let flushed = encoder
            .flush()
            .map_err(|e| HostError::EncodeTest(e.to_string()))?;
        packets.extend(flushed);

        encoder_codec = encoder.codec();
        (dim_w, dim_h) = encoder.dimensions();
        input_frames = ENCODE_TEST_FRAMES;
    }

    let total_bytes: usize = packets.iter().map(|p| p.data.len()).sum();
    let annexb_keyframe = packets
        .iter()
        .any(|p| detect_annexb_keyframe(encoder_codec, &p.data));
    let any_keyframe = annexb_keyframe || packets.iter().any(|p| p.is_keyframe);

    tracing::info!(
        backend,
        capture_source,
        used_gpu_vp,
        codec = ?encoder_codec,
        resolution = %format!("{dim_w}x{dim_h}"),
        input_frames,
        output_packets = packets.len(),
        total_bytes,
        annexb_keyframe,
        "velox-host encode smoke test complete"
    );

    if packets.is_empty() || total_bytes == 0 {
        return Err(HostError::EncodeTest(
            "encoder emitted zero compressed bytes".to_owned(),
        ));
    }
    if !any_keyframe {
        return Err(HostError::EncodeTest(
            "no H.264 Annex-B keyframe detected in encoded output".to_owned(),
        ));
    }

    Ok(())
}

fn is_dir_writable(dir: &std::path::Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".velox-write-probe-{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&probe)
    {
        Ok(file) => {
            drop(file);
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn select_writable_identity_dir(candidates: &[PathBuf]) -> Result<PathBuf, HostError> {
    for candidate in candidates {
        if is_dir_writable(candidate) {
            return Ok(candidate.clone());
        }
        tracing::warn!(
            path = %candidate.display(),
            "identity directory candidate is not writable; trying next fallback"
        );
    }
    Err(HostError::Runtime(
        "no writable host identity directory found (checked %APPDATA%\\Velox, %LOCALAPPDATA%\\Velox, and ./.velox-identity)"
            .to_owned(),
    ))
}

fn host_identity_dir() -> Result<PathBuf, HostError> {
    let mut candidates = Vec::with_capacity(3);
    if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
        candidates.push(PathBuf::from(appdata).join("Velox"));
    }
    if let Some(local_appdata) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        candidates.push(PathBuf::from(local_appdata).join("Velox"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join(".velox-identity"));
    }
    select_writable_identity_dir(&candidates)
}

fn probe_outbound_ipv4(target: &str) -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect(target).ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(v4) if !v4.is_unspecified() && !v4.is_loopback() => Some(v4),
        _ => None,
    }
}

fn is_tailscale_cgnat(v4: Ipv4Addr) -> bool {
    let [a, b, _, _] = v4.octets();
    a == 100 && (64..=127).contains(&b)
}

/// Discovers the local Tailscale overlay IPv4 (`100.64.0.0/10`) without transmitting packets.
pub(crate) fn discover_tailscale_ipv4() -> Option<String> {
    probe_outbound_ipv4("100.100.100.100:53")
        .filter(|&v4| is_tailscale_cgnat(v4))
        .map(|v4| v4.to_string())
}

/// Discovers local outbound LAN IPv4 address(es) without transmitting any packets.
pub(crate) fn discover_local_lan_ips() -> Vec<String> {
    let mut ips = Vec::new();
    for probe_target in ["192.0.2.1:80", "8.8.8.8:80", "10.255.255.255:1"] {
        if let Some(v4) = probe_outbound_ipv4(probe_target) {
            if is_tailscale_cgnat(v4) {
                continue;
            }
            let s = v4.to_string();
            if !ips.contains(&s) {
                ips.push(s);
            }
        }
    }
    if ips.is_empty() {
        ips.push(Ipv4Addr::LOCALHOST.to_string());
    }
    ips
}

const fn codec_to_u8(codec: CodecId) -> u8 {
    match codec {
        CodecId::H264 => 1,
        CodecId::Hevc => 2,
        CodecId::Opus => 1,
    }
}

const fn codec_from_u8(val: u8) -> CodecId {
    match val {
        2 => CodecId::Hevc,
        _ => CodecId::H264,
    }
}

struct EncodedVideoOut {
    codec: CodecId,
    timestamp_us: u32,
    is_keyframe: bool,
    data: Vec<u8>,
}

struct VideoPipelineState {
    shutdown: Arc<AtomicBool>,
    client_active: Arc<AtomicBool>,
    force_keyframe: Arc<AtomicBool>,
    target_bitrate_kbps: Arc<AtomicU32>,
    target_max_width: Arc<AtomicU32>,
    target_max_height: Arc<AtomicU32>,
    target_fps: Arc<AtomicU8>,
    active_codec: Arc<AtomicU8>,
    start_instant: Instant,
}

/// RAII guard activating 1ms Windows multimedia timer resolution only while a stream is active,
/// eliminating default 15.6ms `thread::sleep` jitter without burning idle laptop battery.
#[cfg(windows)]
struct HighResTimerGuard {
    period_ms: u32,
}

#[cfg(windows)]
impl HighResTimerGuard {
    fn activate() -> Self {
        use windows::Win32::Media::timeBeginPeriod;
        // SAFETY: Balanced symmetrically by `timeEndPeriod(1)` in `Drop` when return == 0.
        let ok = unsafe { timeBeginPeriod(1) } == 0;
        if !ok {
            tracing::debug!("timeBeginPeriod(1) returned non-zero");
        }
        Self {
            period_ms: if ok { 1 } else { 0 },
        }
    }
}

#[cfg(windows)]
impl Drop for HighResTimerGuard {
    fn drop(&mut self) {
        if self.period_ms != 0 {
            use windows::Win32::Media::timeEndPeriod;
            // SAFETY: Matches the successful `timeBeginPeriod(self.period_ms)` call.
            let _ = unsafe { timeEndPeriod(self.period_ms) };
        }
    }
}

#[cfg(not(windows))]
struct HighResTimerGuard;

#[cfg(not(windows))]
impl HighResTimerGuard {
    fn activate() -> Self {
        Self
    }
}

fn load_persistent_access_key(identity_dir: &std::path::Path) -> Option<String> {
    let path = identity_dir.join("access.key");
    let raw = std::fs::read_to_string(path).ok()?;
    normalize_persistent_access_key(Some(&raw))
}

fn save_persistent_access_key(
    identity_dir: &std::path::Path,
    key: Option<&str>,
) -> std::io::Result<Option<String>> {
    let path = identity_dir.join("access.key");
    match normalize_persistent_access_key(key) {
        Some(normalized) => {
            std::fs::create_dir_all(identity_dir)?;
            let tmp = identity_dir.join("access.key.tmp");
            std::fs::write(&tmp, normalized.as_bytes())?;
            if path.exists() {
                let _ = std::fs::remove_file(&path);
            }
            std::fs::rename(&tmp, &path)?;
            Ok(Some(normalized))
        }
        None => {
            if path.exists() {
                let _ = std::fs::remove_file(&path);
            }
            Ok(None)
        }
    }
}

#[cfg(windows)]
fn set_display_keep_awake(active: bool) {
    use windows::Win32::System::Power::{
        SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
    };
    let flags = if active {
        ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    // SAFETY: Standard Win32 power-state hint for the calling video thread.
    unsafe {
        let _ = SetThreadExecutionState(flags);
    }
}

#[cfg(not(windows))]
fn set_display_keep_awake(_active: bool) {}

fn run_video_pipeline_thread(
    state: VideoPipelineState,
    video_tx: mpsc::Sender<EncodedVideoOut>,
) {
    let mut capturer: Option<DxgiCapturer> = None;
    let mut encoder: Option<MfHardwareEncoder> = None;
    let mut applied_bitrate_kbps = state.target_bitrate_kbps.load(Ordering::Relaxed);
    let mut nv12_buf: Vec<u8> = Vec::new();
    let mut cached_nv12_dims: Option<(u32, u32)> = None;
    let mut cached_req_caps: (u32, u32) = (0, 0);
    let mut encoded_frame_seq: u64 = 0;
    let mut last_drop_keyframe_req: Option<Instant> = None;
    let mut keep_awake_active = false;
    let mut high_res_timer: Option<HighResTimerGuard> = None;

    while !state.shutdown.load(Ordering::Relaxed) {
        if !state.client_active.load(Ordering::Relaxed) {
            // Release GPU capture, encoder, and 1ms timer while idle for ~0% GPU & power usage.
            high_res_timer = None;
            if keep_awake_active {
                set_display_keep_awake(false);
                keep_awake_active = false;
            }
            if encoder.is_some() || capturer.is_some() {
                encoder = None;
                capturer = None;
                cached_nv12_dims = None;
                nv12_buf.clear();
                nv12_buf.shrink_to(0);
                encoded_frame_seq = 0;
                last_drop_keyframe_req = None;
                tracing::info!("no active client; paused DXGI capture and hardware encoder");
            }
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }

        if high_res_timer.is_none() {
            high_res_timer = Some(HighResTimerGuard::activate());
        }
        if !keep_awake_active {
            set_display_keep_awake(true);
            keep_awake_active = true;
        }

        let tick_start = Instant::now();
        let active_fps = state.target_fps.load(Ordering::Acquire).max(1);
        let frame_interval = Duration::from_nanos(1_000_000_000u64 / u64::from(active_fps));
        let synth_frame_dur_100ns = (10_000_000i64 / i64::from(active_fps)).max(1);
        let req_max_w = state.target_max_width.load(Ordering::Acquire);
        let req_max_h = state.target_max_height.load(Ordering::Acquire);
        if cached_req_caps != (req_max_w, req_max_h) {
            cached_nv12_dims = None;
            cached_req_caps = (req_max_w, req_max_h);
        }

        if capturer.is_none() {
            match DxgiCapturer::new() {
                Ok(cap) => {
                    tracing::info!("DXGI desktop duplication initialized");
                    capturer = Some(cap);
                }
                Err(err) => {
                    tracing::warn!(error = %err, "DXGI capture init failed; retrying in 500ms");
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
            }
        }

        let Some(ref mut cap) = capturer else {
            continue;
        };

        let capture_res =
            cap.capture_frame_nv12(DXGI_CAPTURE_TIMEOUT_MS, req_max_w, req_max_h, &mut nv12_buf);
        match capture_res {
            Ok(Nv12CaptureOutcome::Frame { width, height, .. }) => {
                cached_nv12_dims = Some((width, height));
                encode_and_dispatch_nv12(
                    &state,
                    &mut encoder,
                    &mut applied_bitrate_kbps,
                    &mut encoded_frame_seq,
                    &mut last_drop_keyframe_req,
                    active_fps,
                    synth_frame_dur_100ns,
                    width,
                    height,
                    &nv12_buf,
                    &video_tx,
                );
            }
            Ok(Nv12CaptureOutcome::Timeout) => {
                // If a client just joined or requested a keyframe while the desktop is static,
                // re-encode the cached NV12 frame (only when matching current client caps).
                if state.force_keyframe.load(Ordering::Acquire) {
                    if let Some((w, h)) = cached_nv12_dims {
                        encode_and_dispatch_nv12(
                            &state,
                            &mut encoder,
                            &mut applied_bitrate_kbps,
                            &mut encoded_frame_seq,
                            &mut last_drop_keyframe_req,
                            active_fps,
                            synth_frame_dur_100ns,
                            w,
                            h,
                            &nv12_buf,
                            &video_tx,
                        );
                    } else {
                        continue;
                    }
                } else {
                    // Do not sleep blindly after an idle DXGI timeout; re-entering AcquireNextFrame
                    // immediately wakes on the next DWM frame with zero extra idle-to-active latency.
                    continue;
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "DXGI capture error; resetting capturer");
                capturer = None;
                cached_nv12_dims = None;
                std::thread::sleep(Duration::from_millis(250));
                continue;
            }
        }

        let elapsed = tick_start.elapsed();
        if elapsed < frame_interval {
            std::thread::sleep(frame_interval - elapsed);
        }
    }

    drop(high_res_timer);
    if keep_awake_active {
        set_display_keep_awake(false);
    }
    // Explicitly drop encoder before capturer on thread shutdown.
    drop(encoder);
    drop(capturer);
}

#[allow(clippy::too_many_arguments)]
fn encode_and_dispatch_nv12(
    state: &VideoPipelineState,
    encoder: &mut Option<MfHardwareEncoder>,
    applied_bitrate_kbps: &mut u32,
    encoded_frame_seq: &mut u64,
    last_drop_keyframe_req: &mut Option<Instant>,
    active_fps: u8,
    synth_frame_dur_100ns: i64,
    width: u32,
    height: u32,
    nv12: &[u8],
    video_tx: &mpsc::Sender<EncodedVideoOut>,
) {
    let Ok((even_w, even_h)) = align_even_dimensions(width, height) else {
        return;
    };

    let desired_codec = codec_from_u8(state.active_codec.load(Ordering::Acquire));
    let desired_bitrate = state.target_bitrate_kbps.load(Ordering::Relaxed);

    let needs_reinit = match encoder.as_ref() {
        Some(enc) => {
            enc.codec() != desired_codec
                || enc.dimensions() != (even_w, even_h)
                || enc.fps() != u32::from(active_fps)
        }
        None => true,
    };

    let mut fresh_encoder = false;
    if needs_reinit {
        *encoder = None;
        let init_res =
            MfHardwareEncoder::new(desired_codec, even_w, even_h, active_fps, desired_bitrate)
                .or_else(|hevc_err| {
                    if desired_codec == CodecId::Hevc {
                        tracing::warn!(
                            error = %hevc_err,
                            resolution = %format!("{even_w}x{even_h}"),
                            "HEVC Media Foundation encoder initialization failed; falling back to H.264"
                        );
                        state
                            .active_codec
                            .store(codec_to_u8(CodecId::H264), Ordering::Release);
                        MfHardwareEncoder::new(
                            CodecId::H264,
                            even_w,
                            even_h,
                            active_fps,
                            desired_bitrate,
                        )
                    } else {
                        Err(hevc_err)
                    }
                });

        match init_res {
            Ok(enc) => {
                let backend = if enc.is_hardware() {
                    "hardware"
                } else {
                    "software"
                };
                tracing::info!(
                    backend,
                    codec = ?enc.codec(),
                    resolution = %format!("{even_w}x{even_h}"),
                    fps = active_fps,
                    bitrate_kbps = desired_bitrate,
                    "Media Foundation video encoder started"
                );
                *applied_bitrate_kbps = desired_bitrate;
                *encoder = Some(enc);
                fresh_encoder = true;
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to initialize Media Foundation encoder");
                std::thread::sleep(Duration::from_millis(500));
                return;
            }
        }
    }

    let Some(ref mut enc) = encoder else {
        return;
    };

    if desired_bitrate != *applied_bitrate_kbps {
        enc.set_bitrate_kbps(desired_bitrate);
        *applied_bitrate_kbps = desired_bitrate;
        tracing::debug!(bitrate_kbps = desired_bitrate, "updated encoder target bitrate");
    }

    let force_kf = fresh_encoder || state.force_keyframe.swap(false, Ordering::AcqRel);
    // Feed steady synthetic monotonic timestamps to NVENC so static-to-moving idle gaps never
    // cause VBV rate-control QP pumping / brightness flashes, while tagging wire packets with
    // real wall-clock microseconds for accurate playback timing.
    let synth_ts_100ns = (*encoded_frame_seq as i64).saturating_mul(synth_frame_dur_100ns);
    *encoded_frame_seq = encoded_frame_seq.wrapping_add(1);
    let wire_ts_us = (state.start_instant.elapsed().as_micros() & 0xFFFF_FFFF) as u32;

    match enc.encode_nv12(nv12, even_w, even_h, synth_ts_100ns, force_kf) {
        Ok(packets) => {
            for pkt in packets {
                if pkt.data.is_empty() {
                    continue;
                }
                tracing::trace!(
                    encoder_pts_100ns = pkt.timestamp_100ns,
                    wire_ts_us,
                    is_keyframe = pkt.is_keyframe,
                    bytes = pkt.data.len(),
                    "dispatched encoded video packet"
                );
                let item = EncodedVideoOut {
                    codec: enc.codec(),
                    timestamp_us: wire_ts_us,
                    is_keyframe: pkt.is_keyframe,
                    data: pkt.data,
                };
                if video_tx.try_send(item).is_err() {
                    // Drop congested frame instead of queuing latency; throttle recovery keyframes
                    // to avoid keyframe storms during sustained backpressure.
                    let can_request = last_drop_keyframe_req
                        .is_none_or(|prev| prev.elapsed() >= DROP_KEYFRAME_COOLDOWN);
                    if can_request {
                        *last_drop_keyframe_req = Some(Instant::now());
                        state.force_keyframe.store(true, Ordering::Release);
                    }
                }
            }
        }
        Err(err) => {
            tracing::warn!(error = %err, "frame encode failed; resetting encoder");
            *encoder = None;
            *encoded_frame_seq = 0;
            state.force_keyframe.store(true, Ordering::Release);
        }
    }
}

fn run_serve(opts: ServeOptions) -> Result<(), HostError> {
    init_dpi_awareness();
    let caps = probe_capabilities();

    let id_dir = host_identity_dir()?;
    let identity = HostIdentity::load_or_generate(&id_dir)
        .map_err(|e| HostError::Runtime(format!("identity load/generate failed: {e}")))?;

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| HostError::Runtime(format!("tokio runtime build failed: {e}")))?;

    rt.block_on(async move {
        let (width, height) = if caps.has_valid_display() {
            (
                u16::try_from(caps.primary_width).unwrap_or(1920),
                u16::try_from(caps.primary_height).unwrap_or(1080),
            )
        } else {
            (1920, 1080)
        };

        let host_cfg = HostSessionConfig {
            host_platform: PlatformKind::Windows,
            capabilities: DeviceCapabilities {
                supports_touch: true,
                supports_mouse_keyboard: true,
                supports_clipboard: true,
            },
            default_codec: opts.codec,
            width,
            height,
            fps: opts.fps,
            require_pairing_code: opts.require_pairing,
        };

        let bind_addr = SocketAddr::from(([0, 0, 0, 0], opts.port));
        let (server, mut event_rx) = QuicHostServer::bind(bind_addr, identity, host_cfg)
            .map_err(|e| HostError::Runtime(format!("QUIC server bind failed: {e}")))?;
        let server = Arc::new(server);

        let initial_access_key = load_persistent_access_key(&id_dir);
        if let Some(ref key) = initial_access_key {
            server.set_persistent_access_key(Some(key));
        }

        let lan_ips = discover_local_lan_ips();
        let primary_lan_ip = lan_ips
            .first()
            .cloned()
            .unwrap_or_else(|| Ipv4Addr::LOCALHOST.to_string());
        let pairing_uri = server
            .pairing_uri(&primary_lan_ip)
            .map_err(|e| HostError::Runtime(format!("pairing URI generation failed: {e}")))?;
        let tailscale_ip = discover_tailscale_ipv4();
        let tailscale_uri = tailscale_ip
            .as_deref()
            .and_then(|ip| server.pairing_uri(ip).ok());

        let elevated = is_current_process_elevated();
        tracing::info!(
            app_version = updater::APP_VERSION,
            version = CORE_VERSION,
            protocol = PROTOCOL_VERSION,
            bind_addr = %server.local_addr(),
            lan_ips = %lan_ips.join(", "),
            tailscale_ip = %tailscale_ip.as_deref().unwrap_or("none"),
            cert_sha256 = %server.cert_sha256(),
            pairing_code = %server.pairing_code(),
            pairing_uri = %pairing_uri,
            codec = ?opts.codec,
            resolution = %format!("{width}x{height}"),
            fps = opts.fps,
            bitrate_kbps = opts.bitrate_kbps,
            require_pairing = opts.require_pairing,
            has_persistent_access_key = server.has_persistent_access_key(),
            elevated,
            "Velox Windows Host listening"
        );
        if !elevated {
            tracing::warn!(
                "velox-host is running without Administrator privileges: Windows UIPI will block mouse/keyboard input whenever an Administrator window is in the foreground (run scripts/install-host-elevated.ps1 once to enable elevated host mode)"
            );
        }

        let shutdown = Arc::new(AtomicBool::new(false));
        let client_active = Arc::new(AtomicBool::new(false));
        let force_keyframe = Arc::new(AtomicBool::new(true));
        let target_bitrate_kbps = Arc::new(AtomicU32::new(opts.bitrate_kbps));
        let target_max_width = Arc::new(AtomicU32::new(0));
        let target_max_height = Arc::new(AtomicU32::new(0));
        let target_fps = Arc::new(AtomicU8::new(opts.fps.max(1)));
        let active_codec = Arc::new(AtomicU8::new(codec_to_u8(opts.codec)));
        let start_instant = Instant::now();

        let server_for_key = Arc::clone(&server);
        let id_dir_for_key = id_dir.clone();
        let on_access_key_saved: Arc<dyn Fn(Option<String>) -> Result<bool, String> + Send + Sync> =
            Arc::new(move |raw| match save_persistent_access_key(&id_dir_for_key, raw.as_deref()) {
                Ok(saved) => {
                    let active = server_for_key.set_persistent_access_key(saved.as_deref());
                    Ok(active)
                }
                Err(err) => Err(err.to_string()),
            });

        let host_name = std::env::var("COMPUTERNAME")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Velox-PC".to_owned());

        let discovery_handle = start_discovery_responder(DiscoveryConfig {
            host_name,
            lan_ip: primary_lan_ip.clone(),
            tailscale_ip: tailscale_ip.clone(),
            port: server.local_addr().port(),
            shutdown: Arc::clone(&shutdown),
        });

        let update_server_handle =
            updater::start_update_server(id_dir.join("updates"), Arc::clone(&shutdown));

        let tray_handle = if opts.enable_tray {
            start_tray(TrayConfig {
                pairing_uri: pairing_uri.clone(),
                tailscale_uri,
                lan_ip: primary_lan_ip,
                tailscale_ip,
                port: server.local_addr().port(),
                pairing_code: server.pairing_code().to_owned(),
                resolution: format!("{width}x{height}"),
                fps: opts.fps,
                elevated,
                show_on_start: opts.show_dashboard_on_start,
                config_dir: id_dir.clone(),
                initial_access_key,
                on_access_key_saved: Some(on_access_key_saved),
                shutdown: Arc::clone(&shutdown),
            })
        } else {
            None
        };

        // Audio loopback capture -> QUIC audio datagrams.
        let (audio_tx, mut audio_rx) = mpsc::channel::<AudioPacket>(16);
        let wasapi_handle = if opts.enable_audio {
            match start_wasapi_loopback(
                audio_tx,
                Arc::clone(&shutdown),
                Arc::clone(&client_active),
                start_instant,
            ) {
                Ok(handle) => Some(handle),
                Err(err) => {
                    tracing::warn!(error = %err, "WASAPI audio thread failed to start");
                    None
                }
            }
        } else {
            drop(audio_tx);
            None
        };

        let audio_server = Arc::clone(&server);
        let audio_task = tokio::spawn(async move {
            let mut audio_frame_id = 1u32;
            while let Some(pkt) = audio_rx.recv().await {
                if !audio_server.has_client().await {
                    continue;
                }
                if let Err(err) = audio_server
                    .send_media_frame(
                        audio_frame_id,
                        pkt.timestamp_us,
                        MediaKind::Audio,
                        CodecId::Opus,
                        false,
                        &pkt.opus,
                    )
                    .await
                {
                    tracing::warn!(
                        frame_id = audio_frame_id,
                        bytes = pkt.opus.len(),
                        error = %err,
                        "failed to send audio media frame"
                    );
                }
                audio_frame_id = audio_frame_id.wrapping_add(1).max(1);
            }
        });

        // Video capture + hardware encode -> QUIC video transport (capacity 2 = ultra-low latency).
        let (video_tx, mut video_rx) = mpsc::channel::<EncodedVideoOut>(2);
        let video_state = VideoPipelineState {
            shutdown: Arc::clone(&shutdown),
            client_active: Arc::clone(&client_active),
            force_keyframe: Arc::clone(&force_keyframe),
            target_bitrate_kbps: Arc::clone(&target_bitrate_kbps),
            target_max_width: Arc::clone(&target_max_width),
            target_max_height: Arc::clone(&target_max_height),
            target_fps: Arc::clone(&target_fps),
            active_codec: Arc::clone(&active_codec),
            start_instant,
        };
        let video_thread = std::thread::Builder::new()
            .name("velox-video".to_owned())
            .spawn(move || run_video_pipeline_thread(video_state, video_tx))
            .map_err(|e| HostError::Runtime(format!("failed to spawn video thread: {e}")))?;

        let video_server = Arc::clone(&server);
        let video_force_kf = Arc::clone(&force_keyframe);
        let video_task = tokio::spawn(async move {
            let mut video_frame_id = 1u32;
            while let Some(frame) = video_rx.recv().await {
                if !video_server.has_client().await {
                    continue;
                }
                if let Err(err) = video_server
                    .send_media_frame(
                        video_frame_id,
                        frame.timestamp_us,
                        MediaKind::Video,
                        frame.codec,
                        frame.is_keyframe,
                        &frame.data,
                    )
                    .await
                {
                    tracing::warn!(
                        frame_id = video_frame_id,
                        codec = ?frame.codec,
                        is_keyframe = frame.is_keyframe,
                        bytes = frame.data.len(),
                        error = %err,
                        "failed to send video media frame; requesting recovery keyframe"
                    );
                    video_force_kf.store(true, Ordering::Release);
                }
                video_frame_id = video_frame_id.wrapping_add(1).max(1);
            }
        });

        // Bidirectional clipboard sync monitor with anti-loop hash tracking.
        let clipboard_tracker = Arc::new(Mutex::new(ClipboardSyncTracker::new()));
        let clip_server = Arc::clone(&server);
        let clip_shutdown = Arc::clone(&shutdown);
        let clip_tracker = Arc::clone(&clipboard_tracker);
        let clipboard_task = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(400));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                if clip_shutdown.load(Ordering::Relaxed) {
                    break;
                }
                if !clip_server.has_client().await {
                    continue;
                }
                let tracker_for_poll = Arc::clone(&clip_tracker);
                let polled = tokio::task::spawn_blocking(move || {
                    tracker_for_poll
                        .lock()
                        .ok()
                        .and_then(|mut guard| guard.poll_local_change())
                })
                .await
                .ok()
                .flatten();

                if let Some(payload) = polled {
                    if let Err(err) = clip_server.send_clipboard(payload).await {
                        tracing::warn!(error = %err, "failed to send clipboard payload");
                    }
                }
            }
        });

        // Main event & shutdown coordination loop.
        let mut shutdown_poll = tokio::time::interval(Duration::from_millis(100));
        shutdown_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let ctrl_c = tokio::signal::ctrl_c();
        tokio::pin!(ctrl_c);

        loop {
            tokio::select! {
                _ = &mut ctrl_c => {
                    tracing::info!("Ctrl+C received; shutting down Velox Host");
                    shutdown.store(true, Ordering::SeqCst);
                    break;
                }
                _ = shutdown_poll.tick() => {
                    if shutdown.load(Ordering::Relaxed) {
                        tracing::info!("shutdown signal received; stopping Velox Host");
                        break;
                    }
                }
                maybe_event = event_rx.recv() => {
                    let Some(event) = maybe_event else {
                        break;
                    };
                    match event {
                        HostEvent::ClientConnected(peer) => {
                            let chosen = match peer.preferred_codec {
                                CodecId::H264 | CodecId::Hevc => peer.preferred_codec,
                                CodecId::Opus => opts.codec,
                            };
                            let req_max_w = u32::from(peer.max_width);
                            let req_max_h = u32::from(peer.max_height);
                            let host_max_fps = opts.fps.max(1);
                            let min_fps = 15u8.min(host_max_fps);
                            let negotiated_fps = if peer.max_fps == 0 {
                                host_max_fps
                            } else {
                                peer.max_fps.clamp(min_fps, host_max_fps)
                            };
                            let (stream_w, stream_h) = compute_target_stream_dims(
                                u32::from(width),
                                u32::from(height),
                                req_max_w,
                                req_max_h,
                            );
                            tracing::info!(
                                client_name = %peer.client_name,
                                client_platform = ?peer.client_platform,
                                remote_addr = %peer.remote_addr,
                                codec = ?chosen,
                                requested_max = %format!("{req_max_w}x{req_max_h}@{negotiated_fps}fps"),
                                stream_target = %format!("{stream_w}x{stream_h}@{negotiated_fps}fps"),
                                "client connected; activating stream"
                            );
                            let initial_kbps = if stream_w <= 1280 {
                                2_500
                            } else if stream_w <= 1920 {
                                8_000
                            } else {
                                opts.bitrate_kbps
                            }
                            .clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS);
                            target_max_width.store(req_max_w, Ordering::Release);
                            target_max_height.store(req_max_h, Ordering::Release);
                            target_fps.store(negotiated_fps, Ordering::Release);
                            target_bitrate_kbps.store(initial_kbps, Ordering::Release);
                            active_codec.store(codec_to_u8(chosen), Ordering::Release);
                            force_keyframe.store(true, Ordering::Release);
                            client_active.store(true, Ordering::SeqCst);
                            if let Some(ref tray) = tray_handle {
                                tray.set_connected_client(Some(format!(
                                    "{} ({})",
                                    peer.client_name,
                                    peer.remote_addr.ip()
                                )));
                            }
                        }
                        HostEvent::Input(ev) => {
                            inject_input(&ev);
                        }
                        HostEvent::KeyframeRequested => {
                            tracing::debug!("keyframe requested by client");
                            force_keyframe.store(true, Ordering::Release);
                        }
                        HostEvent::BitrateHint { target_kbps } => {
                            let clamped = target_kbps.clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS);
                            target_bitrate_kbps.store(clamped, Ordering::Relaxed);
                        }
                        HostEvent::ClipboardReceived(payload) => {
                            let tracker_ref = Arc::clone(&clipboard_tracker);
                            let _ = tokio::task::spawn_blocking(move || {
                                if let Ok(mut guard) = tracker_ref.lock() {
                                    guard.apply_remote(&payload);
                                }
                            })
                            .await;
                        }
                        HostEvent::ClientDisconnected { reason } => {
                            tracing::info!(reason = %reason, "client disconnected");
                            if !server.has_client().await {
                                client_active.store(false, Ordering::SeqCst);
                                target_max_width.store(0, Ordering::Release);
                                target_max_height.store(0, Ordering::Release);
                                target_fps.store(opts.fps.max(1), Ordering::Release);
                                target_bitrate_kbps.store(opts.bitrate_kbps, Ordering::Relaxed);
                                if let Some(ref tray) = tray_handle {
                                    tray.set_connected_client(None);
                                }
                            }
                        }
                    }
                }
            }
        }

        // Graceful shutdown order: stop network, stop background tasks, join OS threads.
        shutdown.store(true, Ordering::SeqCst);
        client_active.store(false, Ordering::SeqCst);
        server.shutdown().await;

        clipboard_task.abort();
        audio_task.abort();
        video_task.abort();

        if let Some(discovery) = discovery_handle {
            discovery.stop();
        }
        if let Some(update_server) = update_server_handle {
            update_server.stop();
        }
        if let Some(tray) = tray_handle {
            tray.stop();
        }
        if let Some(wasapi) = wasapi_handle {
            wasapi.stop();
        }
        let _ = video_thread.join();

        tracing::info!("Velox Host exited cleanly");
        Ok(())
    })
}

fn try_dispatch_embedded_viewer() -> Option<ExitCode> {
    let mut raw = std::env::args_os();
    let argv0 = raw.next().unwrap_or_else(|| OsString::from("velox-client"));
    let first = raw.next()?;
    if first.to_str() != Some("--viewer") {
        return None;
    }
    let mut forwarded = vec![argv0];
    forwarded.extend(raw);
    Some(velox_client_windows::run_cli_from_args(forwarded))
}

pub fn run_cli() -> ExitCode {
    let cli_args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if let Some(code) = updater::run_apply_update_cli(&cli_args) {
        return code;
    }
    if let Some(code) = try_dispatch_embedded_viewer() {
        return code;
    }
    init_tracing();
    updater::cleanup_staged_updater_if_requested(&cli_args);

    let argv0 = std::env::args_os()
        .next()
        .unwrap_or_else(|| OsString::from("velox-host"));
    let mut sanitized_args = vec![argv0];
    sanitized_args.extend(updater::strip_cleanup_staged_args(&cli_args));

    let mode = match parse_args(sanitized_args) {
        Ok(mode) => mode,
        Err(err) => {
            tracing::error!(error = %err, "invalid command-line arguments");
            return ExitCode::FAILURE;
        }
    };

    match mode {
        RunMode::Help => {
            print_usage();
            ExitCode::SUCCESS
        }
        RunMode::EncodeTest => match run_encode_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                tracing::error!(error = %err, "velox-host encode smoke test failed");
                ExitCode::FAILURE
            }
        },
        RunMode::Serve(opts) => match run_serve(opts) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                tracing::error!(error = %err, "velox-host server error");
                ExitCode::FAILURE
            }
        },
        RunMode::Default | RunMode::Check => {
            init_dpi_awareness();
            let caps = probe_capabilities();
            let resolution = format!("{}x{}", caps.primary_width, caps.primary_height);

            match verify_packetizer_roundtrip() {
                Ok(fragments) => {
                    tracing::info!(
                        mode = mode.as_str(),
                        version = CORE_VERSION,
                        protocol = PROTOCOL_VERSION,
                        default_port = DEFAULT_PORT,
                        resolution = %resolution,
                        display_ready = caps.has_valid_display(),
                        nvenc_ready = caps.nvenc_dll_available,
                        self_test = "ok",
                        fragments,
                        "velox-host ready"
                    );
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    tracing::error!(
                        mode = mode.as_str(),
                        version = CORE_VERSION,
                        protocol = PROTOCOL_VERSION,
                        default_port = DEFAULT_PORT,
                        resolution = %resolution,
                        display_ready = caps.has_valid_display(),
                        nvenc_ready = caps.nvenc_dll_available,
                        self_test = "failed",
                        error = %err,
                        "velox-host self-test failed"
                    );
                    ExitCode::FAILURE
                }
            }
        }
    }
}

/// Entry point for the native Windows desktop GUI application (`Velox.exe`).
/// If Velox is already running in the tray (even elevated), focuses the existing window and exits.
pub fn run_gui_app() -> ExitCode {
    let raw_args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if let Some(code) = updater::run_apply_update_cli(&raw_args) {
        return code;
    }
    if let Some(code) = try_dispatch_embedded_viewer() {
        return code;
    }
    init_tracing();
    init_dpi_awareness();
    updater::cleanup_staged_updater_if_requested(&raw_args);

    let starts_minimized = raw_args
        .iter()
        .any(|a| a.to_str() == Some("--minimized"));

    if !starts_minimized && activate_existing_dashboard() {
        return ExitCode::SUCCESS;
    }

    let sanitized_gui_args = updater::strip_cleanup_staged_args(&raw_args);
    let mut opts = match parse_serve_args(
        sanitized_gui_args
            .into_iter()
            .filter(|a| a.to_str() != Some("--serve")),
    ) {
        Ok(o) => o,
        Err(err) => {
            tracing::error!(error = %err, "invalid arguments for Velox.exe");
            return ExitCode::FAILURE;
        }
    };
    opts.enable_tray = true;
    opts.show_dashboard_on_start = !starts_minimized;

    match run_serve(opts) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!(error = %err, "Velox desktop app error");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packetizer_roundtrip_self_test_passes() {
        let fragments =
            verify_packetizer_roundtrip().expect("4096-byte out-of-order roundtrip succeeds");
        assert!(
            fragments > 1,
            "self-test must span multiple fragments to verify out-of-order reassembly"
        );
        assert_eq!(fragments, SELF_TEST_FRAME_LEN.div_ceil(MAX_DATAGRAM_PAYLOAD));
    }

    #[test]
    fn parse_args_handles_default_check_help_and_invalid() {
        let default_mode = parse_args(["velox-host"]).expect("default args");
        assert_eq!(default_mode, RunMode::Default);

        let check_mode = parse_args(["velox-host", "--check"]).expect("--check arg");
        assert_eq!(check_mode, RunMode::Check);

        let short_help = parse_args(["velox-host", "-h"]).expect("-h arg");
        assert_eq!(short_help, RunMode::Help);

        let long_help = parse_args(["velox-host", "--help"]).expect("--help arg");
        assert_eq!(long_help, RunMode::Help);

        let enc_mode = parse_args(["velox-host", "--encode-test"]).expect("--encode-test arg");
        assert_eq!(enc_mode, RunMode::EncodeTest);

        assert!(matches!(
            parse_args(["velox-host", "--unknown"]),
            Err(HostError::UnknownArgument(_))
        ));
        assert!(matches!(
            parse_args(["velox-host", "--check", "extra"]),
            Err(HostError::UnknownArgument(_))
        ));
        assert!(matches!(
            parse_args(["velox-host", "--help", "extra"]),
            Err(HostError::UnknownArgument(_))
        ));
        assert!(matches!(
            parse_args(["velox-host", "--encode-test", "extra"]),
            Err(HostError::UnknownArgument(_))
        ));
    }

    #[test]
    fn parse_args_handles_serve_options_and_validation() {
        let default_serve = parse_args(["velox-host", "--serve"]).expect("default serve");
        assert_eq!(default_serve, RunMode::Serve(ServeOptions::default()));

        let custom_serve = parse_args([
            "velox-host",
            "--serve",
            "--port",
            "50000",
            "--codec",
            "hevc",
            "--fps",
            "120",
            "--bitrate-kbps",
            "25000",
            "--no-pairing",
            "--no-tray",
            "--no-audio",
        ])
        .expect("custom serve");
        assert_eq!(
            custom_serve,
            RunMode::Serve(ServeOptions {
                port: 50_000,
                codec: CodecId::Hevc,
                fps: 120,
                bitrate_kbps: 25_000,
                require_pairing: false,
                enable_tray: false,
                enable_audio: false,
                show_dashboard_on_start: false,
            })
        );

        assert!(matches!(
            parse_args(["velox-host", "--serve", "--port", "0"]),
            Err(HostError::InvalidOptionValue { flag: "--port", .. })
        ));
        assert!(matches!(
            parse_args(["velox-host", "--serve", "--codec", "vp9"]),
            Err(HostError::InvalidOptionValue {
                flag: "--codec",
                ..
            })
        ));
        assert!(matches!(
            parse_args(["velox-host", "--serve", "--fps", "0"]),
            Err(HostError::InvalidOptionValue { flag: "--fps", .. })
        ));
        assert!(matches!(
            parse_args(["velox-host", "--serve", "--bitrate-kbps", "50"]),
            Err(HostError::InvalidOptionValue {
                flag: "--bitrate-kbps",
                ..
            })
        ));
        assert!(matches!(
            parse_args(["velox-host", "--serve", "--port"]),
            Err(HostError::InvalidOptionValue { flag: "--port", .. })
        ));
        assert_eq!(
            parse_args([
                "velox-host",
                "--serve",
                "--cleanup-staged",
                "C:\\Temp\\Velox-staged.exe",
            ])
            .expect("cleanup-staged serve arg"),
            RunMode::Serve(ServeOptions::default())
        );
        assert!(matches!(
            parse_args(["velox-host", "--serve", "--cleanup-staged"]),
            Err(HostError::InvalidOptionValue {
                flag: "--cleanup-staged",
                ..
            })
        ));

        let stripped_cli = updater::strip_cleanup_staged_args(&[
            OsString::from("--check"),
            OsString::from("--cleanup-staged"),
            OsString::from("C:\\Velox\\Velox-staged.exe"),
        ]);
        let mut argv = vec![OsString::from("velox-host")];
        argv.extend(stripped_cli);
        assert_eq!(parse_args(argv).expect("check after strip"), RunMode::Check);
    }

    #[cfg(windows)]
    #[test]
    fn parse_args_handles_invalid_utf16_without_panicking() {
        use std::os::windows::ffi::OsStringExt;

        let invalid_utf16 = OsString::from_wide(&[0xD800]);
        let err = parse_args([OsString::from("velox-host"), invalid_utf16])
            .expect_err("invalid UTF-16 arg should return UnknownArgument error");
        assert!(matches!(err, HostError::UnknownArgument(_)));

        let invalid_opt = OsString::from_wide(&[0xD800]);
        let err2 = parse_args([
            OsString::from("velox-host"),
            OsString::from("--serve"),
            OsString::from("--port"),
            invalid_opt,
        ])
        .expect_err("invalid UTF-16 option value should return InvalidOptionValue");
        assert!(matches!(
            err2,
            HostError::InvalidOptionValue { flag: "--port", .. }
        ));
    }

    #[test]
    fn select_writable_identity_dir_rejects_empty_and_unwritable_candidates() {
        assert!(matches!(
            select_writable_identity_dir(&[]),
            Err(HostError::Runtime(_))
        ));

        let impossible = PathBuf::from("nonexistent\0invalid");
        assert!(matches!(
            select_writable_identity_dir(&[impossible]),
            Err(HostError::Runtime(_))
        ));
    }
}
