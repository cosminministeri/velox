use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use velox_core::audio::{AUDIO_CHANNELS, AUDIO_SAMPLE_RATE, MIC_FRAME_SAMPLES};
use velox_core::transport::QuicClientSession;

const AUDIO_QUEUE_CAPACITY: usize = 32;

/// Target WASAPI mix sample format supported by the audio player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    Float32,
    Int16,
}

/// Source WASAPI capture sample format supported by [`MicCapturer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureSampleFormat {
    Float32,
    Int16,
    Int24,
    Int32,
}

/// Converts raw interleaved WASAPI capture bytes into mono normalized `f32` samples (`[-1.0, 1.0]`)
/// by averaging all channels of each frame.
pub fn downmix_capture_bytes_to_mono_f32(
    raw: &[u8],
    channels: u16,
    format: CaptureSampleFormat,
    out: &mut Vec<f32>,
) {
    let ch = usize::from(channels);
    if ch == 0 || raw.is_empty() {
        return;
    }
    let sample_bytes = match format {
        CaptureSampleFormat::Float32 | CaptureSampleFormat::Int32 => 4usize,
        CaptureSampleFormat::Int24 => 3usize,
        CaptureSampleFormat::Int16 => 2usize,
    };
    let frame_bytes = ch.saturating_mul(sample_bytes);
    if frame_bytes == 0 || raw.len() < frame_bytes {
        return;
    }
    let frames = raw.len() / frame_bytes;
    out.reserve(frames);
    let inv_ch = 1.0f32 / (ch as f32);

    for frame_idx in 0..frames {
        let base = frame_idx * frame_bytes;
        let mut sum = 0.0f32;
        for c in 0..ch {
            let off = base + c * sample_bytes;
            let sample = match format {
                CaptureSampleFormat::Float32 => {
                    let v = f32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
                    if v.is_finite() {
                        v.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    }
                }
                CaptureSampleFormat::Int16 => {
                    let v = i16::from_le_bytes([raw[off], raw[off + 1]]);
                    f32::from(v) / 32_768.0
                }
                CaptureSampleFormat::Int24 => {
                    // Sign-extend 24-bit little-endian signed integer into i32.
                    let raw_i32 =
                        i32::from_le_bytes([0, raw[off], raw[off + 1], raw[off + 2]]) >> 8;
                    (raw_i32 as f32) / 8_388_608.0
                }
                CaptureSampleFormat::Int32 => {
                    let v =
                        i32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
                    (v as f32) / 2_147_483_648.0
                }
            };
            sum += sample;
        }
        out.push((sum * inv_ch).clamp(-1.0, 1.0));
    }
}

/// Click-free streaming linear-interpolation resampler producing 48 kHz mono `i16` PCM frames
/// (`MIC_FRAME_SAMPLES == 960` samples / 20 ms) suitable for `OpusMonoEncoder`.
pub struct MonoResampler48k {
    src_rate: u32,
    phase: f64,
    prev_sample: Option<f32>,
    pending: Vec<i16>,
}

impl MonoResampler48k {
    const MAX_PENDING_SAMPLES: usize = MIC_FRAME_SAMPLES * 5;

    pub fn new(src_rate: u32) -> Self {
        Self {
            src_rate: src_rate.max(1),
            phase: 0.0,
            prev_sample: None,
            pending: Vec::with_capacity(MIC_FRAME_SAMPLES * 2),
        }
    }

    #[inline]
    fn f32_to_i16(s: f32) -> i16 {
        if !s.is_finite() {
            return 0;
        }
        let scaled = (s.clamp(-1.0, 1.0) * 32_767.0).round();
        scaled.clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16
    }

    /// Pushes mono `f32` samples captured at `src_rate` and appends resampled 48 kHz `i16`
    /// samples into the internal FIFO buffer.
    pub fn push_mono_f32(&mut self, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }

        if self.src_rate == AUDIO_SAMPLE_RATE {
            self.pending.reserve(samples.len());
            for &s in samples {
                self.pending.push(Self::f32_to_i16(s));
            }
            self.prev_sample = samples.last().copied();
            self.trim_excess();
            return;
        }

        let step = f64::from(self.src_rate) / f64::from(AUDIO_SAMPLE_RATE);
        let len_f = samples.len() as f64;
        let prev = self.prev_sample.unwrap_or(samples[0]);

        while self.phase < len_f {
            let sample = if self.phase < 0.0 {
                let frac = (self.phase + 1.0).clamp(0.0, 1.0) as f32;
                prev + (samples[0] - prev) * frac
            } else {
                let idx = self.phase as usize;
                let frac = (self.phase - (idx as f64)) as f32;
                let s0 = samples[idx];
                if idx + 1 < samples.len() {
                    let s1 = samples[idx + 1];
                    s0 + (s1 - s0) * frac
                } else {
                    // Stop cleanly at boundary; next packet will interpolate from `prev_sample`.
                    break;
                }
            };
            self.pending.push(Self::f32_to_i16(sample));
            self.phase += step;
        }

        // Shift phase relative to the next chunk so `-1.0 <= phase < 0.0` interpolates cleanly
        // between `prev_sample` (the last sample of this chunk) and `next_chunk[0]`.
        self.phase -= len_f;
        self.prev_sample = samples.last().copied();
        self.trim_excess();
    }

    /// Pushes `src_frames` of digital silence captured at `src_rate` (used for
    /// `AUDCLNT_BUFFERFLAGS_SILENT`).
    pub fn push_silence_frames(&mut self, src_frames: usize) {
        if src_frames == 0 {
            return;
        }
        let zeros = vec![0.0f32; src_frames.min(16_384)];
        let mut remaining = src_frames;
        while remaining > 0 {
            let chunk = remaining.min(zeros.len());
            self.push_mono_f32(&zeros[..chunk]);
            remaining -= chunk;
        }
    }

    /// Drains the next complete 20 ms (`960`-sample) 48 kHz mono `i16` frame if available.
    pub fn pop_frame(&mut self) -> Option<[i16; MIC_FRAME_SAMPLES]> {
        if self.pending.len() < MIC_FRAME_SAMPLES {
            return None;
        }
        let mut frame = [0i16; MIC_FRAME_SAMPLES];
        frame.copy_from_slice(&self.pending[..MIC_FRAME_SAMPLES]);
        self.pending.drain(..MIC_FRAME_SAMPLES);
        Some(frame)
    }

    fn trim_excess(&mut self) {
        if self.pending.len() > Self::MAX_PENDING_SAMPLES {
            let excess = self.pending.len() - Self::MAX_PENDING_SAMPLES;
            self.pending.drain(..excess);
        }
    }
}

