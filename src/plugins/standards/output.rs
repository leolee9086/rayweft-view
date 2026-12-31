use super::*;
pub(super) fn tuple<T: std::fmt::Display>(v: &[T]) -> String {
    format!(
        "({})",
        v.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    )
}
fn mx(t: &str) -> &str {
    match t {
        "color3" => "color3f",
        "vector3" => "float3",
        "vector2" => "float2",
        "integer" => "int",
        "boolean" => "bool",
        "filename" => "asset",
        "surfaceshader" => "token",
        _ => t,
    }
}
fn material(out: &mut String, i: usize, l: &Look, folder: &str) -> Result<()> {
    let path = format!("/Model/Looks/M{i}");
    let s = &l.settings;
    writeln!(
        out,
        r#"def Material "M{i}" (displayName = {}) {{
 token outputs:surface.connect = <{path}/Preview.outputs:surface>
 token outputs:mtlx:surface.connect = <{path}/MX_Surface.outputs:out>"#,
        serde_json::to_string(&l.name)?
    )?;
    for (k, v) in serde_json::to_value(s)?.as_object().unwrap() {
        let t = if v.is_boolean() {
            "bool"
        } else if v.is_array() {
            "double[]"
        } else {
            "double"
        };
        writeln!(out, "custom {t} rayweft:{k} = {v}")?;
    }
    for (k, id) in l.maps.iter().chain([&l.height]).enumerate() {
        if let Some(id) = id {
            writeln!(out, "custom asset rayweft:map{k} = @{folder}/t{id}.png@")?;
        }
    }
    // MaterialX 与独立 mtlx 由同一个节点图生成。
    for graph::Node(cat, name, t, ports) in graph::nodes(l, folder)? {
        let nd = match cat {
            "rotate2d" => "ND_rotate2d_vector2".to_string(),
            "extract" => "ND_extract_color3".to_string(),
            "normalmap" => "ND_normalmap_float".to_string(),
            "multiply" if name == "Occluded" => "ND_multiply_color3FA".to_string(),
            _ => format!("ND_{cat}_{t}"),
        };
        writeln!(
            out,
            r#"def Shader "MX_{name}" {{
 uniform token info:id = "{nd}"
 {} outputs:out"#,
            mx(t)
        )?;
        for graph::Port(n, ty, v) in ports {
            write!(out, "{} inputs:{n}", mx(ty))?;
            if let Some(src) = v.strip_prefix('#') {
                writeln!(out, ".connect = <{path}/MX_{src}.outputs:out>")?;
            } else {
                match ty {
                    "filename" => {
                        writeln!(out, r#" = @{v}@ (colorSpace = "{}")"#, graph::space(&name))?
                    }
                    "vector2" | "color3" | "vector3" => writeln!(out, " = ({v})")?,
                    _ => writeln!(out, " = {v}")?,
                }
            }
        }
        out.push_str("}\n");
    }
    // 与保存前的变更清单共用精度转换；完整配方始终保存原有独立参数。
    let preview =
        super::super::material_review::Preview::new(s, l.maps.map(|m| m.is_some()), |_, _, _| {});
    if l.maps.iter().any(Option::is_some) {
        writeln!(
            out,
            r#"def Shader "ST" {{
 uniform token info:id = "UsdPrimvarReader_float2"
 string inputs:varname = "st"
 float2 outputs:result
}}
def Shader "UV" {{
 uniform token info:id = "UsdTransform2d"
 float2 inputs:in.connect = <{path}/ST.outputs:result>
 float2 inputs:scale = {}
 float inputs:rotation = {}
 float2 inputs:translation = {}
 float2 outputs:result
}}"#,
            tuple(&s.repeat),
            -s.degrees,
            tuple(&preview.translation)
        )?;
    }
    let mut prev = String::from(
        r#"def Shader "Preview" {
uniform token info:id = "UsdPreviewSurface"
token outputs:surface
"#,
    );
    for (k, (n, ty, ch, scale)) in [
        (
            "diffuseColor",
            "color3f",
            "rgb",
            [s.base[0], s.base[1], s.base[2], s.base[3]],
        ),
        (
            "normal",
            "normal3f",
            "rgb",
            [preview.normal, preview.normal, 2., 1.],
        ),
        ("roughness", "float", "g", [s.rough; 4]),
        ("metallic", "float", "b", [s.metal; 4]),
        (
            "emissiveColor",
            "color3f",
            "rgb",
            [
                preview.emission[0],
                preview.emission[1],
                preview.emission[2],
                1.,
            ],
        ),
        ("occlusion", "float", "r", [s.ao; 4]),
    ]
    .into_iter()
    .enumerate()
    {
        if let Some(id) = l.maps[k] {
            let bias = match k {
                1 => [-s.normal, -s.normal, -1., 0.],
                5 => [1. - s.ao, 0., 0., 0.],
                _ => [0.; 4],
            };
            writeln!(
                out,
                r#"def Shader "Texture{k}" {{
 uniform token info:id = "UsdUVTexture"
 asset inputs:file = @{folder}/t{id}.png@
 float2 inputs:st.connect = <{path}/UV.outputs:result>
 token inputs:wrapS = "repeat"
 token inputs:wrapT = "repeat"
 token inputs:sourceColorSpace = "{}"
 float4 inputs:scale = {}
 float4 inputs:bias = {}
 {} outputs:{ch}
 float outputs:a
}}"#,
                if k == 0 || k == 4 { "sRGB" } else { "raw" },
                tuple(&scale),
                tuple(&bias),
                if ch == "rgb" { "float3" } else { "float" }
            )?;
            writeln!(
                prev,
                "{ty} inputs:{n}.connect = <{path}/Texture{k}.outputs:{ch}>"
            )?;
        } else if k != 1 {
            writeln!(
                prev,
                "{ty} inputs:{n} = {}",
                if ch == "rgb" {
                    tuple(&scale[..3])
                } else {
                    scale[0].to_string()
                }
            )?;
        }
    }
    if l.maps[0].is_some() && s.cutoff != 0. {
        writeln!(
            prev,
            "float inputs:opacity.connect = <{path}/Texture0.outputs:a>"
        )?;
    } else {
        writeln!(prev, "float inputs:opacity = {}", preview.opacity)?;
    }
    for (n, v) in [
        ("ior", s.ior),
        ("clearcoat", s.coat),
        ("clearcoatRoughness", s.coat_rough),
        // ThreeRT 用负阈值表示连续 alpha；USD Preview 用零阈值表达相同模式。
        (
            "opacityThreshold",
            if s.cutoff < 0. { 0. } else { s.cutoff },
        ),
    ] {
        writeln!(prev, "float inputs:{n} = {v}")?;
    }
    out.push_str(&prev);
    out.push_str("}\n}\n");
    Ok(())
}
/// 单材质 USDZ 只写 /Model/Looks/M0，不附带几何、节点、相机或环境。
pub fn material_stage(l: &Look, folder: &str) -> Result<String> {
    let mut o = String::from(
        r#"#usda 1.0
(
 defaultPrim = "Model"
 metersPerUnit = 1
 upAxis = "Y"
)
def Xform "Model" {
def Scope "Looks" {
"#,
    );
    material(&mut o, 0, l, folder)?;
    o.push_str("}\n}\n");
    Ok(o)
}
fn array<const N: usize>(o: &mut String, name: &str, vs: &[[f32; N]], uv: bool) -> Result<()> {
    write!(o, "{name} = [")?;
    for (i, v) in vs.iter().enumerate() {
        if i > 0 {
            o.push(',');
        }
        let mut q = *v;
        if uv {
            q[1] = 1. - q[1];
        }
        o.push_str(&tuple(&q));
    }
    o.push(']');
    if name != "point3f[] points" {
        o.push_str(r#" (interpolation = "vertex")"#);
    }
    o.push('\n');
    Ok(())
}
pub fn stage(
    e: &Export,
    looks: &[Look],
    lookup: &HashMap<usize, usize>,
    folder: &str,
) -> Result<String> {
    let mut o = String::from(
        r#"#usda 1.0
(
 defaultPrim = "Model"
 metersPerUnit = 1
 upAxis = "Y"
)
def Xform "Model" {
def Scope "Looks" {
"#,
    );
    for (i, l) in looks.iter().enumerate() {
        material(&mut o, i, l, folder)?;
    }
    o.push_str(
        r#"}
def Scope "Geometry" {
token visibility = "invisible"
"#,
    );
    for (i, g) in e.meshes.iter().enumerate() {
        writeln!(o, r#"def Xform "G{i}" {{"#)?;
        let mut bound = std::collections::HashSet::new();
        for (j, p) in g.0.iter().enumerate() {
            let m = *lookup
                .get(&p.material.unwrap_or(usize::MAX))
                .context("无材质绑定")?;
            let n = p.positions.len();
            ensure!(
                p.indices.len().is_multiple_of(3)
                    && (p.normals.is_empty() || p.normals.len() == n)
                    && (p.uv.is_empty() || p.uv.len() == n),
                "网格属性不匹配"
            );
            if bound.insert(m) {
                writeln!(
                    o,
                    r#"def Material "M{m}" (references = </Model/Looks/M{m}>) {{}}"#
                )?;
            }
            writeln!(
                o,
                r#"def Mesh "Part{j}" (prepend apiSchemas = ["MaterialBindingAPI"]) {{
 rel material:binding = </Model/Geometry/G{i}/M{m}>
 bool doubleSided = {}
 uniform token subdivisionScheme = "none"
 int[] faceVertexCounts = {:?}
 int[] faceVertexIndices = {:?}"#,
                looks[m].settings.double,
                vec![3; p.indices.len() / 3],
                p.indices
            )?;
            array(&mut o, "point3f[] points", &p.positions, false)?;
            if !p.normals.is_empty() {
                array(&mut o, "normal3f[] normals", &p.normals, false)?;
            }
            if !p.uv.is_empty() {
                array(&mut o, "texCoord2f[] primvars:st", &p.uv, true)?;
            }
            o.push_str("}\n");
        }
        o.push_str("}\n");
    }
    o.push_str("}\ndef Scope \"Nodes\" {\n");
    // 显式栈保留父子层级，不递归消耗线程栈。
    let mut children = vec![vec![]; e.nodes.len() + 1];
    for (i, n) in e.nodes.iter().enumerate() {
        children[n.parent.unwrap_or(e.nodes.len())].push(i);
    }
    let mut stack: Vec<_> = children[e.nodes.len()]
        .iter()
        .rev()
        .copied()
        .map(Some)
        .collect();
    let mut count = 0;
    while let Some(item) = stack.pop() {
        let Some(i) = item else {
            o.push_str("}\n");
            continue;
        };
        count += 1;
        let n = &e.nodes[i];
        writeln!(
            o,
            r#"def Xform "N{i}" (displayName = {}) {{
 matrix4d xformOp:transform = ({})
 uniform token[] xformOpOrder = ["xformOp:transform"]"#,
            serde_json::to_string(&n.name)?,
            n.matrix
                .as_chunks::<4>()
                .0
                .iter()
                .map(|v| tuple(v))
                .collect::<Vec<_>>()
                .join(",")
        )?;
        if let Some(m) = n.mesh {
            writeln!(
                o,
                r#"def Xform "Shape" (
 instanceable = true
 references = </Model/Geometry/G{m}>
) {{}}"#
            )?;
        }
        stack.push(None);
        stack.extend(children[i].iter().rev().copied().map(Some));
    }
    ensure!(count == e.nodes.len(), "场景节点成环");
    o.push_str("}\n");
    clips::write(&mut o, e, lookup)?;
    if let Some(table) = &e.display {
        display::write(&mut o, table, &e.nodes)?;
    }
    cameras::write(&mut o, e)?;
    if let Some(sky) = &e.environment {
        environment::write(&mut o, sky, folder)?;
    }
    o.push_str("}\n");
    Ok(o)
}
