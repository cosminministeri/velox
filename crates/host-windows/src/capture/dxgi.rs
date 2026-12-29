use thiserror::Error;
#[cfg(any(windows, test))]
use velox_core::{CursorShapeData, MAX_CURSOR_RGBA_BYTES, MAX_CURSOR_SHAPE_DIM};

/// Result of a single DXGI desktop duplication BGRA capture attempt.
#[allow(dead_code)]
#[derive(Debug)]
pub enum CaptureOutcome {
    Frame {
        width: u32,
        height: u32,
        stride: usize,
        bgra: Vec<u8>,
    },
    Timeout,
}

/// Result of a single DXGI desktop duplication NV12 capture attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nv12CaptureOutcome {
    /// Tightly-packed BT.709 limited-range NV12 frame (`width * height * 3 / 2` bytes) written
    /// into the caller-provided buffer.
    Frame {
        width: u32,
        height: u32,
        used_gpu_vp: bool,
    },
    Timeout,
}

/// Result of a Zero-Copy GPU-only DXGI -> D3D11 VideoProcessor NV12 capture attempt.
#[cfg(windows)]
#[derive(Debug)]
pub enum D3d11Nv12CaptureOutcome {
    /// GPU-resident BT.709 limited-range NV12 texture owned by the capturer's 8-slot ring pool
    /// (zero CPU staging copy, zero `Map`).
    Frame {
        texture: windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
        width: u32,
        height: u32,
    },
    Timeout,
}

/// Computes an aspect-preserving, even-aligned (>= 16) stream resolution that fits within
/// `(max_w, max_h)` without ever upscaling above `(src_w, src_h)`.
///
/// Passing `max_w == 0` or `max_h == 0` disables capping and returns even-aligned source dims.
pub fn compute_target_stream_dims(src_w: u32, src_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    if src_w == 0 || src_h == 0 {
        return (16, 16);
    }
    let src_even_w = (src_w & !1).max(16);
    let src_even_h = (src_h & !1).max(16);

    if max_w == 0 || max_h == 0 {
        return (src_even_w, src_even_h);
    }

    let cap_w = (max_w & !1).max(16);
    let cap_h = (max_h & !1).max(16);

    if src_even_w <= cap_w && src_even_h <= cap_h {
        return (src_even_w, src_even_h);
    }

    let sw = u64::from(src_w);
    let sh = u64::from(src_h);
    let cw = u64::from(cap_w);
    let ch = u64::from(cap_h);
    let max_out_w = cap_w.min(src_even_w);
    let max_out_h = cap_h.min(src_even_h);

    if sw.saturating_mul(ch) >= cw.saturating_mul(sh) {
        let raw_h = ((cw.saturating_mul(sh).saturating_add(sw / 2)) / sw) as u32;
        let dst_h = (raw_h.saturating_add(1) & !1).clamp(16, max_out_h);
        (max_out_w, dst_h)
    } else {
        let raw_w = ((ch.saturating_mul(sw).saturating_add(sh / 2)) / sh) as u32;
        let dst_w = (raw_w.saturating_add(1) & !1).clamp(16, max_out_w);
        (dst_w, max_out_h)
    }
}

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("D3D11 hardware device creation failed: {0}")]
    DeviceCreation(String),
    #[error("DXGI primary output discovery failed: {0}")]
    OutputDiscovery(String),
    #[error("DXGI desktop duplication initialization failed: {0}")]
    DuplicationInit(String),
    #[error("DXGI frame acquisition failed: {0}")]
    AcquireFailed(String),
    #[error("D3D11 staging texture creation failed: {0}")]
    StagingTexture(String),
    #[error("D3D11 staging map failed: {0}")]
    MapFailed(String),
    #[error("D3D11 VideoProcessor zero-copy path unavailable: {0}")]
    VideoProcessorUnavailable(String),
    #[cfg(not(windows))]
    #[error("DXGI desktop duplication is only supported on Windows")]
    UnsupportedPlatform,
}

/// Alias matching callers referring to DXGI capture errors as `DxgiError`.
pub type DxgiError = CaptureError;

#[cfg(windows)]
mod platform {
    use std::mem::ManuallyDrop;

