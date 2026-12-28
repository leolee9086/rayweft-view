//! 无需构造窗口或 GUI 即可初始化新文档、提交偏好或查询当前模式。
use super::super::{Controller, Edit};
use super::*;
use bevy_ecs::world::World;
use rayweft_view::hierarchy::Trees;

#[test]
fn preferences_default_to_direct_and_serialize_as_snake_case() {
    let prefs = Profile::default();
    assert_eq!(prefs.mode, SelectionMode::Direct);
    assert!(
        prefs.options.show_path
            && prefs.options.show_frame
            && prefs.options.fade
            && prefs.options.outside_exit
    );
    assert!((0.0..=1.0).contains(&prefs.options.fade_amount));
    let json = serde_json::to_string(&prefs).unwrap();
    assert!(json.contains("\"mode\":\"direct\""), "{json}");
    assert_eq!(serde_json::from_str::<Profile>(&json).unwrap(), prefs);
    assert_eq!(
        serde_json::to_string(&SelectionMode::Hierarchical).unwrap(),
        "\"hierarchical\""
    );
    // 缺字段沿用默认，未知字段忽略。
    let partial: Profile = serde_json::from_str(r#"{"show_frame":false,"future":1}"#).unwrap();
    assert!(!partial.options.show_frame);
    assert_eq!(partial.mode, SelectionMode::Direct);
}

#[test]
fn preferences_are_written_atomically_and_out_of_range_values_are_clamped() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(FILE);
    let expected = Profile {
        mode: SelectionMode::Hierarchical,
        options: Preferences {
            show_path: false,
            show_frame: false,
            fade: false,
            fade_amount: 0.8,
            outside_exit: false,
        },
    };
    write_prefs(&path, &expected).unwrap();
    assert_eq!(read_prefs(&path).unwrap(), expected);
    // 原子写入只留下目标文件，不遗留临时文件。
    let entries: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries, vec![std::ffi::OsString::from(FILE)]);

    std::fs::write(&path, r#"{"fade_amount":9.0}"#).unwrap();
    assert_eq!(read_prefs(&path).unwrap().options.fade_amount, 1.0);
    std::fs::write(&path, r#"{"fade_amount":-1}"#).unwrap();
    assert_eq!(read_prefs(&path).unwrap().options.fade_amount, 0.0);
    std::fs::write(&path, r#"{"fade_amount":null}"#).unwrap();
    assert!(read_prefs(&path).is_err(), "坏值不能被当成合法偏好");
    std::fs::write(&path, "{").unwrap();
    assert!(read_prefs(&path).is_err());
    assert_eq!(
        read_prefs(&dir.path().join("missing.json")).unwrap(),
        Profile::default()
    );
}

#[test]
fn reload_and_mode_changes_do_not_need_a_window() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(FILE);
    let load = || Controller {
        settings: Settings::with_storage(Some(path.clone())),
        click: None,
    };
    let mut app = load();
    let mut w = World::new();
    app.activate(&Trees, &mut w);
    assert_eq!(Trees.mode(&w), SelectionMode::Direct);
    assert!(!path.exists());
    assert!(
        app.apply(&Trees, &mut w, Edit::Mode(SelectionMode::Hierarchical))
            .unwrap()
    );
    app.settings.change(Setting::Fade(false));
    let mut other = World::new();
    let mut restarted = load();
    restarted.activate(&Trees, &mut other);
    assert_eq!(Trees.mode(&other), SelectionMode::Hierarchical);
    assert!(!restarted.options().fade);
    assert!(Trees.scope(&other).is_empty());
    assert_eq!(app.options(), restarted.options());
    // 文档模式可与下一次打开的默认模式不同。更改显示选项不得更改当前文档。
    Trees.set_mode(&mut other, SelectionMode::Direct);
    restarted.settings.change(Setting::ShowPath(false));
    assert_eq!(Trees.mode(&other), SelectionMode::Direct);
    assert_eq!(load().settings.default_mode(), SelectionMode::Hierarchical);
}

#[test]
fn only_explicit_changes_write_settings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(FILE);
    let mut settings = Settings::with_storage(Some(path.clone()));
    settings.remember(SelectionMode::Direct);
    assert!(!path.exists());
    settings.remember(SelectionMode::Hierarchical);
    assert_eq!(read_prefs(&path).unwrap().mode, SelectionMode::Hierarchical);
    std::fs::write(&path, r#"{"mode":"direct"}"#).unwrap();
    settings.change(Setting::Fade(true));
    assert_eq!(read_prefs(&path).unwrap().mode, SelectionMode::Direct);
    settings.change(Setting::FadeAmount(5.));
    assert_eq!(read_prefs(&path).unwrap().options.fade_amount, 1.);
}

#[test]
fn broken_preferences_fall_back_to_defaults_and_report_the_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(FILE);
    std::fs::write(&path, "not json").unwrap();
    let settings = Settings::with_storage(Some(path));
    assert_eq!(settings.options(), Preferences::default());
    assert!(
        settings
            .error
            .as_deref()
            .is_some_and(|message| message.contains("选择偏好"))
    );
    // 没有可用的设置目录时只是不持久化，不影响使用。
    let memory = Settings::with_storage(None);
    assert_eq!(memory.options(), Preferences::default());
    assert!(memory.error.is_none());
}
