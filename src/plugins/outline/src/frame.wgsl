// 当前范围框：屏幕空间虚线框，独立于选区描边。颜色为线性 RGB，输出附件为 sRGB。
// 只读一个矩形与线宽，不采样场景深度或颜色，也不写历史与导出目标。
struct Params {
    rect: vec4f, // min.xy, max.xy，物理像素，左上原点
    ink: vec4f,  // rgb, 线宽 px
    dash: vec4f, // 周期 px, 占空比
};
@group(0) @binding(0) var<uniform> p: Params;

@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let q = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(q * 2.0 - 1.0, 0.0, 1.0);
}

// 矩形内的覆盖率：边界向内 1 px 由 0 升到 1，外侧为 0。
fn inside(pt: vec2f, lo: vec2f, hi: vec2f) -> f32 {
    let d = min(min(pt.x - lo.x, hi.x - pt.x), min(pt.y - lo.y, hi.y - pt.y));
    return clamp(d + 0.5, 0.0, 1.0);
}

@fragment fn fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let pt = pos.xy;
    let lo = p.rect.xy;
    let hi = p.rect.zw;
    let outer = inside(pt, lo, hi);
    let w = vec2f(p.ink.w);
    let inner = inside(pt, lo + w, hi - w);
    let band = clamp(outer - inner, 0.0, 1.0);
    // 沿最近的边排线：竖边按 y，横边按 x；每个角从短划开始。
    let dx = min(pt.x - lo.x, hi.x - pt.x);
    let dy = min(pt.y - lo.y, hi.y - pt.y);
    let t = select(pt.x, pt.y, dx < dy);
    let period = max(p.dash.x, 2.0);
    let duty = clamp(p.dash.y, 0.0, 1.0);
    let phase = fract(t / period);
    // 每像素相位前进 1/周期；短划两端据此留 1 px 抗锯齿。满占空比即实线。
    let run = select(clamp((duty - phase) * period + 0.5, 0.0, 1.0), 1.0, duty >= 1.0);
    let stroke = band * run;
    if stroke <= 0.0 { discard; }
    return vec4f(p.ink.rgb, stroke);
}
