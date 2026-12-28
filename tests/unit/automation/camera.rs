use super::*;
use rayweft_view::{
    camera::{Exposure, ExposureMode, Orbit, ViewEdit, Views},
    clipping::ClipVolume,
    transforms::{CameraEdit, Transforms, active_camera, clips::Clip},
};

const MIN: glam::Vec3 = glam::Vec3::splat(-1.);
const MAX: glam::Vec3 = glam::Vec3::splat(1.);

fn attached(initial: Orbit) -> bevy_ecs::world::World {
    let mut world = bevy_ecs::world::World::new();
    Transforms.attach_camera(&mut world, initial);
    world
}

/// 走一遍 CLI/MCP 共用的 camera_arg → CameraOptions，确认参数结构与 JSON 一致。
fn headless_options(args: &str) -> Result<crate::camera_options::CameraOptions> {
    let mut values = json!({});
    let mut args = args.split_whitespace();
    while let Some(arg) = args.next() {
        let key = arg
            .strip_prefix("--")
            .context("参数应以 -- 开头")?
            .replace('-', "_");
        let mut take = || {
            args.next()
                .map(str::to_owned)
                .context(format!("{arg} 缺少参数"))
        };
        let value = crate::camera_options::camera_arg(&key, &mut take)?
            .with_context(|| format!("未知机位参数 {arg}"))?;
        values[key.as_str()] = value;
    }
    Ok(serde_json::from_value(values)?)
}

#[test]
fn bookmark_commands_freeze_handles_and_distinguish_an_empty_list() -> Result<()> {
    let mut w = bevy_ecs::world::World::new();
    let camera = Orbit::fit(-glam::Vec3::ONE, glam::Vec3::ONE, 1.);
    Transforms.attach_camera(&mut w, camera);
    let config = Clip {
        shape: ClipVolume::new([None; 3], [Some(0.), None, None])?,
        filter: Default::default(),
        enabled: true,
    };
    let (id, ()) =
        Transforms.create_clip(&mut w, "切墙", glam::Mat4::IDENTITY, config, |_, _| Ok(()))?;
    let handle = id.to_bits().to_string();
    let request: Bookmarks = serde_json::from_value(json!({
        "document": 7, "action": "set_clips", "clips": [handle, handle],
    }))?;
    assert!(matches!(request.action, Operation::SetClips));
    let edit = Bookmarks::change_clips(&Transforms, &w, request.clips.unwrap())?;
    Transforms.edit_camera(&mut w, edit)?;
    rayweft_view::camera::ViewEdit::new(&mut w).remember(camera, 1.)?;
    let bad = active_camera(&w).unwrap().to_bits().to_string();
    assert!(Bookmarks::change_clips(&Transforms, &w, vec![handle.clone(), bad]).is_err());
    let empty = Bookmarks::change_clips(&Transforms, &w, vec![])?;
    Transforms.edit_camera(&mut w, empty)?;
    let report = |world: &bevy_ecs::world::World| -> Result<_> {
        let Output::Json(row) = Bookmarks::report(request.document, Views::read(world))? else {
            anyhow::bail!("需要机位回执")
        };
        Ok(row)
    };
    let row = report(&w)?;
    assert_eq!(row["document"], 7);
    assert_eq!(row["clips"], json!([]));
    assert_eq!(row["shots"][0]["clips"], json!([handle]));
    Transforms.undo(&mut w)?;
    assert_eq!(report(&w)?["clips"], json!([handle]));
    Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
    assert_eq!(report(&w)?["shots"], json!([]));
    Transforms.undo(&mut w)?;
    assert!(report(&w)?["clips"].is_null());
    Ok(())
}

