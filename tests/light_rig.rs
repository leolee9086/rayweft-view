//! 仅检查场景光度和送往 GPU 的表项，不创建图形设备。
use anyhow::Result;
use rayweft_view::light_rig::Rig;
use threert_render::{
    desc::Light,
    scene::gpu_light,
    world::{Kind, World},
};
#[test]
fn lamp_roll_and_absolute_scale() -> Result<()> {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let path = dir.path().join("scene.json");
    std::fs::write(
        &path,
        r#"{"graph":[{"name":"wall washer","type":"PhotometricLight","profile":"a.ies","rotation":[0,0,0.70710678,0.70710678],},]}"#,
    )?;
    assert!(Rig::open(&path, dir.path()).is_err());
    std::fs::write(
        dir.path().join("a.ies"),
        "IESNA:LM-63-2002\nTILT=NONE\n1 -1 1 2 2 1 2 0 0 0 1 1 10 0 180 0 90 5 50 20 200",
    )?;
    let r = Rig::open(&path, dir.path())?;
    let mut world = World::default();
    r.install(&mut world)?;
    let (&id, node) = world.objects.last_key_value().unwrap();
    let Kind::Light(l) = &node.kind else { panic!() };
    let entry = gpu_light(l, world.world_matrix(id), 1.).unwrap();
    assert_eq!(entry.pos[3], 4.);
    assert_eq!(entry.color, [1., 1., 1., 0.]);
    assert!(entry.ext[0].abs() < 1e-5 && (entry.ext[1] - 1.).abs() < 1e-5);
    assert!((entry.dir[2] + 1.).abs() < 1e-5);
    Ok(())
}
#[test]
#[ignore = "requires the unmodified NVIDIA scene description and IES files"]
fn original_donut_lights() -> Result<()> {
    let root = std::path::PathBuf::from(std::env::var_os("RAYWEFT_IES_TEST_DIR").unwrap());
    let rig = Rig::open(
        &root.parent().unwrap().join("bistro44/official.json"),
        &root,
    )?;
    let mut w = World::default();
    rig.install(&mut w)?;
    assert_eq!((rig.count(), rig.profiled), (15, 5));
    let mut counts = [0; 3];
    for (id, obj) in &w.objects {
        let Kind::Light(l) = &obj.kind else { panic!() };
        let entry = gpu_light(l, w.world_matrix(*id), 1.).unwrap();
        assert!(entry.dir.iter().all(|f| f.is_finite()));
        match l {
            Light::Directional { .. } => counts[0] += 1,
            Light::Spot { .. } => counts[1] += 1,
            Light::Photometric { .. } => counts[2] += 1,
            _ => panic!(),
        }
    }
    assert_eq!(counts, [1, 9, 5]);
    Ok(())
}
