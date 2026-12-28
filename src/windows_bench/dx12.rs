use super::{
    Backend,
    win::{self, Adapter, Output, Window},
};
use anyhow::{Result, ensure};
use renderpathbench::{Actual, Api, Color, Config, Present, SdrFormat, Times, Workload};
use std::mem::ManuallyDrop;
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            Direct3D::*,
            Direct3D12::*,
            Dxgi::{Common::*, *},
        },
        System::Threading::*,
    },
    core::Interface,
};

struct Slot {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    queue_list: ID3D12CommandList,
    fence: u64,
}
pub struct Dx12 {
    pub(super) actual: Actual,
    pub(super) device: ID3D12Device,
    queue: ID3D12CommandQueue,
    chain: IDXGISwapChain3,
    buffers: Vec<ID3D12Resource>,
    _heap: ID3D12DescriptorHeap,
    rtvs: Vec<D3D12_CPU_DESCRIPTOR_HANDLE>,
    slots: Vec<Slot>,
    fence: ID3D12Fence,
    event: HANDLE,
    waitable: Option<HANDLE>,
    next_fence: u64,
    sync: u32,
    flags: DXGI_PRESENT,
    pipeline: Option<(ID3D12RootSignature, ID3D12PipelineState)>,
    draw_calls: u32,
    viewport: D3D12_VIEWPORT,
    scissor: RECT,
}
impl Dx12 {
    pub fn new(c: &Config, w: &Window, a: &Adapter, o: &Output) -> Result<Self> {
        unsafe {
            let factory: IDXGIFactory6 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(&a.native, D3D_FEATURE_LEVEL_11_0, &mut device)?;
            let device =
                device.ok_or_else(|| anyhow::anyhow!("D3D12CreateDevice returned no device"))?;
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })?;
            let (format, color) = match c.color {
                Color::Sdr => (
                    match c.sdr_format {
                        SdrFormat::Bgra8 => DXGI_FORMAT_B8G8R8A8_UNORM,
                        SdrFormat::Rgba8 => DXGI_FORMAT_R8G8B8A8_UNORM,
                    },
                    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                ),
                Color::Hdr10 => (
                    DXGI_FORMAT_R10G10B10A2_UNORM,
                    DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
                ),
                Color::Scrgb => (
                    DXGI_FORMAT_R16G16B16A16_FLOAT,
                    DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709,
                ),
            };
            let mut swap_flags = DXGI_SWAP_CHAIN_FLAG(0);
            let immediate = c.present == Present::Immediate;
            if immediate {
                let mut supported = BOOL(0);
                factory.CheckFeatureSupport(
                    DXGI_FEATURE_PRESENT_ALLOW_TEARING,
                    &mut supported as *mut _ as *mut _,
                    std::mem::size_of::<BOOL>() as u32,
                )?;
                ensure!(supported.as_bool(), "DXGI tearing not supported");
                swap_flags |= DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING;
            }
            if c.waitable {
                swap_flags |= DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;
            }
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w.width,
                Height: w.height,
                Format: format,
                Stereo: BOOL(0),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: c.buffers,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: swap_flags.0 as u32,
            };
            let chain: IDXGISwapChain3 = factory
                .CreateSwapChainForHwnd(&queue, w.hwnd, &desc, None, None)?
                .cast()?;
            factory.MakeWindowAssociation(w.hwnd, DXGI_MWA_NO_ALT_ENTER)?;
            ensure!(
                chain.CheckColorSpaceSupport(color)?
                    & DXGI_SWAP_CHAIN_COLOR_SPACE_SUPPORT_FLAG_PRESENT.0 as u32
                    != 0,
                "DXGI requested color space unsupported"
            );
            chain.SetColorSpace1(color)?;
            let waitable = if c.waitable {
                chain.SetMaximumFrameLatency(c.frames_in_flight)?;
                let h = chain.GetFrameLatencyWaitableObject();
                ensure!(!h.is_invalid(), "DXGI waitable handle missing");
                Some(h)
            } else {
                None
            };
            let heap: ID3D12DescriptorHeap =
                device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: c.buffers,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                    NodeMask: 0,
                })?;
            let stride =
                device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
            let start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
            let mut buffers = Vec::with_capacity(c.buffers as usize);
            let mut rtvs = Vec::with_capacity(c.buffers as usize);
            for i in 0..c.buffers {
                let r: ID3D12Resource = chain.GetBuffer(i)?;
                let h = D3D12_CPU_DESCRIPTOR_HANDLE {
                    ptr: start + stride * i as usize,
                };
                device.CreateRenderTargetView(&r, None, h);
                buffers.push(r);
                rtvs.push(h);
            }
            let mut slots = Vec::new();
            for _ in 0..c.frames_in_flight {
                let allocator: ID3D12CommandAllocator =
                    device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
                let list: ID3D12GraphicsCommandList = device.CreateCommandList(
                    0,
                    D3D12_COMMAND_LIST_TYPE_DIRECT,
                    &allocator,
                    None,
                )?;
                list.Close()?;
                let queue_list = list.cast()?;
                slots.push(Slot {
                    allocator,
                    list,
                    queue_list,
                    fence: 0,
                });
            }
            let pipeline = if c.workload == Workload::Clear || c.api == Api::VulkanDxgiCopy {
                None
            } else {
                Some(make_pipeline(&device, format)?)
            };
            let viewport = D3D12_VIEWPORT {
                TopLeftX: 0.,
                TopLeftY: 0.,
                Width: w.width as f32,
                Height: w.height as f32,
                MinDepth: 0.,
                MaxDepth: 1.,
            };
            let scissor = if c.workload == Workload::Draws {
                RECT {
                    left: 32,
                    top: 0,
                    right: 64.min(w.width) as i32,
                    bottom: 32.min(w.height) as i32,
                }
            } else {
                RECT {
                    left: 32,
                    top: 0,
                    right: w.width as i32,
                    bottom: w.height as i32,
                }
            };
            let fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            let event = CreateEventW(None, false, false, None)?;
            let actual = Actual {
                backend: c.api,
                adapter: a.name.clone(),
                adapter_luid: a.luid.clone(),
                driver: "DXGI; record installed Windows display driver via Run-Matrix.ps1".into(),
                present_request: c.present,
                swapchain_format: format!("{:?}", format),
                color_space: format!("{:?}", color),
                output_color_space: o.color_space.clone(),
                desktop_bits_per_color: o.bits,
                nominal_refresh_hz: o.refresh,
                output: o.name.clone(),
                output_adapter_luid: o.adapter_luid.clone(),
                width: w.width,
                height: w.height,
                buffer_count: chain.GetDesc1()?.BufferCount,
                frames_in_flight: c.frames_in_flight,
                waitable: c.waitable,
            };
            Ok(Self {
                actual,
                device,
                queue,
                chain,
                buffers,
                _heap: heap,
                rtvs,
                slots,
                fence,
                event,
                waitable,
                next_fence: 1,
                sync: if immediate { 0 } else { 1 },
                flags: if immediate {
                    DXGI_PRESENT_ALLOW_TEARING
                } else {
                    DXGI_PRESENT(0)
                },
                pipeline,
                draw_calls: c.draw_calls,
                viewport,
                scissor,
            })
        }
    }
    fn wait_fence(&self, value: u64) -> Result<()> {
        unsafe {
            let completed = self.fence.GetCompletedValue();
            ensure!(completed != u64::MAX, "D3D12 device removed");
            if completed < value {
                self.fence.SetEventOnCompletion(value, self.event)?;
                ensure!(
                    WaitForSingleObject(self.event, 5000) == WAIT_OBJECT_0,
                    "D3D12 fence timeout/device failure"
                );
            }
            Ok(())
        }
    }
}
fn transition(
    list: &ID3D12GraphicsCommandList,
    res: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) {
    unsafe {
        let mut barrier = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: ManuallyDrop::new(Some(res.clone())),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: before,
                    StateAfter: after,
                }),
            },
        };
        list.ResourceBarrier(std::slice::from_ref(&barrier));
        // The generated FFI union does not own or release COM refs.
        let t = ManuallyDrop::take(&mut barrier.Anonymous.Transition);
        let mut resource = t.pResource;
        ManuallyDrop::drop(&mut resource);
    }
}
impl Backend for Dx12 {
    fn actual(&self) -> &Actual {
        &self.actual
    }
    fn prepare(&mut self, frame: u64) -> Result<renderpathbench::PrepareTimes> {
        let start = win::qpc();
        self.wait_fence(self.slots[frame as usize % self.slots.len()].fence)?;
        let fence = win::qpc() - start;
        let mut waitable = None;
        if let Some(h) = self.waitable {
            let start = win::qpc();
            unsafe {
                ensure!(
                    WaitForSingleObject(h, 5000) == WAIT_OBJECT_0,
                    "DXGI frame latency wait timeout"
                );
            }
            waitable = Some(win::qpc() - start);
        }
        Ok(renderpathbench::PrepareTimes { gpu_fence_wait_ticks: Some(fence), image_acquire_ticks: None, dxgi_waitable_ticks: waitable })
    }
    fn draw_present(&mut self, frame: u64, color: [f32; 4], overlay: Option<&renderpathbench::Overlay>) -> Result<Times> {
        unsafe {
            let lookup_start = win::qpc();
            let i = self.chain.GetCurrentBackBufferIndex() as usize;
            let lookup_ticks = win::qpc() - lookup_start;
            let count = self.slots.len();
            let slot = &mut self.slots[frame as usize % count];
            slot.allocator.Reset()?;
            slot.list.Reset(&slot.allocator, None)?;
            transition(
                &slot.list,
                &self.buffers[i],
                D3D12_RESOURCE_STATE_PRESENT,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
            );
            slot.list.ClearRenderTargetView(self.rtvs[i], &color, None);
            if let Some((root, pso)) = &self.pipeline {
                slot.list.SetGraphicsRootSignature(root);
                slot.list.SetPipelineState(pso);
                slot.list
                    .OMSetRenderTargets(1, Some(&self.rtvs[i]), false, None);
                slot.list.RSSetViewports(&[self.viewport]);
                slot.list.RSSetScissorRects(&[self.scissor]);
                slot.list
                    .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                for _ in 0..self.draw_calls {
                    slot.list.DrawInstanced(3, 1, 0, 0)
                }
            }
            if let Some(o)=overlay {
                // Render the diagnostic cursor first and the capture strip last.
                for (group,rgba) in [(&o.crosshair,&o.cursor_color),(&o.dark,&o.dark_color),(&o.light,&o.light_color)] {
                    if !group.is_empty() {
                        let mut rects=[RECT::default();renderpathbench::MARKER_CELLS];
                        for (r,src) in rects.iter_mut().zip(group) {
                            *r=RECT{left:src.left,top:src.top,right:src.right,bottom:src.bottom};
                        }
                        slot.list.ClearRenderTargetView(self.rtvs[i],rgba,Some(&rects[..group.len()]));
                    }
                }
            }
            transition(
                &slot.list,
                &self.buffers[i],
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12_RESOURCE_STATE_PRESENT,
            );
            slot.list.Close()?;
            let submit = win::qpc();
            self.queue
                .ExecuteCommandLists(&[Some(slot.queue_list.clone())]);
            // Place retirement marker on queue before Present, not a CPU wait.
            let value = self.next_fence;
            self.queue.Signal(&self.fence, value)?;
            slot.fence = value;
            self.next_fence += 1;
            let present_start = win::qpc();
            let result = self.chain.Present(self.sync, self.flags);
            let present_end = win::qpc();
            ensure!(
                result == windows::core::HRESULT(0),
                "DXGI Present did not return S_OK: {result:?}"
            );
            Ok(Times {
                submit,
                present_start,
                present_end,
                dxgi_index_lookup_ticks: Some(lookup_ticks),
            })
        }
    }
    fn finish(&mut self) -> Result<()> {
        self.wait_fence(self.next_fence - 1)
    }
}
impl Drop for Dx12 {
    fn drop(&mut self) {
        let _ = self.finish();
        unsafe {
            let _ = CloseHandle(self.event);
            if let Some(h) = self.waitable {
                let _ = CloseHandle(h);
            }
        }
    }
}

