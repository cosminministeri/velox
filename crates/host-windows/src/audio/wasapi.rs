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
    thread: Option<JoinHandle<()>>,
}

impl WasapiHandle {
    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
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

/// Spawns a dedicated OS thread that captures system audio via WASAPI loopback and encodes
/// 20 ms 48 kHz stereo Opus frames onto `tx` using non-blocking `try_send`.
pub fn start_wasapi_loopback(
    tx: mpsc::Sender<AudioPacket>,
    stop_flag: Arc<AtomicBool>,
    active_flag: Arc<AtomicBool>,
    start_instant: Instant,
) -> Result<WasapiHandle, AudioCaptureError> {
    let thread_stop = Arc::clone(&stop_flag);
    let thread = std::thread::Builder::new()
        .name("velox-wasapi".to_owned())
        .spawn(move || {
            #[cfg(windows)]
            platform::run_wasapi_loop(tx, thread_stop, active_flag, start_instant);
            #[cfg(not(windows))]
            {
                let _ = (tx, thread_stop, active_flag, start_instant);
            }
        })?;

    Ok(WasapiHandle {
        stop_flag,
        thread: Some(thread),
    })
}

#[cfg(windows)]
mod platform {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use tokio::sync::mpsc;
    use velox_core::audio::{
        OpusAudioEncoder, AUDIO_DEFAULT_BITRATE_BPS, AUDIO_FRAME_PCM_LEN,
    };
    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
        MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_LOOPBACK, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
    };
    use windows::Win32::Media::KernelStreaming::{
        KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE,
    };
    use windows::Win32::Media::Multimedia::{
        KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_MULTITHREADED,
    };

    use super::{AudioPacket, RawSampleFormat, StereoLinearResampler};

    const WASAPI_BUFFER_DURATION_100NS: i64 = 400_000; // 40 ms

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
        tx: mpsc::Sender<AudioPacket>,
        stop_flag: Arc<AtomicBool>,
        active_flag: Arc<AtomicBool>,
        start_instant: Instant,
    ) {
        let _com = match ComGuard::init_multithreaded() {
            Ok(g) => g,
            Err(err) => {
                tracing::warn!(error = %err, "WASAPI audio disabled");
                return;
            }
        };

        let mut opus_encoder = match OpusAudioEncoder::new(AUDIO_DEFAULT_BITRATE_BPS) {
            Ok(enc) => enc,
            Err(err) => {
                tracing::warn!(error = %err, "Opus encoder init failed; audio disabled");
                return;
            }
        };

        while !stop_flag.load(Ordering::Relaxed) {
            if let Err(err) = run_capture_session(
                &mut opus_encoder,
                &tx,
                &stop_flag,
                &active_flag,
                start_instant,
            ) {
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

    fn run_capture_session(
        opus_encoder: &mut OpusAudioEncoder,
        tx: &mpsc::Sender<AudioPacket>,
        stop_flag: &Arc<AtomicBool>,
        active_flag: &Arc<AtomicBool>,
        start_instant: Instant,
    ) -> Result<(), String> {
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

        // SAFETY: Obtains capture client interface from initialized `IAudioClient`.
        let capture_client: IAudioCaptureClient = unsafe { audio_client.GetService() }
            .map_err(|e| format!("IAudioClient::GetService(IAudioCaptureClient): {e}"))?;

        // SAFETY: Starts loopback capture; `_stop_guard` guarantees `Stop()` on exit.
        unsafe { audio_client.Start() }.map_err(|e| format!("IAudioClient::Start: {e}"))?;
        let _stop_guard = AudioClientStopGuard(&audio_client);

        tracing::info!(
            sample_rate,
            channels,
            format = ?sample_fmt,
            "WASAPI loopback audio capture active"
        );

        let bytes_per_sample = match sample_fmt {
            RawSampleFormat::Float32 => 4usize,
            RawSampleFormat::Int16 => 2usize,
        };
        let mut resampler = StereoLinearResampler::new(sample_rate);
        let mut pcm_fifo: Vec<i16> = Vec::with_capacity(AUDIO_FRAME_PCM_LEN * 4);

        while !stop_flag.load(Ordering::Relaxed) {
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

                if active_flag.load(Ordering::Relaxed) {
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

        Ok(())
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
}
