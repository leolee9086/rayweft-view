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

    // 同一文件的普通三角形与未缓存 Brep 都必须进入场景，毫米制 5 米立方体。
    // 独立文档会话，不沿用前一场景已经确认的自动追加。
    let mut queue = Queue::default();
    queue.push(work.path().join("缺网格.3dm"), false, None);
    let mut mixed = formats.open(&queue.take(None).unwrap())?;
    assert_eq!(mixed.extract()?.triangles, 13);
    assert_eq!(mixed.export_snapshot(None)?.summary()["instances"], 2);
    verify_part(&mut mixed, "Brep", 125.)?;

    queue.push(work.path().join("曲面.3dm"), false, None);
    assert!(queue.take(active).is_none());
    queue.resolve(queue.prompt().unwrap().ticket, Choice::Append)?;
    let mut curves = formats.open(&queue.take(active).unwrap())?;
    let report = curves.export_snapshot(None)?.summary();
    assert_eq!(report["instances"], 7);
    assert_eq!(report["meshes"], 6);
    assert_eq!(report["materials"], 2);
    let pi = std::f64::consts::PI;
    for (name, volume) in [
        ("通孔管", 1.68 * pi),
        ("球面", 4. * pi / 3.),
        ("双周期面", 2. * pi * pi * 1.6 * 0.4 * 0.4),
        ("无缓存块内盒", 125.),
        ("凹角", 3.),
        ("细分体", 5.12),
    ] {
        verify_part(&mut curves, name, volume)?;
    }
    mixed.append(curves)?;
    let count = mixed.extract()?.triangles;
    let path = work.path().join("曲面组合.usdz");
    mixed.export_snapshot(None)?.save(&path)?;
    let mut restored = formats.open(&path)?;
    assert_eq!(restored.extract()?.triangles, count);
    assert_eq!(restored.export_snapshot(None)?.summary()["instances"], 9);
    verify_part(&mut restored, "通孔管", 1.68 * pi)?;
    Ok(())
}

/// 在实际解码后的实体上判断网格。硬边和 UV 缝会拆顶点，因此按位置检查有向共边。
fn verify_part(
    doc: &mut rayweft_view::scene::Document,
    name: &str,
    expected: f64,
) -> Result<(), BoxError> {
    use glam::DVec3;
    use rayweft_view::scene::Geometry;
    use std::collections::HashMap;
    let w = &mut doc.world;
    let tree = Trees.get(w);
    let id = tree
        .search(None, name)
        .into_iter()
        .find(|id| tree.nodes[id].mesh)
        .unwrap_or_else(|| panic!("缺少 {name}"));
    let part = &w.get::<Geometry>(id).unwrap().0[0];
    let mut volume = 0.;
    let mut sides = HashMap::new();
    let key = |p: DVec3| p.to_array().map(|x| if x == 0. { 0 } else { x.to_bits() });
    // 合成细分控制网没有纹理域；有参数域的修剪面要保留实际坐标。
    assert!(part.uv.iter().flatten().all(|v| v.is_finite()));
    if name != "细分体" {
        assert!(part.uv.iter().any(|p| p[0] > 0.5));
    }
    for tri in part.indices.as_chunks::<3>().0 {
        let [a, b, c] =
            [0, 1, 2].map(|i| DVec3::from(part.positions[tri[i] as usize].map(f64::from)));
        let cross = (b - a).cross(c - a);
        for &i in tri {
            let n = DVec3::from(part.normals[i as usize].map(f64::from));
            assert!(
                (n.length() - 1.).abs() < 0.001 && cross.dot(n) > 0.,
                "{name} 法线与绕序不符或三角形退化"
            );
        }
        if name == "通孔管" && cross.normalize().y.abs() > 0.95 {
            let p = (a + b + c) / 3.;
            assert!(p.x.hypot(p.z) > 0.399, "端盖误封了通孔");
        }
        volume += a.dot(cross) / 6.;
        for (x, y) in [(a, b), (b, c), (c, a)] {
            *sides.entry((key(x), key(y))).or_insert(0u32) += 1;
        }
    }
    assert!(
        sides
            .iter()
            .all(|(&(a, b), &n)| n == 1 && sides.get(&(b, a)) == Some(&1)),
        "{name} 共边不闭合或重复"
    );
    assert!(
        (volume / expected - 1.).abs() < 0.003,
        "{name} {volume} 非预期体积 {expected}"
    );
    eprintln!(
        "{name}：{} 三角，体积 {volume:.6} 立方米，闭合且面向正确",
        part.indices.len() / 3
    );
    Ok(())
}
