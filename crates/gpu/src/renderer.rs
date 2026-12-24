//! Draws a render graph from the solver's buffers. No geometry passes through the CPU.

use crate::solver::{Buffer, GpuSolver, Kind, Slot, read_ranges};
use bytemuck::{Pod, Zeroable, bytes_of, cast_slice};
use layout_engine::constraint::NodeId;
use layout_engine::lower::Lowered;
use layout_engine::problem::NONE;
use layout_engine::render_graph::{DrawItem, Paint};
use wgpu::util::DeviceExt;

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Instance {
    pub fill: [f32; 4],
    pub border: [f32; 4],
    pub glyph: [f32; 4],
    pub uv: [f32; 4],
    pub node: u32,
    /// How many instances before this one its clipping box is. 0 if there is none.
    pub clip: u32,
    pub flow_item: u32,
    pub radius: f32,
    pub border_width: f32,
    pub shadow: f32,
    pub blur: f32,
    pub pad: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Camera {
    /// Physical pixel = world * zoom + pan.
    pub pan: [f32; 2],
    pub size: [f32; 2],
    pub pointer: [f32; 2],
    pub zoom: f32,
    pub instances: u32,
}

/// A glyph relative to the top left of its word, in world units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glyph {
    pub offset: [f32; 2],
    pub size: [f32; 2],
    /// Left, top, right, bottom in pixels of the atlas.
    pub uv: [f32; 4],
}

/// Single channel glyph coverage.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Atlas {
    pub size: [u32; 2],
    pub coverage: Vec<u8>,
}

/// One tree, ready to draw. It stays valid for as long as its part keeps its place in the solver.
#[derive(Clone, Debug, Default)]
pub struct Picture {
    pub instances: Vec<Instance>,
    /// The element each instance belongs to.
    pub owners: Vec<NodeId>,
}

impl Picture {
    /// Expands words into glyphs.
    pub fn new(items: &[DrawItem], lowered: &Lowered, slot: &Slot, glyphs: &[Vec<Glyph>]) -> Picture {
        let mut picture = Picture::default();
        let mut first_instance = Vec::with_capacity(items.len());
        for item in items {
            let first = picture.instances.len();
            first_instance.push(first);
            let base = Instance {
                node: slot.base(Kind::Variables) / 4 + item.node as u32,
                flow_item: NONE,
                ..Instance::zeroed()
            };
            match &item.paint {
                Paint::Box(style) => picture.instances.push(Instance {
                    fill: style.fill,
                    border: style.border,
                    radius: style.radius,
                    border_width: style.border_width,
                    shadow: style.shadow,
                    blur: style.blur,
                    ..base
                }),
                Paint::Word { word, color, .. } => {
                    picture.instances.extend(glyphs[*word].iter().map(|glyph| Instance {
                        fill: *color,
                        glyph: [glyph.offset[0], glyph.offset[1], glyph.size[0], glyph.size[1]],
                        uv: glyph.uv,
                        flow_item: slot.base(Kind::FlowItems) + lowered.words[*word].flow_item as u32,
                        ..base
                    }))
                }
            }
            if let Some(clip) = item.clip {
                for (i, instance) in picture.instances.iter_mut().enumerate().skip(first) {
                    instance.clip = (i - first_instance[clip]) as u32;
                }
            }
            picture.owners.resize(picture.instances.len(), item.id);
        }
        picture
    }
}

