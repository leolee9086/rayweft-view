//! convert.rs 的场景图、材质与 RWAS 线格式测试。
use super::*;
use skpwright::{Color, Release, WriteOptions};

/// 10 英寸见方的正方形，在 SketchUp 的 XY 平面上（Z 向上）。
fn square() -> [[f64; 3]; 4] {
    [
        [0.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
        [10.0, 10.0, 0.0],
        [0.0, 10.0, 0.0],
    ]
}

fn near(got: &[f32], want: [f32; 3]) {
    for (got, want) in got.iter().zip(want) {
        assert!((got - want).abs() < 1e-6, "{got} vs {want}");
    }
}

#[test]
fn root_matrix_maps_inches_z_up_to_meters_y_up() {
    let at = |p: [f32; 3]| -> [f32; 3] {
        std::array::from_fn(|r| ROOT[r] * p[0] + ROOT[4 + r] * p[1] + ROOT[8 + r] * p[2])
    };
    // 三根轴：x 不变，SketchUp 的 z 变成 Y，y 变成 -Z，长度从英寸换成米。
    assert_eq!(at([1.0, 0.0, 0.0]), [0.0254, 0.0, 0.0]);
    assert_eq!(at([0.0, 1.0, 0.0]), [0.0, 0.0, -0.0254]);
    assert_eq!(at([0.0, 0.0, 1.0]), [0.0, 0.0254, 0.0]);
    assert_eq!(at([0.0, 0.0, 0.0]), [0.0; 3]);
}

#[test]
fn local_transforms_stay_in_inches_on_sketchup_axes() {
    assert_eq!(
        columns(Transform::translation([10.0, 20.0, 30.0])),
        [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 10.0, 20.0, 30.0, 1.0
        ]
    );
    assert_eq!(columns(Transform::IDENTITY), IDENTITY);
}

#[test]
fn top_level_instances_get_the_root_matrix_premultiplied() {
    // 单位变换的顶层实例就是根矩阵本身。
    assert_eq!(placed(Transform::IDENTITY), ROOT);
    // 平移在实例自己的英寸、原轴里，再被根矩阵换算成米、Y 向上。
    let moved = placed(Transform::translation([10.0, 20.0, 30.0]));
    near(&moved[12..15], [0.254, 0.762, -0.508]);
    assert_eq!(&moved[..12], &ROOT[..12]);
}

#[test]
fn instances_share_meshes_and_inherit_paint() -> Result<()> {
    let mut model = Model::new();
    let (group, first) = model.add_group(
        Entities::Root,
        "Table",
        Transform::translation([1.0, 2.0, 3.0]),
    )?;
    model.add_face(Entities::Definition(group), &square(), &[])?;
    let red = model.add_material("Red", Color::new(255, 0, 0, 255))?;
    model.instance_mut(first).unwrap().set_material(Some(red))?;
    model.add_instance(
        Entities::Root,
        group,
        Transform::translation([10.0, 0.0, 0.0]),
    )?;
    model.add_instance(
        Entities::Root,
        group,
        Transform::translation([20.0, 0.0, 0.0]),
    )?;

    let mut encoder = Encoder::new(&model);
    encoder.scene("graph")?;

    // 顶层实例平铺成场景根，不再套一层文件节点。
    assert_eq!(encoder.nodes.len(), 3);
    assert_eq!(encoder.roots, vec![0, 1, 2]);
    assert_eq!(encoder.nodes[0].name, "Table");
    // 实例名优先，其次定义名；没有实例名的后两个组用定义名。
    let definition = model.definition(group).unwrap().name().to_owned();
    assert_eq!(encoder.nodes[1].name, definition);
    assert_eq!(encoder.nodes[2].name, definition);
    // 顶层矩阵已预乘根变换；实例自己的平移是英寸 (1, 2, 3)。
    near(&encoder.nodes[0].matrix[12..15], [0.0254, 0.0762, -0.0508]);
    // 第一个实例继承了红材质；另外两个共享同一份无材质的网格。
    let painted = encoder.nodes[0].mesh.expect("有可见面");
    let plain = encoder.nodes[1].mesh.expect("有可见面");
    assert_eq!(encoder.nodes[2].mesh, Some(plain));
    assert_ne!(painted, plain);
    assert_eq!(encoder.meshes.len(), 2, "共享定义只按继承材质各建一次");
    let named = |mesh: usize| {
        let parts = &encoder.meshes[mesh];
        assert_eq!(parts.len(), 1);
        encoder.materials[parts[0].slot].name.clone()
    };
    assert_eq!(named(painted), "Red");
    assert_eq!(named(plain), "Default");
    Ok(())
}

#[test]
fn loose_faces_beside_child_instances_become_a_selectable_leaf() -> Result<()> {
    let mut model = Model::new();
    let (outer, _) = model.add_group(Entities::Root, "Cabinet", Transform::IDENTITY)?;
    model.add_face(Entities::Definition(outer), &square(), &[])?;
    let (inner, _) = model.add_group(
        Entities::Definition(outer),
        "Drawer",
        Transform::translation([0.0, 0.0, 5.0]),
    )?;
    model.add_face(Entities::Definition(inner), &square(), &[])?;
    // 文件根自己的散面。
    model.add_face(Entities::Root, &square(), &[])?;

    let mut encoder = Encoder::new(&model);
    encoder.scene("graph")?;

    // 根散面是一片独立叶子，不包住顶层实例。
    assert_eq!(encoder.roots, vec![0, 1]);
    assert_eq!(encoder.nodes[0].name, "graph");
    assert_eq!(encoder.nodes[0].matrix, ROOT);
    assert!(encoder.nodes[0].mesh.is_some() && encoder.nodes[0].children.is_empty());
    // 顶层组平铺为根，矩阵预乘根变换。
    let cabinet = &encoder.nodes[1];
    assert_eq!(cabinet.name, "Cabinet");
    assert_eq!(cabinet.matrix, ROOT);
    assert!(cabinet.mesh.is_none(), "散面和子实例都有时，散面拆成叶子");
    // 叶子排在子项第一位，与组合共用坐标系（局部矩阵是单位阵）。
    let (leaf, drawer) = (cabinet.children[0], cabinet.children[1]);
    assert_eq!(encoder.nodes[leaf].name, "Cabinet");
    assert_eq!(encoder.nodes[leaf].matrix, IDENTITY);
    assert!(encoder.nodes[leaf].mesh.is_some() && encoder.nodes[leaf].children.is_empty());
    assert_eq!(encoder.nodes[drawer].name, "Drawer");
    assert_eq!(
        encoder.nodes[drawer].matrix,
        [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 5.0, 1.0
        ]
    );
    assert!(encoder.nodes[drawer].mesh.is_some());
    Ok(())
}

#[test]
fn hidden_instances_and_layers_are_skipped() -> Result<()> {
    let mut model = Model::new();
    let (shown, _) = model.add_group(Entities::Root, "Shown", Transform::IDENTITY)?;
    model.add_face(Entities::Definition(shown), &square(), &[])?;

    let off = model.add_layer("Off")?;
    let (off_group, on_off) = model.add_group(Entities::Root, "OnOff", Transform::IDENTITY)?;
    model.add_face(Entities::Definition(off_group), &square(), &[])?;
    model.instance_mut(on_off).unwrap().set_layer(off)?;

    let (hidden, hidden_instance) =
        model.add_group(Entities::Root, "Hidden", Transform::IDENTITY)?;
    model.add_face(Entities::Definition(hidden), &square(), &[])?;
    model.add_group(Entities::Definition(hidden), "Nested", Transform::IDENTITY)?;
    model
        .instance_mut(hidden_instance)
        .unwrap()
        .set_hidden(true)?;

    model.layer_mut(off).unwrap().set_visible(false)?;

    let mut encoder = Encoder::new(&model);
    encoder.scene("graph")?;
    assert_eq!(encoder.nodes.len(), 1, "隐藏的实例连同它的子组件整枝略过");
    assert_eq!(encoder.roots, vec![0]);
    assert_eq!(encoder.nodes[0].name, "Shown");
    Ok(())
}

#[test]
fn materials_are_linear_with_opacity_textures_and_cutoff() -> Result<()> {
    let mut model = Model::new();
    let red = model.add_material("Red", Color::new(255, 0, 0, 255))?;
    let glass = model.add_material("Glass", Color::new(255, 255, 255, 128))?;
    // 只给签名和 IHDR 开头的假 PNG：类型 6（RGBA）在偏移 25。
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend([0u8; 16]);
    png.extend([8, 6]);
    let leaf = model.add_textured_material("Leaf", png.clone(), [12.0, 12.0])?;
    let jpeg = b"\xff\xd8\xff\xe0".to_vec();
    let photo = model.add_textured_material("Photo", jpeg.clone(), [4.0, 4.0])?;

    let mut encoder = Encoder::new(&model);
    let default = encoder.slot(None, true)?;
    assert_eq!(encoder.materials[default].name, "Default");
    assert_eq!(
        encoder.materials[default].color,
        [linear(230), linear(230), linear(230), 1.0]
    );
    assert!(encoder.materials[default].double);

    let red_slot = encoder.slot(Some(red), true)?;
    let red_entry = &encoder.materials[red_slot];
    assert_eq!(red_entry.name, "Red");
    assert_eq!(red_entry.color, [1.0, 0.0, 0.0, 1.0]);
    assert!(red_entry.image.is_none() && red_entry.cutoff.is_none());
    // 同一材质的不同双面标志各占一槽，相同的复用。
    let red_two_sided = encoder.slot(Some(red), false)?;
    assert_ne!(red_slot, red_two_sided);
    assert!(!encoder.materials[red_two_sided].double);
    assert_eq!(encoder.slot(Some(red), true)?, red_slot);

    // 半透明：alpha 来自 opacity，不是颜色的 alpha 字节。
    let glass_slot = encoder.slot(Some(glass), true)?;
    let glass_color = encoder.materials[glass_slot].color;
    assert_eq!(
        [glass_color[0], glass_color[1], glass_color[2]],
        [1.0, 1.0, 1.0]
    );
    assert!(
        (glass_color[3] - 128.0 / 255.0).abs() < 1e-6,
        "{glass_color:?}"
    );

    // 贴图：材质色只留不透明度；自带 alpha 的 PNG 在完全不透明时按 0.5 裁切。
    let leaf_slot = encoder.slot(Some(leaf), true)?;
    let leaf_entry = &encoder.materials[leaf_slot];
    assert_eq!(leaf_entry.name, "Leaf");
    assert_eq!(leaf_entry.color, [1.0, 1.0, 1.0, 1.0]);
    assert_eq!(leaf_entry.image, Some(0));
    assert_eq!(leaf_entry.cutoff, Some(0.5));
    // 不带 alpha 的 JPEG 不裁切，图像单独存放。
    let photo_slot = encoder.slot(Some(photo), true)?;
    assert_eq!(encoder.materials[photo_slot].image, Some(1));
    assert_eq!(encoder.materials[photo_slot].cutoff, None);
    let stored: Vec<&[u8]> = encoder.images.iter().map(|image| image.as_ref()).collect();
    assert_eq!(stored, vec![png.as_slice(), jpeg.as_slice()]);
    Ok(())
}

#[test]
fn alpha_channel_reads_png_color_types_and_trns() {
    let png = |color_type: u8| {
        let mut image = b"\x89PNG\r\n\x1a\n".to_vec();
        image.extend([0u8; 16]);
        image.extend([8, color_type]);
        image
    };
    assert!(alpha_channel(&png(4)), "灰度+alpha");
    assert!(alpha_channel(&png(6)), "RGBA");
    assert!(!alpha_channel(&png(2)));
    assert!(!alpha_channel(&png(3)));
    // 调色板或真彩色用 tRNS 块声明透明色。
    let mut trns = png(3);
    trns.extend(b"tRNS");
    assert!(alpha_channel(&trns));
    assert!(!alpha_channel(b"\xff\xd8\xff\xe0"), "JPEG 没有 alpha 通道");
}

#[test]
fn self_placing_definitions_are_reported() -> Result<()> {
    let mut model = Model::new();
    let (group, _) = model.add_group(Entities::Root, "Loop", Transform::IDENTITY)?;
    model.add_face(Entities::Definition(group), &square(), &[])?;
    model.add_instance(Entities::Definition(group), group, Transform::IDENTITY)?;
    let mut encoder = Encoder::new(&model);
    let error = encoder.scene("graph").expect_err("自引用定义应当报错");
    assert!(format!("{error:#}").contains("循环引用"), "{error:#}");
    Ok(())
}

#[test]
fn encode_writes_a_native_document_with_only_top_levels_converted() -> Result<()> {
    let mut model = Model::new();
    let (boxed, _) = model.add_group(
        Entities::Root,
        "Box",
        Transform::translation([10.0, 20.0, 30.0]),
    )?;
    model.add_face(Entities::Definition(boxed), &square(), &[])?;
    let (roof, _) = model.add_group(
        Entities::Root,
        "Roof",
        Transform::translation([0.0, 0.0, 10.0]),
    )?;
    model.add_face(Entities::Definition(roof), &square(), &[])?;
    // 文件根自己的散面：独立叶子，名字取文件名。
    model.add_face(Entities::Root, &square(), &[])?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("graph.skp");
    model.write(&path, &WriteOptions::new().release(Release::R2017))?;

    let stages = std::sync::Mutex::new(Vec::new());
    let bytes = encode(&path, &|label| stages.lock().unwrap().push(label))?;
    assert_eq!(
        stages.into_inner().unwrap(),
        [
            "读取 SketchUp 模型",
            "提取组件、材质与贴图",
            "传输网格与贴图"
        ]
    );
    assert_eq!(&bytes[..8], b"RWAS0001");

    // 宿主解码器接受这份资产：三个根、全局矩阵和几何都能落地。
    let catalog = crate::texture_plugins::Catalog::discover();
    let textures = catalog.snapshot()?;
    let mut doc = crate::native::decode(&bytes, &textures)?;
    let mut nodes: Vec<_> = {
        let mut query = doc
            .world
            .query::<(&crate::scene::Node, &crate::native::Label)>();
        query
            .iter(&doc.world)
            .map(|(node, label)| {
                (
                    node.source_index,
                    label.0.to_string(),
                    node.global,
                    node.parent.is_some(),
                )
            })
            .collect()
    };
    nodes.sort_by_key(|row| row.0);
    let names: Vec<_> = nodes.iter().map(|row| row.1.as_str()).collect();
    assert_eq!(names, ["graph", "Box", "Roof"]);
    assert!(nodes.iter().all(|row| !row.3), "三个节点都平铺在场景根");
    // 根矩阵把英寸、Z 向上换成米、Y 向上；顶层实例只带自己的英寸平移。
    near(&nodes[0].2.w_axis.truncate().to_array(), [0.0, 0.0, 0.0]);
    near(
        &nodes[1].2.w_axis.truncate().to_array(),
        [0.254, 0.762, -0.508],
    );
    near(&nodes[2].2.w_axis.truncate().to_array(), [0.0, 0.254, 0.0]);
    // 顶点仍是英寸、SketchUp 原轴。
    let geometry = {
        let mut query = doc
            .world
            .query::<(&crate::scene::Geometry, &crate::native::Label)>();
        query
            .iter(&doc.world)
            .find(|(_, label)| &*label.0 == "Box")
            .map(|(geometry, _)| geometry.0.clone())
    }
    .context("Box 没有几何")?;
    let part = geometry.first().context("Box 没有批次")?;
    for corner in square() {
        let expected = corner.map(|v| v as f32);
        assert!(part.positions.contains(&expected), "缺少顶点 {expected:?}");
    }
    Ok(())
}

#[test]
fn models_without_visible_faces_are_rejected() -> Result<()> {
    let mut model = Model::new();
    let (group, instance) = model.add_group(Entities::Root, "Hidden", Transform::IDENTITY)?;
    model.add_face(Entities::Definition(group), &square(), &[])?;
    model.instance_mut(instance).unwrap().set_hidden(true)?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("hidden.skp");
    model.write(&path, &WriteOptions::new().release(Release::R2017))?;
    let error = encode(&path, &|_| {}).expect_err("只有隐藏面应当报错");
    assert!(
        format!("{error:#}").contains("没有可见的三角面"),
        "{error:#}"
    );
    Ok(())
}
