#[cfg(any(windows, test))]
use crate::input_map::VideoRect;

/// Rounds an NV12 texture dimension up to the nearest even pixel count (minimum `2`),
/// as required by Direct3D 11 for `DXGI_FORMAT_NV12` 4:2:0 planar textures.
#[cfg(any(windows, test))]
pub(crate) fn align_nv12_dim(dim: usize) -> Option<u32> {
    if dim == 0 {
        return None;
    }
    let aligned = dim.max(2).checked_add(1)? & !1;
    u32::try_from(aligned).ok()
}

/// Packs `D3D11_VIDEO_PROCESSOR_COLOR_SPACE` bitfields matching the MSVC layout in `d3d11.h`:
/// - bit 0: `Usage` (`0` = playback, `1` = video processing)
/// - bit 1: `RGB_Range` (`0` = full 0-255, `1` = limited 16-235)
/// - bit 2: `YCbCr_Matrix` (`0` = BT.601, `1` = BT.709)
/// - bit 3: `YCbCr_xvYCC` (`0` = conventional, `1` = xvYCC)
/// - bits 4..5: `Nominal_Range` (`0` = undefined, `1` = 16-235, `2` = 0-255)
#[cfg(any(windows, test))]
pub(crate) const fn pack_vp_color_space(
    usage: u32,
    rgb_range: u32,
    ycbcr_matrix: u32,
    ycbcr_xvycc: u32,
    nominal_range: u32,
) -> u32 {
    (usage & 0x1)
        | ((rgb_range & 0x1) << 1)
        | ((ycbcr_matrix & 0x1) << 2)
        | ((ycbcr_xvycc & 0x1) << 3)
        | ((nominal_range & 0x3) << 4)
}

/// Clamps a `VideoRect` inside `[0..bounds_w, 0..bounds_h]`, returning `(left, top, right, bottom)`
/// or `None` if the clamped rectangle has zero area.
#[cfg(any(windows, test))]
pub(crate) fn clamp_video_rect(
    rect: VideoRect,
    bounds_w: u32,
    bounds_h: u32,
) -> Option<(i32, i32, i32, i32)> {
    if rect.width <= 0 || rect.height <= 0 || bounds_w == 0 || bounds_h == 0 {
        return None;
    }
    let max_w = i32::try_from(bounds_w).unwrap_or(i32::MAX);
    let max_h = i32::try_from(bounds_h).unwrap_or(i32::MAX);
    let left = rect.x.clamp(0, max_w);
    let top = rect.y.clamp(0, max_h);
    let right = rect.x.saturating_add(rect.width).clamp(0, max_w);
    let bottom = rect.y.saturating_add(rect.height).clamp(0, max_h);
    if right <= left || bottom <= top {
        None
    } else {
        Some((left, top, right, bottom))
    }
}

#[cfg(windows)]
mod win_impl {
    use std::mem::ManuallyDrop;

    use windows::core::Interface;
    use windows::Win32::Foundation::{BOOL, HMODULE, HWND, RECT};
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11RenderTargetView,
        ID3D11Resource, ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoDevice,
        ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView,
        ID3D11VideoProcessorOutputView, D3D11_BIND_DECODER, D3D11_BIND_SHADER_RESOURCE,
        D3D11_CPU_ACCESS_WRITE, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_WRITE,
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
        DXGI_ALPHA_MODE_UNSPECIFIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12,
        DXGI_FORMAT_UNKNOWN, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Graphics::Dxgi::{
        IDXGIAdapter, IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, DXGI_ERROR_DEVICE_REMOVED,
        DXGI_ERROR_DEVICE_RESET, DXGI_MWA_NO_ALT_ENTER, DXGI_PRESENT, DXGI_SCALING_STRETCH,
        DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_DISCARD,
        DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
    };

    use super::{align_nv12_dim, clamp_video_rect, pack_vp_color_space};
    use crate::decode::mf_hw::DecodedFrame;
    use crate::input_map::VideoRect;

    /// Velox Obsidian `#0B111E` letterbox clear color (linearized sRGB 8-bit normalized).
    const VELOX_BG_RGBA: [f32; 4] = [11.0 / 255.0, 17.0 / 255.0, 30.0 / 255.0, 1.0];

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

    /// RAII wrapper ensuring the `ManuallyDrop` COM pointers inside
    /// `D3D11_VIDEO_PROCESSOR_STREAM` are always released after `VideoProcessorBlt`.
    struct OwnedVideoProcessorStream {
        streams: [D3D11_VIDEO_PROCESSOR_STREAM; 1],
    }

