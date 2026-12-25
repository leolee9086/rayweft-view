// 对应 ThreeRT 的 first_depth：三角编号拆成两个精确的 16 位浮点整数。
// 只取本次中心，邻域像素由它们自己的积分工作窗负责。
struct Params { local: vec2<u32>, size: vec2<u32>, pitch: u32 }
@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> first: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read_write> distances: array<f32>;

@compute @workgroup_size(8,8)
fn capture(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= params.size) { return; }
    let p = id.xy + params.local;
    let i = (p.y * params.pitch + p.x) * 2u;
    let hit = first[i];
    let miss = hit.w == 65535.0 && first[i + 1u].x == 65535.0;
    distances[id.y * params.size.x + id.x] = select(hit.x, 0.0, miss);
}