    use windows::core::Interface;
    use windows::Win32::Devices::Display::{
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
        DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_HEADER,
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SDR_WHITE_LEVEL,
        QDC_ONLY_ACTIVE_PATHS,
    };
    use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SUCCESS, HMODULE, RECT};
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_11_1,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Resource,
        ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoContext1, ID3D11VideoDevice,
        ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorEnumerator1,
        ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView, D3D11_BIND_RENDER_TARGET,
        D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
        D3D11_SDK_VERSION, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC,
        D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
        D3D11_VIDEO_PROCESSOR_COLOR_SPACE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
        D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
        D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_0_255, D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_16_235,
        D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0,
        D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        D3D11_VPIV_DIMENSION_TEXTURE2D, D3D11_VPOV_DIMENSION_TEXTURE2D,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
        DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709, DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM,
        DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, DXGI_FORMAT_NV12, DXGI_FORMAT_R10G10B10A2_UNORM,
        DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Graphics::Dxgi::{
        IDXGIAdapter, IDXGIDevice, IDXGIOutput1, IDXGIOutput5, IDXGIOutputDuplication,
        IDXGIResource, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_INVALID_CALL, DXGI_ERROR_MORE_DATA,
        DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTDUPL_POINTER_SHAPE_INFO,
    };

    use velox_core::CursorShapeData;

    use super::{
        compute_target_stream_dims, convert_dxgi_pointer_shape_to_rgba, CaptureError,
        CaptureOutcome, D3d11Nv12CaptureOutcome, DxgiError, Nv12CaptureOutcome,
    };

    /// Defensive upper bound for raw DXGI pointer shape buffers (`2 MiB`).
    const MAX_RAW_POINTER_SHAPE_BYTES: usize = 2 * 1024 * 1024;

    /// 8-slot GPU-only NV12 ring pool so async hardware encoders (NVENC/QSV/AMF) that buffer
    /// 2-3 frames internally never race with `VideoProcessorBlt` overwriting an in-flight surface.
    const ZERO_COPY_POOL_SIZE: usize = 8;

    /// Queries the primary Windows HDR display's SDR white level in scRGB units (`1.0` = 80 nits,
    /// `3.0` = 240 nits). Falls back to `1.0` (standard Windows HDR default) on error.
    fn query_primary_sdr_white_scrgb() -> f32 {
        let mut path_count = 0u32;
        let mut mode_count = 0u32;
        // SAFETY: Queries required buffer counts for active display paths.
        if unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
        } != ERROR_SUCCESS
            || path_count == 0
        {
            return 1.0;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        // SAFETY: Buffers match queried capacities.
        if unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            )
        } != ERROR_SUCCESS
        {
            return 1.0;
        }
        if let Some(first_path) = paths.get(0..path_count as usize).and_then(|s| s.first()) {
            let mut packet = DISPLAYCONFIG_SDR_WHITE_LEVEL {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                    size: std::mem::size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                    adapterId: first_path.targetInfo.adapterId,
                    id: first_path.targetInfo.id,
                },
                SDRWhiteLevel: 1000,
            };
            // SAFETY: Valid `DISPLAYCONFIG_SDR_WHITE_LEVEL` packet with exact header size/type.
            if unsafe { DisplayConfigGetDeviceInfo(&mut packet.header) } == 0
                && packet.SDRWhiteLevel >= 1000
            {
                let scrgb = (packet.SDRWhiteLevel as f32) / 1000.0;
                if scrgb.is_finite() {
                    return scrgb.clamp(1.0, 12.0);
                }
            }
        }
        1.0
    }

    fn sync_capture_desktop_if_system() {
        if !crate::service::is_running_as_system() {
            return;
        }
        match crate::service::sync_thread_to_active_input_desktop() {
            crate::service::DesktopSyncResult::Switched(desktop) => {
                tracing::info!(
                    desktop = %desktop,
                    "DXGI capture thread switched to active input desktop (UAC / Lock Screen)"
                );
            }
            crate::service::DesktopSyncResult::Failed(err) => {
                tracing::debug!(error = %err, "DXGI capture desktop sync failed transiently");
            }
            crate::service::DesktopSyncResult::Unchanged => {}
        }
    }

    fn create_duplication(
        output1: &IDXGIOutput1,
        device: &ID3D11Device,
    ) -> Result<(IDXGIOutputDuplication, bool), CaptureError> {
        // Prefer DXGI 1.5 `DuplicateOutput1` locked to 8-bit SDR `B8G8R8A8_UNORM`: on Windows HDR
        // displays this forces DWM to perform consistent GPU HDR->SDR tone-mapping on every frame
        // (eliminating MPO format/brightness flashes when moving the mouse or clicking) and halves
        // staging bandwidth compared to `R16G16B16A16_FLOAT`.
        if let Ok(output5) = output1.cast::<IDXGIOutput5>() {
            let preferred_formats = [DXGI_FORMAT_B8G8R8A8_UNORM];
            // SAFETY: `device` is a valid D3D11 device on the same adapter as `output5`.
            match unsafe { output5.DuplicateOutput1(device, 0, &preferred_formats) } {
                Ok(dup) => {
                    tracing::debug!("DXGI DuplicateOutput1 initialized (locked B8G8R8A8_UNORM)");
                    return Ok((dup, true));
                }
                Err(err) => {
                    tracing::debug!(
                        error = %err,
                        "DXGI DuplicateOutput1(B8G8R8A8) unavailable; falling back to DuplicateOutput"
                    );
                }
            }
        }
        // SAFETY: `device` is a valid D3D11 device on the same adapter as `output1`.
        let dup = unsafe { output1.DuplicateOutput(device) }
            .map_err(|e| CaptureError::DuplicationInit(e.to_string()))?;
        Ok((dup, false))
    }

    /// RAII guard guaranteeing `IDXGIOutputDuplication::ReleaseFrame` on every exit path.
    struct FrameReleaseGuard<'a>(&'a IDXGIOutputDuplication);

    impl Drop for FrameReleaseGuard<'_> {
        fn drop(&mut self) {
            // SAFETY: Constructed only immediately after `AcquireNextFrame` succeeds.
            let _ = unsafe { self.0.ReleaseFrame() };
        }
    }

    /// RAII guard guaranteeing `ID3D11DeviceContext::Unmap` on every exit path.
    struct MapGuard<'a> {
        context: &'a ID3D11DeviceContext,
        resource: &'a ID3D11Resource,
    }

    impl Drop for MapGuard<'_> {
        fn drop(&mut self) {
            // SAFETY: Constructed only immediately after `Map(subresource = 0)` succeeds.
            unsafe {
                self.context.Unmap(self.resource, 0);
            }
        }
    }

    type GpuVpKey = (u32, u32, i32, u32, u32);

    /// Cached D3D11 VideoProcessor pipeline performing simultaneous GPU downscale +
    /// BT.709 limited-range BGRA/HDR10 -> NV12 conversion into an 8-slot VRAM ring pool
    /// (zero staging readback on the Zero-Copy path, with lazy staging creation for CPU fallback).
    struct GpuNv12Pipeline {
        key: GpuVpKey,
        dst_w: u32,
        dst_h: u32,
        video_context: ID3D11VideoContext,
        _enumerator: ID3D11VideoProcessorEnumerator,
        processor: ID3D11VideoProcessor,
        input_tex: ID3D11Texture2D,
        input_view: ID3D11VideoProcessorInputView,
        nv12_ring_tex: [ID3D11Texture2D; ZERO_COPY_POOL_SIZE],
        nv12_ring_views: [ID3D11VideoProcessorOutputView; ZERO_COPY_POOL_SIZE],
        ring_cursor: usize,
        nv12_staging: Option<ID3D11Texture2D>,
    }

    impl GpuNv12Pipeline {
        fn create_nv12_gpu_texture(
            device: &ID3D11Device,
            dst_w: u32,
            dst_h: u32,
        ) -> Result<ID3D11Texture2D, String> {
            let desc_rt_srv = D3D11_TEXTURE2D_DESC {
                Width: dst_w,
                Height: dst_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut tex_opt: Option<ID3D11Texture2D> = None;
            // SAFETY: Valid GPU-only NV12 texture descriptor (`D3D11_USAGE_DEFAULT`, zero CPU flags).
            if unsafe { device.CreateTexture2D(&desc_rt_srv, None, Some(&mut tex_opt)) }.is_ok() {
                if let Some(tex) = tex_opt {
                    return Ok(tex);
                }
            }

            // Fallback for drivers that only permit RENDER_TARGET bind on NV12 output surfaces.
            let desc_rt = D3D11_TEXTURE2D_DESC {
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                ..desc_rt_srv
            };
            tex_opt = None;
            unsafe { device.CreateTexture2D(&desc_rt, None, Some(&mut tex_opt)) }
                .map_err(|e| format!("CreateTexture2D(NV12 GPU) failed: {e}"))?;
            tex_opt.ok_or_else(|| "CreateTexture2D(NV12 GPU) returned null".to_owned())
        }

        fn new(
            device: &ID3D11Device,
            context: &ID3D11DeviceContext,
            src_w: u32,
            src_h: u32,
            src_fmt: DXGI_FORMAT,
            dst_w: u32,
            dst_h: u32,
        ) -> Result<Self, String> {
            let video_device: ID3D11VideoDevice = device
                .cast()
                .map_err(|e| format!("ID3D11VideoDevice cast failed: {e}"))?;
            let video_context: ID3D11VideoContext = context
                .cast()
                .map_err(|e| format!("ID3D11VideoContext cast failed: {e}"))?;

            if src_fmt == DXGI_FORMAT_R10G10B10A2_UNORM
                && video_context.cast::<ID3D11VideoContext1>().is_err()
            {
                return Err("ID3D11VideoContext1 required for HDR10 R10G10B10A2 GPU VP".to_owned());
            }

            let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL {
                    Numerator: 120,
                    Denominator: 1,
                },
                InputWidth: src_w,
                InputHeight: src_h,
                OutputFrameRate: DXGI_RATIONAL {
                    Numerator: 120,
                    Denominator: 1,
                },
                OutputWidth: dst_w,
                OutputHeight: dst_h,
                Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            };

            // SAFETY: Valid content descriptor for progressive desktop scaling + color conversion.
            let enumerator = unsafe { video_device.CreateVideoProcessorEnumerator(&content_desc) }
                .map_err(|e| format!("CreateVideoProcessorEnumerator failed: {e}"))?;
            let is_hdr10 = src_fmt == DXGI_FORMAT_R10G10B10A2_UNORM;
            let in_cs1 = if is_hdr10 {
                DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
            } else {
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709
            };
            let out_cs1 = DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709;
            if is_hdr10 {
                let enum1: ID3D11VideoProcessorEnumerator1 = enumerator.cast().map_err(|e| {
                    format!("ID3D11VideoProcessorEnumerator1 unavailable for HDR10: {e}")
                })?;
                // SAFETY: Valid DXGI formats and color spaces queried against `enum1`.
                let supported = unsafe {
                    enum1.CheckVideoProcessorFormatConversion(
                        src_fmt,
                        in_cs1,
                        DXGI_FORMAT_NV12,
                        out_cs1,
                    )
                }
                .map_err(|e| format!("CheckVideoProcessorFormatConversion(HDR10) failed: {e}"))?;
                if !supported.as_bool() {
                    return Err(
                        "GPU VideoProcessor does not support HDR10 PQ -> BT.709 NV12 conversion"
                            .to_owned(),
                    );
                }
            }
            let processor = unsafe { video_device.CreateVideoProcessor(&enumerator, 0) }
                .map_err(|e| format!("CreateVideoProcessor failed: {e}"))?;

            // Persistent GPU input texture copied from acquired DXGI frames so the InputView is
            // created once and bind flags are always compatible across drivers.
            let input_desc = D3D11_TEXTURE2D_DESC {
                Width: src_w,
                Height: src_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: src_fmt,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut input_tex_opt: Option<ID3D11Texture2D> = None;
            unsafe { device.CreateTexture2D(&input_desc, None, Some(&mut input_tex_opt)) }
                .map_err(|e| format!("CreateTexture2D(input BGRA) failed: {e}"))?;
            let input_tex = input_tex_opt
                .ok_or_else(|| "CreateTexture2D(input BGRA) returned null".to_owned())?;

            let input_res: ID3D11Resource = input_tex
                .cast()
                .map_err(|e| format!("input_tex cast failed: {e}"))?;
            let iv_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV {
                        MipSlice: 0,
                        ArraySlice: 0,
                    },
                },
            };
            let mut input_view_opt: Option<ID3D11VideoProcessorInputView> = None;
            unsafe {
                video_device.CreateVideoProcessorInputView(
                    &input_res,
                    &enumerator,
                    &iv_desc,
                    Some(&mut input_view_opt),
                )
            }
            .map_err(|e| format!("CreateVideoProcessorInputView failed: {e}"))?;
            let input_view = input_view_opt
                .ok_or_else(|| "CreateVideoProcessorInputView returned null".to_owned())?;

            // Ring pool of `ZERO_COPY_POOL_SIZE` (8) GPU-only NV12 surfaces so async NVENC MFT
            // can read frames N-1..N-3 while VideoProcessorBlt writes frame N without stalls.
            let ov_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
            };
            let mut ring_tex_vec = Vec::with_capacity(ZERO_COPY_POOL_SIZE);
            let mut ring_view_vec = Vec::with_capacity(ZERO_COPY_POOL_SIZE);
            for _ in 0..ZERO_COPY_POOL_SIZE {
                let tex = Self::create_nv12_gpu_texture(device, dst_w, dst_h)?;
                let output_res: ID3D11Resource = tex
                    .cast()
                    .map_err(|e| format!("nv12_ring_tex cast failed: {e}"))?;
                let mut output_view_opt: Option<ID3D11VideoProcessorOutputView> = None;
                unsafe {
                    video_device.CreateVideoProcessorOutputView(
                        &output_res,
                        &enumerator,
                        &ov_desc,
                        Some(&mut output_view_opt),
                    )
                }
                .map_err(|e| format!("CreateVideoProcessorOutputView failed: {e}"))?;
                let output_view = output_view_opt
                    .ok_or_else(|| "CreateVideoProcessorOutputView returned null".to_owned())?;
                ring_tex_vec.push(tex);
                ring_view_vec.push(output_view);
            }
            let nv12_ring_tex: [ID3D11Texture2D; ZERO_COPY_POOL_SIZE] = ring_tex_vec
                .try_into()
                .map_err(|_| "internal ring pool texture size mismatch".to_owned())?;
            let nv12_ring_views: [ID3D11VideoProcessorOutputView; ZERO_COPY_POOL_SIZE] =
                ring_view_vec
                    .try_into()
                    .map_err(|_| "internal ring pool view size mismatch".to_owned())?;

            let src_rect = RECT {
                left: 0,
                top: 0,
                right: src_w as i32,
                bottom: src_h as i32,
            };
            let dst_rect = RECT {
                left: 0,
                top: 0,
                right: dst_w as i32,
                bottom: dst_h as i32,
            };

            // SAFETY: Configures crisp desktop scaling and exact RGB/HDR10 -> BT.709 limited NV12.
            unsafe {
                video_context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
                video_context.VideoProcessorSetStreamFrameFormat(
                    &processor,
                    0,
                    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                );
                video_context.VideoProcessorSetStreamSourceRect(
                    &processor,
                    0,
                    true,
                    Some(std::ptr::from_ref(&src_rect)),
                );
                video_context.VideoProcessorSetStreamDestRect(
                    &processor,
                    0,
                    true,
                    Some(std::ptr::from_ref(&dst_rect)),
                );
                video_context.VideoProcessorSetOutputTargetRect(
                    &processor,
                    true,
                    Some(std::ptr::from_ref(&dst_rect)),
                );

                if let Ok(vc1) = video_context.cast::<ID3D11VideoContext1>() {
                    vc1.VideoProcessorSetStreamColorSpace1(&processor, 0, in_cs1);
                    vc1.VideoProcessorSetOutputColorSpace1(&processor, out_cs1);
                } else {
                    if src_fmt != DXGI_FORMAT_B8G8R8A8_UNORM
                        && src_fmt != DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
                    {
                        return Err(format!(
                            "ID3D11VideoContext1 required for non-BGRA8 format {}",
                            src_fmt.0
                        ));
                    }
                    // D3D11_VIDEO_PROCESSOR_COLOR_SPACE bitfield:
                    // bit 0: Usage (0=playback), bit 1: RGB_Range (0=full 0..255),
                    // bit 2: YCbCr_Matrix (1=BT.709), bit 3: YCbCr_xvYCC (0),
                    // bits 4..5: Nominal_Range (1=16..235, 2=0..255).
                    let in_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                        _bitfield: (1 << 2)
                            | ((D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_0_255.0 as u32) << 4),
                    };
                    let out_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                        _bitfield: (1 << 2)
                            | ((D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_16_235.0 as u32) << 4),
                    };
                    video_context.VideoProcessorSetStreamColorSpace(&processor, 0, &in_cs);
                    video_context.VideoProcessorSetOutputColorSpace(&processor, &out_cs);
                }
            }

            Ok(Self {
                key: (src_w, src_h, src_fmt.0, dst_w, dst_h),
                dst_w,
                dst_h,
                video_context,
                _enumerator: enumerator,
                processor,
                input_tex,
                input_view,
                nv12_ring_tex,
                nv12_ring_views,
                ring_cursor: 0,
                nv12_staging: None,
            })
        }

        fn ensure_staging(&mut self, device: &ID3D11Device) -> Result<ID3D11Texture2D, String> {
            if let Some(ref stg) = self.nv12_staging {
                return Ok(stg.clone());
            }
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Width: self.dst_w,
                Height: self.dst_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut nv12_staging_opt: Option<ID3D11Texture2D> = None;
            unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut nv12_staging_opt)) }
                .map_err(|e| format!("CreateTexture2D(NV12 staging) failed: {e}"))?;
            let staging = nv12_staging_opt
                .ok_or_else(|| "CreateTexture2D(NV12 staging) returned null".to_owned())?;
            self.nv12_staging = Some(staging.clone());
            Ok(staging)
        }

        fn blt_from_desktop_to_gpu_ring(
            &mut self,
            context: &ID3D11DeviceContext,
            src_res: &ID3D11Resource,
        ) -> Result<ID3D11Texture2D, String> {
            let input_res: ID3D11Resource = self
                .input_tex
                .cast()
                .map_err(|e| format!("input_tex cast failed: {e}"))?;

            // SAFETY: GPU->GPU copy into cached input surface matching source format & size.
            unsafe {
                context.CopyResource(&input_res, src_res);
            }

            let slot = self.ring_cursor;
            let streams = [D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                OutputIndex: 0,
                InputFrameOrField: 0,
                PastFrames: 0,
                FutureFrames: 0,
                ppPastSurfaces: std::ptr::null_mut(),
                pInputSurface: ManuallyDrop::new(Some(self.input_view.clone())),
                ppFutureSurfaces: std::ptr::null_mut(),
                ppPastSurfacesRight: std::ptr::null_mut(),
                pInputSurfaceRight: ManuallyDrop::new(None),
                ppFutureSurfacesRight: std::ptr::null_mut(),
            }];

            // SAFETY: Single progressive desktop stream -> BT.709 limited-range NV12 ring surface.
            let blt_res = unsafe {
                self.video_context.VideoProcessorBlt(
                    &self.processor,
                    &self.nv12_ring_views[slot],
                    0,
                    &streams,
                )
            };

            // Always reclaim ManuallyDrop COM interfaces so refcounts never leak on error.
            let [stream] = streams;
            let _ = ManuallyDrop::into_inner(stream.pInputSurface);
            let _ = ManuallyDrop::into_inner(stream.pInputSurfaceRight);

            blt_res.map_err(|e| format!("VideoProcessorBlt failed: {e}"))?;

            // Flush command buffer immediately (non-blocking) so NVENC MFT sees the completed
            // GPU blit with minimum scheduling latency.
            // SAFETY: Standard D3D11 immediate-context command-buffer submission.
            unsafe {
                context.Flush();
            }

            self.ring_cursor = (slot + 1) % ZERO_COPY_POOL_SIZE;
            Ok(self.nv12_ring_tex[slot].clone())
        }

        fn blt_from_desktop_to_staging(
            &mut self,
            device: &ID3D11Device,
            context: &ID3D11DeviceContext,
            src_res: &ID3D11Resource,
        ) -> Result<ID3D11Texture2D, String> {
            let gpu_tex = self.blt_from_desktop_to_gpu_ring(context, src_res)?;
            let staging = self.ensure_staging(device)?;
            let nv12_gpu_res: ID3D11Resource = gpu_tex
                .cast()
                .map_err(|e| format!("nv12_gpu_tex cast failed: {e}"))?;
            let nv12_staging_res: ID3D11Resource = staging
                .cast()
                .map_err(|e| format!("nv12_staging cast failed: {e}"))?;

            // SAFETY: Copy GPU NV12 output surface to CPU-readable NV12 staging texture.
            unsafe {
                context.CopyResource(&nv12_staging_res, &nv12_gpu_res);
            }
            Ok(staging)
        }
    }

    fn create_d3d11_device_on_adapter(
        adapter: Option<&IDXGIAdapter>,
    ) -> Result<(ID3D11Device, ID3D11DeviceContext), CaptureError> {
        let driver_type = if adapter.is_some() {
            D3D_DRIVER_TYPE_UNKNOWN
        } else {
            D3D_DRIVER_TYPE_HARDWARE
        };
        let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        let mut device_opt: Option<ID3D11Device> = None;
        let mut context_opt: Option<ID3D11DeviceContext> = None;

        // Prefer `VIDEO_SUPPORT` so `ID3D11VideoDevice` / `VideoProcessorBlt` is guaranteed
        // available; fall back to plain `BGRA_SUPPORT` on drivers that reject the video flag.
        // SAFETY: Valid pointers and standard D3D11 hardware device creation flags.
        let create_res = unsafe {
            D3D11CreateDevice(
                adapter,
                driver_type,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device_opt),
                None,
                Some(&mut context_opt),
            )
        };
        if let Err(video_err) = create_res {
            tracing::debug!(
                error = %video_err,
                "D3D11CreateDevice with VIDEO_SUPPORT failed; retrying with BGRA_SUPPORT only"
            );
            device_opt = None;
            context_opt = None;
            unsafe {
                D3D11CreateDevice(
                    adapter,
                    driver_type,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&feature_levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device_opt),
                    None,
                    Some(&mut context_opt),
                )
            }
            .map_err(|e| CaptureError::DeviceCreation(e.to_string()))?;
        }

        let device = device_opt.ok_or_else(|| {
            CaptureError::DeviceCreation("D3D11CreateDevice returned null device".to_owned())
        })?;
        let context = context_opt.ok_or_else(|| {
            CaptureError::DeviceCreation("D3D11CreateDevice returned null context".to_owned())
        })?;

        // Enable D3D11 multithread protection so the shared `ID3D11Device` can safely feed
        // Media Foundation's `IMFDXGIDeviceManager` / NVENC MFT concurrently.
        if let Ok(mt) = device.cast::<ID3D11Multithread>() {
            // SAFETY: Valid COM call on newly created `ID3D11Device`.
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }

        Ok((device, context))
    }

    /// Hardware DXGI Desktop Duplication capturer with Zero-Copy 3-slot GPU NV12 ring pool
    /// (`capture_frame_d3d11_nv12`) and CPU-readable staging fallback (`capture_frame_nv12`).
    pub struct DxgiCapturer {
        display_index: u8,
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        output1: IDXGIOutput1,
        duplication: Option<IDXGIOutputDuplication>,
        staging: Option<ID3D11Texture2D>,
        staging_key: (u32, u32, i32),
        gpu_vp: Option<GpuNv12Pipeline>,
        vp_failed_key: Option<GpuVpKey>,
        fallback_bgra: Vec<u8>,
        fallback_scaled_bgra: Vec<u8>,
        has_presented_frame: bool,
        duplicate_output1_active: bool,
        consecutive_unsupported_zc_fmt: u8,
        hdr_lut: Box<[u8; 65_536]>,
        pointer_shape_buf: Vec<u8>,
        last_visible_cursor: Option<CursorShapeData>,
        last_cursor_visible: Option<bool>,
        last_emitted_cursor: Option<(bool, u64)>,
        pending_cursor_shape: Option<CursorShapeData>,
    }

    impl DxgiCapturer {
        pub fn new() -> Result<Self, CaptureError> {
            Self::new_for_display(0)
        }

        pub fn new_for_display(display_index: u8) -> Result<Self, CaptureError> {
            sync_capture_desktop_if_system();

            let (device, context, output1) =
                if let Some((adapter1, output, _rect)) =
                    crate::display_mgr::resolve_dxgi_output(display_index)
                {
                    let adapter: IDXGIAdapter = adapter1
                        .cast()
                        .map_err(|e| CaptureError::OutputDiscovery(e.to_string()))?;
                    let (dev, ctx) = create_d3d11_device_on_adapter(Some(&adapter))?;
                    let out1: IDXGIOutput1 = output
                        .cast()
                        .map_err(|e| CaptureError::OutputDiscovery(e.to_string()))?;
                    (dev, ctx, out1)
                } else if display_index == 0 {
                    let (dev, ctx) = create_d3d11_device_on_adapter(None)?;
                    let dxgi_device: IDXGIDevice = dev
                        .cast()
                        .map_err(|e| CaptureError::OutputDiscovery(e.to_string()))?;
                    // SAFETY: `dxgi_device` is a live COM interface backed by `dev`.
                    let adapter = unsafe { dxgi_device.GetAdapter() }
                        .map_err(|e| CaptureError::OutputDiscovery(e.to_string()))?;
                    // SAFETY: Index 0 selects the primary desktop output on the adapter.
                    let output = unsafe { adapter.EnumOutputs(0) }
                        .map_err(|e| CaptureError::OutputDiscovery(e.to_string()))?;
                    let out1: IDXGIOutput1 = output
                        .cast()
                        .map_err(|e| CaptureError::OutputDiscovery(e.to_string()))?;
                    (dev, ctx, out1)
                } else {
                    return Err(CaptureError::OutputDiscovery(format!(
                        "display index {display_index} not found"
                    )));
                };

            let (duplication, duplicate_output1_active) = create_duplication(&output1, &device)?;
            let sdr_white = query_primary_sdr_white_scrgb();
            let hdr_lut = super::build_f16_scrgb_to_srgb_lut(sdr_white);

            Ok(Self {
                display_index,
                device,
                context,
                output1,
                duplication: Some(duplication),
                staging: None,
                staging_key: (0, 0, 0),
                gpu_vp: None,
                vp_failed_key: None,
                fallback_bgra: Vec::new(),
                fallback_scaled_bgra: Vec::new(),
                has_presented_frame: false,
                duplicate_output1_active,
                consecutive_unsupported_zc_fmt: 0,
                hdr_lut,
                pointer_shape_buf: Vec::new(),
                last_visible_cursor: None,
                last_cursor_visible: None,
                last_emitted_cursor: None,
                pending_cursor_shape: None,
            })
        }

        pub const fn display_index(&self) -> u8 {
            self.display_index
        }

        pub fn d3d11_device(&self) -> Option<&ID3D11Device> {
            Some(&self.device)
        }

        /// Returns the latest changed hardware cursor shape or visibility transition captured by
        /// DXGI Desktop Duplication (deduplicated via FNV-1a hash + visibility).
        pub fn take_cursor_shape(&mut self) -> Option<CursorShapeData> {
            self.pending_cursor_shape.take()
        }

        fn update_pointer_shape(
            &mut self,
            dup: &IDXGIOutputDuplication,
            frame_info: &DXGI_OUTDUPL_FRAME_INFO,
        ) {
            if frame_info.LastMouseUpdateTime == 0 && frame_info.PointerShapeBufferSize == 0 {
                return;
            }
            if frame_info.LastMouseUpdateTime != 0 {
                self.last_cursor_visible = Some(frame_info.PointerPosition.Visible.as_bool());
            }
            let visible = self.last_cursor_visible.unwrap_or(true);

            let mut needed = frame_info.PointerShapeBufferSize as usize;
            if needed > 0 && needed <= MAX_RAW_POINTER_SHAPE_BYTES {
                if self.pointer_shape_buf.len() < needed {
                    self.pointer_shape_buf.resize(needed, 0);
                }
                let mut required = 0u32;
                let mut shape_info = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
                let mut res = unsafe {
                    dup.GetFramePointerShape(
                        self.pointer_shape_buf.len() as u32,
                        self.pointer_shape_buf.as_mut_ptr().cast(),
                        &mut required,
                        &mut shape_info,
                    )
                };
                if res
                    .as_ref()
                    .is_err_and(|err| err.code() == DXGI_ERROR_MORE_DATA)
                    && required > 0
                    && (required as usize) <= MAX_RAW_POINTER_SHAPE_BYTES
                {
                    needed = required as usize;
                    self.pointer_shape_buf.resize(needed, 0);
                    required = 0;
                    shape_info = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
                    res = unsafe {
                        dup.GetFramePointerShape(
                            self.pointer_shape_buf.len() as u32,
                            self.pointer_shape_buf.as_mut_ptr().cast(),
                            &mut required,
                            &mut shape_info,
                        )
                    };
                }
                if res.is_ok() {
                    let valid_len = if required > 0 {
                        (required as usize).min(self.pointer_shape_buf.len())
                    } else {
                        needed.min(self.pointer_shape_buf.len())
                    };
                    if let Some(shape) = convert_dxgi_pointer_shape_to_rgba(
                        shape_info.Type,
                        shape_info.Width,
                        shape_info.Height,
                        shape_info.Pitch,
                        shape_info.HotSpot.x,
                        shape_info.HotSpot.y,
                        &self.pointer_shape_buf[..valid_len],
                        true,
                    ) {
                        self.last_visible_cursor = Some(shape);
                    }
                }
            }

            let candidate = if !visible {
                Some(CursorShapeData {
                    visible: false,
                    width: 0,
                    height: 0,
                    hotspot_x: 0,
                    hotspot_y: 0,
                    shape_hash: 0,
                    rgba: Vec::new(),
                })
            } else {
                self.last_visible_cursor.clone()
            };

            if let Some(shape) = candidate {
                let key = (shape.visible, shape.shape_hash);
                if self.last_emitted_cursor != Some(key) {
                    self.last_emitted_cursor = Some(key);
                    self.pending_cursor_shape = Some(shape);
                }
            }
        }

        fn recreate_duplication(&mut self) -> Result<(), CaptureError> {
            // Release any existing duplication object FIRST; DXGI rejects concurrent
            // DuplicateOutput handles on the same output from the same process.
            self.duplication = None;
            self.staging = None;
            self.staging_key = (0, 0, 0);
            self.gpu_vp = None;
            self.vp_failed_key = None;
            self.has_presented_frame = false;
            self.consecutive_unsupported_zc_fmt = 0;
            self.last_emitted_cursor = None;
            self.pending_cursor_shape = None;

            // Attach capture thread to the currently active Windows input desktop (e.g. Winlogon
            // during UAC / Lock Screen, or back to Default) before recreating OutputDuplication.
            sync_capture_desktop_if_system();

            let (dup, dup1_active) = create_duplication(&self.output1, &self.device)?;
            let sdr_white = query_primary_sdr_white_scrgb();
            self.hdr_lut = super::build_f16_scrgb_to_srgb_lut(sdr_white);
            self.duplicate_output1_active = dup1_active;
            self.duplication = Some(dup);
            Ok(())
        }

        fn ensure_gpu_vp_mut(
            &mut self,
            src_w: u32,
            src_h: u32,
            src_fmt: DXGI_FORMAT,
            dst_w: u32,
            dst_h: u32,
        ) -> Option<&mut GpuNv12Pipeline> {
            let key: GpuVpKey = (src_w, src_h, src_fmt.0, dst_w, dst_h);
            if self.vp_failed_key == Some(key) {
                return None;
            }
            if self.gpu_vp.as_ref().is_some_and(|vp| vp.key == key) {
                return self.gpu_vp.as_mut();
            }

            self.gpu_vp = None;
            match GpuNv12Pipeline::new(
                &self.device,
                &self.context,
                src_w,
                src_h,
                src_fmt,
                dst_w,
                dst_h,
            ) {
                Ok(vp) => {
                    tracing::info!(
                        src = %format!("{src_w}x{src_h}"),
                        dst = %format!("{dst_w}x{dst_h}"),
                        dxgi_fmt = src_fmt.0,
                        pool_size = ZERO_COPY_POOL_SIZE,
                        "D3D11 VideoProcessor GPU NV12+resize pipeline active"
                    );
                    self.gpu_vp = Some(vp);
                    self.gpu_vp.as_mut()
                }
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        src = %format!("{src_w}x{src_h}"),
                        dst = %format!("{dst_w}x{dst_h}"),
                        "D3D11 VideoProcessor unavailable; using CPU resize+NV12 fallback"
                    );
                    self.vp_failed_key = Some(key);
                    None
                }
            }
        }

        fn read_nv12_staging(
            &self,
            staging: &ID3D11Texture2D,
            dst_w: u32,
            dst_h: u32,
            out_nv12: &mut Vec<u8>,
        ) -> Result<(), CaptureError> {
            let staging_res: ID3D11Resource = staging
                .cast()
                .map_err(|e| CaptureError::StagingTexture(e.to_string()))?;

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            // SAFETY: `staging_res` is a CPU-readable NV12 staging texture; `MapGuard` ensures `Unmap`.
            unsafe {
                self.context
                    .Map(&staging_res, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            }
            .map_err(|e| CaptureError::MapFailed(e.to_string()))?;

            let _map_guard = MapGuard {
                context: &self.context,
                resource: &staging_res,
            };

            if mapped.pData.is_null() {
                return Err(CaptureError::MapFailed(
                    "D3D11 NV12 Map returned null pData".to_owned(),
                ));
            }

            let w = dst_w as usize;
            let h = dst_h as usize;
            let uv_h = h / 2;
            let total_rows = h
                .checked_add(uv_h)
                .ok_or_else(|| CaptureError::MapFailed("NV12 row count overflow".to_owned()))?;
            let pitch = mapped.RowPitch as usize;
            if pitch < w {
                return Err(CaptureError::MapFailed(format!(
                    "mapped NV12 RowPitch ({pitch}) smaller than width ({w})"
                )));
            }

            let nv12_len = w
                .checked_mul(total_rows)
                .ok_or_else(|| CaptureError::MapFailed("NV12 byte size overflow".to_owned()))?;
            let src_total = (total_rows - 1)
                .checked_mul(pitch)
                .and_then(|v| v.checked_add(w))
                .ok_or_else(|| CaptureError::MapFailed("mapped NV12 surface overflow".to_owned()))?;

            // SAFETY: For DXGI_FORMAT_NV12, Y occupies rows `0..h` and interleaved UV immediately
            // follows at rows `h..(h + h/2)`, each with stride `RowPitch`.
            let src_slice =
                unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), src_total) };

            out_nv12.resize(nv12_len, 0);
            if pitch == w {
                out_nv12.copy_from_slice(&src_slice[..nv12_len]);
            } else {
                for (row, dst_row) in out_nv12.chunks_exact_mut(w).enumerate() {
                    let src_off = row * pitch;
                    dst_row.copy_from_slice(&src_slice[src_off..src_off + w]);
                }
            }
            Ok(())
        }

        fn ensure_staging_texture(
            &mut self,
            width: u32,
            height: u32,
            format: DXGI_FORMAT,
        ) -> Result<ID3D11Texture2D, CaptureError> {
            let key = (width, height, format.0);
            if let Some(tex) = self.staging.as_ref().filter(|_| self.staging_key == key) {
                return Ok(tex.clone());
            }

            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };

            let mut staging_opt: Option<ID3D11Texture2D> = None;
            // SAFETY: `desc` describes a valid CPU-readable 2D staging texture.
            unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut staging_opt)) }
                .map_err(|e| CaptureError::StagingTexture(e.to_string()))?;

            let staging = staging_opt.ok_or_else(|| {
                CaptureError::StagingTexture("CreateTexture2D returned null texture".to_owned())
            })?;
            self.staging = Some(staging.clone());
            self.staging_key = key;
            Ok(staging)
        }

        /// Reads a GPU-resident `DXGI_FORMAT_NV12` texture back into `out_nv12` via a reusable
        /// staging texture (used only if Zero-Copy NVENC degrades to CPU buffer mode on frame 0
        /// while the desktop is idle, preventing a black screen before the next desktop paint).
        pub fn readback_d3d11_nv12(
            &mut self,
            texture: &ID3D11Texture2D,
            width: u32,
            height: u32,
            out_nv12: &mut Vec<u8>,
        ) -> Result<(), DxgiError> {
            let staging = self.ensure_staging_texture(width, height, DXGI_FORMAT_NV12)?;
            let src_res: ID3D11Resource = texture
                .cast()
                .map_err(|e| CaptureError::StagingTexture(e.to_string()))?;
            let dst_res: ID3D11Resource = staging
                .cast()
                .map_err(|e| CaptureError::StagingTexture(e.to_string()))?;
            // SAFETY: Both textures are `DXGI_FORMAT_NV12` with matching `(width, height)`.
            unsafe {
                self.context.CopyResource(&dst_res, &src_res);
            }
            self.read_nv12_staging(&staging, width, height, out_nv12)
        }

        /// Captures the next desktop frame directly into a GPU-only BT.709 NV12 texture in the
        /// 8-slot VRAM ring pool (ZERO staging copy, ZERO CPU `Map`) for Zero-Copy NVENC input.
        ///
        /// Returns `Err(CaptureError::VideoProcessorUnavailable(_))` when the surface format or
        /// GPU driver cannot run `ID3D11VideoProcessor`, allowing callers to fall back seamlessly
        /// to `capture_frame_nv12`.
        pub fn capture_frame_d3d11_nv12(
            &mut self,
            timeout_ms: u32,
            max_w: u32,
            max_h: u32,
        ) -> Result<D3d11Nv12CaptureOutcome, DxgiError> {
            for attempt in 0..3 {
                let dup = match self.duplication.clone() {
                    Some(d) => d,
                    None => match self.recreate_duplication() {
                        Ok(()) => match self.duplication.clone() {
                            Some(d) => d,
                            None => return Ok(D3d11Nv12CaptureOutcome::Timeout),
                        },
                        Err(err) => {
                            tracing::debug!(
                                error = %err,
                                "DXGI duplication recreation deferred (secure desktop or mode switch)"
                            );
                            std::thread::sleep(std::time::Duration::from_millis(60));
                            return Ok(D3d11Nv12CaptureOutcome::Timeout);
                        }
                    },
                };

                let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut desktop_resource: Option<IDXGIResource> = None;

                // SAFETY: `frame_info` and `desktop_resource` are valid writable out-parameters.
                let acquire_res = unsafe {
                    dup.AcquireNextFrame(timeout_ms, &mut frame_info, &mut desktop_resource)
                };

                match acquire_res {
                    Ok(()) => {
                        let _release_guard = FrameReleaseGuard(&dup);
                        self.update_pointer_shape(&dup, &frame_info);
                        if self.has_presented_frame
                            && frame_info.LastPresentTime == 0
                            && frame_info.AccumulatedFrames == 0
                        {
                            return Ok(D3d11Nv12CaptureOutcome::Timeout);
                        }
                        let resource = desktop_resource.ok_or_else(|| {
                            CaptureError::AcquireFailed(
                                "AcquireNextFrame succeeded with null desktop resource".to_owned(),
                            )
                        })?;

                        let src_tex: ID3D11Texture2D = resource
                            .cast()
                            .map_err(|e| CaptureError::AcquireFailed(e.to_string()))?;

                        let mut desc = D3D11_TEXTURE2D_DESC::default();
                        // SAFETY: `desc` is a valid mutable `D3D11_TEXTURE2D_DESC`.
                        unsafe { src_tex.GetDesc(&mut desc) };

                        if desc.Width == 0 || desc.Height == 0 {
                            return Err(CaptureError::AcquireFailed(
                                "acquired texture reported zero dimensions".to_owned(),
                            ));
                        }

                        if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
                            && desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
                            && desc.Format != DXGI_FORMAT_R10G10B10A2_UNORM
                        {
                            self.consecutive_unsupported_zc_fmt =
                                self.consecutive_unsupported_zc_fmt.saturating_add(1);
                            if self.duplicate_output1_active
                                && self.consecutive_unsupported_zc_fmt <= 2
                            {
                                tracing::debug!(
                                    format = desc.Format.0,
                                    consecutive = self.consecutive_unsupported_zc_fmt,
                                    "skipping transient non-BGRA8 DWM warmup frame on DuplicateOutput1"
                                );
                                drop(src_tex);
                                drop(resource);
                                drop(_release_guard);
                                continue;
                            }
                            return Err(CaptureError::VideoProcessorUnavailable(format!(
                                "DXGI format {} requires SDR-white tone-mapped CPU fallback",
                                desc.Format.0
                            )));
                        }
                        self.consecutive_unsupported_zc_fmt = 0;

                        let src_w = desc.Width;
                        let src_h = desc.Height;
                        let (dst_w, dst_h) = compute_target_stream_dims(src_w, src_h, max_w, max_h);
                        let src_res: ID3D11Resource = src_tex
                            .cast()
                            .map_err(|e| CaptureError::AcquireFailed(e.to_string()))?;

                        let vp_key: GpuVpKey = (src_w, src_h, desc.Format.0, dst_w, dst_h);
                        let d3d_ctx = self.context.clone();
                        let blt_result = {
                            if let Some(vp) =
                                self.ensure_gpu_vp_mut(src_w, src_h, desc.Format, dst_w, dst_h)
                            {
                                vp.blt_from_desktop_to_gpu_ring(&d3d_ctx, &src_res)
                            } else {
                                Err("D3D11 VideoProcessor pipeline unavailable".to_owned())
                            }
                        };

                        // Release DXGI desktop frame immediately before handing NV12 VRAM texture
                        // to the encoder.
                        drop(src_res);
                        drop(src_tex);
                        drop(resource);
                        drop(_release_guard);

                        match blt_result {
                            Ok(texture) => {
                                self.has_presented_frame = true;
                                return Ok(D3d11Nv12CaptureOutcome::Frame {
                                    texture,
                                    width: dst_w,
                                    height: dst_h,
                                });
                            }
                            Err(err) => {
                                self.gpu_vp = None;
                                self.vp_failed_key = Some(vp_key);
                                return Err(CaptureError::VideoProcessorUnavailable(err));
                            }
                        }
                    }
                    Err(err) if err.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                        return Ok(D3d11Nv12CaptureOutcome::Timeout);
                    }
                    Err(err)
                        if err.code() == DXGI_ERROR_ACCESS_LOST
                            || err.code() == DXGI_ERROR_INVALID_CALL
                            || err.code() == ERROR_ACCESS_DENIED.to_hresult() =>
                    {
                        tracing::warn!(
                            code = ?err.code(),
                            attempt,
                            "DXGI duplication lost access (desktop switch / UAC); recreating output duplication"
                        );
                        drop(dup);
                        if let Err(recreate_err) = self.recreate_duplication() {
                            tracing::debug!(
                                error = %recreate_err,
                                "DXGI duplication recreate failed transiently"
                            );
                            return Ok(D3d11Nv12CaptureOutcome::Timeout);
                        }
                    }
                    Err(err) => {
                        return Err(CaptureError::AcquireFailed(err.to_string()));
                    }
                }
            }

            Ok(D3d11Nv12CaptureOutcome::Timeout)
        }

        /// Captures the next desktop frame as tightly-packed BT.709 limited-range NV12 bytes
        /// written into `out_nv12`, scaled on GPU via D3D11 VideoProcessor to fit within
        /// `(max_w, max_h)` while preserving aspect ratio (with automatic CPU fallback for HDR
        /// surfaces or drivers without VideoProcessor support).
        ///
        /// Leaves `out_nv12` untouched when returning `Nv12CaptureOutcome::Timeout`.
        pub fn capture_frame_nv12(
            &mut self,
            timeout_ms: u32,
            max_w: u32,
            max_h: u32,
            out_nv12: &mut Vec<u8>,
        ) -> Result<Nv12CaptureOutcome, CaptureError> {
            for attempt in 0..2 {
                let dup = match self.duplication.clone() {
                    Some(d) => d,
                    None => match self.recreate_duplication() {
                        Ok(()) => match self.duplication.clone() {
                            Some(d) => d,
                            None => return Ok(Nv12CaptureOutcome::Timeout),
                        },
                        Err(err) => {
                            tracing::debug!(
                                error = %err,
                                "DXGI duplication recreation deferred (secure desktop or mode switch)"
                            );
                            std::thread::sleep(std::time::Duration::from_millis(60));
                            return Ok(Nv12CaptureOutcome::Timeout);
                        }
                    },
                };

                let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut desktop_resource: Option<IDXGIResource> = None;

                // SAFETY: `frame_info` and `desktop_resource` are valid writable out-parameters.
                let acquire_res = unsafe {
                    dup.AcquireNextFrame(timeout_ms, &mut frame_info, &mut desktop_resource)
                };

                match acquire_res {
                    Ok(()) => {
                        let _release_guard = FrameReleaseGuard(&dup);
                        self.update_pointer_shape(&dup, &frame_info);
                        if self.has_presented_frame
                            && frame_info.LastPresentTime == 0
                            && frame_info.AccumulatedFrames == 0
                        {
                            return Ok(Nv12CaptureOutcome::Timeout);
                        }
                        let resource = desktop_resource.ok_or_else(|| {
                            CaptureError::AcquireFailed(
                                "AcquireNextFrame succeeded with null desktop resource".to_owned(),
                            )
                        })?;

                        let src_tex: ID3D11Texture2D = resource
                            .cast()
                            .map_err(|e| CaptureError::AcquireFailed(e.to_string()))?;

                        let mut desc = D3D11_TEXTURE2D_DESC::default();
                        // SAFETY: `desc` is a valid mutable `D3D11_TEXTURE2D_DESC`.
                        unsafe { src_tex.GetDesc(&mut desc) };

                        if desc.Width == 0 || desc.Height == 0 {
                            return Err(CaptureError::AcquireFailed(
                                "acquired texture reported zero dimensions".to_owned(),
                            ));
                        }

                        let src_w = desc.Width;
                        let src_h = desc.Height;
                        let (dst_w, dst_h) = compute_target_stream_dims(src_w, src_h, max_w, max_h);
                        let src_res: ID3D11Resource = src_tex
                            .cast()
                            .map_err(|e| CaptureError::AcquireFailed(e.to_string()))?;

                        // Fast path: SDR BGRA8 -> GPU D3D11 VideoProcessor simultaneous resize + BT.709 NV12.
                        if desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM
                            || desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
                        {
                            let vp_key: GpuVpKey = (src_w, src_h, desc.Format.0, dst_w, dst_h);
                            let d3d_dev = self.device.clone();
                            let d3d_ctx = self.context.clone();
                            let blt_staging = {
                                if let Some(vp) =
                                    self.ensure_gpu_vp_mut(src_w, src_h, desc.Format, dst_w, dst_h)
                                {
                                    match vp.blt_from_desktop_to_staging(&d3d_dev, &d3d_ctx, &src_res)
                                    {
                                        Ok(stg) => Some(stg),
                                        Err(err) => {
                                            tracing::warn!(
                                                error = %err,
                                                "D3D11 VideoProcessorBlt failed; falling back to CPU resize+NV12"
                                            );
                                            None
                                        }
                                    }
                                } else {
                                    None
                                }
                            };

                            if let Some(nv12_staging) = blt_staging {
                                // Release DXGI desktop frame BEFORE synchronous CPU staging Map.
                                drop(src_res);
                                drop(src_tex);
                                drop(resource);
                                drop(_release_guard);

                                self.read_nv12_staging(&nv12_staging, dst_w, dst_h, out_nv12)?;
                                self.has_presented_frame = true;
                                return Ok(Nv12CaptureOutcome::Frame {
                                    width: dst_w,
                                    height: dst_h,
                                    used_gpu_vp: true,
                                });
                            } else if self.gpu_vp.is_some() {
                                self.gpu_vp = None;
                                self.vp_failed_key = Some(vp_key);
                            }
                        }

                        // Safe fallback (HDR R16G16B16A16_FLOAT / R10G10B10A2_UNORM or no GPU VP):
                        // copy to staging -> convert BGRA -> bilinear downscale -> BT.709 NV12.
                        let src_bpp: usize = if desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM
                            || desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
                            || desc.Format == DXGI_FORMAT_R10G10B10A2_UNORM
                        {
                            4
                        } else if desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT {
                            8
                        } else {
                            return Err(CaptureError::AcquireFailed(format!(
                                "unsupported DXGI desktop format DXGI_FORMAT({})",
                                desc.Format.0
                            )));
                        };

                        let staging =
                            self.ensure_staging_texture(src_w, src_h, desc.Format)?;
                        let dst_res: ID3D11Resource = staging
                            .cast()
                            .map_err(|e| CaptureError::StagingTexture(e.to_string()))?;

                        // SAFETY: `staging` matches `src_tex` dimensions and format.
                        unsafe {
                            self.context.CopyResource(&dst_res, &src_res);
                        }

                        drop(src_res);
                        drop(src_tex);
                        drop(resource);
                        drop(_release_guard);

                        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                        // SAFETY: `dst_res` is a CPU-readable staging texture; `MapGuard` ensures `Unmap`.
                        unsafe {
                            self.context
                                .Map(&dst_res, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                        }
                        .map_err(|e| CaptureError::MapFailed(e.to_string()))?;

                        let _map_guard = MapGuard {
                            context: &self.context,
                            resource: &dst_res,
                        };

                        if mapped.pData.is_null() {
                            return Err(CaptureError::MapFailed(
                                "D3D11 Map returned null pData".to_owned(),
                            ));
                        }

                        let dst_row_bytes = (src_w as usize).checked_mul(4).ok_or_else(|| {
                            CaptureError::MapFailed("frame row stride overflow".to_owned())
                        })?;
                        let src_row_bytes = (src_w as usize).checked_mul(src_bpp).ok_or_else(|| {
                            CaptureError::MapFailed("source row stride overflow".to_owned())
                        })?;
                        let src_pitch = mapped.RowPitch as usize;
                        if src_pitch < src_row_bytes {
                            return Err(CaptureError::MapFailed(format!(
                                "mapped RowPitch ({src_pitch}) smaller than source row ({src_row_bytes})"
                            )));
                        }

                        let total_bytes =
                            dst_row_bytes.checked_mul(src_h as usize).ok_or_else(|| {
                                CaptureError::MapFailed("frame byte size overflow".to_owned())
                            })?;
                        self.fallback_bgra.resize(total_bytes, 0);

                        let src_total = (src_h as usize - 1)
                            .checked_mul(src_pitch)
                            .and_then(|v| v.checked_add(src_row_bytes))
                            .ok_or_else(|| {
                                CaptureError::MapFailed("mapped surface size overflow".to_owned())
                            })?;

                        // SAFETY: `mapped.pData` is valid while `_map_guard` is live.
                        let src_slice = unsafe {
                            std::slice::from_raw_parts(mapped.pData.cast::<u8>(), src_total)
                        };

                        if desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT {
                            let lut = &self.hdr_lut;
                            for (row_idx, dst_row) in
                                self.fallback_bgra.chunks_exact_mut(dst_row_bytes).enumerate()
                            {
                                let src_off = row_idx * src_pitch;
                                super::convert_f16_rgba_row_to_bgra(
                                    &src_slice[src_off..src_off + src_row_bytes],
                                    dst_row,
                                    lut,
                                );
                            }
                        } else if desc.Format == DXGI_FORMAT_R10G10B10A2_UNORM {
                            for (row_idx, dst_row) in
                                self.fallback_bgra.chunks_exact_mut(dst_row_bytes).enumerate()
                            {
                                let src_off = row_idx * src_pitch;
                                super::convert_r10g10b10a2_row_to_bgra(
                                    &src_slice[src_off..src_off + src_row_bytes],
                                    dst_row,
                                );
                            }
                        } else {
                            for (row_idx, dst_row) in
                                self.fallback_bgra.chunks_exact_mut(dst_row_bytes).enumerate()
                            {
                                let src_off = row_idx * src_pitch;
                                dst_row.copy_from_slice(&src_slice[src_off..src_off + dst_row_bytes]);
                            }
                        }
                        drop(_map_guard);

                        if (dst_w, dst_h) == (src_w, src_h) {
                            crate::encode::mf_hw::bgra_to_nv12(
                                &self.fallback_bgra,
                                dst_w,
                                dst_h,
                                dst_row_bytes,
                                out_nv12,
                            )
                            .map_err(|e| CaptureError::MapFailed(e.to_string()))?;
                        } else {
                            super::downscale_bgra_bilinear(
                                &self.fallback_bgra,
                                src_w,
                                src_h,
                                dst_w,
                                dst_h,
                                &mut self.fallback_scaled_bgra,
                            );
                            crate::encode::mf_hw::bgra_to_nv12(
                                &self.fallback_scaled_bgra,
                                dst_w,
                                dst_h,
                                (dst_w as usize) * 4,
                                out_nv12,
                            )
                            .map_err(|e| CaptureError::MapFailed(e.to_string()))?;
                        }

                        self.has_presented_frame = true;
                        return Ok(Nv12CaptureOutcome::Frame {
                            width: dst_w,
                            height: dst_h,
                            used_gpu_vp: false,
                        });
                    }
                    Err(err) if err.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                        return Ok(Nv12CaptureOutcome::Timeout);
                    }
                    Err(err)
                        if err.code() == DXGI_ERROR_ACCESS_LOST
                            || err.code() == DXGI_ERROR_INVALID_CALL
                            || err.code() == ERROR_ACCESS_DENIED.to_hresult() =>
                    {
                        tracing::warn!(
                            code = ?err.code(),
                            attempt,
                            "DXGI duplication lost access (desktop switch / UAC); recreating output duplication"
                        );
                        drop(dup);
                        if let Err(recreate_err) = self.recreate_duplication() {
                            tracing::debug!(
                                error = %recreate_err,
                                "DXGI duplication recreate failed transiently"
                            );
                            return Ok(Nv12CaptureOutcome::Timeout);
                        }
                    }
                    Err(err) => {
                        return Err(CaptureError::AcquireFailed(err.to_string()));
                    }
                }
            }

            Ok(Nv12CaptureOutcome::Timeout)
        }

        /// Captures the next desktop frame as tightly-packed BGRA bytes (`stride = width * 4`).
        ///
        /// Returns `CaptureOutcome::Timeout` if the desktop did not update within `timeout_ms`
        /// or while a secure desktop / mode transition temporarily blocks duplication.
        #[allow(dead_code)]
        pub fn capture_frame_bgra(&mut self, timeout_ms: u32) -> Result<CaptureOutcome, CaptureError> {
            for attempt in 0..2 {
                let dup = match self.duplication.clone() {
                    Some(d) => d,
                    None => match self.recreate_duplication() {
                        Ok(()) => match self.duplication.clone() {
                            Some(d) => d,
                            None => return Ok(CaptureOutcome::Timeout),
                        },
                        Err(err) => {
                            tracing::debug!(
                                error = %err,
                                "DXGI duplication recreation deferred (secure desktop or mode switch)"
                            );
                            std::thread::sleep(std::time::Duration::from_millis(60));
                            return Ok(CaptureOutcome::Timeout);
                        }
                    },
                };

                let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut desktop_resource: Option<IDXGIResource> = None;

                // SAFETY: `frame_info` and `desktop_resource` are valid writable out-parameters.
                let acquire_res = unsafe {
                    dup.AcquireNextFrame(timeout_ms, &mut frame_info, &mut desktop_resource)
                };

                match acquire_res {
                    Ok(()) => {
                        let _release_guard = FrameReleaseGuard(&dup);
                        self.update_pointer_shape(&dup, &frame_info);
                        // Skip pure hardware-cursor-only updates after the initial frame: the
                        // desktop texture has not changed (`LastPresentTime == 0`), and feeding
                        // duplicate unchanged frames on every mouse poll causes NVENC QP pumping.
                        if self.has_presented_frame
                            && frame_info.LastPresentTime == 0
                            && frame_info.AccumulatedFrames == 0
                        {
                            return Ok(CaptureOutcome::Timeout);
                        }
                        let resource = desktop_resource.ok_or_else(|| {
                            CaptureError::AcquireFailed(
                                "AcquireNextFrame succeeded with null desktop resource".to_owned(),
                            )
                        })?;

                        let src_tex: ID3D11Texture2D = resource
                            .cast()
                            .map_err(|e| CaptureError::AcquireFailed(e.to_string()))?;

                        let mut desc = D3D11_TEXTURE2D_DESC::default();
                        // SAFETY: `desc` is a valid mutable `D3D11_TEXTURE2D_DESC`.
                        unsafe { src_tex.GetDesc(&mut desc) };

                        if desc.Width == 0 || desc.Height == 0 {
                            return Err(CaptureError::AcquireFailed(
                                "acquired texture reported zero dimensions".to_owned(),
                            ));
                        }

                        let src_bpp: usize = if desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM
                            || desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
                            || desc.Format == DXGI_FORMAT_R10G10B10A2_UNORM
                        {
                            4
                        } else if desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT {
                            8
                        } else {
                            return Err(CaptureError::AcquireFailed(format!(
                                "unsupported DXGI desktop format DXGI_FORMAT({})",
                                desc.Format.0
                            )));
                        };

                        let staging =
                            self.ensure_staging_texture(desc.Width, desc.Height, desc.Format)?;
                        let dst_res: ID3D11Resource = staging
                            .cast()
                            .map_err(|e| CaptureError::StagingTexture(e.to_string()))?;
                        let src_res: ID3D11Resource = src_tex
                            .cast()
                            .map_err(|e| CaptureError::AcquireFailed(e.to_string()))?;

                        // SAFETY: `staging` was created with identical dimensions and format to `src_tex`.
                        unsafe {
                            self.context.CopyResource(&dst_res, &src_res);
                        }

                        // Release DXGI frame immediately after GPU copy completes into staging.
                        drop(src_res);
                        drop(src_tex);
                        drop(resource);
                        drop(_release_guard);

                        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                        // SAFETY: `dst_res` is a CPU-readable staging texture; `MapGuard` ensures `Unmap`.
                        unsafe {
                            self.context.Map(
                                &dst_res,
                                0,
                                D3D11_MAP_READ,
                                0,
                                Some(&mut mapped),
                            )
                        }
                        .map_err(|e| CaptureError::MapFailed(e.to_string()))?;

                        let _map_guard = MapGuard {
                            context: &self.context,
                            resource: &dst_res,
                        };

                        if mapped.pData.is_null() {
                            return Err(CaptureError::MapFailed(
                                "D3D11 Map returned null pData".to_owned(),
                            ));
                        }

                        let width = desc.Width;
                        let height = desc.Height;
                        let dst_row_bytes = (width as usize).checked_mul(4).ok_or_else(|| {
                            CaptureError::MapFailed("frame row stride overflow".to_owned())
                        })?;
                        let src_row_bytes =
                            (width as usize).checked_mul(src_bpp).ok_or_else(|| {
                                CaptureError::MapFailed("source row stride overflow".to_owned())
                            })?;
                        let src_pitch = mapped.RowPitch as usize;
                        if src_pitch < src_row_bytes {
                            return Err(CaptureError::MapFailed(format!(
                                "mapped RowPitch ({src_pitch}) smaller than source row ({src_row_bytes})"
                            )));
                        }

                        let total_bytes =
                            dst_row_bytes.checked_mul(height as usize).ok_or_else(|| {
                                CaptureError::MapFailed("frame byte size overflow".to_owned())
                            })?;
                        let mut bgra = vec![0u8; total_bytes];

                        let src_total = (height as usize - 1)
                            .checked_mul(src_pitch)
                            .and_then(|v| v.checked_add(src_row_bytes))
                            .ok_or_else(|| {
                                CaptureError::MapFailed("mapped surface size overflow".to_owned())
                            })?;

                        // SAFETY: `mapped.pData` points to a readable mapped staging resource of at
                        // least `(height - 1) * RowPitch + src_row_bytes` bytes while `_map_guard` is live.
                        let src_slice = unsafe {
                            std::slice::from_raw_parts(mapped.pData.cast::<u8>(), src_total)
                        };

                        if desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT {
                            let lut = &self.hdr_lut;
                            for (row_idx, dst_row) in bgra.chunks_exact_mut(dst_row_bytes).enumerate() {
                                let src_off = row_idx * src_pitch;
                                super::convert_f16_rgba_row_to_bgra(
                                    &src_slice[src_off..src_off + src_row_bytes],
                                    dst_row,
                                    lut,
                                );
                            }
                        } else if desc.Format == DXGI_FORMAT_R10G10B10A2_UNORM {
                            for (row_idx, dst_row) in bgra.chunks_exact_mut(dst_row_bytes).enumerate() {
                                let src_off = row_idx * src_pitch;
                                super::convert_r10g10b10a2_row_to_bgra(
                                    &src_slice[src_off..src_off + src_row_bytes],
                                    dst_row,
                                );
                            }
                        } else {
                            for (row_idx, dst_row) in bgra.chunks_exact_mut(dst_row_bytes).enumerate() {
                                let src_off = row_idx * src_pitch;
                                dst_row.copy_from_slice(&src_slice[src_off..src_off + dst_row_bytes]);
                            }
                        }

                        self.has_presented_frame = true;
                        return Ok(CaptureOutcome::Frame {
                            width,
                            height,
                            stride: dst_row_bytes,
                            bgra,
                        });
                    }
                    Err(err) if err.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                        return Ok(CaptureOutcome::Timeout);
                    }
                    Err(err)
                        if err.code() == DXGI_ERROR_ACCESS_LOST
                            || err.code() == DXGI_ERROR_INVALID_CALL
                            || err.code() == ERROR_ACCESS_DENIED.to_hresult() =>
                    {
                        tracing::warn!(
                            code = ?err.code(),
                            attempt,
                            "DXGI duplication lost access (desktop switch / UAC); recreating output duplication"
                        );
                        drop(dup);
                        if let Err(recreate_err) = self.recreate_duplication() {
                            tracing::debug!(
                                error = %recreate_err,
                                "DXGI duplication recreate failed transiently"
                            );
                            return Ok(CaptureOutcome::Timeout);
                        }
                    }
                    Err(err) => {
                        return Err(CaptureError::AcquireFailed(err.to_string()));
                    }
                }
            }

            Ok(CaptureOutcome::Timeout)
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::{CaptureError, CaptureOutcome, Nv12CaptureOutcome};

    pub struct DxgiCapturer;

    impl DxgiCapturer {
        pub fn new() -> Result<Self, CaptureError> {
            Err(CaptureError::UnsupportedPlatform)
        }

        pub fn new_for_display(_display_index: u8) -> Result<Self, CaptureError> {
            Err(CaptureError::UnsupportedPlatform)
        }

        pub const fn display_index(&self) -> u8 {
            0
        }

        pub fn take_cursor_shape(&mut self) -> Option<velox_core::CursorShapeData> {
            None
        }

        pub fn capture_frame_nv12(
            &mut self,
            _timeout_ms: u32,
            _max_w: u32,
            _max_h: u32,
            _out_nv12: &mut Vec<u8>,
        ) -> Result<Nv12CaptureOutcome, CaptureError> {
            Err(CaptureError::UnsupportedPlatform)
        }

        #[allow(dead_code)]
        pub fn capture_frame_bgra(
            &mut self,
            _timeout_ms: u32,
        ) -> Result<CaptureOutcome, CaptureError> {
            Err(CaptureError::UnsupportedPlatform)
        }
    }
}

