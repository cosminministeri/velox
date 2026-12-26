use thiserror::Error;
use velox_core::protocol::CodecId;

/// Guaranteed hardware/codec fallback order (`AV1 -> HEVC -> H.264`, `HEVC -> H.264`, `H.264`).
pub const fn codec_fallback_chain(requested: CodecId) -> &'static [CodecId] {
    match requested {
        CodecId::Av1 => &[CodecId::Av1, CodecId::Hevc, CodecId::H264],
        CodecId::Hevc => &[CodecId::Hevc, CodecId::H264],
        CodecId::H264 => &[CodecId::H264],
        CodecId::Opus => &[],
    }
}

/// Single encoded H.264/HEVC Annex-B access unit emitted by Media Foundation.
#[derive(Debug, Clone)]
pub struct EncodedPacket {
    pub data: Vec<u8>,
    pub timestamp_100ns: i64,
    pub is_keyframe: bool,
}

#[derive(Debug, Error)]
pub enum EncodeError {
    #[error("COM initialization failed: {0}")]
    ComInit(String),
    #[error("Media Foundation startup failed: {0}")]
    MfStartup(String),
    #[error("invalid video dimensions: {width}x{height} (must be >= 16x16 after even alignment)")]
    InvalidDimensions { width: u32, height: u32 },
    #[error("unsupported video codec: {0:?}")]
    UnsupportedCodec(CodecId),
    #[error("no Media Foundation encoder MFT available: {0}")]
    NoEncoderAvailable(String),
    #[error("Media Foundation encoder configuration failed: {0}")]
    ConfigureFailed(String),
    #[error("Media Foundation encoding failed: {0}")]
    EncodeFailed(String),
    #[error("invalid video input buffer: expected at least {expected} bytes, got {actual}")]
    InvalidInputBuffer { expected: usize, actual: usize },
    #[cfg(not(windows))]
    #[error("Media Foundation hardware encoding is only supported on Windows")]
    UnsupportedPlatform,
}

/// Clamps arbitrary display dimensions down to even values required by NV12 4:2:0 encoders.
pub fn align_even_dimensions(width: u32, height: u32) -> Result<(u32, u32), EncodeError> {
    let even_w = width & !1;
    let even_h = height & !1;
    if even_w < 16 || even_h < 16 {
        return Err(EncodeError::InvalidDimensions { width, height });
    }
    Ok((even_w, even_h))
}

#[inline]
fn rgb_to_y_bt709(r: i32, g: i32, b: i32) -> u8 {
    (((187 * r + 629 * g + 64 * b + 512) >> 10) + 16).clamp(16, 235) as u8
}

