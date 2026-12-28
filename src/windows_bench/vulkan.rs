use super::{
    Backend,
    win::{self, Adapter, Output, Window},
};
use anyhow::{Context, Result, ensure};
use ash::{Device, Entry, Instance, vk};
use renderpathbench::{Actual, Api, Color, Config, Present, SdrFormat, Times, Workload};
use std::ffi::CStr;

struct Slot {
    pool: vk::CommandPool,
    cmd: vk::CommandBuffer,
    acquire: vk::Semaphore,
    fence: vk::Fence,
}
pub struct Vulkan {
    actual: Actual,
    _entry: Entry,
    instance: Instance,
    surface_api: ash::khr::surface::Instance,
    surface: vk::SurfaceKHR,
    device: Device,
    queue: vk::Queue,
    swap_api: ash::khr::swapchain::Device,
    swap: vk::SwapchainKHR,
    images: Vec<vk::Image>,
    views: Vec<vk::ImageView>,
    finished: Vec<vk::Semaphore>,
    initialized: Vec<bool>,
    slots: Vec<Slot>,
    extent: vk::Extent2D,
    acquired: Option<(usize, usize)>,
    pipeline: Option<(vk::PipelineLayout, vk::Pipeline)>,
    draw_calls: u32,
    scissor: vk::Rect2D,
}
impl Vulkan {
    pub fn new(c: &Config, w: &Window, a: &Adapter, o: &Output) -> Result<Self> {
        unsafe {
            let entry = if let Some(path) = &c.software_vulkan_icd {
                Entry::load_from(path).context("explicit software Vulkan ICD cannot be loaded")?
            } else { Entry::load().context("Vulkan loader not installed")? };
            let software = c.software_vulkan_icd.is_some();
            let api = entry
                .try_enumerate_instance_version()?
                .unwrap_or(vk::API_VERSION_1_0);
            ensure!(api >= vk::API_VERSION_1_3, "Vulkan 1.3 loader required");
            let app = vk::ApplicationInfo::default()
                .application_name(c"RenderPathBench")
                .api_version(vk::API_VERSION_1_3);
            let available = entry.enumerate_instance_extension_properties(None)?;
            let has = |n: &CStr| {
                available
                    .iter()
                    .any(|x| CStr::from_ptr(x.extension_name.as_ptr()) == n)
            };
            let mut extensions = vec![
                ash::khr::surface::NAME.as_ptr(),
                ash::khr::win32_surface::NAME.as_ptr(),
            ];
            ensure!(
                has(ash::khr::surface::NAME) && has(ash::khr::win32_surface::NAME),
                "Win32 surface extensions not available"
            );
            if c.color != Color::Sdr {
                ensure!(
                    has(ash::ext::swapchain_colorspace::NAME),
                    "VK_EXT_swapchain_colorspace not supported"
                );
                extensions.push(ash::ext::swapchain_colorspace::NAME.as_ptr());
            }
            let instance = entry.create_instance(
                &vk::InstanceCreateInfo::default()
                    .application_info(&app)
                    .enabled_extension_names(&extensions),
                None,
            )?;
            let win32 = ash::khr::win32_surface::Instance::new(&entry, &instance);
            let surface_api = ash::khr::surface::Instance::new(&entry, &instance);
            let surface = win32.create_win32_surface(
                &vk::Win32SurfaceCreateInfoKHR::default()
                    .hinstance(w.instance.0 as isize)
                    .hwnd(w.hwnd.0 as isize),
                None,
            )?;
            // Match physical adapter by DXGI LUID, not enumeration order or vendor name.
            let mut chosen = None;
            for p in instance.enumerate_physical_devices()? {
                let mut id = vk::PhysicalDeviceIDProperties::default();
                let mut props = vk::PhysicalDeviceProperties2::default().push_next(&mut id);
                instance.get_physical_device_properties2(p, &mut props);
                let base = props.properties;
                let matches = if software { base.device_type == vk::PhysicalDeviceType::CPU }
                    else { id.device_luid_valid == vk::TRUE && win::vk_luid(&id.device_luid) == a.luid };
                if matches {
                    ensure!(
                        base.api_version >= vk::API_VERSION_1_3,
                        "Matched GPU does not implement Vulkan 1.3"
                    );
                    chosen = Some((p, base));
                    break;
                }
            }
            let (physical, props) = chosen.ok_or_else(|| {
                if software { anyhow::anyhow!("Explicit ICD exposed no CPU Vulkan device") } else { anyhow::anyhow!("No Vulkan physical GPU matches DXGI LUID {}", a.luid) }
            })?;
            let mut family = None;
            for (i, q) in instance
                .get_physical_device_queue_family_properties(physical)
                .iter()
                .enumerate()
            {
                if q.queue_flags.contains(vk::QueueFlags::GRAPHICS)
                    && surface_api
                        .get_physical_device_surface_support(physical, i as u32, surface)?
                {
                    family = Some(i as u32);
                    break;
                }
            }
            let family = family.context("No combined graphics/present queue")?;
            let dev_ext = instance.enumerate_device_extension_properties(physical)?;
            ensure!(dev_ext.iter().any(|x|CStr::from_ptr(x.extension_name.as_ptr())==ash::khr::swapchain::NAME),"VK_KHR_swapchain missing");
            let mut dynamic = vk::PhysicalDeviceDynamicRenderingFeatures::default();
            let mut query = vk::PhysicalDeviceFeatures2::default().push_next(&mut dynamic);
            instance.get_physical_device_features2(physical, &mut query);
            ensure!(
                dynamic.dynamic_rendering == vk::TRUE,
                "dynamic rendering required"
            );
            let mut enable =
                vk::PhysicalDeviceDynamicRenderingFeatures::default().dynamic_rendering(true);
            let priority = [1.0];
            let queues = [vk::DeviceQueueCreateInfo::default()
                .queue_family_index(family)
                .queue_priorities(&priority)];
            let extensions = [ash::khr::swapchain::NAME.as_ptr()];
            let device = instance.create_device(
                physical,
                &vk::DeviceCreateInfo::default()
                    .queue_create_infos(&queues)
                    .enabled_extension_names(&extensions)
                    .push_next(&mut enable),
                None,
            )?;
            let queue = device.get_device_queue(family, 0);
            let swap_api = ash::khr::swapchain::Device::new(&instance, &device);
            let caps = surface_api.get_physical_device_surface_capabilities(physical, surface)?;
            ensure!(
                caps.supported_usage_flags
                    .contains(vk::ImageUsageFlags::COLOR_ATTACHMENT),
                "surface color attachments unsupported"
            );
            let extent = if caps.current_extent.width != u32::MAX {
                caps.current_extent
            } else {
                vk::Extent2D {
                    width: w.width,
                    height: w.height,
                }
            };
            ensure!(
                extent.width == w.width && extent.height == w.height,
                "surface extent mismatch"
            );
            ensure!(
                caps.supported_composite_alpha
                    .contains(vk::CompositeAlphaFlagsKHR::OPAQUE),
                "opaque surface unsupported"
            );
            ensure!(
                c.buffers >= caps.min_image_count
                    && (caps.max_image_count == 0 || c.buffers <= caps.max_image_count),
                "requested swapchain count outside capabilities [{},{}]",
                caps.min_image_count,
                caps.max_image_count
            );
            let (format, space) = match c.color {
                Color::Sdr => (
                    match c.sdr_format {
                        SdrFormat::Bgra8 => vk::Format::B8G8R8A8_UNORM,
                        SdrFormat::Rgba8 => vk::Format::R8G8B8A8_UNORM,
                    },
                    vk::ColorSpaceKHR::SRGB_NONLINEAR,
                ),
                Color::Hdr10 => (
                    vk::Format::A2B10G10R10_UNORM_PACK32,
                    vk::ColorSpaceKHR::HDR10_ST2084_EXT,
                ),
                Color::Scrgb => (
                    vk::Format::R16G16B16A16_SFLOAT,
                    vk::ColorSpaceKHR::EXTENDED_SRGB_LINEAR_EXT,
                ),
            };
            let formats = surface_api.get_physical_device_surface_formats(physical, surface)?;
            ensure!(
                formats
                    .iter()
                    .any(|x| x.format == format && x.color_space == space),
                "requested exact Vulkan format/color space unsupported: {:?}/{:?}; available={:?}",
                format,
                space,
                formats
            );
            let pm = match c.present {
                Present::Fifo => vk::PresentModeKHR::FIFO,
                Present::Immediate => vk::PresentModeKHR::IMMEDIATE,
                Present::Mailbox => vk::PresentModeKHR::MAILBOX,
            };
            ensure!(
                surface_api
                    .get_physical_device_surface_present_modes(physical, surface)?
                    .contains(&pm),
                "requested Vulkan presentation mode unsupported: {pm:?}"
            );
            let create = vk::SwapchainCreateInfoKHR::default()
                .surface(surface)
                .min_image_count(c.buffers)
                .image_format(format)
                .image_color_space(space)
                .image_extent(extent)
                .image_array_layers(1)
                .image_usage(vk::ImageUsageFlags::COLOR_ATTACHMENT)
                .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
                .pre_transform(caps.current_transform)
                .composite_alpha(vk::CompositeAlphaFlagsKHR::OPAQUE)
                .present_mode(pm)
                .clipped(true);
            let swap = swap_api.create_swapchain(&create, None)?;
            let images = swap_api.get_swapchain_images(swap)?;
            let mut views = Vec::new();
            let mut finished = Vec::new();
            let range = vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .level_count(1)
                .layer_count(1);
            for image in &images {
                views.push(
                    device.create_image_view(
                        &vk::ImageViewCreateInfo::default()
                            .image(*image)
                            .view_type(vk::ImageViewType::TYPE_2D)
                            .format(format)
                            .subresource_range(range),
                        None,
                    )?,
                );
                finished.push(device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None)?);
            }
            let mut slots = Vec::new();
            for _ in 0..c.frames_in_flight {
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
                    pool,
                    cmd,
                    acquire: device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None)?,
                    fence: device.create_fence(
                        &vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED),
                        None,
                    )?,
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
                        width: 32.min(w.width - 32),
                        height: 32.min(w.height),
                    }
                } else {
                    vk::Extent2D {
                        width: w.width - 32,
                        height: w.height,
                    }
                },
            };
            let count = images.len();
            let actual = Actual {
                backend: Api::Vulkan,
                adapter: if software { format!("CPU software ICD: {}", CStr::from_ptr(props.device_name.as_ptr()).to_string_lossy()) } else { a.name.clone() },
                adapter_luid: if software { "software-vulkan-unmatched".into() } else { a.luid.clone() },
                driver: format!(
                    "{}Vulkan raw driver_version 0x{:08x}; API {}.{}.{}",
                    if software { "SOFTWARE CPU Win32 smoke only; " } else { "" },
                    props.driver_version,
                    vk::api_version_major(props.api_version),
                    vk::api_version_minor(props.api_version),
                    vk::api_version_patch(props.api_version)
                ),
                present_request: c.present,
                swapchain_format: format!("{:?}", format),
                color_space: format!("{:?}", space),
                output_color_space: o.color_space.clone(),
                desktop_bits_per_color: o.bits,
                nominal_refresh_hz: o.refresh,
                output: o.name.clone(),
                output_adapter_luid: o.adapter_luid.clone(),
                width: extent.width,
                height: extent.height,
                buffer_count: count as u32,
                frames_in_flight: c.frames_in_flight,
                waitable: false,
            };
            Ok(Self {
                actual,
                _entry: entry,
                instance,
                surface_api,
                surface,
                device,
                queue,
                swap_api,
                swap,
                images,
                views,
                finished,
                initialized: vec![false; count],
                slots,
                extent,
                acquired: None,
                pipeline,
                draw_calls: c.draw_calls,
                scissor,
            })
        }
    }
}
impl Backend for Vulkan {
    fn actual(&self) -> &Actual {
        &self.actual
    }
    fn prepare(&mut self, frame: u64) -> Result<renderpathbench::PrepareTimes> {
        unsafe {
            let slot_index = frame as usize % self.slots.len();
            let slot = &self.slots[slot_index];
            let before_fence = win::qpc();
            self.device
                .wait_for_fences(&[slot.fence], true, 5_000_000_000)?;
            let after_fence = win::qpc();
            let (image, suboptimal) = self.swap_api.acquire_next_image(
                self.swap,
                5_000_000_000,
                slot.acquire,
                vk::Fence::null(),
            )?;
            ensure!(!suboptimal, "Vulkan swapchain suboptimal; display changed");
            let acquire = win::qpc() - after_fence;
            self.acquired = Some((slot_index, image as usize));
            Ok(renderpathbench::PrepareTimes {gpu_fence_wait_ticks: Some(after_fence - before_fence), image_acquire_ticks: Some(acquire), dxgi_waitable_ticks: None})
        }
    }
    fn draw_present(&mut self, _frame: u64, color: [f32; 4], overlay: Option<&renderpathbench::Overlay>) -> Result<Times> {
        unsafe {
            let (s, i) = self.acquired.take().context("Vulkan image not acquired")?;
            let slot = &self.slots[s];
            let d = &self.device;
            let cmd = slot.cmd;
            d.reset_command_pool(slot.pool, vk::CommandPoolResetFlags::empty())?;
            d.begin_command_buffer(
                cmd,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            let range = vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .level_count(1)
                .layer_count(1);
            // Acquiring the image guarantees the previous presentation has released it.
            let before = if self.initialized[i] {
                vk::ImageLayout::PRESENT_SRC_KHR
            } else {
                vk::ImageLayout::UNDEFINED
            };
            let to = vk::ImageMemoryBarrier::default()
                .old_layout(before)
                .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .src_access_mask(vk::AccessFlags::empty())
                .dst_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(self.images[i])
                .subresource_range(range);
            d.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[to],
            );
            let attach = [vk::RenderingAttachmentInfo::default()
                .image_view(self.views[i])
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(vk::ClearValue {
                    color: vk::ClearColorValue { float32: color },
                })];
            let info = vk::RenderingInfo::default()
                .render_area(vk::Rect2D {
                    offset: vk::Offset2D::default(),
                    extent: self.extent,
                })
                .layer_count(1)
                .color_attachments(&attach);
            d.cmd_begin_rendering(cmd, &info);
            if let Some((_, p)) = self.pipeline {
                d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, p);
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
                for _ in 0..self.draw_calls {
                    d.cmd_draw(cmd, 3, 1, 0, 0)
                }
            }
            if let Some(o)=overlay { super::vulkan::draw_overlay(d,cmd,o); }
            d.cmd_end_rendering(cmd);
            let to_present = vk::ImageMemoryBarrier::default()
                .old_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .new_layout(vk::ImageLayout::PRESENT_SRC_KHR)
                .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                .dst_access_mask(vk::AccessFlags::empty())
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(self.images[i])
                .subresource_range(range);
            d.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[to_present],
            );
            d.end_command_buffer(cmd)?;
            let wait = [slot.acquire];
            let signal = [self.finished[i]];
            let stages = [vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT];
            let cmds = [cmd];
            let submit_info = [vk::SubmitInfo::default()
                .wait_semaphores(&wait)
                .wait_dst_stage_mask(&stages)
                .command_buffers(&cmds)
                .signal_semaphores(&signal)];
            d.reset_fences(&[slot.fence])?;
            let submit = win::qpc();
            d.queue_submit(self.queue, &submit_info, slot.fence)?;
            self.initialized[i] = true;
            let chains = [self.swap];
            let indexes = [i as u32];
            let p = vk::PresentInfoKHR::default()
                .wait_semaphores(&signal)
                .swapchains(&chains)
                .image_indices(&indexes);
            let present_start = win::qpc();
            let result = self.swap_api.queue_present(self.queue, &p);
            let present_end = win::qpc();
            ensure!(!result?, "Vulkan present suboptimal");
            Ok(Times {
                submit,
                present_start,
                present_end,
                dxgi_index_lookup_ticks: None,
            })
        }
    }
    fn finish(&mut self) -> Result<()> {
        unsafe { Ok(self.device.device_wait_idle()?) }
    }
}
impl Drop for Vulkan {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
            for s in &self.slots {
                self.device.destroy_fence(s.fence, None);
                self.device.destroy_semaphore(s.acquire, None);
                self.device.destroy_command_pool(s.pool, None)
            }
            for s in &self.finished {
                self.device.destroy_semaphore(*s, None)
            }
            for v in &self.views {
                self.device.destroy_image_view(*v, None)
            }
            if let Some((layout, pipeline)) = self.pipeline {
                self.device.destroy_pipeline(pipeline, None);
                self.device.destroy_pipeline_layout(layout, None)
            }
            self.swap_api.destroy_swapchain(self.swap, None);
            self.device.destroy_device(None);
            self.surface_api.destroy_surface(self.surface, None);
            self.instance.destroy_instance(None);
        }
    }
}

