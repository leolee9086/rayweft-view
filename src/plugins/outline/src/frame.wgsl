// 当前范围框：三维包围盒的十二条棱。CPU 在齐次空间裁到含笔触余量的视锥后投影，
// 顶点着色器把每条棱展开成窄矩形，片元在物理像素空间绘制等宽、等周期的抗锯齿虚线。
// 颜色为线性 RGB，输出附件为 sRGB；不采样场景深度或颜色，也不写历史与导出目标。
struct Params {
    ink: vec4f,   // rgb, 线宽（物理像素）
    dash: vec4f,  // 周期（物理像素）, 占空比
    size: vec4f,  // 视口物理像素尺寸
    edges: array<vec4f, 24>,
}
@group(0) @binding(0) var<uniform> p: Params;

// 线宽与端点两侧各留 1 px 抗锯齿余量。
const AA: f32 = 1.0;

struct VsOut {
    @builtin(position) position: vec4f,
    // 顶点已经在屏幕空间（w=1）。插值沿棱和垂直方向的像素距离，片元不再重复归一化。
    @location(0) local: vec2f,
    @location(1) @interpolate(flat) length_phase: vec2f,
}

@vertex
fn vs(
    @builtin(vertex_index) vertex: u32,
    @builtin(instance_index) instance: u32,
) -> VsOut {
    var result: VsOut;
    let e0 = p.edges[instance * 2u];
    let e1 = p.edges[instance * 2u + 1u];
    let a = e0.xy;
    let d = e0.zw - a;
    let len = length(d);
    if (e1.y < 0.5 || len < 1.0e-5) {
        result.position = vec4f(0.0, 0.0, 2.0, 1.0);
        return result;
    }
    let dir = d / len;
    let normal = vec2f(-dir.y, dir.x);
    let extent = p.ink.w * 0.5 + AA;
    var corners = array<vec2f, 6>(
        vec2f(0.0, -1.0),
        vec2f(0.0, 1.0),
        vec2f(1.0, 1.0),
        vec2f(0.0, -1.0),
        vec2f(1.0, 1.0),
        vec2f(1.0, -1.0)
    );
    let c = corners[vertex];
    let along = select(-AA, len + AA, c.x > 0.5);
    let pos = a + dir * along + normal * (extent * c.y);
    result.position = vec4f(
        pos.x / p.size.x * 2.0 - 1.0,
        1.0 - pos.y / p.size.y * 2.0,
        0.0,
        1.0,
    );
    result.local = vec2f(along, extent * c.y);
    result.length_phase = vec2f(len, e1.x);
    return result;
}

@fragment
fn fs(line: VsOut) -> @location(0) vec4f {
    let along = line.local.x;
    let perp = abs(line.local.y);
    let len = line.length_phase.x;
    // 线宽为完整的物理像素宽度：中心两侧各占一半，边缘 1 px 渐隐。
    let side = clamp(p.ink.w * 0.5 + 0.5 - perp, 0.0, 1.0);
    // 端点也按 1 px 渐隐；四边形在两端额外延伸 1 px 以容纳这段覆盖率。
    let cap = clamp(along + 0.5, 0.0, 1.0) * clamp(len - along + 0.5, 0.0, 1.0);
    let period = max(p.dash.x, 2.0);
    let duty = clamp(p.dash.y, 0.0, 1.0);
    var run = 1.0;
    if (duty <= 0.0) {
        run = 0.0;
    } else if (duty < 1.0) {
        // 把沿棱的像素距离折到周期中心，以到短划中心的绝对距离做两侧抗锯齿；
        // 不在 fract 的过零点切换，短划与间隔的边界连续。
        let folded = abs(fract((line.length_phase.y + along) / period + 0.5) - 0.5) * period;
        let dash_half = period * duty * 0.5;
        run = clamp(dash_half - folded + 0.5, 0.0, 1.0);
    }
    let stroke = side * cap * run;
    if (stroke <= 0.0) {
        discard;
    }
    return vec4f(p.ink.rgb, stroke);
}
