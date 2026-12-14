use anyhow::Result;
use rayweft_view::ies::Profile;
fn load(s: &str) -> Result<Profile> {
    let d = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let p = d.path().join("test.ies");
    std::fs::write(&p, format!("IESNA:LM-63-2002\r\nTILT=NONE\r\n1 -1 1 {s}"))?;
    Profile::open(&p, 0.)
}
#[test]
fn sphere_hemispheres_and_seams() -> Result<()> {
    let p = load("3 1 1 2 0 0 0 1 1 1 0 12 180 0 9 9 9")?;
    assert!((p.lumens() - 36. * std::f64::consts::PI).abs() < 1e-9);
    let p = load("2 1 1 2 0 0 0 1 1 1 90 180 0 20 20")?;
    assert_eq!(p.intensity(89., 180.), 0.);
    assert_eq!(p.intensity(160., 37.), 20.);
    assert!((p.lumens() - 40. * std::f64::consts::PI).abs() < 1e-9);
    let p = load("2 4 1 2 0 0 0 1 1 1 0 180 0 20 270 360 0 0 10 10 80 80 0 0")?;
    assert_eq!(p.intensity(45., 10.), 5.);
    assert_eq!(p.intensity(45., -90.), 80.);
    assert_eq!(p.intensity(45., 360.), 0.);
    let p = load("2 3 1 2 0 0 0 1 1 1 0 180 90 180 270 1 1 5 5 9 9")?;
    assert_eq!(p.intensity(30., 0.), 5.);
    assert_eq!(p.intensity(30., 315.), 7.);
    Ok(())
}
#[test]
fn signed_planes() -> Result<()> {
    for kind in [2, 3] {
        let p = load(&format!("2 2 {kind} 2 0 0 0 1 1 1 -90 90 -90 90 1 1 1 1"))?;
        assert!((p.lumens() - 2. * std::f64::consts::PI).abs() < 1e-9);
    }
    Ok(())
}
#[test]
fn tilt_external_and_inline() -> Result<()> {
    let d = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let p = d.path().join("test.ies");
    let tilt = "1 2 0 90 1 0.5";
    std::fs::write(d.path().join("lamp.tlt"), tilt)?;
    for source in ["lamp.tlt".into(), format!("INCLUDE\n{tilt}")] {
        std::fs::write(
            &p,
            format!("IESNA:LM-63-2002\nTILT={source}\n1,-1,2,2,1,1,1,1,1,1,1,1,10,0,180,0,100,100"),
        )?;
        let f = Profile::open(&p, 45.)?;
        assert_eq!(f.peak(), 150.);
        assert_eq!(f.meters[0], 0.3048);
    }
    Ok(())
}
#[test]
fn invalid_grid() {
    for bad in [
        "2 1 1 2 0 0 0 1 1 1 0 0 0 1 1",
        "2 1 1 2 0 0 0 1 1 1 0 90 0 2",
        "2 1 1 2 0 0 0 1 1 1 0 90 0 1 NaN",
    ] {
        assert!(load(bad).is_err());
    }
}
#[test]
#[ignore = "requires NVIDIA RTXDI-Assets ies-profiles directory"]
fn official_profiles() -> Result<()> {
    let mut n = 0;
    for entry in std::fs::read_dir(std::env::var_os("RAYWEFT_IES_TEST_DIR").unwrap())? {
        let path = entry?.path();
        if path.extension().is_none_or(|e| e != "ies") {
            continue;
        }
        let p = Profile::open(&path, 0.)?;
        let mut sum = 0.;
        for v in 0..360 {
            let theta = (v as f32 + 0.5) * 0.5;
            for h in 0..720 {
                sum += f64::from(p.intensity(theta, (h as f32 + 0.5) * 0.5))
                    * f64::from(theta).to_radians().sin();
            }
        }
        let integral = sum * 0.5_f64.to_radians().powi(2);
        let err = (integral / p.lumens() - 1.).abs();
        println!(
            "{} peak={} lm={} error={} axial={} lateral={}",
            path.display(),
            p.peak(),
            p.lumens(),
            err,
            p.intensity(45., 0.),
            p.intensity(45., 90.)
        );
        assert!(err < 0.002);
        n += 1;
    }
    assert_eq!(n, 19);
    Ok(())
}
