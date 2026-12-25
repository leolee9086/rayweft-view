//! 走实际拖放队列、插件发现和文档合并，不需要桌面或 Rhino 安装。
use super::{Choice, Queue};
use cordis::{BoxError, Context, PreparedPlugin};
use rayweft_view::{
    hierarchy::Trees,
    import::{ImportPlugin, Importers},
};
use std::{env, process::Command};

#[tokio::test]
#[ignore = "需要 Windows .NET Framework 和 Rhino3dm 包；Windows 工作流单独执行"]
async fn rhino_drop_open_append_and_reopen() -> Result<(), BoxError> {
    let work = tempfile::tempdir()?;
    let reader = env::current_exe()?.parent().unwrap().join("plugins/rhino");
    let mut stage = Command::new("pwsh");
    stage
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-File",
            "tools/test-rhino.ps1",
        ])
        .arg("-Destination")
        .arg(reader)
        .arg("-WorkDir")
        .arg(work.path());
    if let Some(cache) = env::var_os("RAYWEFT_RHINO_CACHE") {
        stage.arg("-CacheDir").arg(cache);
    }
    assert!(stage.status()?.success());
    let ctx = Context::new();
    let _plugin = ctx
        .spawn(PreparedPlugin::from_input(ImportPlugin, ()))
        .await?;
    let formats = ctx.try_service::<Importers>()?;
    assert!(formats.extensions().any(|ext| ext == "3dm"));

    // 首次拖入：从同一格式注册表读到模型，而非直接调用 3DM 解析器。
    let source = work.path().join("嵌套.3DM").canonicalize()?;
    let mut queue = Queue::default();
    queue.push(source.clone(), false, None);
    let mut doc = formats.open(&queue.take(None).unwrap())?;
    assert!(!queue.append);
    let raster = doc.extract()?;
    assert_eq!(raster.triangles, 7);
    assert_eq!(raster.min.to_array(), [0., 0., -0.5]);
    assert_eq!(raster.max.to_array(), [5., 2., 0.]);
    drop(raster);
    let summary = doc.export_snapshot(None)?.summary();
    assert_eq!(summary["nodes"], 13);
    assert_eq!(summary["instances"], 4);
    assert_eq!(summary["meshes"], 3);
    assert_eq!(summary["materials"], 3);
    let tree = Trees.get(&mut doc.world);
    let root = tree.roots[0];
    let mut id = root;
    for name in ["车间", "板件", "装配2", "内块", "四边板"] {
        id = *tree.nodes[&id]
            .children
            .iter()
            .find(|id| tree.nodes[id].name.as_ref() == name)
            .unwrap();
    }
    assert!(tree.nodes[&id].mesh);

    // 第二次拖入要等待确认。追加不得丢掉原来的实体；保存后仍应有两套实例。
    queue.push(source, false, None);
    let active = Some(7);
    assert!(queue.take(active).is_none());
    queue.resolve(queue.prompt().unwrap().ticket, Choice::Append)?;
    let next = formats.open(&queue.take(active).unwrap())?;
    assert!(queue.append);
    doc.append(next)?;
    assert!(Trees.get(&mut doc.world).roots.contains(&root));
    let saved = work.path().join("组合.usdz");
    doc.export_snapshot(None)?.save(&saved)?;
    let mut reopened = formats.open(&saved)?;
    assert_eq!(reopened.extract()?.triangles, 14);
    let saved = reopened.export_snapshot(None)?.summary();
    assert_eq!(saved["instances"], 8);
    // USD 多根场景在重开时统一挂到 Model 下，两棵源树彼此独立。
    assert_eq!(saved["nodes"], 27);
    let tree = Trees.get(&mut reopened.world);
    assert_eq!(tree.roots.len(), 1);
    let model = &tree.nodes[&tree.roots[0]];
    assert_eq!(model.name.as_ref(), "Model");
    assert_eq!(model.children.len(), 2);
    for id in &model.children {
        assert_eq!(tree.nodes[id].name.as_ref(), "嵌套");
    }

    // 一部分可见曲面没有渲染网格时要明确失败，不能报告部分成功。
    let bad = work.path().join("缺网格.3dm");
    queue.push(bad, false, None);
    let error = formats.open(&queue.take(active).unwrap()).err().unwrap();
    assert!(format!("{error:#}").contains("渲染网格"), "{error:#}");
    Ok(())
}
