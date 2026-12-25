use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use velox_core::audio::AUDIO_CHANNELS;

const AUDIO_QUEUE_CAPACITY: usize = 32;

/// Target WASAPI mix sample format supported by the audio player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    Float32,
    Int16,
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

#[cfg(windows)]
mod win_impl {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{Receiver, RecvTimeoutError};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use velox_core::audio::{OpusAudioDecoder, AUDIO_SAMPLE_RATE};
    use windows::core::{IUnknown, GUID};
    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator,
        MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_DEVICE_INVALIDATED,
        AUDCLNT_SHAREMODE_SHARED, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_MULTITHREADED,
    };

    use super::{convert_stereo_i16_to_mix_bytes, resample_stereo_i16, SampleFormat};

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
}
