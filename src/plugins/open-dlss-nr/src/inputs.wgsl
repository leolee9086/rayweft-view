struct Params {
    size: vec2<u32>, trace_size: vec2<u32>,
    exposure: f32, automatic: u32, pad: vec2<u32>,
}
@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> radiance: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> motion: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read> ae: array<vec4<f32>>;
@group(0) @binding(4) var hdr: texture_storage_2d<rgba16float, write>;
@group(0) @binding(5) var velocity: texture_storage_2d<rgba32uint, write>;

@compute @workgroup_size(8,8)
fn pack(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= params.size) { return; }
    let size = vec2<f32>(params.size);
    let pixel = id.y * params.size.x + id.x;
    var exposure = params.exposure;
    if params.automatic != 0u { exposure = ae[0].x; }
    // 在线性域乘曝光，不经过屏幕色调映射或 8 位回读。
    let rgb = clamp(radiance[pixel].rgb * exposure, vec3<f32>(0.0), vec3<f32>(65504.0));
    textureStore(hdr,id.xy,vec4<f32>(rgb,1.0));
    // 运动缓冲按追踪尺寸紧排，位移单位却是输出像素。上一帧减当前帧，NDC 的 y 向上。
    let q = min(vec2<u32>((vec2<f32>(id.xy)+0.5)*vec2<f32>(params.trace_size)/size),params.trace_size-1u);
    let v = motion[q.y*params.trace_size.x+q.x];
    // 天空同样使用 ThreeRT 已计算的远点重投影。非零深度标记避免重复进行天空矩阵变换。
    let delta = select(v.xy * vec2<f32>(-2.0,2.0) / size, vec2<f32>(4.0), v.w>=1.0);
    textureStore(velocity,id.xy,vec4<u32>(1u,bitcast<u32>(max(v.z,1e-6)),bitcast<vec2<u32>>(delta)));
}
