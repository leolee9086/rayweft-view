@group(0) @binding(0) var<uniform> clip_from_world: mat4x4<f32>;
@group(1) @binding(0) var albedo: texture_2d<f32>;
@group(1) @binding(1) var filter_mode: sampler;
// 0 号表项是空区间；整批不裁时只绑定这一个表项。
struct Bounds {
    origin: vec4f, x: vec4f, y: vec4f, z: vec4f, lower: vec4f, upper: vec4f,
};
@group(2) @binding(0) var<storage, read> spans: array<vec2u>;
@group(2) @binding(1) var<storage, read> references: array<u32>;
@group(2) @binding(2) var<storage, read> volumes: array<Bounds>;
// 贴图可以跨材质共享。透明裁切属于实例，不属于纹理；普通网格共用一个默认值。
@group(2) @binding(3) var<storage, read> cutouts: array<vec2f>;
struct Out {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) color: vec3f,
    @location(2) uv:vec2f,
    @location(3) @interpolate(flat) span:vec2u,
    @location(4) @interpolate(flat) cutout:vec2f,
};
@vertex fn vs(@location(0) position: vec3f, @location(1) color: vec3f, @location(2) uv:vec2f,
    @location(3) c0:vec4f, @location(4) c1:vec4f, @location(5) c2:vec4f, @location(6) c3:vec4f, @builtin(instance_index) slot:u32) -> Out {
    if c3.w == 0.0 { return Out(vec4f(0.,0.,2.,1.),vec3f(0.),color,uv,vec2u(0u),vec2f(0.)); }
    let world = mat4x4f(c0,c1,c2,c3) * vec4f(position,1.0);
    let span = spans[min(slot, arrayLength(&spans) - 1u)];
    // 显示状态隐藏的槽位由顶点阶段整体移出裁剪体：不写颜色和深度，
    // 描边、范围遮罩与封口共用这份深度，也看不到隐藏几何。
    if span.x == 0xffffffffu { return Out(vec4f(0.,0.,2.,1.),vec3f(0.),color,uv,vec2u(0u),vec2f(0.)); }
    let cutout = cutouts[min(slot, arrayLength(&cutouts) - 1u)];
    return Out(clip_from_world * world, world.xyz, color, uv, span, cutout);
}

// 透明测试和几何裁剪在写颜色、斜率和两份深度之前统一完成。
fn surface(input: Out) -> vec3f {
    let base = textureSample(albedo, filter_mode, input.uv);
    if base.a * input.cutout.x < input.cutout.y { discard; }
    for (var i = input.span.x; i < input.span.y; i++) {
        let b = volumes[references[i]];
        let p = input.world - b.origin.xyz;
        let local = vec3f(dot(b.x.xyz, p), dot(b.y.xyz, p), dot(b.z.xyz, p));
        if any(local < b.lower.xyz) || any(local > b.upper.xyz) { discard; }
    }
    return base.rgb;
}
