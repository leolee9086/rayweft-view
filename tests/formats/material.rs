//! 单文件材质 USDZ：默认含贴图、可整体移走独立载入，同时保留显式 MTLX。
use anyhow::Result;
use bevy_ecs::world::World;
use openusd::sdf::{AbstractData, Path as SdfPath};
use rayweft_material_api::Recipe;
use rayweft_view::{
    archive::{Contents, Usd, load_material},
    import::ModelFormat as _,
    scene::Document,
};
use std::{fs, path::Path, sync::Arc};

fn recipe(seed: u8) -> Recipe {
    let mut r = Recipe::default();
    r.settings.base = [0.2, 0.4, 0.6, 0.9];
    r.settings.rough = f32::from(seed) / 255.;
    r.settings.metal = 0.25;
    r.settings.normal = 1.5;
    r.settings.ao = 0.8;
    r.settings.repeat = [2., 3.];
    r.settings.offset = [0.25, 0.5];
    r.settings.degrees = 30.;
    r.settings.height = 0.012;
    r.settings.height_refine = 2;
    r.settings.height_map = true;
    r.height_map = Some(Arc::new(image::RgbaImage::from_pixel(
        3,
        1,
        image::Rgba([seed, 37, 0, 255]),
    )));
    r.maps[0] = Some(Arc::new(image::RgbaImage::from_pixel(
        3,
        2,
        image::Rgba([seed, 0, 0, 255]),
    )));
    r.maps[1] = Some(Arc::new(image::RgbaImage::from_pixel(
        2,
        2,
        image::Rgba([128, 128, 255, 255]),
    )));
    r.maps[2] = Some(Arc::new(image::RgbaImage::from_pixel(
        4,
        1,
        image::Rgba([0, seed, 0, 255]),
    )));
    r
}

fn document(recipe: Recipe) -> Document {
    let mut world = World::new();
    world.insert_resource(Contents {
        enabled: true,
        items: vec![(7, "单文件材质".into(), recipe)],
    });
    Document {
        world,
        render_asset: None,
        images: Default::default(),
    }
}

fn approved(path: &Path) -> Result<rayweft_output::Target> {
    let rayweft_output::Selection::Ready(mut targets) =
        rayweft_output::Target::select(vec![path.to_owned()], |conflicts| {
            assert_eq!(conflicts, [path]);
            Ok(rayweft_output::Decision::Replace)
        })?
    else {
        anyhow::bail!("没有目标")
    };
    Ok(targets.remove(0))
}

#[test]
fn single_material_usdz_packs_textures_and_survives_relocation() -> Result<()> {
    let dir = super::dir();
    let target = dir.path().join("客厅-材质1.usdz");
    let expected = recipe(77);
    let mut doc = document(expected.clone());
    doc.export_snapshot(Some(0))?.save(&target)?;
    // 单文件交付不留下任何伴随贴图目录。
    let names: Vec<_> = fs::read_dir(dir.path())?
        .map(|entry| entry.map(|e| e.file_name()))
        .collect::<std::io::Result<Vec<_>>>()?;
    assert_eq!(names, vec![target.file_name().unwrap().to_owned()]);
    let mut archive = openusd::usdz::Archive::open(&target)?;
    assert_eq!(archive.root_entry()?.as_deref(), Some("material.usdc"));
    assert_eq!(
        archive
            .entry_names()?
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "material.usdc",
            "textures/t0.png",
            "textures/t1.png",
            "textures/t2.png",
            "textures/t3.png"
        ]
    );
    // 根层只有材质，没有混入模型、裁剪、机位或环境。
    let root = archive.read_root()?;
    assert!(AbstractData::has_spec(
        &*root,
        &SdfPath::new("/Model/Looks/M0")?
    ));
    for absent in [
        "/Model/Geometry",
        "/Model/Nodes",
        "/Model/Clips",
        "/Model/RayweftEnvironment",
    ] {
        assert!(
            !AbstractData::has_spec(&*root, &SdfPath::new(absent)?),
            "{absent}"
        );
    }
    // 先关闭归档句柄，Windows 才允许改名；再只把 USDZ 移到新目录，
    // 原目录为空，仍能独立载入全部设置和贴图。
    drop(root);
    drop(archive);
    // 与源目录同卷，直接 rename 模拟把单文件整体搬走。
    let moved_dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let moved = moved_dir.path().join("只带这个文件.usdz");
    fs::rename(&target, &moved)?;
    assert_eq!(fs::read_dir(dir.path())?.count(), 0);
    let loaded = load_material(&moved)?;
    assert_eq!(loaded.settings, expected.settings);
    assert_eq!(loaded.maps, expected.maps);
    assert_eq!(loaded.height_map, expected.height_map);
    Ok(())
}

#[test]
fn material_save_keeps_explicit_mtlx_rejects_wrong_types_and_guards_overwrite() -> Result<()> {
    let dir = super::dir();
    let expected = recipe(41);
    let mut doc = document(expected.clone());
    // 单材质只能写 USDZ 或 MTLX；明确选错类型时不产生半成品。
    let wrong = dir.path().join("错误.usda");
    assert!(doc.export_snapshot(Some(0))?.save(&wrong).is_err());
    assert!(!wrong.exists());
    // 显式 MTLX 仍按原方式写出并读回。
    let mtlx = dir.path().join("显式材质.mtlx");
    doc.export_snapshot(Some(0))?.save(&mtlx)?;
    assert!(mtlx.is_file());
    let loaded = load_material(&mtlx)?;
    assert_eq!(loaded.settings, expected.settings);
    assert_eq!(loaded.maps, expected.maps);
    assert_eq!(loaded.height_map, expected.height_map);
    // 已有文件仅在明确确认覆盖后替换。
    let existing = dir.path().join("已有材质.usdz");
    fs::write(&existing, b"keep")?;
    let export = doc.export_snapshot(Some(0))?;
    assert!(export.save(&existing).is_err());
    assert_eq!(fs::read(&existing)?, b"keep");
    export.publish(&approved(&existing)?)?;
    let loaded = load_material(&existing)?;
    assert_eq!(loaded.settings, expected.settings);
    assert_eq!(loaded.maps, expected.maps);
    assert_eq!(loaded.height_map, expected.height_map);
    Ok(())
}

#[test]
fn material_loader_refuses_model_bundle() -> Result<()> {
    let dir = super::dir();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/section-demo.usda");
    let mut model = Usd.open(&source)?;
    let bundle = dir.path().join("整场模型.usdz");
    model.export_snapshot(None)?.save(&bundle)?;
    let error = load_material(&bundle).unwrap_err();
    assert!(format!("{error:#}").contains("单材质"), "{error:#}");
    Ok(())
}
