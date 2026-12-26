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

/// How the scene stands in relation to the screen.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    /// Physical screen size in millimetres.
    pub screen_mm: [f32; 2],
    /// Size of all the screens that show this scene together, and where the centre of this
    /// one is, seen from the centre of all.
    pub scene_mm: [f32; 2],
    pub place: [f32; 2],
    /// Viewing distance at which the photo looks exactly like the original.
    pub rest: f32,
    /// Sink of the farthest and of the nearest point (see shader.wgsl).
    pub far: f32,
    pub near: f32,
    /// How much larger than the screen the photo is shown.
    pub zoom: f32,
    /// Highlights revealed background, for debugging.
    pub show_hidden: bool,
}

impl Look {
    /// A relief on the surface of the screen: near things stand out a little, far ones lie
    /// behind it. The picture stays in its place and only turns when the eye moves.
    /// `depth`: strength of the relief, 1 = usual.
    pub fn relief(screen_mm: [f32; 2], depth: f32) -> Self {
        Self { screen_mm, scene_mm: screen_mm, place: [0.0; 2], rest: 600.0, far: 0.13 * depth, near: -0.05 * depth, zoom: 1.0, show_hidden: false }
    }

    /// The screen is a window, and the scene stands behind it. When the head moves, the
    /// farthest things go along with it on the screen by the part `shift` of the way, near
    /// ones less. `shift` 1 is a scene at infinity: exact for a real landscape, but without
    /// stereo vision the eye takes it for a flat picture that slides about. The difference
    /// between near and far is what makes depth. `depth` 1 = usual, as for the relief.
    pub fn window(screen_mm: [f32; 2], depth: f32, shift: f32) -> Self {
        let far = shift.clamp(0.05, 1.0);
        // The painted margins (`BuildOptions`) are enough for small shifts. For larger ones the
        // photo becomes larger than the window, and moving uncovers what the frame hides.
        let zoom = ((1.0 + 0.57 * far) / 1.134).max(1.0);
        // Only a little may stand out in front of the glass: the frame would cut it off.
        Self { far, near: (far - 0.15 * depth).max(-0.1), zoom, ..Self::relief(screen_mm, depth) }
    }

    /// The same view for a screen that shows only its part of a scene.
    pub fn of(self, scene_mm: [f32; 2], place: [f32; 2]) -> Self {
        Self { scene_mm, place, ..self }
    }

    /// A step on the way from this look (0) to another one (1).
    pub fn towards(self, to: Self, k: f32) -> Self {
        let mix = |a: f32, b: f32| a + (b - a) * k;
        Self { far: mix(self.far, to.far), near: mix(self.near, to.near), zoom: mix(self.zoom, to.zoom), ..self }
    }

