use super::*;
use serde_json::json;

fn install(root: &Path, id: &str, exe: &str, claims: serde_json::Value) -> Result<PathBuf> {
    let folder = root.join(id);
    fs::create_dir(&folder)?;
    fs::write(folder.join("reader.exe"), b"not an executable")?;
    let manifest =
        json!({"protocol":1,"id":id,"version":"0.1.0","executable":exe,"capabilities":claims});
    fs::write(folder.join("plugin.json"), manifest.to_string())?;
    Ok(folder)
}

#[test]
fn atomic_registration_conflicts_and_disable() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let folder = install(
        root,
        "alpha",
        "reader.exe",
        json!([
            {"type":"model.import","extensions":["MeshFoo"]},
            {"type":"material.import","extensions":["coatfoo"]}
        ]),
    )?;
    let mut before = Importers::default();
    before.register(crate::archive::Usd)?;
    assert!(before.discover_packages(root)?.is_empty());
    assert!(before.extensions().any(|e| e == "meshfoo"));
    assert!(!before.accepts_material_drop(Path::new("双用途.usdz")));
    assert!(before.accepts_material_drop(Path::new("材质.COATFOO")));
    assert_eq!(before.asset_plugins()["external"][0]["id"], "alpha");
    let err = before
        .open_cancellable(Path::new("a.MeshFoo"), &|_| {}, None, &|| true)
        .err()
        .unwrap();
    assert!(err.to_string().contains("取消"));
    let err = before.load_material(Path::new("a.coatfoo")).err().unwrap();
    assert!(err.to_string().contains("启动插件"));
    fs::write(folder.join("disabled"), b"")?;
    let mut after = Importers::default();
    assert!(after.discover_packages(root)?.is_empty());
    assert!(!after.accepts_material_drop(Path::new("a.coatfoo")));
    assert!(before.extensions().any(|e| e == "meshfoo"));
    assert!(
        after.asset_plugins()["external"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    Ok(())
}

#[test]
fn no_partial_registration_or_executable_escape() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let claims = json!([{"type":"model.import","extensions":["good"]}]);
    install(root, "escape", "../reader.exe", claims.clone())?;
    install(
        root,
        "unknown",
        "reader.exe",
        json!([{"type":"other.import","extensions":["invalid"]}]),
    )?;
    install(
        root,
        "both",
        "reader.exe",
        json!([claims[0],{"type":"material.import","extensions":["MTLX"]}]),
    )?;
    install(root, "valid", "reader.exe", claims)?;
    let mut i = Importers::default();
    assert_eq!(i.discover_packages(root)?.len(), 3);
    assert_eq!(i.extensions().collect::<Vec<_>>(), ["good"]);
    assert_eq!(i.asset_plugins()["external"][0]["id"], "valid");
    Ok(())
}