fn make_pipeline(
    device: &ID3D12Device,
    format: DXGI_FORMAT,
) -> Result<(ID3D12RootSignature, ID3D12PipelineState)> {
    unsafe {
        let mut signature: Option<ID3DBlob> = None;
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            Flags: D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
            ..Default::default()
        };
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut signature, None)?;
        let signature = signature.ok_or_else(|| anyhow::anyhow!("root signature missing"))?;
        let bytes = std::slice::from_raw_parts(
            signature.GetBufferPointer() as *const u8,
            signature.GetBufferSize(),
        );
        let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
        let code = |bytes: &[u8]| D3D12_SHADER_BYTECODE {
            pShaderBytecode: bytes.as_ptr().cast(),
            BytecodeLength: bytes.len(),
        };
        let blend = D3D12_RENDER_TARGET_BLEND_DESC {
            BlendEnable: BOOL(1),
            LogicOpEnable: BOOL(0),
            SrcBlend: D3D12_BLEND_SRC_ALPHA,
            DestBlend: D3D12_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ONE,
            DestBlendAlpha: D3D12_BLEND_ZERO,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            LogicOp: D3D12_LOGIC_OP_NOOP,
            RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let mut formats = [DXGI_FORMAT_UNKNOWN; 8];
        formats[0] = format;
        let op = D3D12_DEPTH_STENCILOP_DESC {
            StencilFailOp: D3D12_STENCIL_OP_KEEP,
            StencilDepthFailOp: D3D12_STENCIL_OP_KEEP,
            StencilPassOp: D3D12_STENCIL_OP_KEEP,
            StencilFunc: D3D12_COMPARISON_FUNC_ALWAYS,
        };
        let mut pd = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: ManuallyDrop::new(Some(root.clone())),
            VS: code(include_bytes!("../../shaders/workload.vs.dxil")),
            PS: code(include_bytes!("../../shaders/workload.ps.dxil")),
            BlendState: D3D12_BLEND_DESC {
                AlphaToCoverageEnable: BOOL(0),
                IndependentBlendEnable: BOOL(0),
                RenderTarget: [blend; 8],
            },
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                DepthClipEnable: BOOL(1),
                ConservativeRaster: D3D12_CONSERVATIVE_RASTERIZATION_MODE_OFF,
                ..Default::default()
            },
            DepthStencilState: D3D12_DEPTH_STENCIL_DESC {
                DepthEnable: BOOL(0),
                DepthWriteMask: D3D12_DEPTH_WRITE_MASK_ZERO,
                DepthFunc: D3D12_COMPARISON_FUNC_ALWAYS,
                StencilEnable: BOOL(0),
                StencilReadMask: 255,
                StencilWriteMask: 255,
                FrontFace: op,
                BackFace: op,
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            RTVFormats: formats,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            ..Default::default()
        };
        let result = device.CreateGraphicsPipelineState(&pd);
        ManuallyDrop::drop(&mut pd.pRootSignature);
        Ok((root, result?))
    }
}

