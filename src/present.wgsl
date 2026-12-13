// LiveCore 输出已编码的 BGRA8。还原成线性 RGB，由 sRGB 交换链完成最终编码。
@group(0) @binding(0) var<storage,read> pixels: array<u32>;
@group(0) @binding(1) var<uniform> dims: vec4<u32>;
@vertex fn vs(@builtin(vertex_index) i:u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}
@fragment fn fs(@builtin(position) p:vec4f) -> @location(0) vec4f {
    // 仅预览做等比例适配，写盘原生积分不采样此缓冲。
    let source=vec2f(dims.xy);
    let dest=vec2f(dims.zw);
    let ratio=dest/source;
    let q=(p.xy-0.5*dest)/min(ratio.x,ratio.y)+0.5*source;
    if any(q<vec2f(0.0)) || any(q>=source){return vec4f(0.,0.,0.,1.);}
    let rgb=unpack4x8unorm(pixels[u32(q.y)*dims.x+u32(q.x)]).bgr;
    let linear=select(pow((rgb+0.055)/1.055,vec3f(2.4)),rgb/12.92,rgb<=vec3f(0.04045));
    return vec4f(linear,1.0);
}
