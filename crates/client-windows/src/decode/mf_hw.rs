use thiserror::Error;
use velox_core::protocol::CodecId;

/// Decoded video frame in CPU-accessible raw NV12 layout (Y plane followed by interleaved UV plane)
/// with visible display aperture (`crop_x`, `crop_y`, `width`, `height`).
///
/// The D3D11 GPU renderer uploads `nv12` directly for hardware BT.709 color conversion via
/// `ID3D11VideoProcessor`. The GDI software fallback converts lazily via [`DecodedNv12Frame::to_bgra`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedNv12Frame {
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub plane_height: usize,
    pub crop_x: usize,
    pub crop_y: usize,
    /// Measured Media Foundation decode duration for this frame in microseconds.
    pub decode_us: u32,
    /// Raw NV12 buffer (`stride * plane_height` Y bytes + `stride * plane_height.div_ceil(2)` UV bytes).
    pub nv12: Vec<u8>,
}

impl DecodedNv12Frame {
    /// Converts the visible cropped region into tightly-packed top-down BGRA32 bytes
    /// using BT.709 limited-range math (used only by the GDI software fallback path).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn to_bgra(&self) -> Result<Vec<u8>, DecodeError> {
        nv12_region_to_bgra(
            &self.nv12,
            self.stride,
            self.plane_height,
            self.crop_x,
            self.crop_y,
            self.width,
            self.height,
        )
    }
}

/// Decoded video frame returned by [`MfVideoDecoder`].
///
/// Prefers [`DecodedFrame::D3d11Nv12`] (zero-copy VRAM texture array slice directly from the
/// Media Foundation DXVA/D3D11 decoder) and falls back cleanly to [`DecodedFrame::CpuNv12`]
/// when D3D11 zero-copy is unavailable or a software MFT is active.
#[derive(Debug)]
pub enum DecodedFrame {
    #[cfg(windows)]
    D3d11Nv12 {
        texture: windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
        subresource_idx: u32,
        device_generation: u64,
        width: u32,
        height: u32,
        crop_x: usize,
        crop_y: usize,
        decode_us: u32,
        /// Keeps the owning Media Foundation `IMFSample` alive so the decoder surface pool
        /// does not recycle `subresource_idx` while this frame is queued or displayed.
        _sample: windows::Win32::Media::MediaFoundation::IMFSample,
    },
    CpuNv12(DecodedNv12Frame),
}

// SAFETY: On Windows, `ID3D11Texture2D` and `IMFSample` are reference-counted COM objects
// created on a `ID3D11Multithread::SetMultithreadProtected(TRUE)` device; `DecodedFrame` is
// moved linearly from the decoder thread to the UI thread and never mutated concurrently.
#[cfg(windows)]
unsafe impl Send for DecodedFrame {}

impl DecodedFrame {
    pub const fn width(&self) -> u32 {
        match self {
            #[cfg(windows)]
            Self::D3d11Nv12 { width, .. } => *width,
            Self::CpuNv12(f) => f.width,
        }
    }

    pub const fn height(&self) -> u32 {
        match self {
            #[cfg(windows)]
            Self::D3d11Nv12 { height, .. } => *height,
            Self::CpuNv12(f) => f.height,
        }
    }

    pub const fn decode_us(&self) -> u32 {
        match self {
            #[cfg(windows)]
            Self::D3d11Nv12 { decode_us, .. } => *decode_us,
            Self::CpuNv12(f) => f.decode_us,
        }
    }

    pub const fn is_zero_copy(&self) -> bool {
        match self {
            #[cfg(windows)]
            Self::D3d11Nv12 { .. } => true,
            Self::CpuNv12(_) => false,
        }
    }

    /// Converts CPU NV12 frames into BGRA32 for the GDI software fallback path.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn to_bgra(&self) -> Result<Vec<u8>, DecodeError> {
        match self {
            #[cfg(windows)]
            Self::D3d11Nv12 { .. } => Err(DecodeError::ZeroCopySurfaceCpuFallback),
            Self::CpuNv12(frame) => frame.to_bgra(),
        }
    }
}

