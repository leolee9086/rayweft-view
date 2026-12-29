//! 文档级显示状态表：命名状态、稀疏显隐规则与裁剪框选择。
//! 引用只使用本次导出表内的节点下标（对应 /Model/Nodes/N{i}），不写运行时实体号。
//! 机位与状态的绑定写在相机 prim 上（rayweft:displayState），旧档没有本作用域。
use super::input::{attr, children};
use super::*;
use sdf::AbstractData;
use std::collections::HashSet;

pub(crate) const ROOT: &str = "/Model/Display";

// 显隐规则在文件里写整数，取值由 crate::display::Rule::code()/from_code() 定义，
// 读取时逐值校验，不依赖枚举声明顺序。

/// 裁剪框选择：-1 跟随场景，0 明确无框，n>0 明确 n 个框。与机位旧字段同语义。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Choice {
    Scene,
    Empty,
    Only(Vec<usize>),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct State {
    pub id: u64,
    pub name: String,
    /// 稀疏覆盖：节点下标（本次导出表内）与规则值。未列出的节点是继承。
    pub rules: Vec<(usize, i32)>,
    pub clips: Choice,
}

/// 一次导出/导入的完整显示表。`bindings` 的键是机位在导出表内的序号：
/// 0 = 活动视图，1.. = 第 i 个已保存机位。
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Table {
    pub current: u64,
    pub states: Vec<State>,
    pub bindings: Vec<(usize, u64)>,
}

impl Choice {
    pub(crate) fn count(&self) -> i32 {
        match self {
            Self::Scene => -1,
            Self::Empty => 0,
            Self::Only(ids) => i32::try_from(ids.len()).unwrap_or(i32::MAX),
        }
    }
    pub(crate) fn ids(&self) -> &[usize] {
        match self {
            Self::Only(ids) => ids,
            _ => &[],
        }
    }
}

/// 只写已有显示表。没有显示表（旧语义文档）时不写本作用域，旧机位的裁剪字段照旧。
pub(crate) fn write(o: &mut String, table: &Table, nodes: &[Object]) -> Result<()> {
    if table.states.is_empty() {
        return Ok(());
    }
    writeln!(o, "def Scope \"Display\" {{")?;
    writeln!(
        o,
        " custom int rayweft:current = {}",
        i32::try_from(table.current)?
    )?;
    for (i, s) in table.states.iter().enumerate() {
        writeln!(o, " def Scope \"S{i}\" {{")?;
        writeln!(o, "  custom int rayweft:id = {}", i32::try_from(s.id)?)?;
        writeln!(
            o,
            "  custom string rayweft:name = {}",
            serde_json::to_string(&s.name)?
        )?;
        let mut rules = s.rules.clone();
        rules.sort_unstable_by_key(|r| r.0);
        // 空规则不写数组属性：缺省即继承，也避免依赖空数组字面量。
        if !rules.is_empty() {
            let keys: Vec<i32> = rules
                .iter()
                .map(|r| i32::try_from(r.0))
                .collect::<Result<_, _>>()?;
            writeln!(o, "  custom int[] rayweft:ruleNodes = {keys:?}")?;
            let values: Vec<i32> = rules.iter().map(|r| r.1).collect();
            writeln!(o, "  custom int[] rayweft:ruleValues = {values:?}")?;
        }
        writeln!(o, "  custom int rayweft:clipCount = {}", s.clips.count())?;
        clips::relation(o, "clips", s.clips.ids(), nodes)?;
        writeln!(o, " }}")?;
    }
    writeln!(o, "}}")?;
    Ok(())
}

/// 机位 prim 上的绑定。`slot` 与 `Table::bindings` 的键一致。
pub(crate) fn binding(o: &mut String, state: u64) -> Result<()> {
    writeln!(
        o,
        " custom int rayweft:displayState = {}",
        i32::try_from(state)?
    )?;
    Ok(())
}

