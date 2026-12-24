//! 图案归属于一个框。框本身用 node 关系，填充对象用 instance 关系，均不依赖名称。
use super::{
    input::{attr, children},
    *,
};
use crate::{
    clipping::section::{Pattern, Payload},
    transforms::drawings::Binding,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use sdf::AbstractData;

pub(super) fn write(
    o: &mut String,
    drawings: &[Binding<usize>],
    nodes: &[Object],
    lookup: &HashMap<usize, usize>,
) -> Result<()> {
    if drawings.is_empty() {
        return Ok(());
    }
    writeln!(
        o,
        " custom int rayweft:fillCount = {}",
        i32::try_from(drawings.len())?
    )?;
    writeln!(o, r#"def Scope "Fills" {{"#)?;
    for (i, b) in drawings.iter().enumerate() {
        writeln!(o, r#"def Scope "F{i}" {{"#)?;
        clips::relation(o, "instance", &[b.host], nodes)?;
        writeln!(o, " custom int rayweft:axis = {}", b.axis)?;
        writeln!(o, " custom bool rayweft:upper = {}", b.upper)?;
        writeln!(
            o,
            " custom double[] rayweft:local = {:?}",
            b.local.to_array()
        )?;
        writeln!(o, " custom double[] rayweft:atM = {:?}", b.at)?;
        writeln!(o, " custom double rayweft:unitM = {:?}", b.pattern.unit_m())?;
        // 引用必须和网格使用同一份稀疏编号映射，材质重命名后仍然有效。
        match b.pattern.payload() {
            Payload::Bytes(field, bytes) => writeln!(
                o,
                r#" custom string rayweft:{field} = "{}""#,
                STANDARD.encode(bytes)
            )?,
            Payload::Material(slot) => {
                let id = *lookup.get(&slot).context("截面引用了未导出的材质")?;
                writeln!(o, " custom int rayweft:material = {}", i32::try_from(id)?)?;
            }
        }
        writeln!(o, "}}")?;
    }
    writeln!(o, "}}")?;
    Ok(())
}

pub(super) fn read(
    d: &dyn AbstractData,
    paths: &HashMap<String, usize>,
    parent: &str,
    materials: usize,
) -> Result<Vec<Binding<usize>>> {
    let scope = format!("{parent}/Fills");
    let names = children(d, &scope)?;
    match attr(d, parent, "rayweft:fillCount")? {
        None if names.is_empty() => return Ok(vec![]),
        Some(Value::Int(n)) if usize::try_from(n).ok() == Some(names.len()) => {}
        _ => anyhow::bail!("截面图案数量不符 {parent}"),
    }
    let mut result = Vec::with_capacity(names.len());
    for name in names {
        let p = format!("{scope}/{name}");
        let host = clips::read_targets(d, paths, &p, "instance", 1)?[0];
        let (
            Some(Value::Int(axis)),
            Some(Value::Bool(upper)),
            Some(Value::DoubleVec(local)),
            Some(Value::DoubleVec(at)),
            Some(Value::Double(unit)),
        ) = (
            attr(d, &p, "rayweft:axis")?,
            attr(d, &p, "rayweft:upper")?,
            attr(d, &p, "rayweft:local")?,
            attr(d, &p, "rayweft:atM")?,
            attr(d, &p, "rayweft:unitM")?,
        )
        else {
            anyhow::bail!("截面图案参数不完整 {p}")
        };
        let pattern = match (
            attr(d, &p, "rayweft:patBase64")?,
            attr(d, &p, "rayweft:pngBase64")?,
            attr(d, &p, "rayweft:material")?,
        ) {
            (Some(Value::String(source)), None, None) => {
                ensure!(
                    source.len() <= Pattern::MAX_BYTES.div_ceil(3) * 4,
                    "截面图案过大 {p}"
                );
                let source = STANDARD.decode(source).context("截面图案编码损坏")?;
                Pattern::parse(std::str::from_utf8(&source)?, None, Some(unit))
            }
            (None, Some(Value::String(png)), None) => Pattern::stored_png(&png, unit),
            (None, None, Some(Value::Int(slot))) => {
                let id = usize::try_from(slot)?;
                ensure!(
                    id < materials && unit == 1.,
                    "截面材质引用或米制单位无效 {p}"
                );
                Ok(Pattern::material(id))
            }
            _ => anyhow::bail!("截面填充必须且只能提供一种内容 {p}"),
        }
        .with_context(|| format!("无效的截面填充 {p}"))?;
        let [x, y, z] = local[..] else {
            anyhow::bail!("实例局部锚点维数错误 {p}")
        };
        let [u, v] = at[..] else {
            anyhow::bail!("截面投点维数错误 {p}")
        };
        result.push(Binding {
            host,
            axis: axis.try_into()?,
            upper,
            local: glam::DVec3::new(x, y, z),
            at: [u, v],
            pattern: Arc::new(pattern),
        });
    }
    Ok(result)
}