pub use platform::DxgiCapturer;

/// DXGI `DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME` (`1`).
#[cfg(any(windows, test))]
const POINTER_SHAPE_MONOCHROME: u32 = 1;
/// DXGI `DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR` (`2`).
#[cfg(any(windows, test))]
const POINTER_SHAPE_COLOR: u32 = 2;
/// DXGI `DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR` (`4`).
#[cfg(any(windows, test))]
const POINTER_SHAPE_MASKED_COLOR: u32 = 4;
/// Defensive upper bound on raw cursor dimensions returned by a GPU driver.
#[cfg(any(windows, test))]
const MAX_RAW_CURSOR_DIM: u32 = 512;

#[cfg(any(windows, test))]
fn fnv1a_64_cursor(
    visible: bool,
    width: u16,
    height: u16,
    hotspot_x: u16,
    hotspot_y: u16,
    rgba: &[u8],
) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    feed(&[u8::from(visible)]);
    feed(&width.to_le_bytes());
    feed(&height.to_le_bytes());
    feed(&hotspot_x.to_le_bytes());
    feed(&hotspot_y.to_le_bytes());
    feed(rgba);
    hash
}

/// Adds a crisp 1px dark outline onto transparent neighbors of XOR/inverted cursor pixels
/// (such as Windows monochrome I-beam text carets) so they remain legible on both white and dark
/// backgrounds without needing screen readback XOR compositing on the client.
#[cfg(any(windows, test))]
fn apply_xor_outline_pass(rgba: &mut [u8], xor_mask: &[bool], w: usize, h: usize) {
    if !xor_mask.iter().any(|&flag| flag) {
        return;
    }
    for y in 0..h {
        for x in 0..w {
            let idx = y * w + x;
            let off = idx * 4;
            if rgba[off + 3] != 0 {
                continue;
            }
            let y0 = y.saturating_sub(1);
            let y1 = (y + 1).min(h - 1);
            let x0 = x.saturating_sub(1);
            let x1 = (x + 1).min(w - 1);
            let mut touches_xor = false;
            'nbr: for ny in y0..=y1 {
                for nx in x0..=x1 {
                    if xor_mask[ny * w + nx] {
                        touches_xor = true;
                        break 'nbr;
                    }
                }
            }
            if touches_xor {
                rgba[off] = 20;
                rgba[off + 1] = 20;
                rgba[off + 2] = 20;
                rgba[off + 3] = 220;
            }
        }
    }
}

