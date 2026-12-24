//! 同一进程的主窗口和各工具窗使用同一实例标记。颜色仅作提示，路由使用 WindowId。
use winit::window::{Window, WindowAttributes};
pub fn instance() -> u32 {
    std::process::id()
}
pub fn rgb() -> [u8; 3] {
    // Windows PID 低位经常相同，使用乘法散列的高位选色。
    let slot = instance().wrapping_mul(0x9e37_79b9) >> 29;
    [
        [23, 85, 155],
        [123, 53, 143],
        [0, 104, 91],
        [158, 62, 43],
        [60, 67, 157],
        [124, 81, 16],
        [149, 43, 92],
        [48, 97, 42],
    ][slot as usize]
}
fn caption(text: &str) -> String {
    format!("[光纬 #{}] {text}", instance())
}
pub trait InstanceTitle {
    fn set_instance_title(&self, text: &str);
}
impl InstanceTitle for Window {
    fn set_instance_title(&self, text: &str) {
        self.set_title(&caption(text));
    }
}
pub fn attributes(title: &str) -> WindowAttributes {
    let attrs = Window::default_attributes().with_title(caption(title));
    #[cfg(windows)]
    let attrs = {
        use winit::platform::windows::{Color, WindowAttributesExtWindows};
        let [r, g, b] = rgb();
        attrs
            .with_title_background_color(Some(Color::from_rgb(r, g, b)))
            .with_title_text_color(Color::from_rgb(255, 255, 255))
    };
    attrs
}

/// Windows 的所属窗口只排在自己的视口前，能移到视口外，最小化时随主窗隐藏。
/// 不用全局置顶，也不用子窗口；前者会遮住其他程序，后者会被视口边缘裁切。
/// 创建时不主动拿焦点，避免中断吸管或手柄。点击面板仍可正常操作。
pub fn tool_attributes(
    title: &str,
    owner: winit::raw_window_handle::RawWindowHandle,
) -> anyhow::Result<WindowAttributes> {
    let attrs = attributes(title).with_active(false);
    #[cfg(windows)]
    let attrs = {
        use winit::platform::windows::WindowAttributesExtWindows;
        use winit::raw_window_handle::RawWindowHandle;
        let RawWindowHandle::Win32(viewport) = owner else {
            anyhow::bail!("工具窗的所属视口不是 Win32 窗口");
        };
        attrs.with_owner_window(viewport.hwnd.get())
    };
    #[cfg(not(windows))]
    let _ = owner;
    Ok(attrs)
}

#[cfg(test)]
#[path = "../tests/unit/window_group.rs"]
mod tests;