    impl OwnedVideoProcessorStream {
        fn new(input_view: ID3D11VideoProcessorInputView) -> Self {
            Self {
                streams: [D3D11_VIDEO_PROCESSOR_STREAM {
                    Enable: BOOL(1),
                    OutputIndex: 0,
                    InputFrameOrField: 0,
                    PastFrames: 0,
                    FutureFrames: 0,
                    ppPastSurfaces: std::ptr::null_mut(),
                    pInputSurface: ManuallyDrop::new(Some(input_view)),
                    ppFutureSurfaces: std::ptr::null_mut(),
                    ppPastSurfacesRight: std::ptr::null_mut(),
                    pInputSurfaceRight: ManuallyDrop::new(None),
                    ppFutureSurfacesRight: std::ptr::null_mut(),
                }],
            }
        }
    }

    impl Drop for OwnedVideoProcessorStream {
        fn drop(&mut self) {
            // SAFETY: Releases the owned COM references stored in `ManuallyDrop` fields.
            unsafe {
                ManuallyDrop::drop(&mut self.streams[0].pInputSurface);
                ManuallyDrop::drop(&mut self.streams[0].pInputSurfaceRight);
            }
        }
    }

    /// Hardware Direct3D 11 SwapChain + `ID3D11VideoProcessor` NV12 -> BGRA renderer.
    ///
    /// Uploads raw NV12 frames via a `D3D11_USAGE_STAGING` texture -> `CopyResource` ->
    /// `D3D11_USAGE_DEFAULT` NV12 texture, then performs hardware BT.709 limited-range ->
    /// sRGB full-range color conversion, aperture cropping, and aspect-preserving scaling
    /// directly onto the DXGI flip-model backbuffer in < 1 ms.
    pub struct D3d11VideoRenderer {
        // Child views & processor drop FIRST before textures, swapchain, and device.
        input_view: Option<ID3D11VideoProcessorInputView>,
        output_view: Option<ID3D11VideoProcessorOutputView>,
        processor: Option<ID3D11VideoProcessor>,
        _enumerator: Option<ID3D11VideoProcessorEnumerator>,
        rtv: Option<ID3D11RenderTargetView>,
        nv12_default_tex: Option<ID3D11Texture2D>,
        nv12_staging_tex: Option<ID3D11Texture2D>,
        // Core DXGI / D3D11 objects drop LAST.
        swap_chain: IDXGISwapChain1,
        video_context: ID3D11VideoContext,
        video_device: ID3D11VideoDevice,
        context: ID3D11DeviceContext,
        device: ID3D11Device,
        // Cached backbuffer & video processor keys.
        width: u32,
        height: u32,
        nv12_key: (u32, u32),
        vp_key: (u32, u32, u32, u32),
    }

    impl D3d11VideoRenderer {
        /// Initializes a hardware D3D11 device, `ID3D11VideoDevice`/`ID3D11VideoContext`,
        /// and DXGI 1.2 flip-discard SwapChain bound to `hwnd`.
        pub fn new(hwnd: HWND, client_w: u32, client_h: u32) -> Result<Self, String> {
            let width = client_w.max(1);
            let height = client_h.max(1);

            let (device, context) = create_hardware_device()?;
            let video_device: ID3D11VideoDevice = device
                .cast()
                .map_err(|err| format!("QueryInterface(ID3D11VideoDevice) failed: {err}"))?;
            let video_context: ID3D11VideoContext = context
                .cast()
                .map_err(|err| format!("QueryInterface(ID3D11VideoContext) failed: {err}"))?;

            let dxgi_device: IDXGIDevice = device
                .cast()
                .map_err(|err| format!("QueryInterface(IDXGIDevice) failed: {err}"))?;
            // SAFETY: `dxgi_device` is a live COM interface backed by `device`.
            let adapter: IDXGIAdapter = unsafe { dxgi_device.GetAdapter() }
                .map_err(|err| format!("IDXGIDevice::GetAdapter failed: {err}"))?;
            // SAFETY: Every DXGI adapter has a parent DXGI factory supporting `IDXGIFactory2` on Win8+.
            let factory: IDXGIFactory2 = unsafe { adapter.GetParent() }
                .map_err(|err| format!("IDXGIAdapter::GetParent(IDXGIFactory2) failed: {err}"))?;

            let swap_chain = create_swap_chain(&factory, &device, hwnd, width, height)?;

            // Disable DXGI Alt+Enter exclusive fullscreen hijack; Velox manages F11 borderless.
            // SAFETY: `hwnd` is a valid top-level viewer window on this thread.
            let _ = unsafe { factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER) };

