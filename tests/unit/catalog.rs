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
fn thumbnail_is_downsampled_for_the_browser_panel() -> Result<()> {
    let cache = tempfile::tempdir_in("target")?;
    let source = image::RgbaImage::from_pixel(512, 256, image::Rgba([1, 2, 3, 255]));
    let mut encoded = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(source).write_to(&mut encoded, image::ImageFormat::Png)?;
    std::fs::write(
        cache.path().join("thumb-preview.webp"),
        encoded.into_inner(),
    )?;
    let catalog = Catalog {
        cache: Some(cache.path().to_owned()),
    };

    let preview = catalog.thumbnail(&Entry::new("preview", "Preview", "preview", None))?;

    assert!(
        preview
            .size
            .iter()
            .all(|&dimension| (1..=132).contains(&dimension))
    );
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
