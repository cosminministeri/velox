use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

use thiserror::Error;
use tokio::sync::mpsc;
use velox_core::audio::AUDIO_SAMPLE_RATE;

/// Encoded 20 ms 48 kHz stereo Opus audio frame captured from WASAPI loopback.
#[derive(Debug, Clone)]
pub struct AudioPacket {
    pub timestamp_us: u32,
    pub opus: Vec<u8>,
}

#[derive(Debug, Error)]
pub enum AudioCaptureError {
    #[error("failed to spawn WASAPI audio thread: {0}")]
    ThreadSpawn(#[from] std::io::Error),
}

/// Handle to the background WASAPI loopback capture thread; stops cleanly on `stop()` or `Drop`.
pub struct WasapiHandle {
    stop_flag: Arc<AtomicBool>,
    self_pid_excluded: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl WasapiHandle {
    /// Returns `true` when Windows 10 2004+ Process Loopback Exclusion is currently excluding
    /// Velox's own PID from loopback capture so `HostMicRenderer` cannot cause acoustic Larsen feedback.
    #[allow(dead_code)]
    pub fn is_self_pid_excluded(&self) -> bool {
        self.self_pid_excluded.load(Ordering::Acquire)
    }

    /// Returns a shared atomic flag reflecting whether Velox's own PID is currently excluded from
    /// WASAPI loopback capture.
    #[allow(dead_code)]
    pub fn self_pid_excluded_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.self_pid_excluded)
    }

    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        self.self_pid_excluded.store(false, Ordering::Release);
    }
}

impl Drop for WasapiHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RawSampleFormat {
    Float32,
    Int16,
}

#[inline]
fn f32_to_i16(sample: f32) -> i16 {
    let clamped = sample.clamp(-1.0, 1.0);
    (clamped * 32_767.0).round() as i16
}

/// Stateful linear resampler converting arbitrary input sample rates to 48 kHz stereo i16.
pub(crate) struct StereoLinearResampler {
    src_rate: u32,
    phase: f64,
}

impl StereoLinearResampler {
    pub(crate) fn new(src_rate: u32) -> Self {
        Self {
            src_rate: src_rate.max(1),
            phase: 0.0,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.phase = 0.0;
    }

    /// Converts raw interleaved Float32 or Int16 audio (`channels >= 1`) into 48 kHz stereo i16.
    pub(crate) fn push_raw(
        &mut self,
        raw: &[u8],
        frames: usize,
        channels: usize,
        format: RawSampleFormat,
        silent: bool,
        out_i16: &mut Vec<i16>,
    ) {
        if frames == 0 || channels == 0 {
            return;
        }

        // Fast path: 48 kHz silence or direct copy with no resampling drift.
        if silent {
            if self.src_rate == AUDIO_SAMPLE_RATE {
                out_i16.resize(out_i16.len() + frames * 2, 0);
                return;
            }
            let ratio = f64::from(self.src_rate) / f64::from(AUDIO_SAMPLE_RATE);
            let mut pos = self.phase;
            let end = frames as f64;
            while pos < end {
                out_i16.push(0);
                out_i16.push(0);
                pos += ratio;
            }
            self.phase = (pos - end).max(0.0);
            return;
        }

        let bytes_per_sample = match format {
            RawSampleFormat::Float32 => 4usize,
            RawSampleFormat::Int16 => 2usize,
        };
        let frame_stride = channels * bytes_per_sample;
        let usable_frames = frames.min(raw.len() / frame_stride);
        if usable_frames == 0 {
            return;
        }

        let read_stereo_f32 = |frame_idx: usize| -> [f32; 2] {
            let base = frame_idx * frame_stride;
            match format {
                RawSampleFormat::Float32 => {
                    let l = f32::from_le_bytes([
                        raw[base],
                        raw[base + 1],
                        raw[base + 2],
                        raw[base + 3],
                    ]);
                    let r = if channels >= 2 {
                        f32::from_le_bytes([
                            raw[base + 4],
                            raw[base + 5],
                            raw[base + 6],
                            raw[base + 7],
                        ])
                    } else {
                        l
                    };
                    [l, r]
                }
                RawSampleFormat::Int16 => {
                    let l = f32::from(i16::from_le_bytes([raw[base], raw[base + 1]])) / 32_768.0;
                    let r = if channels >= 2 {
                        f32::from(i16::from_le_bytes([raw[base + 2], raw[base + 3]])) / 32_768.0
                    } else {
                        l
                    };
                    [l, r]
                }
            }
        };

        if self.src_rate == AUDIO_SAMPLE_RATE {
            out_i16.reserve(usable_frames * 2);
            for idx in 0..usable_frames {
                let s = read_stereo_f32(idx);
                out_i16.push(f32_to_i16(s[0]));
                out_i16.push(f32_to_i16(s[1]));
            }
            return;
        }

        let ratio = f64::from(self.src_rate) / f64::from(AUDIO_SAMPLE_RATE);
        let mut pos = self.phase;
        let end = usable_frames as f64;

        while pos < end {
            let i0 = (pos.floor() as usize).min(usable_frames - 1);
            let frac = (pos - (i0 as f64)) as f32;
            let s0 = read_stereo_f32(i0);
            let s1 = read_stereo_f32((i0 + 1).min(usable_frames - 1));
            let l = s0[0] + (s1[0] - s0[0]) * frac;
            let r = s0[1] + (s1[1] - s0[1]) * frac;
            out_i16.push(f32_to_i16(l));
            out_i16.push(f32_to_i16(r));
            pos += ratio;
        }

        self.phase = (pos - end).max(0.0);
    }
}

/// Selects the root (parent-most) PID matching `target_name` (case-insensitive) from a process
/// table `(pid, parent_pid, exe_name)`. Picking the root process ensures that
/// `PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE` excludes all worker/audio child processes
/// (such as Electron apps like Discord).
pub(crate) fn select_root_process_pid(
    entries: &[(u32, u32, &str)],
    target_name: &str,
) -> Option<u32> {
    let trimmed = target_name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let matching: Vec<(u32, u32)> = entries
        .iter()
        .filter(|&&(pid, _, name)| pid != 0 && name.eq_ignore_ascii_case(trimmed))
        .map(|&(pid, ppid, _)| (pid, ppid))
        .collect();
    if matching.is_empty() {
        return None;
    }

    // Prefer a matching process whose parent is NOT also a matching process (tree root).
    let root = matching
        .iter()
        .filter(|&&(_, ppid)| !matching.iter().any(|&(other_pid, _)| other_pid == ppid))
        .map(|&(pid, _)| pid)
        .min();
    root.or_else(|| matching.iter().map(|&(pid, _)| pid).min())
}

/// Pure device selector for bidirectional host microphone playback (`HostMicRenderer`).
/// Gives priority to virtual microphone cable inputs so remote voice routes straight into
/// Discord / Teams / Games (`CABLE Input` > `VoiceMeeter Input` > `VB-Audio`), returning `None`
/// when no virtual cable is installed.
pub(crate) fn pick_preferred_mic_device_index(device_names: &[&str]) -> Option<usize> {
    const PRIORITIES: &[&str] = &["cable input", "voicemeeter input", "vb-audio"];
    for marker in PRIORITIES {
        if let Some(idx) = device_names
            .iter()
            .position(|name| name.to_ascii_lowercase().contains(marker))
        {
            return Some(idx);
        }
    }
    None
}

/// Pure routing policy for `HostMicRenderer` that prevents acoustic Larsen feedback loops:
/// - Always allows routing into a virtual audio cable (`CABLE Input` / `VoiceMeeter Input` / `VB-Audio`).
/// - Allows fallback to the default `eRender` speakers ONLY when `self_pid_loopback_excluded == true`.
/// - Otherwise blocks playback so host loopback never re-captures and echoes remote microphone audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MicRenderEndpointDecision {
    VirtualCable(usize),
    DefaultRenderFallback,
    BlockedLarsenRisk,
}

pub(crate) fn decide_mic_render_endpoint(
    device_names: &[&str],
    self_pid_loopback_excluded: bool,
) -> MicRenderEndpointDecision {
    if let Some(idx) = pick_preferred_mic_device_index(device_names) {
        MicRenderEndpointDecision::VirtualCable(idx)
    } else if self_pid_loopback_excluded {
        MicRenderEndpointDecision::DefaultRenderFallback
    } else {
        MicRenderEndpointDecision::BlockedLarsenRisk
    }
}