            let mut renderer = Self {
                input_view: None,
                output_view: None,
                processor: None,
                _enumerator: None,
                rtv: None,
                nv12_default_tex: None,
                nv12_staging_tex: None,
                swap_chain,
                video_context,
                video_device,
                context,
                device,
                width,
                height,
                nv12_key: (0, 0),
                vp_key: (0, 0, 0, 0),
            };
            renderer.create_backbuffer_rtv()?;
            Ok(renderer)
        }

        /// Resizes the DXGI swap chain backbuffers after releasing all backbuffer views.
        pub fn resize(&mut self, client_w: u32, client_h: u32) -> Result<(), String> {
            let w = client_w.max(1);
            let h = client_h.max(1);
            if w == self.width && h == self.height && self.rtv.is_some() {
                return Ok(());
            }

            // Release every reference to the backbuffer and output-size-dependent video processor
            // views before calling `ResizeBuffers`.
            self.input_view = None;
            self.output_view = None;
            self.processor = None;
            self._enumerator = None;
            self.rtv = None;
            self.vp_key = (0, 0, 0, 0);

            // SAFETY: Flush ensures the driver drops any deferred backbuffer references.
            unsafe {
                self.context.Flush();
            }

            // SAFETY: All backbuffer views were released above; `DXGI_FORMAT_UNKNOWN` preserves format.
            unsafe {
                self.swap_chain.ResizeBuffers(
                    0,
                    w,
                    h,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )
            }
            .map_err(|err| format!("IDXGISwapChain1::ResizeBuffers({w}x{h}) failed: {err}"))?;

            self.width = w;
            self.height = h;
            self.create_backbuffer_rtv()?;
            Ok(())
        }

        /// Renders an optional NV12 frame into `video_rect` on top of the `#0B111E` letterbox
        /// clear color and presents immediately (`Present(0, 0)` — zero VSync stall).
        pub fn render(
            &mut self,
            frame: Option<&DecodedFrame>,
            video_rect: VideoRect,
            client_w: u32,
            client_h: u32,
        ) -> Result<(), String> {
            let target_w = client_w.max(1);
            let target_h = client_h.max(1);
            if target_w != self.width || target_h != self.height || self.rtv.is_none() {
                self.resize(target_w, target_h)?;
            }

            let rtv = self
                .rtv
                .as_ref()
                .ok_or_else(|| "backbuffer RTV missing after resize".to_owned())?;
            // SAFETY: `rtv` is a valid backbuffer render target view.
            unsafe {
                self.context.ClearRenderTargetView(rtv, &VELOX_BG_RGBA);
            }

            if let Some(frame) = frame {
                if let Some((dst_l, dst_t, dst_r, dst_b)) =
                    clamp_video_rect(video_rect, self.width, self.height)
                {
                    self.blit_nv12_frame(frame, RECT {
                        left: dst_l,
                        top: dst_t,
                        right: dst_r,
                        bottom: dst_b,
                    })?;
                }
            }

            // SAFETY: Immediate presentation (`syncinterval = 0`) eliminates VSync queueing latency.
            let hr = unsafe { self.swap_chain.Present(0, DXGI_PRESENT(0)) };
            if hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET {
                return Err(format!(
                    "DXGI device removed/reset during Present (0x{:08x})",
                    hr.0 as u32
                ));
            }
            hr.ok()
                .map_err(|err| format!("IDXGISwapChain1::Present failed: {err}"))?;
            Ok(())
        }

        fn create_backbuffer_rtv(&mut self) -> Result<(), String> {
            // SAFETY: Buffer 0 is the writable backbuffer of `self.swap_chain`.
            let backbuffer: ID3D11Texture2D = unsafe { self.swap_chain.GetBuffer(0) }
                .map_err(|err| format!("IDXGISwapChain1::GetBuffer(0) failed: {err}"))?;
            let backbuffer_res: ID3D11Resource = backbuffer
                .cast()
                .map_err(|err| format!("backbuffer cast to ID3D11Resource failed: {err}"))?;

            let mut rtv_opt: Option<ID3D11RenderTargetView> = None;
            // SAFETY: Creates a default RTV matching the swap chain's `B8G8R8A8_UNORM` format.
            unsafe {
                self.device
                    .CreateRenderTargetView(&backbuffer_res, None, Some(&mut rtv_opt))
            }
            .map_err(|err| format!("ID3D11Device::CreateRenderTargetView failed: {err}"))?;

            self.rtv = Some(rtv_opt.ok_or_else(|| {
                "CreateRenderTargetView succeeded with null RTV".to_owned()
            })?);
            Ok(())
        }

