//! 从每一种 USD 文件启动独立光纬进程另存，最后按世界位置和实际拾取核对目标。
use anyhow::{Context, Result};
use bevy_ecs::prelude::{Entity, World};
use glam::{Mat4, Quat, Vec3};
use rayweft_view::{
    archive::{Contents, Export, Usd},
    clipping::{ClipVolume, Filter, Visibility},
    import::ModelFormat,
    picking::Picking,
    scene::{Document, Geometry, Node, Primitive},
    transforms::{
        Transforms,
        clips::{Clip, clip},
    },
};
use std::{fs, path::Path, process::Command, sync::Arc};

fn frame() -> Mat4 {
    Mat4::from_scale_rotation_translation(
        Vec3::new(2., 1., 0.5),
        Quat::from_rotation_y(0.37),
        Vec3::Z * -5.,
    )
}

fn setup() -> Result<(World, Entity, Entity, Entity)> {
    let mut w = World::new();
    let mesh = Geometry(
        vec![Primitive {
            positions: vec![[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]],
            indices: vec![0, 1, 2],
            normals: vec![],
            uv: vec![],
            color: [1.; 4],
            image: None,
            material: Some(0),
        }]
        .into(),
    );
    // 两个实例名字和网格相同，深度不同。额外根节点使导入器需要重排节点表。
    let parent = Transforms.group(&mut w, None, "客厅")?;
    let mut spawn = |z| -> Result<Entity> {
        let pose = Mat4::from_translation(Vec3::Z * z);
        let id = w
            .spawn((
                Node {
                    source_index: 0,
                    parent: None,
                    local: pose,
                    global: pose,
                },
                mesh.clone(),
            ))
            .id();
        Transforms.rename(&mut w, id, "墙板")?;
        Ok(id)
    };
    let near = spawn(-2.)?;
    let far = spawn(-4.)?;
    Transforms.reparent(&mut w, near, Some(parent))?;
    let config = Clip {
        enabled: true,
        shape: ClipVolume::new([Some(-3.), None, Some(-7.)], [Some(4.), Some(2.), Some(0.)])?,
        filter: Arc::new(Filter {
            include: Some([near, far].into()),
            exclude: [far].into(),
        }),
    };
    let (id, ()) = Transforms.create_clip(&mut w, "剖切", frame(), config, |_, _| Ok(()))?;
    Transforms.reparent(&mut w, id, Some(parent))?;
    Ok((w, id, near, far))
}

fn export(w: &mut World) -> Result<Export> {
    Export::capture(
        w,
        Contents {
            enabled: true,
            items: vec![(0, "白墙".into(), Default::default())],
        },
        true,
    )
}

fn hit(w: &mut World) -> Option<Entity> {
    Picking.ray(w, Vec3::ZERO, Vec3::NEG_Z).map(|h| h.entity)
}

fn find_box(w: &mut World) -> Entity {
    let ids: Vec<_> = w
        .query::<(Entity, &Node)>()
        .iter(w)
        .filter_map(|(id, _)| clip(w, id).map(|_| id))
        .collect();
    assert_eq!(ids.len(), 1);
    ids[0]
}

fn check(doc: &mut Document) -> (Entity, Entity, Entity) {
    let w = &mut doc.world;
    let mut rows: Vec<_> = w
        .query::<(Entity, &Node, &Geometry)>()
        .iter(w)
        .map(|(id, n, g)| (n.global.w_axis.z, id, &g.0))
        .collect();
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    assert_eq!(rows.len(), 2);
    assert_eq!([rows[0].0, rows[1].0], [-2., -4.]);
    assert!(Arc::ptr_eq(rows[0].2, rows[1].2));
    let (near, far) = (rows[0].1, rows[1].1);
    let id = find_box(w);
    let pose = w.get::<Node>(id).unwrap();
    assert!(pose.global.abs_diff_eq(frame(), 1e-6));
    assert!(pose.parent.is_some());
    assert_eq!(pose.parent, w.get::<Node>(near).unwrap().parent);
    let c = clip(w, id).unwrap();
    assert!(c.enabled);
    assert_eq!(
        c.shape.bounds(),
        ([Some(-3.), None, Some(-7.)], [Some(4.), Some(2.), Some(0.)])
    );
    assert_eq!(c.filter.include, Some([near, far].into()));
    assert_eq!(c.filter.exclude, [far].into());
    assert_eq!(hit(w), Some(far));
    (id, near, far)
}

