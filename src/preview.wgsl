@group(0) @binding(0) var<uniform> clip_from_world: mat4x4<f32>;
@group(1) @binding(0) var albedo: texture_2d<f32>;
@group(1) @binding(1) var filter_mode: sampler;
struct Out {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) color: vec3f,
    @location(2) uv:vec2f,
};
@vertex fn vs(@location(0) position: vec3f, @location(1) color: vec3f, @location(2) uv:vec2f,
    @location(3) c0:vec4f, @location(4) c1:vec4f, @location(5) c2:vec4f, @location(6) c3:vec4f) -> Out {
    if c3.w == 0.0 { return Out(vec4f(0.,0.,2.,1.),vec3f(0.),color,uv); }
    let world = mat4x4f(c0,c1,c2,c3) * vec4f(position,1.0);
    return Out(clip_from_world * world, world.xyz, color, uv);
}
// 首帧从位置导数取得面法线，允许缺少法线或仍在解码的资产。
@fragment fn fs(input: Out) -> @location(0) vec4f {
    let normal = normalize(cross(dpdx(input.world), dpdy(input.world)));
    let key = abs(dot(normal, normalize(vec3f(0.35, 0.7, 0.6))));
    let base=textureSample(albedo,filter_mode,input.uv);
    if (base.a<0.5){discard;}
    return vec4f(input.color * base.rgb * (0.24 + 0.76 * key), 1.0);
}

// 选择与遮挡分开光栅化。片元位置的 w 是 1/clip.w，在投影三角形内严格仿射；
// 写相对斜率而非插值法线，跨 UV/法线缝、镜像和非均匀缩放都按实际几何判定。
@fragment fn plane(input: Out) -> @location(0) vec2f {
    let q = input.clip.w;
    let slope = vec2f(dpdxFine(q), dpdyFine(q)) * (2048.0 / q);
    if textureSample(albedo, filter_mode, input.uv).a < 0.5 { discard; }
    return clamp(slope, vec2f(-65504.0), vec2f(65504.0));
}

@fragment fn blocker(input: Out) {
    if textureSample(albedo, filter_mode, input.uv).a < 0.5 { discard; }
}
