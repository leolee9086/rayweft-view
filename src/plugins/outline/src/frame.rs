//! 当前范围框：三维包围盒十二条棱的屏幕空间虚线框。
//! 每条棱先在 WGPU 齐次剪裁空间裁剪，再投影到物理像素并用一次实例化绘制成窄矩形；
//! 不采样场景、不写历史或导出目标，合成只在视口呈现目标发生。
use glam::{DVec2, DVec4};
use rayweft_render_device_api::Pipelines;
use wgpu as w;

/// 范围框。`corners` 的每个角是未除 w 的 WGPU 齐次剪裁坐标；编号 bit0=X高、
/// bit1=Y高、bit2=Z高。`size` 为视口物理像素尺寸，`dash` 为 0 时画实线。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameStyle {
    pub corners: [[f32; 4]; 8],
    pub size: [u32; 2],
    pub ink: [f32; 3],
    pub width: f32,
    pub dash: f32,
    pub duty: f32,
}

/// 包围盒十二条棱：连接仅相差一个角位 bit 的两个角。
const EDGES: [(usize, usize); 12] = [
    (0, 1),
    (2, 3),
    (4, 5),
    (6, 7),
    (0, 2),
    (1, 3),
    (4, 6),
    (5, 7),
    (0, 4),
    (1, 5),
    (2, 6),
    (3, 7),
];

const EDGE_VECTORS: usize = EDGES.len() * 2;
const UNIFORM_WORDS: usize = 12 + EDGE_VECTORS * 4;
const UNIFORM_SIZE: u64 = (UNIFORM_WORDS * 4) as u64;

/// 齐次 w 的下限，防止除零与近面之后的点。
const W_EPS: f64 = 1.0e-6;
/// 线宽与虚线周期的上限：避免异常输入让像素空间运算失去精度。
const MAX_WIDTH: f32 = 1.0e6;
const MAX_PERIOD: f32 = 1.0e6;
/// 短于该长度（物理像素）的投影段没有可画像素。
const MIN_LENGTH: f64 = 1.0e-4;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Segment {
    p0: [f32; 2],
    p1: [f32; 2],
    /// 裁剪后的起点相对原边锚点的虚线相位（物理像素，已对一个周期取模）。
    phase: f32,
}

fn safe_width(width: f32) -> Option<f32> {
    (width.is_finite() && width > 0.0).then(|| width.min(MAX_WIDTH))
}

fn ink_rgb(ink: [f32; 3]) -> [f32; 3] {
    ink.map(|v| if v.is_finite() { v } else { 0.0 })
}

/// 返回 (周期, 占空比)。dash 为 0 或非法时按实线处理。
fn dash_params(dash: f32, duty: f32) -> (f32, f32) {
    if dash.is_finite() && dash > 0.0 {
        let period = dash.clamp(2.0, MAX_PERIOD);
        let duty = if duty.is_nan() {
            0.0
        } else {
            duty.clamp(0.0, 1.0)
        };
        (period, duty)
    } else {
        (1.0, 1.0)
    }
}