pub fn upload_atlas(device: &wgpu::Device, queue: &wgpu::Queue, atlas: &Atlas) -> wgpu::TextureView {
    let texture = device.create_texture_with_data(
        queue,
        &wgpu::TextureDescriptor {
            label: Some("glyphs"),
            size: wgpu::Extent3d { width: atlas.size[0], height: atlas.size[1], depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &atlas.coverage,
    );
    texture.create_view(&Default::default())
}

pub struct RenderPipelines {
    pub draw_layout: wgpu::BindGroupLayout,
    pub hit_layout: wgpu::BindGroupLayout,
    /// The texture that a render pipeline reads.
    pub source_layout: wgpu::BindGroupLayout,
    pub draw: wgpu::RenderPipeline,
    pub erase: wgpu::RenderPipeline,
    pub backdrop: wgpu::RenderPipeline,
    pub show: wgpu::RenderPipeline,
    pub format: wgpu::TextureFormat,
    pub hit: wgpu::ComputePipeline,
    pub sampler: wgpu::Sampler,
}

impl RenderPipelines {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> RenderPipelines {
        assert!(!format.is_srgb(), "colours are blended in gamma space, {format:?} would convert them twice");
        let module = device.create_shader_module(wgpu::include_wgsl!("render.wgsl"));
        let buffer = |binding, visibility, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let read_only = wgpu::BufferBindingType::Storage { read_only: true };
        let shared = |visibility| {
            vec![
                buffer(0, visibility, wgpu::BufferBindingType::Uniform),
                buffer(1, visibility, read_only),
                buffer(3, visibility, read_only),
            ]
        };

        let mut draw_entries = shared(wgpu::ShaderStages::VERTEX_FRAGMENT);
        draw_entries.push(buffer(2, wgpu::ShaderStages::VERTEX, read_only));
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        draw_entries.push(wgpu::BindGroupLayoutEntry { visibility: wgpu::ShaderStages::VERTEX_FRAGMENT, ..texture(4) });
        draw_entries.push(wgpu::BindGroupLayoutEntry {
            binding: 5,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        });
        let mut hit_entries = shared(wgpu::ShaderStages::COMPUTE);
        hit_entries.push(buffer(6, wgpu::ShaderStages::COMPUTE, wgpu::BufferBindingType::Storage { read_only: false }));

        let group_layout = |label, entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some(label), entries })
        };
        let pipeline_layout = |label, groups: &[Option<&wgpu::BindGroupLayout>]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: groups,
                immediate_size: 0,
            })
        };
        let draw_layout = group_layout("draw", &draw_entries);
        let source_layout = group_layout("source", &[texture(0)]);
        let hit_layout = group_layout("hit test", &hit_entries);
        let draw_pipeline_layout = pipeline_layout("draw", &[Some(&draw_layout), Some(&source_layout)]);
        let hit_pipeline_layout = pipeline_layout("hit test", &[Some(&hit_layout)]);

        let blended = wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING;
        let erased = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, ..wgpu::BlendComponent::OVER };
        let render = |vertex, fragment, topology, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fragment),
                layout: Some(&draw_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(vertex),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState { topology, ..Default::default() },
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let quad = wgpu::PrimitiveTopology::TriangleStrip;
        let draw = render("vertex", "fragment", quad, Some(blended));
        let erase = render("vertex", "erase", quad, Some(wgpu::BlendState { color: erased, alpha: erased }));
        let backdrop = render("backdrop_vertex", "backdrop", quad, None);
        let show = render("show_vertex", "show", wgpu::PrimitiveTopology::TriangleList, Some(blended));
        let hit = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("hit test"),
            layout: Some(&hit_pipeline_layout),
            module: &module,
            entry_point: Some("hit"),
            compilation_options: Default::default(),
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        RenderPipelines { draw_layout, hit_layout, source_layout, draw, erase, backdrop, show, format, hit, sampler }
    }
}

/// A texture that is drawn to and read from in turns.
pub struct Layer {
    pub view: wgpu::TextureView,
    pub group: wgpu::BindGroup,
}

impl Layer {
    pub fn new(device: &wgpu::Device, pipelines: &RenderPipelines, [width, height]: [u32; 2]) -> Layer {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("layer"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: pipelines.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("layer"),
            layout: &pipelines.source_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) }],
        });
        Layer { view, group }
    }

    pub fn begin<'a>(&self, encoder: &'a mut wgpu::CommandEncoder, load: wgpu::LoadOp<wgpu::Color>) -> wgpu::RenderPass<'a> {
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("layer"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        })
    }
}

/// What a scene is drawn on. Boxes can only blur what they are able to read back.
pub struct Canvas {
    pub size: [u32; 2],
    pub picture: Layer,
    /// Blurred along x. Drawing the box blurs it along y.
    pub backdrop: Layer,
}

impl Canvas {
    pub fn new(device: &wgpu::Device, pipelines: &RenderPipelines, size: [u32; 2]) -> Canvas {
        let layer = || Layer::new(device, pipelines, size);
        Canvas { size, picture: layer(), backdrop: layer() }
    }
}

/// Everything needed to draw a document.
pub struct Scene {
    pub draw_group: wgpu::BindGroup,
    pub hit_group: wgpu::BindGroup,
    pub camera: wgpu::Buffer,
    pub topmost: wgpu::Buffer,
    pub instance_count: u32,
    /// Instances that blur what is behind them, back to front.
    pub blurring: Vec<u32>,
}

