// 上游合成结果是显示编码 RGBA，原生呈现器消费 BGRA 字节，不再做一次 gamma 转换。
@group(0) @binding(0) var image: texture_2d<f32>;
@group(0) @binding(1) var<storage,read_write> display: array<u32>;
@compute @workgroup_size(8,8)
fn present(@builtin(global_invocation_id) id:vec3<u32>) {
    let size = textureDimensions(image);
    if any(id.xy >= size) { return; }
    display[id.y*size.x+id.x] = pack4x8unorm(textureLoad(image,id.xy,0).bgra);
}
