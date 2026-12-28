// 每 8×8 输出像素共享几何判别，外加两像素笔触半径。相邻工作组不写同一个像素。
// 选中层先自遮挡；独立的遮挡层只调节笔触强度，不参与提线（遮挡者不产生假轮廓）。
@group(0) @binding(0) var front: texture_depth_2d;
@group(0) @binding(1) var blockers: texture_depth_2d;
@group(0) @binding(2) var plane: texture_2d<f32>;
struct Params {
    origin: vec2f, end: vec2f, // 与 symbol.wgsl 共用当前有效矩形（右、下开区间）
    focal: f32, cosine: f32, scale: f32, has_blockers: f32,
    width: vec2f, alpha: vec2f,
    view: vec2f,
    hidden_alpha: f32, // 普通选区透出淡线，裁剪提示为零（严格遮挡）
}
@group(0) @binding(3) var<uniform> style: Params;
@group(0) @binding(4) var coverage: texture_storage_2d<rgba8unorm, write>;

// 24×24 个深度样本；只有中间 16×16 会写入覆盖率。
const SIDE = 24u;
const N = SIDE * SIDE;
var<workgroup> depth: array<vec2f, N>;
// 前两路按面板原宽落笔，后两路用同一交点和深度另算细笔，不能靠调透明度冒充收细。
// 分成四个连续平面，同一层相邻子像素落到相邻的共享内存字。
const LAYER = 16u * 16u;
var<workgroup> ink: array<atomic<u32>, 4u*LAYER>;
var<workgroup> visible: atomic<u32>;


// q=1/w 在投影平面上是线性函数。斜率已除以当前 q，焦距以子像素计。
// 求出朝向相机的平面法线，不依赖绕序、顶点法线或导入的切线。
fn normal(s: vec2f, p: vec2i, size: vec2i) -> vec3f {
    let x = vec2f(p) + 0.5 - vec2f(size)*0.5;
    return normalize(vec3f(s * style.focal, 1.0 - dot(x,s)));
}

fn coverage_at(d: f32, radius: f32) -> f32 {
    return clamp(radius + 0.5 - d, 0.0, min(1.0, 2.0*radius));
}

// 只对外形/开口量负空间。在跨边方向上找下一次有面的采样，超过三像素就
// 不再区分。必须读选中层而非遮挡层（遮挡者不能改变孔径），也不能只看本组。
// 有效投影之外没有选中几何；遇到视口或附件边界则视为开放，不虚构封口。
fn opening(p: vec2i, step: vec2i) -> f32 {
    let size = vec2i(textureDimensions(front));
    for (var k = 1; k < 3*i32(style.scale); k++) {
        let at = p + step*k;
        if any(at < vec2i(0)) || any(at >= size) { break; }
        if textureLoad(front,at,0) > 0.0 {
            return smoothstep(1.25,2.75,f32(k)/style.scale);
        }
    }
    return 1.0;
}

fn cross_edge(i: u32, j: u32, p: vec2i, step: vec2i, local: vec2i, size: vec2i) {
    let a = depth[i];
    let b = depth[j];
    if a.x == 0.0 && b.x == 0.0 { return; }
    let both_hidden = a.x <= a.y && b.x <= b.y;
    if both_hidden && style.hidden_alpha == 0.0 { return; }
    var t = 0.5;
    var crease = false;
    if min(a.x,b.x) > 0.0 {
        let sa = textureLoad(plane,p,0).rg / 2048.0;
        let sb = textureLoad(plane,p+step,0).rg / 2048.0;
        let q = vec2f(a.x,b.x);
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
    // 自遮挡边属于较近面；折棱则由相邻两个面共享。遮挡者不改变选中层的交点。
    let owner = select(b,a,a.x >= b.x);
    let hidden = select(owner.x <= owner.y, both_hidden, crease);
    if hidden && style.hidden_alpha == 0.0 { return; }
    // 交点只投到会覆盖的子样本，而不是让每个像素遍历整块边列表。
    // 无论重复几次，atomicMax 都保留同层的并集，避免高密网格把线画粗。
    let layer = select(0u,1u,crease);
    let r = 0.5*style.width[layer]*style.scale;
    if r <= 0.0 || style.alpha[layer] <= 0.0 { return; }
    let reach = r+0.5;
    let s = i32(style.scale);
    let at = vec2f(local) + t*vec2f(step);
    let lo = max(vec2i(2*s),vec2i(ceil(at-reach)));
    let hi = min(vec2i(10*s-1),vec2i(floor(at+reach)));
    // 邻组也会遇到保护带里的交点；只有笔触实际落入本组时才需要探开口。
    if any(lo > hi) { return; }
    // 单侧有面的是外形或开口，两侧有面但深度不连续的是内部遮挡。
    // 一个像素里可有多个角色相交；各自收细后再取并集，优先保住外形。
    var width = select(0.64,0.50,crease);
    if min(a.x,b.x) == 0.0 {
        let forward = a.x > 0.0;
        width = 0.84*opening(select(p,p+step,forward), select(-step,step,forward));
    }
    let fine = min(r, 0.5*width*style.scale);
    for (var y=lo.y; y<=hi.y; y++) {
        for (var x=lo.x; x<=hi.x; x++) {
            let v = vec2f(vec2i(x,y))-at;
            let d2 = dot(v,v);
            if d2 >= reach*reach { continue; }
            // 笔触可跨越前景边界：交点或落笔子样本被挡都只减弱一次。
            var strength = 1.0;
            if style.has_blockers > 0.0 {
                let d = depth[u32(y*12*s+x)];
                if hidden || d.y >= select(owner.x,d.x,d.x>0.0) {
                    strength = style.hidden_alpha;
                    if strength == 0.0 { continue; }
                }
            }
            let distance_px = sqrt(d2);
            let index = u32((y-2*s)*8*s+x-2*s) + layer*LAYER;
            atomicMax(&ink[index],bitcast<u32>(strength*coverage_at(distance_px,r)));
            if fine > 0.0 && distance_px < fine+0.5 {
                atomicMax(&ink[index+2u*LAYER],bitcast<u32>(strength*coverage_at(distance_px,fine)));
            }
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
        any_visible = any_visible || z > select(blocker,0.0,style.hidden_alpha > 0.0);
    }
    if any_visible { atomicStore(&visible, 1u); }
    let pixel = offset + gid.xy;
    // 透显模式也需处理整块被挡的选中层；空块也要清除上一帧覆盖率。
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
    var alpha = vec4f(0.0);
    for (var y=0u; y<scale; y++) {
        for (var x=0u; x<scale; x++) {
            let sub = base + vec2u(x,y);
            let i = sub.x+sub.y*8u*scale;
            let a = vec4u(atomicLoad(&ink[i]),atomicLoad(&ink[i+LAYER]),
                          atomicLoad(&ink[i+2u*LAYER]),atomicLoad(&ink[i+3u*LAYER]));
            alpha += bitcast<vec4f>(a);
        }
    }
    textureStore(coverage,vec2i(pixel),style.alpha.xyxy*alpha/(style.scale*style.scale));
}
