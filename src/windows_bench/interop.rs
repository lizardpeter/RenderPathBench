//! EXPERIMENTAL Vulkan render -> D3D12 shared committed texture -> explicit
//! D3D12 CopyResource -> DXGI flip-model presentation. Never silently uses a
//! Vulkan swapchain; never described as zero-copy or driver-layered DXGI.
use super::{
    Backend,
    dx12::Dx12,
    vulkan::make_pipeline,
    win::{self, Adapter, Output, Window},
};
use anyhow::{Context, Result, ensure};
use ash::{Device, Entry, Instance, vk};
use renderpathbench::{Actual, Color, Config, SdrFormat, Times, Workload};
use std::ffi::CStr;
use windows::Win32::{
    Foundation::*,
    Graphics::{Direct3D12::*, Dxgi::Common::*},
};
const MEM: vk::ExternalMemoryHandleTypeFlags = vk::ExternalMemoryHandleTypeFlags::D3D12_RESOURCE;
const SEM: vk::ExternalSemaphoreHandleTypeFlags = vk::ExternalSemaphoreHandleTypeFlags::D3D12_FENCE;
struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
struct Slot {
    source: ID3D12Resource,
    fence: ID3D12Fence,
    image: vk::Image,
    view: vk::ImageView,
    memory: vk::DeviceMemory,
    semaphore: vk::Semaphore,
    pool: vk::CommandPool,
    cmd: vk::CommandBuffer,
    done: u64,
    initialized: bool,
}
pub struct Interop {
    dx: Dx12,
    _entry: Entry,
    instance: Instance,
    device: Device,
    queue: vk::Queue,
    family: u32,
    slots: Vec<Slot>,
    extent: vk::Extent2D,
    pipeline: Option<(vk::PipelineLayout, vk::Pipeline)>,
    draws: u32,
    scissor: vk::Rect2D,
}
impl Interop {
    pub fn new(c: &Config, w: &Window, a: &Adapter, o: &Output) -> Result<Self> {
        unsafe {
            ensure!(
                a.luid == o.adapter_luid,
                "interop control requires the same render and display adapter"
            );
            let mut dx = Dx12::new(c, w, a, o)?;
            let entry = Entry::load().context("Vulkan loader unavailable")?;
            ensure!(
                entry.try_enumerate_instance_version()?.unwrap_or(0) >= vk::API_VERSION_1_3,
                "Vulkan 1.3 required"
            );
            let app = vk::ApplicationInfo::default()
                .application_name(c"RenderPathBench interop")
                .api_version(vk::API_VERSION_1_3);
            let instance = entry.create_instance(
                &vk::InstanceCreateInfo::default().application_info(&app),
                None,
            )?;
            let mut chosen = None;
            for p in instance.enumerate_physical_devices()? {
                let mut id = vk::PhysicalDeviceIDProperties::default();
                let mut props = vk::PhysicalDeviceProperties2::default().push_next(&mut id);
                instance.get_physical_device_properties2(p, &mut props);
                let base = props.properties;
                if id.device_luid_valid == vk::TRUE && win::vk_luid(&id.device_luid) == a.luid {
                    ensure!(
                        base.api_version >= vk::API_VERSION_1_3,
                        "matched GPU lacks Vulkan 1.3"
                    );
                    chosen = Some((p, base));
                    break;
                }
            }
            let (physical, props) = chosen.context("Vulkan LUID match unavailable")?;
            let exts = instance.enumerate_device_extension_properties(physical)?;
            let required = [
                ash::khr::external_memory_win32::NAME,
                ash::khr::external_semaphore_win32::NAME,
            ];
            for name in &required {
                ensure!(
                    exts.iter()
                        .any(|e| CStr::from_ptr(e.extension_name.as_ptr()) == *name),
                    "missing interop extension {name:?}"
                );
            }
            let family = instance
                .get_physical_device_queue_family_properties(physical)
                .iter()
                .position(|q| q.queue_flags.contains(vk::QueueFlags::GRAPHICS))
                .context("no graphics queue")? as u32;
            let mut draw_feat = vk::PhysicalDeviceDynamicRenderingFeatures::default();
            let mut timeline_feat = vk::PhysicalDeviceTimelineSemaphoreFeatures::default();
            let mut features = vk::PhysicalDeviceFeatures2::default()
                .push_next(&mut draw_feat)
                .push_next(&mut timeline_feat);
            instance.get_physical_device_features2(physical, &mut features);
            ensure!(
                draw_feat.dynamic_rendering == vk::TRUE
                    && timeline_feat.timeline_semaphore == vk::TRUE,
                "required dynamic rendering/timeline semaphores missing"
            );
            // Query exact import compatibility before allocating or sharing resources.
            let (format, dxformat) = match c.color {
                Color::Sdr => match c.sdr_format {
                    SdrFormat::Bgra8 => (vk::Format::B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM),
                    SdrFormat::Rgba8 => (vk::Format::R8G8B8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM),
                },
                Color::Hdr10 => (
                    vk::Format::A2B10G10R10_UNORM_PACK32,
                    DXGI_FORMAT_R10G10B10A2_UNORM,
                ),
                Color::Scrgb => (
                    vk::Format::R16G16B16A16_SFLOAT,
                    DXGI_FORMAT_R16G16B16A16_FLOAT,
                ),
            };
            let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC;
            let mut ext_query =
                vk::PhysicalDeviceExternalImageFormatInfo::default().handle_type(MEM);
            let image_query = vk::PhysicalDeviceImageFormatInfo2::default()
                .format(format)
                .ty(vk::ImageType::TYPE_2D)
                .tiling(vk::ImageTiling::OPTIMAL)
                .usage(usage)
                .push_next(&mut ext_query);
            let mut ext_props = vk::ExternalImageFormatProperties::default();
            let mut format_props = vk::ImageFormatProperties2::default().push_next(&mut ext_props);
            instance.get_physical_device_image_format_properties2(
                physical,
                &image_query,
                &mut format_props,
            )?;
            ensure!(
                ext_props
                    .external_memory_properties
                    .external_memory_features
                    .contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE),
                "D3D12 texture format is not Vulkan-importable"
            );
            let mut sem_type =
                vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
            let sem_info = vk::PhysicalDeviceExternalSemaphoreInfo::default()
                .handle_type(SEM)
                .push_next(&mut sem_type);
            let mut sem_props = vk::ExternalSemaphoreProperties::default();
            instance.get_physical_device_external_semaphore_properties(
                physical,
                &sem_info,
                &mut sem_props,
            );
            ensure!(
                sem_props
                    .external_semaphore_features
                    .contains(vk::ExternalSemaphoreFeatureFlags::IMPORTABLE),
                "D3D12 fence import unsupported"
            );
            let queue_prio = [1.0];
            let queues = [vk::DeviceQueueCreateInfo::default()
                .queue_family_index(family)
                .queue_priorities(&queue_prio)];
            let ptrs = required.map(|n| n.as_ptr());
            let mut dynamics =
                vk::PhysicalDeviceDynamicRenderingFeatures::default().dynamic_rendering(true);
            let mut timeline =
                vk::PhysicalDeviceTimelineSemaphoreFeatures::default().timeline_semaphore(true);
            let device = instance.create_device(
                physical,
                &vk::DeviceCreateInfo::default()
                    .queue_create_infos(&queues)
                    .enabled_extension_names(&ptrs)
                    .push_next(&mut dynamics)
                    .push_next(&mut timeline),
                None,
            )?;
            let queue = device.get_device_queue(family, 0);
            let memory_api = ash::khr::external_memory_win32::Device::new(&instance, &device);
            let semaphore_api = ash::khr::external_semaphore_win32::Device::new(&instance, &device);
            let extent = vk::Extent2D {
                width: w.width,
                height: w.height,
            };
            let mut slots = Vec::new();
            for _ in 0..c.frames_in_flight {
                let heap = D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_DEFAULT,
                    CreationNodeMask: 1,
                    VisibleNodeMask: 1,
                    ..Default::default()
                };
                let desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Alignment: 0,
                    Width: w.width.into(),
                    Height: w.height,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: dxformat,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                    Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
                        | D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
                };
                let mut source: Option<ID3D12Resource> = None;
                dx.device.CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_SHARED,
                    &desc,
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut source,
                )?;
                let source = source.context("D3D12 shared resource missing")?;
                let handle = Handle(
                    dx.device
                        .CreateSharedHandle(&source, None, 0x10000000, None)?,
                );
                let mut external = vk::ExternalMemoryImageCreateInfo::default().handle_types(MEM);
                let image = device.create_image(
                    &vk::ImageCreateInfo::default()
                        .image_type(vk::ImageType::TYPE_2D)
                        .format(format)
                        .extent(vk::Extent3D {
                            width: w.width,
                            height: w.height,
                            depth: 1,
                        })
                        .mip_levels(1)
                        .array_layers(1)
                        .samples(vk::SampleCountFlags::TYPE_1)
                        .tiling(vk::ImageTiling::OPTIMAL)
                        .usage(usage)
                        .sharing_mode(vk::SharingMode::EXCLUSIVE)
                        .initial_layout(vk::ImageLayout::UNDEFINED)
                        .push_next(&mut external),
                    None,
                )?;
                let req = device.get_image_memory_requirements(image);
                let mut handle_props = vk::MemoryWin32HandlePropertiesKHR::default();
                memory_api.get_memory_win32_handle_properties(
                    MEM,
                    handle.0.0 as isize,
                    &mut handle_props,
                )?;
                let types = req.memory_type_bits & handle_props.memory_type_bits;
                ensure!(types != 0, "no compatible shared memory type");
                let memory_types = instance.get_physical_device_memory_properties(physical);
                let ty = (0..memory_types.memory_type_count)
                    .find(|i| {
                        types & (1 << i) != 0
                            && memory_types.memory_types[*i as usize]
                                .property_flags
                                .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
                    })
                    .or_else(|| (0..memory_types.memory_type_count).find(|i| types & (1 << i) != 0))
                    .context("no memory type")?;
                let mut import = vk::ImportMemoryWin32HandleInfoKHR::default()
                    .handle_type(MEM)
                    .handle(handle.0.0 as isize);
                let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
                let memory = device.allocate_memory(
                    &vk::MemoryAllocateInfo::default()
                        .allocation_size(req.size)
                        .memory_type_index(ty)
                        .push_next(&mut import)
                        .push_next(&mut dedicated),
                    None,
                )?;
                device.bind_image_memory(image, memory, 0)?;
                drop(handle); // NT handle ownership stays with the application.
                let range = Self::range();
                let view = device.create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(image)
                        .format(format)
                        .view_type(vk::ImageViewType::TYPE_2D)
                        .subresource_range(range),
                    None,
                )?;
                let fence: ID3D12Fence = dx.device.CreateFence(0, D3D12_FENCE_FLAG_SHARED)?;
                let handle = Handle(
                    dx.device
                        .CreateSharedHandle(&fence, None, 0x10000000, None)?,
                );
                let mut typ = vk::SemaphoreTypeCreateInfo::default()
                    .semaphore_type(vk::SemaphoreType::TIMELINE)
                    .initial_value(0);
                let semaphore = device.create_semaphore(
                    &vk::SemaphoreCreateInfo::default().push_next(&mut typ),
                    None,
                )?;
                semaphore_api.import_semaphore_win32_handle(
                    &vk::ImportSemaphoreWin32HandleInfoKHR::default()
                        .semaphore(semaphore)
                        .handle_type(SEM)
                        .handle(handle.0.0 as isize),
                )?;
                drop(handle);
                let pool = device.create_command_pool(
                    &vk::CommandPoolCreateInfo::default()
                        .queue_family_index(family)
                        .flags(vk::CommandPoolCreateFlags::TRANSIENT),
                    None,
                )?;
                let cmd = device.allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )?[0];
                slots.push(Slot {
                    source,
                    fence,
                    image,
                    view,
                    memory,
                    semaphore,
                    pool,
                    cmd,
                    done: 0,
                    initialized: false,
                });
            }
            let pipeline = if c.workload == Workload::Clear {
                None
            } else {
                Some(make_pipeline(&device, format)?)
            };
            let scissor = vk::Rect2D {
                offset: vk::Offset2D { x: 32, y: 0 },
                extent: if c.workload == Workload::Draws {
                    vk::Extent2D {
                        width: 32,
                        height: 32,
                    }
                } else {
                    vk::Extent2D {
                        width: w.width - 32,
                        height: w.height,
                    }
                },
            };
            dx.actual.driver = format!(
                "Vulkan raw driver_version 0x{:08x} -> shared D3D12 resource -> GPU full-frame copy -> DXGI",
                props.driver_version
            );
            Ok(Self {
                dx,
                _entry: entry,
                instance,
                device,
                queue,
                family,
                slots,
                extent,
                pipeline,
                draws: c.draw_calls,
                scissor,
            })
        }
    }
    fn range() -> vk::ImageSubresourceRange {
        vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .level_count(1)
            .layer_count(1)
    }
}
impl Backend for Interop {
    fn actual(&self) -> &Actual {
        self.dx.actual()
    }
    fn prepare(&mut self, frame: u64) -> Result<renderpathbench::PrepareTimes> {
        let timing = self.dx.prepare(frame)?;
        let slot = &self.slots[frame as usize % self.slots.len()];
        // DX fence retirement implies previous Vulkan signal and copy retirement.
        ensure!(
            unsafe { slot.fence.GetCompletedValue() } >= slot.done,
            "shared fence retirement mismatch"
        );
        Ok(timing)
    }
    fn draw_present(&mut self, frame: u64, color: [f32; 4], overlay: Option<&renderpathbench::Overlay>) -> Result<Times> {
        unsafe {
            let count = self.slots.len();
            let s = &mut self.slots[frame as usize % count];
            let d = &self.device;
            let cmd = s.cmd;
            let want = s.done + 1;
            let done = s.done + 2;
            d.reset_command_pool(s.pool, vk::CommandPoolResetFlags::empty())?;
            d.begin_command_buffer(
                cmd,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            let before = if s.initialized {
                vk::ImageLayout::GENERAL
            } else {
                vk::ImageLayout::UNDEFINED
            };
            // GENERAL on the external side, COLOR_ATTACHMENT_OPTIMAL during Vulkan.
            let acquire = vk::ImageMemoryBarrier::default()
                .old_layout(before)
                .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_EXTERNAL)
                .dst_queue_family_index(self.family)
                .dst_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                .image(s.image)
                .subresource_range(Self::range());
            d.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[acquire],
            );
            let attach = [vk::RenderingAttachmentInfo::default()
                .image_view(s.view)
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(vk::ClearValue {
                    color: vk::ClearColorValue { float32: color },
                })];
            d.cmd_begin_rendering(
                cmd,
                &vk::RenderingInfo::default()
                    .render_area(vk::Rect2D {
                        offset: vk::Offset2D::default(),
                        extent: self.extent,
                    })
                    .layer_count(1)
                    .color_attachments(&attach),
            );
            if let Some((_, pipeline)) = self.pipeline {
                d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipeline);
                d.cmd_set_viewport(
                    cmd,
                    0,
                    &[vk::Viewport {
                        x: 0.,
                        y: 0.,
                        width: self.extent.width as f32,
                        height: self.extent.height as f32,
                        min_depth: 0.,
                        max_depth: 1.,
                    }],
                );
                d.cmd_set_scissor(cmd, 0, &[self.scissor]);
                for _ in 0..self.draws {
                    d.cmd_draw(cmd, 3, 1, 0, 0)
                }
            }
            if let Some(o)=overlay { super::vulkan::draw_overlay(d,cmd,o); }
            d.cmd_end_rendering(cmd);
            let release = vk::ImageMemoryBarrier::default()
                .old_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .new_layout(vk::ImageLayout::GENERAL)
                .src_queue_family_index(self.family)
                .dst_queue_family_index(vk::QUEUE_FAMILY_EXTERNAL)
                .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                .image(s.image)
                .subresource_range(Self::range());
            d.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[release],
            );
            d.end_command_buffer(cmd)?;
            let sems = [s.semaphore];
            let prior = [s.done];
            let next = [want];
            let cmds = [cmd];
            let stages = [vk::PipelineStageFlags::TOP_OF_PIPE];
            let mut values = vk::TimelineSemaphoreSubmitInfo::default()
                .wait_semaphore_values(&prior)
                .signal_semaphore_values(&next);
            let info = vk::SubmitInfo::default()
                .wait_semaphores(&sems)
                .wait_dst_stage_mask(&stages)
                .command_buffers(&cmds)
                .signal_semaphores(&sems)
                .push_next(&mut values);
            let submit = win::qpc();
            d.queue_submit(self.queue, &[info], vk::Fence::null())?;
            s.initialized = true;
            let r = self
                .dx
                .copy_present(frame, &s.source, &s.fence, want, done, submit)?;
            s.done = done;
            Ok(r)
        }
    }
    fn finish(&mut self) -> Result<()> {
        // Vulkan producer waits only on D3D12 completion values previously
        // scheduled. D3D12 queues wait only on already submitted Vulkan work.
        unsafe {
            self.device.device_wait_idle()?;
        }
        self.dx.finish()
    }
}
impl Drop for Interop {
    fn drop(&mut self) {
        let _ = self.finish();
        unsafe {
            for s in &self.slots {
                self.device.destroy_command_pool(s.pool, None);
                self.device.destroy_semaphore(s.semaphore, None);
                self.device.destroy_image_view(s.view, None);
                self.device.destroy_image(s.image, None);
                self.device.free_memory(s.memory, None);
            }
            if let Some((l, p)) = self.pipeline {
                self.device.destroy_pipeline(p, None);
                self.device.destroy_pipeline_layout(l, None);
            }
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}