/// 旧版读取器只看机位自己的裁剪字段：新档从绑定状态的选择派生写出，保持两种读者一致。
pub(crate) fn camera_clips(
    o: &mut String,
    table: &Table,
    slot: usize,
    nodes: &[Object],
) -> Result<()> {
    let Some(&(_, id)) = table.bindings.iter().find(|(s, _)| *s == slot) else {
        return Ok(());
    };
    let Some(state) = table.states.iter().find(|s| s.id == id) else {
        return Ok(());
    };
    match &state.clips {
        // 旧读取器把缺少计数当作跟随场景；负计数会被它拒绝，所以不写。
        Choice::Scene => {}
        Choice::Empty => writeln!(o, " custom int rayweft:clipCount = 0")?,
        Choice::Only(ids) => {
            writeln!(
                o,
                " custom int rayweft:clipCount = {}",
                i32::try_from(ids.len())?
            )?;
            clips::relation(o, "clips", ids, nodes)?;
        }
    }
    Ok(())
}

pub(crate) fn present(d: &dyn AbstractData) -> Result<bool> {
    Ok(d.has_spec(&sdf::Path::new(ROOT)?))
}

fn read_choice(d: &dyn AbstractData, paths: &HashMap<String, usize>, p: &str) -> Result<Choice> {
    match attr(d, p, "rayweft:clipCount")? {
        None => {
            ensure!(
                !d.has_spec(&sdf::Path::new(&format!("{p}.rayweft:clips"))?),
                "显示状态缺少裁剪框计数 {p}"
            );
            Ok(Choice::Scene)
        }
        Some(Value::Int(-1)) => Ok(Choice::Scene),
        Some(Value::Int(0)) => Ok(Choice::Empty),
        Some(Value::Int(n)) if n > 0 => Ok(Choice::Only(clips::read_targets(
            d, paths, p, "clips", n as usize,
        )?)),
        Some(Value::Int(n)) if n < -1 => anyhow::bail!("显示状态裁剪框计数无效 {p}: {n}"),
        _ => anyhow::bail!("显示状态裁剪框计数无效 {p}"),
    }
}

/// 读取显示表。旧档没有 /Model/Display 时返回 None，调用方按旧机位各自独立迁移。
/// 返回的节点下标是本次解码的节点表下标（与 `paths` 的值同一坐标系）。
pub(crate) fn read(
    d: &dyn AbstractData,
    paths: &HashMap<String, usize>,
    clip_nodes: &HashSet<usize>,
) -> Result<Option<Table>> {
    if !present(d)? {
        return Ok(None);
    }
    let current = match attr(d, ROOT, "rayweft:current")? {
        Some(Value::Int(v)) if v >= 0 => v as u64,
        _ => anyhow::bail!("显示状态缺少当前状态 {ROOT}"),
    };
    // 文件内节点下标是导出表下标（/Model/Nodes/N{i} 的末段）；解码后的节点表可能重排。
    // 通过完整路径表把导出下标映射回本次解码的节点下标，规则与裁剪引用共用这一坐标系。
    let mut exported = HashMap::new();
    for (path, &decoded) in paths {
        if let Some(key) = path
            .rsplit('/')
            .next()
            .and_then(|name| name.strip_prefix('N'))
            .and_then(|n| n.parse::<usize>().ok())
        {
            ensure!(
                exported.insert(key, decoded).is_none(),
                "重复的场景节点路径 {path}"
            );
        }
    }
    let mut children: Vec<(usize, String)> = children(d, ROOT)?
        .into_iter()
        .filter_map(|name| {
            name.strip_prefix('S')
                .and_then(|n| n.parse::<usize>().ok())
                .map(|i| (i, name))
        })
        .collect();
    children.sort_unstable_by_key(|(i, _)| *i);
    let mut states = Vec::with_capacity(children.len());
    let mut seen = HashSet::new();
    for (_, name) in children {
        let p = format!("{ROOT}/{name}");
        let id = match attr(d, &p, "rayweft:id")? {
            Some(Value::Int(v)) if v >= 0 => v as u64,
            _ => anyhow::bail!("显示状态编号无效 {p}"),
        };
        ensure!(seen.insert(id), "重复的显示状态编号 {id}");
        let name = match attr(d, &p, "rayweft:name")? {
            Some(Value::String(s)) => s,
            _ => anyhow::bail!("显示状态缺少名称 {p}"),
        };
        // 没有规则时数组属性整体缺省；只写了一半或类型不符都按损坏拒绝。
        let (keys, values) = match (
            attr(d, &p, "rayweft:ruleNodes")?,
            attr(d, &p, "rayweft:ruleValues")?,
        ) {
            (None, None) => (Vec::new(), Vec::new()),
            (Some(Value::IntVec(keys)), Some(Value::IntVec(values))) => (keys, values),
            _ => anyhow::bail!("显示状态显隐规则无效 {p}"),
        };
        ensure!(keys.len() == values.len(), "显隐规则长度不符 {p}");
        let mut rules = Vec::with_capacity(keys.len());
        let mut nodes = HashSet::new();
        for (&key, &value) in keys.iter().zip(&values) {
            let decoded = usize::try_from(key)
                .ok()
                .and_then(|key| exported.get(&key).copied())
                .with_context(|| format!("显隐规则节点越界 {p}"))?;
            ensure!(
                u8::try_from(value)
                    .ok()
                    .and_then(model::Rule::from_code)
                    .is_some(),
                "显隐规则取值无效 {p}"
            );
            ensure!(nodes.insert(decoded), "显隐规则重复节点 {p}");
            rules.push((decoded, value));
        }
        let clips = read_choice(d, paths, &p)?;
        for &i in clips.ids() {
            ensure!(clip_nodes.contains(&i), "显示状态裁剪引用不是裁剪框 {p}");
        }
        states.push(State {
            id,
            name,
            rules,
            clips,
        });
    }
    ensure!(
        states.iter().any(|s| s.id == current),
        "当前显示状态不存在 {current}"
    );
    Ok(Some(Table {
        current,
        states,
        bindings: Vec::new(),
    }))
}