impl Scene {
    /// `pictures` are drawn on top of each other in this order.
    pub fn new(
        device: &wgpu::Device,
        pipelines: &RenderPipelines,
        solver: &GpuSolver,
        pictures: &[&Picture],
        atlas: &wgpu::TextureView,
    ) -> Scene {
        let count: usize = pictures.iter().map(|picture| picture.instances.len()).sum();
        let instance_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("instances"),
            // Bindings must not be empty, but documents can be.
            size: (count.max(1) * size_of::<Instance>()) as u64,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: true,
        });
        let mut blurring = vec![];
        {
            let mut view = instance_buffer.get_mapped_range_mut(..).expect("mapped at creation");
            let mut first = 0;
            for picture in pictures {
                let bytes: &[u8] = cast_slice(&picture.instances);
                let start = first * size_of::<Instance>();
                view.slice(start..start + bytes.len()).copy_from_slice(bytes);
                let blurs = |i: &usize| picture.instances[*i].blur > 0.0;
                blurring.extend((0..picture.instances.len()).filter(blurs).map(|i| (first + i) as u32));
                first += picture.instances.len();
            }
        }
        instance_buffer.unmap();
        let make_buffer = |label, size: usize, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let camera = make_buffer("camera", size_of::<Camera>(), wgpu::BufferUsages::UNIFORM);
        let topmost = make_buffer("topmost", 4, wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
        let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
        let shared = [
            entry(0, camera.as_entire_binding()),
            entry(1, solver.buffer(Buffer::Bodies).as_entire_binding()),
            entry(3, instance_buffer.as_entire_binding()),
        ];
        let mut draw_entries = shared.to_vec();
        draw_entries.extend([
            entry(2, solver.buffer(Buffer::FlowPositions).as_entire_binding()),
            entry(4, wgpu::BindingResource::TextureView(atlas)),
            entry(5, wgpu::BindingResource::Sampler(&pipelines.sampler)),
        ]);
        let mut hit_entries = shared.to_vec();
        hit_entries.push(entry(6, topmost.as_entire_binding()));
        let group = |layout, entries: &[wgpu::BindGroupEntry]| {
            device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("scene"), layout, entries })
        };
        Scene {
            draw_group: group(&pipelines.draw_layout, &draw_entries),
            hit_group: group(&pipelines.hit_layout, &hit_entries),
            camera,
            topmost,
            instance_count: count as u32,
            blurring,
        }
    }

    pub fn set_camera(&self, queue: &wgpu::Queue, camera: Camera) {
        let camera = Camera { instances: self.instance_count, ..camera };
        queue.write_buffer(&self.camera, 0, bytes_of(&camera));
    }

    /// Every box that blurs waits for all that is behind it, and costs two more passes.
    pub fn draw(&self, pipelines: &RenderPipelines, encoder: &mut wgpu::CommandEncoder, canvas: &Canvas) {
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        let first = self.blurring.first().copied().unwrap_or(self.instance_count);
        {
            let mut pass = canvas.picture.begin(encoder, clear);
            pass.set_bind_group(0, &self.draw_group, &[]);
            pass.set_bind_group(1, &canvas.backdrop.group, &[]);
            pass.set_pipeline(&pipelines.draw);
            pass.draw(0..4, 0..first);
        }
        for (i, box_index) in self.blurring.iter().copied().enumerate() {
            {
                let mut pass = canvas.backdrop.begin(encoder, clear);
                pass.set_bind_group(0, &self.draw_group, &[]);
                pass.set_bind_group(1, &canvas.picture.group, &[]);
                pass.set_pipeline(&pipelines.backdrop);
                pass.draw(0..4, box_index..box_index + 1);
            }
            let end = self.blurring.get(i + 1).copied().unwrap_or(self.instance_count);
            let mut pass = canvas.picture.begin(encoder, wgpu::LoadOp::Load);
            pass.set_bind_group(0, &self.draw_group, &[]);
            pass.set_bind_group(1, &canvas.backdrop.group, &[]);
            pass.set_pipeline(&pipelines.erase);
            pass.draw(0..4, box_index..box_index + 1);
            pass.set_pipeline(&pipelines.draw);
            pass.draw(0..4, box_index..end);
        }
    }

    /// Puts the finished canvas over the viewport of `pass`.
    pub fn show(&self, pipelines: &RenderPipelines, pass: &mut wgpu::RenderPass<'_>, canvas: &Canvas) {
        pass.set_pipeline(&pipelines.show);
        pass.set_bind_group(0, &self.draw_group, &[]);
        pass.set_bind_group(1, &canvas.picture.group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Index of the topmost instance under `camera.pointer`, which is in world units.
    pub fn hit_test(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pipelines: &RenderPipelines,
        camera: Camera,
    ) -> Option<usize> {
        self.set_camera(queue, camera);
        queue.write_buffer(&self.topmost, 0, bytes_of(&0u32));
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipelines.hit);
            pass.set_bind_group(0, &self.hit_group, &[]);
            pass.dispatch_workgroups(self.instance_count.div_ceil(64), 1, 1);
        }
        queue.submit([encoder.finish()]);
        let topmost: u32 = read_ranges(device, queue, &self.topmost, &[0..1])[0];
        topmost.checked_sub(1).map(|index| index as usize)
    }
}
