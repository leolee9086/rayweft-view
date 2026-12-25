struct Params {
    size: vec2<u32>, trace_size: vec2<u32>,
    exposure: f32, automatic: u32, reset: u32, still: u32,
}
@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> radiance: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> guide: array<f32>;
@group(0) @binding(3) var<storage, read> ae: array<vec4<f32>>;
@group(0) @binding(4) var hdr: texture_storage_2d<rgba16float, write>;
@group(0) @binding(5) var velocity: texture_storage_2d<rgba32uint, write>;

@group(0) @binding(6) var previous: texture_2d<u32>;
@group(0) @binding(7) var current: texture_storage_2d<r32uint,write>;

@compute @workgroup_size(8,8)
fn pack(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= params.size) { return; }
    let size = vec2<f32>(params.size);
    let pixel = id.y * params.size.x + id.x;
    var exposure = params.exposure;
    if params.automatic != 0u { exposure = ae[0].x; }
    // 在线性域乘曝光，不经过屏幕色调映射或 8 位回读。
    let rgb = clamp(radiance[pixel].rgb * exposure, vec3<f32>(0.0), vec3<f32>(65504.0));
    // 运动缓冲按追踪尺寸紧排，位移单位却是输出像素。上一帧减当前帧，NDC 的 y 向上。
    let q = min(vec2<u32>((vec2<f32>(id.xy)+0.5)*vec2<f32>(params.trace_size)/size),params.trace_size-1u);
    let index = q.y*params.trace_size.x+q.x;
    var v: vec4<f32>;
    if params.still != 0u {
        // 静帧只需要判定背景。正距离为前景；重置标记令所有像素拒绝借用上一窗。
        v = vec4<f32>(0.0,0.0,guide[index],0.0);
    } else {
        let p = index*4u;
        v = vec4<f32>(guide[p],guide[p+1u],guide[p+2u],guide[p+3u]);
    }
    // HDR 的 alpha 只在桥内传递覆盖信息，不是材质透明度。
    // 仅对未命中且无反应区标记的背景使用原始显示变换。首帧、失去历史、
    // 极远几何和透明介质都不能仅因重投影无效而绕过前景增强。
    let background = v.z == 0.0 && v.w == 0.0;
    textureStore(hdr,id.xy,vec4<f32>(rgb,select(1.0,0.0,background)));
    // 天空同样使用 ThreeRT 已计算的远点重投影。非零深度标记避免重复进行天空矩阵变换。
    // 当前减前帧的位移以输出像素为单位，不能直接按追踪分辨率索引历史。
    // 不比较跨视角的原始 z（相机平移会改变它）；只拒绝可确定的天空/表面切换和反应区。
    let kind = select(1u,2u,v.z>0.0);
    let valid = v.w < 1.0 && v.z >= 0.0;
    textureStore(current,id.xy,vec4<u32>(select(0u,kind,valid)));
    let prev = vec2<f32>(id.xy)+0.5-v.xy;
    var accept = valid && params.reset==0u && all(prev>vec2<f32>(0.0)) && all(prev<size);
    if accept { accept = textureLoad(previous,vec2<i32>(prev),0).x == kind; }
    // 上游 velocity_unpack 通过 NDC 越界标记无历史；零运动本身是有效历史。
    let delta = select(vec2<f32>(4.0), v.xy * vec2<f32>(-2.0,2.0) / size, accept);
    textureStore(velocity,id.xy,vec4<u32>(1u,bitcast<u32>(max(v.z,1e-6)),bitcast<vec2<u32>>(delta)));
}