        fn blit_nv12_frame(&mut self, frame: &DecodedFrame, dst_rect: RECT) -> Result<(), String> {
            let vis_w = frame.width as usize;
            let vis_h = frame.height as usize;
            if vis_w == 0 || vis_h == 0 {
                return Ok(());
            }

            let needed_w = frame
                .crop_x
                .checked_add(vis_w)
                .ok_or_else(|| "NV12 frame width overflow".to_owned())?;
            let needed_h = frame
                .crop_y
                .checked_add(vis_h)
                .ok_or_else(|| "NV12 frame height overflow".to_owned())?;

            if frame.stride < needed_w || frame.plane_height < needed_h {
                return Err(format!(
                    "invalid NV12 frame geometry: stride={} plane_height={} needed={}x{}",
                    frame.stride, frame.plane_height, needed_w, needed_h
                ));
            }
            let y_plane_bytes = frame
                .stride
                .checked_mul(frame.plane_height)
                .ok_or_else(|| "NV12 Y plane size overflow".to_owned())?;
            if frame.nv12.len() < y_plane_bytes {
                return Err(format!(
                    "NV12 buffer too small for Y plane: need {} got {}",
                    y_plane_bytes,
                    frame.nv12.len()
                ));
            }

            let tex_w = align_nv12_dim(needed_w)
                .ok_or_else(|| "NV12 texture width exceeds u32::MAX".to_owned())?;
            let tex_h = align_nv12_dim(needed_h)
                .ok_or_else(|| "NV12 texture height exceeds u32::MAX".to_owned())?;

            self.ensure_video_pipeline(tex_w, tex_h)?;
            self.upload_nv12_to_gpu(frame, y_plane_bytes, tex_w, tex_h)?;

            let processor = self
                .processor
                .as_ref()
                .ok_or_else(|| "video processor missing after ensure".to_owned())?;
            let input_view = self
                .input_view
                .as_ref()
                .ok_or_else(|| "video processor input view missing after ensure".to_owned())?;
            let output_view = self
                .output_view
                .as_ref()
                .ok_or_else(|| "video processor output view missing after ensure".to_owned())?;

            let tex_w_i32 = i32::try_from(tex_w).unwrap_or(i32::MAX);
            let tex_h_i32 = i32::try_from(tex_h).unwrap_or(i32::MAX);
            let src_l = i32::try_from(frame.crop_x).unwrap_or(0).clamp(0, tex_w_i32);
            let src_t = i32::try_from(frame.crop_y).unwrap_or(0).clamp(0, tex_h_i32);
            let src_r = i32::try_from(needed_w)
                .unwrap_or(tex_w_i32)
                .clamp(src_l, tex_w_i32);
            let src_b = i32::try_from(needed_h)
                .unwrap_or(tex_h_i32)
                .clamp(src_t, tex_h_i32);
            if src_r <= src_l || src_b <= src_t {
                return Ok(());
            }
            let src_rect = RECT {
                left: src_l,
                top: src_t,
                right: src_r,
                bottom: src_b,
            };

            let stream = OwnedVideoProcessorStream::new(input_view.clone());
            // SAFETY: All COM views and rects are valid and bound to the same D3D11 device.
            unsafe {
                self.video_context
                    .VideoProcessorSetStreamSourceRect(processor, 0, BOOL(1), Some(&src_rect));
                self.video_context
                    .VideoProcessorSetStreamDestRect(processor, 0, BOOL(1), Some(&dst_rect));
                self.video_context
                    .VideoProcessorSetOutputTargetRect(processor, BOOL(1), Some(&dst_rect));
                self.video_context
                    .VideoProcessorBlt(processor, output_view, 0, &stream.streams)
            }
            .map_err(|err| format!("ID3D11VideoContext::VideoProcessorBlt failed: {err}"))?;

            Ok(())
        }

