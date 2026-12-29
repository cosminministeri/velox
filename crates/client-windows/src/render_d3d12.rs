//! Native DirectX 12 (`ID3D12Device` + `ID3D12CommandQueue` + `IDXGISwapChain3`) ultra-low-latency
//! NV12 video renderer with `FRAME_LATENCY_WAITABLE_OBJECT` (`SetMaximumFrameLatency(1)`),
//! `DXGI_PRESENT_ALLOW_TEARING`, native HLSL BT.709 NV12->RGB pixel shader, and GPU-to-GPU
//! Zero-Copy Media Foundation D3D11->D3D12 shared-handle + shared-fence interop.

#[cfg(windows)]
pub use win_impl::VideoRenderer;

#[cfg(windows)]
mod win_impl {
    use std::ffi::c_void;
    use std::mem::ManuallyDrop;
    use std::time::{Duration, Instant};

    use velox_core::settings::GraphicsEngine;
    use windows::core::{s, Interface, PCWSTR};
    use windows::Win32::Foundation::{
        CloseHandle, BOOL, GENERIC_ALL, HANDLE, HMODULE, HWND, RECT, WAIT_OBJECT_0,
    };
    use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
    use windows::Win32::Graphics::Direct3D::{
        ID3DBlob, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
        D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Device, ID3D11Device5, ID3D11DeviceContext, ID3D11DeviceContext4,
        ID3D11Fence, ID3D11Multithread, ID3D11Texture2D, D3D11_BIND_SHADER_RESOURCE,
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
        D3D11_FENCE_FLAG_SHARED, D3D11_RESOURCE_MISC_SHARED, D3D11_RESOURCE_MISC_SHARED_NTHANDLE,
        D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    };
    use windows::Win32::Graphics::Direct3D12::{
        D3D12CreateDevice, D3D12SerializeRootSignature, ID3D12CommandAllocator, ID3D12CommandQueue,
        ID3D12DescriptorHeap, ID3D12Device, ID3D12Fence, ID3D12GraphicsCommandList,
        ID3D12PipelineState, ID3D12Resource, ID3D12RootSignature, D3D12_BLEND_DESC,
        D3D12_COLOR_WRITE_ENABLE_ALL, D3D12_COMMAND_LIST_TYPE_DIRECT,
        D3D12_COMMAND_QUEUE_DESC, D3D12_COMMAND_QUEUE_FLAG_NONE, D3D12_COMPARISON_FUNC_NEVER,
        D3D12_CPU_DESCRIPTOR_HANDLE, D3D12_CPU_PAGE_PROPERTY_UNKNOWN, D3D12_CULL_MODE_NONE,
        D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING, D3D12_DESCRIPTOR_HEAP_DESC,
        D3D12_DESCRIPTOR_HEAP_FLAG_NONE, D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
        D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
        D3D12_DESCRIPTOR_RANGE, D3D12_DESCRIPTOR_RANGE_TYPE_SRV, D3D12_FENCE_FLAG_NONE,
        D3D12_FILL_MODE_SOLID, D3D12_GRAPHICS_PIPELINE_STATE_DESC, D3D12_HEAP_FLAG_NONE,
        D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, D3D12_HEAP_TYPE_UPLOAD,
        D3D12_MEMORY_POOL_UNKNOWN, D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
        D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE, D3D12_RANGE, D3D12_RASTERIZER_DESC,
        D3D12_RENDER_TARGET_BLEND_DESC, D3D12_RESOURCE_BARRIER, D3D12_RESOURCE_BARRIER_0,
        D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, D3D12_RESOURCE_BARRIER_FLAG_NONE,
        D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
        D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATES,
        D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST,
        D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
        D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET,
        D3D12_RESOURCE_TRANSITION_BARRIER, D3D12_ROOT_CONSTANTS, D3D12_ROOT_DESCRIPTOR_TABLE,
        D3D12_ROOT_PARAMETER, D3D12_ROOT_PARAMETER_0, D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE, D3D12_ROOT_SIGNATURE_DESC,
        D3D12_ROOT_SIGNATURE_FLAG_NONE, D3D12_SHADER_BYTECODE,
        D3D12_SHADER_RESOURCE_VIEW_DESC, D3D12_SHADER_RESOURCE_VIEW_DESC_0,
        D3D12_SHADER_VISIBILITY_PIXEL, D3D12_SRV_DIMENSION_TEXTURE2D,
        D3D12_STATIC_BORDER_COLOR_OPAQUE_BLACK, D3D12_STATIC_SAMPLER_DESC, D3D12_TEX2D_SRV,
        D3D12_TEXTURE_ADDRESS_MODE_CLAMP, D3D12_TEXTURE_COPY_LOCATION,
        D3D12_TEXTURE_COPY_LOCATION_0, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        D3D12_TEXTURE_LAYOUT_UNKNOWN, D3D12_VIEWPORT, D3D_ROOT_SIGNATURE_VERSION_1,
        D3D12_FILTER_MIN_MAG_MIP_LINEAR,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_ALPHA_MODE_UNSPECIFIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12,
        DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory2, IDXGIAdapter1, IDXGIFactory4, IDXGIFactory5, IDXGIResource1,
        IDXGISwapChain3, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_CREATE_FACTORY_FLAGS,
        DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_INVALID_CALL,
        DXGI_FEATURE_PRESENT_ALLOW_TEARING, DXGI_MWA_NO_ALT_ENTER, DXGI_PRESENT,
        DXGI_PRESENT_ALLOW_TEARING, DXGI_SCALING_STRETCH, DXGI_SHARED_RESOURCE_READ,
        DXGI_SHARED_RESOURCE_WRITE, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
        DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING, DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
        DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, WaitForSingleObject, WaitForSingleObjectEx,
    };

    use crate::decode::mf_hw::{DecodedFrame, DecodedNv12Frame};
    use crate::input_map::VideoRect;
    use crate::render_d3d11::{align_nv12_dim, clamp_video_rect, D3d11VideoRenderer, RenderError};

    const BUFFER_COUNT: usize = 2;
    const VELOX_BG_RGBA: [f32; 4] = [11.0 / 255.0, 17.0 / 255.0, 30.0 / 255.0, 1.0];

    const NV12_BT709_HLSL: &str = r#"
cbuffer CropParams : register(b0) {
    float4 uv_bounds;
    float4 inv_tex_dim;
};
Texture2D<float> texY : register(t0);
Texture2D<float2> texUV : register(t1);
SamplerState linSamp : register(s0);

struct VSOut {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

VSOut vs_main(uint vid : SV_VertexID) {
    VSOut o;
    float2 uv = float2((vid << 1) & 2, vid & 2);
    o.pos = float4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    o.uv = uv;
    return o;
}

float4 ps_main(VSOut inp) : SV_Target {
    float2 uv_min = uv_bounds.xy;
    float2 uv_max = uv_bounds.xy + uv_bounds.zw;
    float2 raw_uv = uv_min + inp.uv * uv_bounds.zw;
    // Clamp bilinear sampling to valid texel centers (0.5 texel for full-res Y,
    // 1.0 luma texel = 0.5 chroma texel for 4:2:0 UV) to prevent 1080p->1088 macroblock bleed.
    float2 half_y = 0.5 * inv_tex_dim.xy;
    float2 half_uv = inv_tex_dim.xy;
    float2 y_uv = clamp(raw_uv, uv_min + half_y, max(uv_min + half_y, uv_max - half_y));
    float2 c_uv = clamp(raw_uv, uv_min + half_uv, max(uv_min + half_uv, uv_max - half_uv));
    float y = texY.Sample(linSamp, y_uv);
    float2 uv = texUV.Sample(linSamp, c_uv);
    float yp = (y - 16.0 / 255.0) * (255.0 / 219.0);
    float cb = (uv.x - 128.0 / 255.0) * (255.0 / 224.0);
    float cr = (uv.y - 128.0 / 255.0) * (255.0 / 224.0);
    float r = saturate(yp + 1.5748 * cr);
    float g = saturate(yp - 0.187324 * cb - 0.468124 * cr);
    float b = saturate(yp + 1.8556 * cb);
    return float4(r, g, b, 1.0);
}
"#;

    struct WinHandleGuard(HANDLE);

    impl WinHandleGuard {
        fn new(h: HANDLE) -> Option<Self> {
            if h.is_invalid() || h.0.is_null() {
                None
            } else {
                Some(Self(h))
            }
        }

