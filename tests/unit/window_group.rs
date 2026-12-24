use super::*;
#[test]
fn instance_titles_share_owner() {
    let prefix = format!("[光纬 #{}] ", instance());
    for title in ["视口", "实体树", "材质"] {
        assert!(attributes(title).title.starts_with(&prefix));
    }
}

fn owner(hwnd: isize) -> winit::raw_window_handle::RawWindowHandle {
    use std::num::NonZeroIsize;
    use winit::raw_window_handle::{RawWindowHandle, Win32WindowHandle};
    // 仅构造属性值。数字不会传给操作系统，也不创建窗口或事件循环。
    RawWindowHandle::Win32(Win32WindowHandle::new(NonZeroIsize::new(hwnd).unwrap()))
}

#[test]
fn opening_tools_does_not_take_viewport_focus() {
    let tool = tool_attributes("材质调节", owner(17)).unwrap();
    assert!(!tool.active);
    assert!(tool.visible);
    assert_eq!(tool.title, attributes("材质调节").title);
    assert_eq!(tool.window_level, winit::window::WindowLevel::Normal);
    assert!(tool.parent_window().is_none());
}

#[cfg(windows)]
#[test]
fn reopening_uses_the_current_viewport_not_the_last_one() {
    use winit::platform::windows::WindowAttributesExtWindows;
    // winit 没有公开 owner 读取接口，使用同一版本生成对照值，不解析私有字段或地址。
    let reference = |hwnd| {
        let attrs = attributes("实体树")
            .with_active(false)
            .with_owner_window(hwnd);
        format!("{attrs:?}")
    };
    assert_ne!(reference(17), reference(23));
    for hwnd in [17, 23, 17] {
        let actual = tool_attributes("实体树", owner(hwnd)).unwrap();
        assert_eq!(format!("{actual:?}"), reference(hwnd));
    }
}

#[cfg(windows)]
#[test]
fn invalid_owner_does_not_silently_create_an_unowned_panel() {
    use winit::raw_window_handle::{RawWindowHandle, XlibWindowHandle};
    let wrong = RawWindowHandle::Xlib(XlibWindowHandle::new(17));
    assert!(tool_attributes("实体属性", wrong).is_err());
}
