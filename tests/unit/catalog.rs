use super::*;
#[test]
fn filters_keys() {
    assert!(valid("studio_2-4"));
    assert!(!valid("../x"));
    assert!(!valid("a/b"));
}
#[test]
fn metadata_search() {
    let v = parse(br#"{"dawn":{"name":"Dawn","tags":["Soft"]}}"#).unwrap();
    assert!(v[0].search.contains("soft"));
}
#[test]
fn thumbnail_fits_browser_without_distortion_or_upscaling() -> Result<()> {
    let cache = tempfile::tempdir_in("target")?;
    let catalog = Catalog {
        cache: Some(cache.path().to_owned()),
    };
    let item = Entry::new("preview", "Preview", "preview", None);
    let path = cache.path().join("thumb-preview.webp");
    for (w, h, expected) in [
        (512, 256, [132, 66]),
        (256, 512, [66, 132]),
        (256, 256, [132, 132]),
        (48, 24, [48, 24]),
    ] {
        let source = image::RgbaImage::from_pixel(w, h, image::Rgba([1, 2, 3, 255]));
        source.save_with_format(&path, image::ImageFormat::Png)?;
        assert_eq!(catalog.thumbnail(&item)?.size, expected, "{w}×{h}");
    }
    Ok(())
}
#[test]
#[ignore = "访问官方 API，下载一张 1K 天球"]
fn live_catalog() -> Result<()> {
    let cache = tempfile::tempdir_in("target")?;
    let catalog = Catalog {
        cache: Some(cache.path().to_owned()),
    };
    let entries = catalog.list(false).context("获取目录")?;
    let first = &entries[0];
    println!("{} assets: {}", entries.len(), first.name);
    let thumb = catalog.thumbnail(first).context("获取缩略图")?;
    assert!(thumb.size[0] > 0);
    let map = catalog.load(&first.id, "1k").context("下载全景图")?;
    println!("{}", map.name);
    Ok(())
}
