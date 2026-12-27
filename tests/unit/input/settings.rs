//! 按模式分派、改键持久化和插件路由的行为测试。
use super::*;
use std::path::Path;

impl Settings {
    fn commit(&mut self, rows: &mut [Row], next: Overrides) -> Result<()> {
        let write = self.prepare(rows, next)?;
        assert!(self.finish(rows, write.write()));
        Ok(())
    }
}
use winit::{
    event::{DeviceId, ElementState, MouseButton as M},
    keyboard::KeyCode as K,
};
const WALK: Scope = Scope::modes("行走 / 飞行", &["walk", "fly"]);
const PAINT: Scope = Scope::modes("吸管 / 油漆桶", &["sample", "paint"]);
fn input(path: &Path) -> Result<(cordis::Context, Input)> {
    let ctx = cordis::Context::new();
    let bus = Arc::new(Commands::default());
    Binding::state("加速", WALK, Trigger::Hold, [key(K::ShiftLeft)], 1u8).mount_local_only(
        &ctx,
        &bus,
        "boost",
        "测试本机输入映射与冲突",
    )?;
    Binding::state("前进", WALK, Trigger::Hold, [key(K::KeyW)], 2u8).mount_local_only(
        &ctx,
        &bus,
        "forward",
        "测试本机输入映射与冲突",
    )?;
    Binding::state("油漆桶", PAINT, Trigger::Hold, [key(K::ShiftLeft)], 3u8).mount_local_only(
        &ctx,
        &bus,
        "bucket",
        "测试本机输入映射与冲突",
    )?;
    Binding::native(
        "文本定位",
        Scope::region("ui", "界面"),
        "单击",
        [mouse(M::Left)],
    )
    .mount_local_only(&ctx, &bus, "text", "测试本机输入映射与冲突")?;
    Binding::listen(
        "选择实体",
        Scope::VIEW,
        Trigger::Click,
        [mouse(M::Left)],
        |_| Ok(()),
    )
    .mount_local_only(&ctx, &bus, "select", "测试本机输入映射与冲突")?;
    Binding::listen(
        "轨道旋转",
        Scope::VIEW,
        Trigger::Drag,
        [mouse(M::Left)],
        |_| Ok(()),
    )
    .mount_local_only(&ctx, &bus, "drag", "测试本机输入映射与冲突")?;
    Binding::listen(
        "保存",
        Scope::VIEW,
        Trigger::Press,
        [key(K::KeyS).with(CTRL | SHIFT)],
        |_| Ok(()),
    )
    .mount_local_only(&ctx, &bus, "save", "测试本机输入映射与冲突")?;
    Ok((
        ctx,
        Input::with_settings(bus, Settings::open(path.to_owned())),
    ))
}
#[test]
fn modes_hold_orders_and_pointer_release() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (_c, mut i) = input(&tmp.path().join("shortcuts.json"))?;
    let shift = key(K::ShiftLeft);
    let w = key(K::KeyW);
    for mode in ["fly", "walk"] {
        for pair in [[shift, w.with(SHIFT)], [w, shift]] {
            for c in pair {
                i.press(c, mode, None);
            }
            assert_eq!(i.states::<u8>().copied().sum::<u8>(), 3);
            assert_eq!(
                i.press(key(K::KeyS).with(CTRL | SHIFT), mode, None)
                    .unwrap()
                    .name,
                "save"
            );
            i.release(shift.key);
            assert_eq!(i.states::<u8>().copied().collect::<Vec<_>>(), [2]);
            i.context("sample");
            assert_eq!(i.states::<u8>().count(), 0);
            i.press(shift, "sample", None);
            i.context("paint");
            assert_eq!(i.states::<u8>().next(), Some(&3));
            i.clear();
            assert_eq!(i.states::<u8>().count(), 0);
        }
    }
    let m = mouse(M::Left);
    let p = PhysicalPosition::new(10., 10.);
    i.press(m, "walk", Some(p));
    assert!(i.motion(p, PhysicalPosition::new(13., 10.), 1.).is_none());
    assert_eq!(i.release(m.key).unwrap().name, "select");
    i.press(m, "walk", Some(p));
    i.press(shift, "walk", Some(p));
    let (r, x, y) = i.motion(p, PhysicalPosition::new(16., 10.), 1.).unwrap();
    assert_eq!((r.name, x, y), ("drag", 6., 0.));
    assert!(i.release(m.key).is_none());
    assert!(i.press.is_none());
    Ok(())
}
#[test]
fn record_conflict_search_reload_restore() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("shortcuts.json");
    let (_ctx, mut i) = input(&path)?;
    assert!(resolve(&i.rows, &Overrides::new()).conflicts.is_empty());
    for q in [
        "飞行 Shift",
        "forward",
        "油漆桶 吸管",
        "鼠标左键 只读",
        "轨道 拖动",
    ] {
        assert!(i.rows.iter().any(|r| r.matches(q)), "{q}");
    }
    let s = &mut i.settings;
    let mut overrides = Overrides::from([("forward".into(), vec![key(K::ShiftLeft)])]);
    assert!(s.commit(&mut i.rows, overrides.clone()).is_err());
    assert!(!path.exists());
    overrides.insert("forward".into(), vec![wheel(true)]);
    assert!(s.commit(&mut i.rows, overrides.clone()).is_err());
    s.record = Some(Recorder {
        name: "forward".into(),
        add: false,
        candidate: None,
    });
    assert!(s.record_event(&WindowEvent::MouseInput {
        device_id: DeviceId::dummy(),
        state: ElementState::Pressed,
        button: M::Back
    }));
    let k = s.record.as_ref().unwrap().candidate.unwrap();
    assert_eq!(k, mouse(M::Back));
    s.record_event(&WindowEvent::Focused(false));
    assert!(s.record.is_none());
    overrides.insert("forward".into(), vec![k]);
    overrides.insert("unloaded".into(), vec![key(K::F10)]);
    s.commit(&mut i.rows, overrides.clone())?;
    let (_ctx, mut j) = input(&path)?;
    assert_eq!(j.hint("forward"), "鼠标后退键");
    j.press(k, "fly", None);
    assert_eq!(j.states::<u8>().next(), Some(&2));
    overrides.insert("forward".into(), vec![]);
    j.settings.commit(&mut j.rows, overrides.clone())?;
    assert_eq!(j.hint("forward"), "未绑定");
    overrides.remove("forward");
    j.settings.commit(&mut j.rows, overrides)?;
    assert_eq!(j.hint("forward"), "W");
    assert_eq!(
        Settings::open(path.clone()).overrides["unloaded"],
        [key(K::F10)]
    );
    j.settings.commit(&mut j.rows, Overrides::new())?;
    assert!(Settings::open(path.clone()).overrides.is_empty());
    fs::write(&path, b"?")?;
    let (_ctx, j) = input(&path)?;
    assert!(j.settings.message.contains("读取失败"));
    assert_eq!(fs::read(&path)?, b"?");
    Ok(())
}

