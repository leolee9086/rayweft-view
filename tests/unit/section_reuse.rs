//! 分开验证两级复用：即使生成端重新分配了封口，光栅端也只该上传新增的图片。
use super::*;
use crate::preview::{CapLayer, Preview};

fn pixels(caps: &Caps) -> &Arc<image::RgbaImage> {
    caps.0[0].albedo.as_ref().unwrap().pixels()
}

#[test]
fn caps_reuse_pixels_while_visible_and_release_after_replacement() -> Result<()> {
    let (mut doc, host, _) = fixture()?;
    let initial = current(&doc)?;
    let old = Arc::downgrade(pixels(&initial));
    Transforms.world_batch(
        &mut doc.world,
        &[host],
        Mat4::from_translation(Vec3::X * 0.125),
        |_, _| Ok(()),
    )?;
    let moved = current(&doc)?;
    assert!(!Arc::ptr_eq(&initial.0, &moved.0));
    assert_ne!(initial.0[0].transform, moved.0[0].transform);
    assert!(
        Arc::ptr_eq(pixels(&initial), pixels(&moved)),
        "移动宿主重复解码"
    );
    drop((initial, moved));

    // 同尺寸、同填充位置，但换了来源。旧图只剩可撤销的文档数据。
    let pattern = blue(8)?;
    draw(&mut doc, [0.75, 0.], pattern.clone())?;
    let replacement = current(&doc)?;
    assert!(
        pixels(&replacement)
            .pixels()
            .all(|p| p.0 == [0, 0, 255, 255])
    );
    assert_eq!(pattern, blue(8)?);
    assert!(old.upgrade().is_none(), "撤销栈不应保活旧像素");
    replay(&mut doc, false)?;
    let restored = current(&doc)?;
    assert_eq!(pixels(&restored)[(7, 0)].0, [255, 0, 0, 255]);
    assert_eq!(pixels(&restored)[(0, 0)].0, [0; 4]);
    replay(&mut doc, true)?;
    assert!(Arc::ptr_eq(pixels(&replacement), pixels(&current(&doc)?)));
    Ok(())
}

pub(super) fn blue(side: u32) -> Result<Arc<Pattern>> {
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(side, side, image::Rgba([0, 0, 255, 255]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)?;
    Ok(Arc::new(Pattern::image(&png, 1.)?))
}

pub(super) fn bindings(
    source: &Caps,
    preview: &Preview,
    replacement: &Preview,
    d: &wgpu::Device,
    q: &wgpu::Queue,
) -> Result<()> {
    let mut layer = CapLayer::default();
    let binding = |layer: &CapLayer| {
        let textures = &layer.mesh().unwrap().textures;
        assert_eq!(textures.len(), 1);
        textures.values().next().unwrap().clone()
    };
    layer.upload(source.clone(), preview, d, q)?;
    let first = binding(&layer);
    // 人为只更新几何，隔离生成端解码与光栅端上传两种开销。
    let mut caps = source.clone();
    Arc::make_mut(&mut caps.0)[0].transform.w_axis.x += 0.125;
    layer.upload(caps.clone(), preview, d, q)?;
    assert_eq!(binding(&layer), first, "同源像素重复上传");
    layer.upload(caps.clone(), replacement, d, q)?;
    let second = binding(&layer);
    assert_ne!(second, first, "更换预览管线后沿用了旧绑定");
    layer.upload(Caps::default(), replacement, d, q)?;
    assert!(layer.mesh().is_none());
    layer.upload(caps, replacement, d, q)?;
    assert_ne!(binding(&layer), second);

    // 经过真实 ECS 变换与截交，不用手工构造的帧替代连续拖动。
    let (mut doc, host, _) = fixture()?;
    draw(&mut doc, [0.75, 0.], blue(1024)?)?;
    let start = current(&doc)?;
    layer.upload(start.clone(), preview, d, q)?;
    let live = binding(&layer);
    for i in 1..=32 {
        Transforms.world_batch(
            &mut doc.world,
            &[host],
            Mat4::from_translation(Vec3::X / 256.),
            |_, _| Ok(()),
        )?;
        let next = current(&doc)?;
        let offset = next.0[0].transform.w_axis.x - start.0[0].transform.w_axis.x;
        assert_eq!(offset, i as f32 / 256.);
        assert!(Arc::ptr_eq(pixels(&start), pixels(&next)));
        layer.upload(next, preview, d, q)?;
        assert_eq!(binding(&layer), live);
    }
    println!("1024×1024 RGBA，32 次宿主移动复用同一像素和光栅绑定");
    Ok(())
}
