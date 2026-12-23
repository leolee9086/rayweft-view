//! 图案归属于一个框。框本身用 node 关系，填充对象用 instance 关系，均不依赖名称。
use super::{
    input::{attr, children},
    *,
};
use crate::{clipping::section::Pattern, transforms::drawings::Binding};
use base64::{Engine, engine::general_purpose::STANDARD};
use sdf::AbstractData;

pub(super) fn write(o: &mut String, drawings: &[Binding<usize>], nodes: &[Object]) -> Result<()> {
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
        // 不让 USD 的转义规则改写 PAT 的行分隔、引号、反斜杠或非 ASCII 名称。
        writeln!(
            o,
            r#" custom string rayweft:patBase64 = "{}""#,
            STANDARD.encode(&b.pattern.source)
        )?;
        writeln!(o, "}}")?;
    }
    writeln!(o, "}}")?;
    Ok(())
}

pub(super) fn read(
    d: &dyn AbstractData,
    paths: &HashMap<String, usize>,
    parent: &str,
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
            Some(Value::String(source)),
        ) = (
            attr(d, &p, "rayweft:axis")?,
            attr(d, &p, "rayweft:upper")?,
            attr(d, &p, "rayweft:local")?,
            attr(d, &p, "rayweft:atM")?,
            attr(d, &p, "rayweft:unitM")?,
            attr(d, &p, "rayweft:patBase64")?,
        )
        else {
            anyhow::bail!("截面图案参数不完整 {p}")
        };
        ensure!(
            source.len() <= Pattern::MAX_BYTES.div_ceil(3) * 4,
            "截面图案过大 {p}"
        );
        let source = STANDARD.decode(source).context("截面图案编码损坏")?;
        let pattern = Pattern::parse(std::str::from_utf8(&source)?, None, Some(unit))
            .with_context(|| format!("无效的截面图案 {p}"))?;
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
