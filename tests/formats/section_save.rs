use super::*;

#[path = "section_picture.rs"]
mod picture;

#[test]
fn section_append_keeps_each_drawing_in_its_own_batch() -> Result<()> {
    use rayweft_view::{archive::Usd, clipping::slice::Face, import::ModelFormat};
    let root = super::super::dir();
    let src = root.path().join("原始.usda");
    fixture(&src)?;
    let pat = root.path().join("样例.pat");
    fs::write(&pat, "*线\n0,0,0,0,100")?;
    let saved = root.path().join("单份.usdc");
    result(save(
        &src,
        &saved,
        &["--at-m", "1.5,0", "--pat", pat.to_str().unwrap()],
    )?)?;
    let mut a = Usd.open(&saved)?;
    let mut b = Usd.open(&saved)?;
    let face = Face {
        volume: 0,
        axis: 2,
        upper: false,
    };
    let host = b.section(Some(1), face)?.region_at([1.5, 0.])?.entity;
    let ids = a.append(b)?;
    let twin = ids[&host];
    Transforms.world_batch(
        &mut a.world,
        &[twin],
        Mat4::from_translation(Vec3::X * 10.),
        |_, _| Ok(()),
    )?;
    let check = |doc: &mut rayweft_view::scene::Document, shot, point| -> Result<()> {
        let mut out = vec![];
        let report = doc.section(Some(shot), face)?.write_svg(&mut out)?;
        assert_eq!(report.fills.len(), 1);
        assert_eq!(report.fills[0].at_m, Some([point, 0.]));
        Ok(())
    };
    check(&mut a, 1, 1.5)?;
    check(&mut a, 3, 11.5)?;
    Transforms.delete_branch(&mut a.world, twin, |_, _| Ok(()))?;
    assert_eq!(a.export_snapshot(None)?.summary()["section_fills"], 1);
    assert!(
        a.section(Some(3), face)?
            .write_svg(Vec::new())?
            .fills
            .is_empty()
    );
    Transforms.replay_with(&mut a.world, false, |_, _| Ok(()))?;
    assert_eq!(a.export_snapshot(None)?.summary()["section_fills"], 2);
    let combined = root.path().join("组合.usdz");
    a.export_snapshot(None)?.save(&combined)?;
    let mut reopened = Usd.open(&combined)?;
    check(&mut reopened, 1, 1.5)?;
    check(&mut reopened, 3, 11.5)?;
    Ok(())
}

const PLANE: [&str; 6] = ["--shot", "1", "--box", "1", "--face", "z-min"];

fn save(input: &Path, dst: &Path, args: &[&str]) -> Result<Output> {
    Ok(Command::new(env!("CARGO_BIN_EXE_rayweft-view"))
        .arg("--save-section")
        .arg(input)
        .arg(dst)
        .args(PLANE)
        .args(args)
        .output()?)
}

fn strokes(svg: &Path) -> Result<String> {
    let source = fs::read_to_string(svg)?;
    let xml = roxmltree::Document::parse(&source)?;
    Ok(xml
        .descendants()
        .find(|n| n.attribute("class") == Some("hatch"))
        .and_then(|n| n.attribute("d"))
        .context("图纸缺少笔画")?
        .to_owned())
}