#[derive(Debug, Error)]
pub enum DecodeError {
    #[error("unsupported video codec for decoder: {0:?}")]
    UnsupportedCodec(CodecId),
    #[error("invalid video dimensions: {width}x{height}")]
    InvalidDimensions { width: u32, height: u32 },
    #[error("invalid NV12 stride {stride} for width {width}")]
    InvalidStride { stride: usize, width: u32 },
    #[error("NV12 buffer too small: need at least {required} bytes, got {actual}")]
    BufferTooSmall { required: usize, actual: usize },
    #[error("empty encoded video frame")]
    EmptyInput,
    #[cfg(windows)]
    #[error("Media Foundation error in {stage}: {detail}")]
    MediaFoundation { stage: &'static str, detail: String },
    #[cfg(windows)]
    #[error("no Media Foundation decoder MFT found for {0:?} (hardware decoder or OS codec extension unavailable)")]
    NoDecoderFound(CodecId),
    #[cfg(windows)]
    #[error("zero-copy D3D11 NV12 texture cannot be converted on CPU GDI fallback")]
    ZeroCopySurfaceCpuFallback,
    #[cfg(not(windows))]
    #[error("Media Foundation hardware video decoder is only supported on Windows")]
    UnsupportedPlatform,
}

/// Validates NV12 buffer bounds for a cropped visible region and returns the Y-plane byte size.
fn validate_nv12_layout(
    nv12_len: usize,
    stride: usize,
    plane_height: usize,
    crop_x: usize,
    crop_y: usize,
    visible_width: u32,
    visible_height: u32,
) -> Result<usize, DecodeError> {
    let vis_w = visible_width as usize;
    let vis_h = visible_height as usize;
    if vis_w == 0 || vis_h == 0 {
        return Err(DecodeError::InvalidDimensions {
            width: visible_width,
            height: visible_height,
        });
    }
    let required_w = crop_x
        .checked_add(vis_w)
        .ok_or(DecodeError::InvalidDimensions {
            width: visible_width,
            height: visible_height,
        })?;
    let required_h = crop_y
        .checked_add(vis_h)
        .ok_or(DecodeError::InvalidDimensions {
            width: visible_width,
            height: visible_height,
        })?;

    if stride < required_w {
        return Err(DecodeError::InvalidStride {
            stride,
            width: visible_width,
        });
    }
    if plane_height < required_h {
        return Err(DecodeError::InvalidDimensions {
            width: visible_width,
            height: visible_height,
        });
    }

    let y_plane_bytes = stride
        .checked_mul(plane_height)
        .ok_or(DecodeError::InvalidDimensions {
            width: visible_width,
            height: visible_height,
        })?;
    let last_uv_row = (required_h - 1) / 2;
    let min_uv_bytes = stride
        .checked_mul(last_uv_row)
        .and_then(|base| base.checked_add(required_w))
        .ok_or(DecodeError::InvalidDimensions {
            width: visible_width,
            height: visible_height,
        })?;
    let required_total = y_plane_bytes
        .checked_add(min_uv_bytes)
        .ok_or(DecodeError::InvalidDimensions {
            width: visible_width,
            height: visible_height,
        })?;

    if nv12_len < required_total {
        return Err(DecodeError::BufferTooSmall {
            required: required_total,
            actual: nv12_len,
        });
    }

    Ok(y_plane_bytes)
}

/// Converts a tightly stacked or strided NV12 buffer into top-down BGRA32 using BT.709 limited-range math.
///
/// The Y plane occupies the first `stride * height` bytes and the interleaved UV plane
/// immediately follows with `height.div_ceil(2)` rows.
#[cfg(test)]
pub fn nv12_to_bgra(
    nv12: &[u8],
    width: u32,
    height: u32,
    stride: usize,
) -> Result<Vec<u8>, DecodeError> {
    nv12_region_to_bgra(nv12, stride, height as usize, 0, 0, width, height)
}

/// Converts a cropped visible region `(crop_x, crop_y, visible_width, visible_height)` from an NV12
/// surface with `stride` bytes per row and `plane_height` luma rows into top-down BGRA32.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn nv12_region_to_bgra(
    nv12: &[u8],
    stride: usize,
    plane_height: usize,
    crop_x: usize,
    crop_y: usize,
    visible_width: u32,
    visible_height: u32,
) -> Result<Vec<u8>, DecodeError> {
    let y_plane_bytes = validate_nv12_layout(
        nv12.len(),
        stride,
        plane_height,
        crop_x,
        crop_y,
        visible_width,
        visible_height,
    )?;

    let vis_w = visible_width as usize;
    let vis_h = visible_height as usize;
    let out_len = vis_w
        .checked_mul(vis_h)
        .and_then(|px| px.checked_mul(4))
        .ok_or(DecodeError::InvalidDimensions {
            width: visible_width,
            height: visible_height,
        })?;
    let mut bgra = vec![0u8; out_len];

    let y_plane = &nv12[..y_plane_bytes];
    let uv_plane = &nv12[y_plane_bytes..];

    for row in 0..vis_h {
        let src_y = crop_y + row;
        let y_row_offset = src_y * stride;
        let uv_row_offset = (src_y / 2) * stride;
        let dst_row = &mut bgra[row * vis_w * 4..(row + 1) * vis_w * 4];

        for col in 0..vis_w {
            let src_x = crop_x + col;
            let y_val = y_plane[y_row_offset + src_x];
            let uv_col = (src_x / 2) * 2;
            let u_idx = uv_row_offset + uv_col;
            let u_val = uv_plane.get(u_idx).copied().unwrap_or(128);
            let v_val = uv_plane.get(u_idx + 1).copied().unwrap_or(128);

            let c = (i32::from(y_val) - 16).max(0);
            let d = i32::from(u_val) - 128;
            let e = i32::from(v_val) - 128;

            // BT.709 limited-range YUV -> RGB fixed-point conversion.
            let y_term = 298 * c + 128;
            let r = ((y_term + 459 * e) >> 8).clamp(0, 255) as u8;
            let g = ((y_term - 55 * d - 136 * e) >> 8).clamp(0, 255) as u8;
            let b = ((y_term + 541 * d) >> 8).clamp(0, 255) as u8;

            let dst = col * 4;
            dst_row[dst] = b;
            dst_row[dst + 1] = g;
            dst_row[dst + 2] = r;
            dst_row[dst + 3] = 255;
        }
    }

    Ok(bgra)
}

#[cfg(windows)]
mod win_impl {
    use std::mem::ManuallyDrop;
    use std::time::Instant;

    use velox_core::protocol::CodecId;
    use windows::core::{IUnknown, Interface, GUID};
    use windows::Win32::Foundation::{E_NOTIMPL, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
    use windows::Win32::Media::MediaFoundation::{
        IMF2DBuffer, IMFActivate, IMFDXGIBuffer, IMFDXGIDeviceManager, IMFMediaBuffer,
        IMFMediaType, IMFSample, IMFTransform, MFCreateDXGIDeviceManager, MFCreateMediaType,
        MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFShutdown, MFStartup, MFTEnumEx,
        MFVideoArea, MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12, MFSTARTUP_LITE,
        MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG, MFT_ENUM_FLAG_HARDWARE,
        MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_COMMAND_FLUSH,
        MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
        MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_DATA_BUFFER_FORMAT_CHANGE,
        MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
        MFT_REGISTER_TYPE_INFO, MF_E_NOTACCEPTING, MF_E_TRANSFORM_NEED_MORE_INPUT,
        MF_E_TRANSFORM_STREAM_CHANGE, MF_LOW_LATENCY, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE,
        MF_MT_MAJOR_TYPE, MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE, MF_SA_D3D11_AWARE,
        MF_TRANSFORM_ASYNC, MF_VERSION,
    };
    use windows::Win32::System::Com::{
        CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED,
    };

    use super::{validate_nv12_layout, DecodeError, DecodedFrame, DecodedNv12Frame};

    const MAX_OUTPUT_DRAIN_ITERS: usize = 16;
    /// Media Foundation AV1 video subtype (`MFVideoFormat_AV1`, FourCC `'AV01'`).
    pub(super) const MF_VIDEO_FORMAT_AV1: GUID =
        GUID::from_u128(0x3130_5641_0000_0010_8000_00aa_0038_9b71);

    struct ComGuard {
        should_uninit: bool,
    }

    impl ComGuard {
        fn init() -> Result<Self, DecodeError> {
            // SAFETY: Initializes COM MTA for the current decoder thread.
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
                Err(DecodeError::MediaFoundation {
                    stage: "CoInitializeEx",
                    detail: format!("HRESULT 0x{:08x}", hr.0 as u32),
                })
            }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                // SAFETY: Matches the successful `CoInitializeEx` call on this thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    struct MfGuard;

    impl MfGuard {
        fn startup() -> Result<Self, DecodeError> {
            // SAFETY: `MFStartup` with `MF_VERSION` and `MFSTARTUP_LITE` initializes Media Foundation.
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }.map_err(|err| {
                DecodeError::MediaFoundation {
                    stage: "MFStartup",
                    detail: err.to_string(),
                }
            })?;
            Ok(Self)
        }
    }

    impl Drop for MfGuard {
        fn drop(&mut self) {
            // SAFETY: Pairs with the matching `MFStartup` call in `MfGuard::startup`.
            let _ = unsafe { MFShutdown() };
        }
    }

    struct BufferLockGuard<'a> {
        buffer: &'a IMFMediaBuffer,
    }

