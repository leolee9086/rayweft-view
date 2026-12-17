//! 独立 crate 只通过公开 API 注册新格式。主库和渲染器不知道这些测试签名。
use anyhow::{Context, Result};
use image::{ImageFormat, Rgba, RgbaImage};
use rayweft_view::{
    import::{Glb, Importers, Obj},
    scene::Document,
    texture_plugins::{Catalog, Plugin, Texture},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::Cursor,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

static CALLS: AtomicUsize = AtomicUsize::new(0);
static LAST: Mutex<Option<Arc<RgbaImage>>> = Mutex::new(None);
const EXT: &str = "TEST_texture_ink";
const INK: Plugin = Plugin {
    id: "test-ink",
    title: "测试墨色",
    description: "测试",
    extension: Some(EXT),
    suffixes: &["ink"],
    accepts: |b| b == b"INK!",
    decode: |_| {
        CALLS.fetch_add(1, Ordering::SeqCst);
        let t = Texture::new(RgbaImage::from_pixel(2, 2, Rgba([3, 5, 7, 11])))?;
        *LAST.lock().unwrap() = Some(t.pixels().clone());
        Ok(t)
    },
};
inventory::submit! { INK }

fn binary(pixels: &[u8], images: Value, textures: Value, required: bool) -> Result<Vec<u8>> {
    let mut bin = bytemuck::cast_slice::<f32, u8>(&[
        0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 1.,
    ])
    .to_vec();
    bin.extend(pixels);
    let mut root = json!({
        "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0,"TEXCOORD_0":1},"material":0}]}],
        "materials":[{"pbrMetallicRoughness":{"baseColorTexture":{"index":0}}}],
        "buffers":[{"byteLength":bin.len()}],
        "bufferViews":[{"buffer":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":24},
                       {"buffer":0,"byteOffset":60,"byteLength":pixels.len()}],
        "accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":3,"min":[0,0,0],"max":[1,1,0]},
                     {"bufferView":1,"componentType":5126,"type":"VEC2","count":3}],
        "images":images,"textures":textures,
    });
    if root["textures"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t.get("extensions").is_some())
    {
        root["extensionsUsed"] = json!([EXT]);
    }
    if required {
        root["extensionsRequired"] = json!([EXT]);
    }
    let mut json = serde_json::to_vec(&root)?;
    json.resize(json.len().next_multiple_of(4), b' ');
    bin.resize(bin.len().next_multiple_of(4), 0);
    let mut out = b"glTF".to_vec();
    for n in [
        2u32,
        (28 + json.len() + bin.len()) as u32,
        json.len() as u32,
    ] {
        out.extend(n.to_le_bytes());
    }
    out.extend(b"JSON");
    out.extend(json);
    out.extend((bin.len() as u32).to_le_bytes());
    out.extend(b"BIN\0");
    out.extend(bin);
    Ok(out)
}

#[test]
fn linked_decoder_runs_once_per_source_and_respects_host_policy() -> Result<()> {
    let catalog = Catalog::from_plugins(inventory::iter::<Plugin>)?;
    let mut service = Importers::with_textures(catalog.clone());
    service.register(Glb)?;
    service.register(Obj)?;
    assert!(catalog.accepts_path(std::path::Path::new("ink.INK")));
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let path = dir.path().join("shared.glb");
    let bytes = binary(
        b"INK!",
        json!([{"bufferView":2},{"bufferView":2},{"uri":"absent.png"}]),
        json!([{"source":0},{"source":2,"extensions":{(EXT):{"source":1}}},{"source":1}]),
        true,
    )?;
    fs::write(&path, &bytes)?;
    let mut doc = service.open(&path)?;
    assert_eq!(doc.images.len(), 1);
    assert!(Arc::ptr_eq(
        doc.images[&0].pixels(),
        LAST.lock().unwrap().as_ref().unwrap()
    ));
    assert_eq!(doc.extract()?.indices.len(), 3);
    assert!(catalog.active(INK.id) && !catalog.active("image/png"));
    assert_eq!(CALLS.load(Ordering::SeqCst), 1);
    let snap = catalog.snapshot()?;
    catalog.set_enabled(INK.id, false)?;
    let err = service.open(&path).err().context("禁用无效")?;
    assert!(format!("{err:#}").contains("已禁用"));
    assert_eq!(
        Document::parse_with(&bytes, &snap)?.images[&0].pixels()[(0, 0)].0,
        [3, 5, 7, 11]
    );
    assert_eq!(CALLS.load(Ordering::SeqCst), 2);
    // OBJ 转换器也不能私自筛掉插件支持的签名或重查本机设置。
    let obj = dir.path().join("tri.obj");
    fs::write(
        &obj,
        "mtllib tri.mtl\nv 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nusemtl ink\nf 1/1 2/2 3/3\n",
    )?;
    fs::write(
        dir.path().join("tri.mtl"),
        "newmtl ink\nKd 1 1 1\nmap_Kd sample.ink\n",
    )?;
    fs::write(dir.path().join("sample.ink"), b"INK!")?;
    let err = service.open(&obj).err().context("OBJ 跳过解码器")?;
    assert!(format!("{err:#}").contains("已禁用"));
    catalog.set_enabled(INK.id, true)?;
    let converted = service.open(&obj)?;
    assert!(Arc::ptr_eq(
        converted.images[&0].pixels(),
        LAST.lock().unwrap().as_ref().unwrap()
    ));
    assert_eq!(CALLS.load(Ordering::SeqCst), 3);
    Ok(())
}

#[test]
fn optional_disabled_extension_uses_only_the_selected_jpeg() -> Result<()> {
    let catalog = Catalog::from_plugins(inventory::iter::<Plugin>)?;
    catalog.set_enabled(INK.id, false)?;
    let mut jpeg = Cursor::new(Vec::new());
    image::RgbImage::from_pixel(6, 3, image::Rgb([22, 60, 130]))
        .write_to(&mut jpeg, ImageFormat::Jpeg)?;
    let bytes = binary(
        jpeg.get_ref(),
        json!([{"bufferView":2,"mimeType":"image/jpeg"},{"uri":"missing.ink"}]),
        json!([{"source":0,"extensions":{(EXT):{"source":1}}}]),
        false,
    )?;
    let doc = Document::parse_with(&bytes, &catalog.snapshot()?)?;
    assert_eq!(doc.images[&0].dimensions(), (6, 3));
    assert!(catalog.active("image/jpeg") && !catalog.active(INK.id));
    catalog.set_enabled("image/jpeg", false)?;
    let err = Document::parse_with(&bytes, &catalog.snapshot()?)
        .err()
        .context("禁用无效")?;
    assert!(format!("{err:#}").contains("image/jpeg 已禁用"));
    Ok(())
}

#[test]
fn ambiguous_signatures_and_duplicate_ids_fail_before_decode() -> Result<()> {
    const OTHER: Plugin = Plugin {
        id: "other",
        decode: |_| panic!("不应执行有歧义的解码器"),
        ..INK
    };
    assert!(Catalog::from_plugins([&INK, &INK]).is_err());
    let catalog = Catalog::from_plugins([&INK, &OTHER])?;
    let err = catalog.snapshot()?.resolve(Some(EXT), b"INK!").unwrap_err();
    assert!(format!("{err:#}").contains("冲突"));
    assert!(!catalog.active(INK.id) && !catalog.active(OTHER.id));
    Ok(())
}
