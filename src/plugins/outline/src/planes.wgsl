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
