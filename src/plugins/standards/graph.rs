use super::*;
pub const KEYS: [&str; 8] = [
    "base_color",
    "geometry_normal",
    "specular_roughness",
    "base_metalness",
    "emission_color",
    "occlusion",
    "transmission_weight",
    "specular_weight",
];
pub const PARAMS: [(&str, &str); 9] = [
    ("rough", "specular_roughness"),
    ("metal", "base_metalness"),
    ("spec", "specular_weight"),
    ("transmission", "transmission_weight"),
    ("ior", "specular_ior"),
    ("coat", "coat_weight"),
    ("coat_rough", "coat_roughness"),
    ("intensity", "emission_luminance"),
    ("thin", "geometry_thin_walled"),
];
type Kind = &'static str;
pub struct Port(pub Kind, pub Kind, pub String);
pub struct Node(pub Kind, pub String, pub Kind, pub Vec<Port>);
fn port(n: Kind, t: Kind, v: impl ToString) -> Port {
    Port(n, t, v.to_string())
}
fn vec(v: &[f32]) -> String {
    v.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}
// 连接以 # 开头，常量和资产单独按类型序列化。
pub fn nodes(l: &Look, folder: &str) -> Result<Vec<Node>> {
    let s = &l.settings;
    let j = serde_json::to_value(s)?;
    let mut g = vec![
        Node("texcoord", "Coords".into(), "vector2", vec![]),
        Node(
            "multiply",
            "Tiling".into(),
            "vector2",
            vec![
                port("in1", "vector2", "#Coords"),
                port("in2", "vector2", vec(&s.repeat)),
            ],
        ),
        Node(
            "rotate2d",
            "Rotation".into(),
            "vector2",
            vec![
                port("in", "vector2", "#Tiling"),
                port("amount", "float", s.degrees),
            ],
        ),
        Node(
            "add",
            "Offset".into(),
            "vector2",
            vec![
                port("in1", "vector2", "#Rotation"),
                port("in2", "vector2", vec(&s.offset)),
            ],
        ),
    ];
    let mut values = std::collections::BTreeMap::new();
    for (k, n) in PARAMS {
        values.insert(
            n,
            (
                if k == "thin" { "boolean" } else { "float" },
                j[k].to_string(),
            ),
        );
    }
    values.insert("base_color", ("color3", vec(&s.base[..3])));
    values.insert("geometry_opacity", ("float", s.base[3].to_string()));
    values.insert("emission_color", ("color3", vec(&s.emission)));
    for (k, id) in l.maps.iter().chain([&l.height]).enumerate() {
        let Some(id) = id else { continue };
        let ty = if k == 1 { "vector3" } else { "color3" };
        let file = format!("{folder}/t{id}.png");
        let src = format!("#Map{k}");
        let args = if s.planar {
            ["filex", "filey", "filez"]
                .map(|n| port(n, "filename", &file))
                .into_iter()
                .collect()
        } else {
            vec![
                port("file", "filename", file),
                port("texcoord", "vector2", "#Offset"),
            ]
        };
        g.push(Node(
            if s.planar {
                "triplanarprojection"
            } else {
                "image"
            },
            format!("Map{k}"),
            ty,
            args,
        ));
        // 第九张图仅供光纬细分几何，不是 OpenPBR 的着色输入。
        if k == rayweft_material_api::HEIGHT_SLOT {
            continue;
        }
        if k == 1 {
            g.push(Node(
                "normalmap",
                "Normals".into(),
                ty,
                vec![port("in", ty, src), port("scale", "float", s.normal)],
            ));
            values.insert(KEYS[k], (ty, "#Normals".into()));
            continue;
        }
        let source = if matches!(k, 0 | 4) {
            src
        } else {
            g.push(Node(
                "extract",
                format!("Channel{k}"),
                "float",
                vec![
                    port("in", ty, src),
                    port(
                        "index",
                        "integer",
                        match k {
                            2 => 1,
                            3 => 2,
                            _ => 0,
                        },
                    ),
                ],
            ));
            format!("#Channel{k}")
        };
        if k == 5 {
            g.push(Node(
                "mix",
                "Occlusion".into(),
                "float",
                vec![
                    port("fg", "float", source),
                    port("bg", "float", 1),
                    port("mix", "float", s.ao),
                ],
            ));
            let base = &mut values.get_mut("base_color").unwrap().1;
            g.push(Node(
                "multiply",
                "Occluded".into(),
                ty,
                vec![port("in1", ty, &*base), port("in2", "float", "#Occlusion")],
            ));
            *base = "#Occluded".into();
        } else {
            let (t, v) = values.get_mut(KEYS[k]).unwrap();
            g.push(Node(
                "multiply",
                format!("Weight{k}"),
                t,
                vec![port("in1", t, source), port("in2", t, &*v)],
            ));
            *v = format!("#Weight{k}");
        }
    }
    g.push(Node(
        "open_pbr_surface",
        "Surface".into(),
        "surfaceshader",
        values
            .into_iter()
            .map(|(n, (t, v))| port(n, t, v))
            .collect(),
    ));
    Ok(g)
}
pub fn space(name: &str) -> &'static str {
    if matches!(name, "Map0" | "Map4") {
        "srgb_texture"
    } else {
        "lin_rec709"
    }
}
fn escape(v: &str) -> String {
    v.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;")
        .replace('>', "&gt;")
}
pub fn xml(l: &Look, folder: &str) -> Result<String> {
    let mut x = String::from(r#"<?xml version="1.0"?><materialx version="1.39">"#);
    for Node(cat, name, ty, ports) in nodes(l, folder)? {
        writeln!(x, r#"<{cat} name="{name}" type="{ty}">"#)?;
        for Port(n, t, v) in ports {
            let (a, b) = v
                .strip_prefix('#')
                .map_or(("value", v.as_str()), |s| ("nodename", s));
            let color = if t == "filename" {
                format!(r#" colorspace="{}""#, space(&name))
            } else {
                String::new()
            };
            writeln!(
                x,
                r#"<input name="{n}" type="{t}" {a}="{}"{color}/>"#,
                escape(b)
            )?;
        }
        writeln!(x, "</{cat}>")?;
    }
    writeln!(
        x,
        r#"<surfacematerial name="Material" type="material" uiname="{}"><input name="surfaceshader" type="surfaceshader" nodename="Surface"/></surfacematerial><propertyset name="SurfaceProperties">"#,
        escape(&l.name)
    )?;
    let s = serde_json::to_value(&l.settings)?;
    for n in [
        "double",
        "cutoff",
        "normal",
        "ao",
        "planar",
        "height",
        "height_map",
        "height_refine",
    ] {
        writeln!(
            x,
            r#"<property name="{n}" type="{}" value="{}"/>"#,
            if s[n].is_boolean() {
                "boolean"
            } else {
                "float"
            },
            s[n]
        )?;
    }
    x.push_str("</propertyset></materialx>");
    Ok(x)
}