    /// Keeps the eye where the window shows only what the scene contains. Ordinary movements
    /// are not changed at all; the limit is approached softly. `margin`: how far the scene goes
    /// on beyond the photo's part on the screen, compared with the size of that part.
    pub fn inside(&self, margin: [f32; 2], e: Eye) -> Eye {
        // Exact up to 60% of the limit.
        let soft = |v: f32| if v < 0.6 { v } else { 0.6 + 0.4 * ((v - 0.6) / 0.4).tanh() };
        let half = self.scene_mm.map(|v| v / 2.0);
        // Picture hidden behind the frame on each side, in mm.
        let spare = [0, 1].map(|i| half[i] * (self.zoom * (1.0 + 2.0 * margin[i]) - 1.0));
        // Either the farthest or the nearest things move most, seen from the glass.
        let sink = self.far.max(-self.near);
        // Leaning in shows more on all sides. It may use half of what is there.
        let most = (0.5 * spare[0] / (half[0] * sink)).min(0.5 * spare[1] / (half[1] * sink));
        let lean = self.rest / e.z.max(1.0) - 1.0;
        let lean = if lean > 0.0 { most * soft(lean / most) } else { lean.max(-0.4) };
        // The rest is there for moving sideways. Leaning back shows more of what stands in front of the glass.
        let wider = (self.far * lean).max(self.near * lean).max(0.0);
        let reach = [0, 1].map(|i| (spare[i] - half[i] * wider) / (sink * (1.0 + lean)));
        let r = (e.x / reach[0]).hypot(e.y / reach[1]);
        let k = if r > 1e-3 { soft(r) / r } else { 1.0 };
        Eye { x: e.x * k, y: e.y * k, z: self.rest / (1.0 + lean) }
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniform {
    eye: [f32; 4],
    screen: [f32; 4],
    depth: [f32; 4],
    size: [f32; 4],
    place: [f32; 4],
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
        Self::with(gpu, format, scene, gpu.device.create_shader_module(wgpu::include_wgsl!("shader.wgsl")))
    }

    fn with(gpu: &Gpu, format: wgpu::TextureFormat, scene: &Baked, module: wgpu::ShaderModule) -> Self {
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

    /// See `Look::inside`.
    pub fn margin(&self) -> [f32; 2] {
        [0, 1].map(|i| self.margin[i] / (self.canvas[i] - 2.0 * self.margin[i]))
    }

    pub fn draw(&self, gpu: &Gpu, target: &wgpu::TextureView, look: &Look, eye: Eye) {
        let [cw, ch] = self.canvas;
        let (sw, sh) = (cw - 2.0 * self.margin[0], ch - 2.0 * self.margin[1]);
        let ([mw, mh], [aw, ah]) = (look.screen_mm, look.scene_mm);
        // How far the view is from the resting one, in pixels: at rest the photo is untouched.
        let px = sw / aw;
        let zoom = (look.rest / eye.z - 1.0).abs() * mw * 0.5;
        let shift = ((eye.x.hypot(eye.y)) + zoom) * (look.far - look.near) * px;
        let u = Uniform {
            eye: [eye.x, eye.y, eye.z.max(100.0), look.rest],
            screen: [mw, mh, aw * cw / sw * look.zoom, ah * ch / sh * look.zoom],
            depth: [look.far, look.near, px, ((shift - 0.5) / 3.0).clamp(0.0, 1.0)],
            size: [cw, ch, self.encode_srgb as u8 as f32, look.show_hidden as u8 as f32],
            place: [look.place[0], look.place[1], 0.0, 0.0],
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::BuildOptions;

    /// Margins of a scene for a wide screen.
    fn margin() -> [f32; 2] {
        let o = BuildOptions::for_screen(3840, 2160);
        [o.margin_x as f32 / 3840.0, o.margin_y as f32 / 2160.0]
    }

    /// Where the line of sight through a point of the screen meets the photo, on one axis.
    fn seen(look: &Look, p: f32, eye: f32, z: f32, w: f32) -> f32 {
        p + w * ((p - eye) * look.rest / z - p)
    }

    /// A photo of 1024x768 with a colour of its own at every place and a near disc in the middle.
    fn picture() -> Baked {
        let (w, h, mx, my) = (1168u32, 864u32, 72u32, 48u32);
        let near = |x: u32, y: u32| if (x as f32 - 584.0).hypot(y as f32 - 432.0) < 200.0 { 1.0f32 } else { 0.0 };
        let all = || (0..h).flat_map(|y| (0..w).map(move |x| (x, y)));
        let colour = |blue: u8| all().flat_map(|(x, y)| [(x * 255 / w) as u8, (y * 255 / h) as u8, blue, 0]).collect::<Vec<u8>>();
        Baked {
            w,
            h,
            margin_x: mx,
            margin_y: my,
            front: colour(60),
            back: colour(200),
            front_near: all().flat_map(|(x, y)| half::f16::from_f32(near(x, y)).to_le_bytes()).collect(),
            back_near: vec![0; (w * h * 2) as usize],
        }
    }

    /// Temporary: finds out which part of the drawing a Mac cannot do.
    #[test]
    fn probe() {
        struct Out;
        impl log::Log for Out {
            fn enabled(&self, _: &log::Metadata) -> bool { true }
            fn log(&self, r: &log::Record) {
                if r.level() <= log::Level::Info || r.args().to_string().contains("Naga generated") { eprintln!("[{}] {}", r.level(), r.args()) }
            }
            fn flush(&self) {}
        }
        let Ok(kind) = std::env::var("PROBE") else { return };
        if kind == "net" {
            // Draws after every use of the depth network, each time on a new connection.
            let draw = |after: usize| {
                let t = std::time::Instant::now();
                let gpu = Gpu::new(instance(), None).unwrap();
                let r = Renderer::new(&gpu, Offscreen::FORMAT, &picture());
                let target = Offscreen::new(&gpu, 1024, 768);
                r.draw(&gpu, target.view(), &Look::relief([600.0, 450.0], 1.0), Eye { x: 60.0, y: 0.0, z: 600.0 });
                let i = target.read(&gpu).unwrap();
                println!("PROBE net: after {after} uses: {:.2} s, {:?} {:?}", t.elapsed().as_secs_f32(), i.get_pixel(50, 40).0, i.get_pixel(512, 384).0);
            };
            draw(0);
            let mut s = crate::nn::open(&crate::nn::model_path("da-v3-mono-large_fp16_opset21_optimized.onnx"), crate::nn::Device::Gpu).unwrap();
            println!("PROBE net: the network is loaded");
            draw(0);
            for n in 1..=21 {
                let t = std::time::Instant::now();
                let r = crate::scene::probe_depth(&mut s);
                println!("PROBE net: use {n}: {:.1} s {}", t.elapsed().as_secs_f32(), r.err().map_or(String::new(), |e| format!("{e:#}")));
                draw(n);
            }
            return;
        }
        if kind == "source" {
            let _ = log::set_logger(&Out);
            log::set_max_level(log::LevelFilter::Debug);
        }
        let t = std::time::Instant::now();
        let gpu = Gpu::new(instance(), None).unwrap();
        let info = gpu.adapter.get_info();
        let size = if kind == "small" { (64, 64) } else { (1024, 768) };
        let target = Offscreen::new(&gpu, size.0, size.1);
        let full = include_str!("shader.wgsl").to_owned();
        let cut = full.find("@fragment").unwrap();
        let used = "0.0 * (textureLoad(front_near, texel(p), 0).r + textureLoad(back_near, texel(p), 0).r + sample_back(p).r + sample_sharp(p).r)";
        let body = |b: &str| format!("{}@fragment\nfn fs(i: VsOut) -> @location(0) vec4<f32> {{\n    let p = (i.uv - 0.5) * view.screen.xy;\n{b}\n}}\n", &full[..cut]);
        let source = match &kind[..] {
            "plain" => body(&format!("    return vec4<f32>(0.2, 0.5, 0.8, 1.0) + {used};")),
            "sample" => body(&format!("    return vec4<f32>(sample_sharp(p).rgb, 1.0) + {used};")),
            "skip" => body("    if (view.eye.z > 1.0) { return vec4<f32>(0.2, 0.5, 0.8, 1.0); }\n    return vec4<f32>(trace(p).color, 1.0);"),
            "once" => body("    return vec4<f32>(trace(p).color, 1.0);"),
            _ => full.clone(),
        };
        let mut checks = wgpu::ShaderRuntimeChecks::checked();
        match &kind[..] {
            "unbounded" => checks.force_loop_bounding = false,
            "nochecks" => checks = wgpu::ShaderRuntimeChecks::unchecked(),
            _ => {}
        }
        let module = unsafe {
            gpu.device.create_shader_module_trusted(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(source.into()) }, checks)
        };
        let r = Renderer::with(&gpu, Offscreen::FORMAT, &picture(), module);
        wait(&gpu).unwrap();
        println!("PROBE {kind}: {} {:?} {}, ready after {:.2} s", info.name, info.device_type, info.driver_info, t.elapsed().as_secs_f32());
        let look = Look::relief([600.0, 450.0], 1.0);
        for x in [0.0, 0.0, 60.0, -120.0] {
            if kind == "rest" && x != 0.0 { continue }
            let t = std::time::Instant::now();
            if kind == "clear" {
                let mut enc = gpu.device.create_command_encoder(&Default::default());
                enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: target.view(),
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::GREEN), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                });
                gpu.queue.submit([enc.finish()]);
            } else {
                r.draw(&gpu, target.view(), &look, Eye { x, y: 0.0, z: 600.0 });
            }
            wait(&gpu).unwrap();
            let drawn = t.elapsed().as_secs_f32();
            let i = target.read(&gpu).unwrap();
            let at = |x: u32, y: u32| i.get_pixel(x * size.0 / 100, y * size.1 / 100).0;
            println!("PROBE {kind}: eye {x}: drawn {:.3} s, read {:.3} s, corner {:?} middle {:?} right {:?}", drawn, t.elapsed().as_secs_f32() - drawn, at(5, 5), at(50, 50), at(95, 60));
        }
    }