#[inline]
fn rgb_to_uv_bt709(r: i32, g: i32, b: i32) -> (u8, u8) {
    let u = (((-26 * r - 86 * g + 112 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
    let v = (((112 * r - 102 * g - 10 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
    (u, v)
}

/// Fast integer BT.709 limited-range BGRA -> NV12 converter handling arbitrary row stride and odd
/// dimensions (matching the Windows client's BT.709 NV12 -> BGRA decoder).
///
/// Odd dimensions are safely clamped to `(width & !1, height & !1)`.
pub fn bgra_to_nv12(
    bgra: &[u8],
    width: u32,
    height: u32,
    stride: usize,
    out_nv12: &mut Vec<u8>,
) -> Result<(u32, u32), EncodeError> {
    let even_w = (width & !1) as usize;
    let even_h = (height & !1) as usize;
    if even_w < 2 || even_h < 2 {
        return Err(EncodeError::InvalidDimensions { width, height });
    }

    let min_row_bytes = even_w.checked_mul(4).ok_or(EncodeError::InvalidDimensions {
        width,
        height,
    })?;
    if stride < min_row_bytes {
        return Err(EncodeError::InvalidInputBuffer {
            expected: min_row_bytes,
            actual: stride,
        });
    }

    let required_bytes = (even_h - 1)
        .checked_mul(stride)
        .and_then(|v| v.checked_add(min_row_bytes))
        .ok_or(EncodeError::InvalidDimensions { width, height })?;
    if bgra.len() < required_bytes {
        return Err(EncodeError::InvalidInputBuffer {
            expected: required_bytes,
            actual: bgra.len(),
        });
    }

    let y_size = even_w
        .checked_mul(even_h)
        .ok_or(EncodeError::InvalidDimensions { width, height })?;
    let uv_size = y_size / 2;
    let nv12_size = y_size
        .checked_add(uv_size)
        .ok_or(EncodeError::InvalidDimensions { width, height })?;
    out_nv12.resize(nv12_size, 0);

    let (y_plane, uv_plane) = out_nv12.split_at_mut(y_size);

    for pair_y in 0..(even_h / 2) {
        let row0_idx = pair_y * 2;
        let row1_idx = row0_idx + 1;

        let src0 = &bgra[row0_idx * stride..row0_idx * stride + min_row_bytes];
        let src1 = &bgra[row1_idx * stride..row1_idx * stride + min_row_bytes];

        let (dst_y0, dst_y1) = y_plane[row0_idx * even_w..(row1_idx + 1) * even_w].split_at_mut(even_w);
        let dst_uv = &mut uv_plane[pair_y * even_w..(pair_y + 1) * even_w];

        for pair_x in 0..(even_w / 2) {
            let px0 = pair_x * 2;
            let px1 = px0 + 1;
            let o0 = px0 * 4;
            let o1 = px1 * 4;

            let b00 = i32::from(src0[o0]);
            let g00 = i32::from(src0[o0 + 1]);
            let r00 = i32::from(src0[o0 + 2]);

            let b01 = i32::from(src0[o1]);
            let g01 = i32::from(src0[o1 + 1]);
            let r01 = i32::from(src0[o1 + 2]);

            let b10 = i32::from(src1[o0]);
            let g10 = i32::from(src1[o0 + 1]);
            let r10 = i32::from(src1[o0 + 2]);

            let b11 = i32::from(src1[o1]);
            let g11 = i32::from(src1[o1 + 1]);
            let r11 = i32::from(src1[o1 + 2]);

            dst_y0[px0] = rgb_to_y_bt709(r00, g00, b00);
            dst_y0[px1] = rgb_to_y_bt709(r01, g01, b01);
            dst_y1[px0] = rgb_to_y_bt709(r10, g10, b10);
            dst_y1[px1] = rgb_to_y_bt709(r11, g11, b11);

            let avg_r = (r00 + r01 + r10 + r11 + 2) >> 2;
            let avg_g = (g00 + g01 + g10 + g11 + 2) >> 2;
            let avg_b = (b00 + b01 + b10 + b11 + 2) >> 2;
            let (u, v) = rgb_to_uv_bt709(avg_r, avg_g, avg_b);

            dst_uv[px0] = u;
            dst_uv[px1] = v;
        }
    }

    Ok((even_w as u32, even_h as u32))
}

/// Parses AV1 Open Bitstream Units (OBU) to detect keyframes (`OBU_SEQUENCE_HEADER` or
/// `OBU_FRAME_HEADER` / `OBU_FRAME` with `show_existing_frame == 0` and `frame_type == KEY_FRAME`).
pub fn detect_av1_keyframe(data: &[u8]) -> bool {
    let mut i = 0usize;
    let len = data.len();
    let mut steps = 0usize;
    while i < len && steps < 64 {
        steps += 1;
        let header = data[i];
        i += 1;
        // Forbidden bit (bit 7) must be 0 in valid OBUs.
        if (header & 0x80) != 0 {
            return false;
        }
        let obu_type = (header >> 3) & 0x0F;
        let has_extension = (header & 0x04) != 0;
        let has_size = (header & 0x02) != 0;

        if has_extension {
            if i >= len {
                return false;
            }
            i += 1;
        }

        let obu_size = if has_size {
            // LEB128 unsigned integer (up to 8 bytes per AV1 spec).
            let mut value: usize = 0;
            let mut shift = 0u32;
            let mut ok = false;
            for _ in 0..8 {
                if i >= len {
                    return false;
                }
                let byte = data[i];
                i += 1;
                value |= usize::from(byte & 0x7F) << shift;
                if (byte & 0x80) == 0 {
                    ok = true;
                    break;
                }
                shift += 7;
                if shift >= usize::BITS {
                    return false;
                }
            }
            if !ok {
                return false;
            }
            Some(value)
        } else {
            None
        };

        // OBU_SEQUENCE_HEADER (1) always precedes a random-access keyframe.
        if obu_type == 1 {
            return true;
        }
        // OBU_FRAME_HEADER (3) or OBU_FRAME (6): inspect uncompressed header first 3 bits
        // (`show_existing_frame` = bit 7, `frame_type` = bits 6..5, `00` = KEY_FRAME).
        if (obu_type == 3 || obu_type == 6) && i < len {
            let first = data[i];
            let show_existing_frame = (first & 0x80) != 0;
            let frame_type = (first >> 5) & 0x03;
            if !show_existing_frame && frame_type == 0 {
                return true;
            }
        }

        match obu_size {
            Some(sz) => {
                let Some(next) = i.checked_add(sz) else {
                    break;
                };
                i = next;
            }
            None => break,
        }
    }
    false
}

/// Scans an Annex-B bitstream (`00 00 01` / `00 00 00 01`) for H.264 IDR/SPS or HEVC IDR/VPS NALs,
/// or parses AV1 OBUs for `CodecId::Av1`.
pub fn detect_annexb_keyframe(codec: CodecId, data: &[u8]) -> bool {
    if codec == CodecId::Av1 {
        return detect_av1_keyframe(data);
    }
    let mut i = 0usize;
    let len = data.len();
    while i + 3 < len {
        let nal_start = if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                Some(i + 3)
            } else if i + 4 < len && data[i + 2] == 0 && data[i + 3] == 1 {
                Some(i + 4)
            } else {
                None
            }
        } else {
            None
        };

        if let Some(pos) = nal_start {
            let header = data[pos];
            let is_kf = match codec {
                CodecId::H264 => {
                    let nal_type = header & 0x1F;
                    nal_type == 5 || nal_type == 7
                }
                CodecId::Hevc => {
                    let nal_type = (header >> 1) & 0x3F;
                    matches!(nal_type, 19 | 20 | 32)
                }
                CodecId::Av1 | CodecId::Opus => false,
            };
            if is_kf {
                return true;
            }
            i = pos + 1;
        } else {
            i += 1;
        }
    }
    false
}

#[cfg(windows)]
mod platform {
    use std::mem::ManuallyDrop;

    use velox_core::protocol::{ChromaMode, CodecId};
    use windows::core::{IUnknown, GUID, Interface, VARIANT};
    use windows::Win32::Foundation::{E_NOTIMPL, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::Graphics::Direct3D11::{
        ID3D11Device, ID3D11Texture2D, D3D11_TEXTURE2D_DESC,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;
    use windows::Win32::Media::MediaFoundation::{
        eAVEncCommonRateControlMode_CBR, eAVEncH264VProfile_High, eAVEncH265VProfile_Main_420_8,
        ICodecAPI, IMF2DBuffer, IMFActivate, IMFDXGIDeviceManager, IMFMediaBuffer,
        IMFMediaEventGenerator, IMFMediaType, IMFSample, IMFTransform, MFCreateDXGIDeviceManager,
        MFCreateDXGISurfaceBuffer, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
        MFMediaType_Video, MFNominalRange_16_235, MFShutdown, MFStartup, MFTEnumEx,
        MFSampleExtension_CleanPoint, MFSTARTUP_NOSOCKET, MFVideoFormat_H264, MFVideoFormat_HEVC,
        MFVideoFormat_NV12, MFVideoInterlace_Progressive, MFVideoPrimaries_BT709,
        MFVideoTransFunc_709, MFVideoTransferMatrix_BT709, CODECAPI_AVEncCommonBufferSize,
        CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonQualityVsSpeed,
        CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVDefaultBPictureCount,
        CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode,
        MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS, MEError, METransformDrainComplete,
        METransformHaveOutput, METransformNeedInput, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG,
        MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
        MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
        MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
        MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
        MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_INFO,
        MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MF_EVENT_FLAG_NO_WAIT,
        MF_E_NO_EVENTS_AVAILABLE, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
        MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
        MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
        MF_MT_TRANSFER_FUNCTION, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_VIDEO_PRIMARIES,
        MF_MT_YUV_MATRIX, MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
    };
    use windows::Win32::System::Com::{
        CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED,
    };

    use super::{
        align_even_dimensions, bgra_to_nv12, codec_fallback_chain, detect_annexb_keyframe,
        EncodeError, EncodedPacket,
    };

    /// Official Windows SDK `MFVideoFormat_AV1` GUID (`DEFINE_MEDIATYPE_GUID(..., FCC('AV01'))`).
    const MF_VIDEO_FORMAT_AV1: GUID = GUID::from_u128(0x31305641_0000_0010_8000_00aa00389b71);

    const MIN_BITRATE_KBPS: u32 = 300;
    const MAX_BITRATE_KBPS: u32 = 150_000;
    const MAX_EVENT_LOOP_STEPS: usize = 64;

    /// Returns the universally compatible 4:2:0 output profile IDC for H.264/HEVC.
    ///
    /// Because the capture/render pipeline uses NV12 (4:2:0), we NEVER request H.264 High 4:4:4
    /// Predictive (244) or HEVC Main 4:4:4 (11), which cause hardware decode failures on Android
    /// `MediaCodec` and Windows DXVA NV12 decoders. `ChromaMode::Sharp444` instead applies
    /// high-sharpness CBR tuning (`QualityVsSpeed = 80`, VBV `/10`) within standard High/Main.
    pub(super) fn output_profile_idc_for_codec(codec: CodecId, _chroma: ChromaMode) -> u32 {
        match codec {
            CodecId::H264 => eAVEncH264VProfile_High.0 as u32,
            CodecId::Hevc => eAVEncH265VProfile_Main_420_8.0 as u32,
            // AV1 Main profile is negotiated natively by the HW AV1 MFT.
            CodecId::Av1 | CodecId::Opus => 0,
        }
    }

    /// Returns `(vbv_divisor, quality_vs_speed)` tuning for the requested chroma sharpness mode.
    pub(super) const fn chroma_sharpness_tuning(chroma_mode: ChromaMode) -> (u32, u32) {
        match chroma_mode {
            ChromaMode::Sharp444 => (10, 80),
            ChromaMode::Standard420 => (16, 50),
        }
    }

    fn has_hardware_mft_for_codec(codec: CodecId) -> bool {
        let Ok(subtype) = codec_guid(codec) else {
            return false;
        };
        let output_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: subtype,
        };
        let mut pp_activate: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count: u32 = 0;
        let flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER;

        // SAFETY: `output_info`, `pp_activate`, and `count` are valid pointers.
        let res = unsafe {
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                flags,
                None,
                Some(&output_info),
                &mut pp_activate,
                &mut count,
            )
        };

        let mut found = false;
        if !pp_activate.is_null() {
            // SAFETY: Move every COM pointer out to release refcounts cleanly, then free array.
            unsafe {
                let slice = std::slice::from_raw_parts_mut(pp_activate, count as usize);
                for slot in slice {
                    if slot.take().is_some() {
                        found = true;
                    }
                }
                CoTaskMemFree(Some(pp_activate.cast()));
            }
        }
        res.is_ok() && found
    }

    /// Lightweight Media Foundation hardware encoder probe (`MFT_ENUM_FLAG_HARDWARE`) that checks
    /// `(av1_supported, hevc_supported)` without activating heavy GPU encoder sessions.
    pub fn probe_hw_encoder_support() -> (bool, bool) {
        let Ok(_com) = ComGuard::init_multithreaded() else {
            return (false, false);
        };
        let Ok(_mf) = MfGuard::startup() else {
            return (false, false);
        };
        (
            has_hardware_mft_for_codec(CodecId::Av1),
            has_hardware_mft_for_codec(CodecId::Hevc),
        )
    }

    #[inline]
    fn pack_u64(high: u32, low: u32) -> u64 {
        (u64::from(high) << 32) | u64::from(low)
    }

    struct ComGuard {
        should_uninit: bool,
    }

    impl ComGuard {
        fn init_multithreaded() -> Result<Self, EncodeError> {
            // SAFETY: Standard per-thread COM initialization.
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
                Err(EncodeError::ComInit(format!("0x{:08x}", hr.0 as u32)))
            }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                // SAFETY: Matches successful `CoInitializeEx` on the same thread.
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    struct MfGuard;

    impl MfGuard {
        fn startup() -> Result<Self, EncodeError> {
            // SAFETY: Initializes Media Foundation platform refcount for this process.
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }
                .map_err(|e| EncodeError::MfStartup(e.to_string()))?;
            Ok(Self)
        }
    }

    impl Drop for MfGuard {
        fn drop(&mut self) {
            // SAFETY: Balances `MFStartup` refcount cleanly after all MF COM objects drop.
            let _ = unsafe { MFShutdown() };
        }
    }

    struct BufferLockGuard<'a>(&'a IMFMediaBuffer);

    impl Drop for BufferLockGuard<'_> {
        fn drop(&mut self) {
            // SAFETY: Constructed only after `IMFMediaBuffer::Lock` succeeds.
            let _ = unsafe { self.0.Unlock() };
        }
    }

    struct ActivatedMft {
        activate: IMFActivate,
        transform: IMFTransform,
        codec_api: Option<ICodecAPI>,
        event_gen: Option<IMFMediaEventGenerator>,
        dxgi_manager: Option<IMFDXGIDeviceManager>,
        zero_copy: bool,
        native_444_active: bool,
        input_stream_id: u32,
        output_stream_id: u32,
        output_stream_info: MFT_OUTPUT_STREAM_INFO,
    }

    fn create_dxgi_device_manager(device: &ID3D11Device) -> Result<IMFDXGIDeviceManager, String> {
        let mut reset_token: u32 = 0;
        let mut manager_opt: Option<IMFDXGIDeviceManager> = None;
        // SAFETY: Standard Media Foundation DXGI device manager creation.
        unsafe { MFCreateDXGIDeviceManager(&mut reset_token, &mut manager_opt) }
            .map_err(|e| format!("MFCreateDXGIDeviceManager failed: {e}"))?;
        let manager = manager_opt
            .ok_or_else(|| "MFCreateDXGIDeviceManager returned null".to_owned())?;
        // SAFETY: Binds the shared multithread-protected `ID3D11Device` to the MF device manager.
        unsafe { manager.ResetDevice(device, reset_token) }
            .map_err(|e| format!("IMFDXGIDeviceManager::ResetDevice failed: {e}"))?;
        Ok(manager)
    }

    fn codec_guid(codec: CodecId) -> Result<GUID, EncodeError> {
        match codec {
            CodecId::H264 => Ok(MFVideoFormat_H264),
            CodecId::Hevc => Ok(MFVideoFormat_HEVC),
            CodecId::Av1 => Ok(MF_VIDEO_FORMAT_AV1),
            CodecId::Opus => Err(EncodeError::UnsupportedCodec(codec)),
        }
    }

    fn build_output_media_type(
        codec: CodecId,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        chroma_mode: ChromaMode,
        include_profile: bool,
    ) -> Result<IMFMediaType, EncodeError> {
        let subtype = codec_guid(codec)?;
        let avg_bitrate = bitrate_kbps
            .clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS)
            .saturating_mul(1_000);

        // SAFETY: Standard Media Foundation media type creation and attribute population.
        unsafe {
            let mt = MFCreateMediaType()
                .map_err(|e| EncodeError::ConfigureFailed(e.to_string()))?;
            mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| EncodeError::ConfigureFailed(e.to_string()))?;
            mt.SetGUID(&MF_MT_SUBTYPE, &subtype)
                .map_err(|e| EncodeError::ConfigureFailed(e.to_string()))?;
            mt.SetUINT32(&MF_MT_AVG_BITRATE, avg_bitrate)
                .map_err(|e| EncodeError::ConfigureFailed(e.to_string()))?;
            mt.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| EncodeError::ConfigureFailed(e.to_string()))?;
            mt.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))
                .map_err(|e| EncodeError::ConfigureFailed(e.to_string()))?;
            mt.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))
                .map_err(|e| EncodeError::ConfigureFailed(e.to_string()))?;
            mt.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
                .map_err(|e| EncodeError::ConfigureFailed(e.to_string()))?;
            let _ = mt.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
            let _ = mt.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32);
            let _ = mt.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
            let _ = mt.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32);

            if include_profile {
                let profile = output_profile_idc_for_codec(codec, chroma_mode);
                if profile != 0 {
                    let _ = mt.SetUINT32(&MF_MT_MPEG2_PROFILE, profile);
                }
            }

            Ok(mt)
        }
    }

    fn build_nv12_input_media_type(
        width: u32,
        height: u32,
        fps: u32,
        include_yuv_matrix: bool,
    ) -> Result<IMFMediaType, EncodeError> {
        // SAFETY: Standard Media Foundation NV12 media type construction.
        unsafe {
            let mt = MFCreateMediaType()
                .map_err(|e| EncodeError::ConfigureFailed(e.to_string()))?;
            mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| EncodeError::ConfigureFailed(e.to_string()))?;
            mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                .map_err(|e| EncodeError::ConfigureFailed(e.to_string()))?;
            mt.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| EncodeError::ConfigureFailed(e.to_string()))?;
            mt.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))
                .map_err(|e| EncodeError::ConfigureFailed(e.to_string()))?;
            mt.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))
                .map_err(|e| EncodeError::ConfigureFailed(e.to_string()))?;
            mt.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
                .map_err(|e| EncodeError::ConfigureFailed(e.to_string()))?;
            if include_yuv_matrix {
                let _ = mt.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
                let _ = mt.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32);
                let _ = mt.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
                let _ = mt.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32);
            }
            Ok(mt)
        }
    }

    fn configure_low_latency(
        codec_api: &ICodecAPI,
        fps: u32,
        bitrate_kbps: u32,
        chroma_mode: ChromaMode,
    ) {
        let low_latency = VARIANT::from(true);
        let zero_b_frames = VARIANT::from(0u32);
        let rate_control_cbr = VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32);
        // Use a long GOP (5s) + on-demand PLI keyframes to prevent periodic IDR luma pumping.
        let gop_size = VARIANT::from(fps.clamp(15, 240).saturating_mul(5));
        let bitrate_bps = bitrate_kbps
            .clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS)
            .saturating_mul(1_000);
        let mean_bitrate = VARIANT::from(bitrate_bps);
        // Larger VBV headroom & higher quality preset in `Sharp444` mode keeps colored code/UI
        // text crisp while keeping 100% NV12 4:2:0 decoder compatibility (Android MediaCodec & DXVA).
        let (vbv_div, quality_vs_speed_val) = chroma_sharpness_tuning(chroma_mode);
        let vbv_buffer_size = VARIANT::from((bitrate_bps / vbv_div).max(131_072));
        let quality_vs_speed = VARIANT::from(quality_vs_speed_val);

        // SAFETY: Best-effort low-latency CBR tuning via standard `ICodecAPI` GUIDs.
        unsafe {
            let _ = codec_api.SetValue(&CODECAPI_AVLowLatencyMode, &low_latency);
            let _ = codec_api.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &zero_b_frames);
            let _ = codec_api.SetValue(&CODECAPI_AVEncCommonRateControlMode, &rate_control_cbr);
            let _ = codec_api.SetValue(&CODECAPI_AVEncMPVGOPSize, &gop_size);
            let _ = codec_api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &mean_bitrate);
            let _ = codec_api.SetValue(&CODECAPI_AVEncCommonBufferSize, &vbv_buffer_size);
            let _ = codec_api.SetValue(&CODECAPI_AVEncCommonQualityVsSpeed, &quality_vs_speed);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn enumerate_and_activate(
        codec: CodecId,
        flags: MFT_ENUM_FLAG,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        chroma_mode: ChromaMode,
        d3d11_device: Option<&ID3D11Device>,
    ) -> Result<ActivatedMft, EncodeError> {
        let subtype = codec_guid(codec)?;
        let output_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: subtype,
        };

        let mut pp_activate: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count: u32 = 0;

        // SAFETY: `output_info`, `pp_activate`, and `count` are valid pointers.
        unsafe {
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                flags,
                None,
                Some(&output_info),
                &mut pp_activate,
                &mut count,
            )
        }
        .map_err(|e| EncodeError::NoEncoderAvailable(e.to_string()))?;

        let mut candidates = Vec::new();
        if !pp_activate.is_null() {
            // SAFETY: `MFTEnumEx` allocated `count` `IMFActivate` pointers via `CoTaskMemAlloc`.
            // We move every non-null COM smart pointer into `candidates` and free the outer array
            // immediately so no COM pointer or heap block can leak on any path.
            unsafe {
                let slice = std::slice::from_raw_parts_mut(pp_activate, count as usize);
                for slot in slice {
                    if let Some(act) = slot.take() {
                        candidates.push(act);
                    }
                }
                CoTaskMemFree(Some(pp_activate.cast()));
            }
        }

        if candidates.is_empty() {
            return Err(EncodeError::NoEncoderAvailable(format!(
                "MFTEnumEx returned 0 encoders for {codec:?} (flags=0x{:x})",
                flags.0
            )));
        }

        let mut last_err = String::from("no candidate MFT configured cleanly");

        for activate in candidates {
            match try_configure_candidate(
                activate,
                codec,
                width,
                height,
                fps,
                bitrate_kbps,
                chroma_mode,
                d3d11_device,
            ) {
                Ok(mft) => return Ok(mft),
                Err((activate_to_shutdown, err)) => {
                    tracing::debug!(error = %err, "encoder MFT candidate skipped");
                    // SAFETY: Cleanly tears down rejected MFT activation before trying next candidate.
                    let _ = unsafe { activate_to_shutdown.ShutdownObject() };
                    last_err = err;
                }
            }
        }

        Err(EncodeError::NoEncoderAvailable(last_err))
    }

    #[allow(clippy::too_many_arguments)]
    fn try_configure_candidate(
        activate: IMFActivate,
        codec: CodecId,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        chroma_mode: ChromaMode,
        d3d11_device: Option<&ID3D11Device>,
    ) -> Result<ActivatedMft, (IMFActivate, String)> {
        // SAFETY: Activates the candidate video encoder MFT.
        let transform: IMFTransform = match unsafe { activate.ActivateObject() } {
            Ok(t) => t,
            Err(e) => return Err((activate, format!("ActivateObject failed: {e}"))),
        };

        // Hardware MFTs (including NVIDIA NVENC MFT) are typically asynchronous and MUST
        // be unlocked via `MF_TRANSFORM_ASYNC_UNLOCK` before configuring media types.
        let is_async = unsafe {
            transform
                .GetAttributes()
                .ok()
                .and_then(|attrs| {
                    let v = attrs.GetUINT32(&MF_TRANSFORM_ASYNC).ok()?;
                    if v != 0 {
                        let _ = attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1);
                        Some(true)
                    } else {
                        Some(false)
                    }
                })
                .unwrap_or(false)
        };

        // Attach shared D3D11 device manager BEFORE configuring media types or streaming
        // so NVENC/AMF/QSV can accept VRAM `ID3D11Texture2D` surfaces directly (Zero-Copy).
        let (dxgi_manager, zero_copy) = if let Some(dev) = d3d11_device {
            match create_dxgi_device_manager(dev) {
                Ok(manager) => {
                    let unk_res: windows::core::Result<IUnknown> = manager.cast();
                    match unk_res {
                        Ok(manager_unk) => {
                            let manager_ptr = manager_unk.as_raw() as usize;
                            // SAFETY: `manager_unk` stays alive across `ProcessMessage` and
                            // `manager` is retained for the full lifetime of the MFT on success.
                            match unsafe {
                                transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager_ptr)
                            } {
                                Ok(()) => {
                                    tracing::debug!(
                                        codec = ?codec,
                                        "MFT_MESSAGE_SET_D3D_MANAGER accepted (D3D11 Zero-Copy enabled)"
                                    );
                                    (Some(manager), true)
                                }
                                Err(err) => {
                                    tracing::warn!(
                                        codec = ?codec,
                                        error = %err,
                                        "MFT rejected MFT_MESSAGE_SET_D3D_MANAGER; degrading cleanly to CPU NV12 buffer mode"
                                    );
                                    (None, false)
                                }
                            }
                        }
                        Err(err) => {
                            tracing::warn!(
                                error = %err,
                                "IMFDXGIDeviceManager cast to IUnknown failed; disabling zero-copy"
                            );
                            (None, false)
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "IMFDXGIDeviceManager setup failed; disabling zero-copy"
                    );
                    (None, false)
                }
            }
        } else {
            (None, false)
        };

        let mut in_ids = [0u32; 1];
        let mut out_ids = [0u32; 1];
        // SAFETY: Queries stream IDs; `E_NOTIMPL` means default stream IDs `(0, 0)`.
        let (input_stream_id, output_stream_id) =
            match unsafe { transform.GetStreamIDs(&mut in_ids, &mut out_ids) } {
                Ok(()) => (in_ids[0], out_ids[0]),
                Err(e) if e.code() == E_NOTIMPL => (0, 0),
                Err(e) => {
                    tracing::debug!(error = %e, "GetStreamIDs failed; defaulting to stream IDs (0, 0)");
                    (0, 0)
                }
            };

        let codec_api: Option<ICodecAPI> = transform.cast().ok();
        if let Some(ref api) = codec_api {
            configure_low_latency(api, fps, bitrate_kbps, chroma_mode);
        }

        // Configure universally compatible 4:2:0 High (H.264) / Main (HEVC) output type + NV12
        // input type so Android MediaCodec and Windows DXVA NV12 decoders never reject the stream.
        // High-sharpness text tuning for `ChromaMode::Sharp444` is applied via `configure_low_latency`.
        let try_set_types = || -> Result<(), String> {
            let out_with_profile = build_output_media_type(
                codec,
                width,
                height,
                fps,
                bitrate_kbps,
                chroma_mode,
                true,
            )
            .map_err(|e| e.to_string())?;

            // SAFETY: Configures output type first (standard Media Foundation encoder order).
            if let Err(first_err) =
                unsafe { transform.SetOutputType(output_stream_id, &out_with_profile, 0) }
            {
                let out_no_profile = build_output_media_type(
                    codec,
                    width,
                    height,
                    fps,
                    bitrate_kbps,
                    chroma_mode,
                    false,
                )
                .map_err(|e| e.to_string())?;
                unsafe { transform.SetOutputType(output_stream_id, &out_no_profile, 0) }.map_err(
                    |second_err| format!("SetOutputType failed: {first_err} / {second_err}"),
                )?;
            }

            let in_type =
                build_nv12_input_media_type(width, height, fps, true).map_err(|e| e.to_string())?;

            // SAFETY: Configures NV12 input media type after output type (retrying without
            // `MF_MT_YUV_MATRIX` if an encoder MFT rejects optional color-space metadata).
            if let Err(first_err) = unsafe { transform.SetInputType(input_stream_id, &in_type, 0) }
            {
                let in_fallback = build_nv12_input_media_type(width, height, fps, false)
                    .map_err(|e| e.to_string())?;
                unsafe { transform.SetInputType(input_stream_id, &in_fallback, 0) }.map_err(
                    |second_err| format!("SetInputType(NV12) failed: {first_err} / {second_err}"),
                )?;
            }
            Ok(())
        };

        if let Err(err_420) = try_set_types() {
            return Err((activate, err_420));
        }
        let native_444_active = false;

        // Re-apply low-latency & sharpness parameters after media types in case MFT resets defaults.
        if let Some(ref api) = codec_api {
            configure_low_latency(api, fps, bitrate_kbps, chroma_mode);
        }

        // SAFETY: Queries whether MFT provides output samples or requires caller allocation.
        let output_stream_info = match unsafe { transform.GetOutputStreamInfo(output_stream_id) } {
            Ok(info) => info,
            Err(e) => return Err((activate, format!("GetOutputStreamInfo failed: {e}"))),
        };

        let event_gen = if is_async {
            match transform.cast::<IMFMediaEventGenerator>() {
                Ok(eg) => Some(eg),
                Err(e) => {
                    return Err((
                        activate,
                        format!("async MFT missing IMFMediaEventGenerator: {e}"),
                    ));
                }
            }
        } else {
            None
        };

        // SAFETY: Starts streaming on the configured encoder MFT. Sync MFTs may return `E_NOTIMPL`.
        unsafe {
            let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            match transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0) {
                Ok(()) => {}
                Err(e) if !is_async && e.code() == E_NOTIMPL => {}
                Err(e) => {
                    return Err((
                        activate,
                        format!("MFT_MESSAGE_NOTIFY_START_OF_STREAM failed: {e}"),
                    ));
                }
            }
        }

        Ok(ActivatedMft {
            activate,
            transform,
            codec_api,
            event_gen,
            dxgi_manager,
            zero_copy,
            native_444_active,
            input_stream_id,
            output_stream_id,
            output_stream_info,
        })
    }

    /// Windows Media Foundation hardware-accelerated H.264/HEVC/AV1 encoder (NVIDIA NVENC MFT
    /// on RTX GPUs with Zero-Copy D3D11 VRAM input, `AV1 -> HEVC -> H.264` hardware fallback,
    /// `ChromaMode::Sharp444` high-sharpness profile with silent 4:2:0 fallback, and CPU fallback).
    pub struct MfHardwareEncoder {
        // NOTE: Field drop order matters! All COM interfaces drop BEFORE `dxgi_manager`,
        // `_mf_guard` (`MFShutdown`), and `_com_guard` (`CoUninitialize`).
        codec_api: Option<ICodecAPI>,
        event_gen: Option<IMFMediaEventGenerator>,
        transform: Option<IMFTransform>,
        activate: Option<IMFActivate>,
        dxgi_manager: Option<IMFDXGIDeviceManager>,
        _mf_guard: MfGuard,
        _com_guard: ComGuard,

        codec: CodecId,
        requested_chroma: ChromaMode,
        native_444_active: bool,
        width: u32,
        height: u32,
        fps: u32,
        is_hardware: bool,
        zero_copy: bool,
        input_stream_id: u32,
        output_stream_id: u32,
        output_stream_info: MFT_OUTPUT_STREAM_INFO,
        pending_need_input: u32,
        nv12_scratch: Vec<u8>,
    }

    impl MfHardwareEncoder {
        pub fn new(
            codec: CodecId,
            width: u32,
            height: u32,
            fps: u8,
            bitrate_kbps: u32,
        ) -> Result<Self, EncodeError> {
            Self::new_with_options(
                codec,
                width,
                height,
                fps,
                bitrate_kbps,
                ChromaMode::Standard420,
                None,
            )
        }

        pub fn new_with_d3d11(
            codec: CodecId,
            width: u32,
            height: u32,
            fps: u8,
            bitrate_kbps: u32,
            d3d11_device: Option<&ID3D11Device>,
        ) -> Result<Self, EncodeError> {
            Self::new_with_options(
                codec,
                width,
                height,
                fps,
                bitrate_kbps,
                ChromaMode::Standard420,
                d3d11_device,
            )
        }

        /// Creates a Media Foundation video encoder honoring `chroma_mode` and automatic codec
        /// fallback (`AV1 [HW-only] -> HEVC -> H.264`) so GPUs without HW AV1 (e.g. RTX 3090)
        /// transparently fall back to HW HEVC or H.264 without breaking the stream.
        pub fn new_with_options(
            codec: CodecId,
            width: u32,
            height: u32,
            fps: u8,
            bitrate_kbps: u32,
            chroma_mode: ChromaMode,
            d3d11_device: Option<&ID3D11Device>,
        ) -> Result<Self, EncodeError> {
            let chain = codec_fallback_chain(codec);
            if chain.is_empty() {
                return Err(EncodeError::UnsupportedCodec(codec));
            }
            let (even_w, even_h) = align_even_dimensions(width, height)?;
            let y_len = (even_w as usize)
                .checked_mul(even_h as usize)
                .ok_or(EncodeError::InvalidDimensions { width, height })?;
            let _ = y_len
                .checked_add(y_len / 2)
                .ok_or(EncodeError::InvalidDimensions { width, height })?;
            let fps_u32 = u32::from(fps.max(1));

            let com_guard = ComGuard::init_multithreaded()?;
            let mf_guard = MfGuard::startup()?;

            let hw_flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER;
            let sw_flags = MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER;

            let mut selected: Option<(CodecId, ActivatedMft, bool)> = None;
            let mut last_err: Option<EncodeError> = None;

            for &candidate_codec in chain {
                let hw_attempt = match enumerate_and_activate(
                    candidate_codec,
                    hw_flags,
                    even_w,
                    even_h,
                    fps_u32,
                    bitrate_kbps,
                    chroma_mode,
                    d3d11_device,
                ) {
                    Ok(mft) => Ok(mft),
                    Err(zc_err) if d3d11_device.is_some() => {
                        tracing::warn!(
                            codec = ?candidate_codec,
                            error = %zc_err,
                            "hardware MFT init with D3D11 device manager failed; retrying hardware MFT in CPU NV12 mode"
                        );
                        enumerate_and_activate(
                            candidate_codec,
                            hw_flags,
                            even_w,
                            even_h,
                            fps_u32,
                            bitrate_kbps,
                            chroma_mode,
                            None,
                        )
                    }
                    Err(err) => Err(err),
                };

                if let Ok(mft) = hw_attempt {
                    if candidate_codec != codec {
                        tracing::info!(
                            requested = ?codec,
                            selected = ?candidate_codec,
                            "hardware encoder fallback succeeded"
                        );
                    }
                    selected = Some((candidate_codec, mft, true));
                    break;
                }

                let hw_err = hw_attempt.err().unwrap_or_else(|| {
                    EncodeError::NoEncoderAvailable("hardware MFT unavailable".to_owned())
                });
                // Never fall back to software AV1 encoding (too slow for 60/120fps); advance the
                // hardware fallback chain (`AV1 -> HEVC -> H.264`) first.
                if candidate_codec == CodecId::Av1 {
                    tracing::warn!(
                        error = %hw_err,
                        "hardware AV1 Media Foundation encoder unavailable; falling back along AV1 -> HEVC -> H.264"
                    );
                    last_err = Some(hw_err);
                    continue;
                }

                // For HEVC, try HW H.264 before dropping to software encoding.
                if candidate_codec == CodecId::Hevc && chain.contains(&CodecId::H264) {
                    tracing::warn!(
                        error = %hw_err,
                        "hardware HEVC Media Foundation encoder unavailable; trying H.264"
                    );
                    last_err = Some(hw_err);
                    continue;
                }

                tracing::warn!(
                    codec = ?candidate_codec,
                    error = %hw_err,
                    "hardware Media Foundation encoder unavailable; falling back to software MFT"
                );
                match enumerate_and_activate(
                    candidate_codec,
                    sw_flags,
                    even_w,
                    even_h,
                    fps_u32,
                    bitrate_kbps,
                    chroma_mode,
                    None,
                ) {
                    Ok(mft) => {
                        selected = Some((candidate_codec, mft, false));
                        break;
                    }
                    Err(sw_err) => {
                        last_err = Some(sw_err);
                    }
                }
            }

            let (actual_codec, activated, is_hardware) = selected.ok_or_else(|| {
                last_err.unwrap_or_else(|| {
                    EncodeError::NoEncoderAvailable(format!(
                        "no encoder available for {codec:?} or fallbacks"
                    ))
                })
            })?;

            let zero_copy = is_hardware && activated.zero_copy;

            Ok(Self {
                codec_api: activated.codec_api,
                event_gen: activated.event_gen,
                transform: Some(activated.transform),
                activate: Some(activated.activate),
                dxgi_manager: activated.dxgi_manager,
                _mf_guard: mf_guard,
                _com_guard: com_guard,
                codec: actual_codec,
                requested_chroma: chroma_mode,
                native_444_active: activated.native_444_active,
                width: even_w,
                height: even_h,
                fps: fps_u32,
                is_hardware,
                zero_copy,
                input_stream_id: activated.input_stream_id,
                output_stream_id: activated.output_stream_id,
                output_stream_info: activated.output_stream_info,
                pending_need_input: 0,
                nv12_scratch: Vec::new(),
            })
        }

        pub const fn is_hardware(&self) -> bool {
            self.is_hardware
        }

        pub const fn is_zero_copy(&self) -> bool {
            self.zero_copy
        }

        pub const fn codec(&self) -> CodecId {
            self.codec
        }

        pub const fn requested_chroma(&self) -> ChromaMode {
            self.requested_chroma
        }

        pub const fn native_444_active(&self) -> bool {
            self.native_444_active
        }

        pub const fn dimensions(&self) -> (u32, u32) {
            (self.width, self.height)
        }

        pub const fn fps(&self) -> u32 {
            self.fps
        }

        pub fn set_bitrate_kbps(&mut self, kbps: u32) {
            let bps = kbps
                .clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS)
                .saturating_mul(1_000);
            if let Some(ref api) = self.codec_api {
                let val = VARIANT::from(bps);
                let vbv_div = match self.requested_chroma {
                    ChromaMode::Sharp444 => 10,
                    ChromaMode::Standard420 => 16,
                };
                let vbv_bytes = VARIANT::from((bps / vbv_div).max(131_072));
                // SAFETY: Valid `ICodecAPI` interface and `VT_UI4` VARIANTs.
                if let Err(err) = unsafe { api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &val) } {
                    tracing::debug!(kbps, error = %err, "dynamic bitrate update rejected by MFT");
                }
                let _ = unsafe { api.SetValue(&CODECAPI_AVEncCommonBufferSize, &vbv_bytes) };
            }
        }

        /// Zero-Copy VRAM encode: wraps an existing GPU-resident `DXGI_FORMAT_NV12`
        /// `ID3D11Texture2D` directly in an `IMFSample` via `MFCreateDXGISurfaceBuffer` with
        /// zero CPU readback and zero per-frame pixel buffer allocation.
        pub fn encode_d3d11_nv12(
            &mut self,
            texture: &ID3D11Texture2D,
            timestamp_100ns: i64,
            force_keyframe: bool,
        ) -> Result<Vec<EncodedPacket>, EncodeError> {
            if !self.zero_copy {
                return Err(EncodeError::EncodeFailed(
                    "encoder is not configured for D3D11 zero-copy input".to_owned(),
                ));
            }

            let mut desc = D3D11_TEXTURE2D_DESC::default();
            // SAFETY: Valid COM query of the caller's live `ID3D11Texture2D`.
            unsafe { texture.GetDesc(&mut desc) };
            if desc.Format != DXGI_FORMAT_NV12 {
                return Err(EncodeError::EncodeFailed(format!(
                    "expected DXGI_FORMAT_NV12 texture for zero-copy encode, got DXGI_FORMAT({})",
                    desc.Format.0
                )));
            }
            if desc.Width != self.width || desc.Height != self.height {
                return Err(EncodeError::InvalidDimensions {
                    width: desc.Width,
                    height: desc.Height,
                });
            }

            let sample = self.build_input_sample_from_d3d11_texture(texture, timestamp_100ns)?;
            self.submit_sample(&sample, timestamp_100ns, force_keyframe)
        }

        fn build_input_sample_from_d3d11_texture(
            &self,
            texture: &ID3D11Texture2D,
            timestamp_100ns: i64,
        ) -> Result<IMFSample, EncodeError> {
            // SAFETY: Wraps the VRAM `ID3D11Texture2D` without copying pixels; sets the
            // contiguous buffer length via `IMF2DBuffer::GetContiguousLength` per MSDN so all
            // hardware MFTs accept the DXGI surface buffer cleanly.
            unsafe {
                let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, texture, 0, false)
                    .map_err(|e| {
                        EncodeError::EncodeFailed(format!("MFCreateDXGISurfaceBuffer failed: {e}"))
                    })?;

                let contig_len = buffer
                    .cast::<IMF2DBuffer>()
                    .ok()
                    .and_then(|b2d| b2d.GetContiguousLength().ok())
                    .unwrap_or_else(|| {
                        self.width
                            .saturating_mul(self.height)
                            .saturating_mul(3)
                            / 2
                    });
                let _ = buffer.SetCurrentLength(contig_len);

                let sample = MFCreateSample()
                    .map_err(|e| EncodeError::EncodeFailed(e.to_string()))?;
                sample
                    .AddBuffer(&buffer)
                    .map_err(|e| EncodeError::EncodeFailed(e.to_string()))?;
                sample
                    .SetSampleTime(timestamp_100ns)
                    .map_err(|e| EncodeError::EncodeFailed(e.to_string()))?;
                let duration_100ns = 10_000_000i64 / i64::from(self.fps.max(1));
                sample
                    .SetSampleDuration(duration_100ns)
                    .map_err(|e| EncodeError::EncodeFailed(e.to_string()))?;
                Ok(sample)
            }
        }

        /// Encodes a tightly-packed BT.709 NV12 frame (`width * height * 3 / 2` bytes), skipping
        /// CPU BGRA->NV12 conversion completely.
        pub fn encode_nv12(
            &mut self,
            nv12: &[u8],
            width: u32,
            height: u32,
            timestamp_100ns: i64,
            force_keyframe: bool,
        ) -> Result<Vec<EncodedPacket>, EncodeError> {
            let (even_w, even_h) = align_even_dimensions(width, height)?;
            if even_w != self.width || even_h != self.height {
                return Err(EncodeError::InvalidDimensions { width, height });
            }
            let expected_len = (even_w as usize)
                .checked_mul(even_h as usize)
                .and_then(|y| y.checked_add(y / 2))
                .ok_or(EncodeError::InvalidDimensions { width, height })?;
            if nv12.len() < expected_len {
                return Err(EncodeError::InvalidInputBuffer {
                    expected: expected_len,
                    actual: nv12.len(),
                });
            }

            let sample =
                self.build_input_sample_from_nv12(&nv12[..expected_len], timestamp_100ns)?;
            self.submit_sample(&sample, timestamp_100ns, force_keyframe)
        }

        /// Converts BGRA to NV12 and encodes one frame, returning 0 or more Annex-B access units.
        pub fn encode_bgra(
            &mut self,
            bgra: &[u8],
            width: u32,
            height: u32,
            stride: usize,
            timestamp_100ns: i64,
            force_keyframe: bool,
        ) -> Result<Vec<EncodedPacket>, EncodeError> {
            let (even_w, even_h) = align_even_dimensions(width, height)?;
            if even_w != self.width || even_h != self.height {
                return Err(EncodeError::InvalidDimensions { width, height });
            }

            bgra_to_nv12(bgra, even_w, even_h, stride, &mut self.nv12_scratch)?;
            let sample = self.build_input_sample_from_nv12(&self.nv12_scratch, timestamp_100ns)?;
            self.submit_sample(&sample, timestamp_100ns, force_keyframe)
        }

        fn submit_sample(
            &mut self,
            sample: &IMFSample,
            timestamp_100ns: i64,
            force_keyframe: bool,
        ) -> Result<Vec<EncodedPacket>, EncodeError> {
            if let Some(api) = self.codec_api.as_ref().filter(|_| force_keyframe) {
                let kf = VARIANT::from(1u32);
                // SAFETY: Standard `CODECAPI_AVEncVideoForceKeyFrame` property.
                let _ = unsafe { api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &kf) };
            }

            if self.event_gen.is_some() {
                self.encode_sample_async(sample, timestamp_100ns)
            } else {
                self.encode_sample_sync(sample, timestamp_100ns)
            }
        }

        /// Drains any buffered packets from the encoder (useful for short smoke tests).
        pub fn flush(&mut self) -> Result<Vec<EncodedPacket>, EncodeError> {
            let transform = self
                .transform
                .clone()
                .ok_or_else(|| EncodeError::EncodeFailed("encoder already closed".to_owned()))?;

            // SAFETY: Signals MFT to emit all remaining buffered frames.
            unsafe {
                let _ = transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
            }

            let mut packets = Vec::new();
            if let Some(eg) = self.event_gen.clone() {
                for _ in 0..MAX_EVENT_LOOP_STEPS {
                    // SAFETY: Blocking wait for drain output or `METransformDrainComplete`.
                    let event = match unsafe {
                        eg.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0))
                    } {
                        Ok(ev) => ev,
                        Err(_) => break,
                    };
                    let status = unsafe { event.GetStatus() }.unwrap_or(S_OK);
                    if status.is_err() {
                        break;
                    }
                    let ev_type = unsafe { event.GetType() }.unwrap_or(0);
                    if ev_type == METransformHaveOutput.0 as u32 {
                        if let Some(pkt) = self.pull_single_output(&transform, 0)? {
                            packets.push(pkt);
                        }
                    } else if ev_type == METransformDrainComplete.0 as u32
                        || ev_type == MEError.0 as u32
                    {
                        break;
                    }
                }
            } else {
                for _ in 0..MAX_EVENT_LOOP_STEPS {
                    match self.pull_single_output(&transform, 0)? {
                        Some(pkt) => packets.push(pkt),
                        None => break,
                    }
                }
            }
            Ok(packets)
        }

        fn build_input_sample_from_nv12(
            &self,
            nv12: &[u8],
            timestamp_100ns: i64,
        ) -> Result<IMFSample, EncodeError> {
            let len_u32 = u32::try_from(nv12.len()).map_err(|_| EncodeError::InvalidInputBuffer {
                expected: u32::MAX as usize,
                actual: nv12.len(),
            })?;

            // SAFETY: Allocates a fresh MF memory buffer + sample per frame (100% race-free with
            // async NVENC MFTs that retain in-flight input samples) and copies NV12 bytes under
            // `BufferLockGuard`.
            unsafe {
                let buffer = MFCreateMemoryBuffer(len_u32)
                    .map_err(|e| EncodeError::EncodeFailed(e.to_string()))?;

                {
                    let mut ptr: *mut u8 = std::ptr::null_mut();
                    let mut max_len: u32 = 0;
                    buffer
                        .Lock(&mut ptr, Some(&mut max_len), None)
                        .map_err(|e| EncodeError::EncodeFailed(e.to_string()))?;
                    let _lock = BufferLockGuard(&buffer);
                    if ptr.is_null() || (max_len as usize) < nv12.len() {
                        return Err(EncodeError::EncodeFailed(
                            "MF input buffer smaller than NV12 frame".to_owned(),
                        ));
                    }
                    std::ptr::copy_nonoverlapping(nv12.as_ptr(), ptr, nv12.len());
                }

                buffer
                    .SetCurrentLength(len_u32)
                    .map_err(|e| EncodeError::EncodeFailed(e.to_string()))?;

                let sample = MFCreateSample()
                    .map_err(|e| EncodeError::EncodeFailed(e.to_string()))?;
                sample
                    .AddBuffer(&buffer)
                    .map_err(|e| EncodeError::EncodeFailed(e.to_string()))?;
                sample
                    .SetSampleTime(timestamp_100ns)
                    .map_err(|e| EncodeError::EncodeFailed(e.to_string()))?;
                let duration_100ns = 10_000_000i64 / i64::from(self.fps.max(1));
                sample
                    .SetSampleDuration(duration_100ns)
                    .map_err(|e| EncodeError::EncodeFailed(e.to_string()))?;
                Ok(sample)
            }
        }

        fn encode_sample_sync(
            &mut self,
            sample: &IMFSample,
            timestamp_100ns: i64,
        ) -> Result<Vec<EncodedPacket>, EncodeError> {
            let transform = self
                .transform
                .clone()
                .ok_or_else(|| EncodeError::EncodeFailed("encoder closed".to_owned()))?;

            // SAFETY: Feeds NV12 sample into synchronous MFT.
            unsafe { transform.ProcessInput(self.input_stream_id, sample, 0) }
                .map_err(|e| EncodeError::EncodeFailed(format!("ProcessInput failed: {e}")))?;

            let mut packets = Vec::new();
            for _ in 0..MAX_EVENT_LOOP_STEPS {
                match self.pull_single_output(&transform, timestamp_100ns)? {
                    Some(pkt) => packets.push(pkt),
                    None => break,
                }
            }
            Ok(packets)
        }

        fn encode_sample_async(
            &mut self,
            sample: &IMFSample,
            timestamp_100ns: i64,
        ) -> Result<Vec<EncodedPacket>, EncodeError> {
            let transform = self
                .transform
                .clone()
                .ok_or_else(|| EncodeError::EncodeFailed("encoder closed".to_owned()))?;
            let eg = self
                .event_gen
                .clone()
                .ok_or_else(|| EncodeError::EncodeFailed("missing event generator".to_owned()))?;

            let mut packets = Vec::new();

            // 1. Drain any already-queued events without blocking.
            self.drain_nonblocking_events(&eg, &transform, timestamp_100ns, &mut packets)?;

            // 2. Wait until the async MFT has signaled at least one `METransformNeedInput`.
            let mut wait_steps = 0usize;
            while self.pending_need_input == 0 {
                if wait_steps >= MAX_EVENT_LOOP_STEPS {
                    return Err(EncodeError::EncodeFailed(
                        "async MFT did not emit METransformNeedInput".to_owned(),
                    ));
                }
                wait_steps += 1;

                // SAFETY: Waits for the next Media Foundation async MFT event.
                let event = unsafe { eg.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0)) }
                    .map_err(|e| EncodeError::EncodeFailed(format!("GetEvent failed: {e}")))?;
                let status = unsafe { event.GetStatus() }.unwrap_or(S_OK);
                if status.is_err() {
                    return Err(EncodeError::EncodeFailed(format!(
                        "async MFT event error: 0x{:08x}",
                        status.0 as u32
                    )));
                }
                let ev_type = unsafe { event.GetType() }
                    .map_err(|e| EncodeError::EncodeFailed(e.to_string()))?;

                if ev_type == METransformNeedInput.0 as u32 {
                    self.pending_need_input = self.pending_need_input.saturating_add(1);
                } else if ev_type == METransformHaveOutput.0 as u32 {
                    if let Some(pkt) = self.pull_single_output(&transform, timestamp_100ns)? {
                        packets.push(pkt);
                    }
                } else if ev_type == MEError.0 as u32 {
                    return Err(EncodeError::EncodeFailed("async MFT emitted MEError".to_owned()));
                }
            }

            // 3. Submit input frame.
            // SAFETY: Satisfies one `METransformNeedInput` token with a valid NV12 sample.
            unsafe { transform.ProcessInput(self.input_stream_id, sample, 0) }
                .map_err(|e| EncodeError::EncodeFailed(format!("ProcessInput failed: {e}")))?;
            self.pending_need_input = self.pending_need_input.saturating_sub(1);

            // 4. Wait for either output or the next input-request token (priming frame).
            for _ in 0..MAX_EVENT_LOOP_STEPS {
                // SAFETY: Blocks briefly until the hardware encoder finishes or asks for another frame.
                let event = unsafe { eg.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0)) }
                    .map_err(|e| EncodeError::EncodeFailed(format!("GetEvent failed: {e}")))?;
                let status = unsafe { event.GetStatus() }.unwrap_or(S_OK);
                if status.is_err() {
                    return Err(EncodeError::EncodeFailed(format!(
                        "async MFT event error: 0x{:08x}",
                        status.0 as u32
                    )));
                }
                let ev_type = unsafe { event.GetType() }
                    .map_err(|e| EncodeError::EncodeFailed(e.to_string()))?;

                if ev_type == METransformHaveOutput.0 as u32 {
                    if let Some(pkt) = self.pull_single_output(&transform, timestamp_100ns)? {
                        packets.push(pkt);
                    }
                    self.drain_nonblocking_events(&eg, &transform, timestamp_100ns, &mut packets)?;
                    break;
                } else if ev_type == METransformNeedInput.0 as u32 {
                    self.pending_need_input = self.pending_need_input.saturating_add(1);
                    self.drain_nonblocking_events(&eg, &transform, timestamp_100ns, &mut packets)?;
                    break;
                } else if ev_type == MEError.0 as u32 {
                    return Err(EncodeError::EncodeFailed("async MFT emitted MEError".to_owned()));
                }
            }

            Ok(packets)
        }

        fn drain_nonblocking_events(
            &mut self,
            eg: &IMFMediaEventGenerator,
            transform: &IMFTransform,
            fallback_ts: i64,
            packets: &mut Vec<EncodedPacket>,
        ) -> Result<(), EncodeError> {
            for _ in 0..MAX_EVENT_LOOP_STEPS {
                // SAFETY: Non-blocking poll for queued async MFT events.
                match unsafe { eg.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                    Ok(event) => {
                        let status = unsafe { event.GetStatus() }.unwrap_or(S_OK);
                        if status.is_err() {
                            return Err(EncodeError::EncodeFailed(format!(
                                "async MFT event error: 0x{:08x}",
                                status.0 as u32
                            )));
                        }
                        let ev_type = unsafe { event.GetType() }.unwrap_or(0);
                        if ev_type == METransformNeedInput.0 as u32 {
                            self.pending_need_input = self.pending_need_input.saturating_add(1);
                        } else if ev_type == METransformHaveOutput.0 as u32 {
                            if let Some(pkt) = self.pull_single_output(transform, fallback_ts)? {
                                packets.push(pkt);
                            }
                        } else if ev_type == MEError.0 as u32 {
                            return Err(EncodeError::EncodeFailed(
                                "async MFT emitted MEError".to_owned(),
                            ));
                        }
                    }
                    Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => break,
                    Err(e) => return Err(EncodeError::EncodeFailed(e.to_string())),
                }
            }
            Ok(())
        }

        fn pull_single_output(
            &mut self,
            transform: &IMFTransform,
            fallback_ts: i64,
        ) -> Result<Option<EncodedPacket>, EncodeError> {
            for _stream_change_retry in 0..2 {
                let mft_provides = (self.output_stream_info.dwFlags
                    & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32
                        | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32))
                    != 0;

                let prealloc_sample = if mft_provides {
                    None
                } else {
                    let alloc_size = self
                        .output_stream_info
                        .cbSize
                        .max(self.width.saturating_mul(self.height).max(262_144));
                    // SAFETY: Allocates caller-provided output sample + buffer when required by MFT.
                    unsafe {
                        let sample = MFCreateSample()
                            .map_err(|e| EncodeError::EncodeFailed(e.to_string()))?;
                        let buf = MFCreateMemoryBuffer(alloc_size)
                            .map_err(|e| EncodeError::EncodeFailed(e.to_string()))?;
                        sample
                            .AddBuffer(&buf)
                            .map_err(|e| EncodeError::EncodeFailed(e.to_string()))?;
                        Some(sample)
                    }
                };

                let mut out_buffers = [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: self.output_stream_id,
                    pSample: ManuallyDrop::new(prealloc_sample),
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                }];
                let mut status: u32 = 0;

                // SAFETY: `out_buffers` has valid stream ID and initialized `ManuallyDrop` slots.
                let res = unsafe { transform.ProcessOutput(0, &mut out_buffers, &mut status) };

                // Always reclaim COM pointers from `ManuallyDrop` on every branch to prevent leaks.
                let [out_buf] = out_buffers;
                let returned_sample = ManuallyDrop::into_inner(out_buf.pSample);
                let _returned_events = ManuallyDrop::into_inner(out_buf.pEvents);

                match res {
                    Ok(()) => {
                        let Some(sample) = returned_sample else {
                            return Ok(None);
                        };
                        return Ok(Some(self.extract_packet(&sample, fallback_ts)?));
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                        return Ok(None);
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        // SAFETY: Re-negotiates output media type when MFT reports stream change
                        // (common on first frame to publish SPS/PPS/VPS headers).
                        unsafe {
                            let new_type = transform
                                .GetOutputAvailableType(self.output_stream_id, 0)
                                .map_err(|err| EncodeError::ConfigureFailed(err.to_string()))?;
                            transform
                                .SetOutputType(self.output_stream_id, &new_type, 0)
                                .map_err(|err| EncodeError::ConfigureFailed(err.to_string()))?;
                            self.output_stream_info = transform
                                .GetOutputStreamInfo(self.output_stream_id)
                                .map_err(|err| EncodeError::ConfigureFailed(err.to_string()))?;
                        }
                    }
                    Err(e) => {
                        return Err(EncodeError::EncodeFailed(format!(
                            "ProcessOutput failed: {e}"
                        )));
                    }
                }
            }
            Ok(None)
        }

        fn extract_packet(
            &self,
            sample: &IMFSample,
            fallback_ts: i64,
        ) -> Result<EncodedPacket, EncodeError> {
            // SAFETY: Converts sample buffers into one contiguous buffer and locks it under guard.
            let data = unsafe {
                let buf = sample
                    .ConvertToContiguousBuffer()
                    .map_err(|e| EncodeError::EncodeFailed(e.to_string()))?;
                let mut ptr: *mut u8 = std::ptr::null_mut();
                let mut current_len: u32 = 0;
                buf.Lock(&mut ptr, None, Some(&mut current_len))
                    .map_err(|e| EncodeError::EncodeFailed(e.to_string()))?;
                let _lock = BufferLockGuard(&buf);
                if ptr.is_null() || current_len == 0 {
                    Vec::new()
                } else {
                    std::slice::from_raw_parts(ptr, current_len as usize).to_vec()
                }
            };

            // SAFETY: Reads standard clean-point attribute and sample presentation timestamp.
            let clean_point =
                unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) }.unwrap_or(0) != 0;
            let timestamp_100ns = unsafe { sample.GetSampleTime() }.unwrap_or(fallback_ts);
            let is_keyframe = clean_point || detect_annexb_keyframe(self.codec, &data);

            Ok(EncodedPacket {
                data,
                timestamp_100ns,
                is_keyframe,
            })
        }
    }

    impl Drop for MfHardwareEncoder {
        fn drop(&mut self) {
            if let Some(ref transform) = self.transform {
                // SAFETY: Best-effort end-of-stream and D3D manager detach before COM teardown.
                unsafe {
                    let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                    if self.zero_copy {
                        let _ = transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0);
                    }
                }
            }
            self.codec_api = None;
            self.event_gen = None;
            self.transform = None;
            if let Some(act) = self.activate.take() {
                // SAFETY: Releases hardware MFT resources cleanly before releasing `dxgi_manager` and `MFShutdown`.
                let _ = unsafe { act.ShutdownObject() };
            }
            self.dxgi_manager = None;
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use velox_core::protocol::{ChromaMode, CodecId};

    use super::{EncodeError, EncodedPacket};

    pub struct MfHardwareEncoder;

    impl MfHardwareEncoder {
        pub fn new(
            _codec: CodecId,
            _width: u32,
            _height: u32,
            _fps: u8,
            _bitrate_kbps: u32,
        ) -> Result<Self, EncodeError> {
            Err(EncodeError::UnsupportedPlatform)
        }

        pub fn new_with_options(
            _codec: CodecId,
            _width: u32,
            _height: u32,
            _fps: u8,
            _bitrate_kbps: u32,
            _chroma_mode: ChromaMode,
            _d3d11_device: Option<&()>,
        ) -> Result<Self, EncodeError> {
            Err(EncodeError::UnsupportedPlatform)
        }

        pub const fn is_hardware(&self) -> bool {
            false
        }

        pub const fn is_zero_copy(&self) -> bool {
            false
        }

        pub const fn codec(&self) -> CodecId {
            CodecId::H264
        }

        pub const fn requested_chroma(&self) -> ChromaMode {
            ChromaMode::Standard420
        }

        pub const fn native_444_active(&self) -> bool {
            false
        }

        pub const fn dimensions(&self) -> (u32, u32) {
            (0, 0)
        }

        pub const fn fps(&self) -> u32 {
            0
        }

        pub fn set_bitrate_kbps(&mut self, _kbps: u32) {}

        pub fn encode_nv12(
            &mut self,
            _nv12: &[u8],
            _width: u32,
            _height: u32,
            _timestamp_100ns: i64,
            _force_keyframe: bool,
        ) -> Result<Vec<EncodedPacket>, EncodeError> {
            Err(EncodeError::UnsupportedPlatform)
        }

        pub fn encode_bgra(
            &mut self,
            _bgra: &[u8],
            _width: u32,
            _height: u32,
            _stride: usize,
            _timestamp_100ns: i64,
            _force_keyframe: bool,
        ) -> Result<Vec<EncodedPacket>, EncodeError> {
            Err(EncodeError::UnsupportedPlatform)
        }

        pub fn flush(&mut self) -> Result<Vec<EncodedPacket>, EncodeError> {
            Err(EncodeError::UnsupportedPlatform)
        }
    }

    pub fn probe_hw_encoder_support() -> (bool, bool) {
        (false, false)
    }
}

