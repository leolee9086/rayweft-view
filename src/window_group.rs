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
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn instance_titles_share_owner() {
        let prefix = format!("[光纬 #{}] ", instance());
        for title in ["视口", "实体树", "材质"] {
            assert!(attributes(title).title.starts_with(&prefix));
        }
    }
}
