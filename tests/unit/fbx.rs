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

// 一个父组、一个空组和三个同源实例。名字可以重复，材质在实例上绑定。
// 几何偏移只作用于当前网格，不能沿父子链传给子模型。
const ASSEMBLY: &str = r#"; FBX 7.4.0 project file
FBXHeaderExtension: {
    FBXVersion: 7400
}
Objects: {
    Geometry: 1, "Geometry::板坯", "Mesh" {
        Vertices: *9 { a: 0,0,0,100,0,0,0,100,0 }
        PolygonVertexIndex: *3 { a: 0,1,-3 }
        LayerElementMaterial: 0 {
            MappingInformationType: "AllSame"
            ReferenceInformationType: "IndexToDirect"
            Materials: *1 { a: 0 }
        }
    }
    Model: 2, "Model::柜体", "Null" {
        Properties70: {
            P: "Lcl Translation", "Lcl Translation", "", "A",100,0,0
        }
    }
    Model: 3, "Model::板", "Mesh" {
        Properties70: {
            P: "Lcl Translation", "Lcl Translation", "", "A",0,200,0
            P: "GeometricTranslation", "Vector3D", "Vector", "",0,0,50
        }
    }
    Model: 4, "Model::板", "Mesh" {
        Properties70: {
            P: "Lcl Translation", "Lcl Translation", "", "A",300,0,0
        }
    }
    Model: 5, "Model::隔板", "Mesh" {
        Properties70: {
            P: "Lcl Translation", "Lcl Translation", "", "A",0,0,100
        }
    }
    Model: 6, "Model::空组", "Null" {
        Version: 232
    }
    Material: 7, "Material::木色", "" {
        Version: 102
    }
    Material: 8, "Material::灰色", "" {
        Version: 102
    }
}
Connections: {
    C: "OO",2,0
    C: "OO",6,0
    C: "OO",3,2
    C: "OO",4,3
    C: "OO",5,2
    C: "OO",1,3
    C: "OO",1,4
    C: "OO",1,5
    C: "OO",7,3
    C: "OO",7,4
    C: "OO",7,5
}
"#;

fn assembly(source: &str) -> Result<Document> {
    Document::parse(&convert(source.as_bytes(), Path::new("."))?)
}

#[test]
fn hierarchy_keeps_groups_names_local_frames_and_instances() -> Result<()> {
    use crate::{
        hierarchy::Trees,
        scene::{Geometry, Node},
        transforms::Transforms,
    };
    use glam::{Mat4, Vec3};
    use std::sync::Arc;

    let mut doc = assembly(ASSEMBLY)?;
    let tree = Trees.get(&mut doc.world);
    assert_eq!(tree.nodes.len(), 5);
    assert_eq!(tree.roots.len(), 2);
    let find = |name: &str| tree.nodes.values().find(|n| &*n.name == name).unwrap().id;
    let group = find("柜体");
    assert!(!tree.nodes[&group].mesh);
    assert!(tree.nodes[&find("空组")].children.is_empty());
    let shelf = find("隔板");
    let board = *tree.nodes[&group]
        .children
        .iter()
        .find(|&&i| i != shelf)
        .unwrap();
    let child = tree.nodes[&board].children[0];
    assert_eq!(tree.nodes[&board].name.as_ref(), "板");
    assert_eq!(tree.nodes[&board].name, tree.nodes[&child].name);
    assert!(tree.nodes[&child].mesh && tree.nodes[&board].mesh);
    let geom = |id| doc.world.get::<Geometry>(id).unwrap().0.clone();
    assert!(Arc::ptr_eq(&geom(child), &geom(shelf)));
    assert!(!Arc::ptr_eq(&geom(board), &geom(child)));
    let point = |doc: &Document, id| {
        let p = doc.world.get::<Geometry>(id).unwrap().0[0].positions[0];
        doc.world
            .get::<Node>(id)
            .unwrap()
            .global
            .transform_point3(p.into())
    };
    assert!(point(&doc, board).abs_diff_eq(Vec3::new(1., 2., 0.5), 1e-5));
    assert!(point(&doc, child).abs_diff_eq(Vec3::new(4., 2., 0.), 1e-5));
    let still = point(&doc, shelf);
    Transforms.world_batch(
        &mut doc.world,
        &[board, child],
        Mat4::from_translation(Vec3::Y),
        |_, _| Ok(()),
    )?;
    assert!(point(&doc, child).abs_diff_eq(Vec3::new(4., 3., 0.), 1e-5));
    assert_eq!(point(&doc, shelf), still);
    Transforms.replay_with(&mut doc.world, false, |_, _| Ok(()))?;
    assert!(point(&doc, child).abs_diff_eq(Vec3::new(4., 2., 0.), 1e-5));
    Ok(())
}

#[test]
fn instance_material_is_not_taken_from_first_owner() -> Result<()> {
    use crate::{hierarchy::Trees, scene::Geometry};
    let mut doc = assembly(&ASSEMBLY.replace("7,5", "8,5"))?;
    let names = doc.world.resource::<crate::materials::Names>().0.clone();
    let nodes = Trees
        .get(&mut doc.world)
        .nodes
        .values()
        .filter(|n| n.mesh)
        .map(|n| (n.id, n.name.clone()))
        .collect::<Vec<_>>();
    assert_eq!(nodes.len(), 3);
    for (id, name) in nodes {
        let mat = doc.world.get::<Geometry>(id).unwrap().0[0]
            .material
            .unwrap();
        assert_eq!(
            names[&mat],
            if &*name == "隔板" {
                "灰色"
            } else {
                "木色"
            }
        );
    }
    Ok(())
}
