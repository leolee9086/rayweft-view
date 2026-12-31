use cordis::{Context, PreparedPlugin};
use rayweft_albedo_drop::{DropPlugin, ImageDrop};
use rayweft_material_api::{Edit, Entry, Factors, MaterialService, Materials, Snapshot};
use rayweft_material_panel::{MaterialPanel, PanelClient, PanelPlugin};
use std::sync::{Arc, Mutex};
#[derive(Default)]
struct Mock {
    commands: Mutex<Vec<Edit>>,
    compare_original: bool,
    refuse: bool,
}
impl MaterialService for Mock {
    fn snapshot(&self) -> Option<Arc<Snapshot>> {
        let f = Factors {
            color: [1.; 3],
            metallic: 0.,
            roughness: 0.7,
        };
        Some(Arc::new(Snapshot {
            document: 77,
            enabled: !self.compare_original,
            entries: ["木饰面", "磨砂玻璃"]
                .into_iter()
                .map(|name| Entry {
                    name: name.into(),
                    value: f,
                    original: f,
                    albedo: None,
                    recipe: Default::default(),
                    changed: false,
                })
                .collect(),
            height_note: None,
        }))
    }
    fn submit(&self, id: u64, cmd: Edit) -> anyhow::Result<()> {
        assert_eq!(id, 77);
        anyhow::ensure!(!self.refuse, "服务忙");
        self.commands.lock().unwrap().push(cmd);
        Ok(())
    }
}
#[test]
fn selection_save_current_material_from_narrow_panel() {
    use egui::{Event, PointerButton, Pos2, Shape};
    let mock = Arc::new(Mock {
        compare_original: true,
        ..Default::default()
    });
    let client = PanelClient(Arc::new(Materials(mock.clone())));
    let mut panel = MaterialPanel::default();
    panel.open = true;
    panel.sample(Some(1));
    panel.error = Some("需要修正的编辑错误".into());
    let ctx = egui::Context::default();
    let mut draw = |events| {
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(268., 520.),
                )),
                events,
                ..Default::default()
            },
            |root| panel.show(root, &client, true),
        )
    };
    let _ = draw(vec![]);
    let frame = draw(vec![]);
    let pos = frame
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == "另存当前材质…" => {
                let rect = t.visual_bounding_rect();
                assert!(s.clip_rect.contains_rect(rect));
                Some(rect.center())
            }
            _ => None,
        })
        .expect("应显示当前材质另存入口");
    for pressed in [true, false] {
        let _ = draw(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            },
        ]);
    }
    assert_eq!(panel.error.as_deref(), Some("需要修正的编辑错误"));
    assert!(matches!(
        mock.commands.lock().unwrap().as_slice(),
        [Edit::SaveMaterial(1)]
    ));
}

#[test]
fn file_requests_keep_save_receipts_separate_from_edit_errors() {
    let client = |refuse| {
        PanelClient(Arc::new(Materials(Arc::new(Mock {
            refuse,
            ..Default::default()
        }))))
    };
    let mut panel = MaterialPanel::default();
    panel.error = Some("编辑被拒".into());
    panel.export_status.saved("已保存甲".into());
    for export in [
        Edit::SaveModel,
        Edit::SaveMaterial(1),
        Edit::ExportText,
        Edit::ExportBundle,
    ] {
        assert!(export.is_export() && export.is_file_request());
        panel.submit(&client(true), 77, export);
        assert_eq!(panel.export_status.failure(), Some("无法开始保存：服务忙"));
        assert_eq!(panel.export_status.success(), Some("已保存甲"));
        assert_eq!(panel.error.as_deref(), Some("编辑被拒"));
    }
    // 受理后可能取消，也可能真正写成；收件本身不产生任何一种回执。
    let ready = client(false);
    for edit in [
        Edit::SaveMaterial(1),
        Edit::LoadMaterial(1),
        Edit::PickMap(1, 0),
    ] {
        panel.submit(&ready, 77, edit);
        assert_eq!(panel.export_status.success(), Some("已保存甲"));
        assert_eq!(panel.error.as_deref(), Some("编辑被拒"));
    }
    panel.export_status.saved("已保存乙".into());
    panel.submit(&ready, 77, Edit::Reset(1));
    assert!(panel.error.is_none());
    assert_eq!(panel.export_status.success(), Some("已保存乙"));
    assert_eq!(panel.export_status.failure(), Some("无法开始保存：服务忙"));
}

