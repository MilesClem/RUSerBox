//! Native Vulkan 1.1+ overlay for `egui` (dynamic rendering or render pass),
//! sharing `Context`'s `gpu-allocator` instance without external renderer wrappers.

use std::{collections::BTreeMap, sync::Arc};

use ash::vk;
use egui::epaint::{ImageDelta, Primitive, Vertex, textures::TexturesDelta};
use egui::{
    ClippedPrimitive, ColorImage, Context as Egui, FullOutput, ImageData, TextureFilter, TextureId,
    TextureOptions, TextureWrapMode,
};
use gpu_allocator::{
    MemoryLocation,
    vulkan::{Allocation, AllocationCreateDesc, AllocationScheme},
};

use super::{
    context::{Context, Result},
    frame::is_srgb,
    pipeline::{Shader, one_pipeline},
    surface::color_range,
};

const MAX_TEXTURES: usize = 16;
pub(crate) const MAX_TEXTURE_SIDE: usize = 2048;
const MAX_TEXTURE_PIXELS: usize = MAX_TEXTURE_SIDE * MAX_TEXTURE_SIDE;

const VERTEX_BYTES: usize = 20;
const INITIAL_VERTICES: usize = 4096;
const INITIAL_INDICES: usize = 16_384;
const MAX_VERTICES: usize = 262_144;
const MAX_INDICES: usize = 1_048_576;

const PUSH_CONSTANT_STAGES: vk::ShaderStageFlags = vk::ShaderStageFlags::from_raw(
    vk::ShaderStageFlags::VERTEX.as_raw() | vk::ShaderStageFlags::FRAGMENT.as_raw(),
);

#[derive(Clone, Default)]
pub(crate) struct TextureSet(BTreeMap<TextureId, ImageDelta>);

#[derive(Default)]
pub(crate) struct GuiTextures {
    active: TextureSet,
    retire: Vec<TextureId>,
}

pub(crate) struct GuiFrame {
    pub textures: TextureSet,
    scale: f32,
    meshes: Vec<ClippedPrimitive>,
}

impl GuiTextures {
    pub fn frame(&mut self, ctx: &Egui, output: FullOutput) -> Result<GuiFrame> {
        self.update(output.textures_delta)?;
        let meshes = ctx.tessellate(output.shapes, output.pixels_per_point);
        if meshes.iter().any(|item| {
            !matches!(&item.primitive, Primitive::Mesh(mesh) if self.active.0.contains_key(&mesh.texture_id))
        }) {
            return Err("egui frame refers to an unavailable texture or painter callback".into());
        }
        Ok(GuiFrame {
            textures: self.active.clone(),
            scale: output.pixels_per_point,
            meshes,
        })
    }

    fn update(&mut self, mut delta: TexturesDelta) -> Result<()> {
        for id in self.retire.drain(..) {
            self.active.0.remove(&id);
        }
        let updates = std::mem::take(&mut delta.set);
        self.retire = std::mem::take(&mut delta.free).into_iter().collect();
        for (id, image) in updates
            .into_iter()
            .flat_map(|(id, patches)| patches.into_iter().map(move |patch| (id, patch)))
        {
            let [width, height] = image.image.resolution();
            if width == 0 || height == 0 || width > MAX_TEXTURE_SIDE || height > MAX_TEXTURE_SIDE {
                return Err("egui texture dimensions exceed the configured budget".into());
            }
            let ImageData::Color(patch) = &image.image;
            if patch.pixels().len() != width * height {
                return Err("egui texture pixel count does not match its dimensions".into());
            }
            if let Some([x, y]) = image.pos {
                let current = self
                    .active
                    .0
                    .get_mut(&id)
                    .ok_or("egui patch has no full texture")?;
                patch_texture(current, patch, x, y)?;
                current.options = image.options;
            } else {
                let used = self
                    .active
                    .0
                    .iter()
                    .filter(|(old, _)| **old != id)
                    .map(|(_, img)| {
                        let [w, h] = img.image.resolution();
                        w * h
                    })
                    .sum::<usize>();
                if used + width * height > MAX_TEXTURE_PIXELS
                    || (!self.active.0.contains_key(&id) && self.active.0.len() == MAX_TEXTURES)
                {
                    return Err("egui texture memory budget exceeded".into());
                }
                self.active.0.insert(id, image);
            }
        }
        Ok(())
    }
}