/// Converts any DXGI Desktop Duplication pointer shape (`MONOCHROME`, `COLOR`, or `MASKED_COLOR`)
/// into a validated, `<= 64×64` straight `RGBA8` [`CursorShapeData`] with FNV-1a 64-bit hash and
/// clamped hotspot coordinates.
#[cfg(any(windows, test))]
#[allow(clippy::too_many_arguments)]
pub(crate) fn convert_dxgi_pointer_shape_to_rgba(
    shape_type: u32,
    raw_width: u32,
    raw_height: u32,
    pitch: u32,
    hotspot_x: i32,
    hotspot_y: i32,
    raw_buf: &[u8],
    visible: bool,
) -> Option<CursorShapeData> {
    if raw_width == 0 || raw_height == 0 || pitch == 0 {
        return None;
    }

    let (src_w, src_h) = match shape_type {
        POINTER_SHAPE_MONOCHROME => {
            if raw_height < 2 || raw_width > MAX_RAW_CURSOR_DIM || raw_height > MAX_RAW_CURSOR_DIM * 2
            {
                return None;
            }
            (raw_width as usize, (raw_height / 2) as usize)
        }
        POINTER_SHAPE_COLOR | POINTER_SHAPE_MASKED_COLOR => {
            if raw_width > MAX_RAW_CURSOR_DIM || raw_height > MAX_RAW_CURSOR_DIM {
                return None;
            }
            (raw_width as usize, raw_height as usize)
        }
        _ => return None,
    };

    let pitch_us = pitch as usize;
    let pixel_count = src_w.checked_mul(src_h)?;
    let mut full_rgba = vec![0u8; pixel_count.checked_mul(4)?];

    match shape_type {
        POINTER_SHAPE_MONOCHROME => {
            let row_bytes = src_w.div_ceil(8);
            if pitch_us < row_bytes {
                return None;
            }
            let total_rows = src_h.checked_mul(2)?;
            let min_bytes = (total_rows - 1)
                .checked_mul(pitch_us)?
                .checked_add(row_bytes)?;
            if raw_buf.len() < min_bytes {
                return None;
            }
            let mut xor_mask = vec![false; pixel_count];
            for y in 0..src_h {
                let and_row = y * pitch_us;
                let xor_row = (y + src_h) * pitch_us;
                for x in 0..src_w {
                    let byte_idx = x >> 3;
                    let bit_mask = 0x80u8 >> (x & 7);
                    let and_bit = (raw_buf[and_row + byte_idx] & bit_mask) != 0;
                    let xor_bit = (raw_buf[xor_row + byte_idx] & bit_mask) != 0;
                    let idx = y * src_w + x;
                    let off = idx * 4;
                    match (and_bit, xor_bit) {
                        (false, false) => {
                            // Opaque black
                            full_rgba[off..off + 4].copy_from_slice(&[0, 0, 0, 255]);
                        }
                        (false, true) => {
                            // Opaque white
                            full_rgba[off..off + 4].copy_from_slice(&[255, 255, 255, 255]);
                        }
                        (true, false) => {
                            // Transparent
                            full_rgba[off..off + 4].copy_from_slice(&[0, 0, 0, 0]);
                        }
                        (true, true) => {
                            // Inverted / XOR pixel (e.g. I-beam caret) -> crisp white + dark halo
                            full_rgba[off..off + 4].copy_from_slice(&[255, 255, 255, 255]);
                            xor_mask[idx] = true;
                        }
                    }
                }
            }
            apply_xor_outline_pass(&mut full_rgba, &xor_mask, src_w, src_h);
        }
        POINTER_SHAPE_COLOR => {
            let row_bytes = src_w.checked_mul(4)?;
            if pitch_us < row_bytes {
                return None;
            }
            let min_bytes = (src_h - 1).checked_mul(pitch_us)?.checked_add(row_bytes)?;
            if raw_buf.len() < min_bytes {
                return None;
            }
            for y in 0..src_h {
                let src_row = &raw_buf[y * pitch_us..y * pitch_us + row_bytes];
                let dst_row = &mut full_rgba[y * row_bytes..(y + 1) * row_bytes];
                for (s, d) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    // BGRA -> RGBA
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = s[3];
                }
            }
        }
        POINTER_SHAPE_MASKED_COLOR => {
            let row_bytes = src_w.checked_mul(4)?;
            if pitch_us < row_bytes {
                return None;
            }
            let min_bytes = (src_h - 1).checked_mul(pitch_us)?.checked_add(row_bytes)?;
            if raw_buf.len() < min_bytes {
                return None;
            }
            let mut xor_mask = vec![false; pixel_count];
            for y in 0..src_h {
                let src_row = &raw_buf[y * pitch_us..y * pitch_us + row_bytes];
                for x in 0..src_w {
                    let s = &src_row[x * 4..x * 4 + 4];
                    let (b, g, r, mask) = (s[0], s[1], s[2], s[3]);
                    let idx = y * src_w + x;
                    let off = idx * 4;
                    if mask == 0x00 {
                        // Opaque RGB replacement pixel
                        full_rgba[off..off + 4].copy_from_slice(&[r, g, b, 255]);
                    } else if r == 0 && g == 0 && b == 0 {
                        // XOR with 0x000000 -> unchanged screen pixel (transparent)
                        full_rgba[off..off + 4].copy_from_slice(&[0, 0, 0, 0]);
                    } else {
                        // Non-zero XOR color -> visible opaque pixel + subtle dark outline
                        full_rgba[off..off + 4].copy_from_slice(&[r, g, b, 255]);
                        xor_mask[idx] = true;
                    }
                }
            }
            apply_xor_outline_pass(&mut full_rgba, &xor_mask, src_w, src_h);
        }
        _ => return None,
    }

    let max_dim = usize::from(MAX_CURSOR_SHAPE_DIM);
    let (dst_w, dst_h, rgba) = if src_w <= max_dim && src_h <= max_dim {
        (src_w as u16, src_h as u16, full_rgba)
    } else {
        // Aspect-preserving nearest-neighbor downscale into `<= 64×64`.
        let (dw, dh) = if src_w >= src_h {
            let h = ((src_h * max_dim + src_w / 2) / src_w).clamp(1, max_dim);
            (max_dim, h)
        } else {
            let w = ((src_w * max_dim + src_h / 2) / src_h).clamp(1, max_dim);
            (w, max_dim)
        };
        let mut scaled = vec![0u8; dw * dh * 4];
        for dy in 0..dh {
            let sy = ((dy * src_h) / dh).min(src_h - 1);
            for dx in 0..dw {
                let sx = ((dx * src_w) / dw).min(src_w - 1);
                let s_off = (sy * src_w + sx) * 4;
                let d_off = (dy * dw + dx) * 4;
                scaled[d_off..d_off + 4].copy_from_slice(&full_rgba[s_off..s_off + 4]);
            }
        }
        (dw as u16, dh as u16, scaled)
    };

    if rgba.len() > MAX_CURSOR_RGBA_BYTES || rgba.len() != usize::from(dst_w) * usize::from(dst_h) * 4
    {
        return None;
    }

    let hx_scaled = if src_w > usize::from(dst_w) {
        ((hotspot_x.max(0) as u64) * u64::from(dst_w)) / (src_w as u64)
    } else {
        hotspot_x.max(0) as u64
    };
    let hy_scaled = if src_h > usize::from(dst_h) {
        ((hotspot_y.max(0) as u64) * u64::from(dst_h)) / (src_h as u64)
    } else {
        hotspot_y.max(0) as u64
    };
    let hx = hx_scaled.min(u64::from(dst_w.saturating_sub(1))) as u16;
    let hy = hy_scaled.min(u64::from(dst_h.saturating_sub(1))) as u16;
    let shape_hash = fnv1a_64_cursor(visible, dst_w, dst_h, hx, hy, &rgba);

    let shape = CursorShapeData {
        visible,
        width: dst_w,
        height: dst_h,
        hotspot_x: hx,
        hotspot_y: hy,
        shape_hash,
        rgba,
    };
    shape.validate().ok()?;
    Some(shape)
}