/// 机位绑定属性。旧档或单独手写的机位没有该属性时返回 None。
pub(crate) fn read_binding(d: &dyn AbstractData, path: &str) -> Result<Option<u64>> {
    match attr(d, path, "rayweft:displayState")? {
        None => Ok(None),
        Some(Value::Int(v)) if v >= 0 => Ok(Some(v as u64)),
        _ => anyhow::bail!("机位显示状态绑定无效 {path}"),
    }
}

/// 绑定必须指向本文件的显示状态；重复绑定同一机位视为损坏。
pub(crate) fn check_bindings(table: &Table) -> Result<()> {
    let mut slots = HashSet::new();
    for &(slot, id) in &table.bindings {
        ensure!(slots.insert(slot), "重复的机位显示状态绑定 {slot}");
        ensure!(
            table.states.iter().any(|s| s.id == id),
            "机位绑定了不存在的显示状态 {id}"
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 运行世界 <-> 线格式。稳定化只发生在导出表内：规则与裁剪选择用节点下标，绑定用机位序号。
// ---------------------------------------------------------------------------
use crate::display::{self as model, Rule};
use bevy_ecs::prelude::{Entity, World};

fn wire(rule: Rule) -> i32 {
    i32::from(rule.code())
}

fn runtime(value: i32) -> Result<Rule> {
    u8::try_from(value)
        .ok()
        .and_then(Rule::from_code)
        .with_context(|| format!("显隐规则取值无效 {value}"))
}

/// 冻结整场显示表。`ids` 是导出节点表的实体到下标映射；`shots` 是已保存机位的实体顺序。
/// 规则或裁剪引用指向本次不导出的实体（停放、活动相机等）时丢弃该引用。
pub(crate) fn capture(
    w: &World,
    ids: &HashMap<Entity, usize>,
    shots: &[Entity],
) -> Result<Option<Table>> {
    let snapshot = model::snapshot(w);
    if snapshot.states.is_empty() {
        return Ok(None);
    }
    let mut states = Vec::with_capacity(snapshot.states.len());
    for s in &snapshot.states {
        let mut rules: Vec<(usize, i32)> = s
            .rules
            .iter()
            .filter_map(|(e, r)| ids.get(e).map(|&i| (i, wire(*r))))
            .collect();
        rules.sort_unstable_by_key(|r| r.0);
        let clips = match &s.clips {
            model::ClipChoice::Scene => Choice::Scene,
            model::ClipChoice::Empty => Choice::Empty,
            model::ClipChoice::Only(v) => {
                let mut kept: Vec<usize> = v.iter().filter_map(|e| ids.get(e).copied()).collect();
                kept.sort_unstable();
                kept.dedup();
                if kept.is_empty() {
                    Choice::Empty
                } else {
                    Choice::Only(kept)
                }
            }
        };
        states.push(State {
            id: s.id,
            name: s.name.clone(),
            rules,
            clips,
        });
    }
    let mut bindings = vec![(0usize, snapshot.current)];
    for (i, shot) in shots.iter().enumerate() {
        let id = snapshot
            .bindings
            .iter()
            .find(|(e, _)| e == shot)
            .map_or(snapshot.current, |(_, id)| *id);
        bindings.push((i + 1, id));
    }
    Ok(Some(Table {
        current: snapshot.current,
        states,
        bindings,
    }))
}

/// 选区另存：只带当前状态的规则，引用压到本次导出的节点下标。
/// 脱离父链的根节点若原来靠祖先隐藏，则把继承固化为隐藏；其余根保留本地规则。
/// 选区不带裁剪框，因此裁剪选择写成跟随场景（空场景等价于全显示）。
pub(crate) fn selection(
    w: &World,
    ids: &HashMap<Entity, usize>,
    roots: &HashSet<Entity>,
) -> Result<Table> {
    let current = model::current(w);
    let name = model::list(w)
        .into_iter()
        .find(|info| info.id == current)
        .map(|info| info.name)
        .unwrap_or_else(|| "默认".to_owned());
    let mut rules = Vec::new();
    for (&id, &index) in ids {
        let eye = model::eye(w, id);
        let local = if roots.contains(&id) && eye.local == Rule::Inherit && !eye.visible {
            Rule::Hide
        } else {
            eye.local
        };
        if local != Rule::Inherit {
            rules.push((index, wire(local)));
        }
    }
    rules.sort_unstable_by_key(|r| r.0);
    Ok(Table {
        current,
        states: vec![State {
            id: current,
            name,
            rules,
            clips: Choice::Scene,
        }],
        bindings: Vec::new(),
    })
}

/// 把线格式解析成运行态快照：规则/裁剪节点下标 -> 本次解码的实体，机位序号 -> 机位实体。
/// 序号 0 是活动视图，由 `current` 表示，不在 bindings 中。
pub(crate) fn snapshot(
    table: &Table,
    nodes: &[Entity],
    shots: &[Entity],
) -> Result<model::Snapshot> {
    let mut states = Vec::with_capacity(table.states.len());
    for s in &table.states {
        let mut rules = Vec::with_capacity(s.rules.len());
        for &(index, value) in &s.rules {
            let id = *nodes.get(index).context("显示规则节点越界")?;
            rules.push((id, runtime(value)?));
        }
        let clips = match &s.clips {
            Choice::Scene => model::ClipChoice::Scene,
            Choice::Empty => model::ClipChoice::Empty,
            Choice::Only(v) => model::ClipChoice::Only(
                v.iter()
                    .map(|&i| nodes.get(i).copied().context("显示裁剪节点越界"))
                    .collect::<Result<Vec<_>>>()?,
            ),
        };
        states.push(model::StateSnapshot {
            id: s.id,
            name: s.name.clone(),
            rules,
            clips,
        });
    }
    let mut bindings = Vec::new();
    for &(slot, id) in &table.bindings {
        if slot == 0 {
            continue;
        }
        let camera = *shots.get(slot - 1).context("显示状态机位绑定越界")?;
        bindings.push((camera, id));
    }
    Ok(model::Snapshot {
        current: table.current,
        states,
        bindings,
    })
}

/// 新解码文档的整表恢复。旧档没有本作用域时由调用方按旧机位各自迁移。
pub(crate) fn install(
    w: &mut World,
    table: &Table,
    nodes: &[Entity],
    shots: &[Entity],
) -> Result<()> {
    check_bindings(table)?;
    let snapshot = snapshot(table, nodes, shots)?;
    model::restore(w, &snapshot)
}