/// Linear-interpolation resampler for interleaved stereo (`2ch`) 16-bit PCM.
pub fn resample_stereo_i16(src: &[i16], src_rate: u32, dst_rate: u32) -> Vec<i16> {
    if src.len() < AUDIO_CHANNELS || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }
    let src_frames = src.len() / AUDIO_CHANNELS;
    if src_rate == dst_rate {
        return src[..src_frames * AUDIO_CHANNELS].to_vec();
    }
    if src_frames == 1 {
        let dst_frames = (u64::from(dst_rate) / u64::from(src_rate)).max(1) as usize;
        let mut out = Vec::with_capacity(dst_frames * AUDIO_CHANNELS);
        for _ in 0..dst_frames {
            out.push(src[0]);
            out.push(src[1]);
        }
        return out;
    }

    let dst_frames =
        ((src_frames as u64 * u64::from(dst_rate)) / u64::from(src_rate)).max(1) as usize;
    let mut out = Vec::with_capacity(dst_frames * AUDIO_CHANNELS);
    let step = f64::from(src_rate) / f64::from(dst_rate);
    let max_frame = src_frames - 1;

    for i in 0..dst_frames {
        let pos = (i as f64) * step;
        let idx = (pos as usize).min(max_frame);
        let next = (idx + 1).min(max_frame);
        let frac = pos - (idx as f64);

        let l0 = f64::from(src[idx * AUDIO_CHANNELS]);
        let r0 = f64::from(src[idx * AUDIO_CHANNELS + 1]);
        let l1 = f64::from(src[next * AUDIO_CHANNELS]);
        let r1 = f64::from(src[next * AUDIO_CHANNELS + 1]);

        let l = (l0 + (l1 - l0) * frac)
            .round()
            .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
        let r = (r0 + (r1 - r0) * frac)
            .round()
            .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
        out.push(l);
        out.push(r);
    }

    out
}

/// Converts interleaved stereo `i16` PCM into packed little-endian bytes for the target
/// WASAPI mix format (`dst_channels` channels, `Float32` or `Int16`).
pub fn convert_stereo_i16_to_mix_bytes(
    stereo_pcm: &[i16],
    dst_channels: u16,
    format: SampleFormat,
    out: &mut Vec<u8>,
) {
    let ch = usize::from(dst_channels);
    if ch == 0 || stereo_pcm.len() < AUDIO_CHANNELS {
        return;
    }
    let frames = stereo_pcm.len() / AUDIO_CHANNELS;
    let sample_bytes = match format {
        SampleFormat::Float32 => 4,
        SampleFormat::Int16 => 2,
    };
    out.reserve(frames * ch * sample_bytes);

    for frame in stereo_pcm.as_chunks::<AUDIO_CHANNELS>().0 {
        let left = frame[0];
        let right = frame[1];
        match format {
            SampleFormat::Float32 => {
                let lf = f32::from(left) / 32_768.0;
                let rf = f32::from(right) / 32_768.0;
                if ch == 1 {
                    let mono = (lf + rf) * 0.5;
                    out.extend_from_slice(&mono.to_le_bytes());
                } else {
                    out.extend_from_slice(&lf.to_le_bytes());
                    out.extend_from_slice(&rf.to_le_bytes());
                    for _ in 2..ch {
                        out.extend_from_slice(&0.0f32.to_le_bytes());
                    }
                }
            }
            SampleFormat::Int16 => {
                if ch == 1 {
                    let mono = ((i32::from(left) + i32::from(right)) / 2) as i16;
                    out.extend_from_slice(&mono.to_le_bytes());
                } else {
                    out.extend_from_slice(&left.to_le_bytes());
                    out.extend_from_slice(&right.to_le_bytes());
                    for _ in 2..ch {
                        out.extend_from_slice(&0i16.to_le_bytes());
                    }
                }
            }
        }
    }
}

/// Dedicated OS-thread WASAPI low-latency audio player fed with Opus packets.
pub struct AudioPlayer {
    tx: Option<SyncSender<Vec<u8>>>,
    thread: Option<JoinHandle<()>>,
    muted: Arc<AtomicBool>,
}

impl AudioPlayer {
    /// Spawns the background WASAPI audio playback thread.
    ///
    /// If no audio output device is available (e.g. headless machine), the thread logs a warning
    /// and exits gracefully without interrupting the viewer session.
    pub fn spawn() -> Self {
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(AUDIO_QUEUE_CAPACITY);
        let muted = Arc::new(AtomicBool::new(false));
        let muted_flag = Arc::clone(&muted);
        let handle = thread::Builder::new()
            .name("velox-wasapi-audio".to_owned())
            .spawn(move || {
                #[cfg(windows)]
                win_impl::run_wasapi_loop(rx, muted_flag);
                #[cfg(not(windows))]
                {
                    let _ = (rx, muted_flag);
                }
            });

        match handle {
            Ok(thread) => Self {
                tx: Some(tx),
                thread: Some(thread),
                muted,
            },
            Err(err) => {
                tracing::warn!(error = %err, "failed to spawn audio playback thread");
                Self {
                    tx: None,
                    thread: None,
                    muted,
                }
            }
        }
    }