pub use platform::{probe_hw_encoder_support, MfHardwareEncoder};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_to_nv12_converts_solid_colors_and_handles_stride_and_odd_dims() {
        // 5x5 odd dimensions with extra row padding (stride = 32 bytes > 5 * 4).
        let width = 5u32;
        let height = 5u32;
        let stride = 32usize;
        let mut bgra = vec![0u8; stride * height as usize];

        // Fill with pure white (B=255, G=255, R=255, A=255).
        for y in 0..height as usize {
            for x in 0..width as usize {
                let off = y * stride + x * 4;
                bgra[off] = 255;
                bgra[off + 1] = 255;
                bgra[off + 2] = 255;
                bgra[off + 3] = 255;
            }
        }

        let mut nv12 = Vec::new();
        let (out_w, out_h) = bgra_to_nv12(&bgra, width, height, stride, &mut nv12)
            .expect("odd dimensions clamp to 4x4 cleanly");
        assert_eq!((out_w, out_h), (4, 4));
        assert_eq!(nv12.len(), 4 * 4 * 3 / 2);

        // BT.709 studio white: Y = 235, U = 128, V = 128.
        let y_plane = &nv12[..16];
        let uv_plane = &nv12[16..];
        assert!(y_plane.iter().all(|&y| y == 235));
        assert!(uv_plane.iter().all(|&c| c == 128));

        // Pure black (B=0, G=0, R=0) -> BT.709 Y = 16, U = 128, V = 128.
        let black_bgra = vec![0u8; 4 * 4 * 4];
        let (bw, bh) =
            bgra_to_nv12(&black_bgra, 4, 4, 16, &mut nv12).expect("4x4 pure black converts");
        assert_eq!((bw, bh), (4, 4));
        assert!(nv12[..16].iter().all(|&y| y == 16));
        assert!(nv12[16..].iter().all(|&c| c == 128));

        // Pure red (B=0, G=0, R=255) -> BT.709 Y = 63, U = 102, V = 240.
        let mut red_bgra = vec![0u8; 4 * 4 * 4];
        for px in red_bgra.as_chunks_mut::<4>().0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 255;
            px[3] = 255;
        }
        let (rw, rh) =
            bgra_to_nv12(&red_bgra, 4, 4, 16, &mut nv12).expect("4x4 pure red converts");
        assert_eq!((rw, rh), (4, 4));
        assert!(nv12[..16].iter().all(|&y| (62..=64).contains(&y)));
        for uv in nv12[16..].as_chunks::<2>().0 {
            assert!((101..=103).contains(&uv[0]), "unexpected red U={}", uv[0]);
            assert!((239..=241).contains(&uv[1]), "unexpected red V={}", uv[1]);
        }

        // Pure green (B=0, G=255, R=0) -> BT.709 Y = 173, U = 42, V = 26.
        let mut green_bgra = vec![0u8; 4 * 4 * 4];
        for px in green_bgra.as_chunks_mut::<4>().0 {
            px[0] = 0;
            px[1] = 255;
            px[2] = 0;
            px[3] = 255;
        }
        let (gw, gh) =
            bgra_to_nv12(&green_bgra, 4, 4, 16, &mut nv12).expect("4x4 pure green converts");
        assert_eq!((gw, gh), (4, 4));
        assert!(nv12[..16].iter().all(|&y| (172..=174).contains(&y)));
        for uv in nv12[16..].as_chunks::<2>().0 {
            assert!((41..=43).contains(&uv[0]), "unexpected green U={}", uv[0]);
            assert!((25..=27).contains(&uv[1]), "unexpected green V={}", uv[1]);
        }

        // Pure blue (B=255, G=0, R=0) -> BT.709 Y = 32, U = 240, V = 118.
        let mut blue_bgra = vec![0u8; 4 * 4 * 4];
        for px in blue_bgra.as_chunks_mut::<4>().0 {
            px[0] = 255;
            px[1] = 0;
            px[2] = 0;
            px[3] = 255;
        }
        let (blw, blh) =
            bgra_to_nv12(&blue_bgra, 4, 4, 16, &mut nv12).expect("4x4 pure blue converts");
        assert_eq!((blw, blh), (4, 4));
        assert!(nv12[..16].iter().all(|&y| (31..=33).contains(&y)));
        for uv in nv12[16..].as_chunks::<2>().0 {
            assert!((239..=241).contains(&uv[0]), "unexpected blue U={}", uv[0]);
            assert!((117..=119).contains(&uv[1]), "unexpected blue V={}", uv[1]);
        }
    }

    #[test]
    fn bgra_to_nv12_rejects_short_buffer_or_stride() {
        let mut nv12 = Vec::new();
        assert!(bgra_to_nv12(&[0u8; 10], 4, 4, 16, &mut nv12).is_err());
        assert!(bgra_to_nv12(&[0u8; 64], 4, 4, 8, &mut nv12).is_err());
        assert!(align_even_dimensions(15, 16).is_err());
        assert_eq!(align_even_dimensions(1921, 1081).expect("align"), (1920, 1080));
    }

    #[test]
    fn detect_annexb_keyframe_handles_h264_and_hevc_start_codes() {
        // H.264 4-byte SPS (NAL type 7) + 3-byte IDR (NAL type 5)
        let h264_sps = [0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1E];
        let h264_idr = [0x00, 0x00, 0x01, 0x65, 0x88, 0x84];
        let h264_p = [0x00, 0x00, 0x00, 0x01, 0x41, 0x9A, 0x24];

        assert!(detect_annexb_keyframe(CodecId::H264, &h264_sps));
        assert!(detect_annexb_keyframe(CodecId::H264, &h264_idr));
        assert!(!detect_annexb_keyframe(CodecId::H264, &h264_p));

        // HEVC VPS (NAL type 32 -> 32 << 1 = 0x40), IDR_W_RADL (19 -> 0x26), TRAIL_R (1 -> 0x02)
        let hevc_vps = [0x00, 0x00, 0x00, 0x01, 0x40, 0x01, 0x0C];
        let hevc_idr = [0x00, 0x00, 0x01, 0x26, 0x01, 0xAF];
        let hevc_idr_n = [0x00, 0x00, 0x01, 0x28, 0x01, 0xAF]; // NAL 20
        let hevc_trail = [0x00, 0x00, 0x00, 0x01, 0x02, 0x01, 0xD0];

        assert!(detect_annexb_keyframe(CodecId::Hevc, &hevc_vps));
        assert!(detect_annexb_keyframe(CodecId::Hevc, &hevc_idr));
        assert!(detect_annexb_keyframe(CodecId::Hevc, &hevc_idr_n));
        assert!(!detect_annexb_keyframe(CodecId::Hevc, &hevc_trail));
        assert!(!detect_annexb_keyframe(CodecId::Opus, &h264_idr));

        // AV1 OBU_SEQUENCE_HEADER (type=1 -> (1<<3)|2 = 0x0A, size=2)
        let av1_seq_hdr = [0x0A, 0x02, 0x00, 0x00];
        // AV1 OBU_FRAME (type=6 -> (6<<3)|2 = 0x32, size=2, keyframe bits=000xxxxx)
        let av1_kf = [0x32, 0x02, 0x10, 0x00];
        // AV1 OBU_FRAME (type=6 -> 0x32, size=2, inter frame: show_existing=0, frame_type=1 -> 0x20)
        let av1_inter = [0x32, 0x02, 0x20, 0x00];
        assert!(detect_annexb_keyframe(CodecId::Av1, &av1_seq_hdr));
        assert!(detect_annexb_keyframe(CodecId::Av1, &av1_kf));
        assert!(!detect_annexb_keyframe(CodecId::Av1, &av1_inter));

        assert_eq!(
            codec_fallback_chain(CodecId::Av1),
            &[CodecId::Av1, CodecId::Hevc, CodecId::H264]
        );
        assert_eq!(
            codec_fallback_chain(CodecId::Hevc),
            &[CodecId::Hevc, CodecId::H264]
        );
        assert_eq!(codec_fallback_chain(CodecId::H264), &[CodecId::H264]);
    }

    #[cfg(windows)]
    #[test]
    fn sharp444_uses_compatible_420_profiles_and_high_sharpness_tuning() {
        use velox_core::protocol::ChromaMode;

        let h264_std = platform::output_profile_idc_for_codec(CodecId::H264, ChromaMode::Standard420);
        let h264_sharp = platform::output_profile_idc_for_codec(CodecId::H264, ChromaMode::Sharp444);
        assert_eq!(h264_std, h264_sharp);
        assert_ne!(h264_sharp, 244, "must never emit H.264 High 4:4:4 profile 244 on NV12 pipeline");

        let hevc_std = platform::output_profile_idc_for_codec(CodecId::Hevc, ChromaMode::Standard420);
        let hevc_sharp = platform::output_profile_idc_for_codec(CodecId::Hevc, ChromaMode::Sharp444);
        assert_eq!(hevc_std, hevc_sharp);
        assert_ne!(hevc_sharp, 11, "must never emit HEVC Main 4:4:4 profile 11 on NV12 pipeline");

        assert_eq!(platform::chroma_sharpness_tuning(ChromaMode::Sharp444), (10, 80));
        assert_eq!(platform::chroma_sharpness_tuning(ChromaMode::Standard420), (16, 50));

        // Lightweight HW encoder probe must complete cleanly without panicking.
        let _ = probe_hw_encoder_support();
    }
}
