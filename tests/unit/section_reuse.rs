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

#[test]
#[ignore = "需要两个独立的离屏设备；无桌面窗口"]
fn caps_gpu_reopen_on_independent_device() -> Result<()> {
    use crate::{
        device::{self, Workload},
        preview::readback,
    };
    use wgpu as w;
    let (doc, _, _) = fixture()?;
    let caps = current(&doc)?;
    let mut layer = CapLayer::default();
    let format = w::TextureFormat::Rgba8UnormSrgb;
    let first = device::open(Workload::Raster, None, |_| {})?;
    let original = Preview::new(&device::pipelines(&first), &first.queue, format);
    layer.upload(caps.clone(), &original, &first.device, &first.queue)?;

    // 两个图形实例可以分配相同的局部编号。直接在第二台逻辑设备画同一份封口，
    // 由设备验证资源归属，再检查实区和孔洞；只比较句柄编号不能证明跨设备隔离。
    let next = device::open(Workload::Raster, None, |_| {})?;
    let (d, q) = (&next.device, &next.queue);
    let preview = Preview::new(&device::pipelines(&next), q, format);
    layer.upload(caps, &preview, d, q)?;
    let size = w::Extent3d {
        width: 64,
        height: 64,
        depth_or_array_layers: 1,
    };
    let target = d.create_texture(&w::TextureDescriptor {
        label: Some("第二设备截面"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: w::TextureDimension::D2,
        format,
        usage: w::TextureUsages::RENDER_ATTACHMENT | w::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    preview.update_camera(q, Mat4::from_translation(Vec3::Z * 0.5));
    let mut encoder = d.create_command_encoder(&Default::default());
    preview.draw_scene(
        &mut encoder,
        &target.create_view(&Default::default()),
        &Preview::depth(d, size),
        &[],
        layer.mesh(),
    );
    let view = readback(d, q, encoder, &target)?;
    assert!(view[(56, 32)][0] > 185 && view[(56, 32)][1] == 0);
    assert!(view[(28, 32)][0] < 100);
    Ok(())
}