    /// Returns a shared mute toggle handle so UI components can mute/unmute local WASAPI output
    /// atomically without locking.
    pub fn mute_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.muted)
    }

    /// Enqueues an incoming Opus packet without blocking; drops if muted or if the playback queue
    /// is full to preserve low latency.
    pub fn push_opus_packet(&self, packet: Vec<u8>) {
        if self.muted.load(Ordering::Relaxed) {
            return;
        }
        if let Some(ref tx) = self.tx {
            let _ = tx.try_send(packet);
        }
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Callback invoked when [`MicCapturer`] automatically disables itself due to missing or
/// permanently lost capture hardware so the UI can refresh its toggle state honestly.
pub type MicStatusCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// Privacy-strict bidirectional WASAPI microphone capturer (`eCapture` -> 48 kHz mono Opus ->
/// `QuicClientSession::send_mic_audio`).
///
/// Controlled by `mic_enabled: Arc<AtomicBool>` (**DEFAULT `false` for privacy!**):
/// - While `mic_enabled == false`, ZERO WASAPI capture handles are opened.
/// - Opens the microphone ONLY when toggled `true`, and closes & releases all COM/WASAPI
///   resources immediately on deactivation or `Drop`.
pub struct MicCapturer {
    enabled: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    wake: Arc<(Mutex<()>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl MicCapturer {
    /// Spawns the standby microphone capture worker (strictly OFF by default!).
    pub fn spawn(
        session: Arc<QuicClientSession>,
        on_unavailable: Option<MicStatusCallback>,
    ) -> Self {
        let enabled = Arc::new(AtomicBool::new(false));
        let shutdown = Arc::new(AtomicBool::new(false));
        let wake = Arc::new((Mutex::new(()), Condvar::new()));

        let en_t = Arc::clone(&enabled);
        let sd_t = Arc::clone(&shutdown);
        let wake_t = Arc::clone(&wake);

        let handle = thread::Builder::new()
            .name("velox-wasapi-mic".to_owned())
            .spawn(move || {
                #[cfg(windows)]
                win_impl::run_wasapi_mic_loop(session, en_t, sd_t, wake_t, on_unavailable);
                #[cfg(not(windows))]
                {
                    let _ = (session, en_t, sd_t, wake_t, on_unavailable);
                }
            });

        match handle {
            Ok(thread) => Self {
                enabled,
                shutdown,
                wake,
                thread: Some(thread),
            },
            Err(err) => {
                tracing::warn!(error = %err, "failed to spawn microphone capture thread");
                Self {
                    enabled,
                    shutdown,
                    wake,
                    thread: None,
                }
            }
        }
    }

    /// Returns the shared `Arc<AtomicBool>` controlling microphone activation (default `false`).
    pub fn enabled_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.enabled)
    }

    /// Returns a thread-safe wake closure that can be invoked after toggling `enabled_flag()`
    /// so the standby worker opens or releases the WASAPI microphone with zero polling delay.
    pub fn wake_notifier(&self) -> Arc<dyn Fn() + Send + Sync> {
        let wake = Arc::clone(&self.wake);
        Arc::new(move || {
            let _lock = wake.0.lock();
            wake.1.notify_all();
        })
    }

    /// Stops microphone capture, releases the WASAPI capture handle immediately, and joins the worker.
    pub fn stop(&mut self) {
        self.enabled.store(false, Ordering::Release);
        self.shutdown.store(true, Ordering::Release);
        {
            let _lock = self.wake.0.lock();
            self.wake.1.notify_all();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for MicCapturer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(windows)]
mod win_impl {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{Receiver, RecvTimeoutError};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    use velox_core::audio::{
        OpusAudioDecoder, OpusMonoEncoder, AUDIO_SAMPLE_RATE, MIC_DEFAULT_BITRATE_BPS,
    };
    use velox_core::transport::QuicClientSession;
    use windows::core::{IUnknown, GUID};
    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::Media::Audio::{
        eCapture, eCommunications, eConsole, eRender, IAudioCaptureClient, IAudioClient,
        IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT,
        AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_SHAREMODE_SHARED, WAVEFORMATEX,
        WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_MULTITHREADED,
    };

    use super::{
        convert_stereo_i16_to_mix_bytes, downmix_capture_bytes_to_mono_f32, resample_stereo_i16,
        CaptureSampleFormat, MicStatusCallback, MonoResampler48k, SampleFormat,
    };

    const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 0x0003;
    const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;
    const KSDATAFORMAT_SUBTYPE_PCM: GUID =
        GUID::from_u128(0x0000_0001_0000_0010_8000_00aa_0038_9b71);
    const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
        GUID::from_u128(0x0000_0003_0000_0010_8000_00aa_0038_9b71);

    /// 60 ms WASAPI shared-mode buffer (in 100-nanosecond reference time units).
    const WASAPI_BUFFER_DURATION_HNS: i64 = 600_000;
    /// Cap pending decoded audio queue at ~100 ms to avoid stale latency buildup.
    const MAX_QUEUED_AUDIO_MS: usize = 100;
    /// Backoff before re-initializing WASAPI after `AUDCLNT_E_DEVICE_INVALIDATED`.
    const REINIT_BACKOFF_MS: u64 = 200;
    const REINIT_BACKOFF: Duration = Duration::from_millis(REINIT_BACKOFF_MS);
    /// Maximum consecutive re-initialization failures before giving up gracefully.
    const MAX_CONSECUTIVE_REINIT_FAILURES: u32 = 5;

    struct ComGuard {
        should_uninit: bool,
    }

    impl ComGuard {
        fn init() -> Result<Self, String> {
            // SAFETY: Initializes COM MTA on the dedicated audio playback thread.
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
                // SAFETY: Pairs with the successful `CoInitializeEx` on this thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    struct MixFormatGuard(*mut WAVEFORMATEX);

    impl Drop for MixFormatGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `GetMixFormat` allocates via `CoTaskMemAlloc`.
                unsafe { CoTaskMemFree(Some(self.0.cast())) };
            }
        }
    }

    struct AudioStopGuard<'a>(&'a IAudioClient);

    impl Drop for AudioStopGuard<'_> {
        fn drop(&mut self) {
            // SAFETY: Stops the started WASAPI stream cleanly before releasing COM interfaces.
            let _ = unsafe { self.0.Stop() };
        }
    }

    /// RAII guard guaranteeing `IAudioRenderClient::ReleaseBuffer` is always called after
    /// `GetBuffer` succeeds; falls back to `AUDCLNT_BUFFERFLAGS_SILENT` if dropped early.
    struct RenderBufferGuard<'a> {
        client: &'a IAudioRenderClient,
        frames: u32,
        released: bool,
    }

    impl<'a> RenderBufferGuard<'a> {
        const fn new(client: &'a IAudioRenderClient, frames: u32) -> Self {
            Self {
                client,
                frames,
                released: false,
            }
        }

        fn release(mut self, flags: u32) -> windows::core::Result<()> {
            self.released = true;
            // SAFETY: Pairs with the successful `IAudioRenderClient::GetBuffer(self.frames)`.
            unsafe { self.client.ReleaseBuffer(self.frames, flags) }
        }
    }

    impl Drop for RenderBufferGuard<'_> {
        fn drop(&mut self) {
            if !self.released {
                // SAFETY: Releases the acquired WASAPI render buffer as silent so uninitialized
                // audio memory is never played if the caller exits or unwinds early.
                let _ = unsafe {
                    self.client
                        .ReleaseBuffer(self.frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)
                };
            }
        }
    }

    enum SessionOutcome {
        ChannelClosed,
        DeviceInvalidated,
        InitFailed(String),
        Fatal(String),
    }

    /// Sleeps up to `duration` while discarding stale Opus packets and exiting immediately
    /// if the channel disconnects.
    fn wait_backoff_draining(rx: &Receiver<Vec<u8>>, duration: Duration) -> bool {
        let start = Instant::now();
        loop {
            let Some(remaining) = duration.checked_sub(start.elapsed()) else {
                return true;
            };
            if remaining.is_zero() {
                return true;
            }
            match rx.recv_timeout(remaining) {
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => return true,
                Err(RecvTimeoutError::Disconnected) => return false,
            }
        }
    }

    fn inspect_mix_format(mix_ptr: *const WAVEFORMATEX) -> Result<(u32, u16, SampleFormat), String> {
        if mix_ptr.is_null() {
            return Err("GetMixFormat returned null pointer".to_owned());
        }
        // SAFETY: `mix_ptr` is a valid `WAVEFORMATEX` returned by `IAudioClient::GetMixFormat`.
        let wf: WAVEFORMATEX = unsafe { std::ptr::read_unaligned(mix_ptr) };
        let tag = wf.wFormatTag;
        let channels = wf.nChannels;
        let sample_rate = wf.nSamplesPerSec;
        let bits = wf.wBitsPerSample;
        let cb_size = wf.cbSize;

        if channels == 0 || sample_rate == 0 {
            return Err(format!(
                "invalid mix format channels={channels} rate={sample_rate}"
            ));
        }

        let format = if tag == WAVE_FORMAT_EXTENSIBLE_TAG && cb_size >= 22 {
            // SAFETY: `cbSize >= 22` guarantees the `WAVEFORMATEXTENSIBLE` trailer is present.
            let ext: WAVEFORMATEXTENSIBLE = unsafe { std::ptr::read_unaligned(mix_ptr.cast()) };
            let subformat = ext.SubFormat;
            if subformat == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT && bits == 32 {
                SampleFormat::Float32
            } else if subformat == KSDATAFORMAT_SUBTYPE_PCM && bits == 16 {
                SampleFormat::Int16
            } else {
                return Err(format!(
                    "unsupported WAVEFORMATEXTENSIBLE subformat={subformat:?} bits={bits}"
                ));
            }
        } else if tag == WAVE_FORMAT_IEEE_FLOAT_TAG && bits == 32 {
            SampleFormat::Float32
        } else if tag == WAVE_FORMAT_PCM as u16 && bits == 16 {
            SampleFormat::Int16
        } else {
            return Err(format!(
                "unsupported WASAPI mix format tag={tag} bits={bits}"
            ));
        };

        Ok((sample_rate, channels, format))
    }

    pub fn run_wasapi_loop(rx: Receiver<Vec<u8>>, muted: Arc<AtomicBool>) {
        let _com = match ComGuard::init() {
            Ok(guard) => guard,
            Err(err) => {
                tracing::warn!(error = %err, "WASAPI audio disabled");
                return;
            }
        };

        let mut decoder = match OpusAudioDecoder::new() {
            Ok(dec) => dec,
            Err(err) => {
                tracing::warn!(error = %err, "failed to initialize Opus audio decoder");
                return;
            }
        };

        let mut has_started_once = false;
        let mut consecutive_reinit_failures = 0u32;
        let mut rapid_invalidations = 0u32;

        loop {
            let session_start = Instant::now();
            match run_wasapi_session(&rx, &mut decoder, &mut has_started_once, &muted) {
                SessionOutcome::ChannelClosed => break,
                SessionOutcome::DeviceInvalidated => {
                    consecutive_reinit_failures = 0;
                    if session_start.elapsed() >= Duration::from_secs(2) {
                        rapid_invalidations = 1;
                    } else {
                        rapid_invalidations += 1;
                    }
                    if rapid_invalidations > MAX_CONSECUTIVE_REINIT_FAILURES {
                        tracing::warn!(
                            count = rapid_invalidations,
                            "WASAPI endpoint invalidated repeatedly; stopping audio playback"
                        );
                        break;
                    }
                    tracing::info!(
                        backoff_ms = REINIT_BACKOFF_MS,
                        "WASAPI audio endpoint invalidated; re-initializing after backoff"
                    );
                    if !wait_backoff_draining(&rx, REINIT_BACKOFF) {
                        break;
                    }
                }
                SessionOutcome::InitFailed(err) => {
                    if !has_started_once {
                        tracing::warn!(error = %err, "WASAPI audio playback unavailable");
                        break;
                    }
                    consecutive_reinit_failures += 1;
                    if consecutive_reinit_failures >= MAX_CONSECUTIVE_REINIT_FAILURES {
                        tracing::warn!(
                            attempts = consecutive_reinit_failures,
                            error = %err,
                            "WASAPI audio re-initialization failed; stopping audio playback"
                        );
                        break;
                    }
                    tracing::warn!(
                        attempt = consecutive_reinit_failures,
                        backoff_ms = REINIT_BACKOFF_MS,
                        error = %err,
                        "WASAPI audio re-initialization failed; retrying after backoff"
                    );
                    if !wait_backoff_draining(&rx, REINIT_BACKOFF) {
                        break;
                    }
                }
                SessionOutcome::Fatal(err) => {
                    tracing::warn!(error = %err, "WASAPI audio playback stopped");
                    break;
                }
            }
        }
    }

    fn run_wasapi_session(
        rx: &Receiver<Vec<u8>>,
        decoder: &mut OpusAudioDecoder,
        has_started_once: &mut bool,
        muted: &AtomicBool,
    ) -> SessionOutcome {
        // SAFETY: COM is initialized via `ComGuard` for the entire lifetime of this function.
        let enumerator: IMMDeviceEnumerator = match unsafe {
            CoCreateInstance(&MMDeviceEnumerator, Option::<&IUnknown>::None, CLSCTX_ALL)
        } {
            Ok(e) => e,
            Err(e) => {
                return SessionOutcome::InitFailed(format!(
                    "CoCreateInstance(MMDeviceEnumerator): {e}"
                ))
            }
        };

        let device = match unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) } {
            Ok(d) => d,
            Err(e) => {
                return SessionOutcome::InitFailed(format!("GetDefaultAudioEndpoint: {e}"))
            }
        };

        let audio_client: IAudioClient = match unsafe { device.Activate(CLSCTX_ALL, None) } {
            Ok(c) => c,
            Err(e) => {
                return SessionOutcome::InitFailed(format!("IMMDevice::Activate(IAudioClient): {e}"))
            }
        };

        let mix_ptr = match unsafe { audio_client.GetMixFormat() } {
            Ok(p) => p,
            Err(e) => {
                return SessionOutcome::InitFailed(format!("IAudioClient::GetMixFormat: {e}"))
            }
        };
        let _mix_guard = MixFormatGuard(mix_ptr);

        let (mix_rate, mix_channels, mix_format) = match inspect_mix_format(mix_ptr) {
            Ok(v) => v,
            Err(e) => return SessionOutcome::InitFailed(e),
        };

        if let Err(e) = unsafe {
            audio_client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                0,
                WASAPI_BUFFER_DURATION_HNS,
                0,
                mix_ptr,
                None,
            )
        } {
            return SessionOutcome::InitFailed(format!("IAudioClient::Initialize: {e}"));
        }

        let buffer_frames = match unsafe { audio_client.GetBufferSize() } {
            Ok(n) => n,
            Err(e) => {
                return SessionOutcome::InitFailed(format!("IAudioClient::GetBufferSize: {e}"))
            }
        };
        let render_client: IAudioRenderClient = match unsafe { audio_client.GetService() } {
            Ok(rc) => rc,
            Err(e) => {
                return SessionOutcome::InitFailed(format!(
                    "IAudioClient::GetService(IAudioRenderClient): {e}"
                ))
            }
        };

        if let Err(e) = unsafe { audio_client.Start() } {
            return SessionOutcome::InitFailed(format!("IAudioClient::Start: {e}"));
        }
        let _stop_guard = AudioStopGuard(&audio_client);
        *has_started_once = true;

        let bytes_per_sample = match mix_format {
            SampleFormat::Float32 => 4usize,
            SampleFormat::Int16 => 2usize,
        };
        let frame_bytes = usize::from(mix_channels) * bytes_per_sample;
        let max_queue_bytes =
            ((usize::try_from(mix_rate).unwrap_or(48_000) * MAX_QUEUED_AUDIO_MS) / 1000)
                .max(960)
                * frame_bytes;

        tracing::info!(
            mix_rate,
            mix_channels,
            mix_format = ?mix_format,
            buffer_frames,
            "WASAPI audio playback initialized"
        );

        let mut pending: VecDeque<u8> = VecDeque::with_capacity(max_queue_bytes);
        let mut scratch: Vec<u8> = Vec::with_capacity(frame_bytes * 1024);

        let mut enqueue_opus = |pkt: &[u8],
                                pending: &mut VecDeque<u8>,
                                scratch: &mut Vec<u8>| {
            let Ok(pcm_48k) = decoder.decode_i16(pkt) else {
                return;
            };
            let resampled;
            let pcm_slice: &[i16] = if mix_rate == AUDIO_SAMPLE_RATE {
                &pcm_48k
            } else {
                resampled = resample_stereo_i16(&pcm_48k, AUDIO_SAMPLE_RATE, mix_rate);
                &resampled
            };
            scratch.clear();
            convert_stereo_i16_to_mix_bytes(pcm_slice, mix_channels, mix_format, scratch);
            pending.extend(scratch.iter().copied());
            if pending.len() > max_queue_bytes {
                let excess = pending.len() - max_queue_bytes;
                let aligned_drop = (excess / frame_bytes) * frame_bytes;
                if aligned_drop > 0 {
                    pending.drain(..aligned_drop);
                }
            }
        };

        loop {
            match rx.recv_timeout(Duration::from_millis(5)) {
                Ok(pkt) => {
                    if muted.load(Ordering::Relaxed) {
                        pending.clear();
                        while rx.try_recv().is_ok() {}
                        continue;
                    }
                    enqueue_opus(&pkt, &mut pending, &mut scratch);
                    while let Ok(more) = rx.try_recv() {
                        if muted.load(Ordering::Relaxed) {
                            pending.clear();
                            break;
                        }
                        enqueue_opus(&more, &mut pending, &mut scratch);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    if muted.load(Ordering::Relaxed) {
                        pending.clear();
                        continue;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break SessionOutcome::ChannelClosed,
            }

            if muted.load(Ordering::Relaxed) {
                pending.clear();
                continue;
            }

            let queued_frames = pending.len() / frame_bytes;
            if queued_frames == 0 {
                continue;
            }

            let padding = match unsafe { audio_client.GetCurrentPadding() } {
                Ok(p) => p,
                Err(err) if err.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
                    tracing::warn!("WASAPI audio endpoint invalidated during GetCurrentPadding");
                    break SessionOutcome::DeviceInvalidated;
                }
                Err(err) => break SessionOutcome::Fatal(format!("GetCurrentPadding: {err}")),
            };

            let available_frames = buffer_frames.saturating_sub(padding) as usize;
            let frames_to_write = available_frames.min(queued_frames);
            if frames_to_write == 0 {
                continue;
            }

            let frames_u32 = u32::try_from(frames_to_write).unwrap_or(buffer_frames);
            let dst_ptr = match unsafe { render_client.GetBuffer(frames_u32) } {
                Ok(ptr) => ptr,
                Err(err) if err.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
                    tracing::warn!("WASAPI audio endpoint invalidated during GetBuffer");
                    break SessionOutcome::DeviceInvalidated;
                }
                Err(err) => break SessionOutcome::Fatal(format!("GetBuffer: {err}")),
            };

            let buffer_guard = RenderBufferGuard::new(&render_client, frames_u32);
            let release_flags = match (frames_u32 as usize).checked_mul(frame_bytes) {
                Some(bytes_to_write)
                    if !dst_ptr.is_null()
                        && bytes_to_write > 0
                        && pending.len() >= bytes_to_write =>
                {
                    // SAFETY: `GetBuffer(frames_u32)` grants exclusive write access to
                    // `bytes_to_write` bytes until `ReleaseBuffer` is called.
                    let dst_slice =
                        unsafe { std::slice::from_raw_parts_mut(dst_ptr, bytes_to_write) };
                    for dst_byte in dst_slice.iter_mut() {
                        *dst_byte = pending.pop_front().unwrap_or(0);
                    }
                    0
                }
                _ => {
                    tracing::warn!(
                        frames = frames_u32,
                        null_ptr = dst_ptr.is_null(),
                        "WASAPI GetBuffer returned unusable slice; releasing silent buffer"
                    );
                    AUDCLNT_BUFFERFLAGS_SILENT.0 as u32
                }
            };

            if let Err(err) = buffer_guard.release(release_flags) {
                if err.code() == AUDCLNT_E_DEVICE_INVALIDATED {
                    tracing::warn!("WASAPI audio endpoint invalidated during ReleaseBuffer");
                    break SessionOutcome::DeviceInvalidated;
                }
                break SessionOutcome::Fatal(format!("ReleaseBuffer: {err}"));
            }
        }
    }

    /// RAII guard guaranteeing `IAudioCaptureClient::ReleaseBuffer` is always called after
    /// `GetBuffer` succeeds on a WASAPI capture stream.
    struct CaptureBufferGuard<'a> {
        client: &'a IAudioCaptureClient,
        frames: u32,
    }

    impl Drop for CaptureBufferGuard<'_> {
        fn drop(&mut self) {
            // SAFETY: Pairs with the successful `IAudioCaptureClient::GetBuffer`.
            let _ = unsafe { self.client.ReleaseBuffer(self.frames) };
        }
    }

    fn inspect_capture_mix_format(
        mix_ptr: *const WAVEFORMATEX,
    ) -> Result<(u32, u16, CaptureSampleFormat), String> {
        if mix_ptr.is_null() {
            return Err("GetMixFormat returned null pointer".to_owned());
        }
        // SAFETY: `mix_ptr` is a valid `WAVEFORMATEX` returned by `IAudioClient::GetMixFormat`.
        let wf: WAVEFORMATEX = unsafe { std::ptr::read_unaligned(mix_ptr) };
        let tag = wf.wFormatTag;
        let channels = wf.nChannels;
        let sample_rate = wf.nSamplesPerSec;
        let bits = wf.wBitsPerSample;
        let cb_size = wf.cbSize;

        if channels == 0 || sample_rate == 0 {
            return Err(format!(
                "invalid capture mix format channels={channels} rate={sample_rate}"
            ));
        }

        let format = if tag == WAVE_FORMAT_EXTENSIBLE_TAG && cb_size >= 22 {
            // SAFETY: `cbSize >= 22` guarantees the `WAVEFORMATEXTENSIBLE` trailer is present.
            let ext: WAVEFORMATEXTENSIBLE = unsafe { std::ptr::read_unaligned(mix_ptr.cast()) };
            let subformat = ext.SubFormat;
            if subformat == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT && bits == 32 {
                CaptureSampleFormat::Float32
            } else if subformat == KSDATAFORMAT_SUBTYPE_PCM && bits == 16 {
                CaptureSampleFormat::Int16
            } else if subformat == KSDATAFORMAT_SUBTYPE_PCM && bits == 24 {
                CaptureSampleFormat::Int24
            } else if subformat == KSDATAFORMAT_SUBTYPE_PCM && bits == 32 {
                CaptureSampleFormat::Int32
            } else {
                return Err(format!(
                    "unsupported capture WAVEFORMATEXTENSIBLE subformat={subformat:?} bits={bits}"
                ));
            }
        } else if tag == WAVE_FORMAT_IEEE_FLOAT_TAG && bits == 32 {
            CaptureSampleFormat::Float32
        } else if tag == WAVE_FORMAT_PCM as u16 && bits == 16 {
            CaptureSampleFormat::Int16
        } else if tag == WAVE_FORMAT_PCM as u16 && bits == 24 {
            CaptureSampleFormat::Int24
        } else if tag == WAVE_FORMAT_PCM as u16 && bits == 32 {
            CaptureSampleFormat::Int32
        } else {
            return Err(format!(
                "unsupported WASAPI capture format tag={tag} bits={bits}"
            ));
        };

        Ok((sample_rate, channels, format))
    }

    enum MicSessionOutcome {
        Disabled,
        Shutdown,
        DeviceInvalidated,
        InitFailed(String),
        Fatal(String),
    }

    pub fn run_wasapi_mic_loop(
        session: Arc<QuicClientSession>,
        enabled: Arc<AtomicBool>,
        shutdown: Arc<AtomicBool>,
        wake: Arc<(Mutex<()>, Condvar)>,
        on_unavailable: Option<MicStatusCallback>,
    ) {
        let _com = match ComGuard::init() {
            Ok(guard) => guard,
            Err(err) => {
                tracing::warn!(error = %err, "WASAPI microphone capture disabled");
                return;
            }
        };

        let mut seq: u16 = 0;

        loop {
            if shutdown.load(Ordering::Acquire) {
                break;
            }

            // Standby with ZERO open WASAPI handles while disabled for strict privacy.
            if !enabled.load(Ordering::Acquire) {
                if let Ok(guard) = wake.0.lock() {
                    if !enabled.load(Ordering::Acquire) && !shutdown.load(Ordering::Acquire) {
                        let _ = wake.1.wait_timeout(guard, Duration::from_millis(25));
                    }
                }
                continue;
            }

            let mut rapid_invalidations = 0u32;
            while enabled.load(Ordering::Acquire) && !shutdown.load(Ordering::Acquire) {
                let session_start = Instant::now();
                match run_wasapi_mic_session(&session, &enabled, &shutdown, &mut seq) {
                    MicSessionOutcome::Disabled | MicSessionOutcome::Shutdown => break,
                    MicSessionOutcome::DeviceInvalidated => {
                        if session_start.elapsed() >= Duration::from_secs(2) {
                            rapid_invalidations = 1;
                        } else {
                            rapid_invalidations += 1;
                        }
                        if rapid_invalidations > MAX_CONSECUTIVE_REINIT_FAILURES {
                            tracing::warn!(
                                count = rapid_invalidations,
                                "WASAPI microphone endpoint invalidated repeatedly; disabling mic"
                            );
                            enabled.store(false, Ordering::Release);
                            if let Some(ref cb) = on_unavailable {
                                cb(crate::i18n::tr("Microfono scollegato"));
                            }
                            break;
                        }
                        tracing::info!(
                            backoff_ms = REINIT_BACKOFF_MS,
                            "WASAPI microphone endpoint invalidated; re-initializing"
                        );
                        if let Ok(guard) = wake.0.lock() {
                            if enabled.load(Ordering::Acquire) && !shutdown.load(Ordering::Acquire)
                            {
                                let _ = wake.1.wait_timeout(guard, REINIT_BACKOFF);
                            }
                        }
                    }
                    MicSessionOutcome::InitFailed(err) | MicSessionOutcome::Fatal(err) => {
                        tracing::warn!(error = %err, "WASAPI microphone unavailable; resetting toggle OFF");
                        enabled.store(false, Ordering::Release);
                        if let Some(ref cb) = on_unavailable {
                            cb(crate::i18n::tr("Microfono non disponibile"));
                        }
                        break;
                    }
                }
            }
        }
    }

    fn run_wasapi_mic_session(
        session: &QuicClientSession,
        enabled: &AtomicBool,
        shutdown: &AtomicBool,
        seq: &mut u16,
    ) -> MicSessionOutcome {
        let mut encoder = match OpusMonoEncoder::new(MIC_DEFAULT_BITRATE_BPS) {
            Ok(enc) => enc,
            Err(err) => {
                return MicSessionOutcome::InitFailed(format!("OpusMonoEncoder::new: {err}"));
            }
        };

        // SAFETY: COM MTA is initialized by `ComGuard` on this thread.
        let enumerator: IMMDeviceEnumerator = match unsafe {
            CoCreateInstance(&MMDeviceEnumerator, Option::<&IUnknown>::None, CLSCTX_ALL)
        } {
            Ok(e) => e,
            Err(e) => {
                return MicSessionOutcome::InitFailed(format!(
                    "CoCreateInstance(MMDeviceEnumerator): {e}"
                ));
            }
        };

        // Prefer communications microphone (`eCommunications`), falling back cleanly to `eConsole`.
        let device = match unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eCommunications) }
            .or_else(|_| unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) })
        {
            Ok(d) => d,
            Err(e) => {
                return MicSessionOutcome::InitFailed(format!(
                    "GetDefaultAudioEndpoint(eCapture): {e}"
                ));
            }
        };

        let audio_client: IAudioClient = match unsafe { device.Activate(CLSCTX_ALL, None) } {
            Ok(c) => c,
            Err(e) => {
                return MicSessionOutcome::InitFailed(format!(
                    "IMMDevice::Activate(IAudioClient capture): {e}"
                ));
            }
        };

        let mix_ptr = match unsafe { audio_client.GetMixFormat() } {
            Ok(p) => p,
            Err(e) => {
                return MicSessionOutcome::InitFailed(format!(
                    "IAudioClient::GetMixFormat(capture): {e}"
                ));
            }
        };
        let _mix_guard = MixFormatGuard(mix_ptr);

        let (mix_rate, mix_channels, mix_format) = match inspect_capture_mix_format(mix_ptr) {
            Ok(v) => v,
            Err(e) => return MicSessionOutcome::InitFailed(e),
        };

        if let Err(e) = unsafe {
            audio_client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                0,
                WASAPI_BUFFER_DURATION_HNS,
                0,
                mix_ptr,
                None,
            )
        } {
            return MicSessionOutcome::InitFailed(format!("IAudioClient::Initialize(capture): {e}"));
        }

        let capture_client: IAudioCaptureClient = match unsafe { audio_client.GetService() } {
            Ok(cc) => cc,
            Err(e) => {
                return MicSessionOutcome::InitFailed(format!(
                    "IAudioClient::GetService(IAudioCaptureClient): {e}"
                ));
            }
        };

        if let Err(e) = unsafe { audio_client.Start() } {
            return MicSessionOutcome::InitFailed(format!("IAudioClient::Start(capture): {e}"));
        }
        let _stop_guard = AudioStopGuard(&audio_client);

        let bytes_per_sample = match mix_format {
            CaptureSampleFormat::Float32 | CaptureSampleFormat::Int32 => 4usize,
            CaptureSampleFormat::Int24 => 3usize,
            CaptureSampleFormat::Int16 => 2usize,
        };
        let frame_bytes = usize::from(mix_channels) * bytes_per_sample;
        let mut resampler = MonoResampler48k::new(mix_rate);
        let mut mono_scratch: Vec<f32> = Vec::with_capacity(2048);

        tracing::info!(
            mix_rate,
            mix_channels,
            mix_format = ?mix_format,
            "WASAPI microphone capture opened (48 kHz mono Opus)"
        );

        let outcome = 'capture: loop {
            if shutdown.load(Ordering::Acquire) {
                break 'capture MicSessionOutcome::Shutdown;
            }
            if !enabled.load(Ordering::Acquire) {
                break 'capture MicSessionOutcome::Disabled;
            }

            let mut packet_frames = match unsafe { capture_client.GetNextPacketSize() } {
                Ok(n) => n,
                Err(err) if err.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
                    break 'capture MicSessionOutcome::DeviceInvalidated;
                }
                Err(err) => {
                    break 'capture MicSessionOutcome::Fatal(format!("GetNextPacketSize: {err}"));
                }
            };

            if packet_frames == 0 {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }

            while packet_frames > 0 {
                if shutdown.load(Ordering::Acquire) {
                    break 'capture MicSessionOutcome::Shutdown;
                }
                if !enabled.load(Ordering::Acquire) {
                    break 'capture MicSessionOutcome::Disabled;
                }

                let mut data_ptr: *mut u8 = std::ptr::null_mut();
                let mut num_frames = 0u32;
                let mut flags = 0u32;
                if let Err(err) = unsafe {
                    capture_client.GetBuffer(
                        &mut data_ptr,
                        &mut num_frames,
                        &mut flags,
                        None,
                        None,
                    )
                } {
                    if err.code() == AUDCLNT_E_DEVICE_INVALIDATED {
                        break 'capture MicSessionOutcome::DeviceInvalidated;
                    }
                    break 'capture MicSessionOutcome::Fatal(format!(
                        "IAudioCaptureClient::GetBuffer: {err}"
                    ));
                }

                {
                    let _buf_guard = CaptureBufferGuard {
                        client: &capture_client,
                        frames: num_frames,
                    };
                    if num_frames > 0 {
                        let is_silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0
                            || data_ptr.is_null();
                        if is_silent {
                            resampler.push_silence_frames(num_frames as usize);
                        } else if let Some(byte_len) =
                            (num_frames as usize).checked_mul(frame_bytes)
                        {
                            // SAFETY: `GetBuffer` grants read access to `byte_len` bytes until
                            // `_buf_guard` calls `ReleaseBuffer`.
                            let raw_slice = unsafe { std::slice::from_raw_parts(data_ptr, byte_len) };
                            mono_scratch.clear();
                            downmix_capture_bytes_to_mono_f32(
                                raw_slice,
                                mix_channels,
                                mix_format,
                                &mut mono_scratch,
                            );
                            resampler.push_mono_f32(&mono_scratch);
                        }
                    }
                }

                while let Some(pcm_frame) = resampler.pop_frame() {
                    if !enabled.load(Ordering::Acquire) || shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    match encoder.encode_i16(&pcm_frame) {
                        Ok(opus) => {
                            let cur_seq = *seq;
                            *seq = seq.wrapping_add(1);
                            if let Err(err) = session.send_mic_audio(cur_seq, &opus) {
                                tracing::debug!(
                                    seq = cur_seq,
                                    error = %err,
                                    "failed to send mic Opus datagram"
                                );
                            }
                        }
                        Err(err) => {
                            tracing::debug!(error = %err, "failed to encode 48 kHz mono mic Opus frame");
                        }
                    }
                }

                packet_frames = match unsafe { capture_client.GetNextPacketSize() } {
                    Ok(n) => n,
                    Err(err) if err.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
                        break 'capture MicSessionOutcome::DeviceInvalidated;
                    }
                    Err(err) => {
                        break 'capture MicSessionOutcome::Fatal(format!(
                            "GetNextPacketSize: {err}"
                        ));
                    }
                };
            }
        };

        tracing::info!("WASAPI microphone capture closed and released");
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use velox_core::audio::AUDIO_FRAME_PCM_LEN;

    #[test]
    fn resample_stereo_preserves_48k_and_scales_to_44k1() {
        let mut pcm = vec![0i16; AUDIO_FRAME_PCM_LEN];
        for frame in pcm.as_chunks_mut::<AUDIO_CHANNELS>().0 {
            frame[0] = 10_000;
            frame[1] = -10_000;
        }

        let same = resample_stereo_i16(&pcm, 48_000, 48_000);
        assert_eq!(same.len(), AUDIO_FRAME_PCM_LEN);
        assert_eq!(same[0], 10_000);
        assert_eq!(same[1], -10_000);

        let down = resample_stereo_i16(&pcm, 48_000, 44_100);
        assert_eq!(down.len(), 882 * 2);
        assert!(down
            .as_chunks::<2>()
            .0
            .iter()
            .all(|lr| lr[0] == 10_000 && lr[1] == -10_000));

        assert!(resample_stereo_i16(&[], 48_000, 44_100).is_empty());
        assert!(resample_stereo_i16(&pcm, 0, 44_100).is_empty());
    }

    #[test]
    fn convert_stereo_i16_handles_float32_int16_mono_and_surround() {
        let stereo = [16_384i16, -16_384i16];

        // Stereo Float32 -> +0.5, -0.5
        let mut f32_stereo = Vec::new();
        convert_stereo_i16_to_mix_bytes(&stereo, 2, SampleFormat::Float32, &mut f32_stereo);
        assert_eq!(f32_stereo.len(), 8);
        let l = f32::from_le_bytes([f32_stereo[0], f32_stereo[1], f32_stereo[2], f32_stereo[3]]);
        let r = f32::from_le_bytes([f32_stereo[4], f32_stereo[5], f32_stereo[6], f32_stereo[7]]);
        assert!((l - 0.5).abs() < 1e-4);
        assert!((r + 0.5).abs() < 1e-4);

        // Mono Float32 -> average (0.0)
        let mut f32_mono = Vec::new();
        convert_stereo_i16_to_mix_bytes(&stereo, 1, SampleFormat::Float32, &mut f32_mono);
        assert_eq!(f32_mono.len(), 4);
        let m = f32::from_le_bytes([f32_mono[0], f32_mono[1], f32_mono[2], f32_mono[3]]);
        assert!(m.abs() < 1e-4);

        // 6ch 5.1 Float32 -> L, R, 0, 0, 0, 0
        let mut f32_51 = Vec::new();
        convert_stereo_i16_to_mix_bytes(&stereo, 6, SampleFormat::Float32, &mut f32_51);
        assert_eq!(f32_51.len(), 24);
        assert!(f32_51[8..].iter().all(|&b| b == 0));

        // Stereo Int16 -> exact passthrough
        let mut i16_stereo = Vec::new();
        convert_stereo_i16_to_mix_bytes(&stereo, 2, SampleFormat::Int16, &mut i16_stereo);
        assert_eq!(i16_stereo.len(), 4);
        assert_eq!(i16::from_le_bytes([i16_stereo[0], i16_stereo[1]]), 16_384);
        assert_eq!(i16::from_le_bytes([i16_stereo[2], i16_stereo[3]]), -16_384);
    }

    #[test]
    fn downmix_capture_handles_float32_int16_int24_int32_and_multichannel() {
        // Stereo Float32: (+0.5, -0.25) -> mono +0.125
        let mut raw_f32 = Vec::new();
        raw_f32.extend_from_slice(&0.5f32.to_le_bytes());
        raw_f32.extend_from_slice(&(-0.25f32).to_le_bytes());
        let mut mono = Vec::new();
        downmix_capture_bytes_to_mono_f32(&raw_f32, 2, CaptureSampleFormat::Float32, &mut mono);
        assert_eq!(mono.len(), 1);
        assert!((mono[0] - 0.125).abs() < 1e-5);

        // Mono Int16: +16384 -> +0.5
        let raw_i16 = 16_384i16.to_le_bytes();
        mono.clear();
        downmix_capture_bytes_to_mono_f32(&raw_i16, 1, CaptureSampleFormat::Int16, &mut mono);
        assert_eq!(mono.len(), 1);
        assert!((mono[0] - 0.5).abs() < 1e-4);

        // Mono Int24: +4194304 (0x400000) -> +0.5, negative -4194304 (0xC00000) -> -0.5
        let raw_i24 = [0x00u8, 0x00, 0x40, 0x00, 0x00, 0xC0];
        mono.clear();
        downmix_capture_bytes_to_mono_f32(&raw_i24, 1, CaptureSampleFormat::Int24, &mut mono);
        assert_eq!(mono.len(), 2);
        assert!((mono[0] - 0.5).abs() < 1e-4);
        assert!((mono[1] + 0.5).abs() < 1e-4);

        // Mono Int32: 1073741824 (0x40000000) -> +0.5
        let raw_i32 = (1i32 << 30).to_le_bytes();
        mono.clear();
        downmix_capture_bytes_to_mono_f32(&raw_i32, 1, CaptureSampleFormat::Int32, &mut mono);
        assert_eq!(mono.len(), 1);
        assert!((mono[0] - 0.5).abs() < 1e-4);
    }

    #[test]
    fn mono_resampler_48k_emits_960_sample_opus_ready_frames_across_rates() {
        // 48 kHz passthrough produces exact 960-sample frame.
        let mut r48 = MonoResampler48k::new(48_000);
        r48.push_mono_f32(&vec![0.5f32; MIC_FRAME_SAMPLES]);
        let frame = r48.pop_frame().expect("48k frame ready");
        assert_eq!(frame.len(), MIC_FRAME_SAMPLES);
        assert!(frame.iter().all(|&s| (s - 16_384).abs() <= 1));
        assert!(r48.pop_frame().is_none());

        // 44.1 kHz chunked capture (10 ms = 441 samples/chunk) resamples smoothly to 48 kHz frames.
        let mut r44 = MonoResampler48k::new(44_100);
        let mut emitted = 0usize;
        for _ in 0..10 {
            r44.push_mono_f32(&vec![-0.25f32; 441]);
            while let Some(f) = r44.pop_frame() {
                assert!(f.iter().all(|&s| (s + 8_192).abs() <= 2));
                emitted += 1;
            }
        }
        assert!(emitted >= 4, "expected at least 4 20ms frames from 100ms @ 44.1kHz, got {emitted}");

        // 16 kHz voice headset upsamples 3x cleanly.
        let mut r16 = MonoResampler48k::new(16_000);
        r16.push_mono_f32(&vec![0.25f32; 320]);
        r16.push_mono_f32(&vec![0.25f32; 320]);
        let f16 = r16.pop_frame().expect("16k upsampled frame");
        assert!(f16.iter().all(|&s| (s - 8_192).abs() <= 2));

        // Encodes cleanly via OpusMonoEncoder.
        let mut enc = velox_core::audio::OpusMonoEncoder::new(
            velox_core::audio::MIC_DEFAULT_BITRATE_BPS,
        )
        .expect("OpusMonoEncoder");
        let opus = enc.encode_i16(&f16).expect("encode mono mic frame");
        assert!(!opus.is_empty());
    }
}
