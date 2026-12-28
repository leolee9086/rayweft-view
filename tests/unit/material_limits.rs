use super::{Contents, Export, Recipe, Settings, load_material};
use anyhow::Result;
use rayweft_output::Target;

fn specimen(settings: Settings) -> Export {
    Export::new(Contents {
        enabled: true,
        items: vec![(
            7,
            "半透明灯罩".into(),
            Recipe {
                settings,
                ..Default::default()
            },
        )],
    })
}

#[test]
fn finite_coefficients_roundtrip_without_normalization() -> Result<()> {
    let s = Settings {
        base: [1.1, -0.2, 4., 0.35],
        cutoff: -1.,
        metal: 1.2,
        rough: -0.125,
        spec: 6.,
        normal: -40.,
        ao: 1.125,
        emission: [2., -0.125, 7.],
        intensity: 2e6,
        transmission: 1.03,
        ior: 0.9,
        coat: -0.2,
        coat_rough: 1.2,
        repeat: [-8e6, 2.],
        offset: [-2e6, 1e7],
        degrees: 361.,
        ..Default::default()
    };
    crate::materials::validate(&s)?;
    let dir = tempfile::tempdir()?;
    let export = specimen(s.clone());
    for name in ["over.usdz", "over.mtlx"] {
        let path = dir.path().join(name);
        export.save(&path)?;
        assert_eq!(load_material(&path)?.settings, s, "{name}");
    }
    let (_, review) = export.review_materials();
    assert_eq!(review.changes(dir.path()).count(), 0);
    Ok(())
}

#[test]
fn only_unrepresentable_fields_require_confirmation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("repair.usdz");
    let s = Settings {
        rough: f32::NAN,
        offset: [f32::INFINITY, 17.],
        spec: 9.,
        ..Default::default()
    };
    assert!(crate::materials::validate(&s).is_err());
    let export = specimen(s);
    assert!(format!("{:#}", export.save(&path).unwrap_err()).contains("rough"));
    let (proposal, review) = export.review_materials();
    let rows = review.changes(&path).collect::<Vec<_>>();
    assert_eq!(rows.len(), 2);
    assert!(rows[1].contains("offset[0]"));
    assert!(!path.exists());
    proposal.publish(&Target::new_file(&path)?)?;
    let saved = load_material(&path)?.settings;
    assert_eq!(saved.rough, Settings::default().rough);
    assert_eq!(saved.offset, [0., 17.]);
    assert_eq!(saved.spec, 9.);
    Ok(())
}

#[test]
fn derived_overflow_only_affects_usd_preview() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let usd = dir.path().join("lamp.usdz");
    let mx = dir.path().join("lamp.mtlx");
    let s = Settings {
        emission: [1e30, 1., 0.],
        intensity: 1e12,
        ..Default::default()
    };
    let export = specimen(s.clone());
    export.save(&mx)?;
    assert_eq!(load_material(&mx)?.settings, s);
    assert!(export.save(&usd).is_err());
    let (proposal, review) = export.review_materials();
    assert_eq!(review.changes(&mx).count(), 0);
    assert_eq!(review.changes(&usd).count(), 1);
    assert!(!usd.exists());
    proposal.publish(&Target::new_file(&usd)?)?;
    assert_eq!(load_material(&usd)?.settings, s);
    Ok(())
}