pub(super) fn make_pipeline(
    d: &Device,
    format: vk::Format,
) -> Result<(vk::PipelineLayout, vk::Pipeline)> {
    unsafe {
        let words = |bytes: &[u8]| ash::util::read_spv(&mut std::io::Cursor::new(bytes));
        let v = words(include_bytes!("../../shaders/workload.vs.spv"))?;
        let f = words(include_bytes!("../../shaders/workload.ps.spv"))?;
        let vs = d.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&v), None)?;
        let fs = d.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&f), None)?;
        let layout = d.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default(), None)?;
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(vs)
                .name(c"vs_main"),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(fs)
                .name(c"ps_main"),
        ];
        // DXC SPIR-V names its entry point after -E; verify with shader manifest.
        let vertex = vk::PipelineVertexInputStateCreateInfo::default();
        let ia = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let vp = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.);
        let msaa = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let blend_attach = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ZERO)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_attach);
        let states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&states);
        let formats = [format];
        let mut rendering =
            vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&formats);
        let info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex)
            .input_assembly_state(&ia)
            .viewport_state(&vp)
            .rasterization_state(&raster)
            .multisample_state(&msaa)
            .color_blend_state(&blend)
            .dynamic_state(&dynamic)
            .layout(layout)
            .push_next(&mut rendering);
        let result = d.create_graphics_pipelines(vk::PipelineCache::null(), &[info], None);
        d.destroy_shader_module(vs, None);
        d.destroy_shader_module(fs, None);
        match result {
            Ok(p) => Ok((layout, p[0])),
            Err((partial, err)) => {
                for p in partial {
                    if p != vk::Pipeline::null() {
                        d.destroy_pipeline(p, None)
                    }
                }
                d.destroy_pipeline_layout(layout, None);
                Err(err.into())
            }
        }
    }
}


pub(super) unsafe fn draw_overlay(d:&Device,cmd:vk::CommandBuffer,o:&renderpathbench::Overlay) {
    unsafe {
        for (group,rgba) in [(&o.crosshair,&o.cursor_color),(&o.dark,&o.dark_color),(&o.light,&o.light_color)] {
            if group.is_empty(){continue;}
            let mut rects=[vk::ClearRect::default();renderpathbench::MARKER_CELLS];
            for (r,src) in rects.iter_mut().zip(group) {
                *r=vk::ClearRect::default().rect(vk::Rect2D{offset:vk::Offset2D{x:src.left,y:src.top},
                    extent:vk::Extent2D{width:(src.right-src.left) as u32,height:(src.bottom-src.top) as u32}}).layer_count(1);
            }
            let attach=vk::ClearAttachment::default().aspect_mask(vk::ImageAspectFlags::COLOR)
                .color_attachment(0).clear_value(vk::ClearValue{color:vk::ClearColorValue{float32:*rgba}});
            d.cmd_clear_attachments(cmd,&[attach],&rects[..group.len()]);
        }
    }
}