fn patch_texture(texture: &mut ImageDelta, patch: &ColorImage, x: usize, y: usize) -> Result<()> {
    let ImageData::Color(image) = &mut texture.image;
    let [width, height] = image.resolution();
    let [w, h] = patch.resolution();
    if x > width || y > height || w > width - x || h > height - y {
        return Err("egui texture patch is outside its allocation".into());
    }
    let image = Arc::make_mut(image);
    for (row, pixels) in patch.pixels().chunks_exact(w).enumerate() {
        let start = (y + row) * width + x;
        image.pixels_mut()[start..start + w].copy_from_slice(pixels);
    }
    Ok(())
}

struct MappedBuffer {
    ctx: Arc<Context>,
    buffer: vk::Buffer,
    allocation: Option<Allocation>,
    capacity_bytes: usize,
    usage: vk::BufferUsageFlags,
}

impl MappedBuffer {
    fn new(
        ctx: Arc<Context>,
        capacity_bytes: usize,
        usage: vk::BufferUsageFlags,
        name: &'static str,
    ) -> Result<Self> {
        let buffer = unsafe {
            ctx.device.create_buffer(
                &vk::BufferCreateInfo::default()
                    .size(capacity_bytes as u64)
                    .usage(usage),
                None,
            )?
        };
        let mut owned = Self {
            ctx,
            buffer,
            allocation: None,
            capacity_bytes,
            usage,
        };
        let dev = &owned.ctx.device;
        unsafe {
            let memory = owned
                .allocation
                .insert(owned.ctx.allocate(&AllocationCreateDesc {
                    name,
                    location: MemoryLocation::CpuToGpu,
                    requirements: dev.get_buffer_memory_requirements(buffer),
                    linear: true,
                    allocation_scheme: AllocationScheme::DedicatedBuffer(buffer),
                })?);
            dev.bind_buffer_memory(buffer, memory.memory(), memory.offset())?;
        }
        Ok(owned)
    }

    fn ensure_capacity(&mut self, required_bytes: usize, name: &'static str) -> Result<()> {
        if required_bytes <= self.capacity_bytes {
            return Ok(());
        }
        let next = required_bytes
            .checked_next_power_of_two()
            .unwrap_or(required_bytes);
        *self = Self::new(self.ctx.clone(), next, self.usage, name)?;
        Ok(())
    }

    fn write_bytes(&mut self, data: &[u8]) -> Result<()> {
        let memory = self.allocation.as_mut().ok_or("egui buffer unallocated")?;
        let mapped = memory
            .mapped_slice_mut()
            .ok_or("egui host buffer is not mapped")?;
        let dst = mapped
            .get_mut(..data.len())
            .ok_or("egui write exceeds mapped buffer")?;
        dst.copy_from_slice(data);
        if !memory
            .memory_properties()
            .contains(vk::MemoryPropertyFlags::HOST_COHERENT)
        {
            unsafe {
                self.ctx
                    .device
                    .flush_mapped_memory_ranges(&[vk::MappedMemoryRange::default()
                        .memory(memory.memory())
                        .offset(0)
                        .size(vk::WHOLE_SIZE)])?;
            }
        }
        Ok(())
    }
}

impl Drop for MappedBuffer {
    fn drop(&mut self) {
        unsafe { self.ctx.device.destroy_buffer(self.buffer, None) };
        if let Some(allocation) = self.allocation.take() {
            self.ctx.free(allocation);
        }
    }
}

