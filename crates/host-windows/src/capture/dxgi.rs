use thiserror::Error;

/// Result of a single DXGI desktop duplication capture attempt.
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
    #[cfg(not(windows))]
    #[error("DXGI desktop duplication is only supported on Windows")]
    UnsupportedPlatform,
}

#[cfg(windows)]
mod platform {
    use windows::core::Interface;
    use windows::Win32::Devices::Display::{
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
        DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_HEADER,
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SDR_WHITE_LEVEL,
        QDC_ONLY_ACTIVE_PATHS,
    };
    use windows::Win32::Foundation::{ERROR_SUCCESS, HMODULE};
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Resource, ID3D11Texture2D,
        D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
        D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
        DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Graphics::Dxgi::{
        IDXGIDevice, IDXGIOutput1, IDXGIOutput5, IDXGIOutputDuplication, IDXGIResource,
        DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_INVALID_CALL, DXGI_ERROR_WAIT_TIMEOUT,
        DXGI_OUTDUPL_FRAME_INFO,
    };

    use super::{CaptureError, CaptureOutcome};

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

    fn create_duplication(
        output1: &IDXGIOutput1,
        device: &ID3D11Device,
    ) -> Result<IDXGIOutputDuplication, CaptureError> {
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
                    return Ok(dup);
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
        unsafe { output1.DuplicateOutput(device) }
            .map_err(|e| CaptureError::DuplicationInit(e.to_string()))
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

    /// Hardware DXGI Desktop Duplication capturer with reusable CPU-readable staging texture.
    pub struct DxgiCapturer {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        output1: IDXGIOutput1,
        duplication: Option<IDXGIOutputDuplication>,
        staging: Option<ID3D11Texture2D>,
        staging_key: (u32, u32, i32),
        has_presented_frame: bool,
        hdr_lut: Box<[u8; 65_536]>,
    }

    impl DxgiCapturer {
        pub fn new() -> Result<Self, CaptureError> {
            let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
            let mut device_opt: Option<ID3D11Device> = None;
            let mut context_opt: Option<ID3D11DeviceContext> = None;

            // SAFETY: Valid pointers and standard D3D11 hardware device creation flags.
            unsafe {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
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

            let device = device_opt.ok_or_else(|| {
                CaptureError::DeviceCreation("D3D11CreateDevice returned null device".to_owned())
            })?;
            let context = context_opt.ok_or_else(|| {
                CaptureError::DeviceCreation("D3D11CreateDevice returned null context".to_owned())
            })?;

            let dxgi_device: IDXGIDevice = device
                .cast()
                .map_err(|e| CaptureError::OutputDiscovery(e.to_string()))?;

            // SAFETY: `dxgi_device` is a live COM interface backed by `device`.
            let adapter = unsafe { dxgi_device.GetAdapter() }
                .map_err(|e| CaptureError::OutputDiscovery(e.to_string()))?;
            // SAFETY: Index 0 selects the primary desktop output on the adapter.
            let output = unsafe { adapter.EnumOutputs(0) }
                .map_err(|e| CaptureError::OutputDiscovery(e.to_string()))?;
            let output1: IDXGIOutput1 = output
                .cast()
                .map_err(|e| CaptureError::OutputDiscovery(e.to_string()))?;

            let duplication = create_duplication(&output1, &device)?;
            let sdr_white = query_primary_sdr_white_scrgb();
            let hdr_lut = super::build_f16_scrgb_to_srgb_lut(sdr_white);

            Ok(Self {
                device,
                context,
                output1,
                duplication: Some(duplication),
                staging: None,
                staging_key: (0, 0, 0),
                has_presented_frame: false,
                hdr_lut,
            })
        }

        fn recreate_duplication(&mut self) -> Result<(), CaptureError> {
            // Release any existing duplication object FIRST; DXGI rejects concurrent
            // DuplicateOutput handles on the same output from the same process.
            self.duplication = None;
            self.staging = None;
            self.staging_key = (0, 0, 0);
            self.has_presented_frame = false;

            let dup = create_duplication(&self.output1, &self.device)?;
            let sdr_white = query_primary_sdr_white_scrgb();
            self.hdr_lut = super::build_f16_scrgb_to_srgb_lut(sdr_white);
            self.duplication = Some(dup);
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

        /// Captures the next desktop frame as tightly-packed BGRA bytes (`stride = width * 4`).
        ///
        /// Returns `CaptureOutcome::Timeout` if the desktop did not update within `timeout_ms`
        /// or while a secure desktop / mode transition temporarily blocks duplication.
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
                            || err.code() == DXGI_ERROR_INVALID_CALL =>
                    {
                        tracing::warn!(
                            code = ?err.code(),
                            attempt,
                            "DXGI duplication lost access; recreating output duplication"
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
    use super::{CaptureError, CaptureOutcome};

    pub struct DxgiCapturer;

    impl DxgiCapturer {
        pub fn new() -> Result<Self, CaptureError> {
            Err(CaptureError::UnsupportedPlatform)
        }

        pub fn capture_frame_bgra(
            &mut self,
            _timeout_ms: u32,
        ) -> Result<CaptureOutcome, CaptureError> {
            Err(CaptureError::UnsupportedPlatform)
        }
    }
}

pub use platform::DxgiCapturer;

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