/// 把一条棱裁到带笔触余量的视锥。深度与四条屏幕边共用一个参数区间，
/// 先裁再投影，防止眼平面后的原角在屏幕另一侧产生假线。
fn clip_edge(a: [f32; 4], b: [f32; 4], size: [u32; 2], width: f32, period: f64) -> Option<Segment> {
    let mut a = DVec4::from_array(a.map(f64::from));
    let mut b = DVec4::from_array(b.map(f64::from));
    // 原始起点越过眼平面时改用终点作锚。仅越出画面时绝不反向或重置虚线相位。
    if a.w < W_EPS {
        std::mem::swap(&mut a, &mut b);
    }
    if a.w < W_EPS {
        return None;
    }
    let half = DVec2::from_array(size.map(f64::from)) * 0.5;
    let margin = f64::from(width) * 0.5 + 1.5;
    let limit = DVec2::ONE + DVec2::splat(margin) / half;
    // 各裁面内侧的有向距离为正。WGPU 反向深度仍满足 0 <= z <= w。
    let planes = |p: DVec4| {
        [
            p.w - W_EPS,
            p.z,
            p.w - p.z,
            limit.x * p.w + p.x,
            limit.x * p.w - p.x,
            limit.y * p.w + p.y,
            limit.y * p.w - p.y,
        ]
    };
    let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
    for (left, right) in planes(a).into_iter().zip(planes(b)) {
        if left < 0. && right < 0. {
            return None;
        }
        if left < 0. {
            lo = lo.max(left / (left - right));
        } else if right < 0. {
            hi = hi.min(left / (left - right));
        }
        if lo >= hi {
            return None;
        }
    }
    let project = |p: DVec4| half * (DVec2::ONE + DVec2::new(p.x, -p.y) / p.w);
    let start = project(a.lerp(b, lo));
    let end = project(a.lerp(b, hi));
    if !start.is_finite() || !end.is_finite() || start.distance(end) < MIN_LENGTH {
        return None;
    }
    Some(Segment {
        p0: start.as_vec2().to_array(),
        p1: end.as_vec2().to_array(),
        phase: start.distance(project(a)).rem_euclid(period) as f32,
    })
}

fn same_point(a: [f32; 2], b: [f32; 2]) -> bool {
    const EPS: f32 = 1.0e-2;
    (a[0] - b[0]).abs() <= EPS && (a[1] - b[1]).abs() <= EPS
}

/// 两条棱投影到同一线段（含反向）时只保留一条，避免平面盒/沿轴投影重复叠色。
fn duplicate(a: &Segment, b: &Segment) -> bool {
    (same_point(a.p0, b.p0) && same_point(a.p1, b.p1))
        || (same_point(a.p0, b.p1) && same_point(a.p1, b.p0))
}

fn clip_edges(style: &FrameStyle) -> [Option<Segment>; 12] {
    let mut out = [None; 12];
    let Some(width) = safe_width(style.width) else {
        return out;
    };
    // 一个角无效也不画残缺的盒；实线模式不受占空比影响。
    let (period, duty) = dash_params(style.dash, style.duty);
    if style.size.contains(&0)
        || duty == 0.
        || !style.corners.iter().flatten().all(|x| x.is_finite())
    {
        return out;
    }
    for (index, &(a, b)) in EDGES.iter().enumerate() {
        let Some(segment) = clip_edge(
            style.corners[a],
            style.corners[b],
            style.size,
            width,
            period as f64,
        ) else {
            continue;
        };
        let repeated = out[..index]
            .iter()
            .flatten()
            .any(|other| duplicate(&segment, other));
        if !repeated {
            out[index] = Some(segment);
        }
    }
    out
}

impl FrameStyle {
    /// 这次绘制是否可能产生像素。
    pub fn visible(&self) -> bool {
        clip_edges(self).iter().any(Option::is_some)
    }
    /// 一次算完全套裁剪、去重与 uniform 打包；没有可见棱时返回 None。
    fn params(&self) -> Option<[f32; UNIFORM_WORDS]> {
        let segments = clip_edges(self);
        if !segments.iter().any(Option::is_some) {
            return None;
        }
        let mut out = [0.0; UNIFORM_WORDS];
        out[..3].copy_from_slice(&ink_rgb(self.ink));
        out[3] = safe_width(self.width)?;
        let (period, duty) = dash_params(self.dash, self.duty);
        out[4] = period;
        out[5] = duty;
        out[8] = self.size[0] as f32;
        out[9] = self.size[1] as f32;
        for (index, segment) in segments.iter().enumerate() {
            let Some(segment) = segment else {
                continue;
            };
            let offset = 12 + index * 8;
            out[offset..offset + 2].copy_from_slice(&segment.p0);
            out[offset + 2..offset + 4].copy_from_slice(&segment.p1);
            out[offset + 4] = segment.phase;
            out[offset + 5] = 1.0;
        }
        Some(out)
    }
    /// 三个公共 vec4（墨色与线宽、虚线与占空、视口）和十二条棱各两个 vec4：
    /// `p0.xy, p1.xy` 与 `phase, valid`。没有可见棱时返回全零。
    pub fn uniform(&self) -> [f32; UNIFORM_WORDS] {
        self.params().unwrap_or([0.0; UNIFORM_WORDS])
    }
}