#[test]
fn rejected_or_failed_save_leaves_keys_unchanged_and_ready_to_retry() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("shortcuts.json");
    let (_ctx, mut i) = input(&path)?;
    let before = i.describe();
    let next = Overrides::from([("forward".into(), vec![key(K::F7)])]);
    let write = i.settings.prepare(&i.rows, next.clone())?;
    assert!(i.settings.prepare(&i.rows, Overrides::new()).is_err());
    fs::create_dir(&path)?;
    assert!(!i.settings.finish(&mut i.rows, write.write()));
    assert_eq!(before, i.describe());
    fs::remove_dir(&path)?;
    i.settings.commit(&mut i.rows, next)?;
    assert_ne!(before, i.describe());
    Ok(())
}

#[test]
fn hotplug_preserves_personal_keys_and_recovers_conflicting_default() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("shortcuts.json");
    let (_ctx, mut i) = input(&path)?;
    let mut personal = Overrides::from([
        ("forward".into(), vec![key(K::F7)]),
        ("bucket".into(), vec![key(K::F10)]),
    ]);
    let pending = i.settings.prepare(&i.rows, personal.clone())?;
    let plugin = cordis::Context::new();
    Binding::listen(
        "测点",
        WALK,
        Trigger::Press,
        [key(K::F7), key(K::F8)],
        |_| Ok(()),
    )
    .mount_local_only(&plugin, &i.bus, "probe.mark", "测试本机输入映射与冲突")?;
    assert!(i.sync());
    assert!(i.settings.finish(&mut i.rows, pending.write()));
    assert_eq!(i.settings.conflicts.len(), 1);
    assert_eq!(i.hint("probe.mark"), "F8");
    assert_eq!(i.hint("forward"), "F7");
    assert_eq!(i.hint("bucket"), "F10");
    personal.insert("save".into(), vec![key(K::F5)]);
    i.settings.commit(&mut i.rows, personal.clone())?;
    assert_eq!(Settings::open(path).overrides, personal);
    // 释放个人占用的键，插件的另一条默认键应自动重新生效。
    personal.remove("forward");
    i.settings.commit(&mut i.rows, personal)?;
    assert_eq!(i.hint("probe.mark"), "F7 / F8");
    assert!(i.settings.conflicts.is_empty());
    Ok(())
}