#[cfg(any(windows, test))]
fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = u32::from((bits >> 15) & 1);
    let exp = u32::from((bits >> 10) & 0x1F);
    let frac = u32::from(bits & 0x3FF);
    let f32_bits = if exp == 0 {
        if frac == 0 {
            sign << 31
        } else {
            // Subnormal binary16 -> normalized f32.
            let mut m = frac;
            let mut e: i32 = -14;
            while (m & 0x400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x3FF;
            let biased = (e + 127) as u32;
            (sign << 31) | (biased << 23) | (m << 13)
        }
    } else if exp == 31 {
        (sign << 31) | (0xFF << 23) | (frac << 13)
    } else {
        let biased = exp + (127 - 15);
        (sign << 31) | (biased << 23) | (frac << 13)
    };
    f32::from_bits(f32_bits)
}

/// Builds a 64 KiB LUT mapping IEEE-754 f16 scRGB linear HDR values to 8-bit sRGB using the
/// monitor's real Windows `SDRWhiteLevel` (in scRGB units where `1.0` = 80 nits, `3.0` = 240 nits),
/// with soft Reinhard highlight roll-off above SDR white to avoid clipping bright HDR highlights.
#[cfg(any(windows, test))]
pub(crate) fn build_f16_scrgb_to_srgb_lut(sdr_white_scrgb: f32) -> Box<[u8; 65_536]> {
    let white = if sdr_white_scrgb.is_finite() && sdr_white_scrgb >= 0.5 {
        sdr_white_scrgb.clamp(0.5, 12.0)
    } else {
        1.0
    };
    let mut table = vec![0u8; 65_536].into_boxed_slice();
    for (bits, slot) in table.iter_mut().enumerate() {
        let v = f16_bits_to_f32(bits as u16);
        if !v.is_finite() || v <= 0.0 {
            *slot = 0;
            continue;
        }
        let x = v / white;
        let linear = if x <= 0.85 {
            x
        } else {
            let excess = x - 0.85;
            0.85 + 0.15 * (excess / (1.0 + excess))
        }
        .clamp(0.0, 1.0);
        let srgb = if linear <= 0.003_130_8 {
            12.92 * linear
        } else {
            1.055 * linear.powf(1.0 / 2.4) - 0.055
        };
        *slot = (srgb * 255.0).round().clamp(0.0, 255.0) as u8;
    }
    table.try_into().unwrap_or_else(|_| Box::new([0u8; 65_536]))
}

