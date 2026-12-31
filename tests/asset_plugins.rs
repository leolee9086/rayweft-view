//! 可选实测：调用安装包、实际编辑材质、撤销重做，再由不认识插件的宿主读回。
//! 输入路径由本机指定；不下载素材，不在工程中添加专有测试资产。
use anyhow::{Context, Result, ensure};
use rayweft_material_api::{Edit, Recipe};
use rayweft_view::{
    archive::Usd,
    camera::Orbit,
    device::{self, Workload},
    import::{Importers, ModelFormat},
    materials::{Bridge, FileIntent},
    trace::Trace,
};
use std::{env, path::PathBuf};

fn input(key: &str) -> Result<PathBuf> {
    Ok(env::var_os(key)
        .with_context(|| format!("请指定 {key}"))?
        .into())
}

fn same(a: &Recipe, b: &Recipe) -> Result<()> {
    ensure!(
        a.settings == b.settings,
        "材质参数不同：{:?} / {:?}",
        a.settings,
        b.settings
    );
    ensure!(
        a.maps == b.maps && a.height_map == b.height_map,
        "纹理像素或绑定发生变化"
    );
    Ok(())
}

#[test]
#[ignore = "需要硬件光追、本地已安装的两个读取器及可普通读取的测试资产"]
fn external_material_edit_history_and_portable_copy() -> Result<()> {
    let plugins = input("RAYWEFT_TEST_PLUGINS")?;
    let model = input("RAYWEFT_TEST_MODEL")?;
    let material = input("RAYWEFT_TEST_MATERIAL")?;
    let mut i = Importers::default();
    let rejected = i.discover_packages(&plugins)?;
    ensure!(rejected.is_empty(), "拒绝插件：{rejected:?}");
    let mut doc = i.open(&model)?;
    let replacement = i.load_material(&material)?;
    let view = doc.extract()?;
    let camera = Orbit::fit(view.min, view.max, 1.6);
    drop(view);
    let native = doc.native_snapshot().context("不是原生模型")?;
    let mut trace = Trace::open_asset(
        device::open(Workload::Trace, None, |_| {})?,
        &model,
        camera,
        [192, 120],
        Some(&native),
    )?;
    let bridge = Bridge::default();
    bridge.start(1, &mut doc.world, &mut trace)?;
    let read = |doc: &rayweft_view::scene::Document| -> Result<Recipe> {
        Ok(bridge.export(&doc.world, Some(0))?.items.remove(0).2)
    };
    let original = read(&doc)?;
    let intent = FileIntent::new(&doc.world, 0)?;
    intent.submit(&mut doc.world, || Ok(()))?;
    assert!(intent.current(&doc.world));
    let other = i.open(&model)?;
    assert!(!intent.current(&other.world));
    drop(other);
    bridge.execute(
        1,
        &mut doc.world,
        &mut trace,
        Edit::Replace(0, Box::new(replacement.clone())),
    )?;
    assert!(!intent.current(&doc.world));
    same(&read(&doc)?, &replacement)?;
    bridge.execute(1, &mut doc.world, &mut trace, Edit::Undo)?;
    same(&read(&doc)?, &original)?;
    bridge.execute(1, &mut doc.world, &mut trace, Edit::Redo)?;
    same(&read(&doc)?, &replacement)?;
    let dir = tempfile::tempdir()?;
    let stage = dir.path().join("完整工程.usdz");
    let id = doc.material_slot(0)?;
    doc.export_snapshot(None)?.save(&stage)?;
    drop(i);
    drop(trace);
    drop(doc);
    let reopened = Usd.open(&stage)?;
    let items = &reopened
        .world
        .resource::<rayweft_view::archive::Contents>()
        .items;
    same(
        &items
            .iter()
            .find(|r| r.0 == id)
            .context("重开后没有原材质槽")?
            .2,
        &replacement,
    )
}
