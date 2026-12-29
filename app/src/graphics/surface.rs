use ash::{khr, vk};
use std::sync::Arc;

use super::context::{Context, InstanceOwner, Result};

pub struct Surface {
    pub owner: Arc<InstanceOwner>,
    pub api: khr::surface::Instance,
    pub handle: vk::SurfaceKHR,
}

impl Surface {
    #[cfg(target_os = "android")]
    pub fn android(
        owner: Arc<InstanceOwner>,
        window: &android_activity::ndk::native_window::NativeWindow,
    ) -> Result<Self> {
        let platform = khr::android_surface::Instance::new(&owner.entry, &owner.instance);
        let info = vk::AndroidSurfaceCreateInfoKHR::default().window(window.ptr().as_ptr().cast());
        // A successful creation acquires its own ANativeWindow reference until surface destruction.
        let handle = unsafe { platform.create_android_surface(&info, None)? };
        Ok(Self::new(owner, handle))
    }

    pub(super) fn new(owner: Arc<InstanceOwner>, handle: vk::SurfaceKHR) -> Self {
        let api = khr::surface::Instance::new(&owner.entry, &owner.instance);
        Self { owner, api, handle }
    }

    pub(super) fn settings(
        &self,
        physical: vk::PhysicalDevice,
    ) -> Result<Option<(vk::SurfaceCapabilitiesKHR, vk::SurfaceFormatKHR)>> {
        let caps = unsafe {
            self.api
                .get_physical_device_surface_capabilities(physical, self.handle)?
        };
        let formats = unsafe {
            self.api
                .get_physical_device_surface_formats(physical, self.handle)?
        };
        let modes = unsafe {
            self.api
                .get_physical_device_surface_present_modes(physical, self.handle)?
        };
        if !caps
            .supported_usage_flags
            .contains(vk::ImageUsageFlags::COLOR_ATTACHMENT)
            || !modes.contains(&vk::PresentModeKHR::FIFO)
        {
            return Ok(None);
        }
        let preferred = [
            vk::Format::R8G8B8A8_SRGB,
            vk::Format::B8G8R8A8_SRGB,
            vk::Format::R8G8B8A8_UNORM,
            vk::Format::B8G8R8A8_UNORM,
        ];
        for format in preferred {
            if formats.iter().any(|f| {
                f.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR
                    && (f.format == format || f.format == vk::Format::UNDEFINED)
            }) {
                return Ok(Some((
                    caps,
                    vk::SurfaceFormatKHR {
                        format,
                        color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR,
                    },
                )));
            }
        }
        Ok(None)
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe { self.api.destroy_surface(self.handle, None) }
    }
}

pub(super) fn extent(
    caps: &vk::SurfaceCapabilitiesKHR,
    window: vk::Extent2D,
) -> Option<vk::Extent2D> {
    if window.width == 0 || window.height == 0 {
        return None;
    }
    let size = if caps.current_extent.width == u32::MAX {
        vk::Extent2D {
            width: window
                .width
                .clamp(caps.min_image_extent.width, caps.max_image_extent.width),
            height: window
                .height
                .clamp(caps.min_image_extent.height, caps.max_image_extent.height),
        }
    } else {
        caps.current_extent
    };
    (size.width > 0 && size.height > 0).then_some(size)
}

pub struct Swapchain {
    pub ctx: Arc<Context>,
    pub api: khr::swapchain::Device,
    pub handle: vk::SwapchainKHR,
    pub images: Vec<vk::Image>,
    pub views: Vec<vk::ImageView>,
    /// Non-null only when `ctx.render_mode.uses_render_pass()` (Vulkan 1.1 fallback).
    pub render_pass: vk::RenderPass,
    pub framebuffers: Vec<vk::Framebuffer>,
    // A frame fence only covers graphics submission. Reacquiring this image
    // orders its next signal after the previous presentation wait.
    pub present_ready: Vec<vk::Semaphore>,
    pub size: vk::Extent2D,
    pub format: vk::Format,
    pub transform: vk::SurfaceTransformFlagsKHR,
    /// SUBOPTIMAL was traced to a transform mismatch alone (see `Renderer`).
    pub transform_only_suboptimal: std::cell::Cell<bool>,
}