    #[test]
    fn the_photo_is_really_drawn() {
        // Without a graphics card there is nothing to test, except on a Mac: every one has it.
        let gpu = match Gpu::new(instance(), None) {
            Ok(g) => g,
            Err(e) if !cfg!(target_os = "macos") => return eprintln!("skipped: {e}"),
            Err(e) => panic!("{e}"),
        };
        let photo = picture();
        let r = Renderer::new(&gpu, Offscreen::FORMAT, &photo);
        let target = Offscreen::new(&gpu, 1024, 768);
        let look = Look::relief([600.0, 450.0], 1.0);
        let view = |x: f32| {
            r.draw(&gpu, target.view(), &look, Eye { x, y: 0.0, z: 600.0 });
            target.read(&gpu).unwrap()
        };
        // From the usual place it is the photo itself.
        let rest = view(0.0);
        for (x, y) in [(10, 10), (512, 384), (1000, 40), (300, 700)] {
            let (now, was) = (rest.get_pixel(x, y).0, ((y + photo.margin_y) * photo.w + x + photo.margin_x) as usize * 4);
            for c in 0..3 {
                assert!(now[c].abs_diff(photo.front[was + c]) <= 2, "{x}, {y}: {now:?} instead of {:?}", &photo.front[was..was + 3]);
            }
        }
        // From the side the disc uncovers the background beside it.
        let side = view(-120.0);
        assert!(rest.pixels().all(|p| p.0[2] < 100));
        let uncovered = side.pixels().filter(|p| p.0[2] > 150).count();
        assert!((1000..100_000).contains(&uncovered), "{uncovered} pixels of the background");
    }