        fn raw(&self) -> HANDLE {
            self.0
        }
    }

    impl Drop for WinHandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() && !self.0.0.is_null() {
                // SAFETY: Owned Win32 kernel handle.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    /// Submits a single `D3D12_RESOURCE_BARRIER` transition and explicitly drops its
    /// `ManuallyDrop` inner COM reference immediately afterward (zero refcount leak).
    unsafe fn submit_transition_barrier(
        cmd_list: &ID3D12GraphicsCommandList,
        resource: &ID3D12Resource,
        before: D3D12_RESOURCE_STATES,
        after: D3D12_RESOURCE_STATES,
    ) {
        if before == after {
            return;
        }
        let mut barrier = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: ManuallyDrop::new(Some(resource.clone())),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: before,
                    StateAfter: after,
                }),
            },
        };
        cmd_list.ResourceBarrier(std::slice::from_ref(&barrier));
        // Explicitly release the single cloned COM pointer held inside the `ManuallyDrop` union.
        let mut trans = ManuallyDrop::take(&mut barrier.Anonymous.Transition);
        let _ = ManuallyDrop::take(&mut trans.pResource);
    }

    fn compile_hlsl(entry: windows::core::PCSTR, target: windows::core::PCSTR) -> Result<ID3DBlob, RenderError> {
        let mut blob: Option<ID3DBlob> = None;
        let mut err_blob: Option<ID3DBlob> = None;
        // SAFETY: `NV12_BT709_HLSL` is valid UTF-8 ASCII HLSL; `entry`/`target` are static NUL strings.
        let res = unsafe {
            D3DCompile(
                NV12_BT709_HLSL.as_ptr().cast(),
                NV12_BT709_HLSL.len(),
                None,
                None,
                None,
                entry,
                target,
                0,
                0,
                &mut blob,
                Some(&mut err_blob),
            )
        };
        if let Err(err) = res {
            let msg = err_blob
                .and_then(|b| unsafe {
                    let ptr = b.GetBufferPointer().cast::<u8>();
                    let len = b.GetBufferSize();
                    if ptr.is_null() || len == 0 {
                        None
                    } else {
                        Some(
                            String::from_utf8_lossy(std::slice::from_raw_parts(ptr, len))
                                .trim()
                                .to_owned(),
                        )
                    }
                })
                .unwrap_or_else(|| err.to_string());
            return Err(RenderError::D3d11(format!("D3D12 HLSL compile failed: {msg}")));
        }
        blob.ok_or_else(|| RenderError::D3d11("D3DCompile returned null blob".to_owned()))
    }

    fn pick_hardware_adapter(factory: &IDXGIFactory4) -> Option<IDXGIAdapter1> {
        let mut idx = 0u32;
        while let Ok(adapter) = unsafe { factory.EnumAdapters1(idx) } {
            idx += 1;
            let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
                continue;
            };
            if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            // Probe D3D12 support without retaining the device.
            let probe: Result<(), _> =
                unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, std::ptr::null_mut::<Option<ID3D12Device>>()) };
            if probe.is_ok() {
                return Some(adapter);
            }
        }
        None
    }

    struct SharedZeroCopyNv12 {
        d11_tex: ID3D11Texture2D,
        d12_res: ID3D12Resource,
        width: u32,
        height: u32,
    }

    struct CpuUploadNv12 {
        d12_tex: ID3D12Resource,
        upload_bufs: [ID3D12Resource; BUFFER_COUNT],
        footprints: [D3D12_PLACED_SUBRESOURCE_FOOTPRINT; 2],
        num_rows: [u32; 2],
        width: u32,
        height: u32,
        state: D3D12_RESOURCE_STATES,
    }

    /// Native DirectX 12 video renderer with Waitable SwapChain (max 1 queued frame),
    /// Allow-Tearing low-latency present, native BT.709 NV12 shader, and GPU-to-GPU Zero-Copy
    /// Media Foundation D3D11->D3D12 interop.
    ///
    /// Field order is strictly child-before-device so Rust drops all child COM objects before
    /// `device` and `d11_device`.
    pub struct D3d12VideoRenderer {
        shared_nv12: Option<SharedZeroCopyNv12>,
        cpu_nv12: Option<CpuUploadNv12>,
        backbuffers: Vec<ID3D12Resource>,
        frame_latency_waitable: Option<WinHandleGuard>,
        swap_chain: IDXGISwapChain3,
        cmd_list: ID3D12GraphicsCommandList,
        allocators: [ID3D12CommandAllocator; BUFFER_COUNT],
        pso_nv12: ID3D12PipelineState,
        root_sig: ID3D12RootSignature,
        srv_heap: ID3D12DescriptorHeap,
        srv_stride: u32,
        rtv_heap: ID3D12DescriptorHeap,
        rtv_stride: u32,
        fence_event: WinHandleGuard,
        fence: ID3D12Fence,
        fence_value: u64,
        frame_fence_values: [u64; BUFFER_COUNT],
        d12_shared_fence: ID3D12Fence,
        d11_shared_fence: ID3D11Fence,
        d11_context4: ID3D11DeviceContext4,
        d11_context: ID3D11DeviceContext,
        shared_fence_value: u64,
        queue: ID3D12CommandQueue,
        width: u32,
        height: u32,
        allow_tearing: bool,
        vsync: bool,
        swap_chain_flags: u32,
        d11_device: ID3D11Device,
        device: ID3D12Device,
    }

    impl D3d12VideoRenderer {
        pub fn new(hwnd: HWND, client_w: u32, client_h: u32) -> Result<Self, RenderError> {
            let width = client_w.max(1);
            let height = client_h.max(1);

            let factory: IDXGIFactory4 =
                unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }
                    .map_err(|e| RenderError::D3d11(format!("CreateDXGIFactory2 failed: {e}")))?;

            let allow_tearing = factory.cast::<IDXGIFactory5>().ok().is_some_and(|f5| {
                let mut supported = BOOL(0);
                unsafe {
                    f5.CheckFeatureSupport(
                        DXGI_FEATURE_PRESENT_ALLOW_TEARING,
                        (&mut supported as *mut BOOL).cast::<c_void>(),
                        std::mem::size_of::<BOOL>() as u32,
                    )
                    .is_ok()
                        && supported.as_bool()
                }
            });

            let hw_adapter = pick_hardware_adapter(&factory);
            let mut d3d12_opt: Option<ID3D12Device> = None;
            let create_res = if let Some(ref adapter) = hw_adapter {
                unsafe { D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0, &mut d3d12_opt) }
            } else {
                unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut d3d12_opt) }
            };
            create_res
                .map_err(|e| RenderError::D3d11(format!("D3D12CreateDevice failed: {e}")))?;
            let device = d3d12_opt
                .ok_or_else(|| RenderError::D3d11("D3D12CreateDevice returned null".to_owned()))?;

            let queue_desc = D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                Flags: D3D12_COMMAND_QUEUE_FLAG_NONE,
                ..Default::default()
            };
            let queue: ID3D12CommandQueue = unsafe { device.CreateCommandQueue(&queue_desc) }
                .map_err(|e| RenderError::D3d11(format!("CreateCommandQueue failed: {e}")))?;

            let mut swap_chain_flags = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32;
            if allow_tearing {
                swap_chain_flags |= DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32;
            }
            let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: width,
                Height: height,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: BOOL(0),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: BUFFER_COUNT as u32,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_UNSPECIFIED,
                Flags: swap_chain_flags,
            };
            let sc1 = unsafe {
                factory.CreateSwapChainForHwnd(&queue, hwnd, &sc_desc, None, None)
            }
            .map_err(|e| RenderError::D3d11(format!("D3D12 CreateSwapChainForHwnd failed: {e}")))?;
            let _ = unsafe { factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER) };
            let swap_chain: IDXGISwapChain3 = sc1
                .cast()
                .map_err(|e| RenderError::D3d11(format!("IDXGISwapChain3 cast failed: {e}")))?;
            let _ = unsafe { swap_chain.SetMaximumFrameLatency(1) };
            let waitable_raw = unsafe { swap_chain.GetFrameLatencyWaitableObject() };
            let frame_latency_waitable = WinHandleGuard::new(waitable_raw);

            // Descriptor heaps (RTV x2 + Shader-visible SRV x4)
            let rtv_heap: ID3D12DescriptorHeap = unsafe {
                device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: BUFFER_COUNT as u32,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                    NodeMask: 0,
                })
            }
            .map_err(|e| RenderError::D3d11(format!("CreateDescriptorHeap(RTV) failed: {e}")))?;
            let rtv_stride =
                unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) };

            let srv_heap: ID3D12DescriptorHeap = unsafe {
                device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 4,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
            }
            .map_err(|e| RenderError::D3d11(format!("CreateDescriptorHeap(SRV) failed: {e}")))?;
            let srv_stride = unsafe {
                device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
            };

            // Root signature + PSO
            let (root_sig, pso_nv12) = create_nv12_pipeline(&device)?;

            // Allocators + command list (initially closed)
            let alloc0: ID3D12CommandAllocator =
                unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }
                    .map_err(|e| RenderError::D3d11(format!("CreateCommandAllocator(0) failed: {e}")))?;
            let alloc1: ID3D12CommandAllocator =
                unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }
                    .map_err(|e| RenderError::D3d11(format!("CreateCommandAllocator(1) failed: {e}")))?;
            let cmd_list: ID3D12GraphicsCommandList = unsafe {
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc0, Some(&pso_nv12))
            }
            .map_err(|e| RenderError::D3d11(format!("CreateCommandList failed: {e}")))?;
            unsafe { cmd_list.Close() }
                .map_err(|e| RenderError::D3d11(format!("initial cmd_list.Close failed: {e}")))?;

            let fence: ID3D12Fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }
                .map_err(|e| RenderError::D3d11(format!("CreateFence failed: {e}")))?;
            let ev_raw = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }
                .map_err(|e| RenderError::D3d11(format!("CreateEventW failed: {e}")))?;
            let fence_event = WinHandleGuard::new(ev_raw)
                .ok_or_else(|| RenderError::D3d11("CreateEventW returned null".to_owned()))?;

            // Resolve the EXACT DXGI adapter backing `device` via its LUID so D3D11 interop
            // and shared NT-handles are guaranteed to live on the same GPU.
            let adapter_luid = unsafe { device.GetAdapterLuid() };
            let exact_adapter: Option<IDXGIAdapter1> =
                unsafe { factory.EnumAdapterByLuid(adapter_luid) }.ok().or(hw_adapter);

            // Create companion D3D11 device + mandatory cross-API shared fence on the exact adapter.
            let (d11_device, d11_context, d11_context4, d11_shared_fence, d12_shared_fence) =
                create_d11_interop(&device, exact_adapter.as_ref())?;

            let mut renderer = Self {
                shared_nv12: None,
                cpu_nv12: None,
                backbuffers: Vec::with_capacity(BUFFER_COUNT),
                frame_latency_waitable,
                swap_chain,
                cmd_list,
                allocators: [alloc0, alloc1],
                pso_nv12,
                root_sig,
                srv_heap,
                srv_stride,
                rtv_heap,
                rtv_stride,
                fence_event,
                fence,
                fence_value: 0,
                frame_fence_values: [0; BUFFER_COUNT],
                d12_shared_fence,
                d11_shared_fence,
                d11_context4,
                d11_context,
                shared_fence_value: 0,
                queue,
                width,
                height,
                allow_tearing,
                vsync: false,
                swap_chain_flags,
                d11_device,
                device,
            };
            renderer.rebuild_backbuffer_rtvs()?;
            // Probe cross-API SHARED_NTHANDLE NV12 creation/opening upfront so unsupported drivers
            // fall back cleanly to DirectX 11 at startup instead of failing on the first frame.
            renderer.ensure_shared_nv12(64, 64)?;
            Ok(renderer)
        }

        pub fn d3d11_device(&self) -> &ID3D11Device {
            &self.d11_device
        }

        pub fn set_vsync(&mut self, enabled: bool) {
            self.vsync = enabled;
        }

        pub fn resize(&mut self, client_w: u32, client_h: u32) -> Result<(), RenderError> {
            let target_w = client_w.max(1);
            let target_h = client_h.max(1);
            if target_w == self.width && target_h == self.height && self.backbuffers.len() == BUFFER_COUNT {
                return Ok(());
            }
            self.wait_for_gpu()?;
            self.backbuffers.clear();
            let res = unsafe {
                self.swap_chain.ResizeBuffers(
                    BUFFER_COUNT as u32,
                    target_w,
                    target_h,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_SWAP_CHAIN_FLAG(self.swap_chain_flags as i32),
                )
            };
            if let Err(err) = res {
                let code = err.code();
                if code == DXGI_ERROR_DEVICE_REMOVED || code == DXGI_ERROR_DEVICE_RESET {
                    return Err(RenderError::DeviceLost(code.0 as u32));
                }
                return Err(RenderError::D3d11(format!("D3D12 ResizeBuffers failed: {err}")));
            }
            self.width = target_w;
            self.height = target_h;
            self.frame_fence_values = [0; BUFFER_COUNT];
            self.rebuild_backbuffer_rtvs()
        }

        fn rebuild_backbuffer_rtvs(&mut self) -> Result<(), RenderError> {
            self.backbuffers.clear();
            let base = unsafe { self.rtv_heap.GetCPUDescriptorHandleForHeapStart() };
            for i in 0..BUFFER_COUNT {
                let bb: ID3D12Resource = unsafe { self.swap_chain.GetBuffer(i as u32) }
                    .map_err(|e| RenderError::D3d11(format!("D3D12 GetBuffer({i}) failed: {e}")))?;
                let handle = D3D12_CPU_DESCRIPTOR_HANDLE {
                    ptr: base.ptr + i * (self.rtv_stride as usize),
                };
                unsafe { self.device.CreateRenderTargetView(&bb, None, handle) };
                self.backbuffers.push(bb);
            }
            Ok(())
        }

        fn wait_for_fence_value(&self, target: u64) -> Result<(), RenderError> {
            if target == 0 {
                return Ok(());
            }
            let deadline = Instant::now() + Duration::from_millis(2_000);
            loop {
                let completed = unsafe { self.fence.GetCompletedValue() };
                if completed == u64::MAX {
                    return Err(RenderError::DeviceLost(DXGI_ERROR_DEVICE_REMOVED.0 as u32));
                }
                if completed >= target {
                    return Ok(());
                }
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    return Err(RenderError::DeviceLost(DXGI_ERROR_DEVICE_RESET.0 as u32));
                };
                let wait_ms = (remaining.as_millis().min(2_000) as u32).max(1);
                unsafe {
                    self.fence
                        .SetEventOnCompletion(target, self.fence_event.raw())
                        .map_err(|e| {
                            RenderError::D3d11(format!("D3D12 SetEventOnCompletion failed: {e}"))
                        })?;
                    let res = WaitForSingleObject(self.fence_event.raw(), wait_ms);
                    if res != WAIT_OBJECT_0 {
                        let recheck = self.fence.GetCompletedValue();
                        if recheck == u64::MAX {
                            return Err(RenderError::DeviceLost(DXGI_ERROR_DEVICE_REMOVED.0 as u32));
                        }
                        if recheck >= target {
                            return Ok(());
                        }
                        return Err(RenderError::DeviceLost(DXGI_ERROR_DEVICE_RESET.0 as u32));
                    }
                }
                // Loop back and re-verify `GetCompletedValue() >= target` to defeat stale signals.
            }
        }

        fn wait_for_gpu(&mut self) -> Result<(), RenderError> {
            self.fence_value = self.fence_value.saturating_add(1);
            let target = self.fence_value;
            unsafe { self.queue.Signal(&self.fence, target) }
                .map_err(|e| RenderError::D3d11(format!("D3D12 queue.Signal failed: {e}")))?;
            self.wait_for_fence_value(target)
        }

        fn create_nv12_srvs(&self, resource: &ID3D12Resource, slot_offset: usize) {
            let base = unsafe { self.srv_heap.GetCPUDescriptorHandleForHeapStart() };
            let y_handle = D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: base.ptr + slot_offset * (self.srv_stride as usize),
            };
            let uv_handle = D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: base.ptr + (slot_offset + 1) * (self.srv_stride as usize),
            };

            let y_desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R8_UNORM,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                        PlaneSlice: 0,
                        ResourceMinLODClamp: 0.0,
                    },
                },
            };
            let uv_desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R8G8_UNORM,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                        PlaneSlice: 1,
                        ResourceMinLODClamp: 0.0,
                    },
                },
            };
            unsafe {
                self.device.CreateShaderResourceView(resource, Some(&y_desc), y_handle);
                self.device.CreateShaderResourceView(resource, Some(&uv_desc), uv_handle);
            }
        }

        fn ensure_shared_nv12(&mut self, w: u32, h: u32) -> Result<(), RenderError> {
            let aw = align_nv12_dim(w as usize)
                .ok_or_else(|| RenderError::InvalidGeometry("invalid NV12 width".to_owned()))?;
            let ah = align_nv12_dim(h as usize)
                .ok_or_else(|| RenderError::InvalidGeometry("invalid NV12 height".to_owned()))?;
            if let Some(ref s) = self.shared_nv12 {
                if s.width == aw && s.height == ah {
                    return Ok(());
                }
            }
            self.wait_for_gpu()?;
            self.shared_nv12 = None;

            let desc = D3D11_TEXTURE2D_DESC {
                Width: aw,
                Height: ah,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0)
                    as u32,
            };
            let mut tex_opt: Option<ID3D11Texture2D> = None;
            unsafe { self.d11_device.CreateTexture2D(&desc, None, Some(&mut tex_opt)) }
                .map_err(|e| RenderError::D3d11(format!("D3D11 shared NV12 creation failed: {e}")))?;
            let d11_tex = tex_opt
                .ok_or_else(|| RenderError::D3d11("CreateTexture2D returned null".to_owned()))?;

            let dxgi_res: IDXGIResource1 = d11_tex
                .cast()
                .map_err(|e| RenderError::D3d11(format!("IDXGIResource1 cast failed: {e}")))?;
            let nt_handle_raw = unsafe {
                dxgi_res.CreateSharedHandle(
                    None,
                    DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0,
                    PCWSTR::null(),
                )
            }
            .map_err(|e| RenderError::D3d11(format!("CreateSharedHandle(NV12) failed: {e}")))?;
            let nt_handle = WinHandleGuard::new(nt_handle_raw)
                .ok_or_else(|| RenderError::D3d11("CreateSharedHandle returned null".to_owned()))?;

            let mut d12_opt: Option<ID3D12Resource> = None;
            unsafe { self.device.OpenSharedHandle(nt_handle.raw(), &mut d12_opt) }
                .map_err(|e| RenderError::D3d11(format!("D3D12 OpenSharedHandle(NV12) failed: {e}")))?;
            let d12_res = d12_opt
                .ok_or_else(|| RenderError::D3d11("OpenSharedHandle returned null".to_owned()))?;

            self.create_nv12_srvs(&d12_res, 0);
            self.shared_nv12 = Some(SharedZeroCopyNv12 {
                d11_tex,
                d12_res,
                width: aw,
                height: ah,
            });
            Ok(())
        }

        fn ensure_cpu_nv12(&mut self, w: u32, h: u32) -> Result<(), RenderError> {
            let aw = align_nv12_dim(w as usize)
                .ok_or_else(|| RenderError::InvalidGeometry("invalid NV12 width".to_owned()))?;
            let ah = align_nv12_dim(h as usize)
                .ok_or_else(|| RenderError::InvalidGeometry("invalid NV12 height".to_owned()))?;
            if let Some(ref c) = self.cpu_nv12 {
                if c.width == aw && c.height == ah {
                    return Ok(());
                }
            }
            self.wait_for_gpu()?;
            self.cpu_nv12 = None;

            let tex_desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Alignment: 0,
                Width: u64::from(aw),
                Height: ah,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                Flags: D3D12_RESOURCE_FLAG_NONE,
            };
            let def_heap = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
                MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
                CreationNodeMask: 1,
                VisibleNodeMask: 1,
            };
            let mut tex_opt: Option<ID3D12Resource> = None;
            unsafe {
                self.device.CreateCommittedResource(
                    &def_heap,
                    D3D12_HEAP_FLAG_NONE,
                    &tex_desc,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut tex_opt,
                )
            }
            .map_err(|e| RenderError::D3d11(format!("D3D12 CPU NV12 tex creation failed: {e}")))?;
            let d12_tex = tex_opt
                .ok_or_else(|| RenderError::D3d11("CreateCommittedResource(tex) null".to_owned()))?;

            let mut footprints = [D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); 2];
            let mut num_rows = [0u32; 2];
            let mut total_bytes = 0u64;
            unsafe {
                self.device.GetCopyableFootprints(
                    &tex_desc,
                    0,
                    2,
                    0,
                    Some(footprints.as_mut_ptr()),
                    Some(num_rows.as_mut_ptr()),
                    None,
                    Some(&mut total_bytes),
                );
            }
            if total_bytes == 0 || total_bytes == u64::MAX {
                return Err(RenderError::D3d11(
                    "GetCopyableFootprints returned invalid size for NV12 texture".to_owned(),
                ));
            }

            let upload_desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Alignment: 0,
                Width: total_bytes,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_UNKNOWN,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: D3D12_RESOURCE_FLAG_NONE,
            };
            let up_heap = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_UPLOAD,
                CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
                MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
                CreationNodeMask: 1,
                VisibleNodeMask: 1,
            };
            let create_upload_buf = || -> Result<ID3D12Resource, RenderError> {
                let mut up_opt: Option<ID3D12Resource> = None;
                unsafe {
                    self.device.CreateCommittedResource(
                        &up_heap,
                        D3D12_HEAP_FLAG_NONE,
                        &upload_desc,
                        D3D12_RESOURCE_STATE_GENERIC_READ,
                        None,
                        &mut up_opt,
                    )
                }
                .map_err(|e| RenderError::D3d11(format!("D3D12 upload buffer creation failed: {e}")))?;
                up_opt.ok_or_else(|| RenderError::D3d11("CreateCommittedResource(up) null".to_owned()))
            };
            let upload_bufs = [create_upload_buf()?, create_upload_buf()?];

            self.create_nv12_srvs(&d12_tex, 2);
            self.cpu_nv12 = Some(CpuUploadNv12 {
                d12_tex,
                upload_bufs,
                footprints,
                num_rows,
                width: aw,
                height: ah,
                state: D3D12_RESOURCE_STATE_COPY_DEST,
            });
            Ok(())
        }

        fn upload_cpu_nv12(
            &mut self,
            frame: &DecodedNv12Frame,
            bb_idx: usize,
        ) -> Result<(u32, u32), RenderError> {
            let stride = frame.stride;
            let plane_h = frame.plane_height;
            let uv_h = plane_h.div_ceil(2);
            let need_w = frame
                .crop_x
                .checked_add(frame.width as usize)
                .ok_or_else(|| RenderError::InvalidGeometry("NV12 width overflow".to_owned()))?;
            let need_h = frame
                .crop_y
                .checked_add(frame.height as usize)
                .ok_or_else(|| RenderError::InvalidGeometry("NV12 height overflow".to_owned()))?;
            if frame.width == 0 || frame.height == 0 || stride < need_w || plane_h < need_h {
                return Err(RenderError::InvalidGeometry(
                    "NV12 stride/plane_height smaller than cropped frame".to_owned(),
                ));
            }
            let y_bytes = stride
                .checked_mul(plane_h)
                .ok_or_else(|| RenderError::InvalidGeometry("Y plane overflow".to_owned()))?;
            let uv_bytes = stride
                .checked_mul(uv_h)
                .ok_or_else(|| RenderError::InvalidGeometry("UV plane overflow".to_owned()))?;
            let total_needed = y_bytes
                .checked_add(uv_bytes)
                .ok_or_else(|| RenderError::InvalidGeometry("NV12 total overflow".to_owned()))?;
            if frame.nv12.len() < total_needed {
                return Err(RenderError::InvalidGeometry("truncated NV12 buffer".to_owned()));
            }

            let upload_w = u32::try_from(need_w)
                .map_err(|_| RenderError::InvalidGeometry("NV12 upload_w overflow".to_owned()))?;
            let upload_h = u32::try_from(need_h)
                .map_err(|_| RenderError::InvalidGeometry("NV12 upload_h overflow".to_owned()))?;
            self.ensure_cpu_nv12(upload_w, upload_h)?;

            let cpu = self
                .cpu_nv12
                .as_ref()
                .ok_or_else(|| RenderError::D3d11("cpu_nv12 missing".to_owned()))?;
            let upload_buf = &cpu.upload_bufs[bb_idx % BUFFER_COUNT];
            let mut mapped: *mut c_void = std::ptr::null_mut();
            let read_range = D3D12_RANGE { Begin: 0, End: 0 };
            unsafe { upload_buf.Map(0, Some(&read_range), Some(&mut mapped)) }
                .map_err(|e| RenderError::D3d11(format!("D3D12 upload_buf.Map failed: {e}")))?;
            if mapped.is_null() {
                unsafe { upload_buf.Unmap(0, None) };
                return Err(RenderError::D3d11("D3D12 upload_buf.Map returned null".to_owned()));
            }

            let dst_base = mapped.cast::<u8>();
            let tex_w = cpu.width as usize;
            let y_fp = &cpu.footprints[0];
            let y_dst_pitch = y_fp.Footprint.RowPitch as usize;
            let y_tex_rows = cpu.num_rows[0] as usize;
            let y_rows = y_tex_rows.min(need_h).min(plane_h);
            let y_copy_w = need_w.min(stride).min(y_dst_pitch);
            unsafe {
                let y_dst = dst_base.add(y_fp.Offset as usize);
                for r in 0..y_rows {
                    let row_dst = y_dst.add(r * y_dst_pitch);
                    std::ptr::copy_nonoverlapping(
                        frame.nv12.as_ptr().add(r * stride),
                        row_dst,
                        y_copy_w,
                    );
                    if y_copy_w > 0 && y_copy_w < tex_w.min(y_dst_pitch) {
                        let pad_val = *row_dst.add(y_copy_w - 1);
                        let pad_end = tex_w.min(y_dst_pitch);
                        std::ptr::write_bytes(row_dst.add(y_copy_w), pad_val, pad_end - y_copy_w);
                    }
                }
                if y_rows > 0 && y_rows < y_tex_rows {
                    let last_row = y_dst.add((y_rows - 1) * y_dst_pitch);
                    let row_span = tex_w.min(y_dst_pitch);
                    for r in y_rows..y_tex_rows {
                        std::ptr::copy_nonoverlapping(last_row, y_dst.add(r * y_dst_pitch), row_span);
                    }
                }

                let uv_fp = &cpu.footprints[1];
                let uv_dst_pitch = uv_fp.Footprint.RowPitch as usize;
                let uv_tex_rows = cpu.num_rows[1] as usize;
                let uv_rows = uv_tex_rows.min(need_h.div_ceil(2)).min(uv_h);
                let uv_copy_w = (need_w.div_ceil(2) * 2).min(stride).min(uv_dst_pitch);
                let uv_src = frame.nv12.as_ptr().add(y_bytes);
                let uv_dst = dst_base.add(uv_fp.Offset as usize);
                for r in 0..uv_rows {
                    let row_dst = uv_dst.add(r * uv_dst_pitch);
                    std::ptr::copy_nonoverlapping(
                        uv_src.add(r * stride),
                        row_dst,
                        uv_copy_w,
                    );
                    if uv_copy_w >= 2 && uv_copy_w < tex_w.min(uv_dst_pitch) {
                        let u_pad = *row_dst.add(uv_copy_w - 2);
                        let v_pad = *row_dst.add(uv_copy_w - 1);
                        let pad_end = tex_w.min(uv_dst_pitch);
                        let mut x = uv_copy_w;
                        while x + 1 < pad_end {
                            *row_dst.add(x) = u_pad;
                            *row_dst.add(x + 1) = v_pad;
                            x += 2;
                        }
                    }
                }
                if uv_rows > 0 && uv_rows < uv_tex_rows {
                    let last_row = uv_dst.add((uv_rows - 1) * uv_dst_pitch);
                    let row_span = tex_w.min(uv_dst_pitch);
                    for r in uv_rows..uv_tex_rows {
                        std::ptr::copy_nonoverlapping(
                            last_row,
                            uv_dst.add(r * uv_dst_pitch),
                            row_span,
                        );
                    }
                }
                upload_buf.Unmap(0, None);
            }
            Ok((cpu.width, cpu.height))
        }

        /// Renders an optional decoded frame (Zero-Copy D3D11 NV12 VRAM interop or CPU NV12)
        /// into `video_rect` on top of `#0B111E` letterbox clear color and presents via DX12.
        pub fn render(
            &mut self,
            frame: Option<&DecodedFrame>,
            video_rect: VideoRect,
            client_w: u32,
            client_h: u32,
        ) -> Result<(), RenderError> {
            let target_w = client_w.max(1);
            let target_h = client_h.max(1);
            if target_w != self.width
                || target_h != self.height
                || self.backbuffers.len() != BUFFER_COUNT
            {
                self.resize(target_w, target_h)?;
            }

            let bb_idx = (unsafe { self.swap_chain.GetCurrentBackBufferIndex() } as usize)
                % BUFFER_COUNT;
            self.wait_for_fence_value(self.frame_fence_values[bb_idx])?;

            // Prepare frame source (Zero-Copy D3D11->D3D12 copy OR CPU NV12 upload) BEFORE recording draw.
            // Tuple: (srv_slot, shader_constants [uv_bounds, inv_tex_dim], is_cpu_upload)
            let mut draw_spec: Option<(usize, [f32; 8], bool)> = None;
            let mut used_shared_fence_wait: Option<u64> = None;

            if let Some(frame) = frame {
                if clamp_video_rect(video_rect, self.width, self.height).is_some() {
                    match frame {
                        DecodedFrame::D3d11Nv12 {
                            texture,
                            subresource_idx,
                            width: fw,
                            height: fh,
                            crop_x,
                            crop_y,
                            ..
                        } => {
                            if *fw > 0 && *fh > 0 {
                                let tex_dev: ID3D11Device = unsafe { texture.GetDevice() }
                                    .map_err(|e| {
                                        RenderError::D3d11(format!(
                                            "D3D11 texture.GetDevice failed: {e}"
                                        ))
                                    })?;
                                if tex_dev != self.d11_device {
                                    return Err(RenderError::D3d11(
                                        "Zero-copy NV12 texture belongs to a different D3D11 device"
                                            .to_owned(),
                                    ));
                                }

                                let mut src_desc = D3D11_TEXTURE2D_DESC::default();
                                unsafe { texture.GetDesc(&mut src_desc) };
                                if src_desc.Format != DXGI_FORMAT_NV12 {
                                    return Err(RenderError::InvalidGeometry(format!(
                                        "unexpected zero-copy texture format: {:?}",
                                        src_desc.Format
                                    )));
                                }
                                let max_sub = src_desc
                                    .ArraySize
                                    .saturating_mul(src_desc.MipLevels.max(1));
                                if *subresource_idx >= max_sub {
                                    return Err(RenderError::InvalidGeometry(format!(
                                        "zero-copy subresource index {} out of bounds (max {})",
                                        subresource_idx, max_sub
                                    )));
                                }

                                let tex_w = src_desc.Width.max(2);
                                let tex_h = src_desc.Height.max(2);
                                self.ensure_shared_nv12(tex_w, tex_h)?;
                                let shared = self.shared_nv12.as_ref().ok_or_else(|| {
                                    RenderError::D3d11("shared_nv12 missing".to_owned())
                                })?;
                                // GPU-to-GPU VRAM copy on D3D11 interop context.
                                unsafe {
                                    self.d11_context.CopySubresourceRegion(
                                        &shared.d11_tex,
                                        0,
                                        0,
                                        0,
                                        0,
                                        texture,
                                        *subresource_idx,
                                        None,
                                    );
                                }
                                self.shared_fence_value =
                                    self.shared_fence_value.saturating_add(1);
                                let sig = self.shared_fence_value;
                                unsafe {
                                    self.d11_context4
                                        .Signal(&self.d11_shared_fence, sig)
                                        .map_err(|e| {
                                            RenderError::D3d11(format!(
                                                "D3D11 shared fence Signal failed: {e}"
                                            ))
                                        })?;
                                    // Flush D3D11 command buffer immediately so the GPU scheduler
                                    // executes the copy + signal BEFORE D3D12 queue.Wait (zero deadlock).
                                    self.d11_context.Flush();
                                }
                                used_shared_fence_wait = Some(sig);

                                let valid_w = src_desc.Width.min(shared.width);
                                let valid_h = src_desc.Height.min(shared.height);
                                let cx = u32::try_from(*crop_x).unwrap_or(0).min(valid_w);
                                let cy = u32::try_from(*crop_y).unwrap_or(0).min(valid_h);
                                let draw_w = (*fw).min(valid_w.saturating_sub(cx));
                                let draw_h = (*fh).min(valid_h.saturating_sub(cy));
                                if draw_w > 0 && draw_h > 0 {
                                    let inv_w = 1.0 / (shared.width as f32);
                                    let inv_h = 1.0 / (shared.height as f32);
                                    let constants = [
                                        (cx as f32) * inv_w,
                                        (cy as f32) * inv_h,
                                        (draw_w as f32) * inv_w,
                                        (draw_h as f32) * inv_h,
                                        inv_w,
                                        inv_h,
                                        0.0,
                                        0.0,
                                    ];
                                    draw_spec = Some((0, constants, false));
                                }
                            }
                        }
                        DecodedFrame::CpuNv12(nv12) => {
                            let (tex_w, tex_h) = self.upload_cpu_nv12(nv12, bb_idx)?;
                            let cx = u32::try_from(nv12.crop_x).unwrap_or(0).min(tex_w);
                            let cy = u32::try_from(nv12.crop_y).unwrap_or(0).min(tex_h);
                            let draw_w = nv12.width.min(tex_w.saturating_sub(cx));
                            let draw_h = nv12.height.min(tex_h.saturating_sub(cy));
                            if draw_w > 0 && draw_h > 0 {
                                let inv_w = 1.0 / (tex_w as f32);
                                let inv_h = 1.0 / (tex_h as f32);
                                let constants = [
                                    (cx as f32) * inv_w,
                                    (cy as f32) * inv_h,
                                    (draw_w as f32) * inv_w,
                                    (draw_h as f32) * inv_h,
                                    inv_w,
                                    inv_h,
                                    0.0,
                                    0.0,
                                ];
                                draw_spec = Some((2, constants, true));
                            }
                        }
                    }
                }
            }

            if let Some(sig) = used_shared_fence_wait {
                unsafe { self.queue.Wait(&self.d12_shared_fence, sig) }.map_err(|e| {
                    RenderError::D3d11(format!("D3D12 queue.Wait(shared_fence) failed: {e}"))
                })?;
            }

            unsafe {
                self.allocators[bb_idx]
                    .Reset()
                    .map_err(|e| RenderError::D3d11(format!("D3D12 Allocator.Reset failed: {e}")))?;
                self.cmd_list
                    .Reset(&self.allocators[bb_idx], Some(&self.pso_nv12))
                    .map_err(|e| RenderError::D3d11(format!("D3D12 CmdList.Reset failed: {e}")))?;
            }

            // If CPU NV12 upload occurred, issue GPU CopyTextureRegion for Plane 0 (Y) & Plane 1 (UV).
            if let Some((_, _, true)) = draw_spec {
                if let Some(ref mut cpu) = self.cpu_nv12 {
                    unsafe {
                        submit_transition_barrier(
                            &self.cmd_list,
                            &cpu.d12_tex,
                            cpu.state,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                        );
                        for plane in 0..2u32 {
                            let mut dst_loc = D3D12_TEXTURE_COPY_LOCATION {
                                pResource: ManuallyDrop::new(Some(cpu.d12_tex.clone())),
                                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                                    SubresourceIndex: plane,
                                },
                            };
                            let mut src_loc = D3D12_TEXTURE_COPY_LOCATION {
                                pResource: ManuallyDrop::new(Some(
                                    cpu.upload_bufs[bb_idx].clone(),
                                )),
                                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                                    PlacedFootprint: cpu.footprints[plane as usize],
                                },
                            };
                            self.cmd_list.CopyTextureRegion(
                                &dst_loc,
                                0,
                                0,
                                0,
                                &src_loc,
                                None,
                            );
                            let _ = ManuallyDrop::take(&mut dst_loc.pResource);
                            let _ = ManuallyDrop::take(&mut src_loc.pResource);
                        }
                        submit_transition_barrier(
                            &self.cmd_list,
                            &cpu.d12_tex,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        );
                    }
                    cpu.state = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;
                }
            }

            let shared_d12_for_draw = if matches!(draw_spec, Some((0, _, false))) {
                self.shared_nv12.as_ref().map(|s| s.d12_res.clone())
            } else {
                None
            };

            let bb = self.backbuffers[bb_idx].clone();
            let rtv_base = unsafe { self.rtv_heap.GetCPUDescriptorHandleForHeapStart() };
            let rtv_handle = D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: rtv_base.ptr + bb_idx * (self.rtv_stride as usize),
            };

            unsafe {
                if let Some(ref shared_res) = shared_d12_for_draw {
                    submit_transition_barrier(
                        &self.cmd_list,
                        shared_res,
                        D3D12_RESOURCE_STATE_COMMON,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                    );
                }

                submit_transition_barrier(
                    &self.cmd_list,
                    &bb,
                    D3D12_RESOURCE_STATE_PRESENT,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                );
                self.cmd_list.OMSetRenderTargets(1, Some(&rtv_handle), false, None);
                self.cmd_list.ClearRenderTargetView(rtv_handle, &VELOX_BG_RGBA, None);

                if let (Some((srv_slot, constants, _)), Some((l, t, r, b))) = (
                    draw_spec,
                    clamp_video_rect(video_rect, self.width, self.height),
                ) {
                    let vp = D3D12_VIEWPORT {
                        TopLeftX: l as f32,
                        TopLeftY: t as f32,
                        Width: (r - l) as f32,
                        Height: (b - t) as f32,
                        MinDepth: 0.0,
                        MaxDepth: 1.0,
                    };
                    let scissor = RECT {
                        left: l,
                        top: t,
                        right: r,
                        bottom: b,
                    };
                    self.cmd_list.RSSetViewports(&[vp]);
                    self.cmd_list.RSSetScissorRects(&[scissor]);
                    self.cmd_list.SetGraphicsRootSignature(&self.root_sig);
                    self.cmd_list.SetDescriptorHeaps(&[Some(self.srv_heap.clone())]);
                    self.cmd_list.SetGraphicsRoot32BitConstants(
                        0,
                        8,
                        constants.as_ptr().cast(),
                        0,
                    );
                    let mut gpu_handle = self.srv_heap.GetGPUDescriptorHandleForHeapStart();
                    gpu_handle.ptr += (srv_slot as u64) * u64::from(self.srv_stride);
                    self.cmd_list.SetGraphicsRootDescriptorTable(1, gpu_handle);
                    self.cmd_list
                        .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                    self.cmd_list.DrawInstanced(3, 1, 0, 0);
                }

                if let Some(ref shared_res) = shared_d12_for_draw {
                    submit_transition_barrier(
                        &self.cmd_list,
                        shared_res,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        D3D12_RESOURCE_STATE_COMMON,
                    );
                }

                submit_transition_barrier(
                    &self.cmd_list,
                    &bb,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_PRESENT,
                );
                self.cmd_list
                    .Close()
                    .map_err(|e| RenderError::D3d11(format!("D3D12 CmdList.Close failed: {e}")))?;

                // Pace frame submission right before Execute+Present (capped at <= 8ms for 120 FPS
                // Ultra120 pacing so an occluded/minimized window never stalls the Win32 message pump).
                const FRAME_LATENCY_WAIT_MS: u32 = 8;
                if let Some(ref waitable) = self.frame_latency_waitable {
                    let _ = WaitForSingleObjectEx(waitable.raw(), FRAME_LATENCY_WAIT_MS, false);
                }

                let cmd_list_base: windows::Win32::Graphics::Direct3D12::ID3D12CommandList =
                    self.cmd_list.cast().map_err(|e| {
                        RenderError::D3d11(format!("ID3D12CommandList cast failed: {e}"))
                    })?;
                self.queue.ExecuteCommandLists(&[Some(cmd_list_base)]);
            }

            // Signal back to D3D11 interop context so the next NV12 copy never races this draw.
            if used_shared_fence_wait.is_some() {
                self.shared_fence_value = self.shared_fence_value.saturating_add(1);
                let done_sig = self.shared_fence_value;
                unsafe {
                    self.queue
                        .Signal(&self.d12_shared_fence, done_sig)
                        .map_err(|e| {
                            RenderError::D3d11(format!("D3D12 shared fence Signal failed: {e}"))
                        })?;
                    self.d11_context4
                        .Wait(&self.d11_shared_fence, done_sig)
                        .map_err(|e| {
                            RenderError::D3d11(format!("D3D11 shared fence Wait failed: {e}"))
                        })?;
                }
            }

            let (sync_interval, present_flags) = if self.vsync {
                (1u32, DXGI_PRESENT(0))
            } else if self.allow_tearing {
                (0u32, DXGI_PRESENT_ALLOW_TEARING)
            } else {
                (0u32, DXGI_PRESENT(0))
            };
            let mut hr = unsafe { self.swap_chain.Present(sync_interval, present_flags) };
            // Defensive fallback matching D3D11 renderer: if ALLOW_TEARING is rejected on this
            // display state (e.g. RDP, hybrid GPU, exclusive fullscreen), disable tearing & retry.
            if hr == DXGI_ERROR_INVALID_CALL && !self.vsync && self.allow_tearing {
                self.allow_tearing = false;
                hr = unsafe { self.swap_chain.Present(0, DXGI_PRESENT(0)) };
            }
            if hr.is_err() {
                if hr == DXGI_ERROR_DEVICE_REMOVED
                    || hr == DXGI_ERROR_DEVICE_RESET
                    || hr == DXGI_ERROR_INVALID_CALL
                {
                    return Err(RenderError::DeviceLost(hr.0 as u32));
                }
                return Err(RenderError::D3d11(format!(
                    "D3D12 SwapChain::Present failed (0x{:08x})",
                    hr.0 as u32
                )));
            }

            self.fence_value = self.fence_value.saturating_add(1);
            let cur_sig = self.fence_value;
            unsafe { self.queue.Signal(&self.fence, cur_sig) }
                .map_err(|e| RenderError::D3d11(format!("D3D12 queue.Signal failed: {e}")))?;
            self.frame_fence_values[bb_idx] = cur_sig;

            Ok(())
        }
    }

    impl Drop for D3d12VideoRenderer {
        fn drop(&mut self) {
            unsafe {
                self.d11_context.ClearState();
                self.d11_context.Flush();
            }
            let _ = self.wait_for_gpu();
            self.shared_nv12 = None;
            self.cpu_nv12 = None;
            self.backbuffers.clear();
        }
    }

    fn create_nv12_pipeline(
        device: &ID3D12Device,
    ) -> Result<(ID3D12RootSignature, ID3D12PipelineState), RenderError> {
        let vs_blob = compile_hlsl(s!("vs_main"), s!("vs_5_0"))?;
        let ps_blob = compile_hlsl(s!("ps_main"), s!("ps_5_0"))?;

        let srv_range = D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 2,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 0,
        };
        let params = [
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    Constants: D3D12_ROOT_CONSTANTS {
                        ShaderRegister: 0,
                        RegisterSpace: 0,
                        Num32BitValues: 8,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            },
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                        NumDescriptorRanges: 1,
                        pDescriptorRanges: &srv_range,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            },
        ];
        let static_sampler = D3D12_STATIC_SAMPLER_DESC {
            Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            MipLODBias: 0.0,
            MaxAnisotropy: 1,
            ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
            BorderColor: D3D12_STATIC_BORDER_COLOR_OPAQUE_BLACK,
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
            ShaderRegister: 0,
            RegisterSpace: 0,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
        };
        let rs_desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 1,
            pStaticSamplers: &static_sampler,
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        let mut sig_blob: Option<ID3DBlob> = None;
        unsafe { D3D12SerializeRootSignature(&rs_desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut sig_blob, None) }
            .map_err(|e| RenderError::D3d11(format!("D3D12SerializeRootSignature failed: {e}")))?;
        let sig_blob = sig_blob
            .ok_or_else(|| RenderError::D3d11("D3D12SerializeRootSignature returned null".to_owned()))?;
        let root_sig: ID3D12RootSignature = unsafe {
            let slice = std::slice::from_raw_parts(
                sig_blob.GetBufferPointer().cast::<u8>(),
                sig_blob.GetBufferSize(),
            );
            device.CreateRootSignature(0, slice)
        }
        .map_err(|e| RenderError::D3d11(format!("CreateRootSignature failed: {e}")))?;

        let mut rt_blends = [D3D12_RENDER_TARGET_BLEND_DESC::default(); 8];
        rt_blends[0] = D3D12_RENDER_TARGET_BLEND_DESC {
            RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
            ..Default::default()
        };
        let mut rtv_formats = [DXGI_FORMAT_UNKNOWN; 8];
        rtv_formats[0] = DXGI_FORMAT_B8G8R8A8_UNORM;

        let pso_desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: ManuallyDrop::new(Some(root_sig.clone())),
            VS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: unsafe { vs_blob.GetBufferPointer() },
                BytecodeLength: unsafe { vs_blob.GetBufferSize() },
            },
            PS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: unsafe { ps_blob.GetBufferPointer() },
                BytecodeLength: unsafe { ps_blob.GetBufferSize() },
            },
            BlendState: D3D12_BLEND_DESC {
                AlphaToCoverageEnable: BOOL(0),
                IndependentBlendEnable: BOOL(0),
                RenderTarget: rt_blends,
            },
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                DepthClipEnable: BOOL(1),
                ..Default::default()
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            RTVFormats: rtv_formats,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            ..Default::default()
        };
        let mut pso_desc = pso_desc;
        let pso_res = unsafe { device.CreateGraphicsPipelineState(&pso_desc) };
        // Explicitly release the cloned COM root signature held inside `ManuallyDrop`.
        unsafe {
            let _ = ManuallyDrop::take(&mut pso_desc.pRootSignature);
        }
        let pso = pso_res
            .map_err(|e| RenderError::D3d11(format!("CreateGraphicsPipelineState failed: {e}")))?;

        Ok((root_sig, pso))
    }

    #[allow(clippy::type_complexity)]
    fn create_d11_interop(
        d12_device: &ID3D12Device,
        adapter: Option<&IDXGIAdapter1>,
    ) -> Result<
        (
            ID3D11Device,
            ID3D11DeviceContext,
            ID3D11DeviceContext4,
            ID3D11Fence,
            ID3D12Fence,
        ),
        RenderError,
    > {
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
        let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        let mut dev_opt: Option<ID3D11Device> = None;
        let mut ctx_opt: Option<ID3D11DeviceContext> = None;

        let res = if let Some(ad) = adapter {
            unsafe {
                D3D11CreateDevice(
                    ad,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE::default(),
                    flags,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut dev_opt),
                    None,
                    Some(&mut ctx_opt),
                )
            }
        } else {
            unsafe {
                D3D11CreateDevice(
                    None,
                    windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE,
                    HMODULE::default(),
                    flags,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut dev_opt),
                    None,
                    Some(&mut ctx_opt),
                )
            }
        };
        res.map_err(|e| RenderError::D3d11(format!("D3D11 interop device failed: {e}")))?;
        let d11_dev = dev_opt
            .ok_or_else(|| RenderError::D3d11("D3D11 interop returned null device".to_owned()))?;
        let d11_ctx = ctx_opt
            .ok_or_else(|| RenderError::D3d11("D3D11 interop returned null context".to_owned()))?;

        if let Ok(mt) = d11_dev
            .cast::<ID3D11Multithread>()
            .or_else(|_| d11_ctx.cast::<ID3D11Multithread>())
        {
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }

        // Cross-API shared fence is MANDATORY for race-free GPU-to-GPU D3D11 -> D3D12 interop.
        // If unavailable on this driver/OS, fail init so `VideoRenderer` falls back cleanly to DX11.
        let dev5: ID3D11Device5 = d11_dev
            .cast()
            .map_err(|e| RenderError::D3d11(format!("ID3D11Device5 unavailable for DX12 interop: {e}")))?;
        let ctx4: ID3D11DeviceContext4 = d11_ctx.cast().map_err(|e| {
            RenderError::D3d11(format!("ID3D11DeviceContext4 unavailable for DX12 interop: {e}"))
        })?;
        let mut f11_opt: Option<ID3D11Fence> = None;
        unsafe { dev5.CreateFence(0, D3D11_FENCE_FLAG_SHARED, &mut f11_opt) }
            .map_err(|e| RenderError::D3d11(format!("D3D11 CreateFence(SHARED) failed: {e}")))?;
        let f11 = f11_opt
            .ok_or_else(|| RenderError::D3d11("D3D11 CreateFence returned null".to_owned()))?;
        let fh_raw = unsafe { f11.CreateSharedHandle(None, GENERIC_ALL.0, PCWSTR::null()) }
            .map_err(|e| RenderError::D3d11(format!("D3D11Fence CreateSharedHandle failed: {e}")))?;
        let fh = WinHandleGuard::new(fh_raw)
            .ok_or_else(|| RenderError::D3d11("D3D11Fence shared handle null".to_owned()))?;
        let mut f12_opt: Option<ID3D12Fence> = None;
        unsafe { d12_device.OpenSharedHandle(fh.raw(), &mut f12_opt) }
            .map_err(|e| RenderError::D3d11(format!("D3D12 OpenSharedHandle(fence) failed: {e}")))?;
        let f12 = f12_opt
            .ok_or_else(|| RenderError::D3d11("D3D12 OpenSharedHandle(fence) null".to_owned()))?;

        Ok((d11_dev, d11_ctx, ctx4, f11, f12))
    }

    /// Unified hardware video renderer switching seamlessly between DirectX 11 and DirectX 12.
    pub enum VideoRenderer {
        D3d11(Box<D3d11VideoRenderer>),
        D3d12(Box<D3d12VideoRenderer>),
    }

    impl VideoRenderer {
        pub fn new(
            preferred: GraphicsEngine,
            hwnd: HWND,
            client_w: u32,
            client_h: u32,
        ) -> Result<Self, RenderError> {
            match preferred {
                GraphicsEngine::DirectX12 => match D3d12VideoRenderer::new(hwnd, client_w, client_h)
                {
                    Ok(r12) => Ok(Self::D3d12(Box::new(r12))),
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            "DirectX 12 renderer unavailable; falling back automatically to DirectX 11"
                        );
                        D3d11VideoRenderer::new(hwnd, client_w, client_h)
                            .map(|r| Self::D3d11(Box::new(r)))
                    }
                },
                GraphicsEngine::DirectX11 => D3d11VideoRenderer::new(hwnd, client_w, client_h)
                    .map(|r| Self::D3d11(Box::new(r))),
            }
        }

        pub fn engine(&self) -> GraphicsEngine {
            match self {
                Self::D3d11(_) => GraphicsEngine::DirectX11,
                Self::D3d12(_) => GraphicsEngine::DirectX12,
            }
        }

        pub fn d3d11_device(&self) -> &ID3D11Device {
            match self {
                Self::D3d11(r) => r.d3d11_device(),
                Self::D3d12(r) => r.d3d11_device(),
            }
        }

        pub fn set_vsync(&mut self, enabled: bool) {
            match self {
                Self::D3d11(r) => r.set_vsync(enabled),
                Self::D3d12(r) => r.set_vsync(enabled),
            }
        }

        pub fn render(
            &mut self,
            frame: Option<&DecodedFrame>,
            video_rect: VideoRect,
            client_w: u32,
            client_h: u32,
        ) -> Result<(), RenderError> {
            match self {
                Self::D3d11(r) => r.render(frame, video_rect, client_w, client_h),
                Self::D3d12(r) => r.render(frame, video_rect, client_w, client_h),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::core::w;
        use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, UnregisterClassW,
            WINDOW_EX_STYLE, WNDCLASSW, WS_OVERLAPPEDWINDOW,
        };

        unsafe extern "system" fn smoke_wnd_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        fn is_headless_or_unsupported_d3d12_error(err: &RenderError) -> bool {
            let lower = err.to_string().to_ascii_lowercase();
            // Never mask genuine shader/pipeline regressions even on CI runners.
            if lower.contains("hlsl compile failed")
                || lower.contains("root signature")
                || lower.contains("pipeline state")
            {
                return false;
            }
            std::env::var_os("CI").is_some()
                || lower.contains("0x887a0004")
                || lower.contains("dxgi_error_unsupported")
                || lower.contains("0x887a0002")
                || lower.contains("dxgi_error_not_found")
                || lower.contains("not supported")
        }

        #[test]
        fn d3d12_renderer_initializes_and_renders_nv12_frame_on_real_gpu() {
            let hinst = unsafe { GetModuleHandleW(PCWSTR::null()) }.expect("GetModuleHandleW");
            let class_name = w!("VeloxD3d12SmokeTestWnd");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(smoke_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: class_name,
                ..Default::default()
            };
            unsafe {
                let _ = RegisterClassW(&wc);
            }
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class_name,
                    w!("Velox DX12 Smoke"),
                    WS_OVERLAPPEDWINDOW,
                    0,
                    0,
                    320,
                    180,
                    HWND::default(),
                    None,
                    hinst,
                    None,
                )
            }
            .expect("CreateWindowExW");

            let mut r12 = match D3d12VideoRenderer::new(hwnd, 320, 180) {
                Ok(renderer) => renderer,
                Err(err) => {
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                        let _ = UnregisterClassW(class_name, hinst);
                    }
                    if is_headless_or_unsupported_d3d12_error(&err) {
                        eprintln!(
                            "skipping real-GPU DX12 smoke test on headless/unsupported adapter: {err}"
                        );
                        return;
                    }
                    panic!("D3D12 renderer must initialize cleanly on DX12 GPU: {err}");
                }
            };
            // 1. Exercise CpuNv12 with odd dimensions (padding replication + double-buffered upload).
            let nv12 = DecodedNv12Frame {
                width: 63,
                height: 63,
                stride: 64,
                plane_height: 64,
                crop_x: 0,
                crop_y: 0,
                decode_us: 400,
                nv12: vec![128u8; 64 * 64 + 64 * 32],
            };
            let cpu_frame = DecodedFrame::CpuNv12(nv12);
            let vr = VideoRect {
                x: 0,
                y: 0,
                width: 320,
                height: 180,
            };
            r12.render(Some(&cpu_frame), vr, 320, 180)
                .expect("D3D12 render CpuNv12 frame 1");
            r12.render(Some(&cpu_frame), vr, 320, 180)
                .expect("D3D12 render CpuNv12 frame 2");

            // 2. Exercise REAL GPU-to-GPU Zero-Copy `DecodedFrame::D3d11Nv12` (1920x1080 cropped
            //    inside a 1920x1088 macroblock-aligned texture) across multiple frames to prove
            //    zero deadlock on shared fence + Flush + COMMON<->PSR barriers!
            let zc_desc = D3D11_TEXTURE2D_DESC {
                Width: 1920,
                Height: 1088,
                MipLevels: 1,
                ArraySize: 2,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut zc_tex_opt: Option<ID3D11Texture2D> = None;
            unsafe {
                r12.d3d11_device()
                    .CreateTexture2D(&zc_desc, None, Some(&mut zc_tex_opt))
            }
            .expect("CreateTexture2D NV12 zero-copy test texture");
            let mf_sample = unsafe { windows::Win32::Media::MediaFoundation::MFCreateSample() }
                .expect("MFCreateSample");
            let zc_frame = DecodedFrame::D3d11Nv12 {
                texture: zc_tex_opt.expect("zc_tex non-null"),
                subresource_idx: 1,
                width: 1920,
                height: 1080,
                crop_x: 0,
                crop_y: 0,
                decode_us: 250,
                device_generation: 1,
                _sample: mf_sample,
            };
            let t0 = Instant::now();
            for _ in 0..4 {
                r12.render(Some(&zc_frame), vr, 320, 180)
                    .expect("D3D12 Zero-Copy D3d11Nv12 render must succeed without stall");
            }
            assert!(
                t0.elapsed() < Duration::from_millis(1_500),
                "4 Zero-Copy DX12 frames took {:?} — possible shared-fence Flush deadlock!",
                t0.elapsed()
            );

            // 3. Resize + present both Zero-Copy and CpuNv12.
            r12.set_vsync(false);
            r12.resize(640, 360).expect("D3D12 resize");
            let vr2 = VideoRect {
                x: 0,
                y: 0,
                width: 640,
                height: 360,
            };
            r12.render(Some(&zc_frame), vr2, 640, 360)
                .expect("D3D12 Zero-Copy render after resize");
            r12.render(Some(&cpu_frame), vr2, 640, 360)
                .expect("D3D12 CpuNv12 render after resize");
            drop(r12);

            unsafe {
                let _ = DestroyWindow(hwnd);
                let _ = UnregisterClassW(class_name, hinst);
            }
        }
    }
}