impl Swapchain {
    pub fn new(ctx: Arc<Context>, surface: &Surface, window: vk::Extent2D) -> Result<Option<Self>> {
        let (caps, format) = surface
            .settings(ctx.physical)?
            .ok_or("surface no longer has a compatible format or present mode")?;
        let Some(size) = extent(&caps, window) else {
            return Ok(None);
        };
        let mut count = caps.min_image_count.saturating_add(1);
        if caps.max_image_count != 0 {
            count = count.min(caps.max_image_count);
        }
        let alpha = [
            vk::CompositeAlphaFlagsKHR::OPAQUE,
            vk::CompositeAlphaFlagsKHR::INHERIT,
            vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
            vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED,
        ]
        .into_iter()
        .find(|mode| caps.supported_composite_alpha.contains(*mode))
        .ok_or("unsupported composite alpha")?;
        // Draw in window orientation and let the compositor rotate. Passing
        // `current_transform` would require every pipeline, egui included,
        // to pre-rotate its output; Android then reports SUBOPTIMAL while the
        // display is rotated, which `Renderer` accepts when the size is right.
        let transform = if caps
            .supported_transforms
            .contains(vk::SurfaceTransformFlagsKHR::IDENTITY)
        {
            vk::SurfaceTransformFlagsKHR::IDENTITY
        } else {
            caps.current_transform
        };
        let mut info = vk::SwapchainCreateInfoKHR::default()
            .surface(surface.handle)
            .min_image_count(count)
            .image_format(format.format)
            .image_color_space(format.color_space)
            .image_extent(size)
            .image_array_layers(1)
            .image_usage(vk::ImageUsageFlags::COLOR_ATTACHMENT)
            .pre_transform(transform)
            .composite_alpha(alpha)
            .present_mode(vk::PresentModeKHR::FIFO)
            .clipped(true);
        if ctx.families[0] != ctx.families[1] {
            info = info
                .image_sharing_mode(vk::SharingMode::CONCURRENT)
                .queue_family_indices(&ctx.families);
        }
        let api = khr::swapchain::Device::new(&ctx.instance.instance, &ctx.device);
        let handle = unsafe { api.create_swapchain(&info, None)? };
        let mut chain = Self {
            ctx,
            api,
            handle,
            images: Vec::new(),
            views: Vec::new(),
            render_pass: vk::RenderPass::null(),
            framebuffers: Vec::new(),
            present_ready: Vec::new(),
            size,
            format: format.format,
            transform,
            transform_only_suboptimal: std::cell::Cell::new(false),
        };
        if chain.ctx.render_mode.uses_render_pass() {
            chain.render_pass = create_render_pass(&chain.ctx.device, format.format)?;
        }
        chain.images = unsafe { chain.api.get_swapchain_images(handle)? };
        for image in &chain.images {
            let info = vk::ImageViewCreateInfo::default()
                .image(*image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(format.format)
                .subresource_range(color_range());
            let view = unsafe { chain.ctx.device.create_image_view(&info, None)? };
            chain.views.push(view);
            if chain.render_pass != vk::RenderPass::null() {
                let attachments = [view];
                let fb_info = vk::FramebufferCreateInfo::default()
                    .render_pass(chain.render_pass)
                    .attachments(&attachments)
                    .width(size.width)
                    .height(size.height)
                    .layers(1);
                chain
                    .framebuffers
                    .push(unsafe { chain.ctx.device.create_framebuffer(&fb_info, None)? });
            }
            chain.present_ready.push(unsafe {
                chain
                    .ctx
                    .device
                    .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)?
            });
        }
        Ok(Some(chain))
    }
}

fn create_render_pass(dev: &ash::Device, format: vk::Format) -> Result<vk::RenderPass> {
    let attachments = [vk::AttachmentDescription::default()
        .format(format)
        .samples(vk::SampleCountFlags::TYPE_1)
        .load_op(vk::AttachmentLoadOp::CLEAR)
        .store_op(vk::AttachmentStoreOp::STORE)
        .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
        .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
        .initial_layout(vk::ImageLayout::UNDEFINED)
        .final_layout(vk::ImageLayout::PRESENT_SRC_KHR)];
    let color_refs = [vk::AttachmentReference::default()
        .attachment(0)
        .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)];
    let subpasses = [vk::SubpassDescription::default()
        .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
        .color_attachments(&color_refs)];
    let dependencies = [
        vk::SubpassDependency::default()
            .src_subpass(vk::SUBPASS_EXTERNAL)
            .dst_subpass(0)
            .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
            .dst_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
            .src_access_mask(vk::AccessFlags::empty())
            .dst_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE),
        vk::SubpassDependency::default()
            .src_subpass(0)
            .dst_subpass(vk::SUBPASS_EXTERNAL)
            .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
            .dst_stage_mask(vk::PipelineStageFlags::BOTTOM_OF_PIPE)
            .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
            .dst_access_mask(vk::AccessFlags::empty()),
    ];
    let info = vk::RenderPassCreateInfo::default()
        .attachments(&attachments)
        .subpasses(&subpasses)
        .dependencies(&dependencies);
    Ok(unsafe { dev.create_render_pass(&info, None)? })
}

impl Swapchain {
    /// True when SUBOPTIMAL only reflects a display rotation that the
    /// compositor applies: the surface still has this swapchain's extent.
    pub(super) fn suboptimal_is_transform_only(&self, surface: &Surface) -> Result<bool> {
        if self.transform_only_suboptimal.get() {
            return Ok(true);
        }
        let caps = unsafe {
            surface
                .api
                .get_physical_device_surface_capabilities(self.ctx.physical, surface.handle)?
        };
        let only =
            caps.current_transform != self.transform && extent(&caps, self.size) == Some(self.size);
        self.transform_only_suboptimal.set(only);
        Ok(only)
    }
}

pub fn color_range() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange::default()
        .aspect_mask(vk::ImageAspectFlags::COLOR)
        .level_count(1)
        .layer_count(1)
}

impl Drop for Swapchain {
    fn drop(&mut self) {
        unsafe {
            for sem in self.present_ready.drain(..) {
                self.ctx.device.destroy_semaphore(sem, None);
            }
            for fb in self.framebuffers.drain(..) {
                self.ctx.device.destroy_framebuffer(fb, None);
            }
            if self.render_pass != vk::RenderPass::null() {
                self.ctx.device.destroy_render_pass(self.render_pass, None);
            }
            for view in self.views.drain(..) {
                self.ctx.device.destroy_image_view(view, None);
            }
            self.api.destroy_swapchain(self.handle, None);
        }
    }
}
