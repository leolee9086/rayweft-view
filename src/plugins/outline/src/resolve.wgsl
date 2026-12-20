// 每 8×8 输出像素共享几何判别，外加两像素笔触半径。相邻工作组不写同一个像素。
// 选中层先自遮挡；独立的遮挡层只负责裁线，不参与提线（遮挡者不产生假轮廓）。
@group(0) @binding(0) var front: texture_depth_2d;
@group(0) @binding(1) var blockers: texture_depth_2d;
@group(0) @binding(2) var plane: texture_2d<f32>;
struct Params {
    offset: f32, focal: f32, cosine: f32, scale: f32,
    width: vec2f, alpha: vec2f,
    origin: vec2f,
    view: vec2f, has_blockers: f32,
}
@group(0) @binding(3) var<uniform> style: Params;
@group(0) @binding(4) var coverage: texture_storage_2d<rgba8unorm, write>;

// 24×24 个深度样本；只有中间 16×16 会写入覆盖率。
const SIDE = 24u;
const N = SIDE * SIDE;
var<workgroup> depth: array<vec2f, N>;
var<workgroup> ink: array<atomic<u32>, 2u*16u*16u>;
var<workgroup> visible: atomic<u32>;


// q=1/w 在投影平面上是线性函数。斜率已除以当前 q，焦距以子像素计。
// 求出朝向相机的平面法线，不依赖绕序、顶点法线或导入的切线。
fn normal(s: vec2f, p: vec2i, size: vec2i) -> vec3f {
    let x = vec2f(p) + 0.5 - vec2f(size)*0.5;
    return normalize(vec3f(s * style.focal, 1.0 - dot(x,s)));
}

fn cross_edge(i: u32, j: u32, p: vec2i, step: vec2i, local: vec2i, size: vec2i) {
    let a = depth[i];
    let b = depth[j];
    if (a.x == 0.0 && b.x == 0.0) || (a.x <= a.y && b.x <= b.y) { return; }
    var t = 0.5;
    var crease = false;
    if min(a.x,b.x) > 0.0 {
        let sa = textureLoad(plane,p,0).rg / 2048.0;
        let sb = textureLoad(plane,p+step,0).rg / 2048.0;
        let q = vec2f(a.x,b.x) + style.offset;
        let da = q.x * dot(sa,vec2f(step));
        let db = q.y * dot(sb,vec2f(step));
        let delta = b.x - a.x;
        // 连续曲面上的两条切线在采样区间内相交，深度差必在两侧斜率之间。
        // 用区间外残差而非原始深度差，在掠射角、远景、斜平面上仍然成立。
        let residual = abs(delta - clamp(delta, min(da,db), max(da,db)));
        let tol = 0.0015*max(abs(da),abs(db)) + max(q.x,q.y)*(0.12/style.focal + 1.5e-6);
        if residual <= tol {
            // 平滑表面排除。先拒绝相同斜率，再做归一化点积。
            if all(sa == sb) || dot(normal(sa,p,size),normal(sb,p+step,size)) > style.cosine { return; }
            crease = true;
            // 两个面相交时求真正交点，避免斜棱吸附到半像素格。
            if abs(da-db) > tol { t = clamp((delta-db)/(da-db),0.0,1.0); }
        }
    }
    // 自遮挡的边只属于较近面；不能用远处可见面替前面已被挡住的线作证。
    let owner = select(b,a,a.x >= b.x);
    if !crease && owner.x <= owner.y { return; }
    // 交点只投到会覆盖的子样本，而不是让每个像素遍历整块边列表。
    // 无论重复几次，atomicMax 都保留同层的并集，避免高密网格把线画粗。
    let layer = select(0u,1u,crease);
    let r = 0.5*style.width[layer]*style.scale;
    if r <= 0.0 { return; }
    let reach = r+0.5;
    let s = i32(style.scale);
    let at = vec2f(local) + t*vec2f(step);
    let lo = max(vec2i(2*s),vec2i(ceil(at-reach)));
    let hi = min(vec2i(10*s-1),vec2i(floor(at+reach)));
    for (var y=lo.y; y<=hi.y; y++) {
        for (var x=lo.x; x<=hi.x; x++) {
            let v = vec2f(vec2i(x,y))-at;
            let d2 = dot(v,v);
            if d2 >= reach*reach { continue; }
            // 笔触越过轮廓时仍然逐子样本检查遮挡层，不能把选区透印到前景。
            let d = depth[u32(y*12*s+x)];
            if d.y >= select(owner.x,d.x,d.x>0.0) { continue; }
            let opacity = min(min(reach-sqrt(d2),1.0),2.0*r);
            let index = u32((y-2*s)*8*s+x-2*s);
            atomicMax(&ink[2u*index+layer],bitcast<u32>(opacity));
        }
    }
}

@compute @workgroup_size(8,8,1)
fn resolve(@builtin(local_invocation_index) id: u32,
           @builtin(local_invocation_id) lane: vec3u,
           @builtin(workgroup_id) group: vec3u,
           @builtin(global_invocation_id) gid: vec3u) {
    let size = vec2i(style.view*style.scale);
    let scale = u32(style.scale);
    let side = scale*12u;
    let offset = vec2u(style.origin);
    let origin = (vec2i(offset + group.xy*8u) - vec2i(2))*i32(scale);
    // WGSL 保证工作组变量为零初始值，无需单独清空 ink。
    var any_visible = false;
    for (var i=id; i<side*side; i+=64u) {
        let p = origin + vec2i(vec2u(i%side,i/side));
        let uv = clamp(p,vec2i(0),size-1);
        let z = textureLoad(front,uv,0);
        var blocker = 0.0;
        if style.has_blockers > 0.0 { blocker = textureLoad(blockers,uv,0); }
        depth[i] = vec2f(z,blocker);
        any_visible = any_visible || z > blocker;
    }
    if any_visible { atomicStore(&visible, 1u); }
    let pixel = offset + gid.xy;
    // 只有可见样本相邻的交点才可能落笔；空块也要清除上一帧覆盖率。
    workgroupBarrier();
    if atomicLoad(&visible) != 0u {
        for (var i=id; i<side*side; i+=64u) {
            let local = vec2i(vec2u(i%side,i/side));
            let p = origin + local;
            // 视口边界不是模型边界。
            if all(p >= vec2i(0)) && all(p < size) {
                if local.x+1<i32(side) && p.x+1<size.x { cross_edge(i,i+1u,p,vec2i(1,0),local,size); }
                if local.y+1<i32(side) && p.y+1<size.y { cross_edge(i,i+side,p,vec2i(0,1),local,size); }
            }
        }
    }
    workgroupBarrier();
    if any(pixel >= textureDimensions(coverage)) { return; }
    let base = lane.xy*scale;
    var alpha = vec2f(0.0);
    for (var y=0u; y<scale; y++) {
        for (var x=0u; x<scale; x++) {
            let sub = base + vec2u(x,y);
            let i = 2u*(sub.x+sub.y*8u*scale);
            let a = vec2u(atomicLoad(&ink[i]),atomicLoad(&ink[i+1u]));
            alpha += bitcast<vec2f>(a);
        }
    }
    textureStore(coverage,vec2i(pixel),vec4f(style.alpha*alpha/(style.scale*style.scale),0.0,0.0));
}