/// Converts 48 kHz mono `i16` PCM (from `OpusMonoDecoder`) into resampled packed little-endian
/// bytes matching a WASAPI render endpoint's native mix format (`dst_rate`, `dst_channels`,
/// `Float32` or `Int16`).
pub(crate) fn convert_mono_48k_to_mix_bytes(
    mono_pcm: &[i16],
    dst_rate: u32,
    dst_channels: usize,
    dst_format: RawSampleFormat,
    out: &mut Vec<u8>,
) {
    if mono_pcm.is_empty() || dst_rate == 0 || dst_channels == 0 {
        return;
    }
    let src_frames = mono_pcm.len();
    let dst_frames = if dst_rate == AUDIO_SAMPLE_RATE {
        src_frames
    } else {
        ((src_frames as u64 * u64::from(dst_rate)) / u64::from(AUDIO_SAMPLE_RATE)).max(1) as usize
    };
    let sample_bytes = match dst_format {
        RawSampleFormat::Float32 => 4usize,
        RawSampleFormat::Int16 => 2usize,
    };
    out.reserve(dst_frames * dst_channels * sample_bytes);

    let step = f64::from(AUDIO_SAMPLE_RATE) / f64::from(dst_rate);
    let max_idx = src_frames - 1;

    for i in 0..dst_frames {
        let sample_i16 = if dst_rate == AUDIO_SAMPLE_RATE {
            mono_pcm[i]
        } else {
            let pos = (i as f64) * step;
            let idx0 = (pos as usize).min(max_idx);
            let idx1 = (idx0 + 1).min(max_idx);
            let frac = pos - (idx0 as f64);
            let s0 = f64::from(mono_pcm[idx0]);
            let s1 = f64::from(mono_pcm[idx1]);
            (s0 + (s1 - s0) * frac)
                .round()
                .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
        };

        match dst_format {
            RawSampleFormat::Float32 => {
                let sf = (f32::from(sample_i16) / 32_768.0).clamp(-1.0, 1.0);
                let bytes = sf.to_le_bytes();
                for ch in 0..dst_channels {
                    if ch < 2 {
                        out.extend_from_slice(&bytes);
                    } else {
                        out.extend_from_slice(&0.0f32.to_le_bytes());
                    }
                }
            }
            RawSampleFormat::Int16 => {
                let bytes = sample_i16.to_le_bytes();
                for ch in 0..dst_channels {
                    if ch < 2 {
                        out.extend_from_slice(&bytes);
                    } else {
                        out.extend_from_slice(&0i16.to_le_bytes());
                    }
                }
            }
        }
    }
}

/// Pure sequence-gate helper for `HostMicRenderer`: accepts in-order packets, resets cleanly
/// after an idle gap (`>= 1s`, e.g. push-to-talk or mic toggle) or 3 consecutive out-of-window
/// packets (e.g. client mic restart / multi-client handoff), and drops single duplicates/reorders.
pub(crate) fn accept_mic_sequence(
    last_seq: &mut Option<u16>,
    out_of_order_streak: &mut u8,
    seq: u16,
    gap_exceeded: bool,
) -> bool {
    if gap_exceeded {
        *last_seq = Some(seq);
        *out_of_order_streak = 0;
        return true;
    }
    match *last_seq {
        None => {
            *last_seq = Some(seq);
            *out_of_order_streak = 0;
            true
        }
        Some(prev) => {
            let diff = seq.wrapping_sub(prev);
            if diff > 0 && diff < 0x8000 {
                *last_seq = Some(seq);
                *out_of_order_streak = 0;
                true
            } else {
                *out_of_order_streak = out_of_order_streak.saturating_add(1);
                if *out_of_order_streak >= 3 {
                    *last_seq = Some(seq);
                    *out_of_order_streak = 0;
                    true
                } else {
                    false
                }
            }
        }
    }
}

enum MicRenderCmd {
    Packet { seq: u16, opus_data: Vec<u8> },
    Reset,
}

const MIC_RENDER_QUEUE_CAP: usize = 24;

/// Dedicated low-latency host-side WASAPI microphone renderer for bidirectional client voice.
///
/// Decodes incoming 48 kHz mono Opus packets (`OpusMonoDecoder`) and renders them onto a virtual
/// cable input (`CABLE Input` / `VB-Audio` / `VoiceMeeter Input`) if installed. When no virtual
/// cable exists, falls back to the default `eRender` endpoint ONLY if `self_pid_loopback_excluded`
/// confirms Velox's own PID is excluded from WASAPI loopback (preventing Larsen echo feedback).
pub struct HostMicRenderer {
    tx: Option<std::sync::mpsc::SyncSender<MicRenderCmd>>,
    thread: Option<JoinHandle<()>>,
}

impl HostMicRenderer {
    /// Spawns a fail-closed microphone renderer (virtual cable only unless loopback self-exclusion
    /// is explicitly provided via [`Self::spawn_with_loopback_exclusion`]).
    #[allow(dead_code)]
    pub fn spawn() -> Self {
        Self::spawn_with_loopback_exclusion(Arc::new(AtomicBool::new(false)))
    }

    /// Spawns the microphone renderer synchronized with the host loopback capturer's live
    /// `self_pid_loopback_excluded` flag.
    pub fn spawn_with_loopback_exclusion(self_pid_loopback_excluded: Arc<AtomicBool>) -> Self {
        let (tx, rx) = std::sync::mpsc::sync_channel::<MicRenderCmd>(MIC_RENDER_QUEUE_CAP);
        let thread = std::thread::Builder::new()
            .name("velox-mic-render".to_owned())
            .spawn(move || {
                #[cfg(windows)]
                platform::run_mic_render_loop(rx, self_pid_loopback_excluded);
                #[cfg(not(windows))]
                {
                    let _ = (rx, self_pid_loopback_excluded);
                }
            })
            .ok();
        let tx_opt = thread.as_ref().map(|_| tx);
        Self { tx: tx_opt, thread }
    }

    /// Enqueues an incoming client microphone Opus datagram without blocking.
    pub fn push_packet(&self, seq: u16, opus_data: Vec<u8>) {
        if opus_data.is_empty() {
            return;
        }
        if let Some(ref tx) = self.tx {
            let _ = tx.try_send(MicRenderCmd::Packet { seq, opus_data });
        }
    }

    /// Flushes queued microphone PCM, resets the Opus decoder, and releases the WASAPI render
    /// endpoint cleanly (e.g. on client disconnect).
    pub fn reset(&self) {
        if let Some(ref tx) = self.tx {
            let _ = tx.try_send(MicRenderCmd::Reset);
        }
    }
}

