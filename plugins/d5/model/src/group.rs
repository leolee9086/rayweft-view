//! groupinfo.json 与 info.json 的语义读取：组层级、子包实例变换与材质槽。
use serde_json::Value;

pub(crate) struct GroupNode {
    pub id: String,
    pub title: String,
    pub parent: String,
}

pub(crate) struct GroupModel {
    pub id: String,
    pub title: String,
    pub parent: String,
    /// 列主序，D5 的 Z 上空间。
    pub transform: [f32; 16],
}

pub(crate) struct GroupInfo {
    pub groups: Vec<GroupNode>,
    pub models: Vec<GroupModel>,
}

/// 读取 groupinfo.json：组树与每个子包实例的变换。
pub(crate) fn parse_group_info(value: &Value) -> (GroupInfo, Vec<String>) {
    let mut warnings = Vec::new();
    let mut groups = Vec::new();
    for item in array(value.get("groups")) {
        let id = text(item.get("id"));
        if id.is_empty() {
            continue;
        }
        groups.push(GroupNode {
            id,
            title: text(item.get("title")),
            parent: text(item.get("parent")),
        });
    }
    let mut models = Vec::new();
    for (index, item) in array(value.get("models")).iter().enumerate() {
        let id = text(item.get("id"));
        if id.is_empty() {
            continue;
        }
        let raw = item.get("transform");
        let transform = match transform_of(raw) {
            Some(matrix) => matrix,
            None => {
                if raw.is_some_and(|value| !value.is_null()) {
                    warnings.push(format!("模型 {index} 的变换不完整，使用单位矩阵"));
                }
                identity()
            }
        };
        models.push(GroupModel {
            id,
            title: text(item.get("title")),
            parent: text(item.get("parent")),
            transform,
        });
    }
    (GroupInfo { groups, models }, warnings)
}

/// groupinfo 可能先列子组。原生协议按父节点在前的顺序构建世界变换，
/// 因此只调整组的遍历顺序，不拍平层级、不改实例矩阵或同级顺序。
pub(crate) fn parent_first(groups: &[GroupNode]) -> anyhow::Result<Vec<&GroupNode>> {
    let mut ids = std::collections::HashMap::with_capacity(groups.len());
    for (i, node) in groups.iter().enumerate() {
        anyhow::ensure!(
            ids.insert(node.id.to_lowercase(), i).is_none(),
            "重复的组 ID：{}",
            node.id
        );
    }
    let mut children = vec![Vec::new(); groups.len()];
    let mut order = Vec::with_capacity(groups.len());
    for (i, node) in groups.iter().enumerate() {
        if let Some(&parent) = ids.get(&node.parent.to_lowercase()) {
            children[parent].push(i);
        } else {
            // 缺失的父组仍按根组保留，构建时报告名称。
            order.push(i);
        }
    }
    let mut next = 0;
    while next < order.len() {
        order.extend_from_slice(&children[order[next]]);
        next += 1;
    }
    anyhow::ensure!(order.len() == groups.len(), "组层级存在循环引用");
    Ok(order.into_iter().map(|i| &groups[i]).collect())
}

pub(crate) struct Info {
    /// material_MapKey：每个材质槽的键名。
    pub keys: Vec<String>,
    /// 以 materialIndex 为下标的材质对象（含 matInfo）；重复槽只保留首个。
    pub slots: Vec<Option<Value>>,
}

/// 读取 info.json：材质键与按槽位排列的材质对象。
pub(crate) fn parse_info(value: &Value) -> Info {
    let keys = array(value.get("material_MapKey"))
        .iter()
        .map(|item| text(Some(item)))
        .collect::<Vec<_>>();
    // 只有键表中存在的槽才能被绑定；不按文件给出的任意编号分配内存。
    let mut slots = vec![None; keys.len()];
    let detail = value
        .get("detailInfo")
        .and_then(Value::as_str)
        .and_then(|text| serde_json::from_str::<Value>(text).ok());
    if let Some(detail) = detail {
        for style in array(detail.get("styleDatas")) {
            if style.get("bActive").and_then(Value::as_bool) == Some(false) {
                continue;
            }
            for element in array(style.get("elements")) {
                let Some(index) = element.get("materialIndex").and_then(Value::as_u64) else {
                    continue;
                };
                let Some(data) = element.get("materialData") else {
                    continue;
                };
                if data.is_null() {
                    continue;
                }
                if let Some(slot) = slots.get_mut(index as usize)
                    && slot.is_none()
                {
                    *slot = Some(data.clone());
                }
            }
        }
    }

    Info { keys, slots }
}

pub(crate) fn identity() -> [f32; 16] {
    [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]
}

/// 四元数（x,y,z,w）+ 平移 + 缩放组合成列主序矩阵，与用户自有读取器一致。
pub(crate) fn compose(translation: [f32; 3], rotation: [f32; 4], scale: [f32; 3]) -> [f32; 16] {
    let [mut x, mut y, mut z, mut w] = rotation;
    let length = (x * x + y * y + z * z + w * w).sqrt();
    if length == 0.0 || !length.is_finite() {
        x = 0.0;
        y = 0.0;
        z = 0.0;
        w = 1.0;
    } else {
        x /= length;
        y /= length;
        z /= length;
        w /= length;
    }
    let (x2, y2, z2) = (x + x, y + y, z + z);
    let (xx, xy, xz) = (x * x2, x * y2, x * z2);
    let (yy, yz, zz) = (y * y2, y * z2, z * z2);
    let (wx, wy, wz) = (w * x2, w * y2, w * z2);
    let [sx, sy, sz] = scale;
    [
        (1.0 - (yy + zz)) * sx,
        (xy + wz) * sx,
        (xz - wy) * sx,
        0.0,
        (xy - wz) * sy,
        (1.0 - (xx + zz)) * sy,
        (yz + wx) * sy,
        0.0,
        (xz + wy) * sz,
        (yz - wx) * sz,
        (1.0 - (xx + yy)) * sz,
        0.0,
        translation[0],
        translation[1],
        translation[2],
        1.0,
    ]
}

fn transform_of(value: Option<&Value>) -> Option<[f32; 16]> {
    let value = value?;
    if value.is_null() {
        return Some(identity());
    }
    let translation = value.get("translation")?;
    let rotation = value.get("rotation")?;
    let scale = value.get("scale3D")?;
    let t = [
        number(translation.get("x"))?,
        number(translation.get("y"))?,
        number(translation.get("z"))?,
    ];
    let r = [
        number(rotation.get("x"))?,
        number(rotation.get("y"))?,
        number(rotation.get("z"))?,
        number(rotation.get("w"))?,
    ];
    let s = [
        number(scale.get("x"))?,
        number(scale.get("y"))?,
        number(scale.get("z"))?,
    ];
    Some(compose(t, r, s))
}

fn text(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn number(value: Option<&Value>) -> Option<f32> {
    value
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
        .map(|value| value as f32)
}

fn array(value: Option<&Value>) -> &[Value] {
    value
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}
