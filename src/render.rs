//! Draws a baked scene for a given eye position.

use anyhow::{Result, anyhow};
use wgpu::util::DeviceExt;

use crate::bake::Baked;

/// Eye position in millimetres relative to the screen centre: x right, y down, z towards the viewer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Eye {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Look {
    /// Physical screen size in millimetres.
    pub screen_mm: [f32; 2],
    /// Viewing distance at which the photo looks exactly like the original.
    pub rest: f32,
    /// Sink of the farthest and of the nearest point (see shader.wgsl).
    pub far: f32,
    pub near: f32,
    /// Highlights revealed background, for debugging.
    pub show_hidden: bool,
}

impl Look {
    pub fn new(screen_mm: [f32; 2]) -> Self {
        Self { screen_mm, rest: 600.0, far: 0.13, near: -0.05, show_hidden: false }
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniform {
    eye: [f32; 4],
    screen: [f32; 4],
    depth: [f32; 4],
    size: [f32; 4],
}

pub struct Gpu {
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}

pub fn instance() -> wgpu::Instance {
    let mut d = wgpu::InstanceDescriptor::new_without_display_handle();
    #[cfg(windows)]
    {
        d.backends = wgpu::Backends::DX12;
        // The composition path is what the Windows 11 desktop shows reliably behind icons.
        d.backend_options.dx12.presentation_system = wgpu::Dx12SwapchainKind::DxgiFromVisual;
        d.backend_options.dx12 = d.backend_options.dx12.with_env();
    }
    #[cfg(target_os = "macos")]
    {
        d.backends = wgpu::Backends::METAL;
    }
    wgpu::Instance::new(d)
}

impl Gpu {
    pub fn new(instance: wgpu::Instance, surface: Option<&wgpu::Surface<'_>>) -> Result<Self> {
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: surface,
            ..Default::default()
        }))
        .map_err(|e| anyhow!("no suitable GPU: {e}"))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("depthpaper"),
            required_limits: wgpu::Limits {
                max_texture_dimension_2d: adapter.limits().max_texture_dimension_2d.min(16384),
                ..Default::default()
            },
            ..Default::default()
        }))
        .map_err(|e| anyhow!("cannot open GPU: {e}"))?;
        Ok(Self { adapter, device, queue })
    }
}

pub struct Renderer {
    pipeline: wgpu::RenderPipeline,
    bind: wgpu::BindGroup,
    uniform: wgpu::Buffer,
    canvas: [f32; 2],
    margin: [f32; 2],
    encode_srgb: bool,
}

impl Renderer {
    pub fn new(gpu: &Gpu, format: wgpu::TextureFormat, scene: &Baked) -> Self {
        let dev = &gpu.device;
        let tex = |data: &[u8], format| {
            dev.create_texture_with_data(
                &gpu.queue,
                &wgpu::TextureDescriptor {
                    label: None,
                    size: wgpu::Extent3d { width: scene.w, height: scene.h, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                data,
            )
            .create_view(&Default::default())
        };
        let front = tex(&scene.front, wgpu::TextureFormat::Rgba8UnormSrgb);
        let front_near = tex(&scene.front_near, wgpu::TextureFormat::R16Float);
        let back = tex(&scene.back, wgpu::TextureFormat::Rgba8UnormSrgb);
        let back_near = tex(&scene.back_near, wgpu::TextureFormat::R16Float);

        let smp = dev.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let uniform = dev.create_buffer(&wgpu::BufferDescriptor {
            label: Some("view"),
            size: size_of::<Uniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let module = dev.create_shader_module(wgpu::include_wgsl!("shader.wgsl"));
        let pipeline = dev.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("window view"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let view = |b, v| wgpu::BindGroupEntry { binding: b, resource: wgpu::BindingResource::TextureView(v) };
        let bind = dev.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&smp) },
                view(2, &front),
                view(3, &front_near),
                view(4, &back),
                view(5, &back_near),
            ],
        });
        Self {
            pipeline,
            bind,
            uniform,
            canvas: [scene.w as f32, scene.h as f32],
            margin: [scene.margin_x as f32, scene.margin_y as f32],
            encode_srgb: !format.has_srgb_suffix(),
        }
    }

    pub fn draw(&self, gpu: &Gpu, target: &wgpu::TextureView, look: &Look, eye: Eye) {
        let [cw, ch] = self.canvas;
        let (sw, sh) = (cw - 2.0 * self.margin[0], ch - 2.0 * self.margin[1]);
        let [mw, mh] = look.screen_mm;
        // How far the view is from the resting one, in pixels: at rest the photo is untouched.
        let px = sw / mw;
        let zoom = (look.rest / eye.z - 1.0).abs() * mw * 0.5;
        let shift = ((eye.x.hypot(eye.y)) + zoom) * (look.far - look.near) * px;
        let u = Uniform {
            eye: [eye.x, eye.y, eye.z.max(100.0), look.rest],
            screen: [mw, mh, mw * cw / sw, mh * ch / sh],
            depth: [look.far, look.near, px, ((shift - 0.5) / 3.0).clamp(0.0, 1.0)],
            size: [cw, ch, self.encode_srgb as u8 as f32, look.show_hidden as u8 as f32],
        };
        gpu.queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&u));
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind, &[]);
            pass.draw(0..3, 0..1);
        }
        gpu.queue.submit([enc.finish()]);
    }
}

/// Renders views without a window. Used for quality checks and timing.
pub struct Offscreen {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    pub w: u32,
    pub h: u32,
}

impl Offscreen {
    pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

    pub fn new(gpu: &Gpu, w: u32, h: u32) -> Self {
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: Self::FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&Default::default());
        Self { texture, view, w, h }
    }

    pub fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    pub fn read(&self, gpu: &Gpu) -> Result<image::RgbaImage> {
        let stride = (self.w * 4).next_multiple_of(256);
        let buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: stride as u64 * self.h as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            self.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d { width: self.w, height: self.h, depth_or_array_layers: 1 },
        );
        gpu.queue.submit([enc.finish()]);
        buf.map_async(wgpu::MapMode::Read, .., |_| {});
        wait(gpu)?;
        let data = buf.get_mapped_range(..).map_err(|e| anyhow!("{e:?}"))?;
        let mut out = Vec::with_capacity((self.w * self.h * 4) as usize);
        for row in data.chunks(stride as usize) {
            out.extend_from_slice(&row[..self.w as usize * 4]);
        }
        image::RgbaImage::from_raw(self.w, self.h, out).ok_or_else(|| anyhow!("bad readback size"))
    }
}

pub fn wait(gpu: &Gpu) -> Result<()> {
    gpu.device
        .poll(wgpu::PollType::Wait { submission_index: None, timeout: None })
        .map_err(|e| anyhow!("{e:?}"))?;
    Ok(())
}
