//! Xform 是位姿的唯一来源。关系目标使用完整 prim 路径，不依赖导入顺序或名称。
use super::{
    input::{attr, children, field},
    *,
};
use crate::{
    clipping::ClipVolume,
    transforms::clips::{self, Record},
};
use sdf::AbstractData;
use std::collections::HashSet;

const ROOT: &str = "/Model/Clips";

fn target(nodes: &[Object], index: usize) -> Result<String> {
    let mut path = Vec::new();
    let mut id = Some(index);
    while let Some(i) = id {
        ensure!(path.len() < nodes.len(), "裁剪引用层级成环");
        path.push(i);
        id = nodes.get(i).context("裁剪引用越界")?.parent;
    }
    let mut out = String::from("</Model/Nodes");
    for i in path.into_iter().rev() {
        write!(out, "/N{i}")?;
    }
    out.push('>');
    Ok(out)
}

pub(super) fn relation(o: &mut String, name: &str, ids: &[usize], nodes: &[Object]) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    write!(o, " custom rel rayweft:{name} = [")?;
    for (i, &id) in ids.iter().enumerate() {
        if i != 0 {
            o.push_str(", ");
        }
        o.push_str(&target(nodes, id)?);
    }
    writeln!(o, "]")?;
    Ok(())
}

pub(super) fn write(o: &mut String, export: &Export, lookup: &HashMap<usize, usize>) -> Result<()> {
    if export.clips.is_empty() {
        return Ok(());
    }
    writeln!(o, r#"def Scope "Clips" {{"#)?;
    for (i, r) in export.clips.iter().enumerate() {
        writeln!(o, r#"def Scope "C{i}" {{"#)?;
        writeln!(o, " custom bool rayweft:enabled = {}", r.enabled)?;
        let (min, max) = r.shape.bounds();
        let faces = [min, max].concat();
        let mask = faces
            .iter()
            .map(|n| i32::from(n.is_some()))
            .collect::<Vec<_>>();
        let values = faces
            .iter()
            .map(|n| n.unwrap_or_default())
            .collect::<Vec<_>>();
        writeln!(o, " custom int[] rayweft:faces = {mask:?}")?;
        writeln!(o, " custom double[] rayweft:bounds = {values:?}")?;
        // -1 表示全部，0 表示显式空集。检查条数也能发现外部编辑丢失关系。
        let count = r
            .include
            .as_ref()
            .map(|a| i32::try_from(a.len()))
            .transpose()?
            .unwrap_or(-1);
        writeln!(
            o,
            " custom int[] rayweft:counts = [{count}, {}]",
            i32::try_from(r.exclude.len())?
        )?;
        relation(o, "node", &[r.node], &export.nodes)?;
        relation(
            o,
            "include",
            r.include.as_deref().unwrap_or_default(),
            &export.nodes,
        )?;
        relation(o, "exclude", &r.exclude, &export.nodes)?;
        drawings::write(o, &r.drawings, &export.nodes, lookup)?;
        writeln!(o, "}}")?;
    }
    writeln!(o, "}}")?;
    Ok(())
}

/// 场景框和机位共同使用节点路径。只有计数和完整关系吻合才能重建引用。
pub(super) fn read_targets(
    d: &dyn AbstractData,
    paths: &HashMap<String, usize>,
    p: &str,
    key: &str,
    count: usize,
) -> Result<Vec<usize>> {
    let rel = format!("{p}.rayweft:{key}");
    let Some(Value::PathListOp(op)) = field(d, &rel, "targetPaths")? else {
        ensure!(
            count == 0 && !d.has_spec(&sdf::Path::new(&rel)?),
            "缺少裁剪关系 {rel}"
        );
        return Ok(vec![]);
    };
    // 当前读取单层存档。显式关系直接借用；列表编辑先按 USD 规则求值，
    // 再用最终路径核对计数，不能把 prepend / append 当作空关系。
    let targets;
    let items = if op.is_explicit() {
        op.explicit_items()
    } else {
        targets = op.flatten();
        &targets
    };
    ensure!(items.len() == count, "裁剪关系项数不符 {rel}");
    let mut result = Vec::with_capacity(count);
    let mut seen = HashSet::new();
    for path in items {
        let i = *paths
            .get(path.as_str())
            .with_context(|| format!("裁剪关系目标不存在：{}", path.as_str()))?;
        ensure!(seen.insert(i), "重复裁剪目标 {rel}");
        result.push(i);
    }
    Ok(result)
}

pub(super) fn present(d: &dyn AbstractData) -> Result<bool> {
    Ok(d.has_spec(&sdf::Path::new(ROOT)?))
}

pub(super) fn read(
    d: &dyn AbstractData,
    paths: &HashMap<String, usize>,
    world: &mut World,
    materials: usize,
) -> Result<Vec<Entity>> {
    let mut records = vec![];
    for name in children(d, ROOT)? {
        let p = format!("{ROOT}/{name}");
        let read_targets = |key, count| read_targets(d, paths, &p, key, count);
        let (
            Some(Value::Bool(enabled)),
            Some(Value::IntVec(mask)),
            Some(Value::DoubleVec(bounds)),
            Some(Value::IntVec(counts)),
        ) = (
            attr(d, &p, "rayweft:enabled")?,
            attr(d, &p, "rayweft:faces")?,
            attr(d, &p, "rayweft:bounds")?,
            attr(d, &p, "rayweft:counts")?,
        )
        else {
            anyhow::bail!("裁剪框参数不完整 {p}")
        };
        ensure!(
            mask.len() == 6 && bounds.len() == 6 && mask.iter().all(|n| matches!(n, 0 | 1)),
            "裁剪面参数无效 {p}"
        );
        ensure!(
            counts.len() == 2 && counts[0] >= -1 && counts[1] >= 0,
            "裁剪目标数无效 {p}"
        );
        let side =
            |k: usize| std::array::from_fn(|i| (mask[k + i] == 1).then_some(bounds[k + i] as f32));
        let include = read_targets("include", counts[0].max(0) as usize)?;
        records.push(Record {
            node: read_targets("node", 1)?[0],
            drawings: drawings::read(d, paths, &p, materials)?,
            enabled,
            shape: ClipVolume::new(side(0), side(3))?,
            include: (counts[0] >= 0).then_some(include),
            exclude: read_targets("exclude", counts[1] as usize)?,
        });
    }
    if records.is_empty() {
        return Ok(Vec::new());
    }
    // 原生解码器按输入表顺序分配 source_index。虚拟 Model 根也占一个槽位。
    let mut nodes: Vec<_> = world
        .query::<(Entity, &Node)>()
        .iter(world)
        .map(|(e, n)| (n.source_index, e))
        .collect();
    nodes.sort_unstable_by_key(|(i, _)| *i);
    let ids = nodes.into_iter().map(|(_, e)| e).collect::<Vec<_>>();
    clips::restore(world, records, &ids)?;
    Ok(ids)
}
