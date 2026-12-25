//! 直接读出交给 NR 的运动标记和 HDR 覆盖通道；不加载权重、不依赖主观截图。
#[path = "../src/plugins/open-dlss-nr/src/inputs.rs"]
#[allow(dead_code)]
mod inputs;
use w::util::DeviceExt;
use wgpu as w;

#[test]
#[ignore = "需要可用的 GPU；cargo test --release --test nr_history -- --ignored"]
fn reprojected_coverage() {
    use rayweft_view::device::{self, Workload};
    let gpu = device::open(Workload::Raster, None, |_| {}).unwrap();
    let mut images =
        device::pipelines(&gpu).build(|d, cache| inputs::Images::new(d, cache, [8, 1]));
    let (d, q) = (gpu.device, gpu.queue);
    let buf = |values: &[[f32; 4]]| {
        d.create_buffer_init(&w::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(values),
            usage: w::BufferUsages::STORAGE,
        })
    };
    let rgb = buf(&[[1.; 4]; 8]);
    let read = d.create_buffer(&w::BufferDescriptor {
        label: None,
        size: 512,
        usage: w::BufferUsages::MAP_READ | w::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    use rayweft_render_device_api::Guide;
    let mut check = |motion: [[f32; 4]; 4], reset, still: bool| {
        let guides = motion;
        let motion = if still {
            buf(&[motion.map(|m| m[2])])
        } else {
            buf(&motion)
        };
        let guide = if still {
            Guide::FirstDistance(motion.as_entire_binding())
        } else {
            Guide::Motion(motion.as_entire_binding())
        };
        let mut e = d.create_command_encoder(&Default::default());
        images
            .encode(
                &d,
                &q,
                &mut e,
                rayweft_render_device_api::Sources {
                    radiance: rgb.as_entire_binding(),
                    guide,
                    tile: None,
                    auto_exposure: rgb.as_entire_binding(),
                    trace_size: [4, 1],
                    film_origin: [0; 2],
                    exposure: 1.,
                    automatic: false,
                },
                reset,
            )
            .unwrap();
        e.copy_texture_to_buffer(
            images.motion.as_image_copy(),
            w::TexelCopyBufferInfo {
                buffer: &read,
                layout: w::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: None,
                },
            },
            images.motion.size(),
        );
        e.copy_texture_to_buffer(
            images.hdr.as_image_copy(),
            w::TexelCopyBufferInfo {
                buffer: &read,
                layout: w::TexelCopyBufferLayout {
                    offset: 256,
                    bytes_per_row: Some(256),
                    rows_per_image: None,
                },
            },
            images.hdr.size(),
        );
        q.submit([e.finish()]);
        read.slice(..).map_async(w::MapMode::Read, |r| r.unwrap());
        d.poll(w::PollType::wait_indefinitely()).unwrap();
        let data = read.slice(..).get_mapped_range().unwrap();
        // 两个输出像素共用一条追踪射线。直接检查 RGBA16F 的第四分量。
        for (i, pixel) in data[256..320].as_chunks::<8>().0.iter().enumerate() {
            let g = guides[i / 2];
            let expected = if g[2] == 0. && g[3] == 0. { 0 } else { 0x3c00 };
            assert_eq!(
                u16::from_le_bytes([pixel[6], pixel[7]]),
                expected,
                "像素 {i}"
            );
        }
        let lanes: [f32; 8] = std::array::from_fn(|i| {
            f32::from_le_bytes(data[i * 16 + 8..i * 16 + 12].try_into().unwrap())
        });
        drop(data);
        read.unmap();
        lanes
    };
    let sky = [0., 0., 0., 0.];
    let wall = [0., 0., 2., 0.];
    let reactive = [0., 0., 2., 1.];
    // 连续的独立窗，即使同位置、同表面，仍须拒绝前一窗的屏幕历史。
    for _ in 0..2 {
        assert_eq!(check([sky, wall, wall, sky], true, true), [4.; 8]);
    }
    let mut pack = |motion, reset| check(motion, reset, false);
    assert_eq!(pack([sky, wall, wall, reactive], true), [4.; 8]);
    // 2 输出像素的运动指向上一帧墙面；同屏坐标的天空不能借用墙面历史。
    assert_eq!(
        pack([wall, sky, [2., 0., 3., 0.], wall], false),
        [4., 4., 4., 4., -0.5, -0.5, 4., 4.]
    );
    assert_eq!(
        pack([wall, sky, reactive, wall], false),
        [0., 0., 0., 0., 4., 4., 0., 0.]
    );
    assert_eq!(pack([wall; 4], true), [4.; 8]);
    assert_eq!(
        pack(
            [sky, [0., 0., 0., 1.], [0., 0., 1.0e-6, 0.], reactive],
            true
        ),
        [4.; 8]
    );
}