struct MeshSlot {
    vertices: MappedBuffer,
    indices: MappedBuffer,
}

impl MeshSlot {
    fn new(ctx: Arc<Context>) -> Result<Self> {
        Ok(Self {
            vertices: MappedBuffer::new(
                ctx.clone(),
                INITIAL_VERTICES * VERTEX_BYTES,
                vk::BufferUsageFlags::VERTEX_BUFFER,
                "egui-vertices",
            )?,
            indices: MappedBuffer::new(
                ctx,
                INITIAL_INDICES * std::mem::size_of::<u32>(),
                vk::BufferUsageFlags::INDEX_BUFFER,
                "egui-indices",
            )?,
        })
    }
}

struct GpuTexture {
    ctx: Arc<Context>,
    image: vk::Image,
    allocation: Option<Allocation>,
    view: vk::ImageView,
    sampler: vk::Sampler,
    descriptor_set: vk::DescriptorSet,
}

impl Drop for GpuTexture {
    fn drop(&mut self) {
        let dev = &self.ctx.device;
        unsafe {
            if self.sampler != vk::Sampler::null() {
                dev.destroy_sampler(self.sampler, None);
            }
            if self.view != vk::ImageView::null() {
                dev.destroy_image_view(self.view, None);
            }
            if self.image != vk::Image::null() {
                dev.destroy_image(self.image, None);
            }
        }
        if let Some(allocation) = self.allocation.take() {
            self.ctx.free(allocation);
        }
    }
}

pub(super) struct GuiRenderer {
    ctx: Arc<Context>,
    descriptor_layout: vk::DescriptorSetLayout,
    descriptor_pool: vk::DescriptorPool,
    pipeline_layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    slots: [MeshSlot; 2],
    gpu_textures: BTreeMap<TextureId, GpuTexture>,
    textures: TextureSet,
    fences: [vk::Fence; 2],
    next_mesh: usize,
    vertex_scratch: Vec<u8>,
    index_scratch: Vec<u8>,
    pub format: vk::Format,
}

