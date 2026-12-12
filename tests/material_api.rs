use cordis::{Context, PreparedPlugin};
use rayweft_albedo_drop::{DropPlugin, ImageDrop};
use rayweft_material_api::{Edit, Entry, Factors, MaterialService, Materials, Snapshot};
use rayweft_material_panel::{MaterialPanel, PanelClient, PanelPlugin};
use std::sync::{Arc, Mutex};
#[derive(Default)]
struct Mock(Mutex<Vec<Edit>>);
impl MaterialService for Mock {
    fn snapshot(&self) -> Option<Arc<Snapshot>> {
        let f = Factors {
            color: [1.; 3],
            metallic: 0.,
            roughness: 0.7,
        };
        Some(Arc::new(Snapshot {
            document: 77,
            enabled: true,
            entries: vec![Entry {
                name: "木饰面".into(),
                value: f,
                original: f,
                albedo: None,
            }],
        }))
    }
    fn submit(&self, id: u64, cmd: Edit) -> anyhow::Result<()> {
        assert_eq!(id, 77);
        self.0.lock().unwrap().push(cmd);
        Ok(())
    }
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
    let output = egui::Context::default().run_ui(Default::default(), |root| {
        ui.show(root.ctx(), &client, true)
    });
    assert!(!output.shapes.is_empty());
    panel.dispose().await?;
    assert!(ctx.try_service::<PanelClient>().is_err());
    let plugin = ctx.try_service::<ImageDrop>()?;
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let path = dir.path().join("木材.PNG");
    image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255])).save(&path)?;
    assert!(plugin.accepts(&path));
    assert!(plugin.load(76, 0, &path).is_err());
    plugin.load(77, 0, &path)?;
    assert!(
        matches!(mock.0.lock().unwrap().pop(),Some(Edit::Albedo{index:0,pixels,..}) if pixels.width()==4)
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
    let mut trace = Trace::open(threert_render::gpu::Gpu::new()?, &path, camera, [160, 160])?;
    let b = Bridge::default();
    b.start(1, &mut doc.world, &trace.core);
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
                &mut trace.core,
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
        b.execute(1, &mut doc.world, &mut trace.core, edit)?;
        values.push(sample(&mut trace)?);
    }
    println!("red_minus_blue={values:?}");
    let delta = values[1] - values[2];
    assert!(delta > 10000);
    assert!((values[3] - orig).abs() < delta / 3);
    assert!((values[4] - values[2]).abs() < delta / 3);
    assert!((values[5] - orig).abs() < delta / 3);
    Ok(())
}
