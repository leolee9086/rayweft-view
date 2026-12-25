//! 无窗口交互只检查控件形状与输入事件。没有渲染后端接收纹理上传和释放，
//! 在帧边界明确消费这部分输出，保留原始画笔、裁剪区和响应供断言。
pub(crate) fn run(
    ctx: &egui::Context,
    input: egui::RawInput,
    paint: impl FnMut(&mut egui::Ui),
) -> egui::FullOutput {
    let mut out = ctx.run_ui(input, paint);
    out.textures_delta.clear();
    out
}
