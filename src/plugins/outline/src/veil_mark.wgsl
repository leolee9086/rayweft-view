// 同一个渲染通道的两条管线必须匹配相同的 R8 颜色附件。范围内可见面写 0。
@fragment fn inside_scope(input: Out) -> @location(0) f32 {
    _ = surface(input);
    return 0.0;
}

// 非范围实例的遮罩写入：只有比已记录的范围深度更近的可见面才写 1。
@fragment fn mark(input: Out) -> @location(0) f32 {
    _ = surface(input);
    return 1.0;
}