    #[test]
    fn window_shows_things_where_a_real_one_would() {
        let look = Look::window([600.0, 340.0], 1.0, 1.0);
        for (x, z) in [(-80.0, 600.0), (120.0, 600.0), (60.0, 480.0)] {
            for w in [look.near, 0.95, 0.9999] {
                // A thing this far behind the glass, seen at point `u` from the usual place.
                let (u, depth) = (90.0, look.rest * w / (1.0 - w));
                let thing = u * (look.rest + depth) / look.rest;
                // The straight line from the eye to the thing passes the glass here.
                let p = x + (thing - x) * z / (z + depth);
                assert!((seen(&look, p, x, z, w) - u).abs() < 0.5);
            }
        }
        // The farthest things stand still in the room: they move on the screen as the head does.
        assert!((seen(&look, 90.0 + 70.0, 70.0, 600.0, look.far) - 90.0).abs() < 0.01);
    }

    #[test]
    fn nobody_looks_past_the_end_of_the_scene() {
        for screen in [[600.0, 340.0], [310.0, 175.0], [800.0, 335.0]] {
            for (shift, depth) in [(0.0, 1.0), (0.0, 2.0), (0.2, 1.0), (0.2, 2.0), (0.6, 1.0), (1.0, 0.0), (1.0, 2.0)] {
            let look = Look::window(screen, depth, shift);
            for x in [-900.0, -150.0, 0.0, 60.0, 900.0] {
                for y in [-500.0, 0.0, 90.0] {
                    for z in [150.0, 350.0, 520.0, 600.0, 900.0, 4000.0] {
                        let e = look.inside(margin(), Eye { x, y, z });
                        for (i, eye) in [e.x, e.y].into_iter().enumerate() {
                            let end = screen[i] / 2.0 * look.zoom * (1.0 + 2.0 * margin()[i]);
                            for p in [-screen[i] / 2.0, screen[i] / 2.0] {
                                for w in [look.far, look.near] {
                                    let u = seen(&look, p, eye, e.z, w);
                                    assert!(u.abs() <= end + 0.01, "{look:?} {x} {y} {z}: {u} beyond {end}");
                                }
                            }
                        }
                    }
                }
            }
            }
        }
    }

    #[test]
    fn ordinary_movements_are_followed_exactly() {
        for look in [0.2, 0.4, 0.7, 1.0].map(|shift| Look::window([600.0, 340.0], 1.0, shift)) {
        for (x, y) in [(0.0, 0.0), (50.0, 0.0), (-100.0, 0.0), (0.0, 55.0), (60.0, -40.0)] {
            let e = look.inside(margin(), Eye { x, y, z: 600.0 });
            assert!((e.x - x).abs() < 0.01 && (e.y - y).abs() < 0.01, "{e:?}");
        }
        assert!(look.inside(margin(), Eye { x: 160.0, y: 0.0, z: 600.0 }).x > 140.0);
        }
    }
}
