// 只在显示变换之后合成；颜色为线性 RGB，输出附件为 sRGB。
@group(0) @binding(0) var mask: texture_2d<f32>;
@group(0) @binding(1) var<uniform> tint: vec4f;
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(p * 2.0 - 1.0, 0.0, 1.0);
}
@fragment fn fs(@builtin(position) p: vec4f) -> @location(0) vec4f {
    let a = textureLoad(mask, vec2i(p.xy), 0).rg;
    let stroke = max(a.x, a.y);
    if stroke == 0.0 { discard; }
    let ordinary = select(vec3f(1.0, 0.38, 0.032), vec3f(1.0, 0.26, 0.012), a.x >= a.y);
    let ink = select(ordinary, tint.rgb, tint.w > 0.0);
    // 部分覆盖的像素加少量深色衬底，使浅色和暖色模型仍有对比。
    // 不向邻域取色或扩张；覆盖率为零的被遮挡区域绝不着色。
    let backing = 0.74 * stroke * (1.0 - stroke);
    let alpha = backing + stroke;
    return vec4f((stroke*ink + backing*vec3f(0.012,0.016,0.024))/alpha, alpha);
}
