//! 直接读出交给 NR 的 RGBA32Uint，验证历史标记；不加载权重、不依赖主观截图。
#[path = "../src/plugins/open-dlss-nr/src/inputs.rs"]
#[allow(dead_code)]
mod inputs;
use w::util::DeviceExt;
use wgpu as w;

#[test]
#[ignore = "需要可用的 GPU；cargo test --release --test nr_history -- --ignored"]
fn reprojected_coverage() {
    let instance = w::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    let (d, q) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let mut images = inputs::Images::new(&d, [8, 1]);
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
        size: 256,
        usage: w::BufferUsages::MAP_READ | w::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut pack = |motion: [[f32; 4]; 4], reset| {
        let motion = buf(&motion);
        let mut e = d.create_command_encoder(&Default::default());
        images.encode(
            &d,
            &q,
            &mut e,
            rayweft_render_device_api::Sources {
                radiance: rgb.as_entire_binding(),
                motion: motion.as_entire_binding(),
                auto_exposure: rgb.as_entire_binding(),
                trace_size: [4, 1],
                film_origin: [0; 2],
                exposure: 1.,
                automatic: false,
            },
            reset,
        );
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
        q.submit([e.finish()]);
        read.slice(..).map_async(w::MapMode::Read, |r| r.unwrap());
        d.poll(w::PollType::wait_indefinitely()).unwrap();
        let data = read.slice(..).get_mapped_range().unwrap();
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
}
