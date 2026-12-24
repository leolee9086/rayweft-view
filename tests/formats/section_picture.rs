//! 用独立进程和 XML/PNG 解码核对归档内容，不只检查回执或文件存在。
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

fn picture(svg: &Path) -> Result<image::RgbaImage> {
    let source = fs::read_to_string(svg)?;
    let xml = roxmltree::Document::parse(&source)?;
    let tile = xml
        .descendants()
        .find(|n| n.has_tag_name("pattern"))
        .context("缺少平铺定义")?;
    assert_eq!(tile.attribute("patternUnits"), Some("userSpaceOnUse"));
    assert_eq!(tile.attribute("width"), Some("1.5"));
    assert_eq!(tile.attribute("height"), Some("0.75"));
    let mut paths = xml
        .descendants()
        .filter(|n| n.attribute("fill") == Some("url(#tile-1)"));
    let wall = paths.next().context("实区没有引用图片")?;
    assert!(paths.next().is_none());
    assert_eq!(wall.attribute("fill-rule"), Some("evenodd"));
    assert_eq!(wall.attribute("d").unwrap().matches('M').count(), 2);
    let mut images = xml.descendants().filter(|n| n.has_tag_name("image"));
    let url = images
        .next()
        .context("没有图片")?
        .attribute(("http://www.w3.org/1999/xlink", "href"))
        .context("没有数据")?;
    assert!(images.next().is_none());
    let png = STANDARD.decode(
        url.strip_prefix("data:image/png;base64,")
            .context("图片未内嵌")?,
    )?;
    Ok(image::load_from_memory_with_format(&png, image::ImageFormat::Png)?.into_rgba8())
}

#[test]
fn section_picture_embeds_exact_rgba_preserves_anchor_and_clears_in_all_formats() -> Result<()> {
    let dir = super::super::super::dir();
    let root = dir.path();
    let src = root.join("方管.usdz");
    fixture(&src)?;
    let original = fs::read(&src)?;
    let png = root.join("不应嵌入的路径名.png");
    let rgba = image::RgbaImage::from_fn(4, 2, |x, y| {
        image::Rgba([x as u8 * 50, y as u8 * 90, 21, [255, 128, 1, 0][x as usize]])
    });
    rgba.save(&png)?;
    let args = [
        "--image",
        png.to_str().unwrap(),
        "--width-m",
        "1.5",
        "--at-m",
        "-1.5,0",
    ];
    let preview = root.join("临时.svg");
    let temp = result(export(&src, &preview, &[PLANE, args].concat())?)?;
    assert_eq!(temp["section"]["hatch"]["image_px"], json!([4, 2]));
    assert_eq!(picture(&preview)?, rgba);
    let pat = root.join("原条目.pat");
    fs::write(&pat, "*条目\n45,0,0,0,200")?;
    let lines = root.join("线.usdc");
    result(save(
        &src,
        &lines,
        &["--pat", pat.to_str().unwrap(), "--at-m", "1.5,0"],
    )?)?;
    for ext in ["usda", "usd", "usdc", "usdz"] {
        let archive = root.join(format!("图.{ext}"));
        let saved = result(save(&lines, &archive, &args)?)?;
        assert_eq!(saved["changed"], true);
        assert_eq!(saved["section_fills"], 1);
    }
    let archive = root.join("图.usda");
    let same = result(save(&archive, &root.join("未变.usda"), &args)?)?;
    assert_eq!(same["changed"], false);
    fs::rename(png, root.join("移走"))?;
    for ext in ["usda", "usd", "usdc", "usdz"] {
        let out = root.join(format!("{ext}.svg"));
        let info = result(export(&root.join(format!("图.{ext}")), &out, &PLANE)?)?;
        let section = &info["section"];
        assert_eq!(section["holes"], 1);
        assert_eq!(section["open_segments"], 2);
        assert_eq!(section["fills"][0]["at_m"], json!([1.5, 0.]));
        assert_eq!(section["fills"][0]["image_px"], json!([4, 2]));
        assert_eq!(picture(&out)?, rgba);
    }
    let text = fs::read_to_string(&archive)?;
    assert!(!text.contains("不应嵌入的路径名") && !text.contains("patBase64"));
    let clear = root.join("清除.usdz");
    assert_eq!(
        result(save(&archive, &clear, &["--clear", "--at-m", "1.5,0"])?)?["section_fills"],
        0
    );
    let out = root.join("无图.svg");
    result(export(&clear, &out, &PLANE)?)?;
    assert!(!fs::read_to_string(out)?.contains("<image"));
    assert_eq!(fs::read(src)?, original);
    Ok(())
}

#[test]
fn section_picture_rejects_conflicts_and_damaged_archive_without_output() -> Result<()> {
    let dir = super::super::super::dir();
    let root = dir.path();
    let src = root.join("原始.usda");
    fixture(&src)?;
    let png = root.join("截面.png");
    let path = png.to_str().unwrap();
    let out = root.join("另存.usda");
    let args = ["--image", path, "--at-m", "1.5,0"];
    image::RgbaImage::new(1, 1).save(&png)?;
    assert!(!save(&src, &out, &args)?.status.success());
    image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4])).save(&png)?;
    for invalid in [
        ["--pat", path],
        ["--unit-m", "1"],
        ["--pattern", "A"],
        ["--width-m", "0"],
        ["--width-m", "NaN"],
    ] {
        assert!(
            !save(&src, &out, &[args.as_slice(), &invalid].concat())?
                .status
                .success()
        );
        assert!(!out.try_exists()?);
    }
    result(save(&src, &out, &args)?)?;
    let body = fs::read_to_string(&out)?;
    let key = "custom string rayweft:pngBase64";
    assert!(body.contains(key));
    for (i, replacement) in [
        r#"custom string rayweft:patBase64 = "KmEKMCwwLDAsMCwx""#.to_owned() + "\n" + key,
        format!("{key}Broken"),
        format!(r#"{key} = "IQ==""#) + "\ncustom string rayweft:other",
    ]
    .iter()
    .enumerate()
    {
        let broken = root.join(format!("损坏{i}.usda"));
        fs::write(&broken, body.replace(key, replacement))?;
        let diagram = root.join("不能出图.svg");
        assert!(!export(&broken, &diagram, &PLANE)?.status.success());
        assert!(!diagram.try_exists()?);
    }
    Ok(())
}