#[cfg(test)]
pub(crate) fn f16_scrgb_to_srgb_lut() -> &'static [u8; 65_536] {
    use std::sync::OnceLock;
    static LUT: OnceLock<Box<[u8; 65_536]>> = OnceLock::new();
    LUT.get_or_init(|| build_f16_scrgb_to_srgb_lut(3.0))
}

#[cfg(any(windows, test))]
pub(crate) fn convert_f16_rgba_row_to_bgra(src_row: &[u8], dst_row: &mut [u8], lut: &[u8; 65_536]) {
    let (src_pixels, _) = src_row.as_chunks::<8>();
    let (dst_pixels, _) = dst_row.as_chunks_mut::<4>();
    for (src, dst) in src_pixels.iter().zip(dst_pixels.iter_mut()) {
        let r = lut[usize::from(u16::from_le_bytes([src[0], src[1]]))];
        let g = lut[usize::from(u16::from_le_bytes([src[2], src[3]]))];
        let b = lut[usize::from(u16::from_le_bytes([src[4], src[5]]))];
        dst[0] = b;
        dst[1] = g;
        dst[2] = r;
        dst[3] = 255;
    }
}

#[cfg(any(windows, test))]
pub(crate) fn convert_r10g10b10a2_row_to_bgra(src_row: &[u8], dst_row: &mut [u8]) {
    let (src_pixels, _) = src_row.as_chunks::<4>();
    let (dst_pixels, _) = dst_row.as_chunks_mut::<4>();
    for (src, dst) in src_pixels.iter().zip(dst_pixels.iter_mut()) {
        let packed = u32::from_le_bytes(*src);
        let r = ((packed & 0x3FF) >> 2) as u8;
        let g = (((packed >> 10) & 0x3FF) >> 2) as u8;
        let b = (((packed >> 20) & 0x3FF) >> 2) as u8;
        dst[0] = b;
        dst[1] = g;
        dst[2] = r;
        dst[3] = 255;
    }
}