    impl Drop for BufferLockGuard<'_> {
        fn drop(&mut self) {
            // SAFETY: Matches the prior `IMFMediaBuffer::Lock` call.
            let _ = unsafe { self.buffer.Unlock() };
        }
    }

    struct OwnedMftOutputBuffer {
        buf: [MFT_OUTPUT_DATA_BUFFER; 1],
    }

    impl OwnedMftOutputBuffer {
        fn new(stream_id: u32, sample: Option<IMFSample>) -> Self {
            Self {
                buf: [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: stream_id,
                    pSample: ManuallyDrop::new(sample),
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                }],
            }
        }

        fn take_sample(&mut self) -> Option<IMFSample> {
            self.buf[0].pSample.take()
        }
    }

    impl Drop for OwnedMftOutputBuffer {
        fn drop(&mut self) {
            // SAFETY: Releases any owned COM references left inside `ManuallyDrop` fields.
            unsafe {
                ManuallyDrop::drop(&mut self.buf[0].pSample);
                ManuallyDrop::drop(&mut self.buf[0].pEvents);
            }
        }
    }

    pub(super) fn codec_to_mf_subtype(codec: CodecId) -> Result<GUID, DecodeError> {
        match codec {
            CodecId::H264 => Ok(MFVideoFormat_H264),
            CodecId::Hevc => Ok(MFVideoFormat_HEVC),
            CodecId::Av1 => Ok(MF_VIDEO_FORMAT_AV1),
            CodecId::Opus => Err(DecodeError::UnsupportedCodec(codec)),
        }
    }

    fn enumerate_decoder_activates(
        subtype: GUID,
        flags: MFT_ENUM_FLAG,
    ) -> Result<Vec<IMFActivate>, DecodeError> {
        let input_type = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: subtype,
        };
        let mut raw_activates: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;

        // SAFETY: `input_type`, `raw_activates`, and `count` are valid pointers for `MFTEnumEx`.
        unsafe {
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_DECODER,
                flags,
                Some(&input_type),
                None,
                &mut raw_activates,
                &mut count,
            )
        }
        .map_err(|err| DecodeError::MediaFoundation {
            stage: "MFTEnumEx",
            detail: err.to_string(),
        })?;

        let mut activates = Vec::with_capacity(count as usize);
        if !raw_activates.is_null() {
            for idx in 0..(count as usize) {
                // SAFETY: `MFTEnumEx` allocated `count` slots in CoTaskMem; `ptr::read` transfers
                // ownership of each `Option<IMFActivate>` without double-releasing COM pointers.
                if let Some(act) = unsafe { std::ptr::read(raw_activates.add(idx)) } {
                    activates.push(act);
                }
            }
            // SAFETY: Frees the outer CoTaskMem pointer array allocated by `MFTEnumEx`.
            unsafe { CoTaskMemFree(Some(raw_activates.cast())) };
        }
        Ok(activates)
    }

    fn activate_sync_compatible_mft(
        codec: CodecId,
        subtype: GUID,
    ) -> Result<(IMFTransform, IMFActivate, bool), DecodeError> {
        let flag_attempts = [
            (
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                true,
                "hardware",
            ),
            (
                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
                false,
                "sync",
            ),
        ];

        for (flags, is_hw, label) in flag_attempts {
            let activates = match enumerate_decoder_activates(subtype, flags) {
                Ok(list) => list,
                Err(err) => {
                    tracing::debug!(
                        codec = ?codec,
                        tier = label,
                        error = %err,
                        "MFTEnumEx tier failed, trying fallback"
                    );
                    continue;
                }
            };

            for activate in activates {
                // SAFETY: `ActivateObject` instantiates the enumerated decoder MFT.
                let Ok(mft) = (unsafe { activate.ActivateObject::<IMFTransform>() }) else {
                    continue;
                };

                // Intentionally skip async-only MFTs (`MF_TRANSFORM_ASYNC != 0`): unlocking an
                // async MFT via `MF_TRANSFORM_ASYNC_UNLOCK` without driving an
                // `IMFMediaEventGenerator` loop (`METransformNeedInput`/`METransformHaveOutput`)
                // and D3D11 device manager violates the Media Foundation async contract and
                // causes `MF_E_NOTACCEPTING` or driver hangs. Fall back cleanly to synchronous
                // MFTs (`MFT_ENUM_FLAG_SYNCMFT`, e.g. Microsoft H.264/HEVC Video Decoder MFT).
                let is_async = unsafe { mft.GetAttributes() }
                    .ok()
                    .and_then(|attrs| unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC) }.ok())
                    .is_some_and(|v| v != 0);
                if is_async {
                    tracing::debug!(
                        codec = ?codec,
                        tier = label,
                        "skipping async-only Media Foundation MFT; falling back to synchronous decoder"
                    );
                    drop(mft);
                    let _ = unsafe { activate.ShutdownObject() };
                    continue;
                }

                return Ok((mft, activate, is_hw));
            }
        }

        Err(DecodeError::NoDecoderFound(codec))
    }

    /// Hardware-accelerated (with zero-copy D3D11 DXVA & CPU NV12 fallback) Windows Media
    /// Foundation H.264/HEVC/AV1 decoder.
    pub struct MfVideoDecoder {
        codec: CodecId,
        mft: Option<IMFTransform>,
        activate: Option<IMFActivate>,
        dxgi_manager: Option<IMFDXGIDeviceManager>,
        d3d11_zero_copy: bool,
        d3d11_generation: u64,
        in_stream_id: u32,
        out_stream_id: u32,
        coded_width: u32,
        coded_height: u32,
        visible_width: u32,
        visible_height: u32,
        crop_x: usize,
        crop_y: usize,
        default_stride: usize,
        mft_provides_samples: bool,
        output_buf_size: u32,
        // Drop order: COM objects above drop before MFShutdown and CoUninitialize below.
        _mf: MfGuard,
        _com: ComGuard,
    }

    impl MfVideoDecoder {
        #[allow(dead_code)]
        pub fn new(
            codec: CodecId,
            initial_width: u16,
            initial_height: u16,
        ) -> Result<Self, DecodeError> {
            Self::new_with_d3d11(codec, initial_width, initial_height, None, 0)
        }

        /// Initializes the Media Foundation decoder, binding `d3d11_device` via
        /// `IMFDXGIDeviceManager` + `MFT_MESSAGE_SET_D3D_MANAGER` when provided and supported by
        /// the decoder MFT for true zero-copy GPU NV12 decoding.
        pub fn new_with_d3d11(
            codec: CodecId,
            initial_width: u16,
            initial_height: u16,
            d3d11_device: Option<&ID3D11Device>,
            d3d11_generation: u64,
        ) -> Result<Self, DecodeError> {
            let subtype = codec_to_mf_subtype(codec)?;
            let com = ComGuard::init()?;
            let mf = MfGuard::startup()?;

            let (mft, activate, is_hw) = activate_sync_compatible_mft(codec, subtype)?;

            // Bind D3D11 device manager BEFORE setting input/output media types per MF DXVA spec.
            let (dxgi_manager, d3d11_zero_copy) = if let Some(dev) = d3d11_device {
                let d3d11_aware = unsafe { mft.GetAttributes() }
                    .ok()
                    .and_then(|attrs| unsafe { attrs.GetUINT32(&MF_SA_D3D11_AWARE) }.ok())
                    .is_some_and(|v| v != 0);
                if d3d11_aware {
                    let mut reset_token = 0u32;
                    let mut manager_opt: Option<IMFDXGIDeviceManager> = None;
                    match unsafe { MFCreateDXGIDeviceManager(&mut reset_token, &mut manager_opt) } {
                        Ok(()) => {
                            if let Some(manager) = manager_opt {
                                match unsafe { manager.ResetDevice(dev, reset_token) } {
                                    Ok(()) => {
                                        let unk: Result<IUnknown, _> = manager.cast();
                                        match unk {
                                            Ok(manager_unk) => {
                                                // SAFETY: `manager_unk` is a live `IUnknown`
                                                // pointing to `IMFDXGIDeviceManager`; `manager`
                                                // remains alive on `Self` for the MFT lifetime.
                                                match unsafe {
                                                    mft.ProcessMessage(
                                                        MFT_MESSAGE_SET_D3D_MANAGER,
                                                        manager_unk.as_raw() as usize,
                                                    )
                                                } {
                                                    Ok(()) => (Some(manager), true),
                                                    Err(err) => {
                                                        tracing::debug!(
                                                            codec = ?codec,
                                                            error = %err,
                                                            "MFT_MESSAGE_SET_D3D_MANAGER rejected; using CPU NV12 path"
                                                        );
                                                        (None, false)
                                                    }
                                                }
                                            }
                                            Err(err) => {
                                                tracing::debug!(
                                                    error = %err,
                                                    "IMFDXGIDeviceManager cast to IUnknown failed"
                                                );
                                                (None, false)
                                            }
                                        }
                                    }
                                    Err(err) => {
                                        tracing::debug!(
                                            codec = ?codec,
                                            error = %err,
                                            "IMFDXGIDeviceManager::ResetDevice failed; using CPU NV12 path"
                                        );
                                        (None, false)
                                    }
                                }
                            } else {
                                (None, false)
                            }
                        }
                        Err(err) => {
                            tracing::debug!(
                                codec = ?codec,
                                error = %err,
                                "MFCreateDXGIDeviceManager failed; using CPU NV12 path"
                            );
                            (None, false)
                        }
                    }
                } else {
                    tracing::debug!(
                        codec = ?codec,
                        "decoder MFT is not MF_SA_D3D11_AWARE; using CPU NV12 path"
                    );
                    (None, false)
                }
            } else {
                (None, false)
            };

            // Enable low-latency decoding mode when supported by the MFT.
            if let Ok(attrs) = unsafe { mft.GetAttributes() } {
                let _ = unsafe { attrs.SetUINT32(&MF_LOW_LATENCY, 1) };
            }

            // Resolve stream IDs (E_NOTIMPL means fixed stream IDs 0/0 per Media Foundation spec).
            let mut in_ids = [0u32];
            let mut out_ids = [0u32];
            let (in_stream_id, out_stream_id) =
                match unsafe { mft.GetStreamIDs(&mut in_ids, &mut out_ids) } {
                    Ok(()) => (in_ids[0], out_ids[0]),
                    Err(err) => {
                        if err.code() != E_NOTIMPL {
                            tracing::debug!(
                                error = %err,
                                "IMFTransform::GetStreamIDs failed; defaulting to stream 0"
                            );
                        }
                        (0, 0)
                    }
                };

            let mut decoder = Self {
                codec,
                mft: Some(mft),
                activate: Some(activate),
                dxgi_manager,
                d3d11_zero_copy,
                d3d11_generation,
                in_stream_id,
                out_stream_id,
                coded_width: u32::from(initial_width),
                coded_height: u32::from(initial_height),
                visible_width: u32::from(initial_width),
                visible_height: u32::from(initial_height),
                crop_x: 0,
                crop_y: 0,
                default_stride: usize::from(initial_width),
                mft_provides_samples: false,
                output_buf_size: 0,
                _mf: mf,
                _com: com,
            };

            // Configure compressed Annex-B video input type (if this fails, `decoder` Drop cleans up MFT + activate).
            let in_type = unsafe { MFCreateMediaType() }.map_err(|err| {
                DecodeError::MediaFoundation {
                    stage: "MFCreateMediaType(input)",
                    detail: err.to_string(),
                }
            })?;
            unsafe { in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video) }.map_err(|err| {
                DecodeError::MediaFoundation {
                    stage: "SetGUID(MF_MT_MAJOR_TYPE)",
                    detail: err.to_string(),
                }
            })?;
            unsafe { in_type.SetGUID(&MF_MT_SUBTYPE, &subtype) }.map_err(|err| {
                DecodeError::MediaFoundation {
                    stage: "SetGUID(MF_MT_SUBTYPE)",
                    detail: err.to_string(),
                }
            })?;
            if initial_width > 0 && initial_height > 0 {
                let packed = (u64::from(initial_width) << 32) | u64::from(initial_height);
                let _ = unsafe { in_type.SetUINT64(&MF_MT_FRAME_SIZE, packed) };
            }
            if let Some(ref mft) = decoder.mft {
                unsafe { mft.SetInputType(decoder.in_stream_id, &in_type, 0) }.map_err(|err| {
                    DecodeError::MediaFoundation {
                        stage: "SetInputType",
                        detail: err.to_string(),
                    }
                })?;
            }

            // Best-effort initial NV12 output selection (some decoders negotiate after first SPS/PPS).
            if let Err(err) = decoder.select_nv12_output_type() {
                tracing::debug!(
                    codec = ?codec,
                    error = %err,
                    "initial NV12 output selection deferred until stream change"
                );
            }

            if let Some(ref mft) = decoder.mft {
                let _ = unsafe { mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0) };
                let _ = unsafe { mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0) };
            }

            tracing::info!(
                codec = ?codec,
                hardware_mft = is_hw,
                d3d11_zero_copy,
                d3d11_generation,
                initial_width,
                initial_height,
                "Media Foundation video decoder initialized"
            );

            Ok(decoder)
        }

        pub const fn codec(&self) -> CodecId {
            self.codec
        }

        #[allow(dead_code)]
        pub const fn is_zero_copy(&self) -> bool {
            self.d3d11_zero_copy
        }

        pub fn flush(&mut self) {
            if let Some(ref mft) = self.mft {
                let _ = unsafe { mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0) };
            }
        }

        fn select_nv12_output_type(&mut self) -> Result<(), DecodeError> {
            let mft = self.mft.as_ref().ok_or(DecodeError::MediaFoundation {
                stage: "select_nv12_output_type",
                detail: "decoder MFT not initialized".to_owned(),
            })?;

            let mut selected: Option<IMFMediaType> = None;
            for idx in 0..64u32 {
                let Ok(candidate) = (unsafe { mft.GetOutputAvailableType(self.out_stream_id, idx) })
                else {
                    break;
                };
                if unsafe { candidate.GetGUID(&MF_MT_SUBTYPE) }.ok() == Some(MFVideoFormat_NV12) {
                    unsafe { mft.SetOutputType(self.out_stream_id, &candidate, 0) }.map_err(
                        |err| DecodeError::MediaFoundation {
                            stage: "SetOutputType(NV12)",
                            detail: err.to_string(),
                        },
                    )?;
                    selected = Some(candidate);
                    break;
                }
            }

            let fallback_type = selected.ok_or(DecodeError::MediaFoundation {
                stage: "GetOutputAvailableType",
                detail: "decoder did not advertise MFVideoFormat_NV12 output".to_owned(),
            })?;

            let current_type = unsafe { mft.GetOutputCurrentType(self.out_stream_id) }
                .unwrap_or(fallback_type);

            if let Ok(packed) = unsafe { current_type.GetUINT64(&MF_MT_FRAME_SIZE) } {
                let w = (packed >> 32) as u32;
                let h = (packed & 0xFFFF_FFFF) as u32;
                if w > 0 && h > 0 {
                    self.coded_width = w;
                    self.coded_height = h;
                }
            }

            self.visible_width = self.coded_width;
            self.visible_height = self.coded_height;
            self.crop_x = 0;
            self.crop_y = 0;

            let mut area_bytes = [0u8; std::mem::size_of::<MFVideoArea>()];
            let mut blob_size = 0u32;
            if unsafe {
                current_type.GetBlob(
                    &MF_MT_MINIMUM_DISPLAY_APERTURE,
                    &mut area_bytes,
                    Some(&mut blob_size),
                )
            }
            .is_ok()
                && blob_size as usize == area_bytes.len()
            {
                // SAFETY: `MFVideoArea` is a POD C struct and `area_bytes` matches its size.
                let area: MFVideoArea =
                    unsafe { std::ptr::read_unaligned(area_bytes.as_ptr().cast()) };
                let ox = i32::from(area.OffsetX.value);
                let oy = i32::from(area.OffsetY.value);
                let aw = area.Area.cx;
                let ah = area.Area.cy;
                if ox >= 0
                    && oy >= 0
                    && aw > 0
                    && ah > 0
                    && (ox as u32).saturating_add(aw as u32) <= self.coded_width
                    && (oy as u32).saturating_add(ah as u32) <= self.coded_height
                {
                    self.crop_x = ox as usize;
                    self.crop_y = oy as usize;
                    self.visible_width = aw as u32;
                    self.visible_height = ah as u32;
                }
            }

            let stride_raw = unsafe { current_type.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
                .map(|v| (v as i32).unsigned_abs() as usize)
                .unwrap_or(self.coded_width as usize);
            self.default_stride = stride_raw.max(self.coded_width as usize);

            if let Ok(info) = unsafe { mft.GetOutputStreamInfo(self.out_stream_id) } {
                let provides_mask = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0
                    | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0)
                    as u32;
                self.mft_provides_samples = (info.dwFlags & provides_mask) != 0;
                self.output_buf_size = info.cbSize;
            }

            tracing::info!(
                coded = %format!("{}x{}", self.coded_width, self.coded_height),
                visible = %format!("{}x{}", self.visible_width, self.visible_height),
                stride = self.default_stride,
                mft_provides_samples = self.mft_provides_samples,
                "Media Foundation decoder output configured (NV12)"
            );
            Ok(())
        }

        fn build_input_sample(
            annex_b: &[u8],
            timestamp_us: u32,
        ) -> Result<IMFSample, DecodeError> {
            let len_u32 = u32::try_from(annex_b.len()).map_err(|_| {
                DecodeError::MediaFoundation {
                    stage: "build_input_sample",
                    detail: "frame length exceeds u32::MAX".to_owned(),
                }
            })?;

            let sample = unsafe { MFCreateSample() }.map_err(|err| {
                DecodeError::MediaFoundation {
                    stage: "MFCreateSample",
                    detail: err.to_string(),
                }
            })?;
            let buffer = unsafe { MFCreateMemoryBuffer(len_u32) }.map_err(|err| {
                DecodeError::MediaFoundation {
                    stage: "MFCreateMemoryBuffer",
                    detail: err.to_string(),
                }
            })?;

            let mut dst_ptr: *mut u8 = std::ptr::null_mut();
            unsafe { buffer.Lock(&mut dst_ptr, None, None) }.map_err(|err| {
                DecodeError::MediaFoundation {
                    stage: "IMFMediaBuffer::Lock(input)",
                    detail: err.to_string(),
                }
            })?;
            {
                let _unlock = BufferLockGuard { buffer: &buffer };
                if dst_ptr.is_null() {
                    return Err(DecodeError::MediaFoundation {
                        stage: "IMFMediaBuffer::Lock(input)",
                        detail: "null buffer pointer".to_owned(),
                    });
                }
                // SAFETY: Buffer was allocated for `len_u32` bytes and is currently locked.
                unsafe { std::ptr::copy_nonoverlapping(annex_b.as_ptr(), dst_ptr, annex_b.len()) };
            }

            unsafe { buffer.SetCurrentLength(len_u32) }.map_err(|err| {
                DecodeError::MediaFoundation {
                    stage: "SetCurrentLength",
                    detail: err.to_string(),
                }
            })?;
            unsafe { sample.AddBuffer(&buffer) }.map_err(|err| DecodeError::MediaFoundation {
                stage: "IMFSample::AddBuffer",
                detail: err.to_string(),
            })?;
            // Convert microseconds to 100-nanosecond Media Foundation time units.
            let _ = unsafe { sample.SetSampleTime(i64::from(timestamp_us) * 10) };
            Ok(sample)
        }

        fn allocate_output_sample(&self) -> Result<IMFSample, DecodeError> {
            let fallback_nv12 = self
                .default_stride
                .saturating_mul(self.coded_height as usize)
                .saturating_mul(3)
                / 2;
            let bytes = self
                .output_buf_size
                .max(u32::try_from(fallback_nv12).unwrap_or(0))
                .max(64 * 1024);

            let sample = unsafe { MFCreateSample() }.map_err(|err| {
                DecodeError::MediaFoundation {
                    stage: "MFCreateSample(output)",
                    detail: err.to_string(),
                }
            })?;
            let buffer = unsafe { MFCreateMemoryBuffer(bytes) }.map_err(|err| {
                DecodeError::MediaFoundation {
                    stage: "MFCreateMemoryBuffer(output)",
                    detail: err.to_string(),
                }
            })?;
            unsafe { sample.AddBuffer(&buffer) }.map_err(|err| DecodeError::MediaFoundation {
                stage: "AddBuffer(output)",
                detail: err.to_string(),
            })?;
            Ok(sample)
        }

        fn extract_decoded_frame(
            &mut self,
            sample: &IMFSample,
            decode_us: u32,
        ) -> Result<DecodedFrame, DecodeError> {
            if self.visible_width == 0 || self.visible_height == 0 {
                return Err(DecodeError::InvalidDimensions {
                    width: self.visible_width,
                    height: self.visible_height,
                });
            }

            // Fast zero-copy path: extract the GPU-resident D3D11 NV12 texture array slice
            // directly from `IMFDXGIBuffer` without locking or touching CPU RAM.
            if self.d3d11_zero_copy {
                if let Ok(buf0) = unsafe { sample.GetBufferByIndex(0) } {
                    if let Ok(dxgi_buf) = buf0.cast::<IMFDXGIBuffer>() {
                        let mut raw_tex: *mut std::ffi::c_void = std::ptr::null_mut();
                        let got_tex = unsafe {
                            dxgi_buf.GetResource(&ID3D11Texture2D::IID, &mut raw_tex)
                        };
                        if got_tex.is_ok() && !raw_tex.is_null() {
                            // SAFETY: `GetResource` succeeded with `ID3D11Texture2D::IID` and
                            // returned an owned COM pointer (`AddRef`ed by Media Foundation).
                            let texture = unsafe { ID3D11Texture2D::from_raw(raw_tex) };
                            if let Ok(subresource_idx) = unsafe { dxgi_buf.GetSubresourceIndex() } {
                                return Ok(DecodedFrame::D3d11Nv12 {
                                    texture,
                                    subresource_idx,
                                    device_generation: self.d3d11_generation,
                                    width: self.visible_width,
                                    height: self.visible_height,
                                    crop_x: self.crop_x,
                                    crop_y: self.crop_y,
                                    decode_us,
                                    _sample: sample.clone(),
                                });
                            }
                        }
                    }
                }
            }

            let buffer = unsafe { sample.ConvertToContiguousBuffer() }.map_err(|err| {
                DecodeError::MediaFoundation {
                    stage: "ConvertToContiguousBuffer",
                    detail: err.to_string(),
                }
            })?;

            // Handle non-contiguous 2D surfaces cleanly via IMF2DBuffer::ContiguousCopyTo.
            if let Ok(buf2d) = buffer.cast::<IMF2DBuffer>() {
                let is_contig = unsafe { buf2d.IsContiguousFormat() }
                    .map(|b| b.0 != 0)
                    .unwrap_or(true);
                if !is_contig {
                    if let Ok(contig_len) = unsafe { buf2d.GetContiguousLength() } {
                        if contig_len > 0 {
                            let mut nv12 = vec![0u8; contig_len as usize];
                            if unsafe { buf2d.ContiguousCopyTo(&mut nv12) }.is_ok() {
                                let stride = self.coded_width as usize;
                                let plane_h = self.coded_height as usize;
                                validate_nv12_layout(
                                    nv12.len(),
                                    stride,
                                    plane_h,
                                    self.crop_x,
                                    self.crop_y,
                                    self.visible_width,
                                    self.visible_height,
                                )?;
                                return Ok(DecodedFrame::CpuNv12(DecodedNv12Frame {
                                    width: self.visible_width,
                                    height: self.visible_height,
                                    stride,
                                    plane_height: plane_h,
                                    crop_x: self.crop_x,
                                    crop_y: self.crop_y,
                                    decode_us,
                                    nv12,
                                }));
                            }
                        }
                    }
                }
            }

            let mut ptr: *mut u8 = std::ptr::null_mut();
            let mut cur_len = 0u32;
            unsafe { buffer.Lock(&mut ptr, None, Some(&mut cur_len)) }.map_err(|err| {
                DecodeError::MediaFoundation {
                    stage: "IMFMediaBuffer::Lock(output)",
                    detail: err.to_string(),
                }
            })?;
            let _unlock = BufferLockGuard { buffer: &buffer };

            if ptr.is_null() || cur_len == 0 {
                return Err(DecodeError::BufferTooSmall {
                    required: 1,
                    actual: 0,
                });
            }

            // SAFETY: `ptr` is valid for `cur_len` bytes while `_unlock` holds the MF buffer lock.
            let slice = unsafe { std::slice::from_raw_parts(ptr, cur_len as usize) };

            let coded_w = self.coded_width as usize;
            let coded_h = self.coded_height as usize;
            let vis_h = self.visible_height as usize;
            let preferred_stride = self.default_stride.max(coded_w);

            let needed_coded = preferred_stride
                .saturating_mul(coded_h.saturating_add(coded_h.div_ceil(2)));
            let (stride, plane_h) = if slice.len() >= needed_coded {
                (preferred_stride, coded_h)
            } else {
                let needed_tight_coded =
                    coded_w.saturating_mul(coded_h.saturating_add(coded_h.div_ceil(2)));
                if slice.len() >= needed_tight_coded {
                    (coded_w, coded_h)
                } else {
                    (coded_w, vis_h)
                }
            };

            validate_nv12_layout(
                slice.len(),
                stride,
                plane_h,
                self.crop_x,
                self.crop_y,
                self.visible_width,
                self.visible_height,
            )?;

            // Copy raw NV12 bytes directly (zero CPU YUV->RGB conversion on the hot decode thread).
            let copy_len = stride
                .saturating_mul(plane_h.saturating_add(plane_h.div_ceil(2)))
                .min(slice.len());

            Ok(DecodedFrame::CpuNv12(DecodedNv12Frame {
                width: self.visible_width,
                height: self.visible_height,
                stride,
                plane_height: plane_h,
                crop_x: self.crop_x,
                crop_y: self.crop_y,
                decode_us,
                nv12: slice[..copy_len].to_vec(),
            }))
        }

        fn drain_outputs(
            &mut self,
            out: &mut Vec<DecodedFrame>,
            decode_start: Instant,
        ) -> Result<(), DecodeError> {
            for _ in 0..MAX_OUTPUT_DRAIN_ITERS {
                let sample_opt = if self.mft_provides_samples {
                    None
                } else {
                    Some(self.allocate_output_sample()?)
                };
                let mut output_buf = OwnedMftOutputBuffer::new(self.out_stream_id, sample_opt);
                let mut status = 0u32;

                let call_res = {
                    let mft = self.mft.as_ref().ok_or(DecodeError::MediaFoundation {
                        stage: "ProcessOutput",
                        detail: "decoder MFT not initialized".to_owned(),
                    })?;
                    unsafe { mft.ProcessOutput(0, &mut output_buf.buf, &mut status) }
                };

                match call_res {
                    Ok(()) => {
                        let format_changed = (output_buf.buf[0].dwStatus
                            & (MFT_OUTPUT_DATA_BUFFER_FORMAT_CHANGE.0 as u32))
                            != 0;
                        if format_changed {
                            self.select_nv12_output_type()?;
                        }
                        if let Some(out_sample) = output_buf.take_sample() {
                            let decode_us = decode_start
                                .elapsed()
                                .as_micros()
                                .min(u128::from(u32::MAX))
                                as u32;
                            match self.extract_decoded_frame(&out_sample, decode_us) {
                                Ok(frame) => out.push(frame),
                                Err(err) => {
                                    tracing::warn!(
                                        error = %err,
                                        "failed extracting decoded NV12 sample"
                                    );
                                }
                            }
                        }
                    }
                    Err(err) if err.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        drop(output_buf);
                        self.select_nv12_output_type()?;
                    }
                    Err(err) if err.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                        break;
                    }
                    Err(err) => {
                        return Err(DecodeError::MediaFoundation {
                            stage: "ProcessOutput",
                            detail: err.to_string(),
                        });
                    }
                }
            }
            Ok(())
        }

        /// Feeds one Annex-B H.264/HEVC access unit and returns all newly decoded frames.
        pub fn decode_frame(
            &mut self,
            annex_b: &[u8],
            timestamp_us: u32,
        ) -> Result<Vec<DecodedFrame>, DecodeError> {
            if annex_b.is_empty() {
                return Err(DecodeError::EmptyInput);
            }

            let decode_start = Instant::now();
            let sample = Self::build_input_sample(annex_b, timestamp_us)?;
            let mut frames = Vec::new();

            let input_res = {
                let mft = self.mft.as_ref().ok_or(DecodeError::MediaFoundation {
                    stage: "ProcessInput",
                    detail: "decoder MFT not initialized".to_owned(),
                })?;
                unsafe { mft.ProcessInput(self.in_stream_id, &sample, 0) }
            };

            if let Err(err) = input_res {
                if err.code() == MF_E_NOTACCEPTING {
                    self.drain_outputs(&mut frames, decode_start)?;
                    let mft = self.mft.as_ref().ok_or(DecodeError::MediaFoundation {
                        stage: "ProcessInput(retry)",
                        detail: "decoder MFT not initialized".to_owned(),
                    })?;
                    unsafe { mft.ProcessInput(self.in_stream_id, &sample, 0) }.map_err(|retry| {
                        DecodeError::MediaFoundation {
                            stage: "ProcessInput(retry)",
                            detail: retry.to_string(),
                        }
                    })?;
                } else {
                    return Err(DecodeError::MediaFoundation {
                        stage: "ProcessInput",
                        detail: err.to_string(),
                    });
                }
            }

            self.drain_outputs(&mut frames, decode_start)?;
            Ok(frames)
        }
    }

    impl Drop for MfVideoDecoder {
        fn drop(&mut self) {
            if let Some(mft) = self.mft.take() {
                if self.d3d11_zero_copy {
                    // Detach the DXGI device manager before tearing down the MFT.
                    let _ = unsafe { mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0) };
                }
                drop(mft);
            }
            self.dxgi_manager.take();
            if let Some(activate) = self.activate.take() {
                // SAFETY: Shuts down the activated MFT before MFShutdown / CoUninitialize.
                let _ = unsafe { activate.ShutdownObject() };
            }
        }
    }
}