impl GuiRenderer {
    pub fn new(
        ctx: &Arc<Context>,
        format: vk::Format,
        render_pass: vk::RenderPass,
    ) -> Result<Self> {
        let dev = &ctx.device;
        let bindings = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
        let descriptor_layout = unsafe {
            dev.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )?
        };
        let pool_sizes = [vk::DescriptorPoolSize::default()
            .ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .descriptor_count(MAX_TEXTURES as u32)];
        let descriptor_pool = match unsafe {
            dev.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .flags(vk::DescriptorPoolCreateFlags::FREE_DESCRIPTOR_SET)
                    .max_sets(MAX_TEXTURES as u32)
                    .pool_sizes(&pool_sizes),
                None,
            )
        } {
            Ok(pool) => pool,
            Err(err) => {
                unsafe { dev.destroy_descriptor_set_layout(descriptor_layout, None) };
                return Err(err.into());
            }
        };
        let push_ranges = [vk::PushConstantRange::default()
            .stage_flags(PUSH_CONSTANT_STAGES)
            .offset(0)
            .size(16)];
        let set_layouts = [descriptor_layout];
        let pipeline_layout = match unsafe {
            dev.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&set_layouts)
                    .push_constant_ranges(&push_ranges),
                None,
            )
        } {
            Ok(layout) => layout,
            Err(err) => {
                unsafe {
                    dev.destroy_descriptor_pool(descriptor_pool, None);
                    dev.destroy_descriptor_set_layout(descriptor_layout, None);
                }
                return Err(err.into());
            }
        };
        let pipeline = match create_egui_pipeline(dev, pipeline_layout, format, render_pass) {
            Ok(pipeline) => pipeline,
            Err(err) => {
                unsafe {
                    dev.destroy_pipeline_layout(pipeline_layout, None);
                    dev.destroy_descriptor_pool(descriptor_pool, None);
                    dev.destroy_descriptor_set_layout(descriptor_layout, None);
                }
                return Err(err);
            }
        };
        let slots = match (MeshSlot::new(ctx.clone()), MeshSlot::new(ctx.clone())) {
            (Ok(a), Ok(b)) => [a, b],
            (Err(err), _) | (_, Err(err)) => {
                unsafe {
                    dev.destroy_pipeline(pipeline, None);
                    dev.destroy_pipeline_layout(pipeline_layout, None);
                    dev.destroy_descriptor_pool(descriptor_pool, None);
                    dev.destroy_descriptor_set_layout(descriptor_layout, None);
                }
                return Err(err);
            }
        };
        Ok(Self {
            ctx: ctx.clone(),
            descriptor_layout,
            descriptor_pool,
            pipeline_layout,
            pipeline,
            slots,
            gpu_textures: BTreeMap::new(),
            textures: TextureSet::default(),
            fences: [vk::Fence::null(); 2],
            next_mesh: 0,
            vertex_scratch: Vec::new(),
            index_scratch: Vec::new(),
            format,
        })
    }

    pub fn has_textures(&self, textures: &TextureSet) -> bool {
        self.textures.0.len() == textures.0.len()
            && textures.0.iter().all(|(id, expected)| {
                self.textures
                    .0
                    .get(id)
                    .is_some_and(|actual| same_image(actual, expected))
            })
    }

    /// Run on the maintenance worker after the frame submission fences have
    /// completed. Uploads full textures to device-local images.
    pub fn upload(
        &mut self,
        ctx: &Arc<Context>,
        pool: vk::CommandPool,
        textures: &TextureSet,
    ) -> Result<()> {
        let stale: Vec<TextureId> = self
            .gpu_textures
            .keys()
            .copied()
            .filter(|id| !textures.0.contains_key(id))
            .collect();
        for id in stale {
            self.free_gpu_texture(id);
        }
        for (id, info) in &textures.0 {
            if !self
                .textures
                .0
                .get(id)
                .is_some_and(|current| same_image(current, info))
            {
                self.free_gpu_texture(*id);
                let uploaded = self.upload_one(ctx, pool, info)?;
                self.gpu_textures.insert(*id, uploaded);
            }
        }
        self.textures = textures.clone();
        Ok(())
    }

    fn free_gpu_texture(&mut self, id: TextureId) {
        if let Some(tex) = self.gpu_textures.remove(&id)
            && tex.descriptor_set != vk::DescriptorSet::null()
        {
            let _ = unsafe {
                self.ctx
                    .device
                    .free_descriptor_sets(self.descriptor_pool, &[tex.descriptor_set])
            };
        }
    }

    fn upload_one(
        &self,
        ctx: &Arc<Context>,
        pool: vk::CommandPool,
        delta: &ImageDelta,
    ) -> Result<GpuTexture> {
        let ImageData::Color(color) = &delta.image;
        let [width, height] = color.resolution();
        let byte_len = width
            .checked_mul(height)
            .and_then(|px| px.checked_mul(4))
            .ok_or("egui texture byte size overflow")?;
        let mut staging = MappedBuffer::new(
            ctx.clone(),
            byte_len,
            vk::BufferUsageFlags::TRANSFER_SRC,
            "egui-texture-staging",
        )?;
        let mut raw = Vec::with_capacity(byte_len);
        for pixel in color.pixels() {
            raw.extend_from_slice(&pixel.to_array());
        }
        staging.write_bytes(&raw)?;

        let dev = &ctx.device;
        let extent = vk::Extent3D {
            width: width as u32,
            height: height as u32,
            depth: 1,
        };
        let image = unsafe {
            dev.create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(vk::Format::R8G8B8A8_UNORM)
                    .extent(extent)
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED),
                None,
            )?
        };
        let mut gpu = GpuTexture {
            ctx: ctx.clone(),
            image,
            allocation: None,
            view: vk::ImageView::null(),
            sampler: vk::Sampler::null(),
            descriptor_set: vk::DescriptorSet::null(),
        };
        unsafe {
            let memory = gpu.allocation.insert(ctx.allocate(&AllocationCreateDesc {
                name: "egui-texture",
                location: MemoryLocation::GpuOnly,
                requirements: dev.get_image_memory_requirements(image),
                linear: false,
                allocation_scheme: AllocationScheme::DedicatedImage(image),
            })?);
            dev.bind_image_memory(image, memory.memory(), memory.offset())?;
            gpu.view = dev.create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(vk::Format::R8G8B8A8_UNORM)
                    .subresource_range(color_range()),
                None,
            )?;
            gpu.sampler = dev.create_sampler(&sampler_info(delta.options), None)?;
        }

        let cmd = unsafe {
            dev.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(1),
            )?[0]
        };
        let fence = unsafe { dev.create_fence(&vk::FenceCreateInfo::default(), None) };
        let fence = match fence {
            Ok(f) => f,
            Err(err) => {
                unsafe { dev.free_command_buffers(pool, &[cmd]) };
                return Err(err.into());
            }
        };

        let upload_res: Result<()> = (|| unsafe {
            dev.begin_command_buffer(
                cmd,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            let to_dst = vk::ImageMemoryBarrier::default()
                .old_layout(vk::ImageLayout::UNDEFINED)
                .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(image)
                .subresource_range(color_range())
                .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE);
            dev.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[to_dst],
            );
            let region = vk::BufferImageCopy::default()
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .layer_count(1),
                )
                .image_extent(extent);
            dev.cmd_copy_buffer_to_image(
                cmd,
                staging.buffer,
                image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[region],
            );
            let to_sample = vk::ImageMemoryBarrier::default()
                .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(image)
                .subresource_range(color_range())
                .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .dst_access_mask(vk::AccessFlags::SHADER_READ);
            dev.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[to_sample],
            );
            dev.end_command_buffer(cmd)?;
            let cmds = [cmd];
            let submits = [vk::SubmitInfo::default().command_buffers(&cmds)];
            dev.queue_submit(ctx.graphics, &submits, fence)?;
            dev.wait_for_fences(&[fence], true, u64::MAX)?;
            Ok(())
        })();
        unsafe {
            dev.destroy_fence(fence, None);
            dev.free_command_buffers(pool, &[cmd]);
        }
        upload_res?;

        let layouts = [self.descriptor_layout];
        let set = unsafe {
            dev.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(self.descriptor_pool)
                    .set_layouts(&layouts),
            )?[0]
        };
        gpu.descriptor_set = set;
        let image_infos = [vk::DescriptorImageInfo::default()
            .sampler(gpu.sampler)
            .image_view(gpu.view)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let writes = [vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(0)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .image_info(&image_infos)];
        unsafe { dev.update_descriptor_sets(&writes, &[]) };
        Ok(gpu)
    }

    pub fn ready(&self, frame: &GuiFrame, device: &ash::Device) -> Result<bool> {
        let fence = self.fences[self.next_mesh];
        Ok(frame.meshes.is_empty()
            || fence == vk::Fence::null()
            || unsafe { device.get_fence_status(fence)? })
    }

    pub fn record(
        &mut self,
        cmd: vk::CommandBuffer,
        size: vk::Extent2D,
        fence: vk::Fence,
        frame: &GuiFrame,
    ) -> Result<()> {
        if frame.meshes.is_empty() || size.width == 0 || size.height == 0 {
            return Ok(());
        }
        let mut total_vertices = 0usize;
        let mut total_indices = 0usize;
        for item in &frame.meshes {
            if let Primitive::Mesh(mesh) = &item.primitive {
                total_vertices = total_vertices
                    .checked_add(mesh.vertices.len())
                    .ok_or("egui vertex count overflow")?;
                total_indices = total_indices
                    .checked_add(mesh.indices.len())
                    .ok_or("egui index count overflow")?;
            }
        }
        if total_vertices == 0 || total_indices == 0 {
            return Ok(());
        }
        if total_vertices > MAX_VERTICES || total_indices > MAX_INDICES {
            return Err("egui mesh exceeds vertex/index budget".into());
        }

        self.vertex_scratch.clear();
        self.vertex_scratch.reserve(total_vertices * VERTEX_BYTES);
        self.index_scratch.clear();
        self.index_scratch.reserve(total_indices * 4);

        struct DrawCmd {
            scissor: vk::Rect2D,
            set: vk::DescriptorSet,
            first_index: u32,
            index_count: u32,
            vertex_offset: i32,
        }
        let mut draws = Vec::with_capacity(frame.meshes.len());
        let mut vertex_base = 0i32;
        let mut index_base = 0u32;

        for item in &frame.meshes {
            let Primitive::Mesh(mesh) = &item.primitive else {
                continue;
            };
            if mesh.vertices.is_empty() || mesh.indices.is_empty() {
                continue;
            }
            let Some(scissor) = clip_scissor(item.clip_rect, frame.scale, size) else {
                continue;
            };
            let tex = self
                .gpu_textures
                .get(&mesh.texture_id)
                .ok_or("egui draw references an unuploaded GPU texture")?;
            for v in &mesh.vertices {
                encode_vertex(&mut self.vertex_scratch, v);
            }
            for &idx in &mesh.indices {
                self.index_scratch.extend_from_slice(&idx.to_ne_bytes());
            }
            let index_count = mesh.indices.len() as u32;
            draws.push(DrawCmd {
                scissor,
                set: tex.descriptor_set,
                first_index: index_base,
                index_count,
                vertex_offset: vertex_base,
            });
            vertex_base = vertex_base
                .checked_add(i32::try_from(mesh.vertices.len()).map_err(|_| "egui vertex offset")?)
                .ok_or("egui vertex offset overflow")?;
            index_base = index_base
                .checked_add(index_count)
                .ok_or("egui index offset overflow")?;
        }
        if draws.is_empty() {
            return Ok(());
        }

        let slot = &mut self.slots[self.next_mesh];
        slot.vertices
            .ensure_capacity(self.vertex_scratch.len(), "egui-vertices")?;
        slot.indices
            .ensure_capacity(self.index_scratch.len(), "egui-indices")?;
        slot.vertices.write_bytes(&self.vertex_scratch)?;
        slot.indices.write_bytes(&self.index_scratch)?;

        let dev = &self.ctx.device;
        let scale = frame.scale.max(f32::EPSILON);
        let screen_w = size.width as f32 / scale;
        let screen_h = size.height as f32 / scale;
        let srgb_flag = u32::from(is_srgb(self.format));
        let mut push = [0u8; 16];
        push[0..4].copy_from_slice(&screen_w.to_ne_bytes());
        push[4..8].copy_from_slice(&screen_h.to_ne_bytes());
        push[8..12].copy_from_slice(&srgb_flag.to_ne_bytes());

        unsafe {
            dev.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipeline);
            dev.cmd_set_viewport(
                cmd,
                0,
                &[vk::Viewport::default()
                    .width(size.width as f32)
                    .height(size.height as f32)
                    .max_depth(1.0)],
            );
            dev.cmd_push_constants(cmd, self.pipeline_layout, PUSH_CONSTANT_STAGES, 0, &push);
            dev.cmd_bind_vertex_buffers(cmd, 0, &[slot.vertices.buffer], &[0]);
            dev.cmd_bind_index_buffer(cmd, slot.indices.buffer, 0, vk::IndexType::UINT32);
            let mut bound_set = vk::DescriptorSet::null();
            for draw in draws {
                dev.cmd_set_scissor(cmd, 0, &[draw.scissor]);
                if draw.set != bound_set {
                    dev.cmd_bind_descriptor_sets(
                        cmd,
                        vk::PipelineBindPoint::GRAPHICS,
                        self.pipeline_layout,
                        0,
                        &[draw.set],
                        &[],
                    );
                    bound_set = draw.set;
                }
                dev.cmd_draw_indexed(
                    cmd,
                    draw.index_count,
                    1,
                    draw.first_index,
                    draw.vertex_offset,
                    0,
                );
            }
        }
        self.fences[self.next_mesh] = fence;
        self.next_mesh = (self.next_mesh + 1) % self.fences.len();
        Ok(())
    }
}

