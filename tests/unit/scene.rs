use super::*;
use serde_json::json;

#[test]
fn shared_texture_views_do_not_exhaust_pixel_budget() -> Result<()> {
    // 同一份合法 PNG 可以被多个图像描述符引用，不能累加逻辑面积拒载。
    let mut bin = bytemuck::cast_slice::<f32, u8>(&[0., 0., 0., 1., 0., 0., 0., 1., 0.]).to_vec();
    let offset = bin.len();
    let mut png = std::io::Cursor::new(Vec::new());
    image::GrayImage::new(1024, 1024).write_to(&mut png, image::ImageFormat::Png)?;
    bin.extend(png.into_inner());
    let images = vec![json!({"bufferView":1,"mimeType":"image/png"}); 129];
    let desc = json!({"asset":{"version":"2.0"},"buffers":[{"byteLength":bin.len()}],
        "bufferViews":[{"buffer":0,"byteLength":offset},{"buffer":0,"byteOffset":offset,"byteLength":bin.len()-offset}],
        "images":images,"accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":3,"min":[0,0,0],"max":[1,1,0]}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],"nodes":[{"mesh":0}],"scenes":[{"nodes":[0]}]});
    Document::parse(&crate::fbx::pack(desc, bin)?)?;
    Ok(())
}