        fn ensure_video_pipeline(&mut self, tex_w: u32, tex_h: u32) -> Result<(), String> {
            let desired_vp_key = (tex_w, tex_h, self.width, self.height);
            if self.nv12_key == (tex_w, tex_h)
                && self.vp_key == desired_vp_key
                && self.nv12_staging_tex.is_some()
                && self.nv12_default_tex.is_some()
                && self.processor.is_some()
                && self.input_view.is_some()
                && self.output_view.is_some()
            {
                return Ok(());
            }

            // Release old views & processor before rebuilding for the new input/output dimensions.
            self.input_view = None;
            self.output_view = None;
            self.processor = None;
            self._enumerator = None;
            self.vp_key = (0, 0, 0, 0);

            let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL {
                    Numerator: 60,
                    Denominator: 1,
                },
                InputWidth: tex_w,
                InputHeight: tex_h,
                OutputFrameRate: DXGI_RATIONAL {
                    Numerator: 60,
                    Denominator: 1,
                },
                OutputWidth: self.width,
                OutputHeight: self.height,
                Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            };

            // SAFETY: `content_desc` has positive even input and positive output dimensions.
            let enumerator = unsafe {
                self.video_device
                    .CreateVideoProcessorEnumerator(&content_desc)
            }
            .map_err(|err| format!("CreateVideoProcessorEnumerator failed: {err}"))?;

            // SAFETY: Rate conversion index 0 is the standard progressive video processor.
            let processor = unsafe { self.video_device.CreateVideoProcessor(&enumerator, 0) }
                .map_err(|err| format!("CreateVideoProcessor failed: {err}"))?;