/// Fast fixed-point bilinear downscaler for the CPU HDR / fallback BGRA path.
#[cfg(any(windows, test))]
pub(crate) fn downscale_bgra_bilinear(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    dst: &mut Vec<u8>,
) {
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        dst.clear();
        return;
    }
    let src_stride = sw * 4;
    let dst_stride = dw * 4;
    if src.len() < src_stride * sh {
        dst.clear();
        return;
    }

    dst.resize(dst_stride * dh, 0);
    if sw == dw && sh == dh {
        dst.copy_from_slice(&src[..src_stride * sh]);
        return;
    }

    let max_x_fp = (sw - 1) * 256;
    let max_y_fp = (sh - 1) * 256;

    let mut x_lut = Vec::with_capacity(dw);
    for dx in 0..dw {
        let pos_x = (((2 * dx + 1) * sw * 256) / (2 * dw))
            .saturating_sub(128)
            .min(max_x_fp);
        let x0 = pos_x >> 8;
        let x1 = (x0 + 1).min(sw - 1);
        let wx = (pos_x & 0xFF) as u32;
        x_lut.push((x0 * 4, x1 * 4, wx));
    }

    for (dy, dst_row) in dst.chunks_exact_mut(dst_stride).enumerate() {
        let pos_y = (((2 * dy + 1) * sh * 256) / (2 * dh))
            .saturating_sub(128)
            .min(max_y_fp);
        let y0 = pos_y >> 8;
        let y1 = (y0 + 1).min(sh - 1);
        let wy = (pos_y & 0xFF) as u32;
        let inv_wy = 256 - wy;

        let row0 = &src[y0 * src_stride..(y0 + 1) * src_stride];
        let row1 = &src[y1 * src_stride..(y1 + 1) * src_stride];

        for (dst_px, &(o0, o1, wx)) in dst_row.as_chunks_mut::<4>().0.iter_mut().zip(x_lut.iter()) {
            let inv_wx = 256 - wx;

            for (c, out_ch) in dst_px[..3].iter_mut().enumerate() {
                let top = u32::from(row0[o0 + c]) * inv_wx + u32::from(row0[o1 + c]) * wx;
                let bot = u32::from(row1[o0 + c]) * inv_wx + u32::from(row1[o1 + c]) * wx;
                *out_ch = ((top * inv_wy + bot * wy + 32_768) >> 16) as u8;
            }
            dst_px[3] = 255;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_target_stream_dims_preserves_aspect_never_upscales_and_aligns_even() {
        assert_eq!(compute_target_stream_dims(2560, 1440, 1920, 1080), (1920, 1080));
        assert_eq!(compute_target_stream_dims(2560, 1440, 1920, 1200), (1920, 1080));
        assert_eq!(compute_target_stream_dims(2560, 1440, 1280, 720), (1280, 720));
        assert_eq!(compute_target_stream_dims(2560, 1440, 2560, 1440), (2560, 1440));
        assert_eq!(compute_target_stream_dims(2560, 1440, 0, 0), (2560, 1440));
        // Never upscales above source monitor resolution.
        assert_eq!(compute_target_stream_dims(1920, 1080, 2560, 1440), (1920, 1080));
        assert_eq!(compute_target_stream_dims(1280, 720, 1920, 1080), (1280, 720));
        // Ultrawide & portrait monitors preserve aspect ratio and align even.
        assert_eq!(compute_target_stream_dims(3440, 1440, 1920, 1080), (1920, 804));
        assert_eq!(compute_target_stream_dims(1440, 2560, 1920, 1080), (608, 1080));
        assert_eq!(compute_target_stream_dims(2560, 1440, 2560, 1080), (1920, 1080));
        // Odd/zero inputs clamp safely to even >= 16.
        assert_eq!(compute_target_stream_dims(1921, 1081, 0, 0), (1920, 1080));
        assert_eq!(compute_target_stream_dims(0, 0, 1920, 1080), (16, 16));
    }

    #[test]
    fn downscale_bgra_bilinear_preserves_solid_color_and_averages_blocks() {
        // 4x4 solid color -> 2x2 identical color.
        let mut solid = vec![0u8; 4 * 4 * 4];
        for px in solid.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[40, 120, 220, 255]);
        }
        let mut dst = Vec::new();
        downscale_bgra_bilinear(&solid, 4, 4, 2, 2, &mut dst);
        assert_eq!(dst.len(), 2 * 2 * 4);
        for px in dst.as_chunks::<4>().0 {
            assert_eq!(*px, [40, 120, 220, 255]);
        }

        // 4x4 half black (left), half white (right) -> 2x2 black left, white right.
        let mut split = vec![0u8; 4 * 4 * 4];
        for y in 0..4 {
            for x in 0..4 {
                let off = (y * 4 + x) * 4;
                let v = if x < 2 { 0 } else { 255 };
                split[off..off + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        downscale_bgra_bilinear(&split, 4, 4, 2, 2, &mut dst);
        assert_eq!(&dst[0..4], &[0, 0, 0, 255]);
        assert_eq!(&dst[4..8], &[255, 255, 255, 255]);
        assert_eq!(&dst[8..12], &[0, 0, 0, 255]);
        assert_eq!(&dst[12..16], &[255, 255, 255, 255]);
    }

    #[test]
    fn hdr_f16_lut_and_row_conversion_handle_black_sdr_white_hdr_and_nan() {
        let lut = f16_scrgb_to_srgb_lut();
        // 0.0 -> 0, -1.0 (0xBC00) -> 0, NaN (0x7E00) -> 0
        assert_eq!(lut[0x0000], 0);
        assert_eq!(lut[0xBC00], 0);
        assert_eq!(lut[0x7E00], 0);
        // 3.0 in f16 (0x4200) -> bright near-white (> 235), 12.0 HDR highlight (0x4A00) -> <= 255
        assert!(lut[0x4200] >= 235);
        assert!(lut[0x4A00] >= lut[0x4200]);

        // 1 pixel: R=3.0 (0x4200), G=0.0 (0x0000), B=3.0 (0x4200), A=1.0 (0x3C00)
        let mut src = [0u8; 8];
        src[0..2].copy_from_slice(&0x4200u16.to_le_bytes());
        src[2..4].copy_from_slice(&0x0000u16.to_le_bytes());
        src[4..6].copy_from_slice(&0x4200u16.to_le_bytes());
        src[6..8].copy_from_slice(&0x3C00u16.to_le_bytes());
        let mut dst = [0u8; 4];
        convert_f16_rgba_row_to_bgra(&src, &mut dst, lut);
        assert!(dst[0] >= 235); // B
        assert_eq!(dst[1], 0); // G
        assert!(dst[2] >= 235); // R
        assert_eq!(dst[3], 255); // A

        // 10-bit packed pure green: R=0, G=1023, B=0, A=3
        let packed = (1023u32 << 10) | (3u32 << 30);
        let mut dst10 = [0u8; 4];
        convert_r10g10b10a2_row_to_bgra(&packed.to_le_bytes(), &mut dst10);
        assert_eq!(dst10, [0, 255, 0, 255]);
    }

    #[test]
    fn cursor_shape_conversion_supports_color_masked_monochrome_and_downscale() {
        // 1. COLOR (2x2 BGRA -> RGBA) with hotspot clamped strictly inside dims.
        let bgra = [
            10u8, 20, 30, 255, 40, 50, 60, 128, 70, 80, 90, 0, 100, 110, 120, 255,
        ];
        let color = convert_dxgi_pointer_shape_to_rgba(
            POINTER_SHAPE_COLOR,
            2,
            2,
            8,
            99,
            -5,
            &bgra,
            true,
        )
        .expect("color cursor");
        assert_eq!((color.width, color.height), (2, 2));
        assert_eq!((color.hotspot_x, color.hotspot_y), (1, 0));
        assert_eq!(&color.rgba[0..4], &[30, 20, 10, 255]);
        assert_eq!(&color.rgba[4..8], &[60, 50, 40, 128]);
        assert_eq!(&color.rgba[8..12], &[90, 80, 70, 0]);
        assert_eq!(&color.rgba[12..16], &[120, 110, 100, 255]);

        // 2. MASKED_COLOR: alpha 0x00 -> opaque, 0xFF+black -> transparent, 0xFF+white -> visible.
        let masked_raw = [
            10u8, 20, 30, 0x00, // opaque RGB
            0, 0, 0, 0xFF, // transparent
            255, 255, 255, 0xFF, // visible XOR white
            0, 0, 0, 0xFF, // transparent neighbor gets crisp dark outline
        ];
        let masked = convert_dxgi_pointer_shape_to_rgba(
            POINTER_SHAPE_MASKED_COLOR,
            2,
            2,
            8,
            0,
            0,
            &masked_raw,
            true,
        )
        .expect("masked color cursor");
        assert_eq!(&masked.rgba[0..4], &[30, 20, 10, 255]);
        assert_eq!(&masked.rgba[8..12], &[255, 255, 255, 255]);
        assert_eq!(masked.rgba[15], 220); // crisp outline around XOR pixel

        // 3. MONOCHROME (8x2 logical -> raw_height = 4, 1 byte/row):
        //    Row 0: x=0 black (AND=0,XOR=0), x=1 white (AND=0,XOR=1), x=2..7 transparent (AND=1,XOR=0)
        //    Row 1: x=4 inverted/XOR (AND=1,XOR=1), others transparent
        let mono_raw = [
            0b0011_1111u8, // AND row 0
            0b1111_1111u8, // AND row 1
            0b0100_0000u8, // XOR row 0
            0b0000_1000u8, // XOR row 1 (bit x=4)
        ];
        let mono = convert_dxgi_pointer_shape_to_rgba(
            POINTER_SHAPE_MONOCHROME,
            8,
            4,
            1,
            1,
            0,
            &mono_raw,
            true,
        )
        .expect("monochrome cursor");
        assert_eq!((mono.width, mono.height), (8, 2));
        assert_eq!(&mono.rgba[0..4], &[0, 0, 0, 255]); // black
        assert_eq!(&mono.rgba[4..8], &[255, 255, 255, 255]); // white
        let xor_px = (8 + 4) * 4;
        assert_eq!(&mono.rgba[xor_px..xor_px + 4], &[255, 255, 255, 255]);
        let nbr_px = (8 + 3) * 4;
        assert_eq!(mono.rgba[nbr_px + 3], 220); // dark halo around XOR caret

        // 4. Oversized 128x128 COLOR cursor safely downscales to 64x64 with scaled hotspot.
        let big = vec![0xFFu8; 128 * 128 * 4];
        let scaled = convert_dxgi_pointer_shape_to_rgba(
            POINTER_SHAPE_COLOR,
            128,
            128,
            128 * 4,
            32,
            64,
            &big,
            true,
        )
        .expect("downscaled cursor");
        assert_eq!((scaled.width, scaled.height), (64, 64));
        assert_eq!((scaled.hotspot_x, scaled.hotspot_y), (16, 32));
        assert_eq!(scaled.rgba.len(), MAX_CURSOR_RGBA_BYTES);
    }
}
