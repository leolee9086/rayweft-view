//! 测试插件只依赖公开接口，不取得 App，也不借用内建动作名。
use cordis::{Context, Plugin, PreparedPlugin};
use cordis_commands::{Commands, Source};
use rayweft_view::binding::{Binding, Pulse, Scope, Trigger, key};
use std::sync::{Arc, Mutex};
use winit::keyboard::KeyCode;
type Log = Arc<Mutex<Vec<&'static str>>>;

#[test]
fn scene_shortcuts_only_run_in_the_viewport() -> anyhow::Result<()> {
    let ctx = Context::new();
    let bus = Arc::new(Commands::default());
    crate::viewport_context::register(&ctx, &bus)?;
    let tmp = tempfile::tempdir()?;
    let mut input = super::Input::with_settings(
        bus.clone(),
        super::Settings::open(tmp.path().join("keys.json")),
    );
    assert!(bus.list(Source::Automation).is_empty());
    for (chord, command) in [
        (key(KeyCode::Delete), "selection_delete"),
        (key(KeyCode::KeyG).with(super::CTRL), "selection_group"),
        #[cfg(windows)]
        (key(KeyCode::KeyC).with(super::CTRL), "selection_copy"),
        #[cfg(windows)]
        (key(KeyCode::KeyV).with(super::CTRL), "selection_paste"),
    ] {
        for mode in ["orbit", "walk", "fly"] {
            assert_eq!(input.press(chord, mode, None).unwrap().name, command);
        }
        assert!(input.press(chord, "ui", None).is_none());
        assert!(input.press(chord, "material", None).is_none());
    }
    Ok(())
}
struct Probe;
impl Plugin for Probe {
    type Config = (Arc<Commands>, Log);
    type Input = Self::Config;
    type PrepareError = std::convert::Infallible;
    type ApplyError = std::io::Error;
    fn prepare(&self, c: Self::Config) -> Result<Self::Input, Self::PrepareError> {
        Ok(c)
    }
    async fn apply(&self, ctx: Context, (bus, log): &Self::Input) -> Result<(), Self::ApplyError> {
        let l = log.clone();
        Binding::listen(
            "标注测点",
            Scope::VIEW,
            Trigger::Press,
            [key(KeyCode::F7)],
            move |p| {
                assert_eq!(p, Pulse::Press(1.));
                l.lock().unwrap().push("测点");
                Ok(())
            },
        )
        .mount_local_only(&ctx, bus, "probe.mark", "测试原生按键捕获与释放")
        .map_err(std::io::Error::other)?;
        let l = log.clone();
        Binding::hold("预览测点", Scope::VIEW, [key(KeyCode::F8)], move |on| {
            l.lock().unwrap().push(if on { "开始" } else { "结束" })
        })
        .mount_local_only(&ctx, bus, "probe.preview", "测试原生按键捕获与释放")
        .map_err(std::io::Error::other)
    }
}
#[tokio::test]
async fn plugin_routes_drive_press_hold_and_unload() -> Result<(), cordis::BoxError> {
    let ctx = Context::new();
    let bus = Arc::new(Commands::default());
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("shortcuts.json");
    let remap = key(KeyCode::F9);
    let settings = serde_json::json!({"probe.mark": [remap]});
    std::fs::write(&path, serde_json::to_vec(&settings)?)?;
    // 插件的个人键暂时占用另一个命令的默认键；卸载后必须自动恢复。
    Binding::listen("常驻标记", Scope::VIEW, Trigger::Press, [remap], |_| {
        Ok(())
    })
    .mount_local_only(&ctx, &bus, "resident.mark", "测试原生按键捕获与释放")?;
    let mut input = super::Input::with_settings(bus.clone(), super::Settings::open(path));
    assert_eq!(input.hint("resident.mark"), "F9");
    let mut wake = input.notifications();
    let log = Log::default();
    for _ in 0..2 {
        let handle = ctx
            .spawn(PreparedPlugin::from_input(
                Probe,
                (bus.clone(), log.clone()),
            ))
            .await?;
        assert!(wake.has_changed()?);
        wake.borrow_and_update();
        assert!(input.sync());
        assert_eq!(input.describe().as_array().unwrap().len(), 3);
        assert_eq!(input.hint("resident.mark"), "未绑定");
        assert!(bus.list(Source::Automation).is_empty());
        assert!(input.press(key(KeyCode::F7), "orbit", None).is_none());
        let r = input.press(remap, "orbit", None).unwrap();
        r.local::<Binding>()
            .unwrap()
            .execute(&mut (), Pulse::Press(1.))?;
        input.press(key(KeyCode::F8), "orbit", None);
        assert_eq!(*log.lock().unwrap(), ["测点", "开始"]);
        handle.dispose().await?;
        assert!(wake.has_changed()?);
        wake.borrow_and_update();
        assert!(input.sync());
        assert_eq!(*log.lock().unwrap(), ["测点", "开始", "结束"]);
        log.lock().unwrap().clear();
        assert_eq!(input.describe().as_array().unwrap().len(), 1);
        assert_eq!(input.hint("resident.mark"), "F9");
        assert_eq!(
            input.press(remap, "orbit", None).unwrap().name,
            "resident.mark"
        );
    }
    Ok(())
}
