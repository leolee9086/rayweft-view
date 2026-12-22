//! 使用正式 SampleFilm、设备入口及 GPU 回读。不加载场景，便于逐通道给定解析值。
use super::SampleFilm;
use anyhow::Result;
use rayweft_view::device::{self, Workload};
use threert_render::gpu::Gpu;
use wgpu::{self as w, util::DeviceExt};

// 模拟 ThreeRT 的五个 vec4 像素记录和分离直射；蓝色编码像素序号，覆盖末尾不足一组的像素。
fn sequence(gpu: &Gpu, film: &SampleFilm, values: &[f32]) {
    let d = &gpu.device;
    let buffer = |v: &[u8]| {
        d.create_buffer_init(&w::util::BufferInitDescriptor {
            label: None,
            contents: v,
            usage: w::BufferUsages::STORAGE,
        })
    };
    let len = (film.size[0] * film.size[1]) as usize;
    let direct = buffer(bytemuck::cast_slice(&vec![[0., 0.25f32, 0., 0.]; len]));
    let mut e = d.create_command_encoder(&Default::default());
    for (previous, &red) in values.iter().enumerate() {
        let pixels: Vec<_> = (0..len)
            .map(|i| {
                [
                    [red, 0., 0., 0.],
                    [0.125, 0.5, 1., 0.],
                    [0., 1., 0., 0.5],
                    [0., 0., i as f32, 0.],
                    [0., 0.5, 0., 0.],
                ]
            })
            .collect();
        let source = buffer(bytemuck::cast_slice(&pixels));
        film.encode(
            d,
            &mut e,
            previous as u32,
            source.as_entire_binding(),
            direct.as_entire_binding(),
        );
    }
    gpu.queue.submit([e.finish()]);
}

#[test]
#[ignore = "需要 GPU；检查相邻工作块、机位和尺寸切换的样本隔离"]
fn reuse_disjoint_sequences() -> Result<()> {
    let gpu = device::open(Workload::Raster, None, |_| {})?;
    let (d, q) = (&gpu.device, &gpu.queue);
    let size = [43, 3];
    let mut film = SampleFilm::mean(&gpu, size)?;
    let pipeline = film.pipeline.clone();
    let moments = film.moments.clone();
    sequence(&gpu, &film, &[2., 6.]);
    let first = film.read(d, q, 2)?;
    assert_eq!(first.len(), 1);
    assert_eq!(&first[0].1[384..], &[4., 0.75, 128.]);
    let staging = film.readback.clone().unwrap();

    film.resize(d, size)?;
    sequence(&gpu, &film, &[11.]);
    // 错误的目标计数必须被拒绝；即使校验失败，下一次复制也不能写进仍被映射的缓冲。
    assert!(film.read(d, q, 2).is_err());
    let second = film.read(d, q, 1)?;
    let (pixels, tail) = second[0].1.as_chunks::<3>();
    assert!(tail.is_empty());
    assert_eq!(pixels.len(), (size[0] * size[1]) as usize);
    for (i, &rgb) in pixels.iter().enumerate() {
        assert_eq!(rgb, [11., 0.75, i as f32]);
    }
    sequence(&gpu, &film, &[2., 6.]);
    assert_eq!(first, film.read(d, q, 2)?);
    assert_eq!(film.moments, moments);
    assert_eq!(film.readback.as_ref(), Some(&staging));

    film.resize(d, [17, 2])?;
    assert_eq!(film.pipeline, pipeline);
    assert_ne!(film.moments, moments);
    assert!(film.readback.is_none());
    sequence(&gpu, &film, &[7., 5., 3.]);
    let last = film.read(d, q, 3)?;
    assert_eq!(last[0].1.len(), 17 * 2 * 3);
    assert_eq!(&last[0].1[99..], &[5., 0.75, 33.]);
    assert_ne!(film.readback.as_ref(), Some(&staging));

    // 全通道使用独立的布局；验证样本方差、直接光和引导，不借用均值管线。
    let mut stats = SampleFilm::with_guides(&gpu, [1, 1], true, true)?;
    sequence(&gpu, &stats, &[2., 6.]);
    let layers = stats.read(d, q, 2)?;
    let channel = |name| {
        layers
            .iter()
            .find(|(k, _)| *k == name)
            .unwrap()
            .1
            .as_slice()
    };
    assert_eq!(channel("sample-mean"), [4., 0.75, 0.]);
    assert_eq!(channel("sample-variance"), [8., 0., 0.]);
    assert_eq!(channel("direct"), [0., 0.25, 0.]);
    assert_eq!(channel("guide-normal"), [0., 1., 0.]);
    assert_eq!(channel("guide-albedo"), [0.125, 0.5, 1.]);
    Ok(())
}
