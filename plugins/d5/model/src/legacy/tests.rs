use super::*;
use anyhow::Context;
use std::io::Write;
use zip::{ZipWriter, write::SimpleFileOptions};

fn png_color(red: u8) -> Vec<u8> {
    let mut out = Vec::new();
    let pixel = image::RgbaImage::from_pixel(1, 1, image::Rgba([red, 10, 20, 255]));
    image::DynamicImage::ImageRgba8(pixel)
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
    out
}

fn png() -> Vec<u8> {
    png_color(200)
}

fn archive(files: &[(&str, &[u8])]) -> Result<(tempfile::NamedTempFile, Archive)> {
    let mut temp = tempfile::NamedTempFile::new()?;
    {
        let mut out = ZipWriter::new(temp.as_file_mut());
        for (name, bytes) in files {
            out.start_file(*name, SimpleFileOptions::default())?;
            out.write_all(bytes)?;
        }
        out.finish()?;
    }
    let ar = Archive::open(temp.path())?;
    Ok((temp, ar))
}

// 一个父组下挂两个同源网格实例；几何有两个材质槽和 UV；贴图一相对、一绝对路径。
const FBX: &str = r#"; FBX 7.4.0 project file
FBXHeaderExtension: {
    FBXVersion: 7400
}
Objects: {
    Geometry: 1, "Geometry::Quad", "Mesh" {
        Vertices: *12 { a: 0,0,0,100,0,0,100,100,0,0,100,0 }
        PolygonVertexIndex: *6 { a: 0,1,-3,0,2,-4 }
        LayerElementNormal: 0 {
            Version: 101
            Name: ""
            MappingInformationType: "ByPolygonVertex"
            ReferenceInformationType: "Direct"
            Normals: *18 { a: 0,0,1,0,0,1,0,0,1,0,0,1,0,0,1,0,0,1 }
        }
        LayerElementUV: 0 {
            Version: 101
            Name: "UVMap"
            MappingInformationType: "ByPolygonVertex"
            ReferenceInformationType: "IndexToDirect"
            UV: *8 { a: 0,0,1,0,1,1,0,1 }
            UVIndex: *6 { a: 0,1,2,0,2,3 }
        }
        LayerElementMaterial: 0 {
            Version: 101
            Name: ""
            MappingInformationType: "ByPolygon"
            ReferenceInformationType: "IndexToDirect"
            Materials: *2 { a: 0,1 }
        }
    }
    Model: 2, "Model::Group", "Null" {
        Properties70: {
            P: "Lcl Translation", "Lcl Translation", "", "A",100,0,0
        }
    }
    Model: 3, "Model::MeshA", "Mesh" {
        Properties70: {
            P: "Lcl Translation", "Lcl Translation", "", "A",0,200,0
        }
    }
    Model: 4, "Model::MeshB", "Mesh" {
        Properties70: {
            P: "Lcl Translation", "Lcl Translation", "", "A",300,0,0
        }
    }
    Material: 5, "Material::Brick", "" {
        Version: 102
    }
    Material: 6, "Material::Gray", "" {
        Version: 102
    }
}
Connections: {
    C: "OO",2,0
    C: "OO",3,2
    C: "OO",4,2
    C: "OO",1,3
    C: "OO",1,4
    C: "OO",5,3
    C: "OO",6,3
    C: "OO",5,4
    C: "OO",6,4
}
"#;

const XML: &str = r#"<?xml version='1.0' encoding='utf-8'?>
<D5Materials><Material>
  <Name>brick</Name>
  <Type>GENERIC</Type>
  <Opacity>1.0</Opacity>
  <DiffuseColor>#808080</DiffuseColor>
  <EmissiveColor>#FFFFFF</EmissiveColor>
  <EmissiveStrength>0</EmissiveStrength>
  <Roughness>0.25</Roughness>
  <BumpAmount>6.5</BumpAmount>
  <Metallic>0.0</Metallic>
  <Specular>0.445</Specular>
  <IndexOfRefraction>1.6</IndexOfRefraction>
  <IsSolidGlass>false</IsSolidGlass>
  <DiffuseTexture><Filepath>albedo.png</Filepath></DiffuseTexture>
  <BumpTexture><Filepath>C:/Users/Administrator/AppData/Local/export/normal.jpg</Filepath></BumpTexture>
  <RoughnessTexture><Filepath>textures/rough.jpg</Filepath></RoughnessTexture>
</Material>
<Material>
  <Name>Gray</Name>
  <Type>GENERIC</Type>
  <Opacity>1.0</Opacity>
  <DiffuseColor>#BABABA</DiffuseColor>
  <Roughness>0.2</Roughness>
  <Metallic>0</Metallic>
  <Specular>0.5</Specular>
  <IndexOfRefraction>1.5</IndexOfRefraction>
</Material>
</D5Materials>
"#;

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-4
}