            // Configure BT.709 limited-range NV12 input -> sRGB full-range BGRA output, and
            // disable driver auto-processing (denoising/sharpening) for crisp desktop text.
            let stream_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                _bitfield: pack_vp_color_space(
                    0,
                    0,
                    1,
                    0,
                    D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_16_235.0 as u32,
                ),
            };
            let output_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                _bitfield: pack_vp_color_space(
                    0,
                    0,
                    1,
                    0,
                    D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_0_255.0 as u32,
                ),
            };
            // SAFETY: `processor` was just created on `self.video_device`.
            unsafe {
                self.video_context
                    .VideoProcessorSetStreamColorSpace(&processor, 0, &stream_cs);
                self.video_context
                    .VideoProcessorSetOutputColorSpace(&processor, &output_cs);
                self.video_context
                    .VideoProcessorSetStreamAutoProcessingMode(&processor, 0, BOOL(0));
            }

            // Lazily create/recreate NV12 staging + GPU-local default textures when dimensions change.
            let input_view = if self.nv12_key == (tex_w, tex_h)
                && self.nv12_staging_tex.is_some()
                && self.nv12_default_tex.is_some()
            {
                let default_tex = self
                    .nv12_default_tex
                    .as_ref()
                    .ok_or_else(|| "missing cached NV12 default texture".to_owned())?;
                create_vp_input_view(&self.video_device, default_tex, &enumerator)?
            } else {
                self.nv12_default_tex = None;
                self.nv12_staging_tex = None;
                self.nv12_key = (0, 0);

                let staging_desc = D3D11_TEXTURE2D_DESC {
                    Width: tex_w,
                    Height: tex_h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_NV12,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                    MiscFlags: 0,
                };
                let mut staging_opt: Option<ID3D11Texture2D> = None;
                // SAFETY: Valid `DXGI_FORMAT_NV12` CPU-writable staging texture descriptor.
                unsafe {
                    self.device
                        .CreateTexture2D(&staging_desc, None, Some(&mut staging_opt))
                }
                .map_err(|err| format!("CreateTexture2D(NV12 staging) failed: {err}"))?;
                let staging_tex = staging_opt.ok_or_else(|| {
                    "CreateTexture2D(NV12 staging) returned null texture".to_owned()
                })?;

                // Try driver-compatible `BindFlags` for the GPU-local `DEFAULT` NV12 texture
                // (`0` works universally on WDDM 1.2+; fall back to `DECODER` / `SHADER_RESOURCE`).
                let bind_candidates = [
                    0u32,
                    D3D11_BIND_DECODER.0 as u32,
                    D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ];
                let mut created_pair: Option<(ID3D11Texture2D, ID3D11VideoProcessorInputView)> =
                    None;
                let mut last_err = String::new();
                for bind_flags in bind_candidates {
                    let default_desc = D3D11_TEXTURE2D_DESC {
                        Width: tex_w,
                        Height: tex_h,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_NV12,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: bind_flags,
                        CPUAccessFlags: 0,
                        MiscFlags: 0,
                    };
                    let mut tex_opt: Option<ID3D11Texture2D> = None;
                    // SAFETY: Valid `DXGI_FORMAT_NV12` default texture descriptor.
                    match unsafe {
                        self.device
                            .CreateTexture2D(&default_desc, None, Some(&mut tex_opt))
                    } {
                        Ok(()) => {
                            if let Some(tex) = tex_opt {
                                match create_vp_input_view(&self.video_device, &tex, &enumerator) {
                                    Ok(iv) => {
                                        created_pair = Some((tex, iv));
                                        break;
                                    }
                                    Err(err) => last_err = err,
                                }
                            } else {
                                last_err = format!(
                                    "CreateTexture2D(NV12 default, bind={bind_flags}) returned null texture"
                                );
                            }
                        }
                        Err(err) => {
                            last_err = format!(
                                "CreateTexture2D(NV12 default, bind={bind_flags}) failed: {err}"
                            );
                        }
                    }
                }
                let (default_tex, iv) = created_pair.ok_or_else(|| {
                    format!("failed to create NV12 GPU texture and input view: {last_err}")
                })?;

                self.nv12_staging_tex = Some(staging_tex);
                self.nv12_default_tex = Some(default_tex);
                self.nv12_key = (tex_w, tex_h);
                iv
            };

            // Bind the current swap chain backbuffer as the video processor output view.
            // SAFETY: Buffer 0 is the current writable backbuffer.
            let backbuffer: ID3D11Texture2D = unsafe { self.swap_chain.GetBuffer(0) }
                .map_err(|err| format!("GetBuffer(0) for VP output view failed: {err}"))?;
            let backbuffer_res: ID3D11Resource = backbuffer
                .cast()
                .map_err(|err| format!("backbuffer cast to ID3D11Resource failed: {err}"))?;
            let ov_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
            };
            let mut ov_opt: Option<ID3D11VideoProcessorOutputView> = None;
            // SAFETY: `backbuffer_res` and `enumerator` belong to `self.video_device`.
            unsafe {
                self.video_device.CreateVideoProcessorOutputView(
                    &backbuffer_res,
                    &enumerator,
                    &ov_desc,
                    Some(&mut ov_opt),
                )
            }
            .map_err(|err| format!("CreateVideoProcessorOutputView failed: {err}"))?;
            let output_view = ov_opt.ok_or_else(|| {
                "CreateVideoProcessorOutputView returned null view".to_owned()
            })?;

            self._enumerator = Some(enumerator);
            self.processor = Some(processor);
            self.input_view = Some(input_view);
            self.output_view = Some(output_view);
            self.vp_key = desired_vp_key;
            Ok(())
        }

        fn upload_nv12_to_gpu(
            &self,
            frame: &DecodedFrame,
            y_plane_bytes: usize,
            tex_w: u32,
            tex_h: u32,
        ) -> Result<(), String> {
            let staging_tex = self
                .nv12_staging_tex
                .as_ref()
                .ok_or_else(|| "NV12 staging texture missing".to_owned())?;
            let default_tex = self
                .nv12_default_tex
                .as_ref()
                .ok_or_else(|| "NV12 default texture missing".to_owned())?;

            let staging_res: ID3D11Resource = staging_tex
                .cast()
                .map_err(|err| format!("staging texture cast failed: {err}"))?;
            let default_res: ID3D11Resource = default_tex
                .cast()
                .map_err(|err| format!("default texture cast failed: {err}"))?;

            let needed_w = frame.crop_x + frame.width as usize;
            let needed_h = frame.crop_y + frame.height as usize;
            let tex_w_usize = tex_w as usize;
            let tex_h_usize = tex_h as usize;
            let uv_rows = tex_h_usize / 2;

            {
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                // SAFETY: `staging_res` is `D3D11_USAGE_STAGING` with `CPU_ACCESS_WRITE`.
                unsafe {
                    self.context.Map(
                        &staging_res,
                        0,
                        D3D11_MAP_WRITE,
                        0,
                        Some(&mut mapped),
                    )
                }
                .map_err(|err| format!("ID3D11DeviceContext::Map(NV12 staging) failed: {err}"))?;
                let _map_guard = MapGuard {
                    context: &self.context,
                    resource: &staging_res,
                };

                if mapped.pData.is_null() {
                    return Err("D3D11 Map(NV12 staging) returned null pData".to_owned());
                }
                let dst_pitch = mapped.RowPitch as usize;
                if dst_pitch < tex_w_usize {
                    return Err(format!(
                        "mapped NV12 RowPitch ({dst_pitch}) smaller than texture width ({tex_w_usize})"
                    ));
                }
                let dst_y_bytes = dst_pitch
                    .checked_mul(tex_h_usize)
                    .ok_or_else(|| "mapped NV12 Y plane byte size overflow".to_owned())?;
                let dst_uv_bytes = dst_pitch
                    .checked_mul(uv_rows)
                    .ok_or_else(|| "mapped NV12 UV plane byte size overflow".to_owned())?;

                let dst_base = mapped.pData.cast::<u8>();

                // Upload Y plane.
                if frame.stride == dst_pitch
                    && needed_w == tex_w_usize
                    && needed_h == tex_h_usize
                    && frame.nv12.len() >= dst_y_bytes
                {
                    // SAFETY: Both source and mapped destination have at least `dst_y_bytes` bytes.
                    unsafe {
                        std::ptr::copy_nonoverlapping(frame.nv12.as_ptr(), dst_base, dst_y_bytes);
                    }
                } else {
                    for row in 0..needed_h {
                        let src_off = row * frame.stride;
                        let dst_off = row * dst_pitch;
                        // SAFETY: `frame.nv12.len() >= y_plane_bytes >= (row + 1) * stride >= src_off + needed_w`
                        // and mapped surface holds `dst_y_bytes` Y bytes.
                        unsafe {
                            let src_row = frame.nv12.as_ptr().add(src_off);
                            let dst_row = dst_base.add(dst_off);
                            std::ptr::copy_nonoverlapping(src_row, dst_row, needed_w);
                            if tex_w_usize > needed_w {
                                dst_row
                                    .add(needed_w)
                                    .write(*src_row.add(needed_w - 1));
                            }
                        }
                    }
                    if tex_h_usize > needed_h {
                        // SAFETY: Duplicate the last luma row into the 1-row odd-height padding.
                        unsafe {
                            let prev_row = dst_base.add((needed_h - 1) * dst_pitch);
                            let pad_row = dst_base.add(needed_h * dst_pitch);
                            std::ptr::copy_nonoverlapping(prev_row, pad_row, tex_w_usize);
                        }
                    }
                }

                // Upload interleaved UV plane immediately following the `tex_h` luma rows in DXGI NV12.
                let src_uv = &frame.nv12[y_plane_bytes..];
                // SAFETY: DXGI `NV12` places the UV plane at byte offset `tex_h * RowPitch`.
                let dst_uv_base = unsafe { dst_base.add(dst_y_bytes) };

                if frame.stride == dst_pitch
                    && needed_w == tex_w_usize
                    && src_uv.len() >= dst_uv_bytes
                {
                    // SAFETY: Both source UV slice and mapped UV region have at least `dst_uv_bytes` bytes.
                    unsafe {
                        std::ptr::copy_nonoverlapping(src_uv.as_ptr(), dst_uv_base, dst_uv_bytes);
                    }
                } else {
                    for uv_row in 0..uv_rows {
                        let src_off = uv_row.saturating_mul(frame.stride);
                        let avail = src_uv.len().saturating_sub(src_off);
                        let copy_bytes = tex_w_usize.min(frame.stride).min(avail);
                        // SAFETY: `dst_uv_base` holds `dst_uv_bytes` bytes (`dst_pitch >= tex_w_usize`).
                        unsafe {
                            let dst_row = dst_uv_base.add(uv_row * dst_pitch);
                            if copy_bytes > 0 {
                                std::ptr::copy_nonoverlapping(
                                    src_uv.as_ptr().add(src_off),
                                    dst_row,
                                    copy_bytes,
                                );
                            }
                            if copy_bytes < tex_w_usize {
                                std::ptr::write_bytes(
                                    dst_row.add(copy_bytes),
                                    128,
                                    tex_w_usize - copy_bytes,
                                );
                            }
                        }
                    }
                }
            }

            // SAFETY: Staging texture is unmapped above and matches `default_tex` dimensions/format.
            unsafe {
                self.context.CopyResource(&default_res, &staging_res);
            }
            Ok(())
        }
    }

    fn create_hardware_device() -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
        let fl_11_1 = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        let fl_11_0 = [D3D_FEATURE_LEVEL_11_0];
        let attempts = [
            (
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                &fl_11_1[..],
            ),
            (D3D11_CREATE_DEVICE_BGRA_SUPPORT, &fl_11_1[..]),
            (D3D11_CREATE_DEVICE_BGRA_SUPPORT, &fl_11_0[..]),
        ];

        let mut last_err = String::new();
        for (flags, levels) in attempts {
            let mut device_opt: Option<ID3D11Device> = None;
            let mut context_opt: Option<ID3D11DeviceContext> = None;
            // SAFETY: Valid pointers and hardware driver creation flags.
            match unsafe {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    HMODULE::default(),
                    flags,
                    Some(levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device_opt),
                    None,
                    Some(&mut context_opt),
                )
            } {
                Ok(()) => {
                    if let (Some(dev), Some(ctx)) = (device_opt, context_opt) {
                        return Ok((dev, ctx));
                    }
                    last_err = "D3D11CreateDevice returned null device or context".to_owned();
                }
                Err(err) => {
                    last_err = err.to_string();
                }
            }
        }
        Err(format!("D3D11CreateDevice failed: {last_err}"))
    }

    fn create_swap_chain(
        factory: &IDXGIFactory2,
        device: &ID3D11Device,
        hwnd: HWND,
        width: u32,
        height: u32,
    ) -> Result<IDXGISwapChain1, String> {
        let swap_effects = [DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_SWAP_EFFECT_DISCARD];
        let mut last_err = String::new();
        for swap_effect in swap_effects {
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: width,
                Height: height,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: BOOL(0),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: swap_effect,
                AlphaMode: DXGI_ALPHA_MODE_UNSPECIFIED,
                Flags: 0,
            };
            // SAFETY: `device` and `hwnd` are valid; `desc` is fully initialized.
            match unsafe { factory.CreateSwapChainForHwnd(device, hwnd, &desc, None, None) } {
                Ok(sc) => return Ok(sc),
                Err(err) => last_err = err.to_string(),
            }
        }
        Err(format!("CreateSwapChainForHwnd failed: {last_err}"))
    }

    fn create_vp_input_view(
        video_device: &ID3D11VideoDevice,
        texture: &ID3D11Texture2D,
        enumerator: &ID3D11VideoProcessorEnumerator,
    ) -> Result<ID3D11VideoProcessorInputView, String> {
        let tex_res: ID3D11Resource = texture
            .cast()
            .map_err(|err| format!("NV12 texture cast to ID3D11Resource failed: {err}"))?;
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
        let mut iv_opt: Option<ID3D11VideoProcessorInputView> = None;
        // SAFETY: `tex_res` and `enumerator` belong to `video_device`.
        unsafe {
            video_device.CreateVideoProcessorInputView(
                &tex_res,
                enumerator,
                &iv_desc,
                Some(&mut iv_opt),
            )
        }
        .map_err(|err| format!("CreateVideoProcessorInputView failed: {err}"))?;
        iv_opt.ok_or_else(|| "CreateVideoProcessorInputView returned null view".to_owned())
    }
}