impl Drop for HostMicRenderer {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

/// Spawns a dedicated OS thread that captures system audio via WASAPI loopback and encodes
/// 20 ms 48 kHz stereo Opus frames onto `tx` using non-blocking `try_send`.
#[allow(dead_code)]
pub fn start_wasapi_loopback(
    tx: mpsc::Sender<AudioPacket>,
    stop_flag: Arc<AtomicBool>,
    active_flag: Arc<AtomicBool>,
    start_instant: Instant,
) -> Result<WasapiHandle, AudioCaptureError> {
    start_wasapi_loopback_with_options(
        None,
        Arc::new(AtomicBool::new(false)),
        tx,
        stop_flag,
        active_flag,
        start_instant,
    )
}

/// Spawns a dedicated WASAPI loopback capture thread with optional per-app Process Loopback
/// Exclude echo cancellation (`exclude_process_name`, Windows 10 2004+, transparent fallback
/// to global loopback) and live mute suppression (`muted`).
pub fn start_wasapi_loopback_with_options(
    exclude_process_name: Option<String>,
    muted: Arc<AtomicBool>,
    tx: mpsc::Sender<AudioPacket>,
    stop_flag: Arc<AtomicBool>,
    active_flag: Arc<AtomicBool>,
    start_instant: Instant,
) -> Result<WasapiHandle, AudioCaptureError> {
    start_wasapi_loopback_with_self_exclusion_flag(
        exclude_process_name,
        muted,
        tx,
        stop_flag,
        active_flag,
        Arc::new(AtomicBool::new(false)),
        start_instant,
    )
}

/// Spawns a dedicated WASAPI loopback capture thread sharing an explicit `self_pid_excluded`
/// flag that reports in real time whether Velox's own PID is excluded from loopback capture.
pub fn start_wasapi_loopback_with_self_exclusion_flag(
    exclude_process_name: Option<String>,
    muted: Arc<AtomicBool>,
    tx: mpsc::Sender<AudioPacket>,
    stop_flag: Arc<AtomicBool>,
    active_flag: Arc<AtomicBool>,
    self_pid_excluded: Arc<AtomicBool>,
    start_instant: Instant,
) -> Result<WasapiHandle, AudioCaptureError> {
    let normalized_exclude = exclude_process_name
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    self_pid_excluded.store(false, Ordering::Release);
    let thread_stop = Arc::clone(&stop_flag);
    let thread_self_excl = Arc::clone(&self_pid_excluded);
    let thread = std::thread::Builder::new()
        .name("velox-wasapi".to_owned())
        .spawn(move || {
            #[cfg(windows)]
            platform::run_wasapi_loop(
                normalized_exclude,
                muted,
                tx,
                thread_stop,
                active_flag,
                thread_self_excl,
                start_instant,
            );
            #[cfg(not(windows))]
            {
                let _ = (
                    normalized_exclude,
                    muted,
                    tx,
                    thread_stop,
                    active_flag,
                    thread_self_excl,
                    start_instant,
                );
            }
        })?;

    Ok(WasapiHandle {
        stop_flag,
        self_pid_excluded,
        thread: Some(thread),
    })
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    use tokio::sync::mpsc;
    use velox_core::audio::{
        OpusAudioEncoder, OpusMonoDecoder, AUDIO_DEFAULT_BITRATE_BPS, AUDIO_FRAME_PCM_LEN,
        AUDIO_SAMPLE_RATE,
    };
    use windows::core::{
        IUnknown, IUnknown_Vtbl, Interface, GUID, HRESULT, PROPVARIANT,
    };
    use windows::Win32::Foundation::{
        CloseHandle, E_NOINTERFACE, E_POINTER, HANDLE, RPC_E_CHANGED_MODE, S_FALSE, S_OK,
    };
    use windows::Win32::Media::Audio::{
        eConsole, eRender, ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
        IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Vtbl,
        IAudioCaptureClient, IAudioClient, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator,
        MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_DEVICE_INVALIDATED,
        AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, AUDIOCLIENT_ACTIVATION_PARAMS,
        AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, DEVICE_STATE_ACTIVE,
        PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
        WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
    };
    use windows::Win32::Media::KernelStreaming::{
        KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE,
    };
    use windows::Win32::Media::Multimedia::{
        KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT,
    };
    use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IAgileObject, BLOB,
        CLSCTX_ALL, COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Variant::{VT_BLOB, VT_LPWSTR};

    use super::{
        accept_mic_sequence, convert_mono_48k_to_mix_bytes, select_root_process_pid, AudioPacket,
        MicRenderCmd, RawSampleFormat, StereoLinearResampler,
    };

    const WASAPI_BUFFER_DURATION_100NS: i64 = 400_000; // 40 ms
    const PROCESS_POLL_INTERVAL: Duration = Duration::from_secs(5);
    const PROCESS_LOOPBACK_ACTIVATE_TIMEOUT: Duration = Duration::from_secs(3);

    /// Stack-safe Win32 `PROPVARIANT` layout for `VT_BLOB` without `PropVariantClear` on drop.
    #[repr(C)]
    struct RawBlobPropVariant {
        vt: u16,
        w_reserved1: u16,
        w_reserved2: u16,
        w_reserved3: u16,
        blob: BLOB,
    }

    const _: () = assert!(
        std::mem::size_of::<RawBlobPropVariant>() == std::mem::size_of::<PROPVARIANT>()
    );
    const _: () = assert!(
        std::mem::align_of::<RawBlobPropVariant>() == std::mem::align_of::<PROPVARIANT>()
    );

    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` is an owned Win32 handle created by `CreateToolhelp32Snapshot`.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    /// MTA-safe transport wrapper so `IAudioClient` handed back on a COM MTA callback thread
    /// always drops cleanly even if the caller times out.
    struct SendAudioClient(IAudioClient);

    // SAFETY: Both the WASAPI capture thread (`COINIT_MULTITHREADED`) and the Windows COM async
    // activation callback operate inside the process MTA, where `IAudioClient` is free-threaded.
    unsafe impl Send for SendAudioClient {}

    type ActivateSignal = Arc<(Mutex<Option<Result<SendAudioClient, String>>>, Condvar)>;

    /// Manual COM object implementing `IActivateAudioInterfaceCompletionHandler` + `IAgileObject`
    /// (required by `ActivateAudioInterfaceAsync`) with atomic refcounting and zero extra crate features.
    #[repr(C)]
    struct ProcessLoopbackHandlerCom {
        vtbl: *const IActivateAudioInterfaceCompletionHandler_Vtbl,
        ref_count: AtomicU32,
        signal: ActivateSignal,
    }

    impl ProcessLoopbackHandlerCom {
        const VTBL: IActivateAudioInterfaceCompletionHandler_Vtbl =
            IActivateAudioInterfaceCompletionHandler_Vtbl {
                base__: IUnknown_Vtbl {
                    QueryInterface: Self::query_interface,
                    AddRef: Self::add_ref,
                    Release: Self::release,
                },
                ActivateCompleted: Self::activate_completed,
            };

        fn new_com(signal: ActivateSignal) -> IActivateAudioInterfaceCompletionHandler {
            let raw = Box::into_raw(Box::new(Self {
                vtbl: &Self::VTBL,
                ref_count: AtomicU32::new(1),
                signal,
            }));
            // SAFETY: `raw` points to a valid `#[repr(C)]` COM object starting with
            // `IActivateAudioInterfaceCompletionHandler_Vtbl` and initial refcount = 1.
            unsafe { IActivateAudioInterfaceCompletionHandler::from_raw(raw.cast()) }
        }

        #[cfg(test)]
        pub(super) fn verify_com_abi_self_test() {
            let signal: ActivateSignal = Arc::new((Mutex::new(None), Condvar::new()));
            let handler = Self::new_com(Arc::clone(&signal));
            // Must satisfy IUnknown, IActivateAudioInterfaceCompletionHandler, and IAgileObject.
            let unk: IUnknown = handler.cast().expect("QI IUnknown");
            let agile: IAgileObject = unk.cast().expect("QI IAgileObject");
            let back: IActivateAudioInterfaceCompletionHandler = agile
                .cast()
                .expect("QI IActivateAudioInterfaceCompletionHandler");
            drop(back);
            drop(agile);
            drop(unk);
            drop(handler);
            // After dropping all COM refs, the handler's Box must have been freed so strong_count == 1.
            assert_eq!(Arc::strong_count(&signal), 1);
        }

        unsafe extern "system" fn query_interface(
            this: *mut c_void,
            iid: *const GUID,
            interface: *mut *mut c_void,
        ) -> HRESULT {
            if interface.is_null() {
                return E_POINTER;
            }
            if this.is_null() || iid.is_null() {
                unsafe { *interface = std::ptr::null_mut() };
                return E_NOINTERFACE;
            }
            let riid = unsafe { *iid };
            // `IAgileObject` is a marker interface inheriting directly from `IUnknown` with zero
            // extra methods, so this single vtable validly satisfies all three interfaces.
            if riid == IUnknown::IID
                || riid == IActivateAudioInterfaceCompletionHandler::IID
                || riid == IAgileObject::IID
            {
                let obj = unsafe { &*(this as *const Self) };
                obj.ref_count.fetch_add(1, Ordering::Relaxed);
                unsafe { *interface = this };
                S_OK
            } else {
                unsafe { *interface = std::ptr::null_mut() };
                E_NOINTERFACE
            }
        }

        unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
            let obj = unsafe { &*(this as *const Self) };
            obj.ref_count.fetch_add(1, Ordering::Relaxed) + 1
        }

        unsafe extern "system" fn release(this: *mut c_void) -> u32 {
            let obj = unsafe { &*(this as *const Self) };
            let prev = obj.ref_count.fetch_sub(1, Ordering::Release);
            if prev == 1 {
                std::sync::atomic::fence(Ordering::Acquire);
                // SAFETY: Refcount reached 0; reclaims the `Box` allocated in `new_com`.
                unsafe {
                    drop(Box::from_raw(this as *mut Self));
                }
            }
            prev.saturating_sub(1)
        }

        unsafe extern "system" fn activate_completed(
            this: *mut c_void,
            activateoperation: *mut c_void,
        ) -> HRESULT {
            let obj = unsafe { &*(this as *const Self) };
            let outcome = if activateoperation.is_null() {
                Err("ActivateCompleted invoked with null operation".to_owned())
            } else {
                // SAFETY: Borrow the COM interface passed by Windows without stealing its refcount.
                let op_opt: Option<&IActivateAudioInterfaceAsyncOperation> =
                    unsafe { IActivateAudioInterfaceAsyncOperation::from_raw_borrowed(&activateoperation) };
                match op_opt {
                    Some(op) => {
                        let mut hr = HRESULT(0);
                        let mut unk = None;
                        match unsafe { op.GetActivateResult(&mut hr, &mut unk) } {
                            Ok(()) => {
                                if hr.is_err() {
                                    Err(format!(
                                        "process loopback activation failed: 0x{:08x}",
                                        hr.0 as u32
                                    ))
                                } else if let Some(interface) = unk {
                                    interface
                                        .cast::<IAudioClient>()
                                        .map(SendAudioClient)
                                        .map_err(|e| format!("cast IAudioClient failed: {e}"))
                                } else {
                                    Err("GetActivateResult returned null interface".to_owned())
                                }
                            }
                            Err(e) => Err(format!("GetActivateResult failed: {e}")),
                        }
                    }
                    None => Err("ActivateCompleted operation borrow failed".to_owned()),
                }
            };

            let (lock, cv) = &*obj.signal;
            if let Ok(mut guard) = lock.lock() {
                *guard = Some(outcome);
                cv.notify_all();
            }
            S_OK
        }
    }

    #[cfg(test)]
    pub(super) fn verify_com_handler_abi() {
        ProcessLoopbackHandlerCom::verify_com_abi_self_test();
    }

    fn find_process_pid_by_name(target_name: &str) -> Option<u32> {
        // SAFETY: Takes a read-only process snapshot closed by `OwnedHandle`.
        let raw_snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }.ok()?;
        if raw_snap.is_invalid() {
            return None;
        }
        let snap = OwnedHandle(raw_snap);

        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut owned_entries: Vec<(u32, u32, String)> = Vec::new();
        // SAFETY: `entry.dwSize` matches `size_of::<PROCESSENTRY32W>()`.
        if unsafe { Process32FirstW(snap.0, &mut entry) }.is_ok() {
            loop {
                let nul_pos = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe_name = String::from_utf16_lossy(&entry.szExeFile[..nul_pos]);
                owned_entries.push((entry.th32ProcessID, entry.th32ParentProcessID, exe_name));

                entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
                if unsafe { Process32NextW(snap.0, &mut entry) }.is_err() {
                    break;
                }
            }
        }

        let refs: Vec<(u32, u32, &str)> = owned_entries
            .iter()
            .map(|(pid, ppid, name)| (*pid, *ppid, name.as_str()))
            .collect();
        select_root_process_pid(&refs, target_name)
    }

    fn activate_process_loopback_exclude(target_pid: u32) -> Result<IAudioClient, String> {
        let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: target_pid,
                    ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
                },
            },
        };

        let raw_pv = RawBlobPropVariant {
            vt: VT_BLOB.0,
            w_reserved1: 0,
            w_reserved2: 0,
            w_reserved3: 0,
            blob: BLOB {
                cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                pBlobData: (&mut params as *mut AUDIOCLIENT_ACTIVATION_PARAMS).cast::<u8>(),
            },
        };

        let signal: ActivateSignal = Arc::new((Mutex::new(None), Condvar::new()));
        let handler = ProcessLoopbackHandlerCom::new_com(Arc::clone(&signal));

        // SAFETY: `VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK` is the official Win10 21H1+ device ID;
        // `RawBlobPropVariant` matches exact Win32 `PROPVARIANT` ABI (verified by compile-time
        // size & alignment asserts) and `params` stays alive on stack until completion/timeout.
        let _async_op = unsafe {
            ActivateAudioInterfaceAsync(
                VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
                &IAudioClient::IID,
                Some((&raw_pv as *const RawBlobPropVariant).cast::<PROPVARIANT>()),
                &handler,
            )
        }
        .map_err(|e| format!("ActivateAudioInterfaceAsync(PROCESS_LOOPBACK): {e}"))?;

        let (lock, cv) = &*signal;
        let guard = lock
            .lock()
            .map_err(|_| "process loopback activation mutex poisoned".to_owned())?;
        let (mut guard, _) = cv
            .wait_timeout_while(guard, PROCESS_LOOPBACK_ACTIVATE_TIMEOUT, |slot| {
                slot.is_none()
            })
            .map_err(|_| "process loopback activation condvar poisoned".to_owned())?;

        match guard.take() {
            Some(Ok(wrapped)) => Ok(wrapped.0),
            Some(Err(err)) => Err(err),
            None => Err("ActivateAudioInterfaceAsync timed out after 3s".to_owned()),
        }
    }

    struct ComGuard {
        should_uninit: bool,
    }

    impl ComGuard {
        fn init_multithreaded() -> Result<Self, String> {
            // SAFETY: Initializes COM apartment for the dedicated WASAPI capture thread.
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if hr == S_OK || hr == S_FALSE {
                Ok(Self {
                    should_uninit: true,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self {
                    should_uninit: false,
                })
            } else {
                Err(format!("CoInitializeEx failed: 0x{:08x}", hr.0 as u32))
            }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                // SAFETY: Balances `CoInitializeEx` on the same thread.
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    struct CoTaskMemGuard<T>(*mut T);

    impl<T> Drop for CoTaskMemGuard<T> {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: Frees `WAVEFORMATEX` allocated by `IAudioClient::GetMixFormat`.
                unsafe {
                    CoTaskMemFree(Some(self.0.cast()));
                }
            }
        }
    }

    struct AudioClientStopGuard<'a>(&'a IAudioClient);

    impl Drop for AudioClientStopGuard<'_> {
        fn drop(&mut self) {
            // SAFETY: Stops loopback stream cleanly on thread exit.
            let _ = unsafe { self.0.Stop() };
        }
    }

    struct BufferReleaseGuard<'a> {
        capture: &'a IAudioCaptureClient,
        frames: u32,
    }

    impl Drop for BufferReleaseGuard<'_> {
        fn drop(&mut self) {
            // SAFETY: Balances successful `IAudioCaptureClient::GetBuffer`.
            let _ = unsafe { self.capture.ReleaseBuffer(self.frames) };
        }
    }

    fn parse_mix_format(ptr: *const WAVEFORMATEX) -> Result<(u32, usize, RawSampleFormat), String> {
        if ptr.is_null() {
            return Err("GetMixFormat returned null pointer".to_owned());
        }
        // SAFETY: `WAVEFORMATEX` is `#[repr(C, packed(1))]`; `read_unaligned` copies safely.
        let wf = unsafe { std::ptr::read_unaligned(ptr) };
        let channels = usize::from(wf.nChannels);
        let sample_rate = wf.nSamplesPerSec;
        let bits = wf.wBitsPerSample;
        let tag = u32::from(wf.wFormatTag);

        if channels == 0 || sample_rate == 0 {
            return Err(format!(
                "invalid WASAPI mix format: channels={channels}, rate={sample_rate}"
            ));
        }

        let sample_fmt = if tag == WAVE_FORMAT_IEEE_FLOAT && bits == 32 {
            RawSampleFormat::Float32
        } else if tag == WAVE_FORMAT_PCM && bits == 16 {
            RawSampleFormat::Int16
        } else if tag == WAVE_FORMAT_EXTENSIBLE && usize::from(wf.cbSize) >= 22 {
            // SAFETY: `WAVE_FORMAT_EXTENSIBLE` with `cbSize >= 22` guarantees `WAVEFORMATEXTENSIBLE`.
            let ext = unsafe { std::ptr::read_unaligned(ptr.cast::<WAVEFORMATEXTENSIBLE>()) };
            let sub = ext.SubFormat;
            if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT && bits == 32 {
                RawSampleFormat::Float32
            } else if sub == KSDATAFORMAT_SUBTYPE_PCM && bits == 16 {
                RawSampleFormat::Int16
            } else {
                return Err(format!(
                    "unsupported extensible WASAPI audio format (bits={bits})"
                ));
            }
        } else {
            return Err(format!(
                "unsupported WASAPI format tag={tag}, bits={bits}"
            ));
        };

        Ok((sample_rate, channels, sample_fmt))
    }

    pub(super) fn run_wasapi_loop(
        exclude_process_name: Option<String>,
        muted_flag: Arc<AtomicBool>,
        tx: mpsc::Sender<AudioPacket>,
        stop_flag: Arc<AtomicBool>,
        active_flag: Arc<AtomicBool>,
        self_pid_excluded: Arc<AtomicBool>,
        start_instant: Instant,
    ) {
        let _com = match ComGuard::init_multithreaded() {
            Ok(g) => g,
            Err(err) => {
                self_pid_excluded.store(false, Ordering::Release);
                tracing::warn!(error = %err, "WASAPI audio disabled");
                return;
            }
        };

        let mut opus_encoder = match OpusAudioEncoder::new(AUDIO_DEFAULT_BITRATE_BPS) {
            Ok(enc) => enc,
            Err(err) => {
                self_pid_excluded.store(false, Ordering::Release);
                tracing::warn!(error = %err, "Opus encoder init failed; audio disabled");
                return;
            }
        };

        let mut process_loopback_supported = true;

        while !stop_flag.load(Ordering::Relaxed) {
            let outcome = run_capture_session(
                exclude_process_name.as_deref(),
                &mut process_loopback_supported,
                &mut opus_encoder,
                &tx,
                &stop_flag,
                &active_flag,
                &muted_flag,
                &self_pid_excluded,
                start_instant,
            );
            self_pid_excluded.store(false, Ordering::Release);
            match outcome {
                Ok(SessionExit::StopRequested) => break,
                Ok(SessionExit::ReconfigureProcessFilter) => {
                    // Target excluded process started or exited; re-initialize immediately.
                    continue;
                }
                Err(err) => {
                    if stop_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    tracing::warn!(
                        error = %err,
                        "WASAPI loopback session interrupted; retrying in 2s"
                    );
                    for _ in 0..20 {
                        if stop_flag.load(Ordering::Relaxed) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        }
    }

    enum SessionExit {
        StopRequested,
        ReconfigureProcessFilter,
    }

    fn init_process_loopback_client(
        target_pid: u32,
    ) -> Result<(IAudioClient, u32, usize, RawSampleFormat), String> {
        let audio_client = activate_process_loopback_exclude(target_pid)?;
        // Process loopback virtual device does not implement `GetMixFormat()`; initialize directly
        // with 48 kHz 16-bit stereo PCM (exact native Opus input rate with zero resampling).
        let wf = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: AUDIO_SAMPLE_RATE,
            nAvgBytesPerSec: AUDIO_SAMPLE_RATE * 4,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        // SAFETY: Valid `WAVEFORMATEX` matching Windows Audio Engine Process Loopback requirements.
        unsafe {
            audio_client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK,
                WASAPI_BUFFER_DURATION_100NS,
                0,
                &wf,
                None,
            )
        }
        .map_err(|e| format!("IAudioClient::Initialize(PROCESS_LOOPBACK): {e}"))?;
        Ok((audio_client, AUDIO_SAMPLE_RATE, 2, RawSampleFormat::Int16))
    }

    fn init_global_loopback_client() -> Result<(IAudioClient, u32, usize, RawSampleFormat), String> {
        // SAFETY: Instantiates default Windows MMDeviceEnumerator and render endpoint.
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .map_err(|e| format!("CoCreateInstance(MMDeviceEnumerator): {e}"))?;
        let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
            .map_err(|e| format!("GetDefaultAudioEndpoint(eRender): {e}"))?;
        let audio_client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
            .map_err(|e| format!("IMMDevice::Activate(IAudioClient): {e}"))?;

        // SAFETY: `mix_format_ptr` is freed automatically by `CoTaskMemGuard`.
        let mix_format_ptr = unsafe { audio_client.GetMixFormat() }
            .map_err(|e| format!("IAudioClient::GetMixFormat: {e}"))?;
        let _mix_guard = CoTaskMemGuard(mix_format_ptr);

        let (sample_rate, channels, sample_fmt) = parse_mix_format(mix_format_ptr)?;

        // SAFETY: Initializes shared-mode loopback capture using endpoint's native mix format.
        unsafe {
            audio_client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK,
                WASAPI_BUFFER_DURATION_100NS,
                0,
                mix_format_ptr,
                None,
            )
        }
        .map_err(|e| format!("IAudioClient::Initialize(LOOPBACK): {e}"))?;
        Ok((audio_client, sample_rate, channels, sample_fmt))
    }

    #[allow(clippy::too_many_arguments)]
    fn run_capture_session(
        exclude_process_name: Option<&str>,
        process_loopback_supported: &mut bool,
        opus_encoder: &mut OpusAudioEncoder,
        tx: &mpsc::Sender<AudioPacket>,
        stop_flag: &Arc<AtomicBool>,
        active_flag: &Arc<AtomicBool>,
        muted_flag: &Arc<AtomicBool>,
        self_pid_excluded: &Arc<AtomicBool>,
        start_instant: Instant,
    ) -> Result<SessionExit, String> {
        let self_pid = std::process::id();
        let mut excluded_pid: Option<u32> = None;
        let mut self_excluded_active = false;
        self_pid_excluded.store(false, Ordering::Release);

        let (audio_client, sample_rate, channels, sample_fmt) =
            if let Some(proc_name) = exclude_process_name.filter(|_| *process_loopback_supported) {
                if let Some(pid) = find_process_pid_by_name(proc_name) {
                    match init_process_loopback_client(pid) {
                        Ok(client_tuple) => {
                            excluded_pid = Some(pid);
                            self_excluded_active = pid == self_pid;
                            client_tuple
                        }
                        Err(err) => {
                            let err_lower = err.to_ascii_lowercase();
                            let permanently_unsupported = err_lower.contains("0x80004001")
                                || err_lower.contains("0x80004002")
                                || err_lower.contains("0x80070032")
                                || err_lower.contains("e_notimpl")
                                || err_lower.contains("e_nointerface")
                                || err_lower.contains("not_supported");
                            if permanently_unsupported {
                                *process_loopback_supported = false;
                            }
                            tracing::warn!(
                                process = %proc_name,
                                pid,
                                permanently_unsupported,
                                error = %err,
                                "WASAPI process-exclude loopback unavailable; falling back to global loopback"
                            );
                            init_global_loopback_client()?
                        }
                    }
                } else {
                    tracing::debug!(
                        process = %proc_name,
                        "excluded audio process not running yet; excluding Velox PID from loopback"
                    );
                    match init_process_loopback_client(self_pid) {
                        Ok(client_tuple) => {
                            self_excluded_active = true;
                            client_tuple
                        }
                        Err(_) => init_global_loopback_client()?,
                    }
                }
            } else if *process_loopback_supported {
                // Automatically exclude Velox's own process tree from loopback capture (Win10 2004+)
                // so bidirectional HostMicRenderer playback never echoes back to the remote client!
                match init_process_loopback_client(self_pid) {
                    Ok(client_tuple) => {
                        excluded_pid = Some(self_pid);
                        self_excluded_active = true;
                        client_tuple
                    }
                    Err(err) => {
                        let err_lower = err.to_ascii_lowercase();
                        if err_lower.contains("0x80004001")
                            || err_lower.contains("0x80004002")
                            || err_lower.contains("0x80070032")
                            || err_lower.contains("e_notimpl")
                            || err_lower.contains("e_nointerface")
                            || err_lower.contains("not_supported")
                        {
                            *process_loopback_supported = false;
                        }
                        tracing::debug!(
                            error = %err,
                            "self-PID process loopback unavailable; using global WASAPI loopback"
                        );
                        init_global_loopback_client()?
                    }
                }
            } else {
                init_global_loopback_client()?
            };

        // SAFETY: Obtains capture client interface from initialized `IAudioClient`.
        let capture_client: IAudioCaptureClient = unsafe { audio_client.GetService() }
            .map_err(|e| format!("IAudioClient::GetService(IAudioCaptureClient): {e}"))?;

        // SAFETY: Starts loopback capture; `_stop_guard` guarantees `Stop()` on exit.
        unsafe { audio_client.Start() }.map_err(|e| format!("IAudioClient::Start: {e}"))?;
        let _stop_guard = AudioClientStopGuard(&audio_client);
        self_pid_excluded.store(self_excluded_active, Ordering::Release);

        tracing::info!(
            sample_rate,
            channels,
            format = ?sample_fmt,
            excluded_process = %exclude_process_name.unwrap_or("none"),
            excluded_pid = excluded_pid.unwrap_or(0),
            self_pid_excluded = self_excluded_active,
            process_loopback = excluded_pid.is_some() || self_excluded_active,
            "WASAPI loopback audio capture active"
        );

        let bytes_per_sample = match sample_fmt {
            RawSampleFormat::Float32 => 4usize,
            RawSampleFormat::Int16 => 2usize,
        };
        let mut resampler = StereoLinearResampler::new(sample_rate);
        let mut pcm_fifo: Vec<i16> = Vec::with_capacity(AUDIO_FRAME_PCM_LEN * 4);
        let mut last_proc_poll = Instant::now();

        while !stop_flag.load(Ordering::Relaxed) {
            if let Some(proc_name) = exclude_process_name.filter(|_| *process_loopback_supported) {
                if last_proc_poll.elapsed() >= PROCESS_POLL_INTERVAL {
                    last_proc_poll = Instant::now();
                    let current_pid = find_process_pid_by_name(proc_name);
                    if current_pid != excluded_pid {
                        tracing::info!(
                            process = %proc_name,
                            prev_pid = excluded_pid.unwrap_or(0),
                            new_pid = current_pid.unwrap_or(0),
                            "excluded audio process state changed; reconfiguring WASAPI loopback"
                        );
                        return Ok(SessionExit::ReconfigureProcessFilter);
                    }
                }
            }

            // SAFETY: Queries next captured audio packet length in frames.
            let mut packet_frames = unsafe { capture_client.GetNextPacketSize() }
                .map_err(|e| format!("GetNextPacketSize: {e}"))?;

            if packet_frames == 0 {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }

            while packet_frames > 0 && !stop_flag.load(Ordering::Relaxed) {
                let mut data_ptr: *mut u8 = std::ptr::null_mut();
                let mut num_frames: u32 = 0;
                let mut flags: u32 = 0;

                // SAFETY: Acquires audio buffer; `BufferReleaseGuard` ensures `ReleaseBuffer`.
                unsafe {
                    capture_client.GetBuffer(
                        &mut data_ptr,
                        &mut num_frames,
                        &mut flags,
                        None,
                        None,
                    )
                }
                .map_err(|e| format!("GetBuffer: {e}"))?;

                let _release = BufferReleaseGuard {
                    capture: &capture_client,
                    frames: num_frames,
                };

                let should_stream = active_flag.load(Ordering::Relaxed)
                    && !muted_flag.load(Ordering::Relaxed);
                if should_stream {
                    let is_silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0
                        || data_ptr.is_null();
                    let raw_bytes = if is_silent {
                        &[][..]
                    } else {
                        let byte_len = (num_frames as usize) * channels * bytes_per_sample;
                        // SAFETY: `data_ptr` is valid for `num_frames * channels * bytes_per_sample`
                        // bytes until `_release` calls `ReleaseBuffer`.
                        unsafe { std::slice::from_raw_parts(data_ptr, byte_len) }
                    };

                    resampler.push_raw(
                        raw_bytes,
                        num_frames as usize,
                        channels,
                        sample_fmt,
                        is_silent,
                        &mut pcm_fifo,
                    );

                    while pcm_fifo.len() >= AUDIO_FRAME_PCM_LEN {
                        match opus_encoder.encode_i16(&pcm_fifo[..AUDIO_FRAME_PCM_LEN]) {
                            Ok(opus) => {
                                let timestamp_us =
                                    (start_instant.elapsed().as_micros() & 0xFFFF_FFFF) as u32;
                                // Non-blocking `try_send` ensures audio never builds latency.
                                let _ = tx.try_send(AudioPacket { timestamp_us, opus });
                            }
                            Err(err) => {
                                tracing::debug!(error = %err, "Opus frame encode skipped");
                            }
                        }
                        pcm_fifo.drain(..AUDIO_FRAME_PCM_LEN);
                    }
                } else if !pcm_fifo.is_empty() {
                    pcm_fifo.clear();
                    resampler.reset();
                }

                drop(_release);
                packet_frames = unsafe { capture_client.GetNextPacketSize() }
                    .map_err(|e| format!("GetNextPacketSize: {e}"))?;
            }
        }

        Ok(SessionExit::StopRequested)
    }

    // -------------------------------------------------------------------------
    // Bidirectional Host Microphone Renderer (Opus 48 kHz mono -> WASAPI eRender)
    // -------------------------------------------------------------------------

    #[repr(C)]
    struct RawPropertyKey {
        fmtid: GUID,
        pid: u32,
    }

    /// Official Windows `PKEY_Device_FriendlyName` (`{a45c254e-df1c-4efd-8020-67d146a850e0}, 14`).
    const PKEY_DEVICE_FRIENDLY_NAME: RawPropertyKey = RawPropertyKey {
        fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
        pid: 14,
    };

    #[repr(C)]
    #[allow(non_snake_case, dead_code)]
    struct RawMMDeviceVtbl {
        base__: IUnknown_Vtbl,
        Activate: unsafe extern "system" fn(
            *mut c_void,
            *const GUID,
            u32,
            *const PROPVARIANT,
            *mut *mut c_void,
        ) -> HRESULT,
        OpenPropertyStore:
            unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT,
    }

    #[repr(C)]
    #[allow(non_snake_case, dead_code)]
    struct RawPropertyStoreVtbl {
        base__: IUnknown_Vtbl,
        GetCount: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT,
        GetAt: unsafe extern "system" fn(*mut c_void, u32, *mut RawPropertyKey) -> HRESULT,
        GetValue: unsafe extern "system" fn(
            *mut c_void,
            *const RawPropertyKey,
            *mut PROPVARIANT,
        ) -> HRESULT,
    }

    #[repr(C)]
    struct RawLpwstrPropVariant {
        vt: u16,
        w_reserved1: u16,
        w_reserved2: u16,
        w_reserved3: u16,
        pwsz_val: *const u16,
        _pad: usize,
    }

    const _: () = assert!(
        std::mem::size_of::<RawLpwstrPropVariant>() == std::mem::size_of::<PROPVARIANT>()
    );
    const _: () = assert!(
        std::mem::align_of::<RawLpwstrPropVariant>() == std::mem::align_of::<PROPVARIANT>()
    );

    const STGM_READ: u32 = 0;
    const MIC_WASAPI_BUFFER_DURATION_100NS: i64 = 600_000; // 60 ms
    const MIC_MAX_QUEUED_MS: usize = 100;
    const MIC_IDLE_RELEASE_TIMEOUT: Duration = Duration::from_secs(5);

    fn query_device_friendly_name(device: &IMMDevice) -> Option<String> {
        let raw_dev = Interface::as_raw(device);
        if raw_dev.is_null() {
            return None;
        }
        // SAFETY: Standard COM vtable dispatch for `IMMDevice::OpenPropertyStore(STGM_READ)` and
        // `IPropertyStore::GetValue(&PKEY_DEVICE_FRIENDLY_NAME, &mut pv)`.
        unsafe {
            let dev_vtbl = &*(*(raw_dev as *const *const RawMMDeviceVtbl));
            let mut raw_store: *mut c_void = std::ptr::null_mut();
            if (dev_vtbl.OpenPropertyStore)(raw_dev, STGM_READ, &mut raw_store).is_err()
                || raw_store.is_null()
            {
                return None;
            }
            let _store_owner = IUnknown::from_raw(raw_store);
            let store_vtbl = &*(*(raw_store as *const *const RawPropertyStoreVtbl));
            let mut pv = PROPVARIANT::default();
            if (store_vtbl.GetValue)(raw_store, &PKEY_DEVICE_FRIENDLY_NAME, &mut pv).is_err() {
                return None;
            }
            let raw_pv = &*(&pv as *const PROPVARIANT).cast::<RawLpwstrPropVariant>();
            let name = if raw_pv.vt == VT_LPWSTR.0 && !raw_pv.pwsz_val.is_null() {
                let mut len = 0usize;
                while len < 512 && *raw_pv.pwsz_val.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(raw_pv.pwsz_val, len);
                Some(String::from_utf16_lossy(slice))
            } else {
                None
            };
            let _ = PropVariantClear(&mut pv);
            name
        }
    }

    enum MicOpenError {
        LarsenBlocked,
        Wasapi(String),
    }

    fn select_mic_render_endpoint(
        enumerator: &IMMDeviceEnumerator,
        self_pid_loopback_excluded: bool,
    ) -> Result<(IMMDevice, String, bool), MicOpenError> {
        let mut devices: Vec<(IMMDevice, String)> = Vec::new();
        // SAFETY: Enumerates active `eRender` devices to prioritize VB-Cable / VoiceMeeter virtual
        // microphone cables before considering default speaker fallback.
        if let Ok(collection) = unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) }
        {
            if let Ok(count) = unsafe { collection.GetCount() } {
                devices.reserve(count as usize);
                for idx in 0..count {
                    if let Ok(dev) = unsafe { collection.Item(idx) } {
                        let name = query_device_friendly_name(&dev).unwrap_or_default();
                        devices.push((dev, name));
                    }
                }
            }
        }

        let names: Vec<&str> = devices.iter().map(|(_, n)| n.as_str()).collect();
        match super::decide_mic_render_endpoint(&names, self_pid_loopback_excluded) {
            super::MicRenderEndpointDecision::VirtualCable(best_idx) => {
                let (dev, name) = devices.swap_remove(best_idx);
                Ok((dev, name, true))
            }
            super::MicRenderEndpointDecision::DefaultRenderFallback => {
                let default_dev = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
                    .map_err(|e| {
                        MicOpenError::Wasapi(format!(
                            "GetDefaultAudioEndpoint(eRender, eConsole): {e}"
                        ))
                    })?;
                let name = query_device_friendly_name(&default_dev)
                    .unwrap_or_else(|| "Default Render Device".to_owned());
                Ok((default_dev, name, false))
            }
            super::MicRenderEndpointDecision::BlockedLarsenRisk => Err(MicOpenError::LarsenBlocked),
        }
    }

    struct MicWasapiOutput {
        audio_client: IAudioClient,
        render_client: IAudioRenderClient,
        buffer_frames: u32,
        sample_rate: u32,
        channels: usize,
        sample_fmt: RawSampleFormat,
        frame_bytes: usize,
        is_virtual_cable: bool,
    }

    impl MicWasapiOutput {
        fn open(self_pid_loopback_excluded: bool) -> Result<Self, MicOpenError> {
            let enumerator: IMMDeviceEnumerator =
                unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(|e| {
                    MicOpenError::Wasapi(format!("CoCreateInstance(MMDeviceEnumerator): {e}"))
                })?;
            let (device, friendly_name, is_virtual_cable) =
                select_mic_render_endpoint(&enumerator, self_pid_loopback_excluded)?;
            let audio_client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
                .map_err(|e| MicOpenError::Wasapi(format!("IMMDevice::Activate(IAudioClient): {e}")))?;

            let mix_ptr = unsafe { audio_client.GetMixFormat() }
                .map_err(|e| MicOpenError::Wasapi(format!("IAudioClient::GetMixFormat: {e}")))?;
            let _mix_guard = CoTaskMemGuard(mix_ptr);
            let (sample_rate, channels, sample_fmt) =
                parse_mix_format(mix_ptr).map_err(MicOpenError::Wasapi)?;

            unsafe {
                audio_client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    0,
                    MIC_WASAPI_BUFFER_DURATION_100NS,
                    0,
                    mix_ptr,
                    None,
                )
            }
            .map_err(|e| MicOpenError::Wasapi(format!("IAudioClient::Initialize(mic render): {e}")))?;

            let buffer_frames = unsafe { audio_client.GetBufferSize() }
                .map_err(|e| MicOpenError::Wasapi(format!("IAudioClient::GetBufferSize: {e}")))?;
            let render_client: IAudioRenderClient = unsafe { audio_client.GetService() }.map_err(
                |e| MicOpenError::Wasapi(format!("IAudioClient::GetService(IAudioRenderClient): {e}")),
            )?;
            unsafe { audio_client.Start() }
                .map_err(|e| MicOpenError::Wasapi(format!("IAudioClient::Start(mic render): {e}")))?;

            let sample_bytes = match sample_fmt {
                RawSampleFormat::Float32 => 4usize,
                RawSampleFormat::Int16 => 2usize,
            };
            let frame_bytes = channels.saturating_mul(sample_bytes).max(1);

            tracing::info!(
                device = %friendly_name,
                virtual_cable = is_virtual_cable,
                sample_rate,
                channels,
                format = ?sample_fmt,
                "WASAPI bidirectional host microphone renderer started"
            );

            Ok(Self {
                audio_client,
                render_client,
                buffer_frames,
                sample_rate,
                channels,
                sample_fmt,
                frame_bytes,
                is_virtual_cable,
            })
        }

        fn write_bytes(&self, queue: &mut std::collections::VecDeque<u8>) -> Result<(), HRESULT> {
            let padding = unsafe { self.audio_client.GetCurrentPadding() }.map_err(|e| e.code())?;
            let avail_frames = self.buffer_frames.saturating_sub(padding) as usize;
            let queued_frames = queue.len() / self.frame_bytes;
            let frames_to_write = avail_frames.min(queued_frames);
            if frames_to_write == 0 {
                return Ok(());
            }

            let dst_ptr = unsafe { self.render_client.GetBuffer(frames_to_write as u32) }
                .map_err(|e| e.code())?;
            let bytes_to_copy = frames_to_write * self.frame_bytes;
            if dst_ptr.is_null() {
                let _ = unsafe {
                    self.render_client
                        .ReleaseBuffer(frames_to_write as u32, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)
                };
                return Ok(());
            }

            // SAFETY: `dst_ptr` is valid for `bytes_to_copy` bytes until `ReleaseBuffer`.
            let dst_slice = unsafe { std::slice::from_raw_parts_mut(dst_ptr, bytes_to_copy) };
            for slot in dst_slice.iter_mut() {
                *slot = queue.pop_front().unwrap_or(0);
            }
            unsafe { self.render_client.ReleaseBuffer(frames_to_write as u32, 0) }
                .map_err(|e| e.code())
        }
    }

    impl Drop for MicWasapiOutput {
        fn drop(&mut self) {
            // SAFETY: Stops the WASAPI render stream cleanly before releasing COM interfaces.
            let _ = unsafe { self.audio_client.Stop() };
        }
    }

    pub(super) fn run_mic_render_loop(
        rx: std::sync::mpsc::Receiver<MicRenderCmd>,
        self_pid_loopback_excluded: Arc<AtomicBool>,
    ) {
        use std::collections::VecDeque;
        use std::sync::mpsc::RecvTimeoutError;

        let _com = match ComGuard::init_multithreaded() {
            Ok(g) => g,
            Err(err) => {
                tracing::warn!(error = %err, "HostMicRenderer COM init failed; mic playback disabled");
                return;
            }
        };

        let mut decoder: Option<OpusMonoDecoder> = OpusMonoDecoder::new().ok();
        let mut output: Option<MicWasapiOutput> = None;
        let mut pcm_queue: VecDeque<u8> = VecDeque::with_capacity(32 * 1024);
        let mut scratch: Vec<u8> = Vec::with_capacity(8192);
        let mut last_packet_at = Instant::now();
        let mut last_seq: Option<u16> = None;
        let mut out_of_order_streak: u8 = 0;
        let mut open_retry_after: Option<Instant> = None;
        let mut larsen_warn_logged = false;

        loop {
            let wait_timeout = if !pcm_queue.is_empty() {
                Duration::from_millis(8)
            } else if output.is_some() {
                Duration::from_millis(50)
            } else {
                Duration::from_millis(250)
            };

            let cmd = match rx.recv_timeout(wait_timeout) {
                Ok(c) => Some(c),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            };

            match cmd {
                Some(MicRenderCmd::Reset) => {
                    pcm_queue.clear();
                    output = None;
                    last_seq = None;
                    out_of_order_streak = 0;
                    open_retry_after = None;
                    larsen_warn_logged = false;
                    decoder = OpusMonoDecoder::new().ok();
                    continue;
                }
                Some(MicRenderCmd::Packet { seq, opus_data }) => {
                    let gap_exceeded = last_packet_at.elapsed() >= Duration::from_secs(1);
                    if !accept_mic_sequence(
                        &mut last_seq,
                        &mut out_of_order_streak,
                        seq,
                        gap_exceeded,
                    ) {
                        continue;
                    }
                    last_packet_at = Instant::now();

                    let self_excluded = self_pid_loopback_excluded.load(Ordering::Acquire);
                    // Live Larsen safety guard: if we were rendering onto the default speaker and
                    // loopback self-PID exclusion turns off (e.g. per-app exclude switched to Discord),
                    // immediately close the default render stream and drop incoming mic frames.
                    if output
                        .as_ref()
                        .is_some_and(|out| !out.is_virtual_cable && !self_excluded)
                    {
                        output = None;
                        pcm_queue.clear();
                        if !larsen_warn_logged {
                            tracing::warn!(
                                "HostMicRenderer paused default render fallback to prevent Larsen feedback: install VB-Audio Virtual Cable / VoiceMeeter or disable competing process audio exclusion on Windows 10 2004+"
                            );
                            larsen_warn_logged = true;
                        }
                        open_retry_after = Some(Instant::now() + Duration::from_secs(1));
                        continue;
                    }

                    if output.is_none()
                        && open_retry_after.is_none_or(|t| Instant::now() >= t)
                    {
                        match MicWasapiOutput::open(self_excluded) {
                            Ok(out) => {
                                output = Some(out);
                                open_retry_after = None;
                                larsen_warn_logged = false;
                            }
                            Err(MicOpenError::LarsenBlocked) => {
                                if !larsen_warn_logged {
                                    tracing::warn!(
                                        "HostMicRenderer dropping remote microphone audio to prevent acoustic Larsen feedback: no virtual audio cable (VB-Cable / VoiceMeeter) detected and WASAPI self-PID loopback exclusion (Windows 10 2004+) is not active"
                                    );
                                    larsen_warn_logged = true;
                                }
                                open_retry_after = Some(Instant::now() + Duration::from_secs(1));
                            }
                            Err(MicOpenError::Wasapi(err)) => {
                                tracing::warn!(
                                    error = %err,
                                    "HostMicRenderer failed to open WASAPI render endpoint"
                                );
                                open_retry_after = Some(Instant::now() + Duration::from_secs(2));
                            }
                        }
                    }

                    if let (Some(out), Some(dec)) = (output.as_ref(), decoder.as_mut())
                    {
                        if let Ok(mono_pcm) = dec.decode_i16(&opus_data) {
                            scratch.clear();
                            convert_mono_48k_to_mix_bytes(
                                &mono_pcm,
                                out.sample_rate,
                                out.channels,
                                out.sample_fmt,
                                &mut scratch,
                            );
                            pcm_queue.extend(scratch.iter().copied());
                            let max_bytes = ((usize::try_from(out.sample_rate).unwrap_or(48_000)
                                * MIC_MAX_QUEUED_MS)
                                / 1_000)
                                * out.frame_bytes;
                            if max_bytes > 0 && pcm_queue.len() > max_bytes {
                                let drop_frames =
                                    (pcm_queue.len() - max_bytes).div_ceil(out.frame_bytes);
                                let drop_bytes =
                                    (drop_frames * out.frame_bytes).min(pcm_queue.len());
                                pcm_queue.drain(..drop_bytes);
                            }
                        }
                    }
                }
                None => {}
            }

            if let Some(ref out) = output {
                if !pcm_queue.is_empty() {
                    if let Err(hr) = out.write_bytes(&mut pcm_queue) {
                        if hr == AUDCLNT_E_DEVICE_INVALIDATED {
                            tracing::info!(
                                "HostMicRenderer audio device invalidated; reopening on next packet"
                            );
                        } else {
                            tracing::debug!(
                                hresult = format_args!("0x{:08x}", hr.0 as u32),
                                "HostMicRenderer write failed; resetting stream"
                            );
                        }
                        output = None;
                        pcm_queue.clear();
                        open_retry_after = Some(Instant::now() + Duration::from_millis(300));
                    }
                } else if last_packet_at.elapsed() >= MIC_IDLE_RELEASE_TIMEOUT {
                    output = None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use velox_core::audio::{
        OpusAudioEncoder, AUDIO_DEFAULT_BITRATE_BPS, AUDIO_FRAME_PCM_LEN,
        AUDIO_FRAME_SAMPLES_PER_CH,
    };

    #[test]
    fn resampler_converts_float32_mono_int16_stereo_and_44100_to_48000_opus() {
        // 1. Direct 48 kHz mono float32 -> stereo i16.
        let mut r48 = StereoLinearResampler::new(AUDIO_SAMPLE_RATE);
        let mut raw_mono = Vec::with_capacity(AUDIO_FRAME_SAMPLES_PER_CH * 4);
        for i in 0..AUDIO_FRAME_SAMPLES_PER_CH {
            let s = (2.0 * std::f32::consts::PI * 440.0 * (i as f32) / 48_000.0).sin() * 0.5;
            raw_mono.extend_from_slice(&s.to_le_bytes());
        }
        let mut pcm = Vec::new();
        r48.push_raw(
            &raw_mono,
            AUDIO_FRAME_SAMPLES_PER_CH,
            1,
            RawSampleFormat::Float32,
            false,
            &mut pcm,
        );
        assert_eq!(pcm.len(), AUDIO_FRAME_PCM_LEN);
        assert_eq!(pcm[0], pcm[1]);

        // 2. Verify produced 48 kHz stereo PCM encodes cleanly with OpusAudioEncoder.
        let mut enc = OpusAudioEncoder::new(AUDIO_DEFAULT_BITRATE_BPS).expect("opus encoder");
        let opus = enc.encode_i16(&pcm).expect("encode opus packet");
        assert!(!opus.is_empty());

        // 3. 44.1 kHz int16 stereo -> 48 kHz stereo resampling produces ~960 stereo frames for 882 src frames.
        let mut r44 = StereoLinearResampler::new(44_100);
        let mut raw_44 = Vec::with_capacity(882 * 4);
        for _ in 0..882 {
            raw_44.extend_from_slice(&1000i16.to_le_bytes());
            raw_44.extend_from_slice(&(-1000i16).to_le_bytes());
        }
        let mut resampled = Vec::new();
        r44.push_raw(&raw_44, 882, 2, RawSampleFormat::Int16, false, &mut resampled);
        let out_frames = resampled.len() / 2;
        assert!(
            (958..=962).contains(&out_frames),
            "expected ~960 frames at 48kHz, got {out_frames}"
        );
        r44.reset();
    }

    #[test]
    fn select_root_process_pid_picks_tree_root_case_insensitively() {
        let procs = [
            (100, 4, "explorer.exe"),
            (5200, 100, "Discord.exe"),
            (5240, 5200, "Discord.exe"),
            (5310, 5200, "discord.exe"),
            (5100, 5240, "Discord.exe"), // even a lower PID child must not beat root 5200
        ];
        assert_eq!(select_root_process_pid(&procs, "discord.exe"), Some(5200));
        assert_eq!(select_root_process_pid(&procs, "  DISCORD.EXE "), Some(5200));
        assert_eq!(select_root_process_pid(&procs, "teamspeak.exe"), None);
        assert_eq!(select_root_process_pid(&procs, ""), None);
    }

    #[test]
    fn mic_device_picker_prioritizes_virtual_cables_and_converts_mono_opus() {
        let with_cable = [
            "Realtek(R) Audio Speakers",
            "VoiceMeeter Input (VB-Audio VoiceMeeter VAIO)",
            "CABLE Input (VB-Audio Virtual Cable)",
        ];
        assert_eq!(pick_preferred_mic_device_index(&with_cable), Some(2));

        let with_voicemeeter = [
            "Speakers",
            "VB-Audio Hi-Fi Cable",
            "VoiceMeeter Input (VB-Audio)",
        ];
        assert_eq!(pick_preferred_mic_device_index(&with_voicemeeter), Some(2));

        let with_vbaudio = ["Speakers", "VB-Audio Virtual Device"];
        assert_eq!(pick_preferred_mic_device_index(&with_vbaudio), Some(1));

        let regular_only = ["Realtek Speakers", "NVIDIA High Definition Audio"];
        assert_eq!(pick_preferred_mic_device_index(&regular_only), None);

        // Larsen-prevention routing policy:
        // 1. Virtual cable always allowed even when self-PID loopback exclusion is unavailable.
        assert_eq!(
            decide_mic_render_endpoint(&with_cable, false),
            MicRenderEndpointDecision::VirtualCable(2)
        );
        assert_eq!(
            decide_mic_render_endpoint(&with_cable, true),
            MicRenderEndpointDecision::VirtualCable(2)
        );
        // 2. No virtual cable: fallback to default eRender ONLY when self-PID is excluded.
        assert_eq!(
            decide_mic_render_endpoint(&regular_only, true),
            MicRenderEndpointDecision::DefaultRenderFallback
        );
        // 3. No virtual cable + self-PID NOT excluded: strictly blocked to avoid Larsen feedback.
        assert_eq!(
            decide_mic_render_endpoint(&regular_only, false),
            MicRenderEndpointDecision::BlockedLarsenRisk
        );

        // Verify 48 kHz mono -> 48 kHz stereo Float32 and 44.1 kHz Int16 conversion.
        let mono_src = vec![16_384i16; 960];
        let mut f32_out = Vec::new();
        convert_mono_48k_to_mix_bytes(&mono_src, 48_000, 2, RawSampleFormat::Float32, &mut f32_out);
        assert_eq!(f32_out.len(), 960 * 2 * 4);
        let s0 = f32::from_le_bytes([f32_out[0], f32_out[1], f32_out[2], f32_out[3]]);
        assert!((s0 - 0.5).abs() < 0.001);

        let mut i16_44k = Vec::new();
        convert_mono_48k_to_mix_bytes(&mono_src, 44_100, 2, RawSampleFormat::Int16, &mut i16_44k);
        let frames_44k = i16_44k.len() / 4;
        assert!((880..=884).contains(&frames_44k));

        // Verify sequence gate handles duplicates, idle gaps, and stream resets cleanly.
        let mut last = None;
        let mut streak = 0u8;
        assert!(accept_mic_sequence(&mut last, &mut streak, 10, false));
        assert!(accept_mic_sequence(&mut last, &mut streak, 11, false));
        assert!(!accept_mic_sequence(&mut last, &mut streak, 11, false)); // duplicate dropped
        assert!(!accept_mic_sequence(&mut last, &mut streak, 9, false)); // old packet dropped
        // 3rd consecutive out-of-window packet treats stream as restarted (e.g. client mic toggle).
        assert!(accept_mic_sequence(&mut last, &mut streak, 1, false));
        assert_eq!(last, Some(1));
        // Idle gap (>= 1s) accepts seq=0 immediately.
        assert!(accept_mic_sequence(&mut last, &mut streak, 0, true));
        assert_eq!(last, Some(0));
    }

    #[cfg(windows)]
    #[test]
    fn process_loopback_com_handler_supports_agile_and_releases_cleanly() {
        platform::verify_com_handler_abi();
    }
}