#[cfg(windows)]
pub use win_impl::MfVideoDecoder;

#[cfg(not(windows))]
pub struct MfVideoDecoder {
    codec: CodecId,
}

#[cfg(not(windows))]
impl MfVideoDecoder {
    pub fn new(
        codec: CodecId,
        _initial_width: u16,
        _initial_height: u16,
    ) -> Result<Self, DecodeError> {
        let _ = codec;
        Err(DecodeError::UnsupportedPlatform)
    }

    pub const fn codec(&self) -> CodecId {
        self.codec
    }

    pub fn flush(&mut self) {}

    pub fn decode_frame(
        &mut self,
        _annex_b: &[u8],
        _timestamp_us: u32,
    ) -> Result<Vec<DecodedFrame>, DecodeError> {
        Err(DecodeError::UnsupportedPlatform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_solid_nv12(width: usize, height: usize, stride: usize, y: u8, u: u8, v: u8) -> Vec<u8> {
        let uv_h = height.div_ceil(2);
        let mut buf = vec![0u8; stride * (height + uv_h)];
        for row in 0..height {
            for col in 0..width {
                buf[row * stride + col] = y;
            }
        }
        let uv_base = stride * height;
        for row in 0..uv_h {
            let mut col = 0;
            while col + 1 < stride {
                buf[uv_base + row * stride + col] = u;
                buf[uv_base + row * stride + col + 1] = v;
                col += 2;
            }
            if col < stride {
                buf[uv_base + row * stride + col] = u;
            }
        }
        buf
    }

    #[test]
    fn nv12_to_bgra_converts_black_white_and_primary_bt709_colors() {
        // Black: Y=16, U=128, V=128 -> BGRA (0, 0, 0, 255)
        let black_nv12 = make_solid_nv12(4, 4, 4, 16, 128, 128);
        let black = nv12_to_bgra(&black_nv12, 4, 4, 4).expect("black frame");
        assert_eq!(black.len(), 4 * 4 * 4);
        assert!(black.as_chunks::<4>().0.iter().all(|&px| px == [0, 0, 0, 255]));

        // White: Y=235, U=128, V=128 -> BGRA (255, 255, 255, 255)
        let white_nv12 = make_solid_nv12(4, 4, 8, 235, 128, 128);
        let white = nv12_to_bgra(&white_nv12, 4, 4, 8).expect("white strided frame");
        assert!(white
            .as_chunks::<4>()
            .0
            .iter()
            .all(|&px| px == [255, 255, 255, 255]));

        // BT.709 Pure Red: Y=63, U=102, V=240 -> B~0, G~0..2, R~255, A=255
        let red_nv12 = make_solid_nv12(2, 2, 2, 63, 102, 240);
        let red = nv12_to_bgra(&red_nv12, 2, 2, 2).expect("red frame");
        for px in red.as_chunks::<4>().0 {
            assert!(px[0] <= 2, "expected B near 0, got {}", px[0]);
            assert!(px[1] <= 3, "expected G near 0, got {}", px[1]);
            assert!(px[2] >= 253, "expected R near 255, got {}", px[2]);
            assert_eq!(px[3], 255);
        }

        // BT.709 Pure Green: Y=173, U=42, V=26 -> B~0..2, G~255, R~0..2, A=255
        let green_nv12 = make_solid_nv12(2, 2, 2, 173, 42, 26);
        let green = nv12_to_bgra(&green_nv12, 2, 2, 2).expect("green frame");
        for px in green.as_chunks::<4>().0 {
            assert!(px[0] <= 3, "expected B near 0, got {}", px[0]);
            assert!(px[1] >= 253, "expected G near 255, got {}", px[1]);
            assert!(px[2] <= 3, "expected R near 0, got {}", px[2]);
            assert_eq!(px[3], 255);
        }

        // BT.709 Pure Blue: Y=32, U=240, V=118 -> B~255, G~0..2, R~0..2, A=255
        let blue_nv12 = make_solid_nv12(2, 2, 2, 32, 240, 118);
        let blue = nv12_to_bgra(&blue_nv12, 2, 2, 2).expect("blue frame");
        for px in blue.as_chunks::<4>().0 {
            assert!(px[0] >= 253, "expected B near 255, got {}", px[0]);
            assert!(px[1] <= 3, "expected G near 0, got {}", px[1]);
            assert!(px[2] <= 3, "expected R near 0, got {}", px[2]);
            assert_eq!(px[3], 255);
        }
    }

    #[test]
    fn nv12_to_bgra_handles_odd_small_cropped_and_invalid_inputs() {
        // Odd 1x1 frame with stride 2.
        let one = make_solid_nv12(1, 1, 2, 235, 128, 128);
        let frame_1x1 = nv12_to_bgra(&one, 1, 1, 2).expect("1x1 frame");
        assert_eq!(frame_1x1, vec![255, 255, 255, 255]);

        // Odd 3x3 frame with tight stride == width == 3 (must not panic on trailing odd chroma column).
        let odd_3x3 = make_solid_nv12(3, 3, 3, 126, 128, 128);
        let frame_3x3 = nv12_to_bgra(&odd_3x3, 3, 3, 3).expect("3x3 odd frame");
        assert_eq!(frame_3x3.len(), 3 * 3 * 4);
        assert!(frame_3x3.as_chunks::<4>().0.iter().all(|px| px[3] == 255));

        // Macroblock-padded coded height (16 rows) cropped to visible 6x10 region (like 1088 -> 1080).
        let padded = make_solid_nv12(16, 16, 16, 235, 128, 128);
        let cropped = nv12_region_to_bgra(&padded, 16, 16, 2, 2, 6, 10).expect("cropped region");
        assert_eq!(cropped.len(), 6 * 10 * 4);
        assert!(cropped
            .as_chunks::<4>()
            .0
            .iter()
            .all(|&px| px == [255, 255, 255, 255]));

        // Lazy `DecodedFrame::to_bgra()` matches `nv12_region_to_bgra`.
        let decoded = DecodedFrame::CpuNv12(DecodedNv12Frame {
            width: 6,
            height: 10,
            stride: 16,
            plane_height: 16,
            crop_x: 2,
            crop_y: 2,
            decode_us: 850,
            nv12: padded,
        });
        assert_eq!(decoded.width(), 6);
        assert_eq!(decoded.height(), 10);
        assert_eq!(decoded.decode_us(), 850);
        assert!(!decoded.is_zero_copy());
        assert_eq!(decoded.to_bgra().expect("lazy to_bgra"), cropped);

        // Error paths.
        assert!(matches!(
            nv12_to_bgra(&one, 0, 4, 4),
            Err(DecodeError::InvalidDimensions { .. })
        ));
        assert!(matches!(
            nv12_to_bgra(&one, 4, 0, 4),
            Err(DecodeError::InvalidDimensions { .. })
        ));
        assert!(matches!(
            nv12_to_bgra(&one, 4, 4, 2),
            Err(DecodeError::InvalidStride { .. })
        ));
        assert!(matches!(
            nv12_to_bgra(&[0u8; 4], 4, 4, 4),
            Err(DecodeError::BufferTooSmall { .. })
        ));
    }

    #[cfg(windows)]
    #[test]
    fn mf_subtype_maps_h264_hevc_av1_and_rejects_opus() {
        let av1 = win_impl::codec_to_mf_subtype(CodecId::Av1).expect("AV1 MF subtype");
        assert_eq!(av1, win_impl::MF_VIDEO_FORMAT_AV1);
        assert_eq!(av1.data1, 0x3130_5641); // FourCC 'AV01'
        assert!(win_impl::codec_to_mf_subtype(CodecId::H264).is_ok());
        assert!(win_impl::codec_to_mf_subtype(CodecId::Hevc).is_ok());
        assert!(matches!(
            win_impl::codec_to_mf_subtype(CodecId::Opus),
            Err(DecodeError::UnsupportedCodec(CodecId::Opus))
        ));
    }
}
