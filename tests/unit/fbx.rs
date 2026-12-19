use super::*;
use crate::import::{Fbx, Glb, Importers};
#[test]
fn format_dispatch() {
    let mut plugins = Importers::default();
    plugins.register(Glb).unwrap();
    plugins.register(Fbx).unwrap();
    assert!(plugins.register(Glb).is_err());
    assert!(plugins.open(Path::new("invalid.xyz")).is_err());
    assert_eq!(plugins.extensions().collect::<Vec<_>>(), ["glb", "fbx"]);
}
#[test]
fn ascii_quad() {
    let bytes = br#"; FBX 7.4.0 project file
FBXHeaderExtension: {
    FBXVersion: 7400
}
Objects: {
    Geometry: 1, "Geometry::Quad", "Mesh" {
        Vertices: *12 { a: 0,0,0,100,0,0,100,100,0,0,100,0 }
        PolygonVertexIndex: *4 { a: 0,1,2,-4 }
    }
    Model: 2, "Model::Quad", "Mesh" {
        Version: 232
    }
}
Connections: {
    C: "OO",1,2
    C: "OO",2,0
}
"#;
    let glb = convert(bytes, Path::new(".")).unwrap();
    let raster = Document::parse(&glb).unwrap().extract().unwrap();
    assert_eq!(raster.indices.len(), 6);
    assert!(((raster.max - raster.min).length() - std::f32::consts::SQRT_2).abs() < 0.001);
}
