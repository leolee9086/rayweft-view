@group(0) @binding(0) var<uniform> clip_from_world: mat4x4<f32>;
struct Out {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) color: vec3f,
};
@vertex fn vs(@location(0) position: vec3f, @location(1) color: vec3f) -> Out {
    return Out(clip_from_world * vec4f(position, 1.0), position, color);
}
// 首帧从位置导数取得面法线，允许缺少法线或仍在解码的资产。
@fragment fn fs(input: Out) -> @location(0) vec4f {
    let normal = normalize(cross(dpdx(input.world), dpdy(input.world)));
    let key = abs(dot(normal, normalize(vec3f(0.35, 0.7, 0.6))));
    return vec4f(input.color * (0.24 + 0.76 * key), 1.0);
}