#[test]
fn camera_view_exposure_round_trips_to_headless_camera_options() -> Result<()> {
    let initial = Orbit::fit(MIN, MAX, 1.);
    let mut w = attached(initial);
    let request: View = serde_json::from_value(json!({
        "document": 7,
        "exposure": {"mode": "physical", "aperture": 8.0, "shutter_seconds": 0.01, "iso": 100.0}
    }))?;
    let edit = request.edit(initial)?.context("需要曝光编辑")?;
    assert!(matches!(
        edit,
        CameraEdit::Exposure { exposure, continuing: false }
            if exposure.mode == ExposureMode::Physical && exposure.aperture == 8.0
    ));
    Transforms.edit_camera(&mut w, edit)?;
    let mut cam = initial;
    assert!(Transforms.pull_camera(&mut w, &mut cam)?);
    let exposure = cam.exposure();
    assert_eq!(exposure.mode, ExposureMode::Physical);
    let expected = (8.0_f32.powi(2) / 0.01 * 100.0 / 100.0).log2();
    assert!(
        (exposure.manual_ev100() - expected).abs() < 1e-4,
        "{}",
        exposure.manual_ev100()
    );
    // 回执的 view 与无头参数同构：原样并入 CameraOptions 得到同一机位与曝光。
    let report = view_report(cam);
    assert_eq!(report["exposure"]["mode"], "physical");
    let options: crate::camera_options::CameraOptions = serde_json::from_value(report)?;
    let headless = options.resolve(&Views::read(&w), MIN, MAX, 1.)?;
    assert_eq!(headless.exposure(), exposure);
    assert_eq!(headless.vertical_fov(), cam.vertical_fov());
    assert_eq!(headless.near_clip(), cam.near_clip());
    assert!((headless.distance() - cam.distance()).abs() < 1e-5);
    assert!((headless.eye() - cam.eye()).length() < 1e-4);
    let (a, b) = (headless.rotation().to_array(), cam.rotation().to_array());
    assert!(
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5),
        "{a:?} {b:?}"
    );
    // 只传 document 是查询；省略 exposure 的镜头编辑不改变已保存曝光。
    let query: View = serde_json::from_value(json!({"document": 7}))?;
    assert!(query.edit(cam)?.is_none());
    let lens: View = serde_json::from_value(json!({"document": 7, "vertical_fov": 60.0}))?;
    Transforms.edit_camera(&mut w, lens.edit(cam)?.context("需要镜头编辑")?)?;
    Transforms.pull_camera(&mut w, &mut cam)?;
    assert_eq!(cam.vertical_fov(), 60.);
    assert_eq!(cam.exposure(), exposure);
    // 撤销镜头与曝光各自恢复，不能把曝光留在旧值。
    Transforms.undo(&mut w)?;
    Transforms.undo(&mut w)?;
    let mut restored = cam;
    assert!(Transforms.pull_camera(&mut w, &mut restored)?);
    assert_eq!(restored.exposure(), Exposure::default());
    assert_eq!(restored.vertical_fov(), initial.vertical_fov());
    Ok(())
}

#[test]
fn camera_view_combines_lens_and_exposure_in_one_history_entry() -> Result<()> {
    let initial = Orbit::fit(MIN, MAX, 1.);
    let mut w = attached(initial);
    let request: View = serde_json::from_value(json!({
        "document": 7,
        "vertical_fov": 60.0,
        "exposure": {"mode": "auto", "compensation": 1.5}
    }))?;
    let edit = request.edit(initial)?.context("需要机位编辑")?;
    // 镜头与曝光一次提交，撤销/重做不拆成两步。
    assert!(matches!(edit, CameraEdit::Recall(_)));
    Transforms.edit_camera(&mut w, edit)?;
    let mut cam = initial;
    Transforms.pull_camera(&mut w, &mut cam)?;
    assert_eq!(cam.vertical_fov(), 60.);
    assert_eq!(cam.exposure().mode, ExposureMode::Auto);
    assert_eq!(cam.exposure().compensation, 1.5);
    Transforms.undo(&mut w)?;
    let mut restored = cam;
    Transforms.pull_camera(&mut w, &mut restored)?;
    assert_eq!(restored.vertical_fov(), initial.vertical_fov());
    assert_eq!(restored.exposure(), Exposure::default());
    Transforms.redo(&mut w)?;
    let mut redone = restored;
    Transforms.pull_camera(&mut w, &mut redone)?;
    assert_eq!(redone.vertical_fov(), 60.);
    assert_eq!(redone.exposure(), cam.exposure());
    Ok(())
}

#[test]
fn invalid_camera_exposure_is_rejected_without_partial_edits() -> Result<()> {
    let initial = Orbit::fit(MIN, MAX, 1.);
    let mut w = attached(initial);
    for bad in [
        json!({"document": 7, "exposure": {"mode": "manual", "aperture": 0.0}}),
        json!({"document": 7, "vertical_fov": 60.0, "exposure": {"mode": "physical", "shutter_seconds": 0.0}}),
        json!({"document": 7, "exposure": {"mode": "auto", "compensation": 11.0}}),
    ] {
        let request: View = serde_json::from_value(bad.clone())?;
        assert!(request.edit(initial).is_err(), "{bad}");
    }
    // 曝光字段本身仍须是合法 JSON；未知顶层字段和未知模式都不能被静默忽略。
    assert!(serde_json::from_value::<View>(json!({"document": 7, "ev100": 3.0})).is_err());
    assert!(
        serde_json::from_value::<View>(json!({"document": 7, "exposure": {"mode": "bogus"}}))
            .is_err()
    );
    let mut cam = initial;
    Transforms.pull_camera(&mut w, &mut cam)?;
    assert_eq!(cam.exposure(), Exposure::default());
    assert_eq!(cam.vertical_fov(), initial.vertical_fov());
    Ok(())
}