#[test]
fn section_fill_survives_new_process_without_a_pat_in_every_usd_format() -> Result<()> {
    let dir = super::super::dir();
    let root = dir.path();
    let input = root.join("原始.usdz");
    fixture(&input)?;
    let original = fs::read(&input)?;
    let pat = root.join("方管.pat");
    fs::write(
        &pat,
        ";%UNITS=CM\n*横纹,说明\n0,0,25,0,50\n*竖纹\n90,0,0,0,50\n*坏数据\nbad",
    )?;
    let source = pat.to_str().unwrap();
    let args = ["--pat", source, "--pattern", "横纹", "--at-m", "1.5,0"];
    let single = root.join("临时.svg");
    result(export(&input, &single, &[PLANE, args].concat())?)?;
    let expected = strokes(&single)?;
    let first = root.join("保存.usda");
    let receipt = result(save(&input, &first, &args)?)?;
    assert_eq!(receipt["section_fills"], 1);
    assert_eq!(receipt["changed"], true);
    assert!(!save(&input, &first, &args)?.status.success());
    let replaced = root.join("替换.usdz");
    let swap = ["--pat", source, "--pattern", "竖纹", "--at-m", "-1.5,0"];
    assert_eq!(result(save(&first, &replaced, &swap)?)?["section_fills"], 1);
    let over = root.join("仅本次.svg");
    result(export(&replaced, &over, &[PLANE, args].concat())?)?;
    assert_eq!(strokes(&over)?, expected);
    fs::rename(&pat, root.join("已移走的源文件"))?;
    for ext in ["usda", "usd", "usdc", "usdz"] {
        let archive = root.join(format!("重开.{ext}"));
        let report = result(
            Command::new(env!("CARGO_BIN_EXE_rayweft-view"))
                .arg("--save-model")
                .arg(&first)
                .arg(&archive)
                .output()?,
        )?;
        assert_eq!(report["section_fills"], 1);
        let out = root.join(format!("{ext}.svg"));
        let stats = result(export(&archive, &out, &PLANE)?)?;
        assert_eq!(stats["section"]["fills"][0]["name"], "横纹");
        assert_eq!(stats["section"]["fills"][0]["unit_m"], 0.01);
        assert_eq!(stats["section"]["holes"], 1);
        assert_eq!(strokes(&out)?, expected);
    }
    let out = root.join("替换.svg");
    let stats = result(export(&replaced, &out, &PLANE)?)?;
    assert_ne!(strokes(&out)?, expected);
    assert_eq!(stats["section"]["fills"][0]["name"], "竖纹");
    assert_eq!(stats["section"]["fills"][0]["at_m"], json!([1.5, 0.]));
    let cleared = root.join("清除.usdc");
    let clear = ["--clear", "--at-m", "1.5,0"];
    assert_eq!(
        result(save(&replaced, &cleared, &clear)?)?["section_fills"],
        0
    );
    let clean = root.join("清除.svg");
    result(export(&cleared, &clean, &PLANE)?)?;
    assert!(!fs::read_to_string(clean)?.contains("class=\"hatch\""));
    let bad = root.join("无效.usdz");
    assert!(!save(&cleared, &bad, &clear)?.status.success());
    assert!(!bad.try_exists()?);
    assert_eq!(fs::read(input)?, original);
    Ok(())
}

#[test]
fn section_save_rejects_broken_relations_and_missing_selection_without_output() -> Result<()> {
    let dir = super::super::dir();
    let root = dir.path();
    let input = root.join("原始.usda");
    fixture(&input)?;
    let pat = root.join("填充.pat");
    fs::write(&pat, "*细\n45,0,0,0,250")?;
    let pat = pat.to_str().unwrap();
    let first = root.join("已填.usda");
    for args in [
        vec!["--pat", pat],
        vec!["--pat", pat, "--at-m", "0,0"],
        vec!["--pat", pat, "--at-m", "2,0"],
        vec!["--clear", "--pat", pat, "--at-m", "1.5,0"],
        vec!["--clear"],
        vec!["--at-m", "1.5,0"],
    ] {
        assert!(!save(&input, &first, &args)?.status.success());
        assert!(!first.try_exists()?);
    }
    result(save(&input, &first, &["--pat", pat, "--at-m", "1.5,0"])?)?;
    let body = fs::read_to_string(&first)?;
    for (i, (from, to)) in [
        (
            "rayweft:instance = [</Model/Nodes/",
            "rayweft:instance = [</Model/Absent/",
        ),
        ("rayweft:axis = 2", "rayweft:axis = 3"),
        ("rayweft:fillCount = 1", "rayweft:fillCount = 2"),
        ("rayweft:patBase64 = \"", "rayweft:patBase64 = \"!"),
    ]
    .into_iter()
    .enumerate()
    {
        assert!(body.contains(from));
        let broken = root.join(format!("错误{i}.usda"));
        fs::write(&broken, body.replace(from, to))?;
        let out = root.join("不发布.svg");
        assert!(!export(&broken, &out, &PLANE)?.status.success());
        assert!(!out.try_exists()?);
    }
    Ok(())
}