#[test]
fn hierarchy_parts_and_xml_materials() -> Result<()> {
    let albedo = png_color(200);
    let normal = png_color(120);
    let rough = png_color(60);
    let (_temp, mut ar) = archive(&[
        ("model.fbx", FBX.as_bytes()),
        ("d5material.xml", XML.as_bytes()),
        ("textures/albedo.png", albedo.as_slice()),
        ("textures/normal.jpg", normal.as_slice()),
        ("textures/rough.jpg", rough.as_slice()),
    ])?;
    let asset = load(&mut ar)?;
    assert!(asset.warnings.is_empty(), "{:?}", asset.warnings);
    // 父节点优先，根为父组，两个同源实例共用一份网格。
    assert_eq!(asset.roots, vec![0]);
    assert_eq!(asset.nodes.len(), 3);
    assert_eq!(asset.nodes[0].name, "Group");
    assert_eq!(asset.nodes[0].children, vec![1, 2]);
    assert_eq!(asset.nodes[0].mesh, None);
    assert_eq!(asset.nodes[1].name, "MeshA");
    assert_eq!(asset.nodes[2].name, "MeshB");
    // 厘米换成米，列主序平移在第 13..15 项。
    assert!(close(asset.nodes[0].matrix[12], 1.0));
    assert!(close(asset.nodes[1].matrix[13], 2.0));
    assert!(close(asset.nodes[2].matrix[12], 3.0));
    let mesh = asset.nodes[1].mesh.context("MeshA 应有网格")?;
    assert_eq!(asset.nodes[2].mesh, Some(mesh));
    assert_eq!(asset.meshes.len(), 1);
    let parts = &asset.meshes[mesh];
    assert_eq!(parts.len(), 2);
    // 按多边形材质槽拆成两个 Part，引用 XML 材质（名字大小写不敏感）。
    assert_eq!(parts[0].material, 0);
    assert_eq!(parts[1].material, 1);
    assert_eq!(parts[0].positions.len(), 3);
    assert_eq!(parts[0].indices, vec![0, 1, 2]);
    assert!(close(parts[0].positions[1][0], 1.0));
    assert!(close(parts[1].positions[1][1], 1.0));
    assert_eq!(parts[0].normals[0], [0.0, 0.0, 1.0]);
    // FBX 的 UV 左下原点翻成共享 Asset 的顶左约定。
    assert_eq!(parts[0].uv, vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0]]);
    assert_eq!(parts[1].uv, vec![[0.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);

    assert_eq!(asset.materials.len(), 2);
    let brick = &asset.materials[0];
    assert_eq!(brick.name, "brick");
    assert!(close(brick.settings.base[0], linear(128.0 / 255.0)));
    assert!(close(brick.settings.base[3], 1.0));
    assert!(close(brick.settings.rough, 0.25));
    assert!(close(brick.settings.metal, 0.0));
    assert!(close(brick.settings.spec, 0.445));
    assert!(close(brick.settings.ior, 1.6));
    assert_eq!(brick.settings.emission, [1.0, 1.0, 1.0]);
    assert!(close(brick.settings.intensity, 0.0));
    assert!(close(brick.settings.cutoff, 0.0));
    assert!(brick.settings.double);
    // 贴图都来自包内：相对名、绝对路径的唯一同名文件、textures/ 前缀。
    assert_eq!(asset.images[brick.maps[0].context("基础色贴图")?], albedo);
    assert_eq!(asset.images[brick.maps[1].context("法线贴图")?], normal);
    assert_eq!(asset.images[brick.maps[2].context("粗糙度贴图")?], rough);
    assert!(brick.maps[3..].iter().all(Option::is_none));
    assert_eq!(asset.images.len(), 3);
    let gray = &asset.materials[1];
    assert_eq!(gray.name, "Gray");
    assert!(close(gray.settings.base[0], linear(0xba as f32 / 255.0)));
    assert!(close(gray.settings.rough, 0.2));
    assert!(gray.maps.iter().all(Option::is_none));
    Ok(())
}

#[test]
fn missing_and_protected_textures_are_reported() -> Result<()> {
    let xml = XML
        .replace("albedo.png", "gone.png")
        .replace("textures/rough.jpg", "secret.jpg");
    let (_temp, mut ar) = archive(&[
        ("model.fbx", FBX.as_bytes()),
        ("d5material.xml", xml.as_bytes()),
        (
            "textures/secret.jpg",
            b"All those moments will be lost in time",
        ),
    ])?;
    let asset = load(&mut ar)?;
    let brick = &asset.materials[0];
    assert!(brick.maps[0].is_none());
    assert!(brick.maps[2].is_none());
    assert!(asset.images.is_empty());
    let joined = asset.warnings.join("\n");
    assert!(joined.contains("gone.png"), "{joined}");
    assert!(joined.contains("secret.jpg"), "{joined}");
    assert!(joined.contains("受保护"), "{joined}");
    Ok(())
}

#[test]
fn opacity_is_continuous_transparency_without_cutoff() -> Result<()> {
    let xml = XML.replace("<Opacity>1.0</Opacity>", "<Opacity>0.5</Opacity>");
    let (_temp, mut ar) = archive(&[
        ("model.fbx", FBX.as_bytes()),
        ("d5material.xml", xml.as_bytes()),
        ("textures/albedo.png", png().as_slice()),
    ])?;
    let asset = load(&mut ar)?;
    // 半透明只降低不透明度，连续透明不设裁切阈值。
    for material in &asset.materials {
        assert!(close(material.settings.base[3], 0.5));
        assert!(close(material.settings.cutoff, 0.0));
    }
    Ok(())
}

#[test]
fn height_map_bump_is_not_a_normal_map() -> Result<()> {
    let height = png_color(80);
    let xml = XML.replace(
        "<BumpTexture><Filepath>C:/Users/Administrator/AppData/Local/export/normal.jpg</Filepath></BumpTexture>",
        "<BumpMapType>HEIGHT_MAP</BumpMapType>\n  <BumpTexture><Filepath>height.png</Filepath></BumpTexture>",
    );
    let (_temp, mut ar) = archive(&[
        ("model.fbx", FBX.as_bytes()),
        ("d5material.xml", xml.as_bytes()),
        ("textures/albedo.png", png().as_slice()),
        ("textures/height.png", height.as_slice()),
        ("textures/rough.jpg", png_color(60).as_slice()),
    ])?;
    let asset = load(&mut ar)?;
    let brick = &asset.materials[0];
    // HEIGHT_MAP 不冒充 RGB 法线：法线槽留空，单独留在高度图槽。
    assert!(brick.maps[1].is_none());
    let id = brick.height_map.context("高度图应保留")?;
    assert_eq!(asset.images[id], height);
    assert!(brick.settings.height_map);
    assert!(close(brick.settings.height, 0.0));
    assert!(brick.height_map.is_some());
    let joined = asset.warnings.join("\n");
    assert!(joined.contains("HEIGHT_MAP"), "{joined}");
    assert!(joined.contains("幅度"), "{joined}");
    Ok(())
}

#[test]
fn separate_opacity_texture_merges_into_alpha_not_base_color() -> Result<()> {
    let mask = png_color(200);
    let xml = XML
        .replace("<Opacity>1.0</Opacity>", "<Opacity>0.5</Opacity>")
        .replace(
            "<DiffuseTexture><Filepath>albedo.png</Filepath></DiffuseTexture>",
            "<OpacityTexture><Filepath>mask.png</Filepath></OpacityTexture>",
        );
    let (_temp, mut ar) = archive(&[
        ("model.fbx", FBX.as_bytes()),
        ("d5material.xml", xml.as_bytes()),
        ("textures/mask.png", mask.as_slice()),
        ("textures/normal.jpg", png_color(120).as_slice()),
        ("textures/rough.jpg", png_color(60).as_slice()),
    ])?;
    let asset = load(&mut ar)?;
    let brick = &asset.materials[0];
    // 独立透明度贴图并进基础色贴图的 alpha（共享 composite），不是当底色。
    let base = brick.maps[0].context("合成后的基础色贴图")?;
    assert_ne!(asset.images[base], mask);
    let composed = image::load_from_memory(&asset.images[base])?.to_rgba8();
    // 底色取白，alpha 取透明度遮罩的亮度：0.2126*200 + 0.7152*10 + 0.0722*20 ≈ 51。
    assert_eq!(composed.get_pixel(0, 0).0, [255, 255, 255, 51]);
    // 连续透明：负阈值表示 alpha 遮罩，不是裁切。
    assert!(close(brick.settings.cutoff, -1.0));
    assert!(close(brick.settings.base[3], 0.5));
    Ok(())
}

#[test]
fn fbx_own_material_without_xml() -> Result<()> {
    let fbx = FBX
        .replace(
            "Material: 5, \"Material::Brick\", \"\" {\n        Version: 102\n    }",
            "Material: 5, \"Material::Loose\", \"\" {\n        Properties70: {\n            P: \"DiffuseColor\", \"Color\", \"\", \"A\",0.2,0.4,0.6\n        }\n    }",
        )
        .replace("Material: 6, \"Material::Gray\", \"\" {", "Material: 6, \"Material::Loose2\", \"\" {");
    let (_temp, mut ar) = archive(&[
        ("a/model.fbx", fbx.as_bytes()),
        ("b/model.fbx", FBX.as_bytes()),
    ])?;
    let asset = load(&mut ar)?;
    let joined = asset.warnings.join("\n");
    assert!(joined.contains("2 个 FBX"), "{joined}");
    assert!(joined.contains("d5material.xml"), "{joined}");
    assert!(joined.contains("Loose"), "{joined}");
    // FBX 自带材质仍按开放 PBR 参数进入共享 Material。
    let loose = asset
        .materials
        .iter()
        .find(|m| m.name == "Loose")
        .context("应保留 FBX 自带材质")?;
    assert!(close(loose.settings.base[0], 0.2));
    assert!(close(loose.settings.base[1], 0.4));
    assert!(close(loose.settings.base[2], 0.6));
    // 两个实例都在，且材质槽都指向共享的材质表。
    assert_eq!(asset.nodes.len(), 3);
    let mesh = asset.nodes[1].mesh.context("网格")?;
    for part in &asset.meshes[mesh] {
        assert!(part.material < asset.materials.len());
    }
    Ok(())
}