#[test]
fn headless_options_override_or_inherit_the_shot_exposure() -> Result<()> {
    let mut w = bevy_ecs::world::World::new();
    let auto = Exposure {
        mode: ExposureMode::Auto,
        compensation: 0.5,
        ..Default::default()
    };
    let shot = Orbit::fit(MIN, MAX, 1.).with_exposure(auto)?;
    ViewEdit::new(&mut w).remember(shot, 1.5)?;
    let views = Views::read(&w);
    // 省略 exposure 继承所选机位的曝光；给定时整体替换。
    let inherited = headless_options("--shot 1")?.resolve(&views, MIN, MAX, 1.5)?;
    assert_eq!(inherited.exposure(), auto);
    let manual = headless_options("--shot 1 --exposure {\"mode\":\"manual\",\"ev100\":7.5}")?
        .resolve(&views, MIN, MAX, 1.5)?;
    assert_eq!(
        manual.exposure(),
        Exposure {
            mode: ExposureMode::Manual,
            ev100: 7.5,
            ..Default::default()
        }
    );
    let physical = headless_options(
        "--exposure {\"mode\":\"physical\",\"aperture\":4,\"shutter_seconds\":0.001,\"iso\":200}",
    )?
    .resolve(&views, MIN, MAX, 1.5)?;
    let expected = (4.0_f32.powi(2) / 0.001 * 100.0 / 200.0).log2();
    assert_eq!(physical.exposure().mode, ExposureMode::Physical);
    assert!((physical.exposure().manual_ev100() - expected).abs() < 1e-4);
    let auto_override = headless_options("--exposure {\"mode\":\"auto\",\"compensation\":1.25}")?
        .resolve(&views, MIN, MAX, 1.5)?;
    assert_eq!(auto_override.exposure().mode, ExposureMode::Auto);
    assert_eq!(auto_override.exposure().compensation, 1.25);
    // 回执记录实际生效的曝光，供无头出图与窗口对照。
    let mut record = json!({});
    headless_options("--shot 1")?.record(inherited, &mut record);
    assert_eq!(record["exposure"]["mode"], "auto");
    assert_eq!(record["exposure"]["compensation"], 0.5);
    // 视口复制的命令按空白拆词时 --exposure 仍带单引号；shell 剥去引号时同样可解析。
    // 两种写法与 frame_args 的紧凑 JSON 输出保持同一机位与曝光。
    let quoted = format!(
        "{} --exposure '{}'",
        shot.frame_args([640, 480]),
        serde_json::to_string(&auto)?
    );
    let pasted = headless_options(&quoted)?.resolve(&views, MIN, MAX, 1.5)?;
    assert_eq!(pasted.exposure(), auto);
    assert!((pasted.eye() - shot.eye()).length() < 1e-4);
    assert_eq!(pasted.vertical_fov(), shot.vertical_fov());
    let bare = headless_options("--exposure {\"mode\":\"auto\",\"compensation\":0.5}")?
        .resolve(&views, MIN, MAX, 1.5)?;
    assert_eq!(bare.exposure(), auto);
    // 只有首尾引号成对才剥离；单独一个引号仍按非法 JSON 拒绝。
    assert!(headless_options("--exposure '{\"mode\":\"auto\"}").is_err());
    // CLI 与无头 MCP 共用解析：非法 JSON、非对象、越界或非有限值在解析/解析机位时拒绝。
    for bad in [
        "--exposure nope",
        "--exposure []",
        "--exposure {\"mode\":\"manual\",\"ev100\":100}",
        "--exposure {\"mode\":\"manual\",\"aperture\":1e300}",
        "--exposure",
    ] {
        let parsed = headless_options(bad)
            .and_then(|options| options.resolve(&views, MIN, MAX, 1.5).map(|_| ()));
        assert!(parsed.is_err(), "{bad}");
    }
    Ok(())
}

#[test]
fn bookmarks_remember_and_recall_exposure() -> Result<()> {
    let initial = Orbit::fit(MIN, MAX, 1.);
    let auto = Exposure {
        mode: ExposureMode::Auto,
        compensation: 1.25,
        ..Default::default()
    };
    let camera = initial.with_exposure(auto)?;
    let mut w = attached(camera);
    let id = {
        ViewEdit::new(&mut w).remember(camera, 1.5)?;
        Views::read(&w).numbered(1)?.id
    };
    // 切到手动 EV5 后取回机位 1：曝光随书签一起恢复。
    let manual = camera.with_exposure(Exposure {
        mode: ExposureMode::Manual,
        ev100: 5.0,
        ..Default::default()
    })?;
    Transforms.edit_camera(&mut w, CameraEdit::Recall(manual))?;
    let mut cam = camera;
    Transforms.pull_camera(&mut w, &mut cam)?;
    assert_eq!(cam.exposure().mode, ExposureMode::Manual);
    Transforms.edit_camera(&mut w, CameraEdit::FromEntity(id))?;
    Transforms.pull_camera(&mut w, &mut cam)?;
    assert_eq!(cam.exposure(), auto);
    // 机位报告序列化整个 Frame，曝光字段与 USD 属性同名。
    let Output::Json(row) = Bookmarks::report(7, Views::read(&w))? else {
        anyhow::bail!("需要机位回执")
    };
    assert_eq!(row["shots"][0]["exposure"]["mode"], "auto");
    assert_eq!(row["shots"][0]["exposure"]["compensation"], 1.25);
    Ok(())
}