// 故意不加载内置材质插件，验证两个消费者只依赖公开契约。
#[tokio::test]
async fn independent_consumers() -> Result<(), cordis::BoxError> {
    let ctx = Context::new();
    let mock = Arc::new(Mock::default());
    let api = Arc::new(Materials(mock.clone()));
    let panel = ctx
        .spawn(PreparedPlugin::from_input(PanelPlugin, api.clone()))
        .await?;
    let dropper = ctx
        .spawn(PreparedPlugin::from_input(DropPlugin, api))
        .await?;
    let client = ctx.try_service::<PanelClient>()?;
    let mut ui = MaterialPanel::default();
    ui.open = true;
    let output =
        egui::Context::default().run_ui(Default::default(), |root| ui.show(root, &client, true));
    assert!(!output.shapes.is_empty());
    panel.dispose().await?;
    assert!(ctx.try_service::<PanelClient>().is_err());
    let plugin = ctx.try_service::<ImageDrop>()?;
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let path = dir.path().join("木材.PNG");
    image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255])).save(&path)?;
    let textures = rayweft_view::texture_plugins::Catalog::discover();
    assert!(textures.accepts_path(&path));
    assert!(
        plugin
            .load(76, 0, &path, |_| panic!("过期的文档不能触发解码"))
            .is_err()
    );
    plugin.load(77, 0, &path, |path| {
        Ok(textures.snapshot()?.load(path)?.pixels().clone())
    })?;
    assert!(textures.active("image/png"));
    assert!(
        matches!(mock.commands.lock().unwrap().pop(),Some(Edit::Albedo{index:0,pixels,..}) if pixels.width()==4)
    );
    dropper.dispose().await?;
    Ok(())
}
#[test]
#[ignore = "需要本机硬件光追和 RAYWEFT_TEST_GLB"]
fn gpu_albedo() -> anyhow::Result<()> {
    use rayweft_view::{camera::Orbit, materials::Bridge, scene::Document, trace::Trace};
    let path = std::path::PathBuf::from(std::env::var_os("RAYWEFT_TEST_GLB").unwrap());
    let mut doc = Document::open(&path)?;
    let data = doc.extract()?;
    let camera = Orbit::fit(data.min, data.max, 1.);
    let mut trace = Trace::open(
        rayweft_view::device::open(rayweft_view::device::Workload::Trace, None, |_| {})?,
        &path,
        camera,
        [160, 160],
    )?;
    let b = Bridge::default();
    b.start(1, &mut doc.world, &mut trace)?;
    let snap = b.snapshot().unwrap();
    assert!(!snap.entries.is_empty());
    let sample = |trace: &mut Trace| -> anyhow::Result<i64> {
        for _ in 0..3 {
            trace.core.render(1, |_, _| {});
        }
        Ok(trace
            .snapshot()?
            .pixels()
            .map(|p| i64::from(p[0]) - i64::from(p[2]))
            .sum())
    };
    let orig = sample(&mut trace)?;
    let mut values = vec![orig];
    for col in [[255, 0, 0, 255], [0, 0, 255, 255]] {
        let pixels = Arc::new(image::RgbaImage::from_pixel(16, 16, image::Rgba(col)));
        for i in 0..snap.entries.len() {
            b.execute(
                1,
                &mut doc.world,
                &mut trace,
                Edit::Albedo {
                    index: i,
                    label: "test".into(),
                    pixels: pixels.clone(),
                },
            )?;
        }
        values.push(sample(&mut trace)?);
    }
    for edit in [Edit::Enable(false), Edit::Enable(true), Edit::ResetAll] {
        b.execute(1, &mut doc.world, &mut trace, edit)?;
        values.push(sample(&mut trace)?);
    }
    println!("red_minus_blue={values:?}");
    let delta = values[1] - values[2];
    assert!(delta > 10000);
    assert!((values[3] - orig).abs() < delta / 3);
    assert!((values[4] - values[2]).abs() < delta / 3);
    assert!((values[5] - orig).abs() < delta / 3);
    use rayweft_view::{archive::Usd, import::ModelFormat};
    let mut r = b.snapshot().unwrap().entries[0].recipe.clone();
    r.settings.transmission = 0.8;
    r.settings.thin = true;
    r.settings.ior = 1.6;
    r.settings.degrees = 37.;
    r.settings.coat = 0.5;
    r.settings.planar = true;
    b.execute(
        1,
        &mut doc.world,
        &mut trace,
        Edit::Replace(0, Box::new(r.clone())),
    )?;
    let _ = sample(&mut trace)?;
    r.settings.transmission = 0.;
    r.settings.intensity = 3.;
    r.settings.emission = [1., 0., 0.];
    r.settings.ao = 0.6;
    for map in &mut r.maps {
        *map = Some(Arc::new(image::RgbaImage::from_pixel(
            4,
            4,
            image::Rgba([128, 128, 255, 255]),
        )));
    }
    b.execute(
        1,
        &mut doc.world,
        &mut trace,
        Edit::Replace(0, Box::new(r.clone())),
    )?;
    let _ = sample(&mut trace)?;
    b.execute(1, &mut doc.world, &mut trace, Edit::Undo)?;
    b.execute(1, &mut doc.world, &mut trace, Edit::Redo)?;
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let target = dir.path().join("model.usdz");
    doc.export_snapshot(None)?.save(&target)?;
    let mut reopened = Usd.open(&target)?;
    let native = reopened.native_snapshot().unwrap();
    trace.reopen_asset(&target, camera, [160, 160], Some(&native))?;
    b.start(2, &mut reopened.world, &mut trace)?;
    let restored = b.snapshot().unwrap();
    assert_eq!(restored.entries[0].recipe.settings, r.settings);
    assert!(restored.entries[0].recipe.maps.iter().all(Option::is_some));
    let _ = sample(&mut trace)?;

    Ok(())
}
