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
/// Exclude echo cancellation (`exclude_process_name`, Windows 10 21H1+, transparent fallback
/// to global loopback) and live mute suppression (`muted`).
pub fn start_wasapi_loopback_with_options(
    exclude_process_name: Option<String>,
    muted: Arc<AtomicBool>,
    tx: mpsc::Sender<AudioPacket>,
    stop_flag: Arc<AtomicBool>,
    active_flag: Arc<AtomicBool>,
    start_instant: Instant,
) -> Result<WasapiHandle, AudioCaptureError> {
    let normalized_exclude = exclude_process_name
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let thread_stop = Arc::clone(&stop_flag);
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
                    start_instant,
                );
            }
        })?;

    Ok(WasapiHandle {
        stop_flag,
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
        OpusAudioEncoder, AUDIO_DEFAULT_BITRATE_BPS, AUDIO_FRAME_PCM_LEN, AUDIO_SAMPLE_RATE,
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
        IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator,
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
        AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
        AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
        PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
        WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
    };
    use windows::Win32::Media::KernelStreaming::{
        KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE,
    };
    use windows::Win32::Media::Multimedia::{
        KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IAgileObject, BLOB,
        CLSCTX_ALL, COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Variant::VT_BLOB;

    use super::{select_root_process_pid, AudioPacket, RawSampleFormat, StereoLinearResampler};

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

        let mut process_loopback_supported = true;

        while !stop_flag.load(Ordering::Relaxed) {
            match run_capture_session(
                exclude_process_name.as_deref(),
                &mut process_loopback_supported,
                &mut opus_encoder,
                &tx,
                &stop_flag,
                &active_flag,
                &muted_flag,
                start_instant,
            ) {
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
        start_instant: Instant,
    ) -> Result<SessionExit, String> {
        let mut excluded_pid: Option<u32> = None;
        let (audio_client, sample_rate, channels, sample_fmt) =
            if let Some(proc_name) = exclude_process_name.filter(|_| *process_loopback_supported) {
                if let Some(pid) = find_process_pid_by_name(proc_name) {
                    match init_process_loopback_client(pid) {
                        Ok(client_tuple) => {
                            excluded_pid = Some(pid);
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
                        "excluded audio process not running yet; using global WASAPI loopback"
                    );
                    init_global_loopback_client()?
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

        tracing::info!(
            sample_rate,
            channels,
            format = ?sample_fmt,
            excluded_process = %exclude_process_name.unwrap_or("none"),
            excluded_pid = excluded_pid.unwrap_or(0),
            process_loopback = excluded_pid.is_some(),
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

    #[cfg(windows)]
    #[test]
    fn process_loopback_com_handler_supports_agile_and_releases_cleanly() {
        platform::verify_com_handler_abi();
    }
}
