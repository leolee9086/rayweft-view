//! 同一剖面、同一材质槽、同一张贴图。只改阈值或底色透明度，不靠替换纹理刷新缓存。
use super::*;
use rayweft_material_api::{Edit, Recipe};
use rayweft_view::{
    materials::{self, Bridge},
    picking::Picking,
    preview::Mesh,
};

// 测左壁厚度正中。旁边孔洞与待测点同高，作为同一帧的背景参考。
const WALL: (u32, u32) = (60, 100);
const HOLE: (u32, u32) = (90, 100);

fn check_hdr(label: &str, wall: [f32; 3], hole: [f32; 3], visible: bool) {
    let wall = Vec3::from(wall);
    let hole = Vec3::from(hole);
    println!("{label}：壁 {wall:.3}，孔 {hole:.3}");
    assert!(wall.is_finite() && hole.is_finite() && hole.x < 3.);
    if visible {
        assert!(wall.x > 3.5 && wall.y < 0.3, "{label}：封口消失");
    } else {
        assert!(
            (wall - hole).abs().max_element() < 0.05,
            "{label}：封口残留"
        );
    }
}

#[test]
#[ignore = "需要离屏硬件光追，不开桌面窗口"]
fn section_alpha_follows_material_edits() -> Result<()> {
    let path = Path::new(MODEL);
    let mut doc = Usd.open(path)?;
    let camera = doc
        .views()
        .initial(Orbit::fit(-Vec3::ONE, Vec3::ONE, ASPECT), None)?;
    let gpu = device::open(Workload::Trace, None, |_| {})?;
    let mut rasterize = raster_reader(&gpu);
    let mut mesh = Mesh::from_snapshot(&gpu.device, &doc.extract()?)?;
    let native = doc.native_snapshot().context("缺少方管")?;
    let mut trace = Trace::open_asset(gpu, path, camera, SIZE, Some(&native))?;
    let bridge = Bridge::default();
    bridge.start(1, &mut doc.world, &mut trace)?;
    let face = Face {
        volume: 0,
        axis: 2,
        upper: true,
    };
    doc.paint_section_face(None, face, doc.material_slot(0)?, |_, _| Ok(()))?;
    let map = Arc::new(image::RgbaImage::from_pixel(
        8,
        8,
        image::Rgba([255, 0, 0, 192]),
    ));
    let replace = |alpha, cutoff, mapped: bool| {
        let mut recipe = Recipe::default();
        recipe.settings.base = [1., 0., 0., alpha];
        recipe.settings.cutoff = cutoff;
        recipe.settings.emission = [1., 0., 0.];
        recipe.settings.intensity = 4.;
        recipe.maps[0] = mapped.then(|| map.clone());
        Edit::Replace(0, Box::new(recipe))
    };
    let mut photos = Vec::new();
    for (label, edit, visible) in [
        ("贴图通过", replace(1., 0.5, true), true),
        ("只升截止值", replace(1., 0.9, true), false),
        ("撤销", Edit::Undo, true),
        ("底色乘贴图", replace(0.6, 0.5, true), false),
        ("撤销底色", Edit::Undo, true),
        ("重做底色", Edit::Redo, false),
        ("无图低于截止值", replace(0.25, 0.5, false), false),
        ("无图恰好相等", replace(0.5, 0.5, false), true),
    ] {
        bridge.execute(1, &mut doc.world, &mut trace, edit)?;
        let view = FrozenView::current(&doc.world, camera)?;
        let raster = rasterize(&doc, &view, &mut mesh)?;
        let cursor = [WALL.0 as f32 + 0.5, WALL.1 as f32 + 0.5];
        let hit = Picking.pixel(&mut doc.world, camera, SIZE, cursor)?;
        let picked = hit.is_some_and(|h| h.position.z.abs() < 1e-4);
        let pixel = raster[WALL].0;
        println!(
            "{label}：光栅 {pixel:?}，孔 {:?}，拾取 {picked}",
            raster[HOLE].0
        );
        if view.sync(&mut trace)? {
            materials::rebind_document(&mut doc.world, &mut trace)?;
        }
        for _ in 0..4 {
            trace.core.render(1, |_, _| {});
        }
        let rgb = trace.core.read_hdr()?;
        let sample = |(x, y)| {
            let i = 3 * (y * SIZE[0] + x) as usize;
            [rgb[i], rgb[i + 1], rgb[i + 2]]
        };
        check_hdr(label, sample(WALL), sample(HOLE), visible);
        if visible {
            assert!(pixel[0] > 185 && pixel[1] == 0, "{label}：光栅封口消失");
        } else {
            assert_eq!(raster[WALL], raster[HOLE], "{label}：光栅封口残留");
        }
        assert_eq!(picked, visible, "{label}：选中状态与可见性不符");
        // 取第一次显示与第一次裁掉的两张快照，全部编辑完成后再真正渲染、保存并重读。
        if photos.len() < 2 {
            photos.push((view, visible));
        }
    }
    for (view, visible) in photos {
        verify_photographs(&mut doc, path, &mut trace, view, SIZE, |physical, image| {
            let label = if physical { "实体 EXR" } else { "摄影 EXR" };
            check_hdr(label, image[WALL].0, image[HOLE].0, visible);
        })?;
    }
    Ok(())
}