/// Explicit full-frame GPU copy from an externally shared D3D12 texture, then flip-model Present.
/// The shared fence is signaled by Vulkan at want; the DX queue signals done after copy.
impl Dx12 {
    pub(super) fn copy_present(
        &mut self,
        frame: u64,
        source: &ID3D12Resource,
        external: &ID3D12Fence,
        want: u64,
        done: u64,
        submit: i64,
    ) -> Result<Times> {
        unsafe {
            let lookup_start = win::qpc();
            let i = self.chain.GetCurrentBackBufferIndex() as usize;
            let lookup_ticks = win::qpc() - lookup_start;
            let count = self.slots.len();
            let slot = &mut self.slots[frame as usize % count];
            slot.allocator.Reset()?;
            slot.list.Reset(&slot.allocator, None)?;
            transition(
                &slot.list,
                source,
                D3D12_RESOURCE_STATE_COMMON,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            );
            transition(
                &slot.list,
                &self.buffers[i],
                D3D12_RESOURCE_STATE_PRESENT,
                D3D12_RESOURCE_STATE_COPY_DEST,
            );
            slot.list.CopyResource(&self.buffers[i], source);
            transition(
                &slot.list,
                source,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
                D3D12_RESOURCE_STATE_COMMON,
            );
            transition(
                &slot.list,
                &self.buffers[i],
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_PRESENT,
            );
            slot.list.Close()?;
            // GPU-side wait, not a CPU flush; Vulkan submission occurs before this wait.
            self.queue.Wait(external, want)?;
            self.queue
                .ExecuteCommandLists(&[Some(slot.queue_list.clone())]);
            self.queue.Signal(external, done)?;
            let value = self.next_fence;
            self.queue.Signal(&self.fence, value)?;
            slot.fence = value;
            self.next_fence += 1;
            let present_start = win::qpc();
            let result = self.chain.Present(self.sync, self.flags);
            let present_end = win::qpc();
            ensure!(
                result == windows::core::HRESULT(0),
                "DXGI interop Present failed: {result:?}"
            );
            Ok(Times {
                submit,
                present_start,
                present_end,
                dxgi_index_lookup_ticks: Some(lookup_ticks),
            })
        }
    }
}
