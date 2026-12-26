//! 预览与选择插件共用的顶点契约、布局和材质组。
use std::ops::Range;
use wgpu as w;
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    pub color: [f32; 3],
    pub uv: [f32; 2],
}
#[derive(Clone, Debug)]
pub struct Batch {
    pub indices: Range<u32>,
    pub instances: Range<u32>,
    pub image: Option<usize>,
}

pub fn shader(device: &w::Device, fragment: &str) -> w::ShaderModule {
    device.create_shader_module(w::ShaderModuleDescriptor {
        label: Some("mesh geometry"),
        source: w::ShaderSource::Wgsl([include_str!("geometry.wgsl"), fragment].join("\n").into()),
    })
}

// 自动推导的绑定组只属于单条管线。预览和选区取样必须共用原图，
// 显式指定同一布局，避免选择一次再上传一份贴图。
pub fn geometry_layout(device: &w::Device) -> w::PipelineLayout {
    let entry = |binding, visibility, ty| w::BindGroupLayoutEntry {
        binding,
        visibility,
        ty,
        count: None,
    };
    let group = |entries: &[w::BindGroupLayoutEntry]| {
        device.create_bind_group_layout(&w::BindGroupLayoutDescriptor {
            label: Some("geometry"),
            entries,
        })
    };
    let vs = w::ShaderStages::VERTEX;
    let fs = w::ShaderStages::FRAGMENT;
    let camera = group(&[entry(
        0,
        vs,
        w::BindingType::Buffer {
            ty: w::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
    )]);
    let image = group(&[
        entry(
            0,
            fs,
            w::BindingType::Texture {
                sample_type: w::TextureSampleType::Float { filterable: true },
                view_dimension: w::TextureViewDimension::D2,
                multisampled: false,
            },
        ),
        entry(
            1,
            fs,
            w::BindingType::Sampler(w::SamplerBindingType::Filtering),
        ),
    ]);
    let storage = |binding, visibility| {
        entry(
            binding,
            visibility,
            w::BindingType::Buffer {
                ty: w::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
        )
    };
    // 实例区间与透明裁切参数只在顶点读一次，颜色、选区和遮挡深度共用。
    let visibility = group(&[
        storage(0, vs),
        storage(1, fs),
        storage(2, fs),
        storage(3, vs),
    ]);
    device.create_pipeline_layout(&w::PipelineLayoutDescriptor {
        label: Some("geometry"),
        bind_group_layouts: &[Some(&camera), Some(&image), Some(&visibility)],
        ..Default::default()
    })
}

pub fn geometry_pipeline(
    device: &w::Device,
    cache: Option<&w::PipelineCache>,
    layout: &w::PipelineLayout,
    shader: &w::ShaderModule,
    fragment: &str,
    target: Option<w::TextureFormat>,
    compare: w::CompareFunction,
) -> w::RenderPipeline {
    let targets = target.map(|f| [Some(f.into())]);
    device.create_render_pipeline(&w::RenderPipelineDescriptor {
            label: Some(fragment),
            layout: Some(layout),
            vertex: w::VertexState {
                module: shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
            buffers: &[
                Some(w::VertexBufferLayout {
                    array_stride: size_of::<Vertex>() as u64,
                    step_mode: w::VertexStepMode::Vertex,
                    attributes: &w::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2],
                }),
                Some(w::VertexBufferLayout {
                    array_stride: size_of::<[[f32; 4]; 4]>() as u64,
                    step_mode: w::VertexStepMode::Instance,
                    attributes: &w::vertex_attr_array![3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4],
                }),
            ],
            },
            fragment: Some(w::FragmentState {
                module: shader,
                entry_point: Some(fragment),
            targets: targets.as_ref().map_or(&[][..], |t| t.as_slice()),
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: Some(w::DepthStencilState {
                format: w::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(compare),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
                cache,
            })
}