impl Drop for GuiRenderer {
    fn drop(&mut self) {
        self.gpu_textures.clear();
        let dev = &self.ctx.device;
        unsafe {
            dev.destroy_pipeline(self.pipeline, None);
            dev.destroy_pipeline_layout(self.pipeline_layout, None);
            dev.destroy_descriptor_pool(self.descriptor_pool, None);
            dev.destroy_descriptor_set_layout(self.descriptor_layout, None);
        }
    }
}

fn encode_vertex(out: &mut Vec<u8>, v: &Vertex) {
    out.extend_from_slice(&v.pos.x.to_ne_bytes());
    out.extend_from_slice(&v.pos.y.to_ne_bytes());
    out.extend_from_slice(&v.uv.x.to_ne_bytes());
    out.extend_from_slice(&v.uv.y.to_ne_bytes());
    out.extend_from_slice(&v.color.to_array());
}

fn clip_scissor(rect: egui::Rect, scale: f32, extent: vk::Extent2D) -> Option<vk::Rect2D> {
    let min_x = (rect.min.x * scale).round().max(0.0) as u32;
    let min_y = (rect.min.y * scale).round().max(0.0) as u32;
    let max_x = ((rect.max.x * scale).round().max(0.0) as u32).min(extent.width);
    let max_y = ((rect.max.y * scale).round().max(0.0) as u32).min(extent.height);
    if max_x <= min_x || max_y <= min_y {
        return None;
    }
    Some(vk::Rect2D {
        offset: vk::Offset2D {
            x: min_x as i32,
            y: min_y as i32,
        },
        extent: vk::Extent2D {
            width: max_x - min_x,
            height: max_y - min_y,
        },
    })
}

