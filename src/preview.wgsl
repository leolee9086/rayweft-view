// 首帧从位置导数取得面法线，允许缺少法线或仍在解码的资产。
@fragment fn fs(input: Out) -> @location(0) vec4f {
    let normal = normalize(cross(dpdx(input.world), dpdy(input.world)));
    let key = abs(dot(normal, normalize(vec3f(0.35, 0.7, 0.6))));
    let base=textureSample(albedo,filter_mode,input.uv);
    if (base.a<0.5){discard;}
    return vec4f(input.color * base.rgb * (0.24 + 0.76 * key), 1.0);
}
