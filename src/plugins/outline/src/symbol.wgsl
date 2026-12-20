// 从当前帧可见交点的笔触并集估计局部墨量。只在重解时运行，静帧只读最终 RG。
@group(0) @binding(0) var strokes: texture_2d<f32>;
@group(0) @binding(1) var linear: sampler;
@group(0) @binding(2) var<uniform> bounds: vec4f;

// 在物理像素上积分。每个非轴向取样点恰好平均相邻 2×2 像素，轴上为 1×2。
// 矩形外是未更新的旧值；裁到当前解的边缘像素（局部解已留空白保护带）。
fn mass(p: vec2f, inv: vec2f) -> vec2f {
    let uv = clamp(p, bounds.xy + 0.5, bounds.zw - 0.5)*inv;
    let a = textureSampleLevel(strokes,linear,uv,0.0);
    return max(a.rb,a.ga);
}

// 一次四重旋转对称采样。xy 为一阶矩（单侧空白），zw 是二倍角方向矩
// （相反方向归于同一条直线）。长棱、孤立细杆的负担低于等墨量的交叉碎线。
fn ring(p: vec2f, inv: vec2f, d: vec2f, weight: f32, moments: ptr<function,vec4f>) -> vec2f {
    let n = normalize(d);
    let t = vec2f(-d.y,d.x);
    let x = mass(p+d,inv);
    let y = mass(p+t,inv);
    let z = mass(p-d,inv);
    let w = mass(p-t,inv);
    let first = (x.x-z.x)*n + (y.x-w.x)*vec2f(-n.y,n.x);
    let second = (x.x+z.x-y.x-w.x)*vec2f(n.x*n.x-n.y*n.y,2.0*n.x*n.y);
    *moments += weight*vec4f(first,second);
    return weight*(x+y+z+w);
}

@fragment fn simplify(@builtin(position) position: vec4f) -> @location(0) vec2f {
    let p = position.xy;
    let a = textureLoad(strokes,vec2i(p),0);
    if max(a.r,a.g) == 0.0 { return vec2f(0.0); }
    // 跳过中央 5×5 的自身笔迹和最远的四角。环随每个像素走，不做分块配额。
    let inv = 1.0/vec2f(textureDimensions(strokes));
    var m = vec4f(0.0);
    var sum = ring(p,inv,vec2f(3.5,0.0),0.5,&m);
    sum += ring(p,inv,vec2f(3.5, 1.5),1.0,&m);
    sum += ring(p,inv,vec2f(3.5,-1.5),1.0,&m);
    sum += ring(p,inv,vec2f(3.5, 3.5),1.0,&m);
    sum += ring(p,inv,vec2f(5.5,0.0),0.5,&m);
    sum += ring(p,inv,vec2f(5.5, 1.5),1.0,&m);
    sum += ring(p,inv,vec2f(5.5,-1.5),1.0,&m);
    sum += ring(p,inv,vec2f(5.5, 3.5),1.0,&m);
    sum += ring(p,inv,vec2f(5.5,-3.5),1.0,&m);
    // 直线两端的二倍角同向，孤件则只有偏向一侧的少量支撑。
    let area = sum.x/32.0;
    let long_axis = length(m.zw)/32.0;
    let bias = length(m.xy)/32.0;
    let scattered = area - 0.86*long_axis - 0.8*bias;
    // 均匀半环的一阶矩模长等于其质量的 2/π，把空白一侧摊薄的密度补回来。
    // 只有单侧已挤满、或邻笔收细后几乎全消失（连续窄缝），才按峰值分级。
    // 仅看峰值会把一块干净面上的小凸片误认作孔阵；仅看平均则会多画一圈框。
    let peak = area + 1.5707963*bias;
    let narrow = 1.0 - smoothstep(0.06,0.26,sum.y/max(sum.x,0.001));
    let crowded = max(smoothstep(0.52,0.68,peak),1.20*narrow);
    let load = max(scattered,peak*crowded);
    // 精细笔芯已按负空间区分大小孔，满覆盖也不能一并抹掉仍可读的外形。
    let thin = mix(a.rg,a.ba,smoothstep(0.20,0.48,load));
    return thin * (1.0 - 0.48*smoothstep(0.58,1.0,load));
}