fn sampler_info(options: TextureOptions) -> vk::SamplerCreateInfo<'static> {
    let filter = |mode| match mode {
        TextureFilter::Nearest => vk::Filter::NEAREST,
        TextureFilter::Linear => vk::Filter::LINEAR,
    };
    let address = match options.wrap_mode {
        TextureWrapMode::ClampToEdge => vk::SamplerAddressMode::CLAMP_TO_EDGE,
        TextureWrapMode::Repeat => vk::SamplerAddressMode::REPEAT,
        TextureWrapMode::MirroredRepeat => vk::SamplerAddressMode::MIRRORED_REPEAT,
    };
    vk::SamplerCreateInfo::default()
        .mag_filter(filter(options.magnification))
        .min_filter(filter(options.minification))
        .address_mode_u(address)
        .address_mode_v(address)
        .address_mode_w(address)
}

fn create_egui_pipeline(
    dev: &ash::Device,
    layout: vk::PipelineLayout,
    format: vk::Format,
    render_pass: vk::RenderPass,
) -> Result<vk::Pipeline> {
    let vertex = Shader::new(
        dev,
        include_bytes!(concat!(env!("OUT_DIR"), "/egui.vert.spv")),
    )?;
    let fragment = Shader::new(
        dev,
        include_bytes!(concat!(env!("OUT_DIR"), "/egui.frag.spv")),
    )?;
    let stages = [
        vertex.stage(vk::ShaderStageFlags::VERTEX),
        fragment.stage(vk::ShaderStageFlags::FRAGMENT),
    ];
    let bindings = [vk::VertexInputBindingDescription::default()
        .binding(0)
        .stride(VERTEX_BYTES as u32)
        .input_rate(vk::VertexInputRate::VERTEX)];
    let attributes = [
        vk::VertexInputAttributeDescription::default()
            .binding(0)
            .location(0)
            .format(vk::Format::R32G32_SFLOAT)
            .offset(0),
        vk::VertexInputAttributeDescription::default()
            .binding(0)
            .location(1)
            .format(vk::Format::R32G32_SFLOAT)
            .offset(8),
        vk::VertexInputAttributeDescription::default()
            .binding(0)
            .location(2)
            .format(vk::Format::R8G8B8A8_UNORM)
            .offset(16),
    ];
    let input = vk::PipelineVertexInputStateCreateInfo::default()
        .vertex_binding_descriptions(&bindings)
        .vertex_attribute_descriptions(&attributes);
    let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
        .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
    let viewport = vk::PipelineViewportStateCreateInfo::default()
        .viewport_count(1)
        .scissor_count(1);
    let raster = vk::PipelineRasterizationStateCreateInfo::default()
        .polygon_mode(vk::PolygonMode::FILL)
        .cull_mode(vk::CullModeFlags::NONE)
        .line_width(1.0);
    let multisampling = vk::PipelineMultisampleStateCreateInfo::default()
        .rasterization_samples(vk::SampleCountFlags::TYPE_1);
    let attachments = [vk::PipelineColorBlendAttachmentState::default()
        .blend_enable(true)
        .src_color_blend_factor(vk::BlendFactor::ONE)
        .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
        .src_alpha_blend_factor(vk::BlendFactor::ONE)
        .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
        .color_write_mask(vk::ColorComponentFlags::RGBA)];
    let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachments);
    let states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
    let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&states);
    let formats = [format];
    let mut rendering =
        vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&formats);
    let mut info = vk::GraphicsPipelineCreateInfo::default()
        .stages(&stages)
        .vertex_input_state(&input)
        .input_assembly_state(&assembly)
        .viewport_state(&viewport)
        .rasterization_state(&raster)
        .multisample_state(&multisampling)
        .color_blend_state(&blend)
        .dynamic_state(&dynamic)
        .layout(layout);
    if render_pass != vk::RenderPass::null() {
        info = info.render_pass(render_pass).subpass(0);
    } else {
        info = info.push_next(&mut rendering);
    }
    one_pipeline(dev, unsafe {
        dev.create_graphics_pipelines(vk::PipelineCache::null(), &[info], None)
    })
}