fn reopen(input: &Path, copy: &Path) -> Result<Document> {
    let output = Command::new(env!("CARGO_BIN_EXE_rayweft-view"))
        .arg("--save-model")
        .arg(input)
        .arg(copy)
        .output()?;
    assert!(
        output.status.success(),
        "{input:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Usd.open(copy).with_context(|| format!("重开 {copy:?}"))
}

#[test]
fn four_extensions_preserve_instance_identity_and_pick() -> Result<()> {
    let dir = super::dir();
    let (mut w, id, near, far) = setup()?;
    assert_eq!(hit(&mut w), Some(far));
    let frozen = export(&mut w)?;
    // 冻结后改变源世界，不能污染后台保存的过滤和位姿。
    Transforms.delete_branch(&mut w, id, |_, _| Ok(()))?;
    assert_eq!(hit(&mut w), Some(near));
    for ext in ["usda", "usd", "usdc", "usdz"] {
        let input = dir.path().join(format!("同名双实例.{ext}"));
        frozen.save(&input)?;
        let mut copy = reopen(&input, &dir.path().join(format!("另存-{ext}.usda")))?;
        let (box_id, near, _) = check(&mut copy);
        let mut off = clip(&copy.world, box_id).unwrap().clone();
        off.enabled = false;
        Transforms.configure_clip(&mut copy.world, box_id, off, |_, _| Ok(()))?;
        assert_eq!(hit(&mut copy.world), Some(near));
        Transforms.replay_with(&mut copy.world, false, |_, _| Ok(()))?;
        check(&mut copy);
        eprintln!("{ext}: 跨进程保存重开，命中后板 → 前板 → 后板");
    }
    Ok(())
}

#[test]
fn deleting_last_included_target_keeps_empty_filter() -> Result<()> {
    let dir = super::dir();
    let (mut w, id, near, _) = setup()?;
    let mut c = clip(&w, id).unwrap().clone();
    c.filter = Arc::new(Filter {
        include: Some([near].into()),
        ..Default::default()
    });
    Transforms.configure_clip(&mut w, id, c, |_, _| Ok(()))?;
    Transforms.delete_branch(&mut w, near, |_, _| Ok(()))?;
    let input = dir.path().join("空目标.usdz");
    export(&mut w)?.save(&input)?;
    let mut copy = reopen(&input, &dir.path().join("空目标.usdc"))?;
    let w = &mut copy.world;
    let id = find_box(w);
    let mut c = clip(w, id).unwrap().clone();
    assert_eq!(c.filter.include, Some(Default::default()));
    assert!(hit(w).is_some());
    // 全场和空集恰好相反，检查命中结果能抓住空关系被当作缺省值的回归。
    c.filter = Arc::default();
    Transforms.configure_clip(w, id, c, |_, _| Ok(()))?;
    assert_eq!(hit(w), None);
    Ok(())
}

#[test]
fn append_remaps_targets_to_the_new_document_only() -> Result<()> {
    let dir = super::dir();
    let (mut w, ..) = setup()?;
    let file = dir.path().join("追加.usdc");
    export(&mut w)?.save(&file)?;
    let mut doc = Usd.open(&file)?;
    let mut extra = Usd.open(&file)?;
    let (original, first, _) = check(&mut doc);
    let (other, near, far) = check(&mut extra);
    let ids = doc.append(extra)?;
    let w = &doc.world;
    assert_ne!(original, ids[&other]);
    assert_ne!(first, ids[&near]);
    let filter = &clip(w, ids[&other]).unwrap().filter;
    assert_eq!(filter.include, Some([ids[&near], ids[&far]].into()));
    assert_eq!(filter.exclude, [ids[&far]].into());
    assert!(!filter.accepts(first));
    assert!(!clip(w, original).unwrap().filter.accepts(ids[&near]));
    let vis = w.resource::<Visibility>();
    assert!(!vis.contains(ids[&near], Vec3::Z * -2.));
    assert!(vis.contains(ids[&far], Vec3::Z * -4.));
    Ok(())
}

#[test]
fn single_layer_list_edits_preserve_instance_identity_and_pick() -> Result<()> {
    let dir = super::dir();
    let (mut w, ..) = setup()?;
    let file = dir.path().join("原件.usda");
    export(&mut w)?.save(&file)?;
    check(&mut Usd.open(&file)?);

    // 只改变关系的写法，沿用导出器生成的路径、计数和几何，和显式原件共用断言。
    let mut text = fs::read_to_string(&file)?;
    for (key, op) in [
        ("node", "add"),
        ("include", "prepend"),
        ("exclude", "append"),
    ] {
        let rel = format!("custom rel rayweft:{key} =");
        assert_eq!(text.matches(&rel).count(), 1, "{key} 关系应当唯一");
        text = text.replacen(&rel, &format!("{op} {rel}"), 1);
    }
    let edited = dir.path().join("列表编辑.usda");
    fs::write(&edited, text)?;
    check(&mut Usd.open(&edited)?);
    check(&mut reopen(&edited, &dir.path().join("另存.usdc"))?);
    Ok(())
}

#[test]
fn missing_exclusion_must_not_expand_the_cut() -> Result<()> {
    let dir = super::dir();
    let (mut w, ..) = setup()?;
    let file = dir.path().join("原件.usda");
    export(&mut w)?.save(&file)?;
    check(&mut Usd.open(&file)?);
    let text = fs::read_to_string(&file)?;
    let line = text
        .lines()
        .find(|l| l.contains("rel rayweft:exclude ="))
        .context("缺少排除关系")?;
    for (name, replacement, reason) in [
        (
            "悬空",
            " custom rel rayweft:exclude = [</Model/Nodes/Lost>]",
            "/Model/Nodes/Lost",
        ),
        ("丢失", "", "rayweft:exclude"),
    ] {
        let broken = dir.path().join(format!("{name}.usda"));
        fs::write(&broken, text.replacen(line, replacement, 1))?;
        let err = Usd
            .open(&broken)
            .err()
            .context("排除失败时不可默认为全裁")?;
        assert!(format!("{err:#}").contains(reason), "{err:#}");
    }
    Ok(())
}