#[cfg(windows)]
pub use win_impl::D3d11VideoRenderer;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn align_nv12_dim_rounds_up_to_even_with_min_two() {
        assert_eq!(align_nv12_dim(0), None);
        assert_eq!(align_nv12_dim(1), Some(2));
        assert_eq!(align_nv12_dim(2), Some(2));
        assert_eq!(align_nv12_dim(3), Some(4));
        assert_eq!(align_nv12_dim(1080), Some(1080));
        assert_eq!(align_nv12_dim(1081), Some(1082));
        assert_eq!(align_nv12_dim(1920), Some(1920));
    }

    #[test]
    fn pack_vp_color_space_encodes_bt709_limited_and_srgb_full_bits() {
        // Input: Usage=0, RGB_Range=0, YCbCr_Matrix=1 (BT.709), xvYCC=0, Nominal_Range=1 (16-235)
        assert_eq!(pack_vp_color_space(0, 0, 1, 0, 1), 0b01_0100);
        // Output: Usage=0, RGB_Range=0 (full), YCbCr_Matrix=1 (BT.709), xvYCC=0, Nominal_Range=2 (0-255)
        assert_eq!(pack_vp_color_space(0, 0, 1, 0, 2), 0b10_0100);
    }

    #[test]
    fn clamp_video_rect_clips_to_backbuffer_bounds_and_rejects_empty() {
        assert_eq!(
            clamp_video_rect(
                VideoRect {
                    x: -10,
                    y: 20,
                    width: 2000,
                    height: 1100,
                },
                1920,
                1080,
            ),
            Some((0, 20, 1920, 1080))
        );
        assert_eq!(
            clamp_video_rect(
                VideoRect {
                    x: 100,
                    y: 100,
                    width: 0,
                    height: 100,
                },
                1920,
                1080,
            ),
            None
        );
        assert_eq!(
            clamp_video_rect(
                VideoRect {
                    x: 2000,
                    y: 0,
                    width: 100,
                    height: 100,
                },
                1920,
                1080,
            ),
            None
        );
    }
}