struct Renderer {
    format: w::TextureFormat,
    pipeline: w::RenderPipeline,
    uniform: w::Buffer,
    bind: w::BindGroup,
}

impl Renderer {
    fn new(pipelines: &Pipelines, format: w::TextureFormat) -> Self {
        let device = pipelines.device();
        let shader = device.create_shader_module(w::include_wgsl!("frame.wgsl"));
        let pipeline = pipelines.build(|d, cache| {
            d.create_render_pipeline(&w::RenderPipelineDescriptor {
                label: Some("scope frame"),
                layout: None,
                vertex: w::VertexState {
                    module: &shader,
                    entry_point: Some("vs"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(w::FragmentState {
                    module: &shader,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(w::ColorTargetState {
                        format,
                        blend: Some(w::BlendState::ALPHA_BLENDING),
                        write_mask: w::ColorWrites::COLOR,
                    })],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache,
            })
        });
        let uniform = device.create_buffer(&w::BufferDescriptor {
            label: Some("scope frame"),
            size: UNIFORM_SIZE,
            usage: w::BufferUsages::UNIFORM | w::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind = device.create_bind_group(&w::BindGroupDescriptor {
            label: Some("scope frame"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[w::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        Self {
            format,
            pipeline,
            uniform,
            bind,
        }
    }
}

/// 视口私有的范围框资源。只在呈现目标叠加，静止累积帧不重新分配。
#[derive(Default)]
pub struct Frame {
    gpu: Option<Renderer>,
    cached: Option<FrameStyle>,
    visible: bool,
}

impl Frame {
    pub fn release(&mut self) {
        self.gpu = None;
        self.cached = None;
        self.visible = false;
    }
    pub fn draw(
        &mut self,
        pipelines: &Pipelines,
        queue: &w::Queue,
        format: w::TextureFormat,
        style: &FrameStyle,
        encoder: &mut w::CommandEncoder,
        color: &w::TextureView,
    ) {
        // 完全离屏时不建管线；静止帧连裁剪和打包也不重做。
        let new_format = self.gpu.as_ref().is_some_and(|g| g.format != format);
        if self.cached != Some(*style) || (new_format && self.visible) {
            self.cached = Some(*style);
            let Some(params) = style.params() else {
                self.visible = false;
                return;
            };
            if new_format {
                self.gpu = None;
            }
            let gpu = self
                .gpu
                .get_or_insert_with(|| Renderer::new(pipelines, format));
            queue.write_buffer(&gpu.uniform, 0, bytemuck::cast_slice(&params));
            self.visible = true;
        }
        if !self.visible {
            return;
        }
        let gpu = self.gpu.as_ref().expect("范围框管线");
        let mut pass = encoder.begin_render_pass(&w::RenderPassDescriptor {
            label: Some("scope frame"),
            color_attachments: &[Some(w::RenderPassColorAttachment {
                view: color,
                depth_slice: None,
                resolve_target: None,
                ops: w::Operations {
                    load: w::LoadOp::Load,
                    store: w::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&gpu.pipeline);
        pass.set_bind_group(0, &gpu.bind, &[]);
        pass.draw(0..6, 0..EDGES.len() as u32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Mat4, Vec3, Vec4};

    const SIZE: [u32; 2] = [800, 600];

    fn style(corners: [[f32; 4]; 8]) -> FrameStyle {
        FrameStyle {
            corners,
            size: SIZE,
            ink: [0.2, 0.6, 0.9],
            width: 2.0,
            dash: 8.0,
            duty: 0.5,
        }
    }

    fn cube(lo: [f32; 3], hi: [f32; 3]) -> [[f32; 4]; 8] {
        let mut corners = [[0.0; 4]; 8];
        for (index, corner) in corners.iter_mut().enumerate() {
            *corner = [
                if index & 1 != 0 { hi[0] } else { lo[0] },
                if index & 2 != 0 { hi[1] } else { lo[1] },
                if index & 4 != 0 { hi[2] } else { lo[2] },
                1.0,
            ];
        }
        corners
    }

    fn finite(style: &FrameStyle) -> bool {
        style.uniform().iter().all(|v| v.is_finite())
    }

    fn oblique_corners() -> [[f32; 4]; 8] {
        let eye = Vec3::new(3.2, 2.4, 4.1);
        let target = Vec3::new(0.0, 0.1, 0.0);
        let view = Mat4::look_at_rh(eye, target, Vec3::Y);
        let projection = Mat4::perspective_rh(
            45.0_f32.to_radians(),
            SIZE[0] as f32 / SIZE[1] as f32,
            0.1,
            100.0,
        );
        let vp = projection * view;
        cube([-1.0; 3], [1.0; 3]).map(|corner| (vp * Vec4::from_array(corner)).to_array())
    }

    #[test]
    fn twelve_edges_connect_one_bit_neighbours() {
        let mut pairs = std::collections::BTreeSet::new();
        for &(a, b) in &EDGES {
            assert_eq!((a ^ b).count_ones(), 1);
            pairs.insert((a.min(b), a.max(b)));
        }
        assert_eq!(pairs.len(), 12);
    }

    #[test]
    fn oblique_box_keeps_twelve_edges_and_slanted_sides() {
        let style = style(oblique_corners());
        let segments = clip_edges(&style);
        assert_eq!(segments.iter().filter(|s| s.is_some()).count(), 12);
        let margin = style.width * 0.5 + 1.5 + 1.0e-3;
        for segment in segments.iter().flatten() {
            for p in [segment.p0, segment.p1] {
                assert!(p[0] >= -margin && p[0] <= SIZE[0] as f32 + margin);
                assert!(p[1] >= -margin && p[1] <= SIZE[1] as f32 + margin);
                assert!(p[0].is_finite() && p[1].is_finite());
            }
        }
        // 斜视下至少一条棱在屏幕上同时改变 x 与 y，而不是轴对齐的二维矩形。
        assert!(segments.iter().flatten().any(|segment| {
            let dx = (segment.p1[0] - segment.p0[0]).abs();
            let dy = (segment.p1[1] - segment.p0[1]).abs();
            dx > 1.0 && dy > 1.0
        }));
        assert!(finite(&style));
    }

    #[test]
    fn edge_crossing_near_plane_is_clipped_and_anchored_at_front_corner() {
        let a = [-2.0, -1.0, 0.0, -1.0];
        let b = [0.5, 0.25, 0.0, 1.0];
        let segment = clip_edge(a, b, SIZE, 2.0, 8.0).expect("跨近面的棱");
        // 原终点 B 在前方，裁剪后作为起点锚点：ndc (0.5, 0.25)。
        let bx = (0.5 * 0.5 + 0.5) * SIZE[0] as f32;
        let by = (0.5 - 0.25 * 0.5) * SIZE[1] as f32;
        assert!((segment.p0[0] - bx).abs() < 1.0e-3);
        assert!((segment.p0[1] - by).abs() < 1.0e-3);
        // 另一端被像素外扩边界裁到左视口外，而不是负 w 投影出的假点。
        assert!((segment.p1[0] + 2.5).abs() < 1.0e-3);
        assert!((segment.p1[1] - 450.9375).abs() < 1.0e-2);
        assert!(segment.phase.abs() < 1.0e-3);
        // 整条棱都在眼后时不产生任何段。
        assert!(
            clip_edge(
                [0.0, 0.0, 0.0, -1.0],
                [0.5, 0.25, 0.0, -0.5],
                SIZE,
                2.0,
                8.0
            )
            .is_none()
        );
    }

    #[test]
    fn edge_beyond_far_plane_is_clipped_to_frustum() {
        let segment = clip_edge([-0.5, -0.5, 0.5, 1.0], [0.5, 0.5, 2.0, 1.0], SIZE, 2.0, 8.0)
            .expect("跨远面的棱");
        assert!((segment.p0[0] - 200.0).abs() < 1.0e-2);
        assert!((segment.p0[1] - 450.0).abs() < 1.0e-2);
        assert!((segment.p1[0] - 333.333_34).abs() < 1.0e-2);
        assert!((segment.p1[1] - 350.0).abs() < 1.0e-2);
    }

    #[test]
    fn reverse_depth_clips_at_the_actual_near_plane() {
        // z 固定为近距，w 是眼距；右端仍在眼前，但在近面以内，不能保留。
        let s = clip_edge([0., 0., 0.25, 0.5], [0.125, 0., 0.25, 0.125], SIZE, 1.5, 9.).unwrap();
        assert_eq!(s.p0, [400., 300.]);
        assert!((s.p1[0] - 533.333_3).abs() < 0.001);
        assert!(clip_edge([0., 0., 0.25, 0.2], [0.125, 0., 0.25, 0.125], SIZE, 1.5, 9.).is_none());
    }

    #[test]
    fn degenerate_and_invalid_boxes_emit_nothing_that_is_not_finite() {
        let point = [[0.25, -0.25, 0.0, 1.0]; 8];
        let flat = style(point);
        assert!(!flat.visible());
        assert!(clip_edges(&flat).iter().all(Option::is_none));
        assert!(finite(&flat));

        let mut boxy = style(cube([-0.5, -0.5, 0.1], [0.5, 0.5, 0.5]));
        assert!(boxy.visible());
        boxy.width = 0.0;
        assert!(!boxy.visible());
        boxy.width = f32::NAN;
        assert!(!boxy.visible());
        assert!(finite(&boxy));
        boxy.width = f32::INFINITY;
        assert!(!boxy.visible());
        assert!(finite(&boxy));
        boxy.width = 2.0;
        boxy.size = [0, 600];
        assert!(!boxy.visible());
        boxy.size = SIZE;
        boxy.corners[0] = [f32::NAN, 0.0, 0.0, 1.0];
        assert!(!boxy.visible());
        assert!(finite(&boxy));
        boxy.corners = [[f32::NAN; 4]; 8];
        assert!(!boxy.visible());
        assert!(finite(&boxy));
    }

    #[test]
    fn offscreen_box_is_removed_and_crossing_box_stops_at_viewport() {
        let outside = style(cube([2.0, -0.5, 0.1], [3.0, 0.5, 0.5]));
        assert!(!outside.visible());
        assert!(clip_edges(&outside).iter().all(Option::is_none));
        assert!(finite(&outside));

        let crossing = style(cube([0.5, -0.5, 0.1], [1.5, 0.5, 0.5]));
        let segments = clip_edges(&crossing);
        assert!(crossing.visible());
        let margin = crossing.width * 0.5 + 1.5 + 1.0e-3;
        for segment in segments.iter().flatten() {
            for p in [segment.p0, segment.p1] {
                assert!(p[0] >= -margin && p[0] <= SIZE[0] as f32 + margin);
                assert!(p[1] >= -margin && p[1] <= SIZE[1] as f32 + margin);
            }
        }
        // 越界部分被裁到视口外扩边界；没有额外的视口边框段。
        let limit = SIZE[0] as f32 + crossing.width * 0.5 + 1.5;
        assert!(segments.iter().flatten().any(|segment| {
            (segment.p0[0] - limit).abs() < 1.0e-3 || (segment.p1[0] - limit).abs() < 1.0e-3
        }));
        assert!(finite(&crossing));
    }

    #[test]
    fn coplanar_overlapping_edges_are_drawn_once() {
        let flat = style(cube([-0.5, -0.5, 0.25], [0.5, 0.5, 0.25]));
        let segments = clip_edges(&flat);
        assert_eq!(segments.iter().filter(|s| s.is_some()).count(), 4);
        for (index, a) in segments.iter().enumerate() {
            let Some(a) = a else { continue };
            for b in segments[..index].iter().flatten() {
                assert!(!duplicate(a, b));
            }
        }
        assert!(flat.visible());
        assert!(finite(&flat));
    }

    #[test]
    fn viewport_clipping_keeps_dash_phase_stable() {
        let period: f32 = 8.0;
        let edge = |shift: f32| {
            let ndc = shift / (SIZE[0] as f32 * 0.5);
            clip_edge(
                [-2.0 + ndc, 0.0, 0.0, 1.0],
                [2.0 + ndc, 0.0, 0.0, 1.0],
                SIZE,
                2.0,
                period as f64,
            )
            .expect("横棱")
        };
        let base = edge(0.0);
        assert!((base.phase - 5.5).abs() < 1.0e-3);
        // 整周期平移不改变相位，说明视口边缘裁剪没有重置或翻转锚点。
        let shifted = edge(80.0);
        assert!((shifted.phase - base.phase).abs() < 1.0e-3);
        // 平移 100 px 时相位只按周期前进 100 mod 8，而不是跳回 0。
        let other = edge(100.0);
        let expected = (base.phase - (100.0 % period)).rem_euclid(period);
        assert!((other.phase - expected).abs() < 1.0e-3);
        assert!((base.p0[0] + 2.5).abs() < 1.0e-3);
        assert!((shifted.p0[0] + 2.5).abs() < 1.0e-3);
        assert!(base.phase > 0.0);
    }

    #[test]
    fn uniform_packs_ink_dash_viewport_and_twelve_edges() {
        let mut style = style(oblique_corners());
        style.ink = [0.1, 0.2, 0.3];
        style.width = 1.5;
        style.dash = 9.0;
        style.duty = 0.55;
        let uniform = style.uniform();
        assert_eq!(uniform.len(), UNIFORM_WORDS);
        assert_eq!(&uniform[..6], &[0.1_f32, 0.2, 0.3, 1.5, 9.0, 0.55][..]);
        assert_eq!(uniform[6], 0.0);
        assert_eq!(uniform[7], 0.0);
        assert_eq!(&uniform[8..10], &[800.0_f32, 600.0][..]);
        assert!(uniform.iter().all(|v| v.is_finite()));
        for index in 0..12 {
            assert_eq!(uniform[12 + index * 8 + 5], 1.0);
        }
    }

    #[test]
    fn dash_parameters_are_finite_and_solid_when_disabled() {
        assert_eq!(dash_params(0.0, 0.5), (1.0, 1.0));
        assert_eq!(dash_params(-4.0, 0.5), (1.0, 1.0));
        assert_eq!(dash_params(f32::NAN, 0.5), (1.0, 1.0));
        assert_eq!(dash_params(f32::INFINITY, 0.5), (1.0, 1.0));
        assert_eq!(dash_params(9.0, 0.55), (9.0, 0.55));
        assert_eq!(dash_params(1.0, 2.0), (2.0, 1.0));
        assert_eq!(dash_params(9.0, f32::NAN), (9.0, 0.0));
        assert_eq!(dash_params(9.0, f32::INFINITY), (9.0, 1.0));
        assert_eq!(dash_params(9.0, -1.0), (9.0, 0.0));
    }
}
