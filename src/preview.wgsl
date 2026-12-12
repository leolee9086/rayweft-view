@group(0) @binding(0) var<uniform> clip_from_world: mat4x4<f32>;
@group(1) @binding(0) var albedo: texture_2d<f32>;
@group(1) @binding(1) var filter_mode: sampler;
struct Out {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) color: vec3f,
    @location(2) uv:vec2f,
};
@vertex fn vs(@location(0) position: vec3f, @location(1) color: vec3f, @location(2) uv:vec2f) -> Out {
    return Out(clip_from_world * vec4f(position, 1.0), position, color, uv);
}
// 首帧从位置导数取得面法线，允许缺少法线或仍在解码的资产。
@fragment fn fs(input: Out) -> @location(0) vec4f {
    let normal = normalize(cross(dpdx(input.world), dpdy(input.world)));
    let key = abs(dot(normal, normalize(vec3f(0.35, 0.7, 0.6))));
    let base=textureSample(albedo,filter_mode,input.uv);
    if (base.a<0.5){discard;}
    return vec4f(input.color * base.rgb * (0.24 + 0.76 * key), 1.0);
}
