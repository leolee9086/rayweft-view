// 范围外淡化：读取整屏可见面遮罩，按强度把非范围对象混向底色。
// 颜色为线性 RGB，输出附件为 sRGB；只在呈现目标叠加，不写历史或导出目标。
@group(0) @binding(0) var mask: texture_2d<f32>;
@group(0) @binding(1) var<uniform> shade: vec4f;
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let q = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(q * 2.0 - 1.0, 0.0, 1.0);
}
@fragment fn fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let m = textureLoad(mask, vec2i(pos.xy), 0).r;
    let a = clamp(m, 0.0, 1.0) * clamp(shade.w, 0.0, 1.0);
    if a <= 0.0 { discard; }
    return vec4f(shade.rgb, a);
}