fn same_image(a: &ImageDelta, b: &ImageDelta) -> bool {
    let (ImageData::Color(a_pixels), ImageData::Color(b_pixels)) = (&a.image, &b.image);
    Arc::ptr_eq(a_pixels, b_pixels) && a.options == b.options
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Color32, TextureOptions};

    #[test]
    fn normalization_preserves_pixels_outside_a_patch_and_previous_frames() {
        let mut textures = GuiTextures::default();
        let id = TextureId::Managed(0);
        let full = ImageDelta::full(
            ColorImage::filled([3, 2], Color32::RED),
            TextureOptions::LINEAR,
        );
        let mut delta = TexturesDelta::default();
        delta.push(id, full);
        textures.update(delta).unwrap();
        let previous = textures.active.clone();
        let patch = ImageDelta::partial(
            [1, 0],
            ColorImage::filled([1, 2], Color32::BLUE),
            TextureOptions::LINEAR,
        );
        let mut delta = TexturesDelta::default();
        delta.push(id, patch);
        delta.free(id);
        textures.update(delta).unwrap();
        let current = &textures.active.0[&id];
        let ImageData::Color(image) = &current.image;
        assert_eq!(current.pos, None);
        assert_eq!(
            image.pixels(),
            [Color32::RED, Color32::BLUE, Color32::RED].repeat(2)
        );
        let ImageData::Color(image) = &previous.0[&id].image;
        assert_eq!(image.pixels(), [Color32::RED; 6]);
        textures.update(TexturesDelta::default()).unwrap();
        assert!(textures.active.0.is_empty());
    }
}
